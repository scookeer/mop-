#!/usr/bin/env bash
set -euo pipefail

# Build optional libskyseg_ncnn.so for arm64-v8a using Android NDK + Tencent ncnn release.
NDK_DIR="${1:-${ANDROID_NDK_HOME:-}}"
OUT_DIR="${2:-android-app/build/generated/jniLibs/arm64-v8a}"
NCNN_VER="${3:-20241226}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK_DIR="${ROOT_DIR}/third_party/ncnn-android-cache"
NCNN_ZIP="${WORK_DIR}/ncnn-${NCNN_VER}-android-vulkan.zip"

if [[ -z "${NDK_DIR}" || ! -d "${NDK_DIR}" ]]; then
    echo "ERROR: Invalid NDK directory: ${NDK_DIR}" >&2
    exit 1
fi

mkdir -p "${WORK_DIR}" "${OUT_DIR}"

if [[ ! -f "${NCNN_ZIP}" ]]; then
    URL="https://github.com/Tencent/ncnn/releases/download/${NCNN_VER}/ncnn-${NCNN_VER}-android-vulkan.zip"
    echo "Downloading ${URL} ..."
    curl -fL "${URL}" -o "${NCNN_ZIP}"
fi
unzip -q -o "${NCNN_ZIP}" -d "${WORK_DIR}"

NCNN_CFG="$(find "${WORK_DIR}" -path '*/arm64-v8a/*' -name 'ncnnConfig.cmake' | head -n 1 || true)"
if [[ -z "${NCNN_CFG}" ]]; then
    echo "ERROR: ncnnConfig.cmake for arm64-v8a not found under ${WORK_DIR}" >&2
    find "${WORK_DIR}" -maxdepth 5 >&2 || true
    exit 1
fi
NCNN_CMAKE_DIR="$(dirname "${NCNN_CFG}")"
echo "Found ncnnConfig.cmake at: ${NCNN_CMAKE_DIR}"

BUILD_DIR="${WORK_DIR}/build-skyseg-arm64"
rm -rf "${BUILD_DIR}"
cmake -S "${ROOT_DIR}/android-app/src/main/cpp" -B "${BUILD_DIR}" \
    -DCMAKE_TOOLCHAIN_FILE="${NDK_DIR}/build/cmake/android.toolchain.cmake" \
    -DANDROID_ABI=arm64-v8a \
    -DANDROID_PLATFORM=android-26 \
    -DCMAKE_BUILD_TYPE=Release \
    -Dncnn_DIR="${NCNN_CMAKE_DIR}"

cmake --build "${BUILD_DIR}" --config Release -j"$(nproc)"
cp -f "${BUILD_DIR}/libskyseg_ncnn.so" "${OUT_DIR}/libskyseg_ncnn.so"
echo "Built ${OUT_DIR}/libskyseg_ncnn.so"
