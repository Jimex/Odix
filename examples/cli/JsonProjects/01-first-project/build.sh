#!/usr/bin/env bash
# A project from source text whose entries are JSON: import, check, build, look up.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out

# 1. Import: verbs.meta.json, verbs.views and verbs.templates beside the text are used too,
#    and verbs.css and knife.svg are packed.
"$ODIX" project import source/verbs.txt out/verbs

# 2. Check: redirects, links, media, the views, and every entry against views/schema.json.
"$ODIX" project check out/verbs/verbs.odixproj

# 3. Build, with full-text search, into out/verbs/build/release/1.
"$ODIX" project build out/verbs/verbs.odixproj --profile release

# 4. The entries as they are stored, and the page a reader shows for "chop".
"$ODIX" export out/verbs/build/release/1/verbs.odix -o out/export/verbs.txt
grep '^{' out/export/verbs.txt
"$ODIX" lookup out/verbs/build/release/1/verbs.odix chop --page > out/chop.html
cat out/chop.html
