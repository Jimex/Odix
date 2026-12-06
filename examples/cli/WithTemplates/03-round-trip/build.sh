#!/usr/bin/env bash
# No --templates: build finds phrases.templates beside phrases.txt. Export writes the
# templates back out as a folder, build picks that folder up again, and merge keeps them.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
mkdir -p out

# 1. Build: "Templates from phrases.templates" in the output.
"$ODIX" build phrases.txt -o out/phrases.odix --title "Travel Phrases" --languages en,zh-Hans

# 2. Export: bare entries in out/edit/phrases.txt, the templates in out/edit/phrases.templates.
"$ODIX" export out/phrases.odix -o out/edit/phrases.txt
ls out/edit/phrases.templates

# 3. Build the exported text again: the same pages, with no options.
"$ODIX" build out/edit/phrases.txt -o out/again/phrases.odix
diff <("$ODIX" lookup out/phrases.odix thanks --page) <("$ODIX" lookup out/again/phrases.odix thanks --page) \
  && echo "Same page after export and build"

# 4. Merge a changed entry: the templates stay as they were.
"$ODIX" merge out/phrases.odix patch.txt --no-backup
"$ODIX" lookup out/phrases.odix goodbye --page
