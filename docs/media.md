# Screenshots and the demo

tde's pictures are generated from scripts, so they are cheap to keep current.

| What | Where | Command |
|---|---|---|
| Current screenshot of every surface | `docs/screenshots/` ([gallery](screenshots/README.md)) | `mise run media:shots` |
| README demo | `docs/demo.gif` | `mise run media:demo` |
| Both | | `mise run media` |
| Past screenshots | outside the repo (`$TDE_SCREENSHOT_ARCHIVE`) | `mise run media:archive` |

Requirements: `vhs` (pinned in `mise.toml`), `ttyd` and `ffmpeg` on `PATH`, and the
JetBrainsMono Nerd Font. `oxipng` and `gifsicle` shrink the output when installed.

## How it works

[VHS](https://github.com/charmbracelet/vhs) drives a real terminal from a script
(a tape) and records it. `scripts/media.py` builds `tde`, writes a per-run
`target/media/env.tape` (a throwaway `HOME`, the fresh binary on `PATH`), and runs
the tapes. All captures use `tde portal --fake`, the built-in sample data with a fixed
clock, so the same code gives the same pictures and nothing from this machine can
appear in them.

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
