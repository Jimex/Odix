#!/usr/bin/env bash
# The first dictionary: build it from MDict source text, then look at it.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
mkdir -p out

# Build: each entry is a headword line, its HTML, then </>. @@@LINK= makes a redirect.
"$ODIX" build animals.txt -o out/animals.odix --title "Animals" --languages en --force

# What is in the file: title, key rules, sections.
"$ODIX" info out/animals.odix

# A headword with two entries, and the word list for a prefix, as the app lists it.
"$ODIX" lookup out/animals.odix bat
"$ODIX" lookup out/animals.odix ca --prefix 10

# A redirect: "kitten" finds the cat entry. --page prints the whole page a reader shows.
"$ODIX" lookup out/animals.odix kitten
"$ODIX" lookup out/animals.odix kitten --page

# A word that isn't there: the nearest words of the word list are suggested.
"$ODIX" lookup out/animals.odix hors

# Check every entry and key, and the section checksums.
"$ODIX" verify out/animals.odix
