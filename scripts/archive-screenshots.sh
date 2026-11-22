#!/usr/bin/env bash
# Archive freshly-captured screenshots into the long-term visual history.
#
# Usage:
#   scripts/archive-screenshots.sh [--dest DIR] [--ref REF] [--epic EPIC] [--milestone]
#                                  [--title TITLE] [--note NOTE] [file ...]
#
#   --dest       archive root. Defaults to $TDE_SCREENSHOT_ARCHIVE. The history lives
#                outside this repo (with the rest of the product tracking), so the path
#                is supplied by the environment — never hardcoded here.
#   --ref        ticket / MR reference (e.g. mr-12, tde-42). Default: the open MR for
#                this branch, else the branch name.
#   --epic       epic this batch belongs to (slug or name). Groups the timeline.
#   --milestone  mark this batch as the END of that epic — milestones are the only
#                images shown on the top-level index page.
#   --title      short human label for the batch. Default: subject of HEAD.
#   --note       optional extra line stored with the batch.
#   --all        archive every PNG in docs/screenshots/, not only the changed ones.
#   file...      explicit PNGs. Default: the PNGs in docs/screenshots/ that differ from
#                the merge base with master (committed on this branch or not yet).
#
# Ported from the vol repo's script of the same name. tde commits its current
# screenshots at stable names (docs/screenshots/<shot>-<cols>.png), so the surface is
# the file name and "what changed" comes from git, not from capture timestamps.
#
# Layout, under the archive root:
#   history/<YYYY-MM>/<YYYYMMDD-HHMMSS>-<surface>-<ref>.png
#   history/<YYYY-MM>.md   month page — every batch, images inline
#   SCREENSHOTS.md         top index — epic milestones + text-only tables
#   history/log.tsv        append-only ledger; the pages build from it
#
# Filenames sort chronologically, so the directories are themselves the timeline; the
# markdown is the browsable rendering. Never hand-edit the .md files — regenerated here.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1

SRC="$ROOT/docs/screenshots"
ALL="0"
HEADER=$'timestamp\tsurface\tref\tfile\tepic\tmilestone\ttitle\tnote'

log() { printf '\033[1;36m[archive]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[archive]\033[0m %s\n' "$*" >&2; }
die() {
  printf '\033[1;31m[archive]\033[0m %s\n' "$*" >&2
  exit 1
}

DEST="${TDE_SCREENSHOT_ARCHIVE:-}"
REF=""
EPIC=""
MILESTONE="0"
TITLE=""
NOTE=""
files=()
while [ $# -gt 0 ]; do
  case "$1" in
    --dest)
      DEST="${2:-}"
      shift 2
      ;;
    --ref)
      REF="${2:-}"
      shift 2
      ;;
    --epic)
      EPIC="${2:-}"
      shift 2
      ;;
    --milestone)
      MILESTONE="1"
      shift
      ;;
    --all)
      ALL="1"
      shift
      ;;
    --title)
      TITLE="${2:-}"
      shift 2
      ;;
    --note)
      NOTE="${2:-}"
      shift 2
      ;;
    -h | --help)
      sed -n '2,35p' "$0"
      exit 0
      ;;
    *)
      files+=("$1")
      shift
      ;;
  esac
done

[ -n "$DEST" ] || die "no archive root — set \$TDE_SCREENSHOT_ARCHIVE or pass --dest DIR (see docs/media.md)"
[ -d "$DEST" ] || die "archive root does not exist: $DEST"
case "$DEST" in "$ROOT" | "$ROOT"/*) die "archive root must be outside the repo: $DEST" ;; esac

[ "$MILESTONE" = "1" ] && [ -z "$EPIC" ] && die "--milestone requires --epic"

HIST="$DEST/history"
LEDGER="$HIST/log.tsv"

branch="$(git rev-parse --abbrev-ref HEAD 2> /dev/null)"

# Ref: prefer the open MR for this branch so history rows link straight to the ticket.
if [ -z "$REF" ]; then
  if command -v glab > /dev/null 2>&1; then
    mrnum="$(glab api "projects/:id/merge_requests?source_branch=$branch&state=opened" 2> /dev/null |
      sed -n 's/.*"iid":\([0-9]*\).*/\1/p' | head -1)"
    [ -n "${mrnum:-}" ] && REF="mr-$mrnum"
  fi
fi
[ -z "$REF" ] && REF="$branch"
REF="$(printf '%s' "$REF" | tr -c 'A-Za-z0-9._-' '-')"

[ -z "$TITLE" ] && TITLE="$(git log -1 --pretty=%s 2> /dev/null)"

# Tabs would corrupt the TSV; newlines would corrupt the row.
sanitize() { printf '%s' "$1" | tr '\t\n' '  '; }
EPIC="$(sanitize "$EPIC")"
TITLE="$(sanitize "$TITLE")"
NOTE="$(sanitize "$NOTE")"

# Default set: the shots this branch changed, so an unchanged surface is not archived
# again on every run.
if [ ${#files[@]} -eq 0 ]; then
  [ -d "$SRC" ] || die "no $SRC — run 'mise run media:shots' first"
  if [ "$ALL" = "1" ]; then
    while IFS= read -r path; do files+=("$path"); done < <(find "$SRC" -maxdepth 1 -name '*.png' | sort)
  else
    base="$(git merge-base HEAD origin/master 2> /dev/null || git merge-base HEAD master)"
    while IFS= read -r rel; do
      [ -f "$ROOT/$rel" ] && files+=("$ROOT/$rel")
    done < <({
      git diff --name-only "$base" -- docs/screenshots
      git ls-files --others --exclude-standard -- docs/screenshots
    } | grep '\.png$' | sort -u)
  fi
fi

[ ${#files[@]} -eq 0 ] && die "no changed screenshots in $SRC (run 'mise run media:shots', or pass --all)"

TS="$(date +%Y%m%d-%H%M%S)"
MONTH="${TS:0:4}-${TS:4:2}"

mkdir -p "$HIST/$MONTH" || die "cannot write to $HIST"
[ -f "$LEDGER" ] || printf '%s\n' "$HEADER" > "$LEDGER"

n=0
for f in "${files[@]}"; do
  [ -f "$f" ] || {
    warn "missing: $f; skip"
    continue
  }
  base="$(basename "$f")"
  surface="${base%.png}"
  dest="$HIST/$MONTH/$TS-$surface-$REF.png"
  cp -- "$f" "$dest" || {
    warn "copy failed: $f"
    continue
  }
  # Lossless shrink when available — the archive keeps these forever.
  command -v oxipng > /dev/null 2>&1 && oxipng -q -o2 --strip safe "$dest" > /dev/null 2>&1
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$TS" "$surface" "$REF" "$MONTH/$(basename "$dest")" "$EPIC" "$MILESTONE" "$TITLE" "$NOTE" >> "$LEDGER"
  log "archived $surface -> $dest"
  n=$((n + 1))
done

[ "$n" -eq 0 ] && die "nothing archived"

python3 "$ROOT/scripts/render-screenshot-history.py" --dest "$DEST" || die "render failed"

summary="$n image(s) under ref '$REF'"
[ -n "$EPIC" ] && summary="$summary, epic '$EPIC'"
[ "$MILESTONE" = "1" ] && summary="$summary (epic milestone)"
log "$summary"
log "index: $DEST/SCREENSHOTS.md · month page: $HIST/$MONTH.md"
