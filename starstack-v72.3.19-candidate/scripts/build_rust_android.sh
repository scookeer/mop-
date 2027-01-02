#!/usr/bin/env bash
set -Eeuo pipefail
RUST_DIR="${1:?Rust project directory required}"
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
LINKER="$TOOLCHAIN/aarch64-linux-android26-clang"
[[ -x "$LINKER" ]] || { echo "Missing NDK linker: $LINKER" >&2; exit 2; }
command -v cargo >/dev/null || { echo "Cargo is required to build StarStack's Rust engine." >&2; exit 2; }

export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$LINKER"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_AR="$TOOLCHAIN/llvm-ar"
export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384"

mkdir -p "$OUT_DIR"
# 相机 RAW 直读 (v67.4.25): 先编独立 libsfraw.so (LibRaw CDDL-1.0,
# 静态 STL), 引擎以 camraw feature 链接它, 两库同目录随包。
ROOT_DIR="$(cd "$RUST_DIR/.." && pwd)"
bash "$ROOT_DIR/scripts/build_sfraw_android.sh" "$ROOT_DIR" "$NDK_DIR" "$OUT_DIR"
export SFRAW_SO_DIR="$OUT_DIR"

(cd "$RUST_DIR" && cargo build --release --target aarch64-linux-android --lib --features camraw)
"$TOOLCHAIN/llvm-strip" -o "$OUT_DIR/libsfengine.so" \
  "$RUST_DIR/target/aarch64-linux-android/release/libsfengine.so"
echo "Rust engine ready: $OUT_DIR/libsfengine.so (+ libsfraw.so)"
