# Screenshots and the demo

tde's pictures are generated from scripts, so they are cheap to keep current.

| What | Where | Command |
|---|---|---|
| Every scene, for checking a change against the mockups | `target/media/shots/` (not committed) | `mise run media:shots` |
| The shots the docs show, plus Linux/macOS pairs | `docs/screenshots/` ([gallery](screenshots/README.md)) | `mise run media:docs` |
| README demo | `docs/demo.gif` | `mise run media:demo` |
| Docs shots and demo | | `mise run media` |
| The capture terminal's size at every width (seconds) | | `mise run media:sizes` |
| Media section in this branch's MR | MR description | `mise run media:mr` |
| Past screenshots | outside the repo (`$TDE_SCREENSHOT_ARCHIVE`) | `mise run media:archive` |

Requirements: `vhs` (pinned in `mise.toml`), `ttyd` and `ffmpeg` on `PATH`, and the
JetBrainsMono Nerd Font. `oxipng` and `gifsicle` shrink the output when installed.

It runs on Linux and macOS, each with its own fit of the font's cell size (macOS
draws it narrower). The two never draw a glyph pixel for pixel alike, so the
committed set keeps them apart: `media:docs` on Linux writes `<shot>.png` for every
listed shot, and on macOS writes only the cross-OS pairs, as `<shot>-macos.png`.
Neither touches the other's files. On macOS, `mise` cannot always install the pinned `vhs`;
`brew install vhs ttyd` and the `font-jetbrains-mono-nerd-font` cask work, and
`MISE_DISABLE_TOOLS=aqua:charmbracelet/vhs` keeps `mise run` from trying.

## How it works

[VHS](https://github.com/charmbracelet/vhs) drives a real terminal from a script
(a tape) and records it. `scripts/media.py` builds `tde`, writes a per-run
`target/media/env.tape` (a throwaway `HOME`, the fresh binary on `PATH`), and runs
the tapes. All captures use `--fake`, the built-in sample data with a fixed clock, so
the same code gives the same pictures and nothing from this machine can appear in
them. Every `--fake` surface (portal, nav, status bar, context sidebar, layouts) draws
from one sample (`Fake::sample` in `crates/tde-adapters/src/fake.rs`), so a count such
as `3 need you` is the same in every shot. Its names are generic (`api`, `web`,
`infra`, `notes`, `reviews`, ...): never use a name that reads as a real repo, and
select a row in a tape by searching for its name, not by its place in the list, so a
change to the sample cannot move the selection.

Spinners and pulses move with the clock, so the screenshot tapes set `TDE_MOTION=0`
([Motion](config.md#motion)) and draw every glyph still: the same code gives the same
pictures. `demo.tape` leaves motion on, so the gif shows them turning.

- `docs/tapes/settings.tape`: font, theme and padding shared by every capture.
- `docs/tapes/scenes/*.tape`: screenshot scenes. Each `@scene` block runs in a fresh
  portal at each listed width (the design canvas widths: 180, 120, 80 and 50
  columns), and each `Shot <name>` line saves `target/media/shots/<name>-<cols>.png`.
  The script checks the real terminal size (columns and rows) on every run, and
`mise run media:sizes` does only that check, in seconds: run it after a VHS, font or
macOS change. A mismatch names the size it got, the size it asked VHS for and the
constants to re-measure (`CELL_*`, `PAD_*` in `scripts/media.py`).
- `docs/tapes/demo.tape`: the README tour, one section per feature.

### Add a screenshot

```
@scene my-state sizes=120,50
Escape
Type "]"
Shot portal-my-state
```

Options on the `@scene` line: `sizes=` (default: all four), `colors=` and `bg=`
(below), `cmd=` (the `tde` command to run instead of `portal`, e.g. `cmd=nav`) and
`args=` (its extra arguments, e.g. `args=--profile work`). `args=` must come last,
and an option the script does not know is an error. `cmd=none` runs nothing: the scene starts
what it shows itself (`Hide` first, so the setup is not captured) and must leave a
bare shell prompt when it ends, as `nav-every-window` does with its private tmux. Run one scene with
`scripts/media.py shots --scene my-state`. A full run deletes and recreates every
PNG under `target/media/shots/`, so a shot removed from the scenes disappears too.

### Truecolor and light scenes

A scene with no option is truecolor on Catppuccin Mocha, `COLORFGBG` 15;0: what a
user with a modern terminal sees, tde's own palette (`theme.preset: auto`). Two options
change the terminal it runs in:

| Option | Values | What it sets |
|---|---|---|
| `colors=` | `truecolor` (default), `256` | `COLORTERM=truecolor` for `truecolor`, so tde draws its palette and a `#rrggbb` color (Claude's clay `#d97757`) as itself; at `256` the terminal's own colors, and a `#rrggbb` is the nearest of the 256 slots (173) |
| `bg=` | `dark` (default), `light` | the VHS theme (Catppuccin Mocha, or Latte `#eff1f5`) and `COLORFGBG` (`15;0`, or `0;15`) |

VHS needs every `Set` line before any command, so `media.py` writes one tape per
width and per `colors`/`bg` pair (`target/media/shots-<cols>[-<colors>-<bg>].tape`; the
default pair has no suffix) and runs them side by side. A shot's name is its own: give
a scene that repeats another a distinct `Shot` name, as
`docs/tapes/scenes/variants.tape` does (`portal-normal-truecolor-light`). That file
holds the validation set on a dark and a light terminal (portal and dash at 120 and 50
columns, nav at the sidebar's 42, the actions sheet at 50), the light status-line
scenes with `theme.background: light` (`docs/tapes/light-bg.yaml`) that guard the light
status palette, and `256` scenes that guard the terminal's own colors.

A scene that runs inside tmux (`cmd=none` with a private server, as
`nav-every-window` does) reads its depth from tmux's `#{client_termfeatures}`, not
from `COLORTERM`. tmux adds `RGB` to the client when it is attached from a
`COLORTERM=truecolor` environment, so `colors=truecolor` works there too. To check a
scene, type `tmux -L <its socket> display-message -p '#{client_termfeatures}'` into its
shell: the list names `RGB`. None of the committed variant scenes runs tmux.

### The committed set

`docs/tapes/docs-shots.txt` lists the shots committed to `docs/screenshots/`, one
`<shot>-<cols>` per line, with `os` after the ones captured on both systems. Keep it
short: one shot per surface and the states a reader cannot picture from the text. A
validation capture belongs to the merge request, not to git: every committed image
stays in the history of every clone forever.

### Add to the demo

Append a section to `docs/tapes/demo.tape` under a `## <feature> (<story>)` comment. Keep
it to 5-10 seconds. Leave a `Sleep` after each step so a viewer can read it.

## In the merge request

After pushing (`git-spice branch submit`), run `mise run media:mr`. It compares the
committed `docs/screenshots/` and `docs/demo.gif` with the merge base and writes a Screenshots
section into the open MR's description:

- the demo GIF, if it changed;
- a Before / After table for each changed shot;
- each new shot (expanded when there are six or fewer), and the names of removed ones.

Image links point at commits, not the branch, so the MR keeps showing what was
reviewed after later pushes or the merge. The section sits between
`<!-- media:start -->` and `<!-- media:end -->` markers and is replaced on each run;
the rest of the description is left alone. `scripts/media.py mr --print` shows the
section without changing the MR. It refuses to run until HEAD is pushed, so no link
points at a commit the forge does not have.

On GitHub (an `origin` on github.com) it writes the section into the branch's open
pull request through `gh`, with GitHub's link forms. The branch it looks up on
`origin` is the upstream's, else the local branch's name; pass `--branch NAME`
(`mise run media:mr -- --branch NAME`) when HEAD was pushed to a branch of another
name.

## History

Captures only show the latest look. To keep a timeline, archive them from
`target/media/shots/` into a folder outside the repo (the project notes):

```sh
export TDE_SCREENSHOT_ARCHIVE=/path/to/notes/tde/screenshots
mise run media:archive -- --epic tde target/media/shots/nav-full-42.png   # named shots
mise run media:archive -- --epic tde --milestone --all   # end of an epic
```

This writes `history/<YYYY-MM>/<timestamp>-<shot>-<ref>.png`, a ledger
(`history/log.tsv`), a page per month and an index (`SCREENSHOTS.md`) that shows
images only for epic milestones.
