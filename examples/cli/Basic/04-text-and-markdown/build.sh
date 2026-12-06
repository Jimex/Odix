#!/usr/bin/env bash
# Entries don't have to be HTML: --format text or markdown stores them as written, and readers
# turn them into HTML when they show them.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
mkdir -p out

# Plain text: line breaks are kept, and < and & are escaped.
"$ODIX" build notes.txt -o out/notes.odix --format text --title "Sea Notes" --force
"$ODIX" lookup out/notes.odix current --html
"$ODIX" lookup out/notes.odix tide

# Markdown: CommonMark, with entry:// links to other headwords.
"$ODIX" build glossary.txt -o out/glossary.odix --format markdown --title "Sea Glossary" --force
"$ODIX" lookup out/glossary.odix tide --html
"$ODIX" lookup out/glossary.odix tide
