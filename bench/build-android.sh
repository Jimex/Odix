#!/usr/bin/env bash
# Cross-compiles odix-prefix-bench for arm64 Android with the NDK's clang.
#   bash bench/build-android.sh [ndk-dir]   (default: $ANDROID_NDK_HOME; Windows NDK toolchain)
# Output: target/aarch64-linux-android/release/odix-prefix-bench
set -euo pipefail
cd "$(dirname "$0")/.."
NDK="${1:-${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}}"
[ -n "$NDK" ] || { echo "Pass the NDK folder or set ANDROID_NDK_HOME" >&2; exit 1; }
B="$NDK/toolchains/llvm/prebuilt/windows-x86_64/bin"
export CC_aarch64_linux_android="$B/aarch64-linux-android26-clang.cmd"
export AR_aarch64_linux_android="$B/llvm-ar.exe"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$B/aarch64-linux-android26-clang.cmd"
rustup target add aarch64-linux-android
cargo build --release -p odix-prefix-bench --target aarch64-linux-android
