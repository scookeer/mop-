#!/usr/bin/env bash
set -euo pipefail
# v72.3.3: ncnn from source NCNN_OPENMP=OFF. Prebuilt ncnn embeds libomp whose
# affinity init SIGABRTs on 2nd in-process inference; setenv (v72.3.2) ineffective.
NDK_DIR="${1:-${ANDROID_NDK_HOME:-}}"
OUT_DIR="${2:-android-app/build/generated/jniLibs/arm64-v8a}"
NCNN_VER="${3:-20241226}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK_DIR="${ROOT_DIR}/third_party/ncnn-android-cache"
SRC_ZIP="${WORK_DIR}/ncnn-${NCNN_VER}-source.zip"
SRC_DIR="${WORK_DIR}/ncnn-src"
INSTALL_DIR="${WORK_DIR}/ncnn-install-arm64-noomp-novk"
if [[ -z "${NDK_DIR}" || ! -d "${NDK_DIR}" ]]; then echo "ERROR: Invalid NDK: ${NDK_DIR}" >&2; exit 1; fi
mkdir -p "${WORK_DIR}" "${OUT_DIR}"
# v72.3.20: vendored prebuilt shortcut and silent fallback REMOVED.
# Build207 (v72.3.19) shipped the old vendored libskyseg_ncnn.so without
# nativeStarlessTile because the CI source build failed and the script fell
# back silently (WARN only), so S1 experimental always reported eff0.
# Now: ncnn + skyseg_jni.cpp MUST build from source; any failure fails the
# build with the original log visible. No prebuilt reuse, no fallback.
if [[ ! -f "${SRC_ZIP}" ]]; then curl -fL "https://github.com/Tencent/ncnn/releases/download/${NCNN_VER}/ncnn-${NCNN_VER}-full-source.zip" -o "${SRC_ZIP}"; fi
if [[ ! -d "${SRC_DIR}" ]]; then mkdir -p "${SRC_DIR}"; unzip -q -o "${SRC_ZIP}" -d "${SRC_DIR}"; fi
if [[ ! -f "${INSTALL_DIR}/lib/cmake/ncnn/ncnnConfig.cmake" ]]; then
  NCNN_BUILD="${WORK_DIR}/build-ncnn-arm64-noomp-novk"; rm -rf "${NCNN_BUILD}" "${INSTALL_DIR}"
  cmake -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -S "${SRC_DIR}" -B "${NCNN_BUILD}" -DCMAKE_TOOLCHAIN_FILE="${NDK_DIR}/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-26 -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="${INSTALL_DIR}" -DNCNN_OPENMP=OFF -DNCNN_VULKAN=OFF -DNCNN_BUILD_EXAMPLES=OFF -DNCNN_BUILD_TOOLS=OFF -DNCNN_BUILD_BENCHMARK=OFF -DNCNN_BUILD_TESTS=OFF
  cmake --build "${NCNN_BUILD}" --config Release -j2
  cmake --install "${NCNN_BUILD}" --config Release
fi
BUILD_DIR="${WORK_DIR}/build-skyseg-arm64"; rm -rf "${BUILD_DIR}"
cmake -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -S "${ROOT_DIR}/android-app/src/main/cpp" -B "${BUILD_DIR}" -DCMAKE_TOOLCHAIN_FILE="${NDK_DIR}/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-26 -DCMAKE_BUILD_TYPE=Release -Dncnn_DIR="${INSTALL_DIR}/lib/cmake/ncnn"
cmake --build "${BUILD_DIR}" --config Release -j2
cp -f "${BUILD_DIR}/libskyseg_ncnn.so" "${OUT_DIR}/libskyseg_ncnn.so"
# Symbol guard (v72.3.20): produced .so MUST export both JNI entry points;
# missing either fails the build instead of shipping a silently-degraded APK.
for sym in Java_com_muse_starfieldstacker_NcnnSkySemanticSegmenter_nativeSegmentSky Java_com_muse_starfieldstacker_NcnnStarlessProvider_nativeStarlessTile; do
  if ! grep -aqF "${sym}" "${OUT_DIR}/libskyseg_ncnn.so"; then
    echo "ERROR: libskyseg_ncnn.so missing required JNI symbol: ${sym}" >&2; exit 1
  fi
done
echo "Built ${OUT_DIR}/libskyseg_ncnn.so (source build, JNI symbols verified)"
