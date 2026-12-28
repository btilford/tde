# The dashboard

`tde dash` is one screen that says where every piece of work stands: a card for
each work item, sorted by what needs you, with the counts, the quota and the hosts on
one summary line (story tde-dashboard-overview).

```sh
tde dash                         # the Overview tab, cards from the work-item lens
tde dash --tab review            # open on a tab
tde dash --lens host-project     # cards from another lens
tde dash --fake                  # the built-in sample data
tde dash --profile work          # only the work profile's items
tde dash --full                  # the phone layout: two-line rows to tap
```

It runs full screen. `prefix a d` opens it in a popup (see
[The `prefix a d` key](#the-prefix-a-d-key)). `--colors` and `--profile` work as they
do for `tde nav`.

![the dashboard at 120 columns](screenshots/dash-120.png)

## While it loads

The frame, the tabs and the "needs a decision" column draw at once, in every
layout (cards, list, grid and `--full`). Until the first snapshot of the hosts
arrives, a spinner stands where the cards go, in the column and on the summary line
(`⠹ reading the hosts…`, or `hosts ⠹` where words do not fit); the quota is read on
its own and has its own spinner, so a slow quota never holds the cards. After it,
while a host is still loading, the summary counts the hosts that have answered
(`hosts ███░ 3/4`) and that host's dot turns. A snapshot that fails says why on the
footer; the last one stays shown. Keys that act on a session (`⏎`, a digit) say
`still reading the hosts` until the first snapshot, and `no multiplexer available`
when it found none.

## Tabs

`[Overview]`, Review, Dispatch, Cleanup and Metrics, switched with `gt` and `gT`.
`--tab` opens on one (any case). Only Overview is built: each other tab says which
story adds it (Review and Cleanup: tde-dashboard-review-cleanup, Dispatch:
tde-dashboard-dispatch, Metrics: tde-dashboard-metrics).

## The summary line

```text
? 3 need you  ◔ 2 working  ◌ 1 silent  ✓ 1 done  ✗ 1 error │ quota ████░░░░ 62% ↻4h12m │ blocked on you today 1h10m │ hosts ● ● ◔ ✗ │ updated now
```

- **Counts** are reporters per attention level, not cards: every agent at its
  level, and each work item whose own state is an error. A card with two agents
  waiting on you counts two.

  tde has three counts of what needs you, and they agree. The status bar's
  `? N need you` (the nav's footer and the portal's header too) counts agents
  waiting on you or in error. The dashboard's summary shows each level on its own,
  so its need you plus error is the status bar's number (its error also counts a
  work item that is in error itself, which has no agent and is not in the status
  bar's); silent and done are counted beside it, never in it. The "needs a
  decision" column counts agents waiting on you and anything in error: its NEEDS
  YOU and ERRORS equal the summary's need you and error on the same screen. Only
  programs that report their own state are counted: agents through their hooks, and
  programs that send OSC 7501 on Rex. A shell, or a process waiting on stdin in
  tmux, is not detected (story tde-detect-silent-input-wait).
- **Quota** shows only when a source reports one. The sample has one; a real
  machine has no quota source yet (story tde-status-quota-source), so the segment
  is left out rather than shown empty.
- **Blocked on you today** is how long you kept an agent waiting since local
  midnight: the wall time during which at least one agent was blocked on you, so
  three agents waiting through the same ten minutes count ten. It comes from the
  event log (the last two days of it), a wait still open counts up to now, and a
  quiet day reads `0m`. Where the log cannot be read the segment is left out.
- **Hosts** are one dot each, the local one first: `●` up (or local), `◔` still
  loading, `✗` down.
- **updated** is the age of the snapshot shown. Snapshots are read every five
  seconds, the nav's way, so the two agree on every agent.

As the screen narrows, the words go first (`✓ 1` for `✓ 1 done`; `need you` stays),
then `updated`, the quota's bar, the time blocked on you, the quota, and the hosts.
The counts always stay.

## Cards

Every card has the same anatomy (drawn here with `icons: unicode`, the plain set:
`?` needs you, `λ` an agent; the dashboard draws whichever set `icons:` picks, Nerd
Font glyphs by default):

```text
╭─ api v2 routes ───────────── ? needs you ─╮
│▌story · in-progress · size M              │   kind · status · size
│▌? λ claude host-b                         │   the agents, each with its state
│▌next: update the docs site                │   the first plan task not done
│▌                         2m  ████░░░░ 3/5 │   time since the last change, progress
│                                           │
╰───────────────────────────────────────────╯
```

- The **title line** has the name, and the card's state on the right, as a glyph
  and a word.
- **Agents** are the ones on the sessions the work item tracks, most urgent first.
  A host is named only when it is not this machine. With none: `no session yet`
  (it tracks nothing) or `no agent running`.
- **`next:`** is the first plan task that is open or active. A card with no open
  task has no `next:` line: the dashboard never makes up a step.
- **Progress** is plan tasks done over all of them, as a bar and `done/total`, only
  when there are tasks. The bar fills in the `accent`, not the `status.done` green: it
  says how far, not that the work is well. The quota bar in the header is the same
  until it warns (`status.warn` from 75%, `status.error` from 90%).

A card's **state** is what it rolls up, by the rule the nav and the portal use
(see [the nav's rows](nav.md#rows)): the most urgent of its agents that needs you
(blocked, error, done and not seen) or its own work item in error, shown as that
state's glyph and word. With none, it shows no state, but a count of the windows of
its sessions in muted text (`2 windows`; panes where there are no windows). Working,
silent and idle never roll up. Its **attention** below is only the sort order.

A card's **attention** is the most urgent of the work item's own state and its
agents'. The lens engine rolls attention up through containment, not through
`tracks`, so the dashboard adds the tracked agents itself: a story whose own state
is "in progress" with a silent agent stays a working card: the silent agent shows on its
own row, not on the card. Cards sort by that, then the
most recent change first, then by name.

The kind, status, size and plan come from the work item source: the sample's with
`--fake`. On a real machine, the work items are those of the ticket sources that have
a `list` command ([configuration](config.md#the-list-command-work-items-for-the-dashboard)):
each listed item is a card, with its type, status and `size`, and the first plan task
not done as `next:`. A work item tracks the worktrees its id is inferred for (the
sidebar's rules) or that its `anchors` name; one that tracks none yet still has a
card. With no source that lists, the dashboard is the empty state. When a list
fails, its last good copy stays and the status line says why.

## Widths

| Width | Layout |
| --- | --- |
| 180 columns and up | 3 cards across, the "needs a decision" column on the right |
| 120 to 179 | 2 cards across, the same column |
| below 120 | a list, one line per card, in one frame (board SurfNarrow) |

The views below 120 columns and `v` are under [Views](#views).

## The "needs a decision" column

Beside the cards, as tall as the card grid, is what needs a decision, in sections:

```text
╭─ NEEDS A DECISION ────────────────────────╮
│  ? NEEDS YOU                            3 │
│ ▌? λ claude host-b · api-ref… approval 2m │   who, where, the kind of ask, how long
│ ▌  Allow Bash: rm -rf dist/               │   what it asks
│ ▌   1 Yes   2 Always (2×)   3 No          │   its answers, as digits
│  ? λ claude · web              clarify 6m │
│    Which ADR number for this?             │
│     ⏎ answer in the pane                  │
│  +1 more                                  │
│                                           │
│  ✗ ERRORS                               1 │
│  ✗ api: iOS build            work item 3m │
│    in error                               │
╰───────────────────────────────────────────╯
```

- **Needs you** has one entry per agent waiting on you: the agent mark (from the icon
  set), the program, its host when it is not this one, its session, the kind of ask
  (approval, clarify, input, sudo or auth) and its age. Under it, what it asks, cut
  to the column's width (by display width: a wide character or an NBSP is never cut
  in half). Then its choices as digits, read off the agent's own prompt, the nav's
  card's way. A sudo or auth entry never shows a field or a digit: it says "answer in
  the pane", and `⏎` takes you there. A question with no numbered menu says the same.
- **Errors** are the agents in error and the work items whose own state is an error,
  each with its message.
- **Review** has no source yet, so the column has no Review section rather than a
  made-up `0` (story tde-dashboard-review-cleanup adds it, with the Review tab).

When the entries do not fit, a section ends in `+N more`: an entry is never drawn cut
off. The focused entry is always among those shown, and room is kept for the errors'
heading. The section counts are the summary's need you and error, on the same screen.
With nothing to decide, the column says so.

## Answering

Focus an entry (`Tab`, `l` from the row's last card, or `]a`) and press a digit. It
answers the way the nav's card does, with the same rules (story tde-blocked-card):

- A plain yes or no is sent on one press. A choice that lasts ("always", "don't ask
  again", "for this session") takes the same digit twice: the first press arms it
  (`2 Always · press again`), and only a second press, after a short quiet and within
  ten seconds, sends it. A held key never confirms. Esc cancels.
- Right before sending, tde reads the agent's state again, past every cache. Nothing
  is sent unless it is still blocked on the same message, asked at the same time. An
  agent that stopped being blocked, or asks something else now, is skipped and named
  on the status line (`nothing sent · claude in api-refactor is no longer blocked`).
- A digit right after a send is not an answer (a paste or a burst), and a paste is
  never read as keys.
- Digits work where the multiplexer types a key (tmux, Rex). Elsewhere the entry says
  to answer in the pane.

`⏎` on an entry jumps to the agent's pane, the nav's open. Outside the multiplexer the
dashboard closes and the terminal attaches there instead (see
[switching inside or outside the multiplexer](command-line.md#switching-inside-or-outside-the-multiplexer)).

## Keys

| Key | What |
| --- | --- |
| `h` `j` `k` `l`, arrows | move between cards (`j` `k` a row; in the list, a line) and the entries |
| `Tab`, `Shift-Tab` | move focus between the cards and the decision column |
| `1`-`9` | answer the focused entry |
| `⏎` | open the card (its most urgent agent's pane, else its session), or jump to the entry's pane |
| `]a` `[a` | the next or previous entry that needs a decision, wrapping round |
| `gt` `gT` | next and previous tab |
| `v` | cards, list, grid (below 120 columns, list and grid) |
| `/` | filter the cards by name as you type (any case); `⏎` keeps the filter, `Esc` clears it. A new snapshot keeps it, and the footer shows it as `/text` until cleared |
| `?` | where work items come from (`Esc`, `q`, `?` or `⏎` closes it; no other key acts while it is open) |
| Esc | cancel an armed choice, else quit |
| `q` | quit |

`l` from the last card of a row goes into the column and `h` comes back to the card
it left. In the list and the grid the entries are above the cards: `k` from the top
row goes up into them, `j` from the last one comes down.

`]`, `[` and `g` are only prefixes, strict vim, through the shared keymap (the way
`gg` works): alone they do nothing, and nothing waits on a clock. `gt` `gT` switch the
tab, `]a` `[a` step through the entries (from another tab, back to the Overview).
Digits answer entries here, so vim's count (`3gt`) is not taken. A prefix followed by a key it does not bind is dropped: no tab change, and
that key does nothing. While one waits, the footer shows it and what can follow
(`] …  ]a next needs you`).

The focused card or entry has a `▌` down its left edge as well as a focused frame or
bold name, so focus never rests on color alone. The focused card, or the "needs a decision" column
while an entry has the focus, has its frame and title in `theme.border.focus`, and its
inside on `theme.bg.focus` when that is set (a 256-color slot or RGB needs a
256-color or truecolor terminal); the other frames are `theme.text.faint` (see
[config.md](config.md#theme)). In the list, the grid and the phone the entries and
the cards share one frame, so Tab shows on their headings instead: `NEEDS A
DECISION` (on the phone, `NEEDS YOU` and `ERRORS`) and `WORK ITEMS`. The focused
section's heading has a `▌` and its title in `theme.border.focus`, bold; the other's
is muted; with `theme.bg.focus` set, the focused section is on it. The headings sit
where blank lines were, so nothing moves. The
focused card's frame was `theme.accent` before; it is `theme.border.focus` now.
The footer lists only the keys that apply: the digits only on an entry with choices, `Tab` and `]a` only when there is
something in the column.

## Views

`v` cycles the Overview's views:

| View | What |
| --- | --- |
| Cards | the cards with their full anatomy, the decision column on the right (120 columns and up) |
| List | one line per card, the entries that need a decision first, in one frame (board SurfNarrow) |
| Grid | one-line cards, as many across as fit (each at least 36 columns), the entries first |

A grid cell is the card's rolled-up state or its count, its title, its lead agent
(never a count of agents), and the time since it changed. The width rule still decides
what fits: below 120 columns cards are the list, so `v` switches between the list and
the grid only.

In the list, the grid and the phone, the entries take up to two thirds of the height
and the cards the rest. Cards that do not fit end in `+N more · jk scroll`, and the
focused card is always on screen: a card is never left out without saying so.

## The phone (`--full`)

`tde dash --full` is the phone layout (boards SurfPhone, SurfPhoneMore), after the
nav's `--full` (decision 37): full screen in one frame, the tabs as
`[Overview] Review Dispatch ›  1/5`, the summary, what needs you first with its choices
as buttons to tap, then the errors, then the cards as two-line rows (name and state;
who is on it and the next step). A tap works like the keys: on a card or an entry it
focuses it, a second tap opens it; on a choice it presses its digit, and a tap always
takes two presses to send, whatever the choice. A tap on a tab shows it. At 50
columns nothing overflows. `--full` always takes the mouse; otherwise the dashboard
does when `mouse:` is on.

![the phone at 50 columns](screenshots/dash-phone-50.png)

## The `prefix a d` key

`tde keys export` binds `prefix a d` (`keys.dash`) to open the dashboard: in tmux a
`display-popup -E` the size the portal's float gets (80% x 70%, and `tde dash --full`
over the whole window below 60 columns), in Rex the action `tde_dash`. It shares the
`a` key table with `prefix a a` (attention) and `prefix a n` (the nav). A clash with
another tde key is refused, and `tde keys --check` reports a bind of yours on the same
keys ([configuration](config.md#the-dashboard-key)). tde never writes your bind files.

## The lens

The cards come from the **`work-item`** lens: one row per work item, no headers,
layout `cards`. It is a built-in, with no picker key (keys 1 to 5 stay where they
were, and a config lens on `6` still loads). `--lens` picks another; its rows become
the cards, and their agents are the ones under each row. The nav's lens picker
does not list a `cards` lens, where it read like a copy of `work-item-session`;
`tde nav --lens work-item` and `:lens work-item` still name it.

Adding `work-item` changed one thing for `--lens`: `work-item` now names this lens
exactly, where it used to be the first word of `work-item-session`. Name that one in
full (`--lens work-item-session`). `work` alone now starts both and names neither.

## Empty state

With no work items, the dashboard says so and where to start (board SurfEmpty).
Agents can still run with no work item: the line under the title counts them (the
summary's working and need you, "5 agents are running outside any work item."), and
says "Nothing is running." only when there are none. Agents waiting on you are drawn
above it, as the entries the column would show, so `]a` lands on something on screen;
with nothing to decide, the footer does not offer `]a`.

The hints under the title are `tde portal`, `tde new --story` and `?`. `?` opens a
page in the dashboard's own frame: a work item is a ticket, the dashboard draws a card
for each open ticket a source's `list` command prints
([config.md](config.md#the-list-command-work-items-for-the-dashboard)), and `tde new
--story` starts from a story. The portal opens from the multiplexer's own key (the
built-in `sessions` view, prefix `S`, or `keys.launch`), so the dashboard has no key
for it.

