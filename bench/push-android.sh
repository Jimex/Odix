#!/usr/bin/env bash
# Copies the benchmark, its queries and the converted corpus to an Android
# device under /data/local/tmp/odixbench, with numbered file names, and writes
# a manifest with the device paths.
#   bash bench/push-android.sh <corpus-dir> <queries.json> [serial]
set -euo pipefail
cd "$(dirname "$0")/.."
CORPUS="$1"; QUERIES="$2"; SERIAL="${3:-}"
A=(adb); [ -n "$SERIAL" ] && A=(adb -s "$SERIAL")
D=/data/local/tmp/odixbench
export MSYS_NO_PATHCONV=1
"${A[@]}" shell "mkdir -p $D/odix $D/mdx"
"${A[@]}" push target/aarch64-linux-android/release/odix-prefix-bench "$D/"
"${A[@]}" shell "chmod 755 $D/odix-prefix-bench"
"${A[@]}" push "$QUERIES" "$D/queries.json"
M="$CORPUS/manifest-device.tsv"
printf 'index\tstatus\tseconds\tmdx_bytes\todix\tmdx\n' > "$M"
tail -n +2 "$CORPUS/manifest.tsv" | while IFS=$'\t' read -r idx status secs bytes odix mdx; do
  [ "$status" = ok ] || continue
  "${A[@]}" push "$odix" "$D/odix/$idx.odix" > /dev/null < /dev/null
  "${A[@]}" push "$mdx" "$D/mdx/$idx.mdx" > /dev/null < /dev/null
  printf '%s\tok\t%s\t%s\t%s\t%s\n' "$idx" "$secs" "$bytes" "$D/odix/$idx.odix" "$D/mdx/$idx.mdx" >> "$M"
  echo "pushed $idx"
done
"${A[@]}" push "$M" "$D/manifest.tsv"
