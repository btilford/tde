#!/usr/bin/env sh
# Fail if tracked content contains a machine-local VALUE, or a generic private
# pattern.
#
#   no-local-values.sh              # staged additions (pre-commit)
#   no-local-values.sh --all        # whole tree (mise run lint:private, CI)
#   no-local-values.sh --message F  # one commit message, PR title or body (commit-msg hook)
#   no-local-values.sh --range BASE [HEAD]
#                                   # every commit message in BASE..HEAD, plus $GATE_TITLE and
#                                   # $GATE_BODY; output withheld, SHAs only (CI)
#   no-local-values.sh --check-pin  # this file still matches no-local-values.sha256
#
# Exit status: 0 clean, 1 a finding, 2 the gate could not run (bad arguments, git
# failed, or a mode that must scan something scanned nothing). A gate that checks
# nothing must never report success.
#
# Maintained in this repo until a shared tool replaces it in CI. After any edit,
# refresh the pin beside it (sha256 of this file into no-local-values.sha256);
# --check-pin fails on drift, so an edit cannot land unnoticed. Paths to skip come
# from an optional .no-local-values.exclude at the repo root.
#
# A commit message is published exactly like file content, so `--message` runs the
# same three halves over the message file.
#
# Three halves, on purpose:
#
# 1. VALUES from ~/.config/dotfiles/local.env. A denylist of the actual hostnames
#    cannot live in this repo — committing it would publish the very strings it
#    protects. So the values are read from the untracked file at run time, and
#    only the VARIABLE NAME is ever printed. Side effect worth having: this also
#    blocks committing local.env itself.
#    Skipped when local.env is absent, e.g. in CI. That is why half 2 exists.
#
# 2. GENERIC patterns that are private by shape rather than by value, so they are
#    safe to write down and work everywhere including CI. CI runs these only.
#
# 3. LOCAL patterns from ~/.config/dotfiles/scrub.patterns — an untracked list of
#    regexes for things private by *identity* rather than by shape or by being
#    config: an employer name, a client, an internal project directory. No pattern
#    can distinguish a company name from any other word, and such a name is not a
#    value any config consumes, so halves 1 and 2 are both blind to it. Same
#    discipline as half 1: the file is untracked and only its LINE NUMBER is ever
#    printed, never the pattern.
#
# No file of private values, and no file of their HASHES, is ever committed: a hash
# lets anyone confirm a guess. Identity checks therefore run in local hooks only.
#
# POSIX sh with only git/grep/sed (plus tr/cmp/cut/head/paste/mktemp, all in busybox):
# the CI images ship no extra tooling. No GNU-only flags: it also runs under dash and
# under macOS bash 3.2 with BSD tools.
#
# Every mode turns its input into RECORDS of the form <path>:<line>:<text> (a commit
# message is the path "(message)"), so each check sees the same shape whether it runs
# on the tree, on staged additions or on a message, and a path-sensitive exemption (the
# SVG one) agrees across modes.
#
# The marker `gate-allow` on a line opts THAT LINE out of the generic shape checks
# (section 2). It is per-line only and visible in review; there is no file-wide
# equivalent (the optional .no-local-values.exclude names exact paths and exists only
# for files whose bytes are not text). It never opts a line out of the local.env
# values or the local scrub patterns: those name an identity, and an identity has no
# legitimate exception. The marker is matched on the line's TEXT only, never on its
# path, so a file whose name contains it is not exempt.

set -u
# No pathname expansion: the token loops word-split extracted values, and a glob-shaped
# string must stay a string, never expand to filenames.
set -f

env_file="${DOTFILES_LOCAL_ENV:-$HOME/.config/dotfiles/local.env}"
patterns_file="${DOTFILES_SCRUB_PATTERNS:-$HOME/.config/dotfiles/scrub.patterns}"
mode="${1:-staged}"
status=0

self_dir="$(cd "$(dirname "$0")" && pwd)"
self="$self_dir/$(basename "$0")"
cd "$self_dir/.." || exit 1
self_rel="${self#"$PWD"/}"

case "$mode" in
  staged | --all | --message | --raw-message | --range | --check-pin) ;;
  *)
    echo "usage: $self_rel [--all | --message FILE | --range BASE [HEAD] | --check-pin]" >&2
    exit 2
    ;;
esac

# Drift guard: the pin is the sha256 of this file, recorded beside it, so an edit
# that skipped review of the pin fails here.
if [ "$mode" = "--check-pin" ]; then
  pin_file="$self_dir/no-local-values.sha256"
  [ -r "$pin_file" ] || {
    echo "  ✗ $pin_file missing" >&2
    exit 2
  }
  if command -v sha256sum > /dev/null 2>&1; then
    actual=$(sha256sum "$self" 2> /dev/null | cut -d' ' -f1)
  elif command -v shasum > /dev/null 2>&1; then
    actual=$(shasum -a 256 "$self" 2> /dev/null | cut -d' ' -f1)
  else
    actual=''
  fi
  if [ -z "$actual" ]; then
    echo "  ✗ neither sha256sum nor shasum is installed — cannot check the pin" >&2
    exit 2
  fi
  expected=$(tr -d '[:space:]' < "$pin_file")
  if [ "$actual" != "$expected" ]; then
    echo "  ✗ $self_rel drifted from its pin (no-local-values.sha256)." >&2
    echo "    After a reviewed edit, refresh the pin: sha256 of the script into that file." >&2
    exit 1
  fi
  exit 0
fi

# --range BASE [HEAD]: gate every commit message in BASE..HEAD, plus the title and
# description a forge supplies in $GATE_TITLE / $GATE_BODY, with ONE call, so a CI job
# is a single line and cannot drift from its siblings. A message is published exactly
# like file content, and --message prints the offending line, which a job log would
# publish too — so each message is checked with the output dropped and only the commit
# SHA is named.
#
# Each message is the RAW %B, scanned with nothing stripped (--raw-message): a line
# that looks like git's editor template or a scissors line is still published when
# it was committed, so it must not hide the text after it.
#
# Fails closed (exit 2) when it cannot check what it was asked to:
#   - HEAD does not resolve, or git rev-list / git log fails;
#   - the range is empty although BASE and HEAD differ (HEAD is behind BASE).
# An EMPTY or all-zero BASE (a new branch, a forge's "no before" SHA) checks HEAD
# alone. A BASE that does not resolve (history rewritten by a force-push, so the old
# tip was never fetched) also checks HEAD alone, with a warning. BASE equal to HEAD
# legitimately has no commits to check; that alone exits 0, saying so.
range_fail() {
  echo "  ✗ --range: $1 — nothing was checked" >&2
  exit 2
}
if [ "$mode" = "--range" ]; then
  base="${2:-}"
  tip="${3:-HEAD}"
  tip_sha=$(git rev-parse --verify --quiet "$tip^{commit}") || range_fail "HEAD '$tip' does not resolve to a commit"
  [ -n "$tip_sha" ] || range_fail "HEAD '$tip' does not resolve to a commit"
  case "$base" in
    '' | *[!0]*) ;;
    *) base='' ;; # all zeros
  esac
  if [ -z "$base" ]; then
    commits="$tip_sha"
  elif base_sha=$(git rev-parse --verify --quiet "$base^{commit}") && [ -n "$base_sha" ]; then
    commits=$(git rev-list "$base_sha..$tip_sha") || range_fail "git rev-list failed"
    if [ -z "$commits" ] && [ "$base_sha" != "$tip_sha" ]; then
      range_fail "BASE..HEAD is empty but BASE is not HEAD"
    fi
  else
    echo "  · --range: BASE '$base' does not resolve; checking HEAD alone" >&2
    commits="$tip_sha"
  fi
  rmsg=$(mktemp) || exit 2
  trap 'rm -f "$rmsg"' EXIT INT TERM
  checked=0
  for c in $commits; do
    git log -1 --format=%B "$c" > "$rmsg" || range_fail "git log failed for commit $c"
    checked=$((checked + 1))
    sh "$self" --raw-message "$rmsg" > /dev/null 2>&1
    rc=$?
    if [ "$rc" -eq 1 ]; then
      echo "  ✗ commit $c: message fails the private-content gate (content withheld; run: $self_rel --message FILE locally)"
      [ "$status" -eq 2 ] || status=1
    elif [ "$rc" -ne 0 ]; then
      echo "  ✗ commit $c: the gate could not check this message (exit $rc)"
      status=2
    fi
  done
  for pair in "title:${GATE_TITLE:-}" "description:${GATE_BODY:-}"; do
    text=${pair#*:}
    [ -n "$text" ] || continue
    printf '%s\n' "$text" > "$rmsg"
    sh "$self" --raw-message "$rmsg" > /dev/null 2>&1
    rc=$?
    if [ "$rc" -eq 1 ]; then
      echo "  ✗ ${pair%%:*}: fails the private-content gate (content withheld)"
      [ "$status" -eq 2 ] || status=1
    elif [ "$rc" -ne 0 ]; then
      echo "  ✗ ${pair%%:*}: the gate could not check it (exit $rc)"
      status=2
    fi
  done
  if [ "$checked" -eq 0 ]; then
    echo "checked 0 commit message(s): BASE is HEAD, no new commits"
  else
    echo "checked $checked commit message(s)"
  fi
  exit "$status"
fi

# Files whose BYTES are not content: a rendered PDF whose compressed streams happen
# to contain runs that read as a dotted quad or a phone number. Binary files are
# already skipped (see below), so this list is for the rare case git cannot tell.
#
# Deliberately a LITERAL PATH LIST in an optional .no-local-values.exclude at the
# repo root (one exact path per line, '#' comments), not an extension rule: "skip every
# .pdf" would silently cover a future PDF that does carry a real address, and this
# gate's whole value is that nothing opts out quietly. It lives in a file, not here,
# so that adding a path is a reviewed change to data, not to the gate.
exclude_paths=''
if [ -r .no-local-values.exclude ]; then
  exclude_paths=$(grep -vE '^[[:space:]]*(#|$)' .no-local-values.exclude)
fi

# is_text FILE: no NUL byte in it. POSIX tr/cmp, so busybox and GNU agree.
is_text() { tr -d '\000' < "$1" | cmp -s - "$1"; }

# Whole tree. git grep, not grep -I over ls-files: binary detection must be the SAME on
# every platform (busybox grep does not skip binaries the way GNU grep -I does, so a
# PNG's compressed bytes tripped the IP/phone checks in CI while every developer machine
# was clean). git grep -I uses git's own NUL test everywhere.
#
# But git also treats a file as binary when .gitattributes says `binary` / `-diff`, and a
# committed attribute must not be a way to hide a text file from the gate. Those files
# are rescanned with -a when they really contain no NUL byte.
#
# Every git call is checked, with its stderr left visible: outside a work tree, or with
# a broken index, git fails, and an unchecked failure is an empty corpus that passes.
# The caller runs this with its output in a file, not in $(...), so the exit status
# survives. git grep exits 1 for "no lines", which is not an error here; the empty
# corpus is caught by the caller.
tree_records() {
  git rev-parse --is-inside-work-tree > /dev/null || return 2
  git grep --no-color -nI -e ''
  [ $? -le 1 ] || return 2
  attr_tmp=$(mktemp) || return 2
  if ! git ls-files -z > "$attr_tmp" ||
    ! git check-attr --stdin -z diff < "$attr_tmp" | tr '\0' '\n' > "$attr_tmp.out"; then
    rm -f "$attr_tmp" "$attr_tmp.out"
    return 2
  fi
  rc=0
  while IFS= read -r p && IFS= read -r _ && IFS= read -r v; do
    [ "$v" = unset ] || continue
    [ -f "$p" ] && is_text "$p" || continue
    git grep --no-color -na -e '' -- "$p"
    [ $? -le 1 ] || rc=2
  done < "$attr_tmp.out"
  rm -f "$attr_tmp" "$attr_tmp.out"
  return "$rc"
}

# Staged additions, as <path>:<line>:<text> with the NEW line number. The diff is
# requested in one fixed shape whatever the user's config says (diff.noprefix,
# diff.mnemonicPrefix, an external diff driver, textconv), and with --text so a
# `binary` attribute cannot hide hunks; a blob with a NUL byte is skipped as binary.
staged_records() {
  blob_tmp=$(mktemp) || return 1
  # Runs in a $(...) subshell, so this trap is the subshell's own: an interrupt mid-scan
  # does not leave the temp file behind.
  trap 'rm -f "$blob_tmp"' EXIT INT TERM
  git diff --cached --name-only --diff-filter=ACMR -z | tr '\0' '\n' | while IFS= read -r f; do
    [ -n "$f" ] || continue
    git cat-file blob ":$f" > "$blob_tmp" 2> /dev/null || continue
    is_text "$blob_tmp" || continue
    n=0
    started=0
    git diff --cached -U0 --no-color --no-ext-diff --no-textconv --text --no-renames \
      --src-prefix=a/ --dst-prefix=b/ -- "$f" | while IFS= read -r l; do
      case "$l" in
        '@@ '*)
          n=$(printf '%s' "$l" | sed -E 's/^@@ -[0-9,]+ \+([0-9]+).*/\1/')
          started=1
          ;;
        '+'*)
          if [ "$started" = 1 ]; then
            printf '%s:%s:%s\n' "$f" "$n" "${l#+}"
            n=$((n + 1))
          fi
          ;;
      esac
    done
  done
  rm -f "$blob_tmp"
}

# A commit message, in the commit-msg hook. Only git's scissors line and what follows
# it are dropped: below it is the `commit -v` diff, which git itself removes. Every
# other `#` line is kept: `git commit -m` keeps such lines, so they are published, and a
# line that merely looks like git's editor template must not hide the text after it.
message_records() {
  sed -E '/^# -{20,} >8 -{20,}$/,$d' "$1" | grep -n '' | sed -E 's/^([0-9]+):/(message):\1:/'
}

# A message exactly as published (--range): nothing is dropped.
raw_message_records() {
  grep -n '' "$1" | sed -E 's/^([0-9]+):/(message):\1:/'
}

case "$mode" in
  --all)
    tree_tmp=$(mktemp) || exit 2
    tree_records > "$tree_tmp"
    rc=$?
    content=$(cat "$tree_tmp")
    rm -f "$tree_tmp"
    if [ "$rc" -ne 0 ]; then
      echo "  ✗ --all: git failed (not a work tree, or the index cannot be read) — nothing was checked" >&2
      exit 2
    fi
    ;;
  --message | --raw-message)
    msg_file="${2:-}"
    [ -n "$msg_file" ] || {
      echo "  ✗ $mode needs a file" >&2
      exit 2
    }
    [ -r "$msg_file" ] || {
      echo "  ✗ cannot read $msg_file" >&2
      exit 2
    }
    if [ "$mode" = "--raw-message" ]; then
      content=$(raw_message_records "$msg_file")
    else
      content=$(message_records "$msg_file")
    fi
    ;;
  *) content=$(staged_records) ;;
esac

# Exact paths from .no-local-values.exclude, anchored at the start of the record: a
# line of prose that merely mentions "docs/a.pdf:" is not that file, and neither is
# "sub/docs/a.pdf".
#
# GUARDED on a non-empty list, and that guard is load-bearing: an empty pattern would
# match every record, drop the ENTIRE corpus and let the gate pass by scanning nothing.
# It is exactly the failure this repo keeps re-learning (a gate that silently checks
# nothing reports success).
if [ -n "$exclude_paths" ] && [ "$mode" != "--message" ] && [ "$mode" != "--raw-message" ]; then
  exclude_re=$(printf '%s\n' "$exclude_paths" | sed 's#[][\.*^$(){}?+|]#\\&#g' | paste -sd'|' -)
  content=$(printf '%s\n' "$content" | grep -vE "^($exclude_re):[0-9]+:")
fi

# An empty corpus is clean for a staged commit (nothing added) or an empty message, but
# never for the whole tree: a tree with no text in it means the scan saw nothing.
if [ -z "$content" ]; then
  if [ "$mode" = "--all" ]; then
    echo "  ✗ --all: no tracked text to scan — nothing was checked" >&2
    exit 2
  fi
  exit 0
fi

# ---------------------------------------------------------------------------
# 1. Values from local.env
# ---------------------------------------------------------------------------
# Matching is grep -F, on purpose: a value may contain regex metacharacters, and
# treating it as a pattern would either error or match the wrong thing. The
# assumption that comes with byte-exact matching is that a value appears in a
# file exactly as it appears in local.env. That holds for prose, code and
# config. It does NOT hold for markdown.
#
# A markdown table delimits cells with "|", so a literal pipe inside a cell must
# be written "\|" or the table splits there. The value goes in as one string and
# lands as a different one, and grep -F compares bytes:
#
#   verbatim value flagged?  YES
#   escaped copy flagged?    NO      <- same value, in a table cell
#
# Writing the value in a table CORRECTLY is what defeats a byte-exact check.
#
# The drift runs in BOTH directions. A value is often itself a regex, so it arrives carrying its own escapes
# — and prose about it tends to drop those while markdown adds its own. A value
# can lose its backslash-dot AND gain escaped pipes, so de-escaping only the
# content is not enough.
#
# So both sides are normalised: backslashes before punctuation are stripped from
# the content and from the value, and the comparison is made on the results, in
# addition to the verbatim one. Stripping is safe in this direction — it can only
# make a string more literal, never invent a match — which is why it is done to
# both strings rather than by turning the value into a pattern. The latter would
# mean giving up grep -F's one real safety property.
#
# Still NOT covered, and worth knowing: a value broken across two lines (by a
# formatter or a hand wrap) matches nothing, because content is scanned per
# line. Entity-encoded and percent-encoded forms are likewise untouched.
unescape() { sed 's/\\\([]|`*_[<>#+.!(){}~-]\)/\1/g'; }
content_unescaped=$(printf '%s' "$content" | unescape)

if [ -r "$env_file" ]; then
  while IFS= read -r line; do
    case "$line" in '' | '#'*) continue ;; esac

    var=$(printf '%s' "$line" | sed -nE 's/^[[:space:]]*([A-Za-z_][A-Za-z0-9_]*)[[:space:]]*=.*/\1/p')
    val=$(printf '%s' "$line" | sed -nE 's/^[^=]*=[[:space:]]*(.*)$/\1/p')

    [ -n "$var" ] || continue

    # Variables whose values are not private by nature, and which therefore MUST
    # be allowed to appear in tracked files. This list is about false positives,
    # not exemptions: nothing here identifies a machine, a network or a person.
    #
    #   DOTFILES_PROFILE  is literally "personal" or "work". "personal" is eight
    #                     characters, so it clears the length floor below, and it
    #                     is an ordinary English word that appears in prose and
    #                     comments constantly — it would fail every commit.
    #   HF_HOME           a filesystem path to a model store. Discloses nothing,
    #   HF_HUB_CACHE      and the example file needs to show the real shape.
    #
    # Keep this list SHORT and justify each addition. A variable belongs here
    # only if publishing its value is harmless; if in doubt, leave it out and
    # change the value instead.
    case "$var" in
      DOTFILES_PROFILE | HF_HOME | HF_HUB_CACHE) continue ;;
    esac

    # LOOPBACK VALUES ARE EXEMPT BY VALUE, NOT BY VARIABLE NAME.
    #
    # A loopback address resolves to whatever host reads it, so it names no
    # machine and discloses no network — it is the one class of endpoint that is
    # safe to publish by construction. Once a machine runs its own inference
    # server, its AI_GATEWAY and OLLAMA_HOST are loopback, and a name-based
    # exemption would then wave through whatever those variables held next.
    # Testing the value keeps the gate armed if either is ever repointed at a
    # real host.
    #
    # This is what lets 127.0.0.1 appear in continue/.continue/config.yaml, the
    # ollama LaunchAgent and the atuin-ai-server compose file — all of which need
    # a literal, because those formats have no environment interpolation.
    case "$val" in
      127.0.0.1 | 127.0.0.1:* | \
        http://127.0.0.1 | http://127.0.0.1[:/]* | \
        localhost | localhost:* | http://localhost | http://localhost[:/]* | \
        "[::1]" | "[::1]:"* | "http://[::1]" | "http://[::1][:/]"*) continue ;;
    esac

    # Short values produce false positives (a bare port, "true", an empty var).
    [ ${#val} -ge 8 ] || continue

    val_unescaped=$(printf '%s' "$val" | unescape)
    if printf '%s' "$content" | grep -qF -- "$val" ||
      printf '%s' "$content_unescaped" | grep -qF -- "$val" ||
      printf '%s' "$content_unescaped" | grep -qF -- "$val_unescaped"; then
      echo "  ✗ content contains the value of \$$var" >&2
      status=1
    fi
  done < "$env_file"
else
  echo "  · $env_file not readable — value check skipped (pattern check still runs)" >&2
fi

# ---------------------------------------------------------------------------
# 2. Generic patterns
# ---------------------------------------------------------------------------
# Every check feeds the same reporter. A hit is a grep -n record, "<n>:<path>:<line>:<text>".
# Tree mode is the one CI runs, and a CI job log is a published surface once the mirror is
# public: printing the offending line there would disclose the exact value this gate exists
# to keep out, so --all reports the location only. Staged and message modes run in the
# author's own terminal, on text they just wrote, and show the line.
print_hits() {
  if [ "$mode" = "--all" ]; then
    printf '%s\n' "$1" | cut -d: -f2,3 | sed 's/^/      /' >&2
    echo "      (content withheld — run: $self_rel --all locally)" >&2
  else
    printf '%s\n' "$1" | sed -E 's/^[0-9]+:/      /' >&2
  fi
}

# report_hits LABEL HITS: print a finding (at most five lines) and fail the run.
report_hits() {
  [ -n "$2" ] || return 0
  echo "  ✗ $1:" >&2
  print_hits "$(printf '%s\n' "$2" | head -5)"
  status=1
}

# check_pattern LABEL PATTERN [EXTRA_EXCLUDE] [SCRUB] [NOSHARED]
#
# EXTRA_EXCLUDE drops whole lines for THIS pattern only.
#
# SCRUB (optional) is a complete sed -E script that rewrites exempt VALUES to "X" before
# matching, so the exemption is per-value: a line holding an exempt value and a real
# one still fails. Give it explicit group numbers and have the replacement put boundary
# groups back. It runs twice so two exempt values one character apart both go (the
# first match consumes the shared boundary).
#
# SHARED_EXCL drops WHOLE LINES (a word like "example", a <tag>). That is only right for
# the serial check; pass NOSHARED=1 for any check that must see every value.
SHARED_EXCL='example|placeholder|<[a-z-]+>|0\.0\.0\.0|127\.0\.0\.1|SERIAL|MODEL|VENDOR|Vendor Inc'

check_pattern() {
  pattern="$2"
  extra="${3:-}"
  scrub="${4:-}"
  noshared="${5:-0}"
  src="$content"
  [ -n "$scrub" ] && src=$(printf '%s' "$content" | sed -E "$scrub" | sed -E "$scrub")
  # gate-allow is matched after the <n>:<path>:<line>: prefix, so a path cannot carry it.
  hits=$(printf '%s' "$src" | grep -nE "$pattern" | sed -E '/^[0-9]+:[^:]*:[0-9]+:.*gate-allow/d')
  [ "$noshared" = 1 ] || hits=$(printf '%s' "$hits" | grep -vE "$SHARED_EXCL")
  [ -n "$extra" ] && hits=$(printf '%s' "$hits" | grep -vE "$extra")
  report_hits "$1" "$hits"
}

# ---------------------------------------------------------------------------
# IP addresses: ALL of them, v4 and v6, minus an explicit allowlist.
# ---------------------------------------------------------------------------
# This used to match RFC1918 addresses only, and required all four octets so
# that prose about "10.0.0.0/8" would not trip it. Both halves of that were
# wrong:
#
#   - A two-octet PREFIX is not an address, so it never matched.
#     A /16 prefix is arguably better recon than a single host anyway.
#   - Private-by-RFC is not the same as private-by-consequence. A public address
#     belonging to this network discloses more, not less, than an RFC1918 one.
#
# So the rule is now: an IP-shaped literal is a finding unless it is on the
# allowlist below. Adding to the allowlist is a deliberate, reviewable act;
# forgetting to extend a denylist is silent, which is how the last one got out.
#
# IP_ALLOW holds whole addresses, one extended-regex alternative each, anchored
# at both ends when matched. Only put something here if publishing it is
# harmless on ANY network:
#
#   0.0.0.0 255.255.255.255   wildcard / broadcast, not a host
#   127.0.0.0/8 ::1           loopback, identical on every machine
#   10.0.0.0 172.16.0.0
#   192.168.0.0               the RFC1918 range BASES, as written in the RFCs.
#                             A base names a range; it identifies no network.
#   192.0.2.x 198.51.100.x
#   203.0.113.x 2001:db8::    RFC5737 / RFC3849 documentation ranges. These
#                             exist precisely to be published — prefer them in
#                             any example over a made-up address.
#
# The bare "10.0." / "172.16." / "192.168." entries exist for the PREFIX check
# only, so that prose naming a range base ("a bare 10.0.0.0/8") is not a finding.
# They do not weaken the address check: 10.0.5.7 is still a full quad, is not on  # ip-gate-allow
# this list, and is still blocked.
#
# NOT allowlisted, deliberately: link-local (169.254/fe80::) and CGNAT
# (100.64/10). They are as machine-identifying as anything else here.
IP_ALLOW='0\.0\.0\.0|255\.255\.255\.255|127(\.[0-9]{1,3}){3}|10\.0\.0\.0|172\.16\.0\.0|192\.168\.0\.0|192\.0\.2\.[0-9]{1,3}|198\.51\.100\.[0-9]{1,3}|203\.0\.113\.[0-9]{1,3}|10\.0\.|172\.16\.|192\.168\.|::1|2001:[Dd][Bb]8:[0-9A-Fa-f:]*' # ip-gate-allow

# IPv4: any dotted quad. Bounded so a version string's tail is not read as one.
IPV4_RE='(^|[^0-9.])[0-9]{1,3}(\.[0-9]{1,3}){3}([^0-9.]|$)' # ip-gate-allow

# IPv6: require either a "::" run or the full eight groups. That distinction is
# what keeps timestamps out — "17:16:57" and "00:00:01.000" have neither, and a
# naive ":"-separated-hex rule flags every one of them.
#
# Requiring a hex group ADJACENT to the "::" is what keeps the rest of the tree
# out: a bare "::" appears 35 times here, and zsh completion specs (::name),
# Perl (JSON::XS), Haskell and Qt (QIODevice::write) all use "::" with
# non-hex neighbours. Verified against the whole tree, not assumed.
# IPv6 is detected in two stages: a loose token match here, then a hex-group
# count in check_ip. A pure regex cannot do it, and the failures are not
# theoretical — every one below came from this tree.
#
# The token must contain "::" or the full seven colons, and must be bounded by
# something that is NOT alphanumeric. The alphanumeric part is what matters:
# hex-only boundaries are not enough, because a scope operator lands mid-word.
#
#   IPC::Open2      -> "C::"   C is hex; preceded by P, rejected on boundary
#   Cwd::cwd()      -> "d::c"  BOTH sides hex, two groups, would otherwise pass  # ip-gate-allow
#   Win32::GetCwd   -> "32::"  3 and 2 are hex; preceded by n, rejected
#   ::name ::filter -> "::"    followed by an alnum, rejected
#   "::" bare (x35) ->         zero hex groups, dropped by the count
#
# Timestamps never reach here: "17:16:57" has no "::" and only two colons.
IPV6_TOKEN='[0-9A-Fa-f:]*::[0-9A-Fa-f:]*|([0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}'                               # ip-gate-allow
IPV6_AFTER_COLON='[0-9A-Fa-f][0-9A-Fa-f:]*::[0-9A-Fa-f:]*|([0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}'              # ip-gate-allow
IPV6_RE="(^|[^0-9A-Za-z_:])($IPV6_TOKEN)([^0-9A-Za-z_:]|$)|[A-Za-z0-9_]:($IPV6_AFTER_COLON)([^0-9A-Za-z_:]|$)" # ip-gate-allow

# A PREFIX is not an address, and a four-octet rule never matches a bare
# two-octet prefix. A /16
# names a network, which is at least as useful to an attacker as a single host.
#
# Restricted to the private ranges on purpose. A general "two dotted octets"
# rule would flag every version number in the tree.
IPV4_PREFIX_RE='(^|[^0-9.])(10\.[0-9]{1,3}|172\.(1[6-9]|2[0-9]|3[01])|192\.168|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7]))\.' # ip-gate-allow

IP_VERSIONISH='[A-Za-z][A-Za-z0-9]*-[0-9]{1,3}(\.[0-9]{1,3}){3}' # ip-gate-allow

# check_ip LABEL CANDIDATE_RE EXTRACT_RE
#
# Unlike check_pattern, this does NOT drop a whole line because it contains one
# allowlisted value. It extracts every address on the line and reports the line
# if ANY of them is not allowlisted — otherwise "127.0.0.1 and <real address>"
# on one line would pass, which is a plausible way to write a config comment.
check_ip() {
  label="$1"
  candidate_re="$2"
  extract_re="$3"

  printf '%s\n' "$content" | grep -nE "$candidate_re" | while IFS= read -r record; do
    # Strip the <n>:<path>:<line>: location prefix before extracting. Without this,
    # that prefix IS the finding: a path ending ".sample:15:" contains "15::", a valid
    # compressed run, so every vendored hook sample in the tree reported itself.
    # [^: ] for the path component, not [^:]. With [^:]* the strip is greedy
    # across spaces, so the record "1:host fd00:1234::beef" had "1:host fd00:1234:"  # ip-gate-allow
    # removed and the check saw ":beef" — the address was eaten by its own
    # location-stripper and every compressed IPv6 silently passed.
    text=$(printf '%s' "$record" | sed -E 's/^[0-9]+:[^: ]*:[0-9]+://')
    # Per-LINE opt-out, not a path exemption. This file necessarily contains
    # IP-shaped literals — the allowlist and the patterns themselves — and
    # would otherwise fail its own check. A marker is one visible token on one
    # line, and shows up in review.
    # The marker is tested on the line text alone: [^:]* stops at the path's end even
    # when the path holds a space, which the extraction strip above does not.
    case "$(printf '%s' "$record" | sed -E 's/^[0-9]+:[^:]*:[0-9]+://')" in *gate-allow*) continue ;; esac
    # A version-ish tail ("tool-1.2.3.4") is exempt as that ONE token, never the line.
    text=$(printf '%s' "$text" | sed -E "s/$IP_VERSIONISH/X/g")

    bad=0
    for addr in $(printf '%s' "$text" | grep -oE "$extract_re"); do
      printf '%s' "$addr" | grep -qE "^($IP_ALLOW)$" && continue
      # An IPv6 token needs two hex groups to be an address. One group is a
      # scope operator's neighbour, zero is a bare "::".
      case "$addr" in
        *::* | *:*:*:*:*:*:*:*)
          groups=$(printf '%s' "$addr" | tr ':' '\n' | grep -c '[0-9A-Fa-f]')
          [ "$groups" -lt 2 ] && continue
          ;;
      esac
      bad=1
    done
    [ "$bad" -eq 1 ] && printf '%s\n' "$record"
  done > "$ip_tmp"

  hits=$(cat "$ip_tmp")
  : > "$ip_tmp"
  report_hits "$label" "$hits"
}

# mac_extract TEXT: print every MAC address in TEXT, one per line. Takes each maximal run
# of [0-9A-Fa-f:-] (17+ chars), trims leading/trailing separators, then peels one MAC (17
# chars) at a time; a failed start skips to the next separator so parsing stays aligned
# on byte groups. A trailing ":" ("... 9d:07: link up") and two MACs joined by "-" both
# work, and a UUID or timestamp never lines up as six two-hex groups.
mac_extract() {
  printf '%s\n' "$1" | grep -oE '[0-9A-Fa-f:-]{17,}' | while IFS= read -r run; do
    run=$(printf '%s' "$run" | sed -E 's/^[:-]+//; s/[:-]+$//')
    while [ "${#run}" -ge 17 ]; do
      cand=$(printf '%s' "$run" | cut -c1-17)
      if printf '%s' "$cand" | grep -qE '^([0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}$'; then
        printf '%s\n' "$cand"
        run=$(printf '%s' "$run" | cut -c19-)
      else
        case "$run" in
          *[:-]*) run=${run#*[:-]} ;;
          *) break ;;
        esac
      fi
    done
  done
}

# check_tokens LABEL TOKEN_RE EXEMPT_RE [NORMALISE] [KEEP]
#
# For checks where the same shape is sometimes fine, so a line-level exclusion would
# let a real hit hide next to an exempt one (the same reason check_ip extracts every
# address). Every token matching TOKEN_RE (case-insensitive, boundaries included) is
# trimmed to its alphanumeric core and tested against EXEMPT_RE; the line is reported
# if ANY token is not exempt. NORMALISE=mac folds case and "-" to ":" first, so one
# exemption list covers both MAC spellings, and switches extraction to mac_extract.
#
# TOKEN_RE carries its own boundary characters, and a match consumes them, so two tokens
# one character apart would share a boundary and the second would be skipped (an exempt
# value hiding a real one). Before extraction every character outside [A-Za-z0-9] and
# KEEP (the characters that occur inside a token) is doubled, so each token keeps a
# boundary of its own.
#
# SHARED_EXCL is deliberately NOT applied: it drops whole lines on words like "example"
# or a <tag>, and a path under examples/, which would blanket-skip these checks.
# Exemptions here are per value (EXEMPT_RE) or the per-line gate-allow marker.
#
# Only the text is scanned, never the <path>: prefix — a file NAMED like a hostname is
# not a disclosure of one.
check_tokens() {
  label="$1"
  token_re="$2"
  exempt_re="$3"
  norm="${4:-}"
  keep="${5:--}"
  : > "$ip_tmp"

  printf '%s\n' "$content" | grep -niE "$token_re" | while IFS= read -r record; do
    text=$(printf '%s' "$record" | sed -E 's/^[0-9]+:[^: ]*:[0-9]+://')
    # Marker on the line text alone, never the path (see check_ip).
    case "$(printf '%s' "$record" | sed -E 's/^[0-9]+:[^:]*:[0-9]+://')" in *gate-allow*) continue ;; esac

    if [ "$norm" = "mac" ]; then
      toks=$(mac_extract "$text")
    else
      toks=$(printf '%s' "$text" | sed -E "s/([^A-Za-z0-9$keep])/\\1\\1/g" | grep -oiE "$token_re")
    fi
    bad=0
    for tok in $toks; do
      tok=$(printf '%s' "$tok" | sed -E 's/^[^0-9A-Za-z]+//; s/[^0-9A-Za-z]+$//')
      [ "$norm" = "mac" ] && tok=$(printf '%s' "$tok" | tr 'A-Z-' 'a-z:')
      printf '%s' "$tok" | grep -qiE "^($exempt_re)$" && continue
      bad=1
    done
    [ "$bad" -eq 1 ] && printf '%s\n' "$record"
  done > "$ip_tmp"

  hits=$(cat "$ip_tmp")
  : > "$ip_tmp"
  report_hits "$label" "$hits"
}

ip_tmp=$(mktemp) || exit 1
trap 'rm -f "$ip_tmp"' EXIT INT TERM

check_ip "IPv4 address" "$IPV4_RE" '[0-9]{1,3}(\.[0-9]{1,3}){3}'
# Extract EXACTLY two octets and the trailing dot, never three. A greedy
# extractor turns "10.0.0.0/8" into "10.0.0." which matches no allowlist entry,
# so prose naming a range base failed the gate.
check_ip "IPv4 network prefix" "$IPV4_PREFIX_RE" '[0-9]{1,3}\.[0-9]{1,3}\.'
check_ip "IPv6 address" "$IPV6_RE" "$IPV6_TOKEN"

# Infrastructure hostnames by naming convention: a well-known PRODUCT word plus a number
# (a hypervisor, NAS or firewall name with a numeric suffix). Case-insensitive. A
# homelab's own naming scheme does not belong in this public list — that is what the
# local scrub patterns are for. The digit run is the shape that separates a machine name
# from the product name ("Proxmox VE", "UDM Pro"); pve and esxi need two digits or a
# hyphen because ESXi8 and pve9 are version prose.
check_tokens "infrastructure hostname" \
  '(^|[^A-Za-z0-9])((proxmox|truenas|nas|unraid|opnsense|pfsense|udm)-?[0-9]{1,3}|(pve|esxi)(-[0-9]{1,3}|[0-9]{2,3}))([^A-Za-z0-9]|$)' \
  '^$' '' '-'

# Internal DNS suffixes on a hostname-shaped left side. The right edge must not
# continue into a name (foo.internal.rs is a file) or open a call/index
# (foo.internal()), and only language/prose left-hand words are exempt ("self.internal",
# "docs.internal"): an ordinary-looking name such as a service name with a corp suffix IS a host.
check_tokens "internal DNS name" \
  '(^|[^A-Za-z0-9_-])[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)*\.(lan|internal|home\.arpa|localdomain|intranet|corp)(\.?([^A-Za-z0-9_.(\[-]|$))' \
  '([A-Za-z0-9-]+\.)*example\.(lan|internal|corp|intranet|localdomain)|(self|this|cls|super|docs?|ctx)\.(lan|internal|corp|intranet)|(host|gateway|kubernetes)\.(docker|containers)\.internal|(localhost|mac)\.localdomain' '' '._-'

# mDNS (.local) names are only recognisable in a host context: after a scheme or an @, or
# with a port. A bare `args.local` or `.gitconfig.local` is an attribute or a file name.
check_tokens "mDNS host name" \
  '(://|@)[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\.[A-Za-z0-9-]+)*\.local([^A-Za-z0-9_.(-]|$)|[A-Za-z0-9-]+\.local:[0-9]+' \
  '^$' '' '._:/@-'

# MAC addresses, colon or dash separated. Documentation/broadcast values exempt.
check_tokens "MAC address" \
  '([0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}' \
  '00:00:00:00:00:00|aa:bb:cc:dd:ee:ff|01:23:45:67:89:ab|ff:ff:ff:ff:ff:ff|11:22:33:44:55:66|12:34:56:78:9a:bc' mac ':-'

# Home directories under the usual roots (Linux, /var/home on image-based Linux such as
# Fedora Silverblue, macOS, WSL, Windows): the name may be
# any case and needs no trailing slash. The path must START at a boundary, so a route
# like /api/<Name>/list is not a home. Placeholders and default service accounts are
# exempt PER VALUE, never by a word elsewhere on the line.
HOME_ROOT='(/home|/var/home|/Users|/mnt/[a-z]/Users)'
HOME_PLACEHOLDER='(u|my|me|myuser|user|username|you|youruser|yourname|name|NAME|USER|USERNAME|YOURNAME|YourName|someone|runner|linuxbrew|vscode|ubuntu|node|builder|build|ci|Shared|Public|Default|All Users|Default User)'
HOME_RE="(^|[^A-Za-z0-9_.-])$HOME_ROOT/[A-Za-z][A-Za-z0-9._-]*|[A-Za-z]:[\\\\/]+Users[\\\\/]+[A-Za-z]" # gate-allow: the pattern itself

HOME_SCRUB="s#(^|[^A-Za-z0-9_.-])$HOME_ROOT/$HOME_PLACEHOLDER([^A-Za-z0-9_-]|\$)#\\1X\\4#g; s#[A-Za-z]:[\\\\/]+Users[\\\\/]+$HOME_PLACEHOLDER([^A-Za-z0-9_-]|\$)#X\\2#g" # gate-allow: the scrub itself
check_pattern "absolute home path" "$HOME_RE" '' "$HOME_SCRUB" 1
check_pattern "hardware serial in a monitor descriptor" 'desc:[^"]*[A-Z0-9]{6,}'

# US/NANP phone numbers, in every common written form: 212-555-0143, (212) 555-0143,
# 212.555.0143, 212 555 0143, 2125550143, and each of those with a +1 / 1- prefix.
#
# Things that keep the false-positive rate at zero on this tree:
#
#   - NANP structure, not "ten digits": area and exchange must start [2-9]. That
#     alone rejects unix timestamps (17xxxxxxxx) and most sequential digit runs.
#   - Explicit boundaries rather than \b — the CI image's busybox grep cannot be
#     relied on for it. Without them the bare 10-digit form matched INSIDE longer
#     numbers: GLSL float matrices and git SHAs in lazy-lock.json, 31 hits.
#   - SVG path data (`.svg` lines made only of numbers and path commands) is
#     exempt: coordinates routinely have the shape of a phone number. Narrow on
#     purpose — a `<text>` line or any other file type is still scanned. Records
#     carry their path in every mode, so staged and --all agree.
#   - Textual/Rich SVG class names ("terminal-<digits>", "terminal-<digits>-r1") are a
#     per-value exemption: the digits are a content hash, not a number.
#   - 555-01xx is exempt per value. NANP reserves it for fiction, so documentation
#     can use an example number without failing the gate.
check_pattern "US phone number" '(^|[^0-9A-Za-z.])(\+?1[-. ]?)?(\([2-9][0-9]{2}\)|[2-9][0-9]{2})[-. ]?[2-9][0-9]{2}[-. ]?[0-9]{4}([^0-9A-Za-z]|$)' \
  '\.svg:[0-9]+:[-0-9 .,eE+MmLlHhVvCcSsQqTtAaZz]*$' \
  's/(\+?1[-. ]?)?(\([2-9][0-9]{2}\)|[2-9][0-9]{2})[-. ]?555[-. ]?01[0-9]{2}/X/g; s/terminal-[0-9]+/X/g' 1

# Email addresses, per ADDRESS via check_tokens, so an exempt address never hides a real
# one on the same line. Exempt values:
#
#   - `<id>+<user>@users.noreply.<host>` — these EXIST to be published: GitHub's and
#     GitLab's private commit email is the correct thing to commit.
#   - a bare noreply@ / no-reply@ at a KNOWN sender only (github.com, gitlab.com,
#     anthropic.com): a no-reply address at an arbitrary domain is somebody's real mail domain.
#   - GitHub's own bot addresses, exactly support@ and noreply@github.com: Dependabot
#     commits carry `Signed-off-by: dependabot[bot] <support@github.com>`.
#   - the RFC 2606 / 6761 reserved names: example.com/net/org and the .example .invalid
#     .test .localhost TLDs; and @a.hole, a placeholder this repo family uses.
#
# There is no attribution-line exemption: an `Author:` or `Copyright` line carrying a
# real address is a real address (mark a vendored upstream line with gate-allow).
check_tokens "email address" \
  '[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}' \
  '[A-Za-z0-9._%+-]+@users\.noreply\.[A-Za-z0-9.-]+|no-?reply@(github\.com|gitlab\.com|anthropic\.com)|support@github\.com|[A-Za-z0-9._%+-]+@a\.hole|[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+\.)*(example\.(com|net|org)|[A-Za-z0-9-]+\.(example|invalid|test|localhost))' \
  '' '._%+@-'

# ---------------------------------------------------------------------------
# 3. Local patterns
# ---------------------------------------------------------------------------
if [ -r "$patterns_file" ]; then
  pat_line=0
  while IFS= read -r pattern; do
    pat_line=$((pat_line + 1))
    case "$pattern" in '' | '#'*) continue ;; esac

    # A pattern that does not compile makes grep exit 2, which is neither "found"
    # nor "clean". Left unchecked it would read as a pass and silently disable
    # that line for good, so it is reported as a failure instead.
    printf '' | grep -Eiq -- "$pattern" 2> /dev/null
    if [ $? -gt 1 ]; then
      echo "  ✗ $patterns_file:$pat_line is not a valid regex — gate cannot run it" >&2
      status=1
      continue
    fi

    hits=$(printf '%s' "$content" | grep -nEi -- "$pattern" | head -5)
    [ -n "$hits" ] || continue

    # The pattern itself is private — it spells out the thing being kept out of
    # the mirror — so only its line number is named, never its text.
    echo "  ✗ matches $patterns_file:$pat_line" >&2
    print_hits "$hits"
    status=1
  done < "$patterns_file"
fi

if [ "$status" -ne 0 ]; then
  cat >&2 << MSG

  Machine-local content must not be committed. Options:
    - move the value into the untracked local env file ($env_file)
      and read it from the environment
    - use \$HOME, a placeholder, or a documentation value (RFC 5737 addresses,
      example.com, the .invalid / .example TLDs) instead of a real path or address
    - for a name that is private by identity (employer, client, internal host),
      add a regex to the untracked $patterns_file (local hooks only);
      never commit the name, or a hash of it
    - for one deliberate, reviewed exception to a SHAPE check, put the marker
      gate-allow on that line (per line only; never for a local value)

  This gate also runs in CI, where --no-verify cannot skip it.
MSG
fi

exit "$status"
