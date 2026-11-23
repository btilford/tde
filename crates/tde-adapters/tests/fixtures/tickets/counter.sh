#!/bin/sh
# Fixture ticket source: appends the id to the file in $1 (one line per run), then
# prints a ticket for it.
echo "$2" >> "$1"
printf '{"id": "%s", "title": "Counted"}\n' "$2"
