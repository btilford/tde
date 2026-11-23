#!/bin/sh
# Fixture ticket source: prints more than tde reads (5 MB of `x`), then exits 0.
head -c 5000000 /dev/zero | tr '\0' x
