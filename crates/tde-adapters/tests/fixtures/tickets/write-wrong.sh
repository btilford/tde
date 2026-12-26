#!/bin/sh
# Fixture write command that answers with another ticket than the one asked about.
cat > /dev/null
printf '{"id": "WRONG-1", "title": "not it"}\n'
