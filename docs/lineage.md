# Spawn lineage

tde remembers where each session, pane and agent was started from: the session and
pane it was spawned from and, when an agent ran there, that agent's session. The
built-in `lineage` lens shows it as parent › child, so a subtask or a branched-off
piece of work stays next to what started it.

```sh
tde nav --lens lineage     # or `:lens lineage` in the nav
```

Each spawn chain is one header: the session at its root. Under it the chain
reads as a tree, the root's own row first, then what it spawned, each generation
two columns further in:

```text
▾ api-docs-sync
  ▾ api-docs-sync
    ▾ infra
      ▾ billing-fix
▾ web
  ▾ web
    ▾ cli ~
▾ ended $98              gone
  ▾ site-deploy ~
▾ top level
  ...
```

A session that spawned others opens by default so its tree shows, even with no
agent in it; folding it ([nav.md](nav.md#folds): `h`, `space`, a click on `▾`)
hides everything it spawned, down the chain, until it is opened again.

A session that is placed shows in its tree only, never again at the top level. A
session with no recorded parent that spawned nothing, or one tde could not place,
is under **top level**.

A parent that has ended still heads what it spawned: a dim header with `gone` on
the right, as a gone session shows. It is named by the session name its row kept,
when there is one (tde keeps it for tmux and zellij parents); else by `ended` and
the id it had: `ended $98`, `ended %12`, or `ended agent 1a2b3c4d` for an agent.
Two ended parents whose rows kept the same session name share one section.

A dim `~` after a session's name says its place is **inferred**: the daemon read it
from the session's environment ([below](#sessions-tde-did-not-make)) and tde did
not record it when the session was made. A name too long for the nav is cut
before the `~`, so the mark always shows.

A lens of your own can group agents the same way:

```yaml
lenses:
  - name: agent-lineage
    group_by: [parent, agent]   # the agent that spawned each agent
```

An agent's parent is the agent that spawned it; without one, the session it was
spawned from.

## What is recorded

One row per child in `tde.db` (`~/.local/state/tde/`), table `lineage`, kept across
daemon restarts:

- the child: a session or pane id as the multiplexer names it (tmux's `$4` and
  `%12`, a Rex session or block id, a zellij session name), or an agent session id;
- its parent session, parent pane and parent agent session, each when known, and
  the parent session's name;
- the pid of the tmux server the child is on;
- when it was recorded, and whether it was **inferred** (see below).

One parent per child. A row tde records when it makes the child replaces one the
daemon inferred; an inferred row never replaces anything.

tmux numbers sessions and panes from `$0` and `%0` again after its server restarts.
A row is matched to a live session or pane only while its server pid is the live
server's, so a reused `$N` or `%N` is never taken for the old child. Rex and zellij
ids are not reused that way, and their rows keep no pid.

## `TDE_SPAWN_PARENT`

Every session and pane tde creates gets `TDE_SPAWN_PARENT` in its environment:
JSON naming where it was spawned from.

```json
{"session": "$3", "pane": "%7", "agent": "<agent session id>", "name": "web"}
```

Each key is optional and an unknown one is ignored. `name` is the parent
session's name, kept only to label the parent once it has ended. tde fills it from its own
`$TMUX`, `$TMUX_PANE`, `$REX_SESSION`, `$REX_BLOCK`, `$ZELLIJ_SESSION_NAME` and
`$ZELLIJ_PANE_ID`, and `agent` from the status log: the agent whose hooks last
reported from that pane. Outside any multiplexer it sets nothing, and the child is
a top-level session.

How it gets there:

| Multiplexer | Session | Pane |
| --- | --- | --- |
| tmux | `new-session -e`, in the session environment | `new-window -e` |
| Rex | `rex new --env` | `rex run --env` |
| zellij | the environment of `zellij attach --create-background`, whose server inherits it | not set (tde opens no zellij panes) |

tmux takes `-e` from 3.2. On an older tmux tde leaves it out (tmux would refuse
the whole command), so what tde makes there carries no variable: a session is
placed only as one tde did not make ([below](#sessions-tde-did-not-make)), and an
agent started in it names no parent agent.

This covers every spawn tde makes: the portal's new session, `tde new`, a resumed
conversation (`tde conversation resume`, `⏎` on a saved conversation) and anything
the nav or the dashboard starts.

An agent started in that session inherits the variable, and so do its hooks:
`tde hook` reads it and records the agent's own row, whose parent is the agent named
in `agent`. That is how a loop, handoff or dispatch session started from an agent
names the agent that started it. In tmux the row also keeps the server pid from the
hook's `$TMUX`, so after a tmux restart it is placed only by its parent agent, never
by a session or pane id that now names something else.

The variable is set once per session, at creation. A window or pane opened later in
that session without tde (a raw `tmux new-window`, a split) inherits the session's
value, so an agent started there records the session's own parent agent, not the
agent in the pane it was opened from. Panes tde opens carry their own value.

## Sessions tde did not make

The daemon places a session it sees for the first time (in a read of its
multiplexer cache, [daemon.md](daemon.md#the-multiplexer-cache)) from the session's
own environment, and marks the row **inferred**:

1. `TMUX_PANE`. tmux never puts that in a session's environment itself, so one
   there is the creating client's pane;
2. else `TDE_SPAWN_PARENT`, set by an outside launcher.

The pane wins because a `TDE_SPAWN_PARENT` copied in beside it (the
`update-environment` line below copies both) is the creating pane's own session's
value: it names where *that* session came from, one level too high. When both name
the same pane, as a launcher that sets the variable from its own pane does, the
variable is kept for the agent it names.

Only tmux keeps a session environment tde can read back. A Rex or zellij session
tde did not make, and a tmux session with neither variable, has no row and shows at
the top level.

To have a raw `tmux new-session` run from a pane placed under that pane's session,
let tmux copy both variables into new sessions:

```tmux
set -ga update-environment "TDE_SPAWN_PARENT TMUX_PANE"
```

### For an outside launcher

A tool that starts sessions itself (a worktree launcher, a loop supervisor) places
them by setting the variable in the new session, with the ids of the pane it runs
from:

```sh
parent=$(printf '{"session":"%s","pane":"%s","agent":"%s"}' \
  "$(tmux display-message -p '#{session_id}')" "$TMUX_PANE" "$AGENT_SESSION_ID")
tmux new-session -d -s child -e "TDE_SPAWN_PARENT=$parent"
```

Leave out `agent` when no agent runs there. `rex new --env TDE_SPAWN_PARENT=...`
works the same for Rex, but the daemon cannot read it back: such a launcher's agent
still names its parent agent through its hooks.

## Not here yet

- No links to vault notes or a ledger: lineage is sessions, panes and agents only.
- A spawn on another host (a remote session) is not recorded: rows are per host.
- Rows are never pruned. A row whose child is gone is simply not shown.
