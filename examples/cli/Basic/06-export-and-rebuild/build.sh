#!/usr/bin/env bash
# A dictionary's settings, and export: ODIX back to MDict source text with a settings file,
# which build reads to make the same dictionary again.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
mkdir -p out

# 1. Build with settings: title, description, languages, author, licence and key rules.
"$ODIX" build verbs.txt -o out/verbs.odix --title "Little Verb Book" --description-file about.html \
  --languages en --author "odix examples" --licence "CC0-1.0" --strip-chars "-"
"$ODIX" lookup out/verbs.odix setup

# 2. Export: out/text/verbs.txt holds the entries, verbs.meta.json the settings.
"$ODIX" export out/verbs.odix -o out/text/verbs.txt
cat out/text/verbs.meta.json; echo

# 3. Build the text again: verbs.meta.json is found beside it, so no options are needed.
"$ODIX" build out/text/verbs.txt -o out/again/verbs.odix
"$ODIX" info out/again/verbs.odix | grep -E "title|description|author|licence|keys "

# 4. --like takes the same settings from an existing ODIX file instead.
"$ODIX" build verbs.txt -o out/like/verbs.odix --like out/verbs.odix
"$ODIX" lookup out/like/verbs.odix setup
