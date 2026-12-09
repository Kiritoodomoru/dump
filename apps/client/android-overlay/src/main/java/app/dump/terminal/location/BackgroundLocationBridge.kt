package app.dump.terminal.location

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.os.Build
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
  private const val TAG = "DumpBgLocation"
  private const val PREFS = "dump_bg_location"
  private const val KEY_ENABLED = "bg_gps_enabled"
  private const val KEY_LAST_SYNC_MS = "last_sync_ms"
  private const val KEY_LAST_FIX_MS = "last_fix_ms"
  private const val PERIODIC_WORK_NAME = "dump_bg_location_periodic"
  private const val KICK_WORK_NAME = "dump_bg_location_kick"

  @Volatile
  private var libLoaded = false

  init {
    try {
      System.loadLibrary("dump_client_lib")
      libLoaded = true
    } catch (t: Throwable) {
      Log.w(TAG, "Could not load dump_client_lib for background location: ${t.message}")
    }
  }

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

  fun publish(context: Context, location: Location): String {
    if (!libLoaded) {
      try {
        System.loadLibrary("dump_client_lib")
        libLoaded = true
      } catch (t: Throwable) {
        return "err:lib_load:${t.message}"
      }
    }
    if (!location.latitude.isFinite() || !location.longitude.isFinite()) {
      return "err:non_finite_coords"
    }
    val dataDir = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
      context.dataDir.absolutePath
    } else {
      context.applicationInfo.dataDir
    }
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

  fun startServiceAndWorker(context: Context) {
    val appCtx = context.applicationContext
    setEnabled(appCtx, true)
    schedulePeriodicWorker(appCtx)
    val intent = Intent(appCtx, BackgroundLocationService::class.java).apply {
      action = BackgroundLocationService.ACTION_START
    }
    try {
      ContextCompat.startForegroundService(appCtx, intent)
    } catch (t: Throwable) {
      Log.w(TAG, "Unable to start foreground location service directly: ${t.message}")
      enqueueImmediateWorker(appCtx)
    }
  }

  fun stopServiceAndWorker(context: Context) {
    val appCtx = context.applicationContext
    setEnabled(appCtx, false)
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
