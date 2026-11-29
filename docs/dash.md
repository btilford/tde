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
```

It runs full screen. `--full` is accepted for the phone layout, which a later lane
of the story adds; today it draws the same as without it. `--colors` and
`--profile` work as they do for `tde nav`.

![the dashboard at 180 columns](screenshots/dash-180.png)

## Tabs

`[Overview]`, Review, Dispatch, Cleanup and Metrics, switched with `]` and `[`.
`--tab` opens on one (any case). Only Overview is built: each other tab says which
story adds it (Review and Cleanup: tde-dashboard-review-cleanup, Dispatch:
tde-dashboard-dispatch, Metrics: tde-dashboard-metrics).

## The summary line

```text
? 3 need you  ◔ 2 working  ◑ 1 stalled  ✓ 1 done  ✗ 1 error │ quota ████░░░░ 62% ↻4h12m │ hosts ● ● ◔ ✗ │ updated now
```

- **Counts** are reporters per attention level, not cards: every agent at its
  level, and each work item whose own state is an error. A card with two agents
  waiting on you counts two.

  tde has three counts of what needs you, and they agree. The status bar's
  `? N need you` (decision P10, the nav's footer too) counts agents at four levels:
  waiting on you, in error, stalled, and done but not seen. The dashboard's summary
  splits that same population by level, so its need you, stalled, done and error
  add up to the status bar's number (its error also counts a work item that is in
  error itself, which has no agent and is not in the status bar's). The "needs a
  decision" column counts agents waiting on you and anything in error: its NEEDS
  YOU and ERRORS equal the summary's need you and error on the same screen. Only
  programs that report their own state are counted: agents through their hooks, and
  programs that send OSC 7501 on Rex. A shell, or a process waiting on stdin in
  tmux, is not detected (story tde-detect-silent-input-wait).
- **Quota** shows only when a source reports one. The sample has one; a real
  machine has no quota source yet (story tde-status-quota-source), so the segment
  is left out rather than shown empty.
- **Hosts** are one dot each, the local one first: `●` up (or local), `◔` still
  loading, `✗` down.
- **updated** is the age of the snapshot shown. Snapshots are read every five
  seconds, the nav's way, so the two agree on every agent.

As the screen narrows, the words go first (`✓ 1` for `✓ 1 done`; `need you` stays),
then `updated`, the quota's bar, the quota, and the hosts. The counts always stay.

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
  when there are tasks.

A card's **attention** is the most urgent of the work item's own state and its
agents'. The lens engine rolls attention up through containment, not through
`tracks`, so the dashboard adds the tracked agents itself: a story whose own state
is "in progress" with a stalled agent is a stalled card. Cards sort by that, then the
most recent change first, then by name.

The kind, status, size and plan come from the work item source: the sample's with
`--fake`. A real machine has no work item source yet, so a card there shows what the
graph knows (its name and the system that owns it) and no `next:` or progress.

## Widths

| Width | Layout |
| --- | --- |
| 180 columns and up | 3 cards across, the "needs a decision" column on the right |
| 120 to 179 | 2 cards across, the same column |
| below 120 | a list, one line per card, in one frame (board SurfNarrow) |

The "needs a decision" column's frame, title and section counts (needs you, errors,
review) are drawn now; the items in it, with inline answers, come in the story's
second lane. Its counts are agents waiting on you and anything in error, over the
whole snapshot, not only the cards.

![two across at 120 columns](screenshots/dash-120.png)
![the list at 80 columns](screenshots/dash-80.png)

## Keys

| Key | What |
| --- | --- |
| `h` `j` `k` `l`, arrows | move between cards (`j` `k` a row; in the list, a line) |
| `⏎` | open the card: jump to its most urgent agent's pane, else its session (the nav's jump) |
| `]` `[` | next and previous tab |
| `q`, Esc | quit |

The focused card has a `▌` down its left edge as well as an accent frame, so focus
never rests on color alone. The footer lists only these keys.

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
says "Nothing is running." only when there are none.

![the empty state](screenshots/dash-empty-50.png)
