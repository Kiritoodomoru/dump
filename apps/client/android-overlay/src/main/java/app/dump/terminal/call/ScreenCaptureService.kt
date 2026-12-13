package app.dump.terminal.call

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.SystemClock
import android.util.Base64
import android.util.DisplayMetrics
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import app.dump.terminal.MainActivity
import java.io.ByteArrayOutputStream
import kotlin.math.max
import kotlin.math.roundToInt

class ScreenCaptureService : Service() {

  companion object {
    const val CHANNEL_ID = "dump_screen_share"
    const val NOTIFICATION_ID = 4208
    const val ACTION_START = "app.dump.terminal.action.START_SCREEN_SHARE"
    const val ACTION_STOP = "app.dump.terminal.action.STOP_SCREEN_SHARE"
    const val EXTRA_RESULT_CODE = "result_code"
    const val EXTRA_RESULT_DATA = "result_data"

    @Volatile var isRunning: Boolean = false
    @Volatile var onFrameCallback: ((String, Int, Int) -> Unit)? = null
    @Volatile var onStoppedCallback: (() -> Unit)? = null

    fun stop(context: Context) {
      val intent = Intent(context, ScreenCaptureService::class.java).apply {
        action = ACTION_STOP
      }
      try {
        context.startService(intent)
      } catch (_: Exception) {
        try {
          context.stopService(Intent(context, ScreenCaptureService::class.java))
        } catch (_: Exception) {
        }
      }
    }
  }

  private var mediaProjection: MediaProjection? = null
  private var virtualDisplay: VirtualDisplay? = null
  private var imageReader: ImageReader? = null
  private var captureThread: HandlerThread? = null
  private var captureHandler: Handler? = null
  private var lastFrameEmitMs: Long = 0L

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (intent?.action == ACTION_STOP) {
      teardownCapture()
      stopSelf()
      return START_NOT_STICKY
    }

    val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
      ?: Activity.RESULT_CANCELED
    @Suppress("DEPRECATION")
    val resultData: Intent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      intent?.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
    } else {
      intent?.getParcelableExtra(EXTRA_RESULT_DATA)
    }

    if (resultCode != Activity.RESULT_OK || resultData == null) {
      teardownCapture()
      stopSelf()
      return START_NOT_STICKY
    }

    ensureNotificationChannel()
    val notification = buildNotification()
    try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        startForeground(
          NOTIFICATION_ID,
          notification,
          ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
        )
      } else {
        startForeground(NOTIFICATION_ID, notification)
      }
    } catch (_: Exception) {
      stopSelf()
      return START_NOT_STICKY
    }

    startProjection(resultCode, resultData)
    return START_NOT_STICKY
  }

  private fun startProjection(resultCode: Int, data: Intent) {
    teardownCapture(notifyStopped = false)
    val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
    if (mgr == null) {
      stopSelf()
      return
    }

    val proj = try {
      mgr.getMediaProjection(resultCode, data)
    } catch (_: Exception) {
      null
    }
    if (proj == null) {
      stopSelf()
      return
    }

    val thread = HandlerThread("DumpScreenCapture").apply { start() }
    val handler = Handler(thread.looper)
    captureThread = thread
    captureHandler = handler
    mediaProjection = proj

    proj.registerCallback(object : MediaProjection.Callback() {
      override fun onStop() {
        teardownCapture()
        stopSelf()
      }
    }, handler)

    val (rawW, rawH, densityDpi) = getDisplaySize()
    val maxDim = 720.0
    val scale = minOf(1.0, maxDim / max(rawW, rawH).toDouble())
    val capW = ((rawW * scale).roundToInt() and 1.inv()).coerceAtLeast(240)
    val capH = ((rawH * scale).roundToInt() and 1.inv()).coerceAtLeast(240)

    val reader = ImageReader.newInstance(capW, capH, PixelFormat.RGBA_8888, 2)
    imageReader = reader
    isRunning = true

    reader.setOnImageAvailableListener({ r ->
      val img = try {
        r.acquireLatestImage()
      } catch (_: Exception) {
        null
      } ?: return@setOnImageAvailableListener

      try {
        val now = SystemClock.elapsedRealtime()
        if (now - lastFrameEmitMs < 80L) {
          return@setOnImageAvailableListener
        }
        val plane = img.planes[0]
        val buffer = plane.buffer
        val pixelStride = plane.pixelStride
        val rowStride = plane.rowStride
        val rowPadding = rowStride - pixelStride * capW
        val paddedW = capW + rowPadding / pixelStride

        val rawBmp = Bitmap.createBitmap(paddedW, capH, Bitmap.Config.ARGB_8888)
        rawBmp.copyPixelsFromBuffer(buffer)
        val cropped = if (paddedW != capW) {
          Bitmap.createBitmap(rawBmp, 0, 0, capW, capH).also { rawBmp.recycle() }
        } else {
          rawBmp
        }

        val out = ByteArrayOutputStream()
        cropped.compress(Bitmap.CompressFormat.JPEG, 58, out)
        cropped.recycle()

        val b64 = Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
        lastFrameEmitMs = now
        onFrameCallback?.invoke(b64, capW, capH)
      } catch (_: Exception) {
      } finally {
        try {
          img.close()
        } catch (_: Exception) {
        }
      }
    }, handler)

    virtualDisplay = proj.createVirtualDisplay(
      "DumpScreenShare",
      capW,
      capH,
      densityDpi,
      DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
      reader.surface,
      null,
      handler,
    )
  }

  private fun getDisplaySize(): Triple<Int, Int, Int> {
    val wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val bounds = wm.currentWindowMetrics.bounds
      val dpi = resources.displayMetrics.densityDpi.coerceAtLeast(160)
      Triple(bounds.width().coerceAtLeast(360), bounds.height().coerceAtLeast(360), dpi)
    } else {
      val metrics = DisplayMetrics()
      @Suppress("DEPRECATION")
      wm.defaultDisplay.getRealMetrics(metrics)
      Triple(
        metrics.widthPixels.coerceAtLeast(360),
        metrics.heightPixels.coerceAtLeast(360),
        metrics.densityDpi.coerceAtLeast(160),
      )
    }
  }

  private fun teardownCapture(notifyStopped: Boolean = true) {
    val wasRunning = isRunning
    isRunning = false
    try {
      virtualDisplay?.release()
    } catch (_: Exception) {
    }
    virtualDisplay = null

    try {
      imageReader?.setOnImageAvailableListener(null, null)
      imageReader?.close()
    } catch (_: Exception) {
    }
    imageReader = null

    try {
      mediaProjection?.stop()
    } catch (_: Exception) {
    }
    mediaProjection = null

    try {
      captureThread?.quitSafely()
    } catch (_: Exception) {
    }
    captureThread = null
    captureHandler = null

    if (notifyStopped && wasRunning) {
      onStoppedCallback?.invoke()
    }
  }

  override fun onDestroy() {
    teardownCapture()
    super.onDestroy()
  }

  private fun ensureNotificationChannel() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val mgr = getSystemService(NotificationManager::class.java)
      val ch = NotificationChannel(
        CHANNEL_ID,
        "Dump Screen Sharing",
        NotificationManager.IMPORTANCE_LOW,
      ).apply {
        description = "Active while sharing your screen in a Dump call"
      }
      mgr.createNotificationChannel(ch)
    }
  }

  private fun buildNotification(): Notification {
    val openIntent = Intent(this, MainActivity::class.java).apply {
      flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
    }
    val openPi = PendingIntent.getActivity(
      this,
      0,
      openIntent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
    return NotificationCompat.Builder(this, CHANNEL_ID)
      .setSmallIcon(android.R.drawable.ic_menu_camera)
      .setContentTitle("Dump Screen Sharing")
      .setContentText("Sharing your screen in an encrypted call")
      .setOngoing(true)
      .setContentIntent(openPi)
      .build()
  }
}
