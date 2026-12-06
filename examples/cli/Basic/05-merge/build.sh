#!/usr/bin/env bash
# Changing a dictionary: merge applies patches and rebuilds the file, keeping its UUID, settings
# and resource ZIP, and the old file as <name>.odix.bak.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
mkdir -p out
"$ODIX" build fruit.txt -o out/fruit.odix --title "Fruit"

# base_hash identifies an entry's current text; patch.jsonl uses the one shown for apple.
"$ODIX" lookup out/fruit.odix apple

# Two patches, applied in order:
#   patch.txt   (MDict source text) replaces cherry, adds mango, deletes plum and its redirect.
#   patch.jsonl (JSON Lines)        replaces apple, deletes the second bank, adds a note to
#                                   lemon, adds lime and a redirect from apples.
"$ODIX" merge out/fruit.odix patch.txt patch.jsonl --dry-run
"$ODIX" merge out/fruit.odix patch.txt patch.jsonl

for w in apples bank cherry lemon lime mango plum damson; do "$ODIX" lookup out/fruit.odix "$w"; done
ls out

# Applying patch.jsonl again: apple's base_hash no longer matches, so that change is a conflict
# and skipped (--force applies it anyway, --strict writes nothing).
"$ODIX" merge out/fruit.odix patch.jsonl --dry-run
