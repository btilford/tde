# The daemon

`tde daemon` runs a local socket that surfaces and other programs on this machine can
ask instead of each reading the event log, the tickets and the multiplexer on its own.
It is optional: every surface works without it.

Today it answers reads, reads the multiplexers once for every surface, and announces
changes. Pushes from producers (`tde push`) come later; until then a `push` or `forget`
request is refused.

## Starting it

```sh
tde daemon            # run in the foreground; logs to stderr
tde daemon --ensure   # start one in the background unless one answers, then exit
tde daemon status     # what the running daemon holds of the multiplexers
```

`--ensure` returns once the daemon answers, and does nothing if one already runs. The
daemon it starts runs in its own session with no terminal, from `/`, and writes its log
to `daemon.log` in the state directory. Only one daemon runs per socket: a second
`tde daemon` exits with an error.

tde never installs a service. To start the daemon at login, write your own systemd user
unit or launchd agent that runs `tde daemon`.

To stop it, end the process (`SIGTERM`). Its socket is left behind and the next daemon
replaces it.

## The socket

| Path | When |
| ---- | ---- |
| `$XDG_RUNTIME_DIR/tde/tde.sock` | `XDG_RUNTIME_DIR` is set (most Linux sessions) |
| `<state dir>/run/tde.sock` | otherwise (macOS) |

The state directory is `$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else
`~/.local/state/tde`.

- The socket's directory is made `0700` and the socket `0600`. That directory is
  refused if it is a symlink or belongs to another user. Its parents are not checked:
  keep `TDE_STATE_DIR` and `XDG_RUNTIME_DIR` in directories of your own.
- `tde.lock` beside the socket keeps it to one daemon and holds that daemon's pid.
- The daemon checks the uid of every process that connects and drops any other user's.
  A client refuses a socket that another user owns. There is no TCP.

Windows has no Unix sockets here: `tde daemon` says so and exits. A named-pipe transport
is a later story.

## The protocol

Newline-delimited JSON, one message per line, at most 256 KiB. The message types and
their JSON Schemas are in `crates/tde-proto/src/ipc.rs` and `schema/ipc/`.

1. The first message is `hello` with the versions the client speaks. The daemon
   answers with the version it chose, or closes the connection if none is shared.
   Anything else first is refused and the connection closed.
2. Then `get`:
   - `snapshot`: what `tde snapshot --json` prints.
   - `needs_you`: the agents waiting on you.
   - `work_item` with `ticket`: the ticket from the same cache the context sidebar
     uses. A ticket not fetched yet is absent: the daemon starts the fetch in the
     background, so ask again. Sources run only when the cache entry is due, by their
     `cache_ttl`, as in the sidebar. The daemon reads `tickets.sources` when it starts:
     restart it after changing them.
   - `context` with `pane` (`tmux:%3`, `rex:<block>`, `zellij:<id>`): the agent in it,
     or `not_found` when no agent has reported that pane. Anything that is not a pane
     id is `refused`. The work item, checks, links and notes come with pushes.
   - `panes`, optionally with `mux` (`tmux`, `rex`, `zellij`): the session, window
     and pane tree of each multiplexer server, with each pane's process, cwd, title,
     whether it is active, and the agent that reported it (see
     [The multiplexer cache](#the-multiplexer-cache)). Asked for one multiplexer whose
     read failed with nothing read before, the answer is an `internal` error; a later
     failure keeps the last tree and adds a line to `warnings`.
   A connection has 10 seconds to send `hello`, and is closed after 10 minutes with no
   request: reconnect when you need the daemon again. At most 64 connections are open
   at once. A reply that would be over 256 KiB is sent as an `internal` error instead.
3. `subscribe` with `topics` turns the connection into a one-way feed of
   `{"type":"changed","changed":"agents","seq":N}` lines. A line has no payload: read
   again with `get`. `seq` rises by one per change of a topic, so a gap means a missed
   change. A subscriber more than 64 unread changes behind misses the newer ones and
   sees the gap. The client sends nothing more on a feed: anything it sends closes
   the connection. Use a second connection for `get`. Two topics are announced:
   `agents` when the event log changes (checked once a second), and `panes` when a
   multiplexer read gives a different tree.

A surface follows this feed itself: see [Surfaces follow the feed](#surfaces-follow-the-feed).

Try it by hand:

```sh
printf '%s\n' \
  '{"v":1,"id":1,"op":"hello","client":"me","ipc":{"min":1,"max":1}}' \
  '{"v":1,"id":2,"op":"get","what":"needs_you"}' \
  | socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/tde/tde.sock"
```

## The multiplexer cache

Every surface (`tde nav`, `tde status`, the context sidebar, `tde dash`) shows the
multiplexer's sessions and panes and follows its focus. Each used to read tmux or Rex on
its own, every tick: six navs cost six times one. With a daemon running, the daemon reads
each multiplexer server once for all of them, so twenty surfaces cost about what one does.

- **One poller per server.** The daemon keeps one poller per multiplexer: the tmux server
  its environment names (`$TMUX` when it was started inside tmux, else the default
  socket under `$TMUX_TMPDIR` or `/tmp`), this machine's Rex server, and zellij. A
  multiplexer is first read when a surface asks for it, then about once a second while
  any surface asked in the last 30 seconds or a connection follows `panes`; then it is
  left alone. One read runs at a time. A `get panes` is answered at once from the last
  read, even while a slow one runs; only the first ask, or one after 30 seconds with no
  ask, waits for a read.
- **Rex** is read the way the surfaces read it: one listing per session, and every
  terminal block's process and title in one batched `rex do -e` script, with only new or
  expired blocks read again. That cache is on disk and shared with any surface reading
  Rex on its own.
- **Back-off.** A read that fails doubles the time before the next, up to 16 times; a
  read slower than half a second, up to 4 times. A good, quick read resets it, so a
  multiplexer that comes back is read again on its own. While reads fail the last tree
  is served, with a warning.
- **Surfaces.** A surface asks the daemon with `get panes` for its rows, and for the
  focused pane (the active pane of the active window of its own session), so it runs no
  `tmux` or `rex` command to read. Focus has to follow a switch at once, so a surface
  asks the multiplexer itself for it when the daemon's tree is more than 2 seconds old
  (a server the daemon backs off from), carries warnings, or does not hold the
  surface's own pane yet. A surface still acts on the multiplexer directly: switching,
  focusing, opening or closing a nav and toggling are not routed through the daemon.
  What it changes shows at the next read, within a second or two.
- **Fallback.** With no daemon, or when the connection drops, a surface reads the
  multiplexer itself through the same poller, kept in-process for a second, so the reads
  of one tick (rows and status bar) are one read. It waits at most 2 seconds for the
  daemon's answer (a wedged daemon is dropped) and tries it again every few seconds. A
  surface also reads for itself when the daemon holds no sessions of its multiplexer, or
  answers with a failure. `tde jump` always reads the multiplexer at once, so it finds a
  session created just before.

To see the cache:

```sh
tde daemon status          # the servers, how long ago they were read, and their size
tde daemon status --json   # the whole `get panes` reply
```

## Surfaces follow the feed

`tde nav`, `tde dash`, the context sidebar (`tde context`) and the status line
(`tde status --line --follow`) subscribe when they start, and re-read when a change
arrives instead of waiting for their next tick.

- **One feed thread per surface process.** It subscribes to every topic (`agents`,
  `panes`, `work_items`, `checks`) on a connection of its own, since a feed is
  one-way: the surface's reads (`get panes`) keep their own connection. A `changed`
  line wakes the surface's loop within about 50 ms. The line carries no data, so a
  woken surface re-reads exactly as it does on a tick: the nav and dashboard read a
  new snapshot, the sidebar re-reads its panes and agents, the status line reads its
  segments again. Which topic changed makes no difference; a gap in `seq` needs no
  special care for the same reason.
- **A slow timer remains.** While a feed is up, a surface's own re-read interval
  (5 seconds for the nav's and dashboard's snapshots, 3 for the status line and the
  nav's status line, 5 for the sidebar's reload) is stretched to 10 seconds, so a change
  nobody announced (a branch checked out in a pane, a ticket source) still shows.
  Focus is not stretched: the nav and sidebar ask where focus is at the same short
  interval as before, through the daemon's cached tree, and a `panes` change makes
  that read at once.
- **No daemon, or a dropped one.** A surface with no daemon runs exactly as it did
  before the feed: its own timers, and its own reads of the multiplexer. The feed
  thread looks for the socket again after 1 second, doubling to 30 seconds (and a
  quarter more, so the surfaces of one machine do not all knock at once), so a daemon
  started later, or restarted, is found within about half a minute. When a feed comes
  up and when one drops, every surface re-reads at once, since a change in between
  went unannounced. A connection that the daemon closes (a subscriber that fell
  behind, a daemon that restarts) is treated like any other drop: the surface falls
  back to its timers, re-reads, and subscribes again after the back-off.
- **Fake data** (`--fake`) never follows a daemon.
- **Not here yet.** The portal (`tde`) and the preview float's follower run on their
  own timers.

### Limitations

- **One server per multiplexer.** The daemon reads one server of each multiplexer:
  the tmux server its own environment names and the Rex server `$REX_SERVER` names (else
  the local one). A `get panes` request cannot name a server, so a surface on another
  tmux socket (`tmux -L`, another `$TMUX_TMPDIR`) or another Rex server always reads its
  multiplexer itself, even while connected. Follow-up: requests name their server, which
  takes an IPC version bump.
- **tmux grouped sessions** share windows; the daemon's tree says which window is active
  in any of them, so focus in a grouped session can be the other session's.
