# The status bar

`tde status --line` prints one line for a TDE block at the bottom of the window:
the focused work item, its MR and pipeline, its stack position, its environment
links, health and quota, and how many things need you (surface P3).

```sh
tde status --line              # at the terminal's width (120 without a terminal)
tde status --line --width 80   # at 80 columns (at most 1000)
tde status --line --fake       # the built-in sample data: every segment
tde status --json              # what the bar shows, as JSON, not laid out
tde status --line --follow     # stay, and redraw the line in place
```

![the status bar at 120 columns](screenshots/status-line-120.png)

It prints and exits, or with `--follow` stays and redraws itself (below). It never
sets the tmux or Rex status line (decision 45): place it with a
[layout](layouts.md), or run it wherever one line of output is wanted. In Rex, whose
blocks are too tall for a 1-row pane, the nav shows the line above its footer
instead ([nav.md](nav.md#the-status-line)). This is the
`status` command, not the `status:` section of the config, which sets how long a
silent agent may go before it shows as silent (a dim yellow, not attention).

## Follow mode

`tde status --line --follow` is the bar for a one-row pane, the one
`tde layout apply dev` opens along the bottom of the window. It keeps itself current:

- it reads what the bar shows again every 3 seconds, and lays it out again at once
  when the pane is resized;
- each redraw clears the row and writes the line with no newline, so the pane never
  scrolls, and the cursor is hidden while it runs;
- it follows the pane that is focused in its window and never its own: when you click
  into the bar, it keeps showing the pane you came from, as the context sidebar does;
- a read that fails shows its error on the row instead, and the next read tries again.
- inside tmux it keeps full color when unfocused, whatever the window's inactive
  `window-style` (`ui.undim_sidebars`, see [layouts.md](layouts.md#unfocused-panes)).

`q`, Esc or C-c stops it and gives the cursor back. `--width` fixes the width, and
`--fake` follows the sample data. It needs a terminal: without one it says so and
fails. The one-shot `--line` is unchanged.

The [layout shots](layouts.md) show it in its pane along the bottom.

## Segments

From the left:

| Segment | Example | From |
| --- | --- | --- |
| work item | `▤ Move v1 handlers to v2 routes` | the focused pane's work item, found the way the [context sidebar](context.md) finds it |
| MR and pipeline | `MR !42 ✓ pipeline` | the work item's MR (or PR) and `pipeline …` links, else the branch's change (git-spice's, else gh stack's); the check is the pipeline's, from the forge when no link gives it |
| stack | `stack 2/3` | git-spice, else gh stack, for the focused worktree's branch |
| environment links | `local :3000 · stage ↗` | the work item's environment links that are not down |
| health | `✓ health` | no live source yet: shown by `--fake` only |
| quota | `quota █████░░░ 62% ↻4h12m` | no live source yet: shown by `--fake` only; `↻4h12m` is when the quota resets |
| suggested action | `! review · agent.done · api` | the newest [suggested action](actions.md#suggestions-on-and-auto) (`on:`), which `prefix a !` runs; `! review` when labels are short, and a name past 16 columns is cut |
| need you | ` ? 3 need you ` | the nav's count: agents waiting on you (blocked) or in error |

`quota`, the suggested action and `? N need you` sit at the far right. The
suggestion goes when the count shortens to `? N`. In `--json` it is `suggestion`
(`action`, `event`, `target`, `shown`, `at`), `null` with none. Only `--follow`
opens an [`auto`](actions.md#suggestions-on-and-auto) action: a `--line` or
`--json` read never opens anything. A segment with no data takes no
space and leaves no separator. With nothing focused the bar still prints the count.
In `--json`, `blocked_today` is the seconds you kept an agent waiting since local
midnight (`null` where the event log was not read); the bar does not draw it yet, the
[dashboard](dash.md#the-summary-line) does.

A ticket source's `mr` or `pr` link is named by its number, from its URL
(`…/merge_requests/36` is `MR !36`, `…/pull/12` is `PR #12`), in the bar and in the
sidebar's Links tab alike. Its label follows (`MR !36 routes`); a label that already
names the change (`mr !36`, `!36`) is not repeated.

The stack segment needs a repo that git-spice already tracks: tde only reads, and
never runs git-spice in a repo without its state (that would initialize it). git and
git-spice share one short time budget; past it the segment is left out. Each read runs
one `git rev-parse`; git-spice itself runs again only when its state ref or the checked-out
branch changed, so a status line that refreshes often (one in every nav) costs little. A branch
git-spice does not track can be in a [gh stack](https://github.com/github/gh-stack)
instead: where git's common dir holds a `gh-stack` file, `gh stack view --json` gives
the branch's place and its PR. Without that file nothing is run.

A change whose pipeline no link gives is asked of the forge: `glab mr view <n>` for
an MR, `gh pr view <n>` for a PR (its checks taken together: one failure fails,
one still running is running), in the checkout, with your own login. The check is
`✓` when it passed and `✗` when it failed; a pipeline still running shows the word
alone. What the forge (and `gh stack`) said is kept for 30 seconds per checkout, and
an answer that failed is kept as long, so the bar never asks on every read. Without
`glab` or `gh`, or logged out, the segment is the change's id alone.

Text from a source never reaches the terminal raw: control characters (a newline,
an escape sequence) and bidi embeddings, overrides and isolates print as spaces,
and a blank title counts as no title.

## As it narrows

The line shrinks one drop level at a time. Inside each level the labels shorten
first, with the title whole (`MR !42 ✓ pipeline`, then `MR !42 ✓`, then `!42 ✓`;
`stack 2/3`, then `2/3`; the quota glyph for the word `quota`), and only then is the
title cut with `…`, down to 20 columns. While the environment links still show, the
title is never cut: they give way to it. The levels drop, in this order:

1. environment links
2. health
3. stack
4. the quota bar (the percent stays, after its glyph)

The reset time is `↻4h12m` at every width: it keeps its `↻` label and never shows as a
bare `4h12m`, so at 180 and at 120 columns it reads the same. Past the four levels the
reset time goes whole, the title shortens further and then goes with its
glyph, then the quota and the MR. `? N need you` never drops and stays far right;
it shortens to `? N` below 16 columns while N > 0 (the chip's padding) and below 14
at zero. A segment that drops gives its room to the title and the labels, so just
past a drop the title or labels can be longer than just before it.

Each line fills its own width, so at `--width 24` in a wider terminal the count
ends at column 24.

## Look

Colors are theme tokens: the work item glyph is `accent`, labels `text.muted`, the
separators between segments `text.faint` (decoration, 3:1), checks `status.done` and
`status.error`. The quota bar fills in the `accent` below 75%, `status.warn` from 75%
and `status.error` from 90%, on the dashboard and the nav bar too. While something
needs you the count is a chip, reversed on `status.blocked`; at zero it is muted. From
75% the quota percent takes the bar's warning color too, so the warning stays once the
bar has dropped. Glyphs come from the icon set (`icons:`): the work item's glyph is
the set's work-item glyph. The ASCII set draws `|` between segments, `#` and `-` for
the bar, `Q` for the quota, `~` for the reset's `↻`, `^` for `↗`, joins env links with
`, ` and cuts with `...`. Color is used only when stdout is a terminal and `NO_COLOR`
is unset.

Widths assume a terminal that draws `│ █ ░ … ↗ ↻ · ◔` and Nerd Font glyphs one cell
wide, as every tde surface does; a terminal set to draw East Asian Ambiguous
characters two cells wide overflows the line.

## Options

| Option | What |
| --- | --- |
| `--line` | print the bar as one line |
| `--json` | print the segments as JSON instead |
| `--width N` | the line's width; default the terminal's, else 120; at most 1000 |
| `--fake` | the sample data |
| `--colors 256\|truecolor` | how many colors the terminal draws (256 is the minimum) |
| `--profile` | count and show only one profile's items |
