#include <jni.h>
#include <android/log.h>
#include "hpatch.h"

#define LOG_TAG "DumpNativePatcher"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)

extern "C" JNIEXPORT jint JNICALL
Java_app_dump_terminal_updater_NativePatcher_applyPatch(
    JNIEnv* env,
    jobject /* thiz */,
    jstring oldApkPath,
    jstring patchPath,
    jstring outApkPath
) {
    if (oldApkPath == nullptr || patchPath == nullptr || outApkPath == nullptr) {
        LOGE("applyPatch called with null path argument");
        return 1;
    }

    const char* cOldPath = env->GetStringUTFChars(oldApkPath, nullptr);
    const char* cPatchPath = env->GetStringUTFChars(patchPath, nullptr);
    const char* cOutPath = env->GetStringUTFChars(outApkPath, nullptr);

    jint result = 1;
    if (cOldPath != nullptr && cPatchPath != nullptr && cOutPath != nullptr) {
        LOGI("Applying HDiffPatch: old=%s patch=%s out=%s", cOldPath, cPatchPath, cOutPath);
        // cacheMemory = -1 (default 4MB), threadNum = 1, isChecksumNewData = 1
        result = static_cast<jint>(hpatchz(cOldPath, cPatchPath, cOutPath, -1, 1, 1));
        if (result == 0) {
            LOGI("HDiffPatch succeeded");
        } else {
            LOGE("HDiffPatch failed with code %d", result);
        }
    } else {
        LOGE("Failed to acquire UTF-8 string chars from JNI");
    }

    if (cOutPath != nullptr) env->ReleaseStringUTFChars(outApkPath, cOutPath);
    if (cPatchPath != nullptr) env->ReleaseStringUTFChars(patchPath, cPatchPath);
    if (cOldPath != nullptr) env->ReleaseStringUTFChars(oldApkPath, cOldPath);

    return result;
}
