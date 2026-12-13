package app.dump.terminal

import android.content.Context
import android.os.Build
import android.util.Log
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

object CrashReporter {
  private const val TAG = "DumpCrashReporter"
  private const val DEFAULT_SERVER_URL = "https://lil-mac.tail9795d9.ts.net"
  private const val PENDING_FILE_NAME = "pending_android_error_logs.jsonl"
  private const val MAX_PENDING = 50
  private const val MAX_AGE_MS = 7L * 24L * 3600L * 1000L

  private val installed = AtomicBoolean(false)
  private val fileLock = Any()
  private val executor = Executors.newSingleThreadExecutor { r ->
    Thread(r, "dump-crash-uploader").apply { isDaemon = true }
  }
  private val jsonMediaType = "application/json; charset=utf-8".toMediaType()
  private val httpClient: OkHttpClient by lazy {
    OkHttpClient.Builder()
      .connectTimeout(6, TimeUnit.SECONDS)
      .readTimeout(6, TimeUnit.SECONDS)
      .writeTimeout(6, TimeUnit.SECONDS)
      .build()
  }

  fun install(context: Context) {
    val appCtx = context.applicationContext
    if (!installed.compareAndSet(false, true)) return

    val previous = Thread.getDefaultUncaughtExceptionHandler()
    Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
      try {
        val report = buildReportJson(
          level = "fatal",
          source = "android_crash",
          message = "${throwable.javaClass.name}: ${throwable.message ?: "Uncaught exception"}",
          stack = Log.getStackTraceString(throwable),
          contextInfo = "thread=${thread.name} pid=${android.os.Process.myPid()}",
        )
        enqueuePending(appCtx, report)
      } catch (_: Throwable) {
        // Never interfere with default crash handling
      } finally {
        previous?.uncaughtException(thread, throwable)
      }
    }
  }

  fun reportNonFatal(
    context: Context,
    source: String,
    message: String,
    throwable: Throwable? = null,
    level: String = "error",
  ) {
    val appCtx = context.applicationContext
    val stack = throwable?.let { Log.getStackTraceString(it) }
    val fullMsg = if (throwable != null && !message.contains(throwable.javaClass.simpleName)) {
      "$message (${throwable.javaClass.simpleName}: ${throwable.message ?: ""})"
    } else {
      message
    }
    val report = buildReportJson(
      level = level,
      source = source,
      message = fullMsg,
      stack = stack,
      contextInfo = "thread=${Thread.currentThread().name}",
    )
    executor.execute {
      if (!postReport(appCtx, report)) {
        enqueuePending(appCtx, report)
      }
    }
  }

  fun flushPendingAsync(context: Context) {
    val appCtx = context.applicationContext
    executor.execute {
      flushPendingBlocking(appCtx)
    }
  }

  private fun buildReportJson(
    level: String,
    source: String,
    message: String,
    stack: String?,
    contextInfo: String?,
  ): JSONObject {
    val osInfo = "Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT}) ${Build.MANUFACTURER} ${Build.MODEL}"
    return JSONObject().apply {
      put("level", level)
      put("source", source.take(64))
      put("app_version", BuildConfig.VERSION_NAME)
      put("platform", "android")
      put("os_info", osInfo.take(256))
      put("message", message.trim().take(4096))
      if (!stack.isNullOrBlank()) {
        put("stack", stack.trim().take(16384))
      }
      if (!contextInfo.isNullOrBlank()) {
        put("context", contextInfo.trim().take(4096))
      }
      put("client_ts_ms", System.currentTimeMillis())
    }
  }

  private fun resolveServerTarget(context: Context): Pair<String, String?> {
    val candidates = buildList {
      add(File(context.filesDir, "profile_default.json"))
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
        add(File(context.dataDir, "profile_default.json"))
      }
      add(File(context.filesDir, "profile_default.json.bak"))
    }
    for (file in candidates) {
      if (!file.exists()) continue
      try {
        val obj = JSONObject(file.readText())
        val serverUrl = obj.optString("server_url", "").trim().trimEnd('/')
        val token = obj.optString("auth_token", "").trim().ifEmpty { null }
        if (serverUrl.isNotEmpty()) {
          return Pair(serverUrl, token)
        }
      } catch (_: Throwable) {
      }
    }
    return Pair(DEFAULT_SERVER_URL, null)
  }

  private fun pendingFile(context: Context): File =
    File(context.filesDir, PENDING_FILE_NAME)

  private fun enqueuePending(context: Context, report: JSONObject) {
    synchronized(fileLock) {
      try {
        val file = pendingFile(context)
        file.parentFile?.mkdirs()
        val lines = if (file.exists()) {
          file.readLines().filter { it.isNotBlank() }.toMutableList()
        } else {
          mutableListOf()
        }
        lines.add(report.toString())
        val capped = if (lines.size > MAX_PENDING) {
          lines.subList(lines.size - MAX_PENDING, lines.size)
        } else {
          lines
        }
        file.writeText(capped.joinToString("\n") + "\n")
      } catch (t: Throwable) {
        Log.w(TAG, "Failed to persist crash report: ${t.message}")
      }
    }
  }

  private fun postReport(context: Context, report: JSONObject): Boolean {
    return try {
      val (baseUrl, token) = resolveServerTarget(context)
      val reqBuilder = Request.Builder()
        .url("$baseUrl/v1/logs/error")
        .post(report.toString().toRequestBody(jsonMediaType))
      if (!token.isNullOrBlank()) {
        reqBuilder.header("Authorization", "Bearer $token")
      }
      httpClient.newCall(reqBuilder.build()).execute().use { resp ->
        val code = resp.code
        // Treat 2xx and permanent 400/422 rejections as handled; retry 404/5xx/429 later.
        (code in 200..299) || code == 400 || code == 422
      }
    } catch (_: Throwable) {
      false
    }
  }

  private fun flushPendingBlocking(context: Context) {
    val batch: List<JSONObject> = synchronized(fileLock) {
      val file = pendingFile(context)
      if (!file.exists()) return
      val rawLines = try {
        file.readLines()
      } catch (_: Throwable) {
        return
      }
      file.delete()
      val now = System.currentTimeMillis()
      rawLines.mapNotNull { line ->
        if (line.isBlank()) return@mapNotNull null
        try {
          val obj = JSONObject(line)
          val ts = obj.optLong("client_ts_ms", 0L)
          if (ts > 0L && now - ts > MAX_AGE_MS) null else obj
        } catch (_: Throwable) {
          null
        }
      }
    }

    if (batch.isEmpty()) return

    val remaining = mutableListOf<JSONObject>()
    var stop = false
    for (report in batch) {
      if (stop) {
        remaining.add(report)
        continue
      }
      if (!postReport(context, report)) {
        remaining.add(report)
        stop = true
      }
    }

    if (remaining.isNotEmpty()) {
      for (report in remaining) {
        enqueuePending(context, report)
      }
    }
  }
}
