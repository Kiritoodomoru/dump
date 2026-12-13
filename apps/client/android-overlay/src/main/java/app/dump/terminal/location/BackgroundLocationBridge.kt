package app.dump.terminal.location

import android.Manifest
import android.app.KeyguardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.os.Build
import android.os.PowerManager
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import java.util.concurrent.TimeUnit

object BackgroundLocationBridge {
  private const val TAG = "DumpBgBridge"
  private const val PREFS = "dump_bg_location"
  private const val KEY_ENABLED = "bg_gps_enabled"
  private const val KEY_RELAY_ENABLED = "bg_relay_enabled"
  private const val KEY_LAST_SYNC_MS = "last_sync_ms"
  private const val KEY_LAST_FIX_MS = "last_fix_ms"
  private const val PERIODIC_WORK_NAME = "dump_bg_location_periodic"
  private const val KICK_WORK_NAME = "dump_bg_location_kick"

  @Volatile
  private var libLoaded = false

  private fun ensureLibLoaded(): Boolean {
    if (libLoaded) return true
    return try {
      System.loadLibrary("dump_client_lib")
      libLoaded = true
      true
    } catch (t: Throwable) {
      Log.w(TAG, "Could not load dump_client_lib: ${t.message}")
      false
    }
  }

  init {
    ensureLibLoaded()
  }

  @JvmStatic
  external fun nativeInitContext(context: Context)

  @JvmStatic
  external fun nativeSetUiActive(active: Boolean)

  @JvmStatic
  external fun nativeStartRelay(context: Context, dataDir: String)

  @JvmStatic
  external fun nativeStopRelay()

  @JvmStatic
  external fun nativeNotifyNetworkAvailable()

  @JvmStatic
  external fun nativeEnsureConnected(context: Context, dataDir: String)

  @JvmStatic
  external fun nativeRejectCall(
    context: Context,
    dataDir: String,
    callId: String,
    peerUserId: String,
    fromDeviceId: String,
  )

  @JvmStatic
  external fun nativePublishLocation(
    dataDir: String,
    lat: Double,
    lon: Double,
    accuracyM: Float,
    hasHeading: Boolean,
    headingDeg: Float,
    hasSpeed: Boolean,
    speedMps: Float,
  ): String

  // --- Callbacks invoked from Rust background relay / ClientEngine via JNI ---

  @JvmStatic
  fun onNativeChatNotification(
    context: Context,
    title: String,
    body: String,
    channelId: String,
    isGroup: Boolean,
  ) {
    DumpNotificationHelper.showChatNotification(context, title, body, channelId, isGroup)
  }

  @JvmStatic
  fun onNativeIncomingCall(
    context: Context,
    callId: String,
    fromUserId: String,
    fromDeviceId: String,
    fromCallsign: String,
    fromDeviceLabel: String,
    isVideo: Boolean,
    showNotification: Boolean,
  ) {
    val appCtx = context.applicationContext
    val pm = appCtx.getSystemService(Context.POWER_SERVICE) as? PowerManager
    val km = appCtx.getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
    val isScreenOn = pm?.isInteractive ?: true
    val isLocked = km?.isKeyguardLocked ?: false
    val shouldShowNotif = showNotification || !BackgroundLocationService.isUiActive || !isScreenOn || isLocked

    Log.i(
      TAG,
      "onNativeIncomingCall call=$callId from=@$fromCallsign showNotif=$showNotification " +
        "uiActive=${BackgroundLocationService.isUiActive} screenOn=$isScreenOn locked=$isLocked -> post=$shouldShowNotif",
    )

    if (shouldShowNotif) {
      val posted = DumpNotificationHelper.showIncomingCallNotification(
        appCtx,
        callId,
        fromUserId,
        fromDeviceId,
        fromCallsign,
        fromDeviceLabel,
        isVideo,
      )
      if (!posted) {
        DumpNotificationHelper.startRinging(appCtx, callId)
      }
    } else {
      DumpNotificationHelper.startRinging(appCtx, callId)
    }
  }

  @JvmStatic
  fun onNativeCancelIncomingCall(context: Context, callId: String) {
    DumpNotificationHelper.cancelIncomingCallNotification(
      context,
      callId.ifBlank { null },
    )
  }

  // --- Kotlin helpers ---

  private fun resolveDataDir(context: Context): String =
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
      context.dataDir.absolutePath
    } else {
      context.applicationInfo.dataDir
    }

  fun initContext(context: Context) {
    if (!ensureLibLoaded()) return
    try {
      nativeInitContext(context.applicationContext)
    } catch (t: Throwable) {
      Log.w(TAG, "nativeInitContext failed: ${t.message}")
    }
  }

  fun setUiActive(context: Context, active: Boolean) {
    BackgroundLocationService.isUiActive = active
    if (!ensureLibLoaded()) return
    try {
      nativeInitContext(context.applicationContext)
      nativeSetUiActive(active)
    } catch (t: Throwable) {
      Log.w(TAG, "nativeSetUiActive failed: ${t.message}")
    }
  }

  fun startRelay(context: Context) {
    if (!ensureLibLoaded()) return
    val appCtx = context.applicationContext
    try {
      nativeStartRelay(appCtx, resolveDataDir(appCtx))
    } catch (t: Throwable) {
      Log.w(TAG, "nativeStartRelay failed: ${t.message}")
    }
  }

  fun stopRelay() {
    if (!ensureLibLoaded()) return
    try {
      nativeStopRelay()
    } catch (t: Throwable) {
      Log.w(TAG, "nativeStopRelay failed: ${t.message}")
    }
  }

  fun notifyNetworkAvailable() {
    if (!ensureLibLoaded()) return
    try {
      nativeNotifyNetworkAvailable()
    } catch (_: Throwable) {
    }
  }

  fun ensureConnected(context: Context) {
    if (!ensureLibLoaded()) return
    val appCtx = context.applicationContext
    try {
      nativeEnsureConnected(appCtx, resolveDataDir(appCtx))
    } catch (_: Throwable) {
    }
  }

  fun rejectCall(
    context: Context,
    callId: String,
    peerUserId: String,
    fromDeviceId: String,
  ) {
    if (!ensureLibLoaded()) return
    val appCtx = context.applicationContext
    try {
      nativeRejectCall(appCtx, resolveDataDir(appCtx), callId, peerUserId, fromDeviceId)
    } catch (t: Throwable) {
      Log.w(TAG, "nativeRejectCall failed: ${t.message}")
    }
  }

  fun publish(context: Context, location: Location): String {
    if (!ensureLibLoaded()) {
      return "err:lib_load"
    }
    if (!location.latitude.isFinite() || !location.longitude.isFinite()) {
      return "err:non_finite_coords"
    }
    val dataDir = resolveDataDir(context)
    val rawAcc = if (location.hasAccuracy()) location.accuracy else 25f
    val acc = if (rawAcc.isFinite() && rawAcc >= 0f) rawAcc else 25f
    val rawHeading = if (location.hasBearing()) location.bearing else Float.NaN
    val hasHeading = rawHeading.isFinite()
    val heading = if (hasHeading) rawHeading else 0f
    val rawSpeed = if (location.hasSpeed()) location.speed else Float.NaN
    val hasSpeed = rawSpeed.isFinite() && rawSpeed >= 0f
    val speed = if (hasSpeed) rawSpeed else 0f
    val now = System.currentTimeMillis()
    setLastFixMs(context, now)
    val res = try {
      nativePublishLocation(dataDir, location.latitude, location.longitude, acc, hasHeading, heading, hasSpeed, speed)
    } catch (t: Throwable) {
      "err:jni:${t.message}"
    }
    if (res.startsWith("ok")) {
      setLastSyncMs(context, now)
    } else {
      Log.w(TAG, "Background GPS publish result: $res")
    }
    return res
  }

  fun isEnabled(context: Context): Boolean =
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY_ENABLED, false)

  fun setEnabled(context: Context, enabled: Boolean) {
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
      .edit()
      .putBoolean(KEY_ENABLED, enabled)
      .apply()
  }

  fun isRelayEnabled(context: Context): Boolean =
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY_RELAY_ENABLED, false)

  fun setRelayEnabled(context: Context, enabled: Boolean) {
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
      .edit()
      .putBoolean(KEY_RELAY_ENABLED, enabled)
      .apply()
  }

  fun shouldRunBackground(context: Context): Boolean =
    isRelayEnabled(context) || isEnabled(context)

  fun getLastSyncMs(context: Context): Long =
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getLong(KEY_LAST_SYNC_MS, 0L)

  fun setLastSyncMs(context: Context, tsMs: Long) {
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
      .edit()
      .putLong(KEY_LAST_SYNC_MS, tsMs)
      .apply()
  }

  fun getLastFixMs(context: Context): Long =
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getLong(KEY_LAST_FIX_MS, 0L)

  fun setLastFixMs(context: Context, tsMs: Long) {
    context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
      .edit()
      .putLong(KEY_LAST_FIX_MS, tsMs)
      .apply()
  }

  fun hasForegroundLocationPermission(context: Context): Boolean {
    val fine = ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
    val coarse = ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED
    return fine || coarse
  }

  fun hasBackgroundLocationPermission(context: Context): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return hasForegroundLocationPermission(context)
    return ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_BACKGROUND_LOCATION) == PackageManager.PERMISSION_GRANTED
  }

  /** Starts the always-on background service for relay/chat/calls (and GPS if enabled/permitted). */
  fun startBackgroundService(context: Context, enableGps: Boolean? = null) {
    val appCtx = context.applicationContext
    setRelayEnabled(appCtx, true)
    if (enableGps != null) {
      setEnabled(appCtx, enableGps)
    }
    schedulePeriodicWorker(appCtx)
    val intent = Intent(appCtx, BackgroundLocationService::class.java).apply {
      action = BackgroundLocationService.ACTION_START
    }
    try {
      ContextCompat.startForegroundService(appCtx, intent)
    } catch (t: Throwable) {
      Log.w(TAG, "Unable to start background service directly: ${t.message}")
      enqueueImmediateWorker(appCtx)
    }
  }

  /** Backward-compatible entry point to start both background relay & GPS tracking. */
  fun startServiceAndWorker(context: Context) {
    startBackgroundService(context, enableGps = true)
  }

  /** Stops GPS tracking while keeping background relay/chat/calls alive if logged in. */
  fun stopGpsOnly(context: Context) {
    val appCtx = context.applicationContext
    setEnabled(appCtx, false)
    if (isRelayEnabled(appCtx)) {
      val intent = Intent(appCtx, BackgroundLocationService::class.java).apply {
        action = BackgroundLocationService.ACTION_STOP_GPS
      }
      try {
        appCtx.startService(intent)
      } catch (_: Throwable) {
      }
    } else {
      stopAllBackground(appCtx)
    }
  }

  /** Stops everything (used on explicit logout / device revocation). */
  fun stopAllBackground(context: Context) {
    val appCtx = context.applicationContext
    setEnabled(appCtx, false)
    setRelayEnabled(appCtx, false)
    stopRelay()
    DumpNotificationHelper.cancelIncomingCallNotification(appCtx)
    WorkManager.getInstance(appCtx).cancelUniqueWork(PERIODIC_WORK_NAME)
    WorkManager.getInstance(appCtx).cancelUniqueWork(KICK_WORK_NAME)
    val intent = Intent(appCtx, BackgroundLocationService::class.java).apply {
      action = BackgroundLocationService.ACTION_STOP
    }
    try {
      appCtx.stopService(intent)
    } catch (_: Throwable) {
    }
  }

  fun stopServiceAndWorker(context: Context) {
    stopGpsOnly(context)
  }

  fun schedulePeriodicWorker(context: Context) {
    val constraints = Constraints.Builder()
      .setRequiredNetworkType(NetworkType.CONNECTED)
      .build()
    val req = PeriodicWorkRequestBuilder<LocationSyncWorker>(15, TimeUnit.MINUTES)
      .setConstraints(constraints)
      .build()
    WorkManager.getInstance(context.applicationContext).enqueueUniquePeriodicWork(
      PERIODIC_WORK_NAME,
      ExistingPeriodicWorkPolicy.KEEP,
      req,
    )
  }

  fun enqueueImmediateWorker(context: Context) {
    val constraints = Constraints.Builder()
      .setRequiredNetworkType(NetworkType.CONNECTED)
      .build()
    val req = OneTimeWorkRequestBuilder<LocationSyncWorker>()
      .setConstraints(constraints)
      .setInitialDelay(5, TimeUnit.SECONDS)
      .build()
    WorkManager.getInstance(context.applicationContext).enqueueUniqueWork(
      KICK_WORK_NAME,
      ExistingWorkPolicy.REPLACE,
      req,
    )
  }
}
