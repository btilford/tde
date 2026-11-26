# The status bar

`tde status --line` prints one line for a TDE block at the bottom of the window:
the focused work item, its MR and pipeline, its stack position, its environment
links, health and quota, and how many things need you (surface P3).

```sh
tde status --line              # at the terminal's width (120 without a terminal)
tde status --line --width 80   # at 80 columns (at most 1000)
tde status --line --fake       # the built-in sample data: every segment
tde status --json              # what the bar shows, as JSON, not laid out
```

![the status bar at 120 columns](screenshots/status-line-120.png)

It prints and exits. It never sets the tmux or Rex status line (decision 45): place
it with a layout, or run it wherever one line of output is wanted. This is the
`status` command, not the `status:` section of the config, which sets how long a
silent agent may go before it counts as stalled.

## Segments

From the left:

| Segment | Example | From |
| --- | --- | --- |
| work item | `☰ Move v1 handlers to v2 routes` | the focused pane's work item, found the way the [context sidebar](context.md) finds it |
| MR and pipeline | `MR !42 ✓ pipeline` | the work item's MR (or PR) and `pipeline …` links, else git-spice's change for the branch; the check is the pipeline's |
| stack | `stack 2/3` | git-spice, for the focused worktree's branch |
| environment links | `local :3000 · stage ↗` | the work item's environment links that are not down |
| health | `✓ health` | no live source yet: shown by `--fake` only |
| quota | `quota █████░░░ 62% 4h12m` | no live source yet: shown by `--fake` only |
| need you | ` ? 2 need you ` | the nav's count: blocked, error, stalled and done-unseen agents |

`quota` and `? N need you` sit at the far right. A segment with no data takes no
space and leaves no separator. With nothing focused the bar still prints the count.

A ticket source's `mr` or `pr` link is named by its number, from its URL
(`…/merge_requests/36` is `MR !36`, `…/pull/12` is `PR #12`), in the bar and in the
sidebar's Links tab alike.

The stack segment needs a repo that git-spice already tracks: tde only reads, and
never runs git-spice in a repo without its state (that would initialize it). git and
git-spice share one short time budget; past it the segment is left out.

Text from a source never reaches the terminal raw: control characters (a newline,
an escape sequence) print as spaces, and a blank title counts as no title.

## As it narrows

The title shortens with `…` and the labels shorten first (`!42 ✓`, `2/3`, and the
quota glyph for the word `quota`). Then segments drop, in this order:

1. environment links
2. health
3. stack
4. the quota bar (the percent stays, after its glyph)

Past that the reset time goes, the title shortens further and then goes with its
glyph, then the quota and the MR. `? N need you` never drops and stays far right;
below 16 columns it shortens to `? N`. A segment that drops gives its room to the
title, so just past a drop the title can be longer than just before it.

| Width | Line |
| --- | --- |
| 120 | ![120](screenshots/status-line-120.png) |
| 80 | ![80](screenshots/status-line-80.png) |
| 50 | ![50](screenshots/status-line-50.png) |
| 40, 24, 12 | ![narrow](screenshots/status-narrow-50.png) |

Each line fills its own width, so at `--width 24` in a wider terminal the count
ends at column 24.

## Look

Colors are theme tokens: the work item glyph is `accent`, separators and labels
`text.muted`, checks `status.done` and `status.error`. The quota bar is
`text.muted` below 75%, `status.stalled` from 75% and `status.error` from 90%.
While something needs you the count is a chip, reversed on `status.blocked`; at
zero it is muted. Glyphs come from the icon set (`icons:`): the work item's glyph
is the set's work-item glyph, and the ASCII set draws `|`, `#`, `-`, `Q` and `^`.
Color is used only when stdout is a terminal and `NO_COLOR` is unset.

Widths assume a terminal that draws `│ █ ░ … ↗` and Nerd Font glyphs one cell wide,
as every tde surface does; a terminal set to draw East Asian Ambiguous characters
two cells wide overflows the line.

## Options

| Option | What |
| --- | --- |
| `--line` | print the bar as one line |
| `--json` | print the segments as JSON instead |
| `--width N` | the line's width; default the terminal's, else 120; at most 1000 |
| `--fake` | the sample data |
| `--colors 16\|256\|truecolor` | how many colors the terminal draws |
| `--profile` | count and show only one profile's items |
