#!/usr/bin/env bash
# Builds libodix_ffi.so (crates/odix-ffi) for the sample's ABIs into app/src/main/jniLibs.
#   bash build-ffi.sh [ndk-dir]        (default: $ANDROID_NDK_HOME, then $ANDROID_NDK_ROOT)
# Needs Rust (rustup) and the Android NDK. Runs on Linux, macOS and Windows (Git Bash).
set -euo pipefail
cd "$(dirname "$0")"
NDK="${1:-${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}}"
[ -n "$NDK" ] || { echo "Pass the NDK folder or set ANDROID_NDK_HOME" >&2; exit 1; }
case "$(uname -s)" in
  Linux*)  HOST=linux-x86_64;   EXE=;      CMD= ;;
  Darwin*) HOST=darwin-x86_64;  EXE=;      CMD= ;;
  *)       HOST=windows-x86_64; EXE=.exe;  CMD=.cmd ;;
esac
B="$NDK/toolchains/llvm/prebuilt/$HOST/bin"
[ -d "$B" ] || { echo "No NDK toolchain at $B" >&2; exit 1; }
API=24  # the app's minSdk
OUT=app/src/main/jniLibs
# The converter's MDX sort check needs C++ code from the DictTango app; leave it out.
export ODIX_SORT_CPP=/nonexistent
for spec in "aarch64-linux-android:aarch64-linux-android:arm64-v8a" \
            "armv7-linux-androideabi:armv7a-linux-androideabi:armeabi-v7a" \
            "x86_64-linux-android:x86_64-linux-android:x86_64"; do
  IFS=: read -r target clang abi <<< "$spec"
  t=${target//-/_}
  T=$(echo "$t" | tr a-z A-Z)
  export CC_$t="$B/$clang$API-clang$CMD"
  export CXX_$t="$B/$clang$API-clang++$CMD"
  export AR_$t="$B/llvm-ar$EXE"
  export CARGO_TARGET_${T}_LINKER="$B/$clang$API-clang$CMD"
  rustup target add "$target" >/dev/null
  cargo build --profile android -p odix-ffi --target "$target"
  mkdir -p "$OUT/$abi"
  cp "../../target/$target/android/libodix_ffi.so" "$OUT/$abi/"
  ls -l "$OUT/$abi/libodix_ffi.so"
done
