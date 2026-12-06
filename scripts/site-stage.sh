#!/usr/bin/env sh
# Stage the site into target/site/: site/ as written, plus the demo and the docs
# screenshots as assets/img/. Images are copied, not committed twice, so
# scripts/check-images.sh (an allowlist) stays satisfied.
#
#   scripts/site-stage.sh   # then open target/site/index.html, or deploy that folder
set -eu
cd "$(cd "$(dirname "$0")/.." && pwd)"

out=target/site
rm -rf "$out"
mkdir -p "$out/assets/img"
cp -R site/. "$out/"
cp docs/demo.gif "$out/assets/img/"
cp docs/screenshots/*.png "$out/assets/img/"
echo "✓ site staged in $out"
