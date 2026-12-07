package app.dump.terminal.updater

import android.content.Context
import android.util.Log
import app.dump.terminal.BuildConfig
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

data class DeltaUpdateProgress(
    val stage: String,
    val downloaded: Long,
    val total: Long?,
    val percent: Int?,
    val detail: String,
)

data class PreparedApkUpdate(
    val update: ReadyApkUpdate,
    val usedPatch: Boolean,
    val downloadedBytes: Long,
)

object DeltaUpdater {
    private const val TAG = "DeltaUpdater"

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

    /**
     * Checks the update manifest and prepares the verified APK in `cacheDir/updates/`.
     *
     * Prefers a binary HDiffPatch delta from the currently installed APK (`versionCode`)
     * so only the changed bytes are downloaded, and falls back to the full APK only if
     * no direct patch exists or patch verification fails.
     */
    fun downloadAndPrepare(
        context: Context,
        onProgress: ((DeltaUpdateProgress) -> Unit)? = null,
    ): PreparedApkUpdate? {
        val appCtx = context.applicationContext
        val baseUrl = BuildConfig.UPDATE_BASE_URL.trimEnd('/')
        val resolved = fetchManifest(baseUrl)
            ?: throw IllegalStateException("Update manifest unavailable")

        val currentVersionCode = BuildConfig.VERSION_CODE
        val currentVersionName = BuildConfig.VERSION_NAME
        val isNewer = resolved.latestVersionCode > currentVersionCode ||
            isNewerSemver(currentVersionName, resolved.latestVersionName)

        val updatesDir = File(appCtx.cacheDir, "updates").apply { mkdirs() }
        if (!isNewer) {
            Log.i(TAG, "Already up to date (current=$currentVersionName/$currentVersionCode, latest=${resolved.latestVersionName}/${resolved.latestVersionCode})")
            cleanupUpdatesDir(updatesDir, keepFileName = null)
            return null
        }

        val targetApkName = "dump-v${resolved.latestVersionCode}.apk"
        val targetApkFile = File(updatesDir, targetApkName)

        cleanupUpdatesDir(updatesDir, keepFileName = targetApkName)

        if (targetApkFile.exists() && verifySha256(targetApkFile, resolved.fullApkSha256)) {
            Log.i(TAG, "Verified update APK already cached: ${targetApkFile.absolutePath}")
            onProgress?.invoke(
                DeltaUpdateProgress(
                    stage = "installing",
                    downloaded = targetApkFile.length(),
                    total = targetApkFile.length(),
                    percent = 100,
                    detail = "Update ready — opening installer...",
                )
            )
            return PreparedApkUpdate(
                update = ReadyApkUpdate(
                    versionCode = resolved.latestVersionCode,
                    versionName = resolved.latestVersionName,
                    apkPath = targetApkFile.absolutePath,
                ),
                usedPatch = false,
                downloadedBytes = 0L,
            )
        } else if (targetApkFile.exists()) {
            targetApkFile.delete()
        }

        val patchEntry = resolved.patches?.optJSONObject(currentVersionCode.toString())
        var usedPatch = false
        var downloadedBytes = 0L

        if (patchEntry != null) {
            val patchUrl = resolveUrl(baseUrl, patchEntry.optString("patchUrl", ""))
            val patchSha256 = patchEntry.optString("patchSha256", "").lowercase()
            if (patchUrl.isNotBlank() && patchSha256.isNotBlank()) {
                val patchSize = tryDifferentialPatch(
                    appCtx = appCtx,
                    updatesDir = updatesDir,
                    currentVersionCode = currentVersionCode,
                    latestVersionCode = resolved.latestVersionCode,
                    patchUrl = patchUrl,
                    patchSha256 = patchSha256,
                    targetApkFile = targetApkFile,
                    expectedApkSha256 = resolved.fullApkSha256,
                    onProgress = onProgress,
                )
                if (patchSize != null) {
                    usedPatch = true
                    downloadedBytes = patchSize
                }
            }
        }

        if (!usedPatch) {
            Log.i(TAG, "Falling back to full APK download v${resolved.latestVersionName} from ${resolved.fullApkUrl}")
            val tempApk = File(updatesDir, "$targetApkName.part")
            tempApk.delete()
            val fullSize = downloadFile(resolved.fullApkUrl, tempApk) { dl, tot ->
                val pct = tot?.takeIf { it > 0 }?.let { ((dl * 100L) / it).toInt().coerceIn(0, 100) }
                onProgress?.invoke(
                    DeltaUpdateProgress(
                        stage = "downloading",
                        downloaded = dl,
                        total = tot,
                        percent = pct,
                        detail = "Downloading update...",
                    )
                )
            }
            if (fullSize == null) {
                tempApk.delete()
                throw IllegalStateException("Full APK download failed")
            }
            if (!tempApk.renameTo(targetApkFile)) {
                tempApk.copyTo(targetApkFile, overwrite = true)
                tempApk.delete()
            }
            downloadedBytes = fullSize
        }

        if (!targetApkFile.exists() || !verifySha256(targetApkFile, resolved.fullApkSha256)) {
            Log.e(TAG, "SHA-256 verification failed for $targetApkName; deleting")
            targetApkFile.delete()
            throw IllegalStateException("Update APK SHA-256 verification failed")
        }

        onProgress?.invoke(
            DeltaUpdateProgress(
                stage = "installing",
                downloaded = downloadedBytes,
                total = downloadedBytes,
                percent = 100,
                detail = "Installing update...",
            )
        )

        return PreparedApkUpdate(
            update = ReadyApkUpdate(
                versionCode = resolved.latestVersionCode,
                versionName = resolved.latestVersionName,
                apkPath = targetApkFile.absolutePath,
            ),
            usedPatch = usedPatch,
            downloadedBytes = downloadedBytes,
        )
    }

    private fun tryDifferentialPatch(
        appCtx: Context,
        updatesDir: File,
        currentVersionCode: Int,
        latestVersionCode: Int,
        patchUrl: String,
        patchSha256: String,
        targetApkFile: File,
        expectedApkSha256: String,
        onProgress: ((DeltaUpdateProgress) -> Unit)?,
    ): Long? {
        val patchFile = File(updatesDir, "v${currentVersionCode}_to_v${latestVersionCode}.patch")
        val patchedTmpApk = File(updatesDir, "dump-v${latestVersionCode}.patched.tmp")
        patchFile.delete()
        patchedTmpApk.delete()

        return try {
            Log.i(TAG, "Downloading differential patch from $patchUrl")
            val patchBytes = downloadFile(patchUrl, patchFile) { dl, tot ->
                val pct = tot?.takeIf { it > 0 }?.let { ((dl * 100L) / it).toInt().coerceIn(0, 100) }
                onProgress?.invoke(
                    DeltaUpdateProgress(
                        stage = "downloading_patch",
                        downloaded = dl,
                        total = tot,
                        percent = pct,
                        detail = "Downloading delta patch...",
                    )
                )
            } ?: run {
                patchFile.delete()
                return null
            }

            if (!verifySha256(patchFile, patchSha256)) {
                Log.e(TAG, "Patch SHA-256 mismatch; falling back to full APK")
                patchFile.delete()
                return null
            }

            onProgress?.invoke(
                DeltaUpdateProgress(
                    stage = "patching",
                    downloaded = patchBytes,
                    total = patchBytes,
                    percent = 100,
                    detail = "Applying delta patch...",
                )
            )

            val baseApkPath = appCtx.applicationInfo.sourceDir
            val rc = NativePatcher.applyPatch(
                oldApkPath = baseApkPath,
                patchPath = patchFile.absolutePath,
                outApkPath = patchedTmpApk.absolutePath,
            )
            patchFile.delete()

            if (rc != 0 || !patchedTmpApk.exists()) {
                Log.e(TAG, "NativePatcher.applyPatch failed with code $rc; falling back to full APK")
                patchedTmpApk.delete()
                return null
            }

            if (!verifySha256(patchedTmpApk, expectedApkSha256)) {
                Log.e(TAG, "Reconstructed APK SHA-256 mismatch; falling back to full APK")
                patchedTmpApk.delete()
                return null
            }

            if (!patchedTmpApk.renameTo(targetApkFile)) {
                patchedTmpApk.copyTo(targetApkFile, overwrite = true)
                patchedTmpApk.delete()
            }
            Log.i(TAG, "Delta patch applied cleanly ($patchBytes bytes downloaded)")
            patchBytes
        } catch (e: Exception) {
            Log.w(TAG, "Differential patch error: ${e.message}")
            patchFile.delete()
            patchedTmpApk.delete()
            null
        }
    }

    private fun fetchManifest(baseUrl: String): ResolvedManifest? {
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
            if (response.code == 204 || response.code == 404) return ""
            if (!response.isSuccessful) error("HTTP ${response.code} for $url")
            return response.body?.string() ?: ""
        }
    }

    private fun downloadFile(
        url: String,
        dest: File,
        onBytes: ((downloaded: Long, total: Long?) -> Unit)? = null,
    ): Long? {
        val request = Request.Builder().url(url).build()
        httpClient.newCall(request).execute().use { response ->
            if (!response.isSuccessful) {
                Log.w(TAG, "Download HTTP ${response.code} for $url")
                return null
            }
            val body = response.body ?: return null
            val total = body.contentLength().takeIf { it > 0L }
            var downloaded = 0L
            var lastEmitMs = 0L
            body.byteStream().use { input ->
                FileOutputStream(dest).use { output ->
                    val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                    while (true) {
                        val read = input.read(buffer)
                        if (read <= 0) break
                        output.write(buffer, 0, read)
                        downloaded += read
                        val now = System.currentTimeMillis()
                        if (onBytes != null && (now - lastEmitMs >= 100L || (total != null && downloaded >= total))) {
                            lastEmitMs = now
                            onBytes(downloaded, total)
                        }
                    }
                    output.flush()
                }
            }
            onBytes?.invoke(downloaded, total ?: downloaded)
            return downloaded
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
}
