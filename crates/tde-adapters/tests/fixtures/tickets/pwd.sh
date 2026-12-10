#!/bin/sh
# Fixture ticket source: a ticket titled by the directory it runs in.
printf '{"id": "%s", "title": "%s"}\n' "$1" "$(pwd)"
