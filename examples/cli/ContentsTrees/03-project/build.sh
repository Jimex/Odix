#!/usr/bin/env bash
# Contents trees in a dictionary project. The source is that of 01-contents-file.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out

# 1. An import takes the trees too. In the project they are in the database, not in a file.
"$ODIX" project import ../01-contents-file/garden.txt out/garden
"$ODIX" project toc out/garden/garden.odixproj

# 2. Write them to a file, to edit it.
"$ODIX" project toc out/garden/garden.odixproj --get out/garden.toc.json

# 3. Put the trees of another file in their place. Nothing has the word "pumpkin" yet.
"$ODIX" project toc out/garden/garden.odixproj --set seasons.toc.json

# 4. The check lists that node, and the links to the nodes that are gone. So it fails.
"$ODIX" project check out/garden/garden.odixproj || true

# 5. Back to the first trees, and build.
"$ODIX" project toc out/garden/garden.odixproj --set out/garden.toc.json
"$ODIX" project check out/garden/garden.odixproj
"$ODIX" project build out/garden/garden.odixproj
"$ODIX" info out/garden/build/draft/1/garden.odix
