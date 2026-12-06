#!/usr/bin/env bash
# HTML entries in cards: all five template parts, given with --templates.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
mkdir -p out

"$ODIX" build fruit.txt -o out/fruit.odix --title "Fruit Glossary" --languages en \
  --templates templates --resources res --force

"$ODIX" info out/fruit.odix | grep -E "title|templates|resources"
# The page a reader shows for "apples" (a redirect to apple), placeholders filled in.
"$ODIX" lookup out/fruit.odix apples --page | tee out/apples.html
