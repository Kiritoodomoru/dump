package app.dump.terminal.location

import android.annotation.SuppressLint
import android.app.AlarmManager
import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import app.dump.terminal.CrashReporter
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Unified persistent Android background service that keeps Dump connected 24/7 for:
 * - Instant incoming voice/video calls & call notifications (anytime, even when closed)
 * - Instant direct & group chat notifications
 * - Continuous live GPS publishing
 *
 * Uses a minimal, silent, status-bar-hidden foreground service anchor (with the legacy
 * "Dump GPS Active" live notification channel deleted and never published).
 */
class BackgroundLocationService : Service() {
  companion object {
    private const val TAG = "DumpBgService"
    const val ACTION_START = "app.dump.terminal.location.START"
    const val ACTION_STOP = "app.dump.terminal.location.STOP"
    const val ACTION_STOP_GPS = "app.dump.terminal.location.STOP_GPS"

    @Volatile
    var isRunning: Boolean = false

    @Volatile
    var isGpsTracking: Boolean = false

    @Volatile
    var isUiActive: Boolean = false

    @Volatile
    var onLocationCallback: ((Location) -> Unit)? = null

    @Volatile
    var onStoppedCallback: (() -> Unit)? = null

    @Volatile
    var onErrorCallback: ((String) -> Unit)? = null
  }

  private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
  private var heartbeatJob: Job? = null
  private var relayWatchdogJob: Job? = null
  private var wakeLock: PowerManager.WakeLock? = null
  private var wifiLock: WifiManager.WifiLock? = null
  private var locationManager: LocationManager? = null
  private var locationListener: LocationListener? = null
  private var networkCallback: ConnectivityManager.NetworkCallback? = null
  private var lastPublishedMs: Long = 0L
  private var lastPublishedLoc: Location? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onCreate() {
    super.onCreate()
    DumpNotificationHelper.ensureAllChannels(this)
    BackgroundLocationBridge.initContext(applicationContext)
    registerNetworkCallback()
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    when (intent?.action) {
      ACTION_STOP -> {
        stopLocationTracking()
        heartbeatJob?.cancel()
        heartbeatJob = null
        BackgroundLocationBridge.stopRelay()
        onStoppedCallback?.invoke()
        stopForegroundCompat()
        stopSelf()
        return START_NOT_STICKY
      }
      ACTION_STOP_GPS -> {
        stopLocationTracking()
        heartbeatJob?.cancel()
        heartbeatJob = null
        onStoppedCallback?.invoke()
        if (!BackgroundLocationBridge.isRelayEnabled(this)) {
          stopForegroundCompat()
          stopSelf()
          return START_NOT_STICKY
        }
        // Keep background relay alive even though GPS tracking was paused
        return START_STICKY
      }
    }

    if (!BackgroundLocationBridge.shouldRunBackground(this)) {
      stopSelf()
      return START_NOT_STICKY
    }

    val notification = DumpNotificationHelper.buildSilentBackgroundNotification(this)
    try {
      startForegroundCompat(notification)
    } catch (t: Throwable) {
      Log.w(TAG, "Unable to enter foreground mode (continuing with WorkManager fallback): ${t.message}")
      CrashReporter.reportNonFatal(
        applicationContext,
        "android_bg_service",
        "Unable to enter foreground mode: ${t.message}",
        t,
        level = "warn",
      )
      isRunning = false
      BackgroundLocationBridge.schedulePeriodicWorker(applicationContext)
      BackgroundLocationBridge.enqueueImmediateWorker(applicationContext)
      stopSelf()
      return START_NOT_STICKY
    }

    isRunning = true
    acquireKeepAliveLocks()

    // Keep persistent standalone Rust WebSocket connected when MainActivity/ClientEngine is not running
    BackgroundLocationBridge.startRelay(applicationContext)
    startRelayWatchdog()

    // Start live GPS tracking whenever enabled and location permission is granted
    if (BackgroundLocationBridge.isEnabled(this) &&
      BackgroundLocationBridge.hasForegroundLocationPermission(this)
    ) {
      startLocationTracking()
      startHeartbeat()
    } else {
      stopLocationTracking()
      heartbeatJob?.cancel()
      heartbeatJob = null
    }

    return START_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    super.onTaskRemoved(rootIntent)
    // User swiped Dump away from Recents: keep background relay & GPS alive!
    if (BackgroundLocationBridge.shouldRunBackground(applicationContext)) {
      BackgroundLocationBridge.setUiActive(applicationContext, false)
      BackgroundLocationBridge.ensureConnected(applicationContext)
      BackgroundLocationBridge.schedulePeriodicWorker(applicationContext)
      BackgroundLocationBridge.enqueueImmediateWorker(applicationContext)
      scheduleAlarmRestart()
    }
  }

  private fun scheduleAlarmRestart() {
    try {
      val am = getSystemService(Context.ALARM_SERVICE) as? AlarmManager ?: return
      val intent = Intent(applicationContext, ServiceRestartReceiver::class.java)
      val pi = PendingIntent.getBroadcast(
        applicationContext,
        42079,
        intent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )
      am.set(
        AlarmManager.ELAPSED_REALTIME_WAKEUP,
        SystemClock.elapsedRealtime() + 1_500L,
        pi,
      )
    } catch (t: Throwable) {
      Log.w(TAG, "Failed to schedule service restart alarm: ${t.message}")
    }
  }

  override fun onDestroy() {
    isRunning = false
    isGpsTracking = false
    heartbeatJob?.cancel()
    heartbeatJob = null
    relayWatchdogJob?.cancel()
    relayWatchdogJob = null
    stopLocationTracking()
    unregisterNetworkCallback()
    releaseKeepAliveLocks()
    scope.cancel()
    super.onDestroy()
  }

  private fun acquireKeepAliveLocks() {
    try {
      if (wakeLock == null) {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        val wl = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dump:bg_relay_wakelock")
        wl?.setReferenceCounted(false)
        wl?.acquire()
        wakeLock = wl
      } else if (wakeLock?.isHeld == false) {
        wakeLock?.acquire()
      }
    } catch (_: Throwable) {
    }
    try {
      if (wifiLock == null) {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
          WifiManager.WIFI_MODE_FULL_LOW_LATENCY
        } else {
          @Suppress("DEPRECATION")
          WifiManager.WIFI_MODE_FULL_HIGH_PERF
        }
        val wl = wm?.createWifiLock(mode, "dump:bg_relay_wifilock")
        wl?.setReferenceCounted(false)
        wl?.acquire()
        wifiLock = wl
      } else if (wifiLock?.isHeld == false) {
        wifiLock?.acquire()
      }
    } catch (_: Throwable) {
    }
  }

  private fun releaseKeepAliveLocks() {
    try {
      if (wakeLock?.isHeld == true) wakeLock?.release()
    } catch (_: Throwable) {
    }
    wakeLock = null
    try {
      if (wifiLock?.isHeld == true) wifiLock?.release()
    } catch (_: Throwable) {
    }
    wifiLock = null
  }

  private fun startRelayWatchdog() {
    relayWatchdogJob?.cancel()
    relayWatchdogJob = scope.launch {
      while (isActive) {
        delay(25_000L)
        if (BackgroundLocationBridge.shouldRunBackground(applicationContext)) {
          BackgroundLocationBridge.ensureConnected(applicationContext)
        }
      }
    }
  }

  private fun startForegroundCompat(notification: Notification) {
    val hasLocPerm = BackgroundLocationBridge.hasForegroundLocationPermission(this)
    val wantLoc = BackgroundLocationBridge.isEnabled(this) && hasLocPerm
    val canStartLocFromBg = isUiActive || BackgroundLocationBridge.hasBackgroundLocationPermission(this)

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
      if (wantLoc && canStartLocFromBg) {
        try {
          startForeground(
            DumpNotificationHelper.BG_SILENT_NOTIF_ID,
            notification,
            ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING or
              ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
          )
          return
        } catch (t: Throwable) {
          Log.w(TAG, "Combined remoteMessaging|location FGS start denied (${t.javaClass.simpleName}: ${t.message}); falling back to remoteMessaging only")
        }
      }
      startForeground(
        DumpNotificationHelper.BG_SILENT_NOTIF_ID,
        notification,
        ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING,
      )
    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      if (wantLoc && canStartLocFromBg) {
        try {
          startForeground(
            DumpNotificationHelper.BG_SILENT_NOTIF_ID,
            notification,
            ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
          )
          return
        } catch (t: Throwable) {
          Log.w(TAG, "Location FGS start denied (${t.javaClass.simpleName}: ${t.message}); falling back to default FGS")
        }
      }
      startForeground(DumpNotificationHelper.BG_SILENT_NOTIF_ID, notification)
    } else {
      startForeground(DumpNotificationHelper.BG_SILENT_NOTIF_ID, notification)
    }
  }

  private fun stopForegroundCompat() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
      stopForeground(STOP_FOREGROUND_REMOVE)
    } else {
      @Suppress("DEPRECATION")
      stopForeground(true)
    }
  }

  private fun registerNetworkCallback() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return
    val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
    val cb = object : ConnectivityManager.NetworkCallback() {
      override fun onAvailable(network: Network) {
        BackgroundLocationBridge.notifyNetworkAvailable()
        CrashReporter.flushPendingAsync(applicationContext)
      }
    }
    try {
      cm.registerDefaultNetworkCallback(cb)
      networkCallback = cb
    } catch (_: Throwable) {
    }
  }

  private fun unregisterNetworkCallback() {
    val cb = networkCallback ?: return
    networkCallback = null
    try {
      val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
      cm.unregisterNetworkCallback(cb)
    } catch (_: Throwable) {
    }
  }

  @SuppressLint("MissingPermission")
  private fun startLocationTracking() {
    stopLocationTracking()
    val lm = getSystemService(Context.LOCATION_SERVICE) as? LocationManager
    if (lm == null) {
      onErrorCallback?.invoke("Android LocationManager is unavailable on this device.")
      return
    }
    locationManager = lm

    val listener = object : LocationListener {
      override fun onLocationChanged(location: Location) {
        handleLocationFix(location)
      }

      override fun onProviderDisabled(provider: String) {
        val anyEnabled = try {
          lm.isProviderEnabled(LocationManager.GPS_PROVIDER) ||
            lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER)
        } catch (_: Exception) {
          false
        }
        if (!anyEnabled) {
          onErrorCallback?.invoke("Location (GPS) was turned off in Android settings.")
        }
      }
    }
    locationListener = listener

    val providers = mutableListOf<String>()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && lm.allProviders.contains(LocationManager.FUSED_PROVIDER)) {
      providers.add(LocationManager.FUSED_PROVIDER)
    }
    if (lm.allProviders.contains(LocationManager.GPS_PROVIDER) && lm.isProviderEnabled(LocationManager.GPS_PROVIDER)) {
      providers.add(LocationManager.GPS_PROVIDER)
    }
    if (lm.allProviders.contains(LocationManager.NETWORK_PROVIDER) && lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER)) {
      providers.add(LocationManager.NETWORK_PROVIDER)
    }

    var registered = 0
    for (p in providers) {
      try {
        lm.requestLocationUpdates(p, 5_000L, 0f, listener, Looper.getMainLooper())
        registered++
      } catch (t: Throwable) {
        Log.w(TAG, "Failed registering provider $p: ${t.message}")
      }
    }

    if (registered == 0) {
      onErrorCallback?.invoke("Turn on Location (GPS) in Android Quick Settings.")
      return
    }

    isGpsTracking = true
    // Immediately emit the freshest cached fix so friends get an instant lock
    bestLastKnown(lm)?.let { handleLocationFix(it, forceBgPublish = true) }
  }

  @SuppressLint("MissingPermission")
  private fun bestLastKnown(lm: LocationManager): Location? {
    val candidates = buildList {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) add(LocationManager.FUSED_PROVIDER)
      add(LocationManager.GPS_PROVIDER)
      add(LocationManager.NETWORK_PROVIDER)
      add(LocationManager.PASSIVE_PROVIDER)
    }
    var best: Location? = null
    for (p in candidates) {
      try {
        val loc = lm.getLastKnownLocation(p)
        if (loc != null && (best == null || loc.time > best!!.time)) {
          best = loc
        }
      } catch (_: Exception) {
      }
    }
    return best
  }

  private fun stopLocationTracking() {
    isGpsTracking = false
    val lm = locationManager
    val listener = locationListener
    if (lm != null && listener != null) {
      try {
        lm.removeUpdates(listener)
      } catch (_: Exception) {
      }
    }
    locationListener = null
  }

  private fun handleLocationFix(location: Location, forceBgPublish: Boolean = false) {
    val now = System.currentTimeMillis()
    BackgroundLocationBridge.setLastFixMs(applicationContext, now)

    val movedMeters = lastPublishedLoc?.distanceTo(location) ?: Float.MAX_VALUE
    val elapsed = now - lastPublishedMs
    val minIntervalMs = if (isUiActive) 4_000L else 12_000L
    if (!forceBgPublish && elapsed < minIntervalMs && (isUiActive || movedMeters < 15f)) {
      return
    }
    lastPublishedMs = now
    lastPublishedLoc = location

    // Publish directly via Rust JNI over the open relay WebSocket (no notification update!)
    scope.launch {
      BackgroundLocationBridge.publish(applicationContext, location)
    }

    val uiCb = onLocationCallback
    if (isUiActive && uiCb != null) {
      uiCb(location)
    }
  }

  private fun startHeartbeat() {
    heartbeatJob?.cancel()
    heartbeatJob = scope.launch {
      while (isActive) {
        delay(30_000L)
        if (!BackgroundLocationBridge.isEnabled(applicationContext)) {
          continue
        }
        val now = System.currentTimeMillis()
        val lastSync = BackgroundLocationBridge.getLastSyncMs(applicationContext)
        val staleThreshold = if (isUiActive) 45_000L else 120_000L
        if (now - lastSync >= staleThreshold) {
          locationManager?.let { lm ->
            bestLastKnown(lm)?.let { loc ->
              BackgroundLocationBridge.publish(applicationContext, loc)
            }
          }
        }
      }
    }
  }
}
