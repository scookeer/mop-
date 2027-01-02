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
# v72.3.3: vendored no-OpenMP build (CI source build failed); copy if present.
# CI 急修: vendored .so 须含当前 JNI 符号才可捷径复用; 旧 .so
# 缺 nativeStarlessTile 时静默复用会让 S1 实验档恒
# inference_failed (eff0), 此时落到下方源码构建重新产出。
if [[ -f "${ROOT_DIR}/android-app/prebuilt/libskyseg_ncnn.so" ]] && grep -aq "nativeStarlessTile" "${ROOT_DIR}/android-app/prebuilt/libskyseg_ncnn.so"; then cp -f "${ROOT_DIR}/android-app/prebuilt/libskyseg_ncnn.so" "${OUT_DIR}/libskyseg_ncnn.so"; echo "Using vendored libskyseg_ncnn.so"; exit 0; fi
if [[ ! -f "${SRC_ZIP}" ]]; then curl -fL "https://github.com/Tencent/ncnn/releases/download/${NCNN_VER}/ncnn-${NCNN_VER}-full-source.zip" -o "${SRC_ZIP}"; fi
if [[ ! -d "${SRC_DIR}" ]]; then mkdir -p "${SRC_DIR}"; unzip -q -o "${SRC_ZIP}" -d "${SRC_DIR}"; fi
if [[ ! -f "${INSTALL_DIR}/lib/cmake/ncnn/ncnnConfig.cmake" ]]; then
  NCNN_BUILD="${WORK_DIR}/build-ncnn-arm64-noomp-novk"; rm -rf "${NCNN_BUILD}" "${INSTALL_DIR}"
  cmake -S "${SRC_DIR}" -B "${NCNN_BUILD}" -DCMAKE_TOOLCHAIN_FILE="${NDK_DIR}/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-26 -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="${INSTALL_DIR}" -DNCNN_OPENMP=OFF -DNCNN_VULKAN=OFF -DNCNN_BUILD_EXAMPLES=OFF -DNCNN_BUILD_TOOLS=OFF -DNCNN_BUILD_BENCHMARK=OFF -DNCNN_BUILD_TESTS=OFF
  cmake --build "${NCNN_BUILD}" --config Release -j2
  cmake --install "${NCNN_BUILD}" --config Release
fi
BUILD_DIR="${WORK_DIR}/build-skyseg-arm64"; rm -rf "${BUILD_DIR}"
cmake -S "${ROOT_DIR}/android-app/src/main/cpp" -B "${BUILD_DIR}" -DCMAKE_TOOLCHAIN_FILE="${NDK_DIR}/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-26 -DCMAKE_BUILD_TYPE=Release -Dncnn_DIR="${INSTALL_DIR}/lib/cmake/ncnn"
cmake --build "${BUILD_DIR}" --config Release -j2
cp -f "${BUILD_DIR}/libskyseg_ncnn.so" "${OUT_DIR}/libskyseg_ncnn.so"
echo "Built ${OUT_DIR}/libskyseg_ncnn.so"
