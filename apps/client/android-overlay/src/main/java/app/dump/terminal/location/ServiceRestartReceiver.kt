package app.dump.terminal.location

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/**
 * Revives Dump's persistent background relay & GPS service if the OS or OEM swipes away
 * the task from Recents.
 */
class ServiceRestartReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent?) {
    if (!BackgroundLocationBridge.shouldRunBackground(context)) return
    Log.i("DumpRestartReceiver", "Reviving Dump background service after task removal")
    BackgroundLocationBridge.initContext(context.applicationContext)
    BackgroundLocationBridge.startBackgroundService(context.applicationContext)
    BackgroundLocationBridge.ensureConnected(context.applicationContext)
  }
}
