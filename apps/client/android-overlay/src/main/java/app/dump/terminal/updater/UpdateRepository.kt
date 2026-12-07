package app.dump.terminal.updater

import android.content.Context
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class ReadyApkUpdate(
    val versionCode: Int,
    val versionName: String,
    val apkPath: String,
)

object UpdateRepository {
    private const val UNIQUE_WORK_NAME = "dump_apk_background_update"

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

    fun enqueueBackgroundUpdate(context: Context) {
        val constraints = Constraints.Builder()
            .setRequiredNetworkType(NetworkType.CONNECTED)
            .setRequiresStorageNotLow(true)
            .build()

        val request = OneTimeWorkRequestBuilder<ApkUpdateWorker>()
            .setConstraints(constraints)
            .build()

        WorkManager.getInstance(context.applicationContext)
            .enqueueUniqueWork(
                UNIQUE_WORK_NAME,
                ExistingWorkPolicy.KEEP,
                request,
            )
    }
}
