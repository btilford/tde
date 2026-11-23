#!/bin/sh
# Fixture ticket source: echoes its argument count and arguments in the title, to
# check the id arrives as exactly one argument where `{id}` stood.
printf '{"id": "%s", "title": "%s:%s|%s|%s"}\n' "$2" "$#" "$1" "$2" "$3"
