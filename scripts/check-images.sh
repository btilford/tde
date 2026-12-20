#!/usr/bin/env sh
# Fail if the index holds an image the repo does not allow.
#
# Every committed image stays in every clone's history forever, so images are an
# allowlist, not a habit. On 2026-12-04 the history was rewritten to drop ~3,000 old
# screenshot versions (804 MiB); this gate keeps them from coming back, from a habit
# of committing `mise run media:shots` output or from a stale pre-rewrite branch.
#
# Allowed:
#   docs/screenshots/<entry>.png         every entry in docs/tapes/docs-shots.txt
#   docs/screenshots/<entry>-macos.png   entries marked `os` there
#   docs/demo.gif                        the README demo
#   docs/fixtures/**                     small test fixtures (agent logos)
#
# Validation captures belong in target/media/shots/ (gitignored). To commit another
# screenshot, add it to docs-shots.txt and say why in the merge request.
#
#   scripts/check-images.sh   # checks the index: staged content in a hook, the tree in CI
set -eu
cd "$(cd "$(dirname "$0")/.." && pwd)"

list=docs/tapes/docs-shots.txt
allowed=$(
  sed -e 's/#.*//' "$list" | awk 'NF {
    print "docs/screenshots/" $1 ".png"
    if ($2 == "os") print "docs/screenshots/" $1 "-macos.png"
  }'
)

bad=$(
  git ls-files --cached -- '*.png' '*.gif' '*.jpg' '*.jpeg' '*.webp' '*.bmp' '*.svg' '*.ico' \
    '*.PNG' '*.GIF' '*.JPG' '*.JPEG' |
    while IFS= read -r f; do
      case "$f" in
        (docs/demo.gif | docs/fixtures/*) continue ;;
      esac
      printf '%s\n' "$allowed" | grep -qxF "$f" || printf '%s\n' "$f"
    done
)

if [ -n "$bad" ]; then
  n=$(printf '%s\n' "$bad" | wc -l | tr -d ' ')
  echo "✗ $n image(s) not allowed in the repo:" >&2
  printf '%s\n' "$bad" | head -20 | sed 's/^/    /' >&2
  [ "$n" -gt 20 ] && echo "    ..." >&2
  cat >&2 <<'MSG'
  Screenshots are validation, not history: `mise run media:shots` writes them to
  target/media/shots/, never to git. Only docs/tapes/docs-shots.txt is committed
  (`mise run media:docs`). See AGENTS.md, "Screenshots and the demo".
MSG
  exit 1
fi
echo "✓ images: only the allowed set is tracked"
