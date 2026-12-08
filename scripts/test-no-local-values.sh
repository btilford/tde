#!/usr/bin/env sh
# Regression tests for scripts/no-local-values.sh, the private-content gate.
#
#   sh scripts/test-no-local-values.sh     # or: mise run test:private-gate
#
# Every fixture is built at run time in a temp dir, and every private-looking value is
# assembled from pieces, so this file passes the gate it tests. Each case pins a way
# the gate once reported success while checking nothing, or let text through.
#
# POSIX sh, like the gate: dash, busybox sh and macOS bash 3.2 with BSD tools.

set -u

here="$(cd "$(dirname "$0")" && pwd)"
gate="$here/no-local-values.sh"

tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT INT TERM

# Isolate git and the gate from this machine: no global or system git config (no
# signing, no hooks, no identity), no parent repository, no local denylists.
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_NOSYSTEM=1
GIT_CEILING_DIRECTORIES="$tmp"
GIT_AUTHOR_NAME="test"
GIT_AUTHOR_EMAIL=test@example.com
GIT_COMMITTER_NAME="test"
GIT_COMMITTER_EMAIL=test@example.com
DOTFILES_LOCAL_ENV="$tmp/absent.env"
DOTFILES_SCRUB_PATTERNS="$tmp/absent.patterns"
export GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM GIT_CEILING_DIRECTORIES \
  GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL \
  DOTFILES_LOCAL_ENV DOTFILES_SCRUB_PATTERNS

# Private-looking values, assembled so no line of this file has their shape.
priv_ip=$(printf '%s.%s.%s.%s' 10 20 30 40)
var_home="/var/ho""me/x"
plain_home="/ho""me/somebody"
scissors="# ------------------------ >8 ------------------------"

pass=0
fail=0

# expect WANT NAME CMD...: run CMD (output kept in a log), compare its exit status.
expect() {
  want=$1
  name=$2
  shift 2
  "$@" > "$tmp/out" 2>&1
  got=$?
  if [ "$got" -eq "$want" ]; then
    pass=$((pass + 1))
    echo "  ok   $name"
  else
    fail=$((fail + 1))
    echo "  FAIL $name (exit $got, want $want)"
    sed 's/^/       | /' "$tmp/out"
  fi
}

# new_dir NAME: a directory with the gate copied into scripts/, as in a real repo.
new_dir() {
  d="$tmp/$1"
  mkdir -p "$d/scripts"
  cp "$gate" "$d/scripts/no-local-values.sh"
  printf '%s\n' "$d"
}

# new_repo NAME: new_dir, as a git repo with no hooks (empty template) and one commit.
new_repo() {
  d=$(new_dir "$1")
  git -C "$d" init -q --template= || exit 2
  printf 'clean text\n' > "$d/README"
  git -C "$d" add -A && git -C "$d" commit -q -m "init" || exit 2
  printf '%s\n' "$d"
}

run() {
  d=$1
  shift
  sh "$d/scripts/no-local-values.sh" "$@"
}

echo "--all"
r=$(new_repo clean)
expect 0 "a clean tree passes" run "$r" --all

r=$(new_repo ip)
printf 'host at %s\n' "$priv_ip" > "$r/notes.txt"
git -C "$r" add -A
expect 1 "a private IPv4 address fails" run "$r" --all

d=$(new_dir nogit)
printf 'host at %s\n' "$priv_ip" > "$d/notes.txt"
expect 2 "outside a git work tree it fails (exit 2), not passes" run "$d" --all

d=$(new_dir emptyrepo)
git -C "$d" init -q --template=
expect 2 "a work tree with nothing tracked fails (exit 2)" run "$d" --all

echo "home paths"
r=$(new_repo varhome)
printf 'cd %s/src\n' "$var_home" > "$r/notes.txt"
git -C "$r" add -A
expect 1 "a /var/home/<user> path fails" run "$r" --all

echo "gate-allow"
r=$(new_repo allowpath)
printf 'host at %s\n' "$priv_ip" > "$r/gate-allow-notes.txt"
printf 'cd %s/src\n' "$plain_home" > "$r/gate-allow-home.txt"
git -C "$r" add -A
expect 1 "the marker in a FILE NAME exempts nothing" run "$r" --all
out=$(run "$r" --all 2>&1)
case "$out" in
  *gate-allow-notes.txt*) pass=$((pass + 1)) && echo "  ok   the IP check reports that file" ;;
  *) fail=$((fail + 1)) && echo "  FAIL the IP check did not report the file" ;;
esac
case "$out" in
  *gate-allow-home.txt*) pass=$((pass + 1)) && echo "  ok   the home-path check reports that file" ;;
  *) fail=$((fail + 1)) && echo "  FAIL the home-path check did not report the file" ;;
esac

r=$(new_repo allowline)
printf 'host at %s # gate-allow: test fixture\n' "$priv_ip" > "$r/notes.txt"
git -C "$r" add -A
expect 0 "the marker on the LINE still exempts that line" run "$r" --all

echo "--range"
r=$(new_repo range)
expect 2 "a HEAD that does not resolve fails (exit 2)" run "$r" --range HEAD doesnotexist
expect 0 "BASE equal to HEAD checks nothing, legitimately" run "$r" --range HEAD HEAD
printf 'more\n' >> "$r/README"
git -C "$r" commit -q -am "second"
expect 0 "a clean range passes" run "$r" --range HEAD~1 HEAD
expect 2 "HEAD behind BASE (empty range) fails (exit 2)" run "$r" --range HEAD HEAD~1

printf 'more\n' >> "$r/README"
git -C "$r" commit -q -a -F - << MSG
fix: something

# Please enter the commit message for your changes. Lines starting
# with '#' will be ignored.
host at $priv_ip
MSG
expect 1 "a message's tail after git's template line is still scanned" run "$r" --range HEAD~1 HEAD

printf 'more\n' >> "$r/README"
git -C "$r" commit -q -a -F - << MSG
fix: something else

$scissors
host at $priv_ip
MSG
expect 1 "a message's tail after a scissors line is scanned in --range" run "$r" --range HEAD~1 HEAD

echo "--message"
d=$(new_dir message)
m="$d/msg"
printf 'fix: x\n\n%s\nhost at %s\n' "$scissors" "$priv_ip" > "$m"
expect 0 "text below git's scissors line is cut" run "$d" --message "$m"
printf 'fix: x\n\nhost at %s\n%s\n' "$priv_ip" "$scissors" > "$m"
expect 1 "text above the scissors line is scanned" run "$d" --message "$m"
printf 'fix: x\n\n# Please enter the commit message\nhost at %s\n' "$priv_ip" > "$m"
expect 1 "a template-looking line does not hide what follows" run "$d" --message "$m"
printf 'fix: x\n\n# host at %s\n' "$priv_ip" > "$m"
expect 1 "a '#' line is kept and scanned" run "$d" --message "$m"

echo
echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
