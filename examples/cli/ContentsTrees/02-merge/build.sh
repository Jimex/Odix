#!/usr/bin/env bash
# What becomes of contents trees when a dictionary is changed. The source is that of
# 01-contents-file.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
"$ODIX" build ../01-contents-file/garden.txt -o out/garden.odix --title "Garden Words"

# 1. patch.txt replaces tomato, deletes mint and adds pumpkin. The node of tomato leads to the
#    new text; that of mint becomes a heading, which the report says.
"$ODIX" merge out/garden.odix patch.txt

# 2. The trees as they are now: "mint" has no entry any more.
"$ODIX" export out/garden.odix -o out/export/garden.txt
cat out/export/garden.toc.json
