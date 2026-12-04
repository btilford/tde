# Screenshots and the demo

tde's pictures are generated from scripts, so they are cheap to keep current.

| What | Where | Command |
|---|---|---|
| Current screenshot of every surface | `docs/screenshots/` ([gallery](screenshots/README.md)) | `mise run media:shots` |
| README demo | `docs/demo.gif` | `mise run media:demo` |
| Both | | `mise run media` |
| Media section in this branch's MR | MR description | `mise run media:mr` |
| Past screenshots | outside the repo (`$TDE_SCREENSHOT_ARCHIVE`) | `mise run media:archive` |

Requirements: `vhs` (pinned in `mise.toml`), `ttyd` and `ffmpeg` on `PATH`, and the
JetBrainsMono Nerd Font. `oxipng` and `gifsicle` shrink the output when installed.

It runs on Linux and macOS, each with its own fit of the font's cell size (macOS
draws it narrower). The two never draw a glyph pixel for pixel alike, so a run on
one changes every shot the other made, though they look the same: regenerate the
whole set on one machine. On macOS, `mise` cannot always install the pinned `vhs`;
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

- `docs/tapes/settings.tape`: font, theme and padding shared by every capture.
- `docs/tapes/scenes/*.tape`: screenshot scenes. Each `@scene` block runs in a fresh
  portal at each listed width (the design canvas widths: 180, 120, 80 and 50
  columns), and each `Shot <name>` line saves `docs/screenshots/<name>-<cols>.png`.
  The script checks the real terminal width on every run.
- `docs/tapes/demo.tape`: the README tour, one section per feature.

### Add a screenshot

```
@scene my-state sizes=120,50
Escape
Type "]"
Shot portal-my-state
```

Options on the `@scene` line: `sizes=` (default: all four) and `args=` (extra
`tde portal` arguments, e.g. `args=--profile work`). Run one scene with
`scripts/media.py shots --scene my-state`. A full run deletes and recreates every
PNG, so a shot removed from the scenes disappears too.

### Add to the demo

Append a section to `docs/tapes/demo.tape` under a `## <feature> (<story>)` comment. Keep
it to 5-10 seconds. Leave a `Sleep` after each step so a viewer can read it.

## In the merge request

After pushing (`git-spice branch submit`), run `mise run media:mr`. It compares
`docs/screenshots/` and `docs/demo.gif` with the merge base and writes a Screenshots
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

## History

The committed PNGs only show the latest look. To keep a timeline, archive them into
a folder outside the repo (the project notes):

```sh
export TDE_SCREENSHOT_ARCHIVE=/path/to/notes/tde/screenshots
mise run media:archive -- --epic tde            # shots changed on this branch
mise run media:archive -- --epic tde --milestone --all   # end of an epic
```

This writes `history/<YYYY-MM>/<timestamp>-<shot>-<ref>.png`, a ledger
(`history/log.tsv`), a page per month and an index (`SCREENSHOTS.md`) that shows
images only for epic milestones.
