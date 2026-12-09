package app.dump.terminal.location

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Build
import android.os.IBinder
import android.os.Looper
import android.util.Log
import androidx.core.app.NotificationCompat
import app.dump.terminal.MainActivity
import app.dump.terminal.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Persistent foreground location service that keeps Dump GPS active in the background
 * even when the app is minimized, the screen is locked, or the app is swiped away.
 */
class BackgroundLocationService : Service() {
  companion object {
    private const val TAG = "DumpBgLocService"
    const val ACTION_START = "app.dump.terminal.location.START"
    const val ACTION_STOP = "app.dump.terminal.location.STOP"
    private const val CHANNEL_ID = "dump_bg_gps_channel"
    private const val NOTIF_ID = 42071

    @Volatile
    var isRunning: Boolean = false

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
  private var locationManager: LocationManager? = null
  private var locationListener: LocationListener? = null
  private var lastPublishedMs: Long = 0L
  private var lastPublishedLoc: Location? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onCreate() {
    super.onCreate()
    ensureChannel()
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (intent?.action == ACTION_STOP) {
      BackgroundLocationBridge.stopServiceAndWorker(this)
      onStoppedCallback?.invoke()
      stopForegroundCompat()
      stopSelf()
      return START_NOT_STICKY
    }

    if (!BackgroundLocationBridge.hasForegroundLocationPermission(this)) {
      onErrorCallback?.invoke("Location permission is required for background GPS.")
      stopSelf()
      return START_NOT_STICKY
    }

    try {
      startForegroundCompat(buildNotification())
    } catch (t: Throwable) {
      Log.w(TAG, "Unable to enter foreground location mode (continuing with WorkManager fallback): ${t.message}")
      isRunning = false
      BackgroundLocationBridge.schedulePeriodicWorker(applicationContext)
      BackgroundLocationBridge.enqueueImmediateWorker(applicationContext)
      stopSelf()
      return START_NOT_STICKY
    }
    isRunning = true
    startLocationTracking()
    startHeartbeat()
    return START_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    super.onTaskRemoved(rootIntent)
    // User swiped Dump away from Recents: keep GPS alive if enabled and arm WorkManager backup.
    if (BackgroundLocationBridge.isEnabled(applicationContext)) {
      BackgroundLocationBridge.schedulePeriodicWorker(applicationContext)
      BackgroundLocationBridge.enqueueImmediateWorker(applicationContext)
    }
  }

  override fun onDestroy() {
    isRunning = false
    heartbeatJob?.cancel()
    heartbeatJob = null
    stopLocationTracking()
    scope.cancel()
    super.onDestroy()
  }

  private fun startForegroundCompat(notification: Notification) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      startForeground(
        NOTIF_ID,
        notification,
        ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
      )
    } else {
      startForeground(NOTIF_ID, notification)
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
          updateNotification()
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

    // Always publish directly via Rust JNI (works whether WebView is ready, backgrounded, or closed)
    scope.launch {
      BackgroundLocationBridge.publish(applicationContext, location)
      updateNotification()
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
        updateNotification()
      }
    }
  }

  private fun ensureChannel() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
      val channel = NotificationChannel(
        CHANNEL_ID,
        "Background GPS Sharing",
        NotificationManager.IMPORTANCE_LOW,
      ).apply {
        description = "Keeps your live GPS position updated for friends even when Dump is closed."
        setShowBadge(false)
      }
      nm.createNotificationChannel(channel)
    }
  }

  private fun buildNotification(): Notification {
    val openIntent = Intent(this, MainActivity::class.java).apply {
      flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    val openPi = PendingIntent.getActivity(
      this,
      1,
      openIntent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    val stopIntent = Intent(this, BackgroundLocationService::class.java).apply {
      action = ACTION_STOP
    }
    val stopPi = PendingIntent.getService(
      this,
      2,
      stopIntent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    val lastSync = BackgroundLocationBridge.getLastSyncMs(applicationContext)
    val contentText = if (lastSync > 0L) {
      val ageSec = ((System.currentTimeMillis() - lastSync) / 1000L).coerceAtLeast(0L)
      val timeStr = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(lastSync))
      if (ageSec < 120L) {
        "Live background GPS active · Synced at $timeStr"
      } else {
        val mins = ageSec / 60L
        val ageLabel = if (mins < 60L) "${mins}m" else "${mins / 60L}h ${mins % 60L}m"
        "GPS not updated for $ageLabel (last sync $timeStr)"
      }
    } else {
      "Acquiring live GPS fix in background..."
    }

    return NotificationCompat.Builder(this, CHANNEL_ID)
      .setSmallIcon(R.mipmap.ic_launcher)
      .setContentTitle("Dump GPS Active")
      .setContentText(contentText)
      .setOngoing(true)
      .setSilent(true)
      .setPriority(NotificationCompat.PRIORITY_LOW)
      .setCategory(NotificationCompat.CATEGORY_SERVICE)
      .setContentIntent(openPi)
      .addAction(0, "STOP GPS", stopPi)
      .build()
  }

  private fun updateNotification() {
    if (!isRunning) return
    try {
      val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
      nm.notify(NOTIF_ID, buildNotification())
    } catch (_: Throwable) {
    }
  }
}
