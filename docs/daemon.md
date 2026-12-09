# The daemon

`tde daemon` runs a local socket that surfaces and other programs on this machine can
ask instead of each reading the event log, the tickets and the multiplexer on its own.
It is optional: every surface works without it.

Today it answers reads and announces changes. Pushes from producers (`tde push`),
ticket caching and the shared multiplexer poller come later; until then a `push` or
`forget` request is refused.

## Starting it

```sh
tde daemon            # run in the foreground; logs to stderr
tde daemon --ensure   # start one in the background unless one answers, then exit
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
   - `panes` is refused until the daemon owns the multiplexer state.
   A connection has 10 seconds to send `hello`, and is closed after 10 minutes with no
   request: reconnect when you need the daemon again. At most 64 connections are open
   at once. A reply that would be over 256 KiB is sent as an `internal` error instead.
3. `subscribe` with `topics` turns the connection into a one-way feed of
   `{"type":"changed","changed":"agents","seq":N}` lines. A line has no payload: read
   again with `get`. `seq` rises by one per change of a topic, so a gap means a missed
   change. A subscriber more than 64 unread changes behind misses the newer ones and
   sees the gap. The client sends nothing more on a feed: anything it sends closes
   the connection. Use a second connection for `get`. Today only `agents` is announced,
   when the event log changes (checked once a second).

Try it by hand:

```sh
printf '%s\n' \
  '{"v":1,"id":1,"op":"hello","client":"me","ipc":{"min":1,"max":1}}' \
  '{"v":1,"id":2,"op":"get","what":"needs_you"}' \
  | socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/tde/tde.sock"
```
