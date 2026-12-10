#!/bin/sh
# Fixture ticket source: appends the id to the file in $1 (one line per run), then
# fails.
echo "$2" >> "$1"
echo "tracker down" >&2
exit 3
