#!/bin/sh
# Fixture ticket source: starts a grandchild (no `exec`), writes its pid to the file
# in $1, and waits on it, as a script running curl or glab would. Never answers.
sleep 30 &
echo $! > "$1"
wait
