#!/usr/bin/env python3
"""Capture tde's screenshots and README demo with VHS.

    scripts/media.py shots [--scene NAME ...]   target/media/shots/*.png + index
    scripts/media.py docs                       docs/screenshots/: the docs-shots.txt set
    scripts/media.py demo                       docs/demo.gif
    scripts/media.py all                        docs + demo
    scripts/media.py mr [--print] [--branch B]  media section of this branch's MR or PR
    scripts/media.py sizes                      check the capture terminal's size at every width

Screenshots come from the scene files in docs/tapes/scenes/. Each `@scene` block runs
in a fresh `tde <cmd> --fake` (the portal unless the scene says `cmd=`; `cmd=none`
starts nothing, for a scene that sets up what it shows itself) at every size it lists, and each `Shot <name>` line becomes target/media/shots/<name>-<cols>.png.
A scene is truecolor on a dark terminal unless it says `colors=256` or `bg=light`.
Those are validation captures: compare them with the mockups, never commit them.

Only the shots listed in docs/tapes/docs-shots.txt are committed, to docs/screenshots/:
the ones the docs show, and a few cross-OS pairs (`<shot>.png` from Linux,
`<shot>-macos.png` from macOS). Each OS rewrites only its own files. History lives
outside the repo (scripts/archive-screenshots.sh).

The demo is docs/tapes/demo.tape, a hand-written tour that grows by one section per
feature.

Privacy: captures run with --fake sample data only, under a throwaway HOME inside
target/, so no real host, path or session can reach a committed image. The committed
tapes name no local path; the paths live in target/media/env.tape, generated per run.

Needs vhs (pinned in mise.toml), plus ttyd and ffmpeg on PATH, and the JetBrainsMono
Nerd Font. oxipng and gifsicle shrink the output when installed.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "target" / "media"
SCENES = ROOT / "docs" / "tapes" / "scenes"
SHOTS = WORK / "shots"
DOCS_SHOTS = ROOT / "docs" / "screenshots"
DOCS_LIST = ROOT / "docs" / "tapes" / "docs-shots.txt"
OS = "macos" if sys.platform == "darwin" else "linux"
DEMO_TAPE = ROOT / "docs" / "tapes" / "demo.tape"
DEMO_OUT = ROOT / "docs" / "demo.gif"

# The board widths from the design canvas: wide, main, 80-column, phone, and the
# 42-column context sidebar, and the nav's own default 34.
SIZES = {180: 48, 120: 40, 80: 24, 50: 40, 42: 40, 34: 40}

# Cell size for docs/tapes/settings.tape (JetBrainsMono Nerd Font Mono, 14px,
# padding 20), fitted to `tput cols` / `tput lines` at every size in SIZES in VHS
# 0.12.1. pixels() aims at the middle of a cell, so rounding cannot tip it into the
# next one. Every run re-checks the columns and rows, so a font or VHS change fails
# loudly instead of capturing the wrong size.
#
# Rows: VHS gives N rows from a window height of 49 + 18*N pixels (measured: 24 rows
# from 481, 23 at 480; 40 rows from 769). An earlier fit, 18 + 18.75 * rows, matched
# the 40 and 48-row sizes but landed 4 px under the threshold at 24 rows, so 80x24
# measured 80x23. macOS draws the font narrower and
# starts the rows lower, so it has its own fit. The row fit above (49 + 18*N) was
# measured on Linux only: the macOS constants are not re-checked, and `media.py sizes`
# says at once whether they still hold. TDE_MEDIA_CELL="w,h,pad_w,pad_h"
# overrides both, for re-measuring.
#
# The two systems never draw a glyph pixel for pixel alike: shots taken on one
# differ from the other's in every file, though they look the same. A full run on
# either keeps the set consistent.
if sys.platform == "darwin":
    CELL_W, CELL_H, PAD_W, PAD_H = 8.47, 18.0, 69, 46.5
else:
    CELL_W, CELL_H, PAD_W, PAD_H = 8.98, 18.0, 69, 49
if os.environ.get("TDE_MEDIA_CELL"):
    CELL_W, CELL_H, PAD_W, PAD_H = (float(v) for v in os.environ["TDE_MEDIA_CELL"].split(","))

# What a scene may ask of the terminal: `colors=` (what COLORTERM says: tde draws its
# own palette at `truecolor`, the terminal's colors at `256`) and `bg=` (the terminal's
# theme and the COLORFGBG it sets). A scene with neither is `truecolor`, `dark`: what a
# user with a modern terminal sees by default. `colors=256` is the other depth.
COLORS = ("truecolor", "256")
DEFAULT = ("truecolor", "dark")
BACKGROUNDS = ("dark", "light")
THEMES = {"dark": "Catppuccin Mocha", "light": "Catppuccin Latte"}
COLORFGBG = {"dark": "15;0", "light": "0;15"}

# VHS writes a Screenshot on the next frame, not at the command, so a key typed right
# after it lands in the image. Settle before, and let the frame flush after.
SETTLE = "Sleep 500ms"


@dataclass
class Scene:
    name: str
    sizes: list[int]
    args: str
    cmd: str = "portal"
    colors: str = DEFAULT[0]
    bg: str = DEFAULT[1]
    body: list[str] = field(default_factory=list)


def pixels(cols: int, rows: int) -> tuple[int, int]:
    return round(PAD_W + (cols + 0.5) * CELL_W), round(PAD_H + (rows + 0.5) * CELL_H)


def parse_scenes() -> list[Scene]:
    scenes: list[Scene] = []
    for path in sorted(SCENES.glob("*.tape")):
        for n, raw in enumerate(path.read_text().splitlines(), 1):
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("@scene"):
                head, _, args = line.partition(" args=")
                parts = head.split()
                # Default: the portal's four board widths. 42 and 34 (the nav's own
                # default width) are the sidebar's only.
                sizes = [c for c in SIZES if c not in (42, 34)]
                cmd = "portal"
                colors, bg = DEFAULT
                for opt in parts[2:]:
                    if opt.startswith("sizes="):
                        sizes = [int(s) for s in opt[6:].split(",")]
                    elif opt.startswith("cmd="):
                        cmd = opt[4:]
                    elif opt.startswith("colors="):
                        colors = opt[7:]
                    elif opt.startswith("bg="):
                        bg = opt[3:]
                    else:
                        sys.exit(f"{path.name}:{n}: unknown @scene option {opt!r} "
                                 "(sizes=, cmd=, colors=, bg=; args= last)")
                bad = [s for s in sizes if s not in SIZES]
                if (len(parts) < 2 or bad or not re.fullmatch(r"[a-z]+", cmd)
                        or colors not in COLORS or bg not in BACKGROUNDS):
                    sys.exit(f"{path.name}:{n}: bad @scene line (sizes must be in {list(SIZES)}, "
                             f"colors in {list(COLORS)}, bg in {list(BACKGROUNDS)})")
                scenes.append(Scene(parts[1], sizes, args.strip(), cmd, colors, bg))
            elif not scenes:
                sys.exit(f"{path.name}:{n}: command before the first @scene")
            else:
                scenes[-1].body.append(line)
    names = [s.name for s in scenes]
    if dupes := {n for n in names if names.count(n) > 1}:
        sys.exit(f"duplicate scene names: {sorted(dupes)}")
    return scenes


def run(cmd: list[str], **kw) -> None:
    subprocess.run(cmd, cwd=ROOT, check=True, **kw)


def env_tape(colors: str, bg: str) -> Path:
    return WORK / f"env{variant(colors, bg)}.tape"


def prepare() -> None:
    """Build the binary and write the env tape every capture sources."""
    for tool in ("vhs", "ttyd", "ffmpeg"):
        if not shutil.which(tool):
            sys.exit(f"{tool} not found on PATH (vhs: `mise install`; ttyd, ffmpeg: system packages)")
    run(["cargo", "build", "--release", "--locked", "--quiet", "-p", "tde-cli"])
    # vhs applies the tape's PATH to itself, and starts ttyd from it: keep ttyd's
    # directory on it, last, where it is not a system one (Homebrew's on macOS).
    path = [str(ROOT / "target" / "release"), "/usr/local/bin", "/usr/bin", "/bin"]
    ttyd_dir = str(Path(shutil.which("ttyd") or "/usr/bin/ttyd").parent)
    if ttyd_dir not in path:
        path.append(ttyd_dir)
    home = WORK / "home"
    shutil.rmtree(home, ignore_errors=True)
    for sub in (".config", ".local/state", ".local/share", ".cache"):
        (home / sub).mkdir(parents=True)
    env = {
        "HOME": home,
        "XDG_CONFIG_HOME": home / ".config",
        "XDG_STATE_HOME": home / ".local/state",
        "XDG_DATA_HOME": home / ".local/share",
        "XDG_CACHE_HOME": home / ".cache",
        # Pinned, not inherited: a capture that runs `tde setup` or `tde hook` must
        # only ever write inside the throwaway home.
        "CLAUDE_CONFIG_DIR": home / ".claude",
        "TDE_STATE_DIR": home / ".local/state/tde",
        "PATH": ":".join(path),
        "PS1": "$ ",
        "TZ": "UTC",
        "LANG": "C.UTF-8",
    }

    def write(path: Path, extra: dict[str, str]) -> None:
        path.write_text(
            "# Generated by scripts/media.py for this run. Not committed.\n"
            + "".join(f'Env {k} "{v}"\n' for k, v in {**env, **extra}.items())
        )

    # The capture theme says what it is, so tde's text color never depends on the
    # terminal or tmux the capture was started from. env.tape is the default (truecolor,
    # dark) the demo uses; every other pair has its own.
    for colors in COLORS:
        for bg in BACKGROUNDS:
            extra = {"COLORFGBG": COLORFGBG[bg]}
            if colors == "truecolor":
                extra["COLORTERM"] = "truecolor"
            write(env_tape(colors, bg), extra)


def header(cols: int, rows: int, output: Path, colors: str = DEFAULT[0], bg: str = DEFAULT[1]) -> list[str]:
    width, height = pixels(cols, rows)
    # VHS drops a `Set` that follows any other command, and `Env` is a command, so
    # every Set (ours, then settings.tape's) goes before the env tape.
    return [
        f"Output {output.relative_to(ROOT)}",
        f"Set Width {width}",
        f"Set Height {height}",
        "Source docs/tapes/settings.tape",
        # settings.tape names the dark theme; a later Set wins.
        *([f'Set Theme "{THEMES[bg]}"'] if bg != "dark" else []),
        f"Source {env_tape(colors, bg).relative_to(ROOT)}",
        # Spinners and pulses move with the clock, so a capture that did not pin them
        # would differ run to run. The demo is hand-written and keeps them.
        'Env TDE_MOTION "0"',
    ]


def variant(colors: str, bg: str) -> str:
    """The suffix of a tape's files: none for the default, `-256-dark` etc."""
    return "" if (colors, bg) == DEFAULT else f"-{colors}-{bg}"


def size_tape(cols: int, colors: str, bg: str, scenes: list[Scene]) -> Path:
    """One tape per width and terminal kind: Set lines must precede every command, so
    scenes that differ in theme or color depth cannot share one."""
    rows = SIZES[cols]
    tag = f"{cols}{variant(colors, bg)}"
    probe = WORK / f"cols-{tag}"
    probe.unlink(missing_ok=True)
    scenes = [s for s in scenes if (s.colors, s.bg) == (colors, bg)]
    lines = header(cols, rows, WORK / f"shots-{tag}.gif", colors, bg)
    lines += ["Hide", f'Type "echo $(tput cols) $(tput lines) > {probe.relative_to(ROOT)}"', "Enter", "Sleep 300ms"]
    for scene in scenes:
        if cols not in scene.sizes:
            continue
        if scene.cmd == "none":
            # The scene starts what it shows itself, and leaves a bare prompt.
            lines += ["Hide", 'Type "clear"', "Enter", "Sleep 300ms"]
        else:
            lines += ["Hide", f'Type "clear; tde {scene.cmd} --fake {scene.args}"', "Enter", "Sleep 1.5s", "Show"]
        for cmd in scene.body:
            if cmd.startswith("Shot "):
                name = cmd[5:].strip()
                if not re.fullmatch(r"[a-z0-9-]+", name):
                    sys.exit(f"scene {scene.name}: bad shot name {name!r}")
                out = (SHOTS / f"{name}-{cols}.png").relative_to(ROOT)
                lines += [SETTLE, f"Screenshot {out}", SETTLE]
            else:
                lines.append(cmd)
        lines += ["Hide", "Ctrl+C", "Sleep 300ms"]
    tape = WORK / f"shots-{tag}.tape"
    tape.write_text("\n".join(lines) + "\n")
    return tape


def shots(only: list[str], widths: set[int] | None = None) -> None:
    scenes = parse_scenes()
    if only:
        missing = set(only) - {s.name for s in scenes}
        if missing:
            sys.exit(f"unknown scene(s): {sorted(missing)}")
        scenes = [s for s in scenes if s.name in only]
    else:
        # A full run owns the folder: a shot dropped from the scenes disappears too.
        for old in SHOTS.glob("*.png"):
            old.unlink()
    SHOTS.mkdir(parents=True, exist_ok=True)
    kinds = sorted({(c, s.colors, s.bg) for s in scenes for c in s.sizes
                    if widths is None or c in widths},
                   key=lambda k: (-k[0], k[1:]))
    procs = {
        kind: subprocess.Popen(["vhs", str(size_tape(*kind, scenes).relative_to(ROOT))],
                               cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for kind in kinds
    }
    if not check_runs(procs):
        sys.exit(1)
    shrink(sorted(SHOTS.glob("*.png")))
    write_index()


def check_runs(procs: dict[tuple[int, str, str], subprocess.Popen]) -> bool:
    """Wait for each vhs run and compare the terminal it measured (`tput cols lines`,
    typed by its tape) with SIZES. False, with the cause on stderr, if any run failed
    or drew the wrong size."""
    ok = True
    for (cols, colors, bg), proc in procs.items():
        _, err = proc.communicate()
        tag = f"{cols}{variant(colors, bg)}"
        probe = WORK / f"cols-{tag}"
        got = probe.read_text().strip() if probe.exists() else "nothing"
        if proc.returncode != 0:
            print(f"vhs failed for {tag}:\n{err.decode(errors='replace')}", file=sys.stderr)
            ok = False
        elif got != f"{cols} {SIZES[cols]}":
            width, height = pixels(cols, SIZES[cols])
            print(f"terminal was {got} (columns rows), wanted {cols} {SIZES[cols]} "
                  f"(asked VHS for {width}x{height} px). VHS or the font changed the cell "
                  f"size: re-measure CELL_W, CELL_H, PAD_W and PAD_H in {__file__} "
                  f"(see the note above them; TDE_MEDIA_CELL overrides them).", file=sys.stderr)
            ok = False
    return ok


def sizes() -> None:
    """Self-check: open a terminal at every size in SIZES and compare what it measures
    with what the capture asks for. No scene and no tde: seconds, not a full run."""
    procs = {}
    for cols in sorted(SIZES, reverse=True):
        probe = WORK / f"cols-{cols}"
        probe.unlink(missing_ok=True)
        tape = WORK / f"sizes-{cols}.tape"
        tape.write_text("\n".join([
            *header(cols, SIZES[cols], WORK / f"sizes-{cols}.gif"),
            "Hide", f'Type "echo $(tput cols) $(tput lines) > {probe.relative_to(ROOT)}"',
            "Enter", "Sleep 300ms", "Show", "Sleep 200ms"]) + "\n")
        procs[(cols, *DEFAULT)] = subprocess.Popen(
            ["vhs", str(tape.relative_to(ROOT))], cwd=ROOT,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if not check_runs(procs):
        sys.exit(1)
    print(f"terminal sizes ok: {', '.join(f'{c}x{r}' for c, r in SIZES.items())}")


def shrink(pngs: list[Path]) -> None:
    if shutil.which("oxipng") and pngs:
        run(["oxipng", "-q", "-o2", "--strip", "safe", *map(str, pngs)])


def write_index() -> None:
    """target/media/shots/README.md: every shot, widest first, in scene order."""
    order: list[str] = []
    for scene in parse_scenes():
        order += [c[5:].strip() for c in scene.body if c.startswith("Shot ")]
    out = [
        "# Screenshots (validation)",
        "",
        "Every scene, captured from `tde <surface> --fake` by `mise run media:shots`.",
        "Not committed: compare with the mockups, then discard.",
        "",
    ]
    for name in order:
        # `<name>-<cols>.png` only: `portal-which-key-*` would also match
        # `portal-which-key-marks-120.png`.
        files = sorted((p for p in SHOTS.glob(f"{name}-*.png")
                        if re.fullmatch(rf"{re.escape(name)}-\d+", p.stem)),
                       key=lambda p: -int(p.stem.rsplit("-", 1)[1]))
        if not files:
            continue
        out += [f"## {name}", ""]
        for f in files:
            cols = f.stem.rsplit("-", 1)[1]
            out += [f"**{cols} columns**", "", f"![{name} at {cols} columns]({f.name})", ""]
    (SHOTS / "README.md").write_text("\n".join(out))


def docs_list() -> list[tuple[str, bool]]:
    """docs-shots.txt: (`<shot>-<cols>`, is a cross-OS pair)."""
    entries: list[tuple[str, bool]] = []
    for n, raw in enumerate(DOCS_LIST.read_text().splitlines(), 1):
        line = raw.split("#", 1)[0].split()
        if not line:
            continue
        if not re.fullmatch(r"[a-z0-9-]+-\d+", line[0]) or line[1:] not in ([], ["os"]):
            sys.exit(f"{DOCS_LIST.name}:{n}: want `<shot>-<cols>` or `<shot>-<cols> os`")
        entries.append((line[0], line[1:] == ["os"]))
    return entries


def docs() -> None:
    """Capture only the scenes the docs set needs, and copy that set into docs/.

    Linux writes every listed shot as `<shot>.png`; macOS writes only the `os` ones,
    as `<shot>-macos.png`. Each removes its own files that are no longer listed.
    """
    entries = [(e, pair) for e, pair in docs_list() if OS == "linux" or pair]
    wanted = {e for e, _ in entries}
    scenes = [s for s in parse_scenes()
              if any(f"{c[5:].strip()}-{cols}" in wanted
                     for c in s.body if c.startswith("Shot ") for cols in s.sizes)]
    shots([s.name for s in scenes], {int(e.rsplit("-", 1)[1]) for e in wanted})
    missing = [e for e in sorted(wanted) if not (SHOTS / f"{e}.png").exists()]
    if missing:
        sys.exit(f"no scene captures {missing}: fix {DOCS_LIST.name}")
    DOCS_SHOTS.mkdir(parents=True, exist_ok=True)
    suffix = "-macos" if OS == "macos" else ""
    keep = {f"{e}{suffix}.png" for e in wanted}
    for old in DOCS_SHOTS.glob("*.png"):
        if old.stem.endswith("-macos") == (OS == "macos") and old.name not in keep:
            old.unlink()
    for e in sorted(wanted):
        shutil.copyfile(SHOTS / f"{e}.png", DOCS_SHOTS / f"{e}{suffix}.png")
    write_docs_index()


def write_docs_index() -> None:
    """docs/screenshots/README.md, from the list alone, so both systems write the same."""
    entries = docs_list()
    out = [
        "# Screenshots",
        "",
        "One shot per surface, captured from `tde <surface> --fake` on Linux.",
        "**Generated: do not edit.** The list is [`docs/tapes/docs-shots.txt`](../tapes/docs-shots.txt);",
        "`mise run media:docs` regenerates it. Every other state is a validation capture",
        "(`mise run media:shots`), not committed.",
        "",
    ]
    for e, _ in entries:
        name, cols = e.rsplit("-", 1)
        out += [f"## {name}", "", f"![{name} at {cols} columns]({e}.png)", ""]
    pairs = [e for e, pair in entries if pair]
    if pairs:
        out += ["## Linux and macOS", "",
                "The same scene on each system. macOS draws the font narrower.", "",
                "| Linux | macOS |", "|---|---|"]
        out += [f"| ![{e} on Linux]({e}.png) | ![{e} on macOS]({e}-macos.png) |" for e in pairs]
        out.append("")
    (DOCS_SHOTS / "README.md").write_text("\n".join(out))


def demo() -> None:
    lines = DEMO_TAPE.read_text().splitlines()
    if "Source target/media/env.tape" not in lines:
        sys.exit("demo.tape must `Source target/media/env.tape` (after its Set lines)")
    run(["vhs", str(DEMO_TAPE.relative_to(ROOT))], stdout=subprocess.DEVNULL)
    if shutil.which("gifsicle"):
        run(["gifsicle", "-O3", "--batch", str(DEMO_OUT)])
    print(f"{DEMO_OUT.relative_to(ROOT)}: {DEMO_OUT.stat().st_size // 1024} KiB")


MR_START, MR_END = "<!-- media:start -->", "<!-- media:end -->"
MEDIA_PATHS = ("docs/screenshots", "docs/demo.gif")


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True,
                          capture_output=True, text=True).stdout.strip()


def web_url() -> str:
    """Project web URL from the origin remote. Read at run time: never committed."""
    url = git("remote", "get-url", "origin")
    url = re.sub(r"^(?:ssh://)?(?:git@|https://)([^:/]+)[:/]", r"https://\1/", url)
    return re.sub(r"\.git$", "", url)


def github(web: str) -> bool:
    return web.startswith("https://github.com/")


def pushed_branch(branch: str | None) -> str:
    """The branch on origin this HEAD is pushed to: `branch` when given, else the
    upstream's name, else the local branch's own."""
    if branch:
        return branch
    try:
        up = git("rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}")
        return up.split("/", 1)[1] if up.startswith("origin/") else up
    except subprocess.CalledProcessError:
        return git("rev-parse", "--abbrev-ref", "HEAD")


def mr_section(branch: str) -> str:
    """Markdown for the media this branch adds, changes or removes.

    Links pin to commits, not branch names, so the MR keeps showing what was
    reviewed after later pushes or a merge: "after" is this branch's HEAD, "before"
    is the merge base with master.
    """
    head = git("rev-parse", "HEAD")
    pushed = git("ls-remote", "origin", f"refs/heads/{branch}").split("\t")[0]
    if pushed != head:
        sys.exit("HEAD is not pushed yet: submit the branch first, so the links resolve")
    base = git("merge-base", "HEAD", "origin/master")
    rows = git("diff", "--name-status", "--no-renames", base, head, "--", *MEDIA_PATHS)
    web = web_url()

    # GitHub's links have no `/-/` segment.
    sep = "" if github(web) else "/-"

    def raw(sha: str, path: str) -> str:
        return f"{web}{sep}/raw/{sha}/{path}"

    def img(sha: str, path: str) -> str:
        return f"![{Path(path).stem}]({raw(sha, path)})"

    changed, added, removed, demo_line = [], [], [], ""
    for row in rows.splitlines():
        status, path = row.split("\t", 1)
        if path.endswith(".gif"):
            if status != "D":
                demo_line = f"**Demo** ([full size]({raw(head, path)})):\n\n{img(head, path)}\n"
        elif path.endswith(".png"):
            {"M": changed, "A": added, "D": removed}.get(status[0], changed).append(path)
    if not (changed or added or removed or demo_line):
        return ""

    out = [MR_START, "## Screenshots", "",
           f"Generated by `mise run media` at {head[:8]}. "
           f"Gallery: [docs/screenshots]({web}{sep}/blob/{head}/docs/screenshots/README.md).", ""]
    if demo_line:
        out += [demo_line]
    if changed:
        out += ["### Changed", "", "| Shot | Before | After |", "|---|---|---|"]
        out += [f"| `{Path(p).stem}` | {img(base, p)} | {img(head, p)} |" for p in changed]
        out += [""]
    if added:
        out += ["### Added", ""]
        # A few new shots show expanded; a whole new set stays folded to keep the MR short.
        tag = "<details open>" if len(added) <= 6 else "<details>"
        for p in added:
            out += [f"{tag}<summary><code>{Path(p).stem}</code></summary>", "",
                    img(head, p), "", "</details>", ""]
    if removed:
        out += ["### Removed", ""] + [f"- `{Path(p).stem}`" for p in removed] + [""]
    out.append(MR_END)
    return "\n".join(out)


def with_section(desc: str, section: str) -> str:
    """`desc` with its media section replaced by `section`, or `section` appended."""
    pattern = re.compile(re.escape(MR_START) + r".*?" + re.escape(MR_END), re.S)
    if pattern.search(desc):
        return pattern.sub(lambda _: section, desc).strip()
    if section:
        return f"{desc.rstrip()}\n\n{section}"
    return desc


def pr(branch: str, section: str) -> None:
    """The media section into the open GitHub pull request of `branch`, through gh."""
    def gh(*args: str, **kw) -> str:
        return subprocess.run(["gh", *args], cwd=ROOT, check=True,
                              capture_output=True, text=True, **kw).stdout
    found = json.loads(gh("pr", "list", "--head", branch, "--json", "number") or "[]")
    if not found:
        sys.exit(f"no open pull request for {branch}: push the branch and open one first")
    num = str(found[0]["number"])
    desc = json.loads(gh("pr", "view", num, "--json", "body"))["body"] or ""
    new = with_section(desc, section)
    if new == desc:
        print(f"#{num}: media section already current")
        return
    # The body on stdin, never on the command line.
    gh("pr", "edit", num, "--body-file", "-", input=new)
    print(f"#{num}: media section {'updated' if section else 'removed'}")


def mr(print_only: bool, branch: str | None) -> None:
    branch = pushed_branch(branch)
    section = mr_section(branch)
    if print_only:
        print(section or "(no media changes on this branch)")
        return
    if github(web_url()):
        pr(branch, section)
        return
    found = json.loads(subprocess.run(
        ["glab", "mr", "list", "--source-branch", branch, "-F", "json"],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout or "[]")
    if not found:
        sys.exit(f"no open MR for {branch}: run `git-spice branch submit` first")
    iid = found[0]["iid"]
    desc = json.loads(subprocess.run(
        ["glab", "mr", "view", str(iid), "-F", "json"],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout)["description"] or ""
    new = with_section(desc, section)
    if new == desc:
        print(f"!{iid}: media section already current")
        return
    subprocess.run(["glab", "api", "-X", "PUT", f"projects/:id/merge_requests/{iid}",
                    "-f", f"description={new}"],
                   cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
    print(f"!{iid}: media section {'updated' if section else 'removed'}")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("what", choices=["shots", "docs", "demo", "all", "mr", "sizes"])
    ap.add_argument("--scene", action="append", default=[], help="only this scene (repeatable)")
    ap.add_argument("--print", action="store_true", help="mr: print the section, change nothing")
    ap.add_argument("--branch", help="mr: the branch on origin HEAD is pushed to "
                    "(default: the upstream's, else this branch's name)")
    a = ap.parse_args()
    if a.what == "mr":
        mr(a.print, a.branch)
        return
    WORK.mkdir(parents=True, exist_ok=True)
    prepare()
    if a.what == "sizes":
        sizes()
    if a.what == "shots":
        shots(a.scene)
    if a.what in ("docs", "all"):
        docs()
    if a.what in ("demo", "all"):
        demo()


if __name__ == "__main__":
    main()
