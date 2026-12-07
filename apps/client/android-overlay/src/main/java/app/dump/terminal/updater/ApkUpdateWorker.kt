package app.dump.terminal.updater

import android.content.Context
import android.util.Log
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

class ApkUpdateWorker(
    appContext: Context,
    workerParams: WorkerParameters,
) : CoroutineWorker(appContext, workerParams) {

    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val prepared = try {
            DeltaUpdater.downloadAndPrepare(applicationContext)
        } catch (e: Exception) {
            Log.w(TAG, "Background update check/download failed: ${e.message}")
            return@withContext Result.retry()
        }

        if (prepared == null) {
            return@withContext Result.success()
        }

        Log.i(
            TAG,
            "Verified update APK ready in background (usedPatch=${prepared.usedPatch}, bytes=${prepared.downloadedBytes}): ${prepared.update.apkPath}"
        )
        notifyReady(prepared.update)
        Result.success()
    }

    private fun notifyReady(update: ReadyApkUpdate) {
        UpdateRepository.emitReady(update)

        val prefs = applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val lastNotified = prefs.getInt(KEY_LAST_NOTIFIED_CODE, -1)
        if (lastNotified != update.versionCode) {
            ApkUpdateNotifier.showUpdateReady(applicationContext, update)
            prefs.edit().putInt(KEY_LAST_NOTIFIED_CODE, update.versionCode).apply()
        }
    }

    companion object {
        private const val TAG = "ApkUpdateWorker"
        private const val PREFS_NAME = "dump_updater_prefs"
        private const val KEY_LAST_NOTIFIED_CODE = "last_notified_version_code"
    }
}
