package app.dump.terminal.updater

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import app.dump.terminal.location.BackgroundLocationBridge

/**
 * Re-arms the periodic background APK update worker and persistent background GPS sharing
 * after device boot or app upgrade, even without opening Dump.
 */
class UpdateBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action == Intent.ACTION_BOOT_COMPLETED || action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            UpdateRepository.schedulePeriodicBackgroundChecks(context)
            if (BackgroundLocationBridge.isEnabled(context) &&
                BackgroundLocationBridge.hasForegroundLocationPermission(context)
            ) {
                BackgroundLocationBridge.startServiceAndWorker(context)
            }
        }
    }
}
