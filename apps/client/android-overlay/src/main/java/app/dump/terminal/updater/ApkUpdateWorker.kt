package app.dump.terminal.updater

import android.content.Context
import android.util.Log
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import app.dump.terminal.BuildConfig
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

class ApkUpdateWorker(
    appContext: Context,
    workerParams: WorkerParameters,
) : CoroutineWorker(appContext, workerParams) {

    private val httpClient = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(120, TimeUnit.SECONDS)
        .followRedirects(true)
        .build()

    private data class ResolvedManifest(
        val latestVersionCode: Int,
        val latestVersionName: String,
        val fullApkUrl: String,
        val fullApkSha256: String,
        val patches: JSONObject?,
    )

    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val baseUrl = BuildConfig.UPDATE_BASE_URL.trimEnd('/')
        val resolved = fetchManifest(baseUrl) ?: return@withContext Result.retry()

        val currentVersionCode = BuildConfig.VERSION_CODE
        val currentVersionName = BuildConfig.VERSION_NAME
        val isNewer = resolved.latestVersionCode > currentVersionCode ||
            isNewerSemver(currentVersionName, resolved.latestVersionName)

        if (!isNewer) {
            Log.i(TAG, "Already up to date (current=$currentVersionName/$currentVersionCode, latest=${resolved.latestVersionName}/${resolved.latestVersionCode})")
            cleanupUpdatesDir(File(applicationContext.cacheDir, "updates"), keepFileName = null)
            return@withContext Result.success()
        }

        val updatesDir = File(applicationContext.cacheDir, "updates").apply { mkdirs() }
        val targetApkName = "dump-v${resolved.latestVersionCode}.apk"
        val targetApkFile = File(updatesDir, targetApkName)

        cleanupUpdatesDir(updatesDir, keepFileName = targetApkName)

        if (targetApkFile.exists() && verifySha256(targetApkFile, resolved.fullApkSha256)) {
            Log.i(TAG, "Verified update APK already cached: ${targetApkFile.absolutePath}")
            notifyReady(resolved.latestVersionCode, resolved.latestVersionName, targetApkFile)
            return@withContext Result.success()
        } else if (targetApkFile.exists()) {
            targetApkFile.delete()
        }

        // Direct version jump: if a direct differential patch exists from currentVersionCode -> latestVersionCode
        // (e.g., 1.7 -> 1.9), apply it in one step; otherwise jump directly by downloading the latest APK
        // without ever downloading intermediate versions.
        val patchEntry = resolved.patches?.optJSONObject(currentVersionCode.toString())
        var patchedOk = false

        if (patchEntry != null) {
            val patchUrl = resolveUrl(baseUrl, patchEntry.optString("patchUrl", ""))
            val patchSha256 = patchEntry.optString("patchSha256", "").lowercase()
            if (patchUrl.isNotBlank() && patchSha256.isNotBlank()) {
                patchedOk = tryDifferentialPatch(
                    updatesDir = updatesDir,
                    currentVersionCode = currentVersionCode,
                    latestVersionCode = resolved.latestVersionCode,
                    patchUrl = patchUrl,
                    patchSha256 = patchSha256,
                    targetApkFile = targetApkFile,
                )
            }
        }

        if (!patchedOk) {
            Log.i(TAG, "Direct jump download of latest APK v${resolved.latestVersionName} from ${resolved.fullApkUrl}")
            val tempApk = File(updatesDir, "$targetApkName.part")
            tempApk.delete()
            val downloaded = try {
                downloadFile(resolved.fullApkUrl, tempApk)
            } catch (e: Exception) {
                Log.w(TAG, "Full APK download failed: ${e.message}")
                tempApk.delete()
                return@withContext Result.retry()
            }
            if (!downloaded) {
                tempApk.delete()
                return@withContext Result.retry()
            }
            if (!tempApk.renameTo(targetApkFile)) {
                tempApk.copyTo(targetApkFile, overwrite = true)
                tempApk.delete()
            }
        }

        if (!targetApkFile.exists() || !verifySha256(targetApkFile, resolved.fullApkSha256)) {
            Log.e(TAG, "SHA-256 verification failed for $targetApkName; deleting")
            targetApkFile.delete()
            return@withContext Result.failure()
        }

        Log.i(TAG, "Verified update APK ready in background: ${targetApkFile.absolutePath}")
        notifyReady(resolved.latestVersionCode, resolved.latestVersionName, targetApkFile)
        Result.success()
    }

    private fun fetchManifest(baseUrl: String): ResolvedManifest? {
        // Primary: version.json (supports direct differential patches + full APK)
        try {
            val raw = fetchString("$baseUrl/version.json")
            if (raw.isNotBlank()) {
                val obj = JSONObject(raw)
                val code = obj.optInt("latestVersionCode", -1)
                val name = obj.optString("latestVersionName", "").trim()
                val url = resolveUrl(baseUrl, obj.optString("fullApkUrl", ""))
                val sha = obj.optString("fullApkSha256", "").trim().lowercase()
                if (code > 0 && name.isNotBlank() && url.isNotBlank() && sha.isNotBlank()) {
                    return ResolvedManifest(code, name, url, sha, obj.optJSONObject("patches"))
                }
            }
        } catch (e: Exception) {
            Log.d(TAG, "version.json unavailable (${e.message}), falling back to android.json")
        }

        // Fallback: android.json (direct jump to latest APK)
        return try {
            val raw = fetchString("$baseUrl/android.json")
            if (raw.isBlank()) return null
            val obj = JSONObject(raw)
            val name = obj.optString("version", "").trim()
            val url = resolveUrl(baseUrl, obj.optString("url", ""))
            val sha = obj.optString("sha256", "").trim().lowercase()
            val code = semverToVersionCode(name)
            if (code > 0 && name.isNotBlank() && url.isNotBlank() && sha.isNotBlank()) {
                ResolvedManifest(code, name, url, sha, null)
            } else {
                null
            }
        } catch (e: Exception) {
            Log.w(TAG, "Failed to fetch android.json manifest: ${e.message}")
            null
        }
    }

    private fun semverToVersionCode(raw: String): Int {
        val parts = raw.trim().removePrefix("v").substringBefore("-").split(".")
        if (parts.size < 3) return -1
        val major = parts[0].toIntOrNull() ?: return -1
        val minor = parts[1].toIntOrNull() ?: return -1
        val patch = parts[2].toIntOrNull() ?: return -1
        return major * 1_000_000 + minor * 1_000 + patch
    }

    private fun isNewerSemver(current: String, candidate: String): Boolean {
        val cCode = semverToVersionCode(current)
        val nCode = semverToVersionCode(candidate)
        return cCode > 0 && nCode > cCode
    }

    private fun tryDifferentialPatch(
        updatesDir: File,
        currentVersionCode: Int,
        latestVersionCode: Int,
        patchUrl: String,
        patchSha256: String,
        targetApkFile: File,
    ): Boolean {
        val patchFile = File(updatesDir, "v${currentVersionCode}_to_v${latestVersionCode}.patch")
        val patchedTmpApk = File(updatesDir, "dump-v${latestVersionCode}.patched.tmp")
        patchFile.delete()
        patchedTmpApk.delete()

        return try {
            Log.i(TAG, "Downloading differential patch from $patchUrl")
            if (!downloadFile(patchUrl, patchFile)) {
                patchFile.delete()
                return false
            }
            if (!verifySha256(patchFile, patchSha256)) {
                Log.e(TAG, "Patch SHA-256 mismatch; falling back to full APK")
                patchFile.delete()
                return false
            }

            val baseApkPath = applicationContext.applicationInfo.sourceDir
            val rc = NativePatcher.applyPatch(
                oldApkPath = baseApkPath,
                patchPath = patchFile.absolutePath,
                outApkPath = patchedTmpApk.absolutePath,
            )
            patchFile.delete()

            if (rc != 0 || !patchedTmpApk.exists()) {
                Log.e(TAG, "NativePatcher.applyPatch failed with code $rc")
                patchedTmpApk.delete()
                return false
            }

            if (!patchedTmpApk.renameTo(targetApkFile)) {
                patchedTmpApk.copyTo(targetApkFile, overwrite = true)
                patchedTmpApk.delete()
            }
            true
        } catch (e: Exception) {
            Log.w(TAG, "Differential patch error: ${e.message}")
            patchFile.delete()
            patchedTmpApk.delete()
            false
        }
    }

    private fun notifyReady(versionCode: Int, versionName: String, apkFile: File) {
        val update = ReadyApkUpdate(
            versionCode = versionCode,
            versionName = versionName,
            apkPath = apkFile.absolutePath,
        )
        UpdateRepository.emitReady(update)

        val prefs = applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val lastNotified = prefs.getInt(KEY_LAST_NOTIFIED_CODE, -1)
        if (lastNotified != versionCode) {
            ApkUpdateNotifier.showUpdateReady(applicationContext, update)
            prefs.edit().putInt(KEY_LAST_NOTIFIED_CODE, versionCode).apply()
        }
    }

    private fun cleanupUpdatesDir(updatesDir: File, keepFileName: String?) {
        if (!updatesDir.exists()) return
        updatesDir.listFiles()?.forEach { child ->
            if (keepFileName == null || child.name != keepFileName) {
                child.deleteRecursively()
            }
        }
    }

    private fun resolveUrl(baseUrl: String, urlOrPath: String): String {
        if (urlOrPath.isBlank()) return ""
        if (urlOrPath.startsWith("http://") || urlOrPath.startsWith("https://")) {
            return urlOrPath
        }
        return "$baseUrl/${urlOrPath.trimStart('/')}"
    }

    private fun fetchString(url: String): String {
        val request = Request.Builder().url(url).build()
        httpClient.newCall(request).execute().use { response ->
            if (response.code == 204 || response.code == 404) {
                return ""
            }
            if (!response.isSuccessful) {
                error("HTTP ${response.code} for $url")
            }
            return response.body?.string() ?: ""
        }
    }

    private fun downloadFile(url: String, dest: File): Boolean {
        val request = Request.Builder().url(url).build()
        httpClient.newCall(request).execute().use { response ->
            if (!response.isSuccessful) {
                Log.w(TAG, "Download HTTP ${response.code} for $url")
                return false
            }
            val body = response.body ?: return false
            body.byteStream().use { input ->
                FileOutputStream(dest).use { output ->
                    val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                    while (true) {
                        val read = input.read(buffer)
                        if (read <= 0) break
                        output.write(buffer, 0, read)
                    }
                    output.flush()
                }
            }
            return true
        }
    }

    private fun verifySha256(file: File, expectedHex: String): Boolean {
        if (!file.exists()) return false
        val digest = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
            while (true) {
                val read = input.read(buffer)
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        val actualHex = digest.digest().joinToString("") { "%02x".format(it) }
        return actualHex.equals(expectedHex, ignoreCase = true)
    }

    companion object {
        private const val TAG = "ApkUpdateWorker"
        private const val PREFS_NAME = "dump_updater_prefs"
        private const val KEY_LAST_NOTIFIED_CODE = "last_notified_version_code"
    }
}
