package app.dump.terminal.updater

object NativePatcher {
    init {
        System.loadLibrary("hpatchz")
    }

    /**
     * Applies a binary HDiffPatch delta [patchPath] to [oldApkPath], writing the
     * reconstructed APK to [outApkPath]. Returns 0 on HPATCH_SUCCESS.
     */
    external fun applyPatch(
        oldApkPath: String,
        patchPath: String,
        outApkPath: String,
    ): Int
}
