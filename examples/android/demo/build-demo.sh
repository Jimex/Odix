#!/usr/bin/env bash
# Rebuilds the sample's bundled dictionary (app/src/main/assets/demo.odix and demo.zip)
# from demo.txt and the files in res/, with odix-cli from this workspace.
set -euo pipefail
cd "$(dirname "$0")"
ASSETS=../app/src/main/assets
mkdir -p "$ASSETS"
cargo run --release -q -p odix-tools --bin odix-cli -- build demo.txt \
  -o "$ASSETS/demo.odix" --title "Fruit Demo" \
  --description "A small sample dictionary for the ODIX Android sample." \
  --languages en --format html --resources res --force
