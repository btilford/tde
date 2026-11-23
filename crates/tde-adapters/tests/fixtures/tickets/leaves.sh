#!/bin/sh
# Fixture ticket source: answers, but leaves a grandchild holding stdout open.
printf '{"id": "%s", "title": "Left one behind"}\n' "$2"
sleep 30 &
echo $! > "$1"
