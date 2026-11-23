#!/bin/sh
# Fixture ticket source: answers, but starts a process in a new session (`setsid`,
# so outside tde's process group) that keeps stdout open, and writes its pid to $1.
# Exits 99 without setsid, so the test can skip.
command -v setsid >/dev/null 2>&1 || exit 99
printf '{"id": "%s", "title": "Escaped"}\n' "$2"
setsid sleep 30 &
echo $! > "$1"
