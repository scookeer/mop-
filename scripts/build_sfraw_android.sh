#!/usr/bin/env bash
# 编 arm64 libsfraw.so: vendored LibRaw (third_party/libraw, CDDL-1.0)
# + rust/native/sfraw_shim.c, 静态 STL (不依赖 libc++_shared.so),
# LOAD 段 16KB 页对齐。用法:
#   build_sfraw_android.sh <源码根> <NDK目录> <输出目录>
set -Eeuo pipefail
ROOT_DIR="${1:?Source root required}"
NDK_DIR="${2:?Android NDK directory required}"
OUT_DIR="${3:?Output directory required}"

case "$(uname -s)" in
  Linux) HOST_TAG="linux-x86_64" ;;
  Darwin)
    if [[ "$(uname -m)" == "arm64" ]]; then HOST_TAG="darwin-arm64"; else HOST_TAG="darwin-x86_64"; fi
    ;;
  *) echo "Unsupported build host: $(uname -s)" >&2; exit 2 ;;
esac
TOOLCHAIN="$NDK_DIR/toolchains/llvm/prebuilt/$HOST_TAG/bin"
CXX="$TOOLCHAIN/aarch64-linux-android26-clang++"
CC="$TOOLCHAIN/aarch64-linux-android26-clang"
[[ -x "$CXX" ]] || { echo "Missing NDK clang++: $CXX" >&2; exit 2; }

LIBRAW="$ROOT_DIR/third_party/libraw"
[[ -d "$LIBRAW/src" ]] || { echo "vendored LibRaw missing: $LIBRAW" >&2; exit 2; }

mkdir -p "$OUT_DIR"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# LibRaw 全部 cpp (排除 *_ph.cpp unity 聚合文件, 否则重复符号)
mapfile -t SOURCES < <(find "$LIBRAW/src" -name '*.cpp' ! -name '*_ph.cpp' | sort)
echo "LibRaw sources: ${#SOURCES[@]}"

compile_one() {
  local src="$1"
  local obj="$WORK/$(echo "${src#$LIBRAW/}" | tr '/' '_').o"
  "$CXX" -O2 -fPIC -DUSE_ZLIB -Wno-overflow -I"$LIBRAW" -c "$src" -o "$obj"
}
export CXX LIBRAW WORK
export -f compile_one
printf '%s\n' "${SOURCES[@]}" | xargs -P "$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)" -I{} bash -c 'compile_one "$@"' _ {}

"$CC" -O2 -fPIC -I"$LIBRAW" -c "$ROOT_DIR/rust/native/sfraw_shim.c" -o "$WORK/sfraw_shim.o"

"$CXX" -shared -static-libstdc++ \
  -Wl,-soname,libsfraw.so -Wl,-z,max-page-size=16384 \
  "$WORK"/*.o -lz -lm -ldl \
  -o "$WORK/libsfraw.so"
"$TOOLCHAIN/llvm-strip" -o "$OUT_DIR/libsfraw.so" "$WORK/libsfraw.so"
echo "LibRaw ready: $OUT_DIR/libsfraw.so"
