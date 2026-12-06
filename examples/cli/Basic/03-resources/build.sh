#!/usr/bin/env bash
# Resources: style sheets, pictures and sounds go into <name>.res.zip beside the .odix file.
# Links to them are rewritten to res:// (sound:// too), which readers serve from the ZIP.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
mkdir -p out

# --resources takes folders, ZIPs, MDD files or MDX files (their MDD files and loose files).
"$ODIX" build shapes.txt -o out/shapes.odix --title "Shapes" --resources res

# The ZIP's files, and a check that each one reads and that the ZIP belongs to this .odix
# (its comment holds the file's UUID).
"$ODIX" res list out/shapes.res.zip
"$ODIX" res verify out/shapes.res.zip --for out/shapes.odix

# The links as stored: res://img/circle.svg and res://audio/ding.wav.
"$ODIX" lookup out/shapes.odix circle --page

# Resources can also be packed on their own, and extracted again.
"$ODIX" res pack res -o out/packed.zip
"$ODIX" res extract out/packed.zip -o out/extracted
