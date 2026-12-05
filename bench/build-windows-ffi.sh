#!/usr/bin/env bash
# Builds odix_ffi.dll (the C API in crates/odix-ffi, declared in include/odix.h) for 64-bit
# Windows with the C runtime linked in, and copies it into the Windows app:
# WinUI3/DictTangoWinUI/Native/odix_ffi.dll.
#   bash bench/build-windows-ffi.sh [out-dir]
# Needs the MSVC Rust toolchain (x86_64-pc-windows-msvc).
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${1:-../WinUI3/DictTangoWinUI/Native}"
TARGET=x86_64-pc-windows-msvc
# The converter's MDX sort check needs the Android app's C++ module; leave it out of the app build.
export ODIX_SORT_CPP=/nonexistent
# No dependency on the Visual C++ runtime DLLs.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
cargo build --profile ffi -p odix-ffi --target "$TARGET"
mkdir -p "$OUT"
cp "target/$TARGET/ffi/odix_ffi.dll" "$OUT/"
ls -l "$OUT/odix_ffi.dll"
