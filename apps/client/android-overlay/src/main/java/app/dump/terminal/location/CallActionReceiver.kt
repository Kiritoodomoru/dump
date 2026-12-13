package app.dump.terminal.location

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Handles background notification actions (such as tapping DECLINE on an incoming call
 * notification without opening MainActivity).
 */
class CallActionReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent?) {
    if (intent?.action != DumpNotificationHelper.ACTION_DECLINE_CALL) return
    val callId = intent.getStringExtra(DumpNotificationHelper.EXTRA_CALL_ID) ?: ""
    val peerUserId = intent.getStringExtra(DumpNotificationHelper.EXTRA_PEER_USER_ID) ?: ""
    val fromDeviceId = intent.getStringExtra(DumpNotificationHelper.EXTRA_FROM_DEVICE_ID) ?: ""

    DumpNotificationHelper.cancelIncomingCallNotification(context, callId.ifBlank { null })
    if (callId.isNotBlank() && peerUserId.isNotBlank()) {
      BackgroundLocationBridge.rejectCall(context.applicationContext, callId, peerUserId, fromDeviceId)
    }
  }
}
