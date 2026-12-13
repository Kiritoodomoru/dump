package app.dump.terminal.location

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.location.Location
import android.location.LocationManager
import android.os.Build
import android.os.CancellationSignal
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume

/**
 * Periodic WorkManager watchdog that revives Dump's persistent background relay & GPS service
 * if an OEM battery saver ever terminates the service while closed.
 */
class LocationSyncWorker(
  appContext: Context,
  params: WorkerParameters,
) : CoroutineWorker(appContext, params) {

  companion object {
    private const val TAG = "DumpBgWorker"
  }

  @SuppressLint("MissingPermission")
  override suspend fun doWork(): Result {
    if (!BackgroundLocationBridge.shouldRunBackground(applicationContext)) {
      return Result.success()
    }

    BackgroundLocationBridge.initContext(applicationContext)

    // Revive the persistent foreground service if it was killed
    if (!BackgroundLocationService.isRunning) {
      val svcIntent = Intent(applicationContext, BackgroundLocationService::class.java).apply {
        action = BackgroundLocationService.ACTION_START
      }
      try {
        ContextCompat.startForegroundService(applicationContext, svcIntent)
      } catch (t: Throwable) {
        Log.d(TAG, "Service restart deferred by OS: ${t.message}")
        // Even if FGS start is deferred, start the standalone relay inside this worker process
        BackgroundLocationBridge.startRelay(applicationContext)
      }
    }

    if (BackgroundLocationBridge.isEnabled(applicationContext) &&
      BackgroundLocationBridge.hasForegroundLocationPermission(applicationContext)
    ) {
      val lm = applicationContext.getSystemService(Context.LOCATION_SERVICE) as? LocationManager
      if (lm != null) {
        val fix = fetchCurrentOrLastLocation(lm)
        if (fix != null) {
          BackgroundLocationBridge.publish(applicationContext, fix)
        }
      }
    }
    return Result.success()
  }

  @SuppressLint("MissingPermission")
  private suspend fun fetchCurrentOrLastLocation(lm: LocationManager): Location? {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val provider = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
          lm.allProviders.contains(LocationManager.FUSED_PROVIDER) -> LocationManager.FUSED_PROVIDER
        lm.isProviderEnabled(LocationManager.GPS_PROVIDER) -> LocationManager.GPS_PROVIDER
        lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER) -> LocationManager.NETWORK_PROVIDER
        else -> null
      }
      if (provider != null) {
        val fresh = withTimeoutOrNull(12_000L) {
          suspendCancellableCoroutine<Location?> { cont ->
            val signal = CancellationSignal()
            cont.invokeOnCancellation { signal.cancel() }
            try {
              lm.getCurrentLocation(
                provider,
                signal,
                ContextCompat.getMainExecutor(applicationContext),
              ) { loc ->
                if (cont.isActive) cont.resume(loc)
              }
            } catch (_: Throwable) {
              if (cont.isActive) cont.resume(null)
            }
          }
        }
        if (fresh != null) return fresh
      }
    }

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
}
