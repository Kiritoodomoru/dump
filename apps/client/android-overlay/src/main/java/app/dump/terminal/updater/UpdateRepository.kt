package app.dump.terminal.updater

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.util.concurrent.TimeUnit

data class ReadyApkUpdate(
    val versionCode: Int,
    val versionName: String,
    val apkPath: String,
)

object UpdateRepository {
    private const val UNIQUE_WORK_NAME = "dump_apk_background_update"
    private const val PERIODIC_WORK_NAME = "dump_apk_periodic_update"

    private val _readyUpdate = MutableStateFlow<ReadyApkUpdate?>(null)
    val readyUpdate: StateFlow<ReadyApkUpdate?> = _readyUpdate.asStateFlow()

    @Volatile
    var pendingInstallApkPath: String? = null

    fun emitReady(update: ReadyApkUpdate) {
        _readyUpdate.value = update
    }

    fun clearReady() {
        _readyUpdate.value = null
    }

    private fun buildConstraints(): Constraints =
        Constraints.Builder()
            .setRequiredNetworkType(NetworkType.CONNECTED)
            .setRequiresStorageNotLow(true)
            .build()

    /**
     * Schedules a persistent WorkManager periodic job (every 15 minutes) that checks
     * for and downloads the latest APK completely in the background — even when the
     * app is closed or after a device reboot.
     */
    fun schedulePeriodicBackgroundChecks(context: Context) {
        val periodic = PeriodicWorkRequestBuilder<ApkUpdateWorker>(15, TimeUnit.MINUTES)
            .setConstraints(buildConstraints())
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 5, TimeUnit.MINUTES)
            .build()

        WorkManager.getInstance(context.applicationContext)
            .enqueueUniquePeriodicWork(
                PERIODIC_WORK_NAME,
                ExistingPeriodicWorkPolicy.KEEP,
                periodic,
            )
    }

    /**
     * Arms the periodic background updater and also triggers an immediate check.
     */
    fun enqueueBackgroundUpdate(context: Context) {
        val appCtx = context.applicationContext
        schedulePeriodicBackgroundChecks(appCtx)

        val immediate = OneTimeWorkRequestBuilder<ApkUpdateWorker>()
            .setConstraints(buildConstraints())
            .build()

        WorkManager.getInstance(appCtx)
            .enqueueUniqueWork(
                UNIQUE_WORK_NAME,
                ExistingWorkPolicy.KEEP,
                immediate,
            )
    }
}
