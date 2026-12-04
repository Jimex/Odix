#!/usr/bin/env bash
# Converts every MDX under a folder to ODIX for the multi-dictionary prefix
# benchmark. Exact copies (same file name and size) are converted once.
# Only the key structures matter for prefix search, so the full-text index,
# resources and the verify pass are left out and zstd runs at level 3; KEYS
# and HWRD come out byte-identical to a default build.
#
#   bash bench/convert-corpus.sh <mdx-root> <out-dir>
#
# Writes <out-dir>/NNN/<name>.odix and <out-dir>/manifest.tsv:
#   index  status  seconds  mdx-bytes  odix-path  mdx-path
set -uo pipefail
cd "$(dirname "$0")/.."
ROOT="$1"; OUT="$2"
O="$PWD/target/release/odix-cli.exe"
mkdir -p "$OUT"
M="$OUT/manifest.tsv"
printf 'index\tstatus\tseconds\tmdx_bytes\todix\tmdx\n' > "$M"

declare -A seen
i=0
while IFS= read -r -d '' f; do
  size=$(stat -c %s "$f")
  id="$(basename "$f")|$size"
  if [[ -n "${seen[$id]:-}" ]]; then continue; fi
  seen[$id]=1
  i=$((i + 1))
  n=$(printf '%03d' "$i")
  d="$OUT/$n"
  mkdir -p "$d"
  start=$SECONDS
  if "$O" convert "$f" -o "$d" --force --level 3 --no-fts --no-resources --no-verify --json "$d/convert.json" > "$d/convert.log" 2>&1; then
    status=ok
  else
    status=failed
  fi
  secs=$((SECONDS - start))
  odix=$(ls "$d"/*.odix 2>/dev/null | head -1)
  printf '%s\t%s\t%.1f\t%s\t%s\t%s\n' "$n" "$status" "$secs" "$size" "$odix" "$f" >> "$M"
  echo "$n $status ${secs}s $(basename "$f")"
done < <(find "$ROOT" -iname '*.mdx' -print0 | sort -z)
echo "done: $i files"
