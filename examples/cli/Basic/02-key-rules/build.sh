#!/usr/bin/env bash
# Key rules: how a typed word is matched to a headword. Case is folded by default; accents,
# spaces and punctuation are kept, except the characters given with --strip-chars.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
mkdir -p out

# 1. The defaults: "rome" and "NEW YORK" find their entries, "email" and "Sao Paulo" don't.
"$ODIX" build places.txt -o out/default.odix --force
for w in rome "NEW YORK" email "Sao Paulo" "São Paulo"; do "$ODIX" lookup out/default.odix "$w"; done

# 2. --strip-chars "-": keys ignore hyphens, so "email" finds e-mail.
"$ODIX" build places.txt -o out/no-hyphens.odix --strip-chars "-" --force
"$ODIX" lookup out/no-hyphens.odix email

# 3. --casefold none: case matters, so "rome" finds nothing and "Rome" finds the entry.
"$ODIX" build places.txt -o out/case.odix --casefold none --force
"$ODIX" lookup out/case.odix rome
"$ODIX" lookup out/case.odix Rome
