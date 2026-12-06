#!/usr/bin/env sh
# Check the staged site (target/site): every local href/src resolves to a file, every
# #fragment to an id in its page, and nothing loads from another origin. External
# links are listed, not fetched.
#
#   scripts/site-stage.sh && scripts/site-check.sh
set -eu
cd "$(cd "$(dirname "$0")/.." && pwd)"
[ -d target/site ] || { echo "run scripts/site-stage.sh first" >&2; exit 1; }
exec python3 -I - target/site <<'PY'
import os, re, sys
from html.parser import HTMLParser

root = sys.argv[1]
pages = [f for f in os.listdir(root) if f.endswith(".html")]
ids, links, bad = {}, {}, []

class P(HTMLParser):
    def __init__(self, page):
        super().__init__(); self.page = page
        ids[page] = set(); links[page] = []
    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if "id" in a: ids[self.page].add(a["id"])
        for k in ("href", "src", "poster"):
            if k in a: links[self.page].append((tag, k, a[k]))

for p in pages:
    text = open(os.path.join(root, p), encoding="utf-8").read()
    if "@REPO@" in text:
        bad.append(f"{p}: unreplaced @REPO@")
    P(p).feed(text)

external = set()
for p, items in links.items():
    for tag, k, u in items:
        if re.match(r"https?://", u):
            external.add(u)
            if tag in ("script", "img", "video", "source", "iframe") or (tag == "link" and k == "href"):
                bad.append(f"{p}: loads from another origin: {u}")
            continue
        if u.startswith(("mailto:", "tel:", "data:")):
            continue
        path, _, frag = u.partition("#")
        target = p if path == "" else os.path.normpath(os.path.join(os.path.dirname(p), path))
        full = os.path.join(root, target)
        if path and not os.path.exists(full):
            bad.append(f"{p}: missing {u}")
        elif frag and target.endswith(".html") and frag not in ids.get(target, set()):
            bad.append(f"{p}: no #{frag} in {target}")

for u in sorted(external):
    print("external:", u)
if bad:
    print("\n".join(sorted(set(bad))), file=sys.stderr)
    sys.exit(1)
print(f"✓ site: {len(pages)} pages, links and anchors resolve")
PY
