# The nav sidebar

`tde nav` is a narrow pane (34 columns in a layout) that lists every host, session
and agent, grouped by a lens (`L` or `:lens` switches). `--dense` (or `z`) shows one
row per session; `--full` is the phone's layout, with two-line rows to tap.

![The nav](screenshots/nav-full-42.png)

## Rows

Each agent and each pane is one row: its state, its name and its age. The cursor's
row has the bar (`▌`) in the first column and is drawn bold.

- **Blocked** agents show their answer card under the row, selected or not: the
  question, the choices (a digit answers the cursor's card) and the hints. `]a`
  walks the agents that need you and opens each one's card.
- **Every other row is its one line**, done and stalled ones included. Only the
  cursor's row shows more: its last lines.

## Last lines, under the cursor

With the cursor on an agent's row (not a blocked one: that row has its card), the
nav shows the last thing the agent said, up to three lines, whatever its state. A
stalled agent also says what to act on: `quiet 25m · ⏎ jump` under what it said, on
the same guide, or `no output · ⏎ jump` when there is nothing to show. With the
cursor on a pane that runs no agent, the nav shows the last lines of its screen.

The pane is read once the cursor has rested on the row for 150 ms, so holding `j`
reads no screen on the way, and a pane never has two reads out at once.

| Off the cursor | On the cursor |
|---|---|
| ![Done, off](screenshots/nav-done-off-cursor-42.png) | ![Done, on](screenshots/nav-done-unseen-42.png) |
| ![Stalled, off](screenshots/nav-stalled-off-cursor-42.png) | ![Stalled, on](screenshots/nav-stalled-on-cursor-42.png) |

An agent's last lines come from its **saved conversation** when tde knows it (claude,
opencode, pi and Hermes stores): its last assistant message, with markdown fences,
table pipes, heading marks and emphasis removed. The pane is not read for it.
The agent is linked to its conversation:

1. by the session id its hooks report, when a conversation of that program has it;
2. else by its pane's directory: the one conversation of its program there that
   changed after the agent started, and that no other agent's session id names.

When two conversations could be the agent's, or two agents could share one, the row
shows nothing rather than the wrong text. An agent with no conversation shows its
pane's last lines instead, without the harness drawing around them: input boxes and
rules, status lines (`user@host …/path`), context gauges, hints such as
`/clear to save`, plugin status lines, dialog option rows and the prompt you typed.

The live nav reads the conversation stores only for agents that are done and unseen
or stalled and for the agent under the cursor, again when those agents change, and
at most every 30 seconds otherwise (5 when a store reported a problem, whose
warning shows meanwhile). An agent whose conversation has not been looked up yet
shows `│ ⋯` until it is, never a pane scrape it may not need.

## Folds

`space` or `tab` folds and unfolds the row under the cursor, `l` unfolds and `h`
folds; a click on a fold glyph (`▾`, `▸`) does the same. A session folds to one row.

A lens's **root groups** (the bold headers: hosts, statuses, projects) fold the same
way. Every root row keeps the cursor's column, so a header never moves when the
cursor lands on it, and a selected header has the bar and a bold label like any
selected row. Folded, a header says what it hides in what it counts open: agents and
sessions with no agent (`· 3 agents, 1 session`), or a host's sessions
(`· 6 sessions`). Each lens keeps its own folds. `]a` unfolds a folded group to reach
an agent that needs you, and while a filter is typed every group is open.

![A folded root group](screenshots/nav-group-folded-42.png)

`↓ N more` at the bottom counts the rows below the fold: agents, panes and session
heads. A root header is not one of them.
