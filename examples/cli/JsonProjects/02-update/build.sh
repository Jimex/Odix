#!/usr/bin/env bash
# Changes from two sides: a reader's edits, and a newer version of the source.
# The source is that of 01-first-project.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
"$ODIX" project import ../01-first-project/source/verbs.txt out/verbs

# 1. A patch, as DictTango exports it: a new example for "simmer".
"$ODIX" project update out/verbs/verbs.odixproj edits.jsonl

# 2. What a newer source would change: "boil" has another example, "steam" is new, and
#    "simmer" was changed on both sides, so yours is kept and it is listed as a conflict.
"$ODIX" project update out/verbs/verbs.odixproj newer/verbs.txt --newer --dry-run

# 3. Take it.
"$ODIX" project update out/verbs/verbs.odixproj newer/verbs.txt --newer

# 4. Build, and look at the three words.
"$ODIX" project check out/verbs/verbs.odixproj
"$ODIX" project build out/verbs/verbs.odixproj
for word in boil simmer steam; do
  "$ODIX" lookup out/verbs/build/draft/1/verbs.odix "$word"
done
