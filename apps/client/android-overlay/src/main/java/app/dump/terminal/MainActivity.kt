package app.dump.terminal

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.ActivityManager
import android.app.KeyguardManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import app.dump.terminal.call.DumpAccessibilityService
import app.dump.terminal.call.ScreenCaptureService
import app.dump.terminal.location.BackgroundLocationBridge
import app.dump.terminal.location.BackgroundLocationService
import app.dump.terminal.location.DumpNotificationHelper
import app.dump.terminal.updater.ApkInstaller
import app.dump.terminal.updater.ApkUpdateNotifier
import app.dump.terminal.updater.DeltaUpdateProgress
import app.dump.terminal.updater.DeltaUpdater
import app.dump.terminal.updater.ReadyApkUpdate
import app.dump.terminal.updater.UpdateRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File

class MainActivity : TauriActivity() {
  var pendingApkPath: String? = null
  private var appWebView: WebView? = null
  private var fallbackLocationManager: LocationManager? = null
  private var fallbackLocationListener: LocationListener? = null
  private var pendingStartLocation: Boolean = false
  private var askedBackgroundPermission: Boolean = false
  private var updateBannerView: View? = null
  private var dismissedUpdateVersionCode: Int? = null
  private var imeWasVisible: Boolean = false
  private var callAudioFocusRequest: AudioFocusRequest? = null
  private var inCallAudioMode: Boolean = false
  private var screenCaptureLauncher: ActivityResultLauncher<Intent>? = null
  @Volatile
  private var pendingCallActionJson: String? = null
  @Volatile
  private var pendingOpenChannelJson: String? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)

    WindowCompat.setDecorFitsSystemWindows(window, true)
    val savedTheme = getSharedPreferences("dump_theme_prefs", Context.MODE_PRIVATE)
      .getString("theme", "phosphor") ?: "phosphor"
    applyAndroidThemeChrome(savedTheme)

    val contentView = findViewById<android.view.View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(contentView) { view, insets ->
      val bars = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      val imeVisible = insets.isVisible(WindowInsetsCompat.Type.ime())
      if (imeWasVisible && !imeVisible) {
        // User dismissed the Android soft keyboard: blur active input so background UI
        // re-renders never re-focus it and pop the keyboard back up unexpectedly.
        appWebView?.post {
          appWebView?.evaluateJavascript(
            "if (document.activeElement && document.activeElement.blur) { document.activeElement.blur(); }",
            null,
          )
        }
      }
      imeWasVisible = imeVisible
      insets
    }

    val permsToRequest = mutableListOf<String>()
    val fine = ContextCompat.checkSelfPermission(this, Manifest.permission.ACCESS_FINE_LOCATION)
    if (fine != PackageManager.PERMISSION_GRANTED) {
      permsToRequest.add(Manifest.permission.ACCESS_FINE_LOCATION)
      permsToRequest.add(Manifest.permission.ACCESS_COARSE_LOCATION)
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      val notif = ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
      if (notif != PackageManager.PERMISSION_GRANTED) {
        permsToRequest.add(Manifest.permission.POST_NOTIFICATIONS)
      }
    }
    if (permsToRequest.isNotEmpty()) {
      ActivityCompat.requestPermissions(
        this,
        permsToRequest.toTypedArray(),
        1001,
      )
    }

    BackgroundLocationBridge.initContext(applicationContext)
    DumpNotificationHelper.ensureAllChannels(this)
    ApkUpdateNotifier.ensureChannel(this)
    UpdateRepository.enqueueBackgroundUpdate(this)
    observeReadyUpdates()
    handleInstallIntent(intent)
    handleNotificationIntent(intent)

    // Wire UI callbacks for the persistent background GPS service
    BackgroundLocationService.onLocationCallback = { loc ->
      dispatchLocationToWebView(loc)
    }
    BackgroundLocationService.onErrorCallback = { msg ->
      dispatchLocationErrorToWebView(msg)
    }
    BackgroundLocationService.onStoppedCallback = {
      dispatchLocationStoppedToWebView()
    }

    screenCaptureLauncher = registerForActivityResult(
      ActivityResultContracts.StartActivityForResult()
    ) { res ->
      val data = res.data
      if (res.resultCode == Activity.RESULT_OK && data != null) {
        val svcIntent = Intent(this, ScreenCaptureService::class.java).apply {
          action = ScreenCaptureService.ACTION_START
          putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, res.resultCode)
          putExtra(ScreenCaptureService.EXTRA_RESULT_DATA, data)
        }
        try {
          if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(svcIntent)
          } else {
            startService(svcIntent)
          }
          dispatchScreenResultToWebView(true, "")
        } catch (e: Exception) {
          dispatchScreenResultToWebView(false, e.message ?: "Failed to start screen share")
        }
      } else {
        dispatchScreenResultToWebView(false, "Screen sharing permission denied")
      }
    }

    ScreenCaptureService.onFrameCallback = { b64, w, h ->
      val webView = appWebView
      if (webView != null) {
        val js = "window.__dumpAndroidScreenFrame && window.__dumpAndroidScreenFrame('$b64', $w, $h);"
        webView.post { webView.evaluateJavascript(js, null) }
      }
    }
    ScreenCaptureService.onStoppedCallback = {
      val webView = appWebView
      if (webView != null) {
        val js = "window.__dumpAndroidScreenStopped && window.__dumpAndroidScreenStopped();"
        webView.post { webView.evaluateJavascript(js, null) }
      }
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    if (intent.action == ACTION_STOP_REMOTE_CONTROL) {
      triggerAndroidRemoteEmergencyStop()
      return
    }
    handleInstallIntent(intent)
    handleNotificationIntent(intent)
  }

  override fun onResume() {
    super.onResume()
    BackgroundLocationBridge.setUiActive(this, true)
    // Auto-arm background service if user already has a saved profile on disk (e.g. after app upgrade)
    if (!BackgroundLocationBridge.shouldRunBackground(this)) {
      val hasProfile = File(filesDir, "profile_default.json").exists() ||
        (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && File(dataDir, "profile_default.json").exists())
      if (hasProfile) {
        BackgroundLocationBridge.setRelayEnabled(this, true)
      }
    }
    // Start/revive persistent background relay & GPS service safely in foreground
    if (BackgroundLocationBridge.shouldRunBackground(this)) {
      BackgroundLocationBridge.startBackgroundService(this)
      BackgroundLocationBridge.ensureConnected(applicationContext)
      if (BackgroundLocationBridge.isEnabled(this) && hasLocationPermission()) {
        Handler(Looper.getMainLooper()).postDelayed({
          if (BackgroundLocationBridge.isEnabled(this) && !BackgroundLocationService.isGpsTracking) {
            startForegroundFallbackLocation()
          }
        }, 1500L)
      }
    }
    // Wake WebView so any buffered background call signals are picked up right away
    appWebView?.post {
      appWebView?.evaluateJavascript(
        "window.__dumpAndroidAppResumed && window.__dumpAndroidAppResumed();",
        null,
      )
    }
    val pending = UpdateRepository.pendingInstallApkPath ?: pendingApkPath
    if (pending != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && packageManager.canRequestPackageInstalls()) {
      UpdateRepository.pendingInstallApkPath = null
      pendingApkPath = null
      launchApkInstaller(pending)
    }
  }

  override fun onPause() {
    BackgroundLocationBridge.setUiActive(this, false)
    stopForegroundFallbackLocation()
    super.onPause()
  }

  override fun onDestroy() {
    DumpAccessibilityService.consentAllowed = false
    hideAndroidRemoteActiveNotification()
    ScreenCaptureService.onFrameCallback = null
    ScreenCaptureService.onStoppedCallback = null
    if (ScreenCaptureService.isRunning) {
      ScreenCaptureService.stop(this)
    }
    exitCallAudioMode()
    BackgroundLocationBridge.setUiActive(this, false)
    stopForegroundFallbackLocation()
    BackgroundLocationService.onLocationCallback = null
    BackgroundLocationService.onErrorCallback = null
    BackgroundLocationService.onStoppedCallback = null
    // Intentionally keep BackgroundLocationService running so live GPS, chat, and calls keep working when closed!
    super.onDestroy()
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    appWebView = webView
    webView.addJavascriptInterface(AndroidUpdaterBridge(this), "DumpAndroidUpdater")
    webView.addJavascriptInterface(AndroidLocationBridge(this), "DumpAndroidLocation")
    webView.addJavascriptInterface(AndroidHapticsBridge(this, webView), "DumpAndroidHaptics")
    webView.addJavascriptInterface(AndroidCallBridge(this), "DumpAndroidCall")
    webView.addJavascriptInterface(AndroidScreenBridge(this), "DumpAndroidScreen")
    webView.addJavascriptInterface(AndroidRemoteBridge(this), "DumpAndroidRemote")
    webView.addJavascriptInterface(AndroidThemeBridge(this), "DumpAndroidTheme")
  }

  private fun normalizeThemeName(raw: String?): String = when (raw?.trim()?.lowercase()) {
    "amber" -> "amber"
    "cyan" -> "cyan"
    "mono" -> "mono"
    else -> "phosphor"
  }

  private fun applyAndroidThemeChrome(themeRaw: String) {
    val theme = normalizeThemeName(themeRaw)
    val bgColor = when (theme) {
      "amber" -> Color.parseColor("#090603")
      "cyan" -> Color.parseColor("#04080b")
      "mono" -> Color.parseColor("#090909")
      else -> Color.parseColor("#050806")
    }
    @Suppress("DEPRECATION")
    window.statusBarColor = bgColor
    @Suppress("DEPRECATION")
    window.navigationBarColor = bgColor

    try {
      val iconRes = when (theme) {
        "amber" -> R.mipmap.ic_launcher_amber
        "cyan" -> R.mipmap.ic_launcher_cyan
        "mono" -> R.mipmap.ic_launcher_mono
        else -> R.mipmap.ic_launcher
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
        setTaskDescription(ActivityManager.TaskDescription("dump", iconRes, bgColor))
      } else {
        @Suppress("DEPRECATION")
        val bmp = BitmapFactory.decodeResource(resources, iconRes)
        @Suppress("DEPRECATION")
        setTaskDescription(ActivityManager.TaskDescription("dump", bmp, bgColor))
      }
    } catch (_: Throwable) {
    }
  }

  fun applyAndroidTheme(themeRaw: String) {
    val theme = normalizeThemeName(themeRaw)
    getSharedPreferences("dump_theme_prefs", Context.MODE_PRIVATE)
      .edit()
      .putString("theme", theme)
      .apply()
    applyAndroidThemeChrome(theme)

    val aliases = mapOf(
      "phosphor" to "$packageName.LauncherPhosphor",
      "amber" to "$packageName.LauncherAmber",
      "cyan" to "$packageName.LauncherCyan",
      "mono" to "$packageName.LauncherMono",
    )
    val targetAlias = aliases[theme] ?: return
    val pm = packageManager
    try {
      val targetComp = ComponentName(this, targetAlias)
      val currentState = pm.getComponentEnabledSetting(targetComp)
      val isAlreadyActive = currentState == PackageManager.COMPONENT_ENABLED_STATE_ENABLED ||
        (theme == "phosphor" && currentState == PackageManager.COMPONENT_ENABLED_STATE_DEFAULT &&
          aliases.filterKeys { it != "phosphor" }.values.all {
            val st = pm.getComponentEnabledSetting(ComponentName(this, it))
            st == PackageManager.COMPONENT_ENABLED_STATE_DISABLED ||
              st == PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
          })
      if (isAlreadyActive) return

      // Enable the new alias first so the app is never left without a launcher entry
      pm.setComponentEnabledSetting(
        targetComp,
        PackageManager.COMPONENT_ENABLED_STATE_ENABLED,
        PackageManager.DONT_KILL_APP,
      )
      for ((key, clsName) in aliases) {
        if (key == theme) continue
        val comp = ComponentName(this, clsName)
        if (pm.getComponentEnabledSetting(comp) != PackageManager.COMPONENT_ENABLED_STATE_DISABLED) {
          pm.setComponentEnabledSetting(
            comp,
            PackageManager.COMPONENT_ENABLED_STATE_DISABLED,
            PackageManager.DONT_KILL_APP,
          )
        }
      }
    } catch (_: Throwable) {
    }
  }

  fun requestAndroidScreenShare() {
    val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
    val launcher = screenCaptureLauncher
    if (mgr == null || launcher == null) {
      dispatchScreenResultToWebView(false, "MediaProjection unavailable on this device")
      return
    }
    try {
      launcher.launch(mgr.createScreenCaptureIntent())
    } catch (e: Exception) {
      dispatchScreenResultToWebView(false, e.message ?: "Unable to launch screen capture prompt")
    }
  }

  fun stopAndroidScreenShare() {
    ScreenCaptureService.stop(this)
  }

  private fun dispatchScreenResultToWebView(ok: Boolean, error: String) {
    val webView = appWebView ?: return
    val safeErr = JSONObject.quote(error)
    val js = "window.__dumpAndroidScreenResult && window.__dumpAndroidScreenResult($ok, $safeErr);"
    webView.post { webView.evaluateJavascript(js, null) }
  }

  fun openAndroidAccessibilitySettings() {
    try {
      Toast.makeText(
        this,
        "Enable \"Dump Remote Control\" to allow consensual remote control",
        Toast.LENGTH_LONG,
      ).show()
      val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK
      }
      startActivity(intent)
    } catch (_: Exception) {
    }
  }

  fun showAndroidRemoteActiveNotification(peerLabel: String) {
    try {
      val mgr = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        val ch = NotificationChannel(
          REMOTE_NOTIF_CHANNEL_ID,
          "Dump Remote Control Alert",
          NotificationManager.IMPORTANCE_HIGH,
        ).apply {
          description = "Floating alert while another device has remote control"
        }
        mgr.createNotificationChannel(ch)
      }
      val stopIntent = Intent(this, MainActivity::class.java).apply {
        action = ACTION_STOP_REMOTE_CONTROL
        flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
      }
      val stopPi = PendingIntent.getActivity(
        this,
        4209,
        stopIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )
      val who = if (peerLabel.isNotBlank()) "@$peerLabel" else "Peer"
      val notif = NotificationCompat.Builder(this, REMOTE_NOTIF_CHANNEL_ID)
        .setSmallIcon(android.R.drawable.ic_dialog_alert)
        .setContentTitle("Remote Control Active ($who)")
        .setContentText("Tap here or STOP REMOTE anytime to revoke control immediately")
        .setPriority(NotificationCompat.PRIORITY_HIGH)
        .setCategory(NotificationCompat.CATEGORY_ALARM)
        .setOngoing(true)
        .setContentIntent(stopPi)
        .addAction(android.R.drawable.ic_menu_close_clear_cancel, "STOP REMOTE", stopPi)
        .build()
      mgr.notify(REMOTE_NOTIF_ID, notif)
    } catch (_: Exception) {
    }
  }

  fun hideAndroidRemoteActiveNotification() {
    try {
      val mgr = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
      mgr.cancel(REMOTE_NOTIF_ID)
    } catch (_: Exception) {
    }
  }

  private fun triggerAndroidRemoteEmergencyStop() {
    DumpAccessibilityService.consentAllowed = false
    hideAndroidRemoteActiveNotification()
    val webView = appWebView ?: return
    webView.post {
      webView.evaluateJavascript(
        "window.__dumpAndroidRemoteEmergencyStop && window.__dumpAndroidRemoteEmergencyStop();",
        null,
      )
    }
  }

  companion object {
    const val ACTION_STOP_REMOTE_CONTROL = "app.dump.terminal.action.STOP_REMOTE_CONTROL"
    const val REMOTE_NOTIF_CHANNEL_ID = "dump_remote_active"
    const val REMOTE_NOTIF_ID = 4209
  }

  fun enterCallAudioMode(speakerOn: Boolean) {
    try {
      window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      val am = getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        val attrs = AudioAttributes.Builder()
          .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
          .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
          .build()
        val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
          .setAudioAttributes(attrs)
          .setAcceptsDelayedFocusGain(false)
          .build()
        callAudioFocusRequest = req
        am.requestAudioFocus(req)
      } else {
        @Suppress("DEPRECATION")
        am.requestAudioFocus(null, AudioManager.STREAM_VOICE_CALL, AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
      }
      am.mode = AudioManager.MODE_IN_COMMUNICATION
      inCallAudioMode = true
      setCallSpeakerphone(speakerOn)
    } catch (_: Exception) {
    }
  }

  fun setCallSpeakerphone(enabled: Boolean) {
    try {
      val am = getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        val targetType = if (enabled) {
          AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
        } else {
          AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
        }
        val targetDev = am.availableCommunicationDevices.firstOrNull { it.type == targetType }
        if (targetDev != null) {
          am.setCommunicationDevice(targetDev)
        } else if (!enabled) {
          am.clearCommunicationDevice()
        }
      }
      @Suppress("DEPRECATION")
      am.isSpeakerphoneOn = enabled
    } catch (_: Exception) {
    }
  }

  fun exitCallAudioMode() {
    try {
      window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      if (!inCallAudioMode) return
      inCallAudioMode = false
      val am = getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        am.clearCommunicationDevice()
      }
      @Suppress("DEPRECATION")
      am.isSpeakerphoneOn = false
      am.mode = AudioManager.MODE_NORMAL
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        callAudioFocusRequest?.let { am.abandonAudioFocusRequest(it) }
        callAudioFocusRequest = null
      } else {
        @Suppress("DEPRECATION")
        am.abandonAudioFocus(null)
      }
    } catch (_: Exception) {
    }
  }

  override fun onRequestPermissionsResult(
    requestCode: Int,
    permissions: Array<out String>,
    grantResults: IntArray,
  ) {
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    if (requestCode == 1001) {
      if (pendingStartLocation) {
        pendingStartLocation = false
        if (hasLocationPermission()) {
          startLocationUpdates()
        } else {
          dispatchLocationErrorToWebView(
            "Location permission denied. Allow Location access for Dump in Android Settings."
          )
        }
      } else if (hasLocationPermission() && BackgroundLocationBridge.shouldRunBackground(this)) {
        BackgroundLocationBridge.startBackgroundService(this, enableGps = true)
      }
    }
  }

  private fun hasLocationPermission(): Boolean {
    val fine = ContextCompat.checkSelfPermission(this, Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
    val coarse = ContextCompat.checkSelfPermission(this, Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED
    return fine || coarse
  }

  @SuppressLint("MissingPermission")
  fun startLocationUpdates() {
    if (!hasLocationPermission()) {
      pendingStartLocation = true
      ActivityCompat.requestPermissions(
        this,
        arrayOf(
          Manifest.permission.ACCESS_FINE_LOCATION,
          Manifest.permission.ACCESS_COARSE_LOCATION,
        ),
        1001,
      )
      return
    }

    // Start the persistent foreground location service + WorkManager backup immediately
    BackgroundLocationService.onLocationCallback = { loc ->
      dispatchLocationToWebView(loc)
    }
    BackgroundLocationService.onErrorCallback = { msg ->
      dispatchLocationErrorToWebView(msg)
    }
    BackgroundLocationService.onStoppedCallback = {
      dispatchLocationStoppedToWebView()
    }
    BackgroundLocationBridge.startServiceAndWorker(this)

    // Fallback: if OEM battery/FGS restrictions block BackgroundLocationService, keep live GPS running in foreground
    Handler(Looper.getMainLooper()).postDelayed({
      if (BackgroundLocationBridge.isEnabled(this) && !BackgroundLocationService.isGpsTracking) {
        startForegroundFallbackLocation()
      }
    }, 1500L)

    // On Android 10+, prompt once (after service starts) for "Allow all the time" so background GPS survives OEM kills
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
      !BackgroundLocationBridge.hasBackgroundLocationPermission(this) &&
      !askedBackgroundPermission
    ) {
      askedBackgroundPermission = true
      Handler(Looper.getMainLooper()).postDelayed({
        if (!isFinishing && !isDestroyed && !BackgroundLocationBridge.hasBackgroundLocationPermission(this)) {
          Toast.makeText(
            this,
            "Select 'Allow all the time' so Dump GPS keeps updating even when closed.",
            Toast.LENGTH_LONG,
          ).show()
          ActivityCompat.requestPermissions(
            this,
            arrayOf(Manifest.permission.ACCESS_BACKGROUND_LOCATION),
            1002,
          )
        }
      }, 2500L)
    }
  }

  @SuppressLint("MissingPermission")
  private fun startForegroundFallbackLocation() {
    if (!hasLocationPermission()) return
    stopForegroundFallbackLocation()
    val lm = getSystemService(Context.LOCATION_SERVICE) as? LocationManager ?: return
    fallbackLocationManager = lm
    val listener = object : LocationListener {
      override fun onLocationChanged(location: Location) {
        lifecycleScope.launch(Dispatchers.IO) {
          BackgroundLocationBridge.publish(applicationContext, location)
        }
        dispatchLocationToWebView(location)
      }
    }
    fallbackLocationListener = listener
    val providers = mutableListOf<String>()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && lm.allProviders.contains(LocationManager.FUSED_PROVIDER)) {
      providers.add(LocationManager.FUSED_PROVIDER)
    }
    if (lm.allProviders.contains(LocationManager.GPS_PROVIDER) && lm.isProviderEnabled(LocationManager.GPS_PROVIDER)) {
      providers.add(LocationManager.GPS_PROVIDER)
    }
    if (lm.allProviders.contains(LocationManager.NETWORK_PROVIDER) && lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER)) {
      providers.add(LocationManager.NETWORK_PROVIDER)
    }
    for (p in providers) {
      try {
        lm.requestLocationUpdates(p, 5_000L, 0f, listener, Looper.getMainLooper())
      } catch (_: Throwable) {
      }
    }
    val candidates = buildList {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) add(LocationManager.FUSED_PROVIDER)
      add(LocationManager.GPS_PROVIDER)
      add(LocationManager.NETWORK_PROVIDER)
      add(LocationManager.PASSIVE_PROVIDER)
    }
    var best: Location? = null
    for (p in candidates) {
      try {
        val loc = lm.getLastKnownLocation(p)
        if (loc != null && (best == null || loc.time > best!!.time)) {
          best = loc
        }
      } catch (_: Exception) {
      }
    }
    best?.let { loc ->
      lifecycleScope.launch(Dispatchers.IO) {
        BackgroundLocationBridge.publish(applicationContext, loc)
      }
      dispatchLocationToWebView(loc)
    }
  }

  private fun stopForegroundFallbackLocation() {
    val lm = fallbackLocationManager
    val listener = fallbackLocationListener
    if (lm != null && listener != null) {
      try {
        lm.removeUpdates(listener)
      } catch (_: Exception) {
      }
    }
    fallbackLocationListener = null
  }

  fun stopLocationUpdates() {
    pendingStartLocation = false
    stopForegroundFallbackLocation()
    BackgroundLocationBridge.stopGpsOnly(this)
  }

  fun ensureBackgroundService(autoStartGps: Boolean) {
    val startGps = autoStartGps && hasLocationPermission()
    BackgroundLocationBridge.startBackgroundService(this, enableGps = if (startGps) true else null)
    if (startGps) {
      Handler(Looper.getMainLooper()).postDelayed({
        if (BackgroundLocationBridge.isEnabled(this) && !BackgroundLocationService.isGpsTracking) {
          startForegroundFallbackLocation()
        }
      }, 1500L)
    }
    maybeRequestBatteryOptimizationExemption()
  }

  fun stopBackgroundService() {
    pendingStartLocation = false
    stopForegroundFallbackLocation()
    BackgroundLocationBridge.stopAllBackground(this)
  }

  @SuppressLint("BatteryLife")
  private fun maybeRequestBatteryOptimizationExemption() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return
    try {
      val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return
      if (pm.isIgnoringBatteryOptimizations(packageName)) return
      val prefs = getSharedPreferences("dump_bg_location", Context.MODE_PRIVATE)
      if (prefs.getBoolean("asked_battery_opt", false)) return
      prefs.edit().putBoolean("asked_battery_opt", true).apply()
      val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
        data = Uri.parse("package:$packageName")
      }
      startActivity(intent)
    } catch (_: Throwable) {
    }
  }

  fun isBackgroundLocationRunning(): Boolean =
    BackgroundLocationService.isGpsTracking || BackgroundLocationBridge.isEnabled(this)

  fun consumePendingCallAction(): String? {
    val v = pendingCallActionJson
    pendingCallActionJson = null
    return v
  }

  fun consumePendingOpenChannel(): String? {
    val v = pendingOpenChannelJson
    pendingOpenChannelJson = null
    return v
  }

  fun cancelIncomingCallNotification() {
    DumpNotificationHelper.cancelIncomingCallNotification(this)
  }

  private fun handleNotificationIntent(intent: Intent?) {
    val action = intent?.action ?: return
    when (action) {
      DumpNotificationHelper.ACTION_ANSWER_CALL,
      DumpNotificationHelper.ACTION_OPEN_CALL -> {
        val callId = intent.getStringExtra(DumpNotificationHelper.EXTRA_CALL_ID) ?: ""
        val act = if (action == DumpNotificationHelper.ACTION_ANSWER_CALL) "answer" else "open"
        DumpNotificationHelper.cancelIncomingCallNotification(this, callId.ifBlank { null })
        wakeForIncomingCall(dismissKeyguard = act == "answer")
        val payload = JSONObject().apply {
          put("action", act)
          put("callId", callId)
        }.toString()
        pendingCallActionJson = payload
        val webView = appWebView
        if (webView != null) {
          val js = "window.__dumpAndroidCallAction && window.__dumpAndroidCallAction(${JSONObject.quote(act)}, ${JSONObject.quote(callId)});"
          webView.post { webView.evaluateJavascript(js, null) }
        }
      }
      DumpNotificationHelper.ACTION_OPEN_CHAT -> {
        val channelId = intent.getStringExtra(DumpNotificationHelper.EXTRA_CHANNEL_ID) ?: return
        val kind = intent.getStringExtra(DumpNotificationHelper.EXTRA_CHANNEL_KIND) ?: "peer"
        val payload = JSONObject().apply {
          put("kind", kind)
          put("id", channelId)
        }.toString()
        pendingOpenChannelJson = payload
        val webView = appWebView
        if (webView != null) {
          val js = "window.__dumpAndroidOpenChannel && window.__dumpAndroidOpenChannel(${JSONObject.quote(kind)}, ${JSONObject.quote(channelId)});"
          webView.post { webView.evaluateJavascript(js, null) }
        }
      }
    }
  }

  private fun wakeForIncomingCall(dismissKeyguard: Boolean) {
    try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
        setShowWhenLocked(true)
        setTurnScreenOn(true)
      } else {
        @Suppress("DEPRECATION")
        window.addFlags(
          WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or
            WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON
        )
      }
      if (dismissKeyguard && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
        km?.requestDismissKeyguard(this, null)
      }
    } catch (_: Throwable) {
    }
  }

  private fun dispatchLocationStoppedToWebView() {
    val webView = appWebView ?: return
    val js = "window.__dumpAndroidLocationStopped && window.__dumpAndroidLocationStopped();"
    webView.post {
      webView.evaluateJavascript(js, null)
    }
  }

  private fun dispatchLocationToWebView(location: Location) {
    val webView = appWebView ?: return
    val obj = JSONObject().apply {
      put("lat", location.latitude)
      put("lon", location.longitude)
      put("accuracy", if (location.hasAccuracy()) location.accuracy.toDouble() else 25.0)
      put("heading", if (location.hasBearing()) location.bearing.toDouble() else JSONObject.NULL)
      put("speed", if (location.hasSpeed()) location.speed.toDouble() else JSONObject.NULL)
      put("provider", location.provider ?: "android")
    }
    val js = "window.__dumpAndroidLocation && window.__dumpAndroidLocation(${obj});"
    webView.post {
      webView.evaluateJavascript(js, null)
    }
  }

  private fun dispatchLocationErrorToWebView(message: String) {
    val webView = appWebView ?: return
    val quoted = JSONObject.quote(message)
    val js = "window.__dumpAndroidLocationError && window.__dumpAndroidLocationError($quoted);"
    webView.post {
      webView.evaluateJavascript(js, null)
    }
  }

  private fun handleInstallIntent(intent: Intent?) {
    val apkPath = intent?.getStringExtra(ApkUpdateNotifier.EXTRA_INSTALL_APK_PATH) ?: return
    intent.removeExtra(ApkUpdateNotifier.EXTRA_INSTALL_APK_PATH)
    launchApkInstaller(apkPath)
  }

  private fun observeReadyUpdates() {
    lifecycleScope.launch {
      repeatOnLifecycle(Lifecycle.State.STARTED) {
        UpdateRepository.readyUpdate.collect { update ->
          if (update != null && dismissedUpdateVersionCode != update.versionCode) {
            showUpdateBanner(update)
          } else {
            hideUpdateBanner()
          }
        }
      }
    }
  }

  private fun dp(value: Int): Int =
    TypedValue.applyDimension(
      TypedValue.COMPLEX_UNIT_DIP,
      value.toFloat(),
      resources.displayMetrics,
    ).toInt()

  private fun showUpdateBanner(update: ReadyApkUpdate) {
    val contentRoot = findViewById<ViewGroup>(android.R.id.content) ?: return
    hideUpdateBanner()

    val container = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      gravity = Gravity.CENTER_VERTICAL
      setPadding(dp(12), dp(10), dp(10), dp(10))
      background = GradientDrawable().apply {
        setColor(Color.parseColor("#111b15"))
        setStroke(dp(1), Color.parseColor("#38ff9c"))
        cornerRadius = dp(8).toFloat()
      }
      elevation = dp(6).toFloat()
    }

    val title = TextView(this).apply {
      text = "Update v${update.versionName} ready — Install"
      setTextColor(Color.parseColor("#d8f5e3"))
      textSize = 13f
      typeface = Typeface.MONOSPACE
      layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
      setOnClickListener {
        launchApkInstaller(update.apkPath)
      }
    }

    val installBtn = TextView(this).apply {
      text = "INSTALL"
      setTextColor(Color.parseColor("#080d0a"))
      textSize = 12f
      typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
      setPadding(dp(10), dp(6), dp(10), dp(6))
      background = GradientDrawable().apply {
        setColor(Color.parseColor("#38ff9c"))
        cornerRadius = dp(5).toFloat()
      }
      setOnClickListener {
        launchApkInstaller(update.apkPath)
      }
    }

    val dismissBtn = TextView(this).apply {
      text = "✕"
      setTextColor(Color.parseColor("#7ea38e"))
      textSize = 14f
      typeface = Typeface.MONOSPACE
      setPadding(dp(10), dp(4), dp(4), dp(4))
      setOnClickListener {
        dismissedUpdateVersionCode = update.versionCode
        hideUpdateBanner()
      }
    }

    container.addView(title)
    container.addView(installBtn)
    container.addView(dismissBtn)

    val lp = FrameLayout.LayoutParams(
      ViewGroup.LayoutParams.MATCH_PARENT,
      ViewGroup.LayoutParams.WRAP_CONTENT,
      Gravity.TOP,
    ).apply {
      setMargins(dp(12), dp(12), dp(12), 0)
    }

    contentRoot.addView(container, lp)
    updateBannerView = container
  }

  private fun hideUpdateBanner() {
    val existing = updateBannerView ?: return
    (existing.parent as? ViewGroup)?.removeView(existing)
    updateBannerView = null
  }

  fun launchApkInstaller(apkPath: String) {
    ApkInstaller.install(this, File(apkPath))
  }

  fun startForegroundDeltaUpdate() {
    lifecycleScope.launch {
      try {
        val prepared = withContext(Dispatchers.IO) {
          DeltaUpdater.downloadAndPrepare(this@MainActivity) { prog ->
            dispatchUpdateProgressToWebView(prog)
          }
        }
        if (prepared == null) {
          dispatchUpdateDoneToWebView(ok = true, mode = "up_to_date", downloadedBytes = 0L, error = null)
          return@launch
        }
        UpdateRepository.emitReady(prepared.update)
        launchApkInstaller(prepared.update.apkPath)
        val mode = when {
          prepared.downloadedBytes == 0L -> "cached"
          prepared.usedPatch -> "patch"
          else -> "full"
        }
        dispatchUpdateDoneToWebView(
          ok = true,
          mode = mode,
          downloadedBytes = prepared.downloadedBytes,
          error = null,
        )
      } catch (e: Exception) {
        dispatchUpdateDoneToWebView(
          ok = false,
          mode = "error",
          downloadedBytes = 0L,
          error = e.message ?: "Delta update failed",
        )
      }
    }
  }

  private fun dispatchUpdateProgressToWebView(prog: DeltaUpdateProgress) {
    val webView = appWebView ?: return
    val obj = JSONObject().apply {
      put("stage", prog.stage)
      put("downloaded", prog.downloaded)
      put("total", prog.total ?: JSONObject.NULL)
      put("percent", prog.percent ?: JSONObject.NULL)
      put("detail", prog.detail)
    }
    val js = "window.__dumpAndroidUpdateProgress && window.__dumpAndroidUpdateProgress($obj);"
    webView.post {
      webView.evaluateJavascript(js, null)
    }
  }

  private fun dispatchUpdateDoneToWebView(
    ok: Boolean,
    mode: String,
    downloadedBytes: Long,
    error: String?,
  ) {
    val webView = appWebView ?: return
    val obj = JSONObject().apply {
      put("ok", ok)
      put("mode", mode)
      put("downloadedBytes", downloadedBytes)
      put("error", error ?: JSONObject.NULL)
    }
    val js = "window.__dumpAndroidUpdateDone && window.__dumpAndroidUpdateDone($obj);"
    webView.post {
      webView.evaluateJavascript(js, null)
    }
  }
}

class AndroidUpdaterBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun installApk(apkPath: String) {
    activity.runOnUiThread {
      activity.launchApkInstaller(apkPath)
    }
  }

  @JavascriptInterface
  fun downloadAndInstallDelta() {
    activity.runOnUiThread {
      activity.startForegroundDeltaUpdate()
    }
  }
}

class AndroidLocationBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun startLocationUpdates() {
    activity.runOnUiThread {
      activity.startLocationUpdates()
    }
  }

  @JavascriptInterface
  fun stopLocationUpdates() {
    activity.runOnUiThread {
      activity.stopLocationUpdates()
    }
  }

  @JavascriptInterface
  fun ensureBackgroundService(autoStartGps: Boolean) {
    activity.runOnUiThread {
      activity.ensureBackgroundService(autoStartGps)
    }
  }

  @JavascriptInterface
  fun stopBackgroundService() {
    activity.runOnUiThread {
      activity.stopBackgroundService()
    }
  }

  @JavascriptInterface
  fun consumePendingOpenChannel(): String? = activity.consumePendingOpenChannel()

  @JavascriptInterface
  fun isRunning(): Boolean = activity.isBackgroundLocationRunning()
}

class AndroidHapticsBridge(
  private val activity: MainActivity,
  private val webView: WebView,
) {
  @JavascriptInterface
  fun trigger(kind: String) {
    activity.runOnUiThread {
      val constant = when (kind) {
        "tick" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
          HapticFeedbackConstants.SEGMENT_FREQUENT_TICK
        } else {
          HapticFeedbackConstants.CLOCK_TICK
        }
        "limit" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
          HapticFeedbackConstants.REJECT
        } else {
          HapticFeedbackConstants.LONG_PRESS
        }
        else -> HapticFeedbackConstants.CONTEXT_CLICK
      }
      if (!webView.performHapticFeedback(constant)) {
        webView.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
      }
    }
  }
}

class AndroidCallBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun startCallMode(speakerOn: Boolean) {
    activity.runOnUiThread {
      activity.enterCallAudioMode(speakerOn)
    }
  }

  @JavascriptInterface
  fun setSpeakerphone(enabled: Boolean) {
    activity.runOnUiThread {
      activity.setCallSpeakerphone(enabled)
    }
  }

  @JavascriptInterface
  fun endCallMode() {
    activity.runOnUiThread {
      activity.exitCallAudioMode()
    }
  }

  @JavascriptInterface
  fun cancelIncomingCallNotification() {
    activity.runOnUiThread {
      activity.cancelIncomingCallNotification()
    }
  }

  @JavascriptInterface
  fun consumePendingCallAction(): String? = activity.consumePendingCallAction()
}

class AndroidScreenBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun startScreenShare() {
    activity.runOnUiThread {
      activity.requestAndroidScreenShare()
    }
  }

  @JavascriptInterface
  fun stopScreenShare() {
    activity.runOnUiThread {
      activity.stopAndroidScreenShare()
    }
  }
}

class AndroidRemoteBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun isControlEnabled(): Boolean = DumpAccessibilityService.instance != null

  @JavascriptInterface
  fun setConsent(allowed: Boolean, peerLabel: String?) {
    DumpAccessibilityService.consentAllowed = allowed
    activity.runOnUiThread {
      if (allowed) {
        activity.showAndroidRemoteActiveNotification(peerLabel ?: "peer")
      } else {
        activity.hideAndroidRemoteActiveNotification()
      }
    }
  }

  @JavascriptInterface
  fun openAccessibilitySettings() {
    activity.runOnUiThread {
      activity.openAndroidAccessibilitySettings()
    }
  }

  @JavascriptInterface
  fun injectRemoteInput(json: String): Boolean {
    val svc = DumpAccessibilityService.instance ?: return false
    return svc.handleRemoteInput(json)
  }
}

class AndroidThemeBridge(private val activity: MainActivity) {
  @JavascriptInterface
  fun setTheme(theme: String) {
    activity.runOnUiThread {
      activity.applyAndroidTheme(theme)
    }
  }
}
