cmake_minimum_required(VERSION 3.22.1)

project("hpatchz")

set(HDIFFPATCH_DIR "${CMAKE_CURRENT_SOURCE_DIR}/HDiffPatch")

add_library(
    hpatchz
    SHARED
    patch_jni.cpp
    "${HDIFFPATCH_DIR}/builds/android_ndk_jni_mk/hpatch.c"
    "${HDIFFPATCH_DIR}/file_for_patch.c"
    "${HDIFFPATCH_DIR}/libHDiffPatch/HPatch/patch.c"
)

target_include_directories(
    hpatchz
    PRIVATE
    "${HDIFFPATCH_DIR}"
    "${HDIFFPATCH_DIR}/builds/android_ndk_jni_mk"
    "${HDIFFPATCH_DIR}/libHDiffPatch/HPatch"
)

target_compile_definitions(
    hpatchz
    PRIVATE
    ANDROID_NDK
    _LARGEFILE_SOURCE
    _IS_NEED_MAIN=0
    _IS_NEED_DIR_DIFF_PATCH=0
    _IS_NEED_SFX=0
    _IS_NEED_DEFAULT_CompressPlugin=0
    _CompressPlugin_zlib
    _IS_NEED_BSDIFF=0
    _IS_NEED_VCDIFF=0
    _IS_USED_MULTITHREAD=0
    _IS_NEED_DEFAULT_ChecksumPlugin=0
    _IS_NEED_CACHE_OLD_BY_COVERS=0
    _IS_NEED_CACHE_OLD_ALL=1
)

target_compile_options(
    hpatchz
    PRIVATE
    -O2
)

find_library(log-lib log)

target_link_libraries(
    hpatchz
    ${log-lib}
    z
)
