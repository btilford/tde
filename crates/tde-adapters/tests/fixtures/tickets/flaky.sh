#!/bin/sh
# Fixture ticket source: fails while the file in $1 exists, else prints a ticket.
if [ -e "$1" ]; then
  echo "tracker unreachable" >&2
  exit 1
fi
printf '{"id": "%s", "title": "Was fine"}\n' "$2"
