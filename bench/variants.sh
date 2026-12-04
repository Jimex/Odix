#!/usr/bin/env bash
# Spec open question 8 (block size) and the compact-HTML comparison.
# Builds variants without the full-text index or resources, then times exact
# lookups on each with odix-cli bench (other tests switched off).
#
#   bash bench/variants.sh <large.mdx> <compact.mdx> <out-dir>
# <compact.mdx> is a dictionary that uses compact HTML (Compact="Yes").
set -euo pipefail
cd "$(dirname "$0")/.."
LM="$1"; CM="$2"; OUT="$3"
LS=$(basename "$LM" .mdx); CS=$(basename "$CM" .mdx)
mkdir -p "$OUT"
O=target/release/odix-cli.exe
quick="--prefixes 0 --fuzzy 0 --fts 0 --mdx-fts 0 --open-runs 20 --mdx-open-runs 1"

for kb in 8 16 32 64; do
  d="$OUT/large-${kb}k"
  $O convert "$LM" -o "$d" --force --block-kb "$kb" --no-fts --no-resources --no-verify --json "$d/convert.json" > "$d.log" 2>&1
  echo "== $LS, ${kb} KB blocks: $(grep -F "$LS.odix" "$d.log")"
  $O bench --mdx "$LM" --odix "$d/$LS.odix" --out "$d" $quick | grep -E "Open|Exact|Browsing"
done

for mode in compact expanded; do
  d="$OUT/chinese-$mode"
  extra=""; [ "$mode" = expanded ] && extra="--expand-compact"
  $O convert "$CM" -o "$d" --force --no-fts --no-resources --no-verify $extra --json "$d/convert.json" > "$d.log" 2>&1
  echo "== $CS, $mode: $(grep -E "BLKS|$CS\.odix" "$d.log" | tr -s ' ' | tr '\n' ' ')"
  $O bench --mdx "$CM" --odix "$d/$CS.odix" --out "$d" $quick --lookups 5000 | grep -E "Exact|Browsing"
done
