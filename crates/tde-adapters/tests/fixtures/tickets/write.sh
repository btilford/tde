#!/bin/sh
# Fixture write command: prints a ticket whose description is the request it read on
# standard input, and whose id is the one in that request.
req=$(cat)
esc=$(printf '%s' "$req" | sed 's/"/\\"/g')
id=$(printf '%s' "$req" | sed 's/.*"id":"\([^"]*\)".*/\1/')
printf '{"id": "%s", "title": "written", "description": "%s"}\n' "$id" "$esc"
