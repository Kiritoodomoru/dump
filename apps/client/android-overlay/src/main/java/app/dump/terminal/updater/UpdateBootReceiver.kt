package app.dump.terminal.updater

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Re-arms the periodic background APK update worker after device boot or app upgrade,
 * so updates keep downloading in the background without requiring the user to open the app.
 */
class UpdateBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action == Intent.ACTION_BOOT_COMPLETED || action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            UpdateRepository.schedulePeriodicBackgroundChecks(context)
        }
    }
}
