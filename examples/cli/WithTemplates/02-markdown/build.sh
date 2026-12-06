#!/usr/bin/env bash
# Markdown entries: templates give them CSS and a wrapper, which Markdown itself can't.
# The style sheet is inline in page_head.html, so no resource ZIP is needed.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
mkdir -p out

"$ODIX" build terms.txt -o out/terms.odix --format markdown --title "Computing Terms" \
  --templates templates --force

# "indexes" is a redirect: the page shows the index entry, rendered from Markdown.
"$ODIX" lookup out/terms.odix indexes --page | tee out/indexes.html
