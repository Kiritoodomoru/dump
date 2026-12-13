package app.dump.terminal.location

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.Ringtone
import android.media.RingtoneManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.core.content.ContextCompat
import androidx.core.graphics.drawable.IconCompat
import app.dump.terminal.CrashReporter
import app.dump.terminal.MainActivity
import app.dump.terminal.R

/**
 * Manages native Android notifications for Dump:
 * - Deletes the legacy persistent "Dump GPS Active" live notification channel completely.
 * - Provides a minimal, silent, status-bar-hidden anchor for Android's required foreground service.
 * - Posts high-priority heads-up Chat notifications (direct & group) that jump to the thread.
 * - Posts high-priority Incoming Call notifications with ringtone, vibration, full-screen wake,
 *   and Answer / Decline action buttons.
 */
object DumpNotificationHelper {
  private const val TAG = "DumpNotifHelper"
  private const val LEGACY_GPS_CHANNEL_ID = "dump_bg_gps_channel"
  private const val LEGACY_GPS_NOTIF_ID = 42071
  private const val LEGACY_CALL_CHANNEL_ID = "dump_incoming_calls"

  const val BG_SILENT_CHANNEL_ID = "dump_bg_service_silent"
  const val BG_SILENT_NOTIF_ID = 42072

  const val CHAT_CHANNEL_ID = "dump_chat_messages"
  const val CALL_CHANNEL_ID = "dump_incoming_calls_v2"
  const val CALL_NOTIF_ID = 42090

  const val ACTION_OPEN_CALL = "app.dump.terminal.action.OPEN_CALL"
  const val ACTION_ANSWER_CALL = "app.dump.terminal.action.ANSWER_CALL"
  const val ACTION_DECLINE_CALL = "app.dump.terminal.action.DECLINE_CALL"
  const val ACTION_OPEN_CHAT = "app.dump.terminal.action.OPEN_CHAT"

  const val EXTRA_CALL_ID = "extra_call_id"
  const val EXTRA_PEER_USER_ID = "extra_peer_user_id"
  const val EXTRA_FROM_DEVICE_ID = "extra_from_device_id"
  const val EXTRA_CHANNEL_ID = "extra_channel_id"
  const val EXTRA_CHANNEL_KIND = "extra_channel_kind"

  @Volatile
  private var activeCallNotifId: String? = null
  @Volatile
  private var activeRingtone: Ringtone? = null
  @Volatile
  private var activeVibrator: Vibrator? = null
  private val ringHandler = Handler(Looper.getMainLooper())
  private var ringStopRunnable: Runnable? = null

  /**
   * Starts playing the real system phone ringtone + vibration loop immediately for an incoming call.
   * Works reliably even when the app is in the foreground (bypassing WebView autoplay blocks) or
   * on OEMs that ignore Notification.FLAG_INSISTENT.
   */
  fun startRinging(context: Context, callId: String) {
    val appCtx = context.applicationContext
    ringHandler.post {
      stopRingingInternal()
      activeCallNotifId = callId
      try {
        val am = appCtx.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val ringerMode = am?.ringerMode ?: AudioManager.RINGER_MODE_NORMAL
        if (ringerMode == AudioManager.RINGER_MODE_NORMAL) {
          val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
          val rt = RingtoneManager.getRingtone(appCtx, uri)
          if (rt != null) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
              rt.isLooping = true
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
              rt.audioAttributes = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build()
            }
            rt.play()
            activeRingtone = rt
          }
        }
        if (ringerMode != AudioManager.RINGER_MODE_SILENT) {
          val vib = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (appCtx.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
          } else {
            @Suppress("DEPRECATION")
            appCtx.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
          }
          if (vib != null && vib.hasVibrator()) {
            val pattern = longArrayOf(0, 800, 600, 800, 600)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
              vib.vibrate(VibrationEffect.createWaveform(pattern, 0))
            } else {
              @Suppress("DEPRECATION")
              vib.vibrate(pattern, 0)
            }
            activeVibrator = vib
          }
        }
      } catch (_: Throwable) {
      }
      val stopJob = Runnable { stopRingingInternal() }
      ringStopRunnable = stopJob
      ringHandler.postDelayed(stopJob, 48_000L)
    }
  }

  private fun stopRingingInternal() {
    ringStopRunnable?.let { ringHandler.removeCallbacks(it) }
    ringStopRunnable = null
    try {
      activeRingtone?.stop()
    } catch (_: Throwable) {
    }
    activeRingtone = null
    try {
      activeVibrator?.cancel()
    } catch (_: Throwable) {
    }
    activeVibrator = null
  }

  fun themedAccentColor(context: Context): Int {
    val theme = context.getSharedPreferences("dump_theme_prefs", Context.MODE_PRIVATE)
      .getString("theme", "phosphor")
    return when (theme) {
      "amber" -> Color.parseColor("#ffb000")
      "cyan" -> Color.parseColor("#3de8ff")
      "mono" -> Color.parseColor("#ffffff")
      else -> Color.parseColor("#39ff88")
    }
  }

  fun themedLauncherBitmap(context: Context): Bitmap? {
    val theme = context.getSharedPreferences("dump_theme_prefs", Context.MODE_PRIVATE)
      .getString("theme", "phosphor")
    val resId = when (theme) {
      "amber" -> R.mipmap.ic_launcher_amber
      "cyan" -> R.mipmap.ic_launcher_cyan
      "mono" -> R.mipmap.ic_launcher_mono
      else -> R.mipmap.ic_launcher
    }
    return try {
      // On API 26+, mipmap/ic_launcher* is an AdaptiveIconDrawable XML where BitmapFactory returns null.
      val drawable = ContextCompat.getDrawable(context, resId)
      if (drawable != null) {
        val size = 128
        val bmp = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bmp)
        drawable.setBounds(0, 0, size, size)
        drawable.draw(canvas)
        bmp
      } else {
        BitmapFactory.decodeResource(context.resources, resId)
      }
    } catch (t: Throwable) {
      Log.w(TAG, "Failed rendering themed launcher bitmap: ${t.message}")
      null
    }
  }

  /** Removes the old "Dump GPS Active" notification and its channel so it never appears again. */
  fun deleteLegacyGpsNotification(context: Context) {
    try {
      val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
      nm.cancel(LEGACY_GPS_NOTIF_ID)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        nm.deleteNotificationChannel(LEGACY_GPS_CHANNEL_ID)
      }
    } catch (_: Throwable) {
    }
  }

  fun ensureAllChannels(context: Context) {
    deleteLegacyGpsNotification(context)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return

    // 1. Minimal silent channel for OS-required background service anchor (no status bar icon, no GPS text)
    val bgSilent = NotificationChannel(
      BG_SILENT_CHANNEL_ID,
      "Background connection",
      NotificationManager.IMPORTANCE_MIN,
    ).apply {
      description = "Keeps dump connected in the background for live GPS, chats, and calls."
      setShowBadge(false)
      enableLights(false)
      enableVibration(false)
      setSound(null, null)
      lockscreenVisibility = Notification.VISIBILITY_SECRET
    }
    nm.createNotificationChannel(bgSilent)

    // 2. High-priority Chat notification channel
    val chatChannel = NotificationChannel(
      CHAT_CHANNEL_ID,
      "Chat Messages",
      NotificationManager.IMPORTANCE_HIGH,
    ).apply {
      description = "Direct and group chat messages"
      enableVibration(true)
      enableLights(true)
      setShowBadge(true)
      lockscreenVisibility = Notification.VISIBILITY_PRIVATE
    }
    nm.createNotificationChannel(chatChannel)

    // 3. High-priority Incoming Call channel with system ringtone & phone vibration
    // Delete legacy v1 channel if present so devices get fresh IMPORTANCE_HIGH + ringtone settings
    try {
      nm.deleteNotificationChannel(LEGACY_CALL_CHANNEL_ID)
    } catch (_: Throwable) {
    }
    val ringtoneUri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
    val ringAttrs = AudioAttributes.Builder()
      .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
      .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
      .build()
    val callChannel = NotificationChannel(
      CALL_CHANNEL_ID,
      "Incoming Calls",
      NotificationManager.IMPORTANCE_HIGH,
    ).apply {
      description = "Incoming voice and video calls"
      setSound(ringtoneUri, ringAttrs)
      enableVibration(true)
      vibrationPattern = longArrayOf(0, 800, 600, 800, 600)
      enableLights(true)
      setShowBadge(true)
      lockscreenVisibility = Notification.VISIBILITY_PUBLIC
      try {
        setBypassDnd(true)
      } catch (_: Throwable) {
      }
    }
    nm.createNotificationChannel(callChannel)
  }

  /**
   * Minimal silent notification required by Android to keep a foreground service alive.
   * No status bar icon (IMPORTANCE_MIN), hidden from lockscreen, no GPS live status published,
   * and swipe-dismissible on Android 14+.
   */
  fun buildSilentBackgroundNotification(context: Context): Notification {
    ensureAllChannels(context)
    val openIntent = Intent(context, MainActivity::class.java).apply {
      flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    val openPi = PendingIntent.getActivity(
      context,
      42072,
      openIntent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    val builder = NotificationCompat.Builder(context, BG_SILENT_CHANNEL_ID)
      .setSmallIcon(R.drawable.ic_stat_dump)
      .setColor(themedAccentColor(context))
      .setContentTitle("dump")
      .setSilent(true)
      .setOngoing(false)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .setVisibility(NotificationCompat.VISIBILITY_SECRET)
      .setCategory(NotificationCompat.CATEGORY_SERVICE)
      .setContentIntent(openPi)

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
      builder.setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_DEFERRED)
    }
    return builder.build()
  }

  fun showChatNotification(
    context: Context,
    title: String,
    body: String,
    channelId: String,
    isGroup: Boolean,
  ) {
    if (body.isBlank()) return
    try {
      ensureAllChannels(context)
      val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
      val reqCode = (channelId.hashCode() and 0x7fffffff) % 50000 + 10000
      val openIntent = Intent(context, MainActivity::class.java).apply {
        action = ACTION_OPEN_CHAT
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        putExtra(EXTRA_CHANNEL_ID, channelId)
        putExtra(EXTRA_CHANNEL_KIND, if (isGroup) "group" else "peer")
      }
      val openPi = PendingIntent.getActivity(
        context,
        reqCode,
        openIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )

      val notif = NotificationCompat.Builder(context, CHAT_CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_stat_dump)
        .setLargeIcon(themedLauncherBitmap(context))
        .setColor(themedAccentColor(context))
        .setContentTitle(title)
        .setContentText(body)
        .setStyle(NotificationCompat.BigTextStyle().bigText(body))
        .setCategory(NotificationCompat.CATEGORY_MESSAGE)
        .setPriority(NotificationCompat.PRIORITY_HIGH)
        .setDefaults(NotificationCompat.DEFAULT_ALL)
        .setAutoCancel(true)
        .setContentIntent(openPi)
        .build()

      nm.notify(reqCode, notif)
    } catch (t: Throwable) {
      Log.e(TAG, "showChatNotification failed: ${t.message}", t)
      CrashReporter.reportNonFatal(
        context,
        "android_notification",
        "showChatNotification failed: ${t.message}",
        t,
      )
    }
  }

  fun showIncomingCallNotification(
    context: Context,
    callId: String,
    fromUserId: String,
    fromDeviceId: String,
    fromCallsign: String,
    fromDeviceLabel: String,
    isVideo: Boolean,
  ): Boolean {
    return try {
      ensureAllChannels(context)
      acquireBriefWakeLock(context)
      activeCallNotifId = callId

      val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        ?: return false

      val openIntent = Intent(context, MainActivity::class.java).apply {
        action = ACTION_OPEN_CALL
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or
          Intent.FLAG_ACTIVITY_SINGLE_TOP or
          Intent.FLAG_ACTIVITY_CLEAR_TOP
        putExtra(EXTRA_CALL_ID, callId)
        putExtra(EXTRA_PEER_USER_ID, fromUserId)
        putExtra(EXTRA_FROM_DEVICE_ID, fromDeviceId)
      }
      val openPi = PendingIntent.getActivity(
        context,
        CALL_NOTIF_ID,
        openIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )

      val answerIntent = Intent(context, MainActivity::class.java).apply {
        action = ACTION_ANSWER_CALL
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or
          Intent.FLAG_ACTIVITY_SINGLE_TOP or
          Intent.FLAG_ACTIVITY_CLEAR_TOP
        putExtra(EXTRA_CALL_ID, callId)
        putExtra(EXTRA_PEER_USER_ID, fromUserId)
        putExtra(EXTRA_FROM_DEVICE_ID, fromDeviceId)
      }
      val answerPi = PendingIntent.getActivity(
        context,
        CALL_NOTIF_ID + 1,
        answerIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )

      val declineIntent = Intent(context, CallActionReceiver::class.java).apply {
        action = ACTION_DECLINE_CALL
        putExtra(EXTRA_CALL_ID, callId)
        putExtra(EXTRA_PEER_USER_ID, fromUserId)
        putExtra(EXTRA_FROM_DEVICE_ID, fromDeviceId)
      }
      val declinePi = PendingIntent.getBroadcast(
        context,
        CALL_NOTIF_ID + 2,
        declineIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )

      val who = if (fromDeviceLabel.isNotBlank()) {
        "@$fromCallsign ($fromDeviceLabel)"
      } else {
        "@$fromCallsign"
      }
      val subtitle = if (isVideo) "Incoming video call · E2EE" else "Incoming voice call · E2EE"
      val ringtoneUri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
      val themedBmp = themedLauncherBitmap(context)

      val builder = NotificationCompat.Builder(context, CALL_CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_stat_dump)
        .setColor(themedAccentColor(context))
        .setContentTitle(who)
        .setContentText(subtitle)
        .setCategory(NotificationCompat.CATEGORY_CALL)
        .setPriority(NotificationCompat.PRIORITY_MAX)
        .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        .setSound(ringtoneUri)
        .setVibrate(longArrayOf(0, 800, 600, 800, 600))
        .setOngoing(true)
        .setAutoCancel(false)
        .setTimeoutAfter(50_000L)
        .setContentIntent(openPi)
        .setFullScreenIntent(openPi, true)

      if (themedBmp != null) {
        builder.setLargeIcon(themedBmp)
      }

      // Use native Android CallStyle on API 31+ for guaranteed high-priority call heads-up & lockscreen UI
      val appliedCallStyle = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        try {
          val personBuilder = Person.Builder()
            .setName(who)
            .setImportant(true)
          if (themedBmp != null) {
            personBuilder.setIcon(IconCompat.createWithBitmap(themedBmp))
          }
          val style = NotificationCompat.CallStyle.forIncomingCall(
            personBuilder.build(),
            declinePi,
            answerPi,
          ).setIsVideo(isVideo)
          builder.setStyle(style)
          true
        } catch (t: Throwable) {
          Log.w(TAG, "CallStyle setup failed, using standard call actions: ${t.message}")
          false
        }
      } else {
        false
      }

      if (!appliedCallStyle) {
        builder
          .addAction(android.R.drawable.ic_menu_call, "ANSWER", answerPi)
          .addAction(android.R.drawable.ic_menu_close_clear_cancel, "DECLINE", declinePi)
      }

      val notif = builder.build()
      // Keep ringing until answered, declined, cancelled, or timed out
      notif.flags = notif.flags or Notification.FLAG_INSISTENT
      nm.notify(CALL_NOTIF_ID, notif)
      Log.i(TAG, "Posted incoming call notification for call=$callId from=$who (callStyle=$appliedCallStyle)")

      val enabled = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
        nm.areNotificationsEnabled()
      } else {
        true
      }
      val channelAllowed = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        val ch = nm.getNotificationChannel(CALL_CHANNEL_ID)
        ch == null || ch.importance != NotificationManager.IMPORTANCE_NONE
      } else {
        true
      }
      enabled && channelAllowed
    } catch (t: Throwable) {
      Log.e(TAG, "showIncomingCallNotification failed: ${t.message}", t)
      CrashReporter.reportNonFatal(
        context,
        "android_notification",
        "showIncomingCallNotification failed: ${t.message}",
        t,
      )
      false
    }
  }

  fun cancelIncomingCallNotification(context: Context, callId: String? = null) {
    try {
      if (callId != null && activeCallNotifId != null && activeCallNotifId != callId) {
        return
      }
      activeCallNotifId = null
      ringHandler.post { stopRingingInternal() }
      val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
      nm.cancel(CALL_NOTIF_ID)
    } catch (t: Throwable) {
      Log.w(TAG, "cancelIncomingCallNotification failed: ${t.message}")
    }
  }

  @Suppress("DEPRECATION")
  private fun acquireBriefWakeLock(context: Context) {
    try {
      val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return
      val wl = try {
        pm.newWakeLock(
          PowerManager.SCREEN_BRIGHT_WAKE_LOCK or
            PowerManager.ACQUIRE_CAUSES_WAKEUP or
            PowerManager.ON_AFTER_RELEASE,
          "dump:incoming_call_wake",
        )
      } catch (_: Throwable) {
        pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dump:incoming_call_wake_partial")
      }
      wl.setReferenceCounted(false)
      wl.acquire(6_000L)
    } catch (t: Throwable) {
      Log.w(TAG, "acquireBriefWakeLock failed: ${t.message}")
    }
  }
}
