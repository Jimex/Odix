#!/usr/bin/env bash
# Contents trees from a JSON file: build, see them, write them out again, and what is reported.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out

# 1. garden.toc.json beside the source is found by its name.
"$ODIX" build garden.txt -o out/garden.odix --title "Garden Words"

# 2. The trees, with the number of their nodes.
"$ODIX" info out/garden.odix

# 3. export writes the trees as out/export/garden.toc.json, and build makes the same of them.
"$ODIX" export out/garden.odix -o out/export/garden.txt
cat out/export/garden.toc.json
"$ODIX" build out/export/garden.txt -o out/again.odix

# 4. A file named with --toc counts instead. Nodes that lead nowhere are reported, and the
#    dictionary is built all the same.
"$ODIX" build garden.txt -o out/mistakes.odix --toc mistakes.toc.json

# 5. The contents of an EPUB 2 book.
"$ODIX" build garden.txt -o out/ncx.odix --toc garden.ncx
"$ODIX" info out/ncx.odix
