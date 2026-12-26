#!/bin/sh
# Fixture write command that refuses.
cat > /dev/null
echo "state Nope is not a workflow state" >&2
exit 3
