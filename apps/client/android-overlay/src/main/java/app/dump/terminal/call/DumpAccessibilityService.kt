package app.dump.terminal.call

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Context
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.util.DisplayMetrics
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import org.json.JSONObject

class DumpAccessibilityService : AccessibilityService() {

  companion object {
    @Volatile var instance: DumpAccessibilityService? = null
    @Volatile var consentAllowed: Boolean = false
  }

  override fun onServiceConnected() {
    super.onServiceConnected()
    instance = this
  }

  override fun onAccessibilityEvent(event: AccessibilityEvent?) {
    // Only acts on explicit remote input events when user consent is active.
  }

  override fun onInterrupt() {
    // No-op
  }

  override fun onDestroy() {
    if (instance === this) {
      instance = null
    }
    consentAllowed = false
    super.onDestroy()
  }

  private fun displaySize(): Pair<Float, Float> {
    val wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val b = wm.currentWindowMetrics.bounds
      Pair(b.width().toFloat().coerceAtLeast(1f), b.height().toFloat().coerceAtLeast(1f))
    } else {
      val dm = DisplayMetrics()
      @Suppress("DEPRECATION")
      wm.defaultDisplay.getRealMetrics(dm)
      Pair(dm.widthPixels.toFloat().coerceAtLeast(1f), dm.heightPixels.toFloat().coerceAtLeast(1f))
    }
  }

  fun handleRemoteInput(jsonStr: String): Boolean {
    if (!consentAllowed) return false
    val obj = try {
      JSONObject(jsonStr)
    } catch (_: Exception) {
      return false
    }

    val kind = obj.optString("kind", "")
    val (w, h) = displaySize()
    val nx = obj.optDouble("nx", 0.5).coerceIn(0.0, 1.0).toFloat()
    val ny = obj.optDouble("ny", 0.5).coerceIn(0.0, 1.0).toFloat()
    val x = (nx * w).coerceIn(1f, w - 1f)
    val y = (ny * h).coerceIn(1f, h - 1f)

    return when (kind) {
      "click" -> dispatchTap(x, y, 60L)
      "dblclick" -> {
        dispatchTap(x, y, 50L)
        android.os.Handler(mainLooper).postDelayed({ dispatchTap(x, y, 50L) }, 110L)
        true
      }
      "swipe" -> {
        val endNx = obj.optDouble("end_nx", nx.toDouble()).coerceIn(0.0, 1.0).toFloat()
        val endNy = obj.optDouble("end_ny", ny.toDouble()).coerceIn(0.0, 1.0).toFloat()
        val ex = (endNx * w).coerceIn(1f, w - 1f)
        val ey = (endNy * h).coerceIn(1f, h - 1f)
        val dur = obj.optLong("duration_ms", 260L).coerceIn(80L, 1200L)
        dispatchSwipe(x, y, ex, ey, dur)
      }
      "scroll" -> {
        val dx = obj.optDouble("dx", 0.0).toFloat()
        val dy = obj.optDouble("dy", 0.0).toFloat()
        val shiftX = (-dx * 1.4f).coerceIn(-w * 0.35f, w * 0.35f)
        val shiftY = (-dy * 1.4f).coerceIn(-h * 0.35f, h * 0.35f)
        val ex = (x + shiftX).coerceIn(1f, w - 1f)
        val ey = (y + shiftY).coerceIn(1f, h - 1f)
        dispatchSwipe(x, y, ex, ey, 180L)
      }
      "nav" -> {
        when (obj.optString("action", "")) {
          "back" -> performGlobalAction(GLOBAL_ACTION_BACK)
          "home" -> performGlobalAction(GLOBAL_ACTION_HOME)
          "recents" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
          else -> false
        }
      }
      "text" -> {
        val text = obj.optString("text", "")
        if (text.isNotEmpty()) injectTextIntoFocus(text, backspace = false) else false
      }
      "key" -> {
        val action = obj.optString("action", "press")
        if (action == "up") return true
        when (val k = obj.optString("key", "")) {
          "Backspace" -> injectTextIntoFocus("", backspace = true)
          "Escape" -> performGlobalAction(GLOBAL_ACTION_BACK)
          "Enter" -> {
            val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            if (focused != null) {
              val ok = focused.performAction(AccessibilityNodeInfo.ACTION_CLICK)
              focused.recycle()
              ok
            } else false
          }
          else -> {
            if (k.length == 1 && !obj.optBoolean("ctrl", false) && !obj.optBoolean("meta", false)) {
              injectTextIntoFocus(k, backspace = false)
            } else {
              false
            }
          }
        }
      }
      else -> false
    }
  }

  private fun dispatchTap(x: Float, y: Float, durationMs: Long): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return false
    val path = Path().apply { moveTo(x, y) }
    val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
    val gesture = GestureDescription.Builder().addStroke(stroke).build()
    return dispatchGesture(gesture, null, null)
  }

  private fun dispatchSwipe(x1: Float, y1: Float, x2: Float, y2: Float, durationMs: Long): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return false
    val path = Path().apply {
      moveTo(x1, y1)
      lineTo(x2, y2)
    }
    val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
    val gesture = GestureDescription.Builder().addStroke(stroke).build()
    return dispatchGesture(gesture, null, null)
  }

  private fun injectTextIntoFocus(appendText: String, backspace: Boolean): Boolean {
    val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return false
    try {
      val current = focused.text?.toString() ?: ""
      val updated = if (backspace) {
        if (current.isNotEmpty()) current.dropLast(1) else ""
      } else {
        current + appendText
      }
      val args = Bundle().apply {
        putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, updated)
      }
      return focused.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    } finally {
      focused.recycle()
    }
  }
}
