#!/usr/bin/env sh
# Stage the site into target/site/: site/ as written, plus the demo and the docs
# screenshots as assets/img/. Images are copied, not committed twice, so
# scripts/check-images.sh (an allowlist) stays satisfied.
#
#   scripts/site-stage.sh   # then open target/site/index.html, or deploy that folder
#
# The pages link to the repository as @REPO@, replaced here, so the owner appears in
# one place. Order: $SITE_REPO_URL, then https://github.com/$GITHUB_REPOSITORY (set in
# Actions, so a moved or renamed repo needs no edit), then the default below. Every
# other link in site/ is relative.
set -eu
cd "$(cd "$(dirname "$0")/.." && pwd)"

repo=${SITE_REPO_URL:-}
[ -n "$repo" ] || { [ -z "${GITHUB_REPOSITORY:-}" ] || repo=https://github.com/$GITHUB_REPOSITORY; }
[ -n "$repo" ] || repo=https://github.com/btilford/tde

out=target/site
rm -rf "$out"
mkdir -p "$out/assets/img"
cp -R site/. "$out/"
for f in "$out"/*.html; do sed "s#@REPO@#$repo#g" "$f" >"$f.tmp" && mv "$f.tmp" "$f"; done
cp docs/demo.gif "$out/assets/img/"
cp docs/screenshots/*.png "$out/assets/img/"
echo "✓ site staged in $out"
