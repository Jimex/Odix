#!/usr/bin/env bash
# Without given templates, build finds them in the entries: the <link> every entry starts with
# goes to page_head, and the text every entry starts and ends with becomes the entry header
# and footer. --no-templates keeps everything in the entries.
set -euo pipefail
cd "$(dirname "$0")"
. ../../odix-cli.sh
rm -rf out
mkdir -p out

# 1. Found in the entries: see "page head" and "entry header/footer" in the report.
"$ODIX" build colours.txt -o out/found/colours.odix --title "Colours" --resources res
"$ODIX" info out/found/colours.odix | grep templates
"$ODIX" lookup out/found/colours.odix red --page

# 2. Nothing moved: every entry keeps its <link> and wrapper.
"$ODIX" build colours.txt -o out/inline/colours.odix --title "Colours" --resources res --no-templates
"$ODIX" info out/inline/colours.odix | grep templates

# 3. The same dictionary with given templates: given/templates holds the parts as files and
#    given/colours.txt the entries without them. Placeholders such as {{headword}} need this
#    way: they are never found in the entries.
"$ODIX" build given/colours.txt -o out/given/colours.odix --title "Colours" --resources res --templates given/templates
"$ODIX" lookup out/given/colours.odix red --page
