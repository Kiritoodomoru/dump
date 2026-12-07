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

    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val baseUrl = BuildConfig.UPDATE_BASE_URL.trimEnd('/')
        val manifestUrl = "$baseUrl/version.json"

        val manifestJson = try {
            fetchString(manifestUrl)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to fetch update manifest: ${e.message}")
            return@withContext Result.retry()
        }

        val manifest = try {
            JSONObject(manifestJson)
        } catch (e: Exception) {
            Log.e(TAG, "Invalid version.json manifest: ${e.message}")
            return@withContext Result.failure()
        }

        val latestVersionCode = manifest.optInt("latestVersionCode", -1)
        val latestVersionName = manifest.optString("latestVersionName", "")
        val fullApkUrl = resolveUrl(baseUrl, manifest.optString("fullApkUrl", ""))
        val fullApkSha256 = manifest.optString("fullApkSha256", "").lowercase()

        if (latestVersionCode <= 0 || latestVersionName.isBlank() || fullApkUrl.isBlank() || fullApkSha256.isBlank()) {
            Log.e(TAG, "Incomplete version.json fields")
            return@withContext Result.failure()
        }

        val currentVersionCode = BuildConfig.VERSION_CODE
        if (latestVersionCode <= currentVersionCode) {
            Log.i(TAG, "Already up to date (current=$currentVersionCode, latest=$latestVersionCode)")
            cleanupUpdatesDir(File(applicationContext.cacheDir, "updates"), keepFileName = null)
            return@withContext Result.success()
        }

        val updatesDir = File(applicationContext.cacheDir, "updates").apply { mkdirs() }
        val targetApkName = "dump-v$latestVersionCode.apk"
        val targetApkFile = File(updatesDir, targetApkName)

        cleanupUpdatesDir(updatesDir, keepFileName = targetApkName)

        if (targetApkFile.exists() && verifySha256(targetApkFile, fullApkSha256)) {
            Log.i(TAG, "Verified update APK already cached: ${targetApkFile.absolutePath}")
            notifyReady(latestVersionCode, latestVersionName, targetApkFile)
            return@withContext Result.success()
        } else if (targetApkFile.exists()) {
            targetApkFile.delete()
        }

        val patchesObj = manifest.optJSONObject("patches")
        val patchEntry = patchesObj?.optJSONObject(currentVersionCode.toString())
        var patchedOk = false

        if (patchEntry != null) {
            val patchUrl = resolveUrl(baseUrl, patchEntry.optString("patchUrl", ""))
            val patchSha256 = patchEntry.optString("patchSha256", "").lowercase()
            if (patchUrl.isNotBlank() && patchSha256.isNotBlank()) {
                patchedOk = tryDifferentialPatch(
                    updatesDir = updatesDir,
                    currentVersionCode = currentVersionCode,
                    latestVersionCode = latestVersionCode,
                    patchUrl = patchUrl,
                    patchSha256 = patchSha256,
                    targetApkFile = targetApkFile,
                )
            }
        }

        if (!patchedOk) {
            Log.i(TAG, "Downloading full APK from $fullApkUrl")
            val tempApk = File(updatesDir, "$targetApkName.part")
            tempApk.delete()
            val downloaded = try {
                downloadFile(fullApkUrl, tempApk)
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

        if (!targetApkFile.exists() || !verifySha256(targetApkFile, fullApkSha256)) {
            Log.e(TAG, "SHA-256 verification failed for $targetApkName; deleting")
            targetApkFile.delete()
            return@withContext Result.failure()
        }

        Log.i(TAG, "Verified update APK ready: ${targetApkFile.absolutePath}")
        notifyReady(latestVersionCode, latestVersionName, targetApkFile)
        Result.success()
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
        ApkUpdateNotifier.showUpdateReady(applicationContext, update)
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
            if (!response.isSuccessful) {
                error("HTTP ${response.code} for $url")
            }
            return response.body?.string() ?: error("Empty response body for $url")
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
    }
}
