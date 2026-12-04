#!/usr/bin/env bash
# Builds libodix_ffi.so for the app's three ABIs and copies them into
# Android/libDictEngine/src/main/jniLibs.
#   bash bench/build-android-ffi.sh [ndk-dir]   (default: $ANDROID_NDK_HOME; Windows NDK toolchain)
set -euo pipefail
cd "$(dirname "$0")/.."
NDK="${1:-${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}}"
[ -n "$NDK" ] || { echo "Pass the NDK folder or set ANDROID_NDK_HOME" >&2; exit 1; }
B="$NDK/toolchains/llvm/prebuilt/windows-x86_64/bin"
API=29
OUT=../Android/libDictEngine/src/main/jniLibs
# The converter's MDX sort check needs the app's C++ module; leave it out of the app build.
export ODIX_SORT_CPP=/nonexistent
for spec in "aarch64-linux-android:aarch64-linux-android:arm64-v8a" \
            "armv7-linux-androideabi:armv7a-linux-androideabi:armeabi-v7a" \
            "i686-linux-android:i686-linux-android:x86"; do
  IFS=: read -r target clang abi <<< "$spec"
  t=${target//-/_}
  T=$(echo "$t" | tr a-z A-Z)
  export CC_$t="$B/$clang$API-clang.cmd"
  export CXX_$t="$B/$clang$API-clang++.cmd"
  export AR_$t="$B/llvm-ar.exe"
  export CARGO_TARGET_${T}_LINKER="$B/$clang$API-clang.cmd"
  rustup target add "$target" >/dev/null
  cargo build --profile android -p odix-ffi --target "$target"
  mkdir -p "$OUT/$abi"
  cp "target/$target/android/libodix_ffi.so" "$OUT/$abi/"
  ls -l "$OUT/$abi/libodix_ffi.so"
done
