# The daemon

`tde daemon` runs a local socket that surfaces and other programs on this machine can
ask instead of each reading the event log, the tickets and the multiplexer on its own.
It is optional: every surface works without it.

It answers reads, reads the multiplexers once for every surface, takes records that
producers push (a CI watcher, an issue-sync script: see [Pushing](#pushing)), and
announces changes. Coding agents read it through MCP: see [mcp.md](mcp.md).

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

The interactive surfaces start it the same way when none answers: `tde nav`, `tde dash`,
the portal, the context sidebar and `tde status --line --follow` run `tde daemon --ensure` in the
background as they open (the first frame does not wait for it) and then follow it. One-shot
commands (`tde status`, `tde snapshot`, `tde switch` ...) never start one: they read
directly. Set `TDE_DAEMON_AUTOSTART=0` to keep surfaces from starting a daemon; they
still follow one that runs.

tde never installs a service. To start the daemon at login, write your own systemd user
unit or launchd agent that runs `tde daemon`.

To stop it, end the process (`SIGTERM`). Its socket is left behind and the next daemon
replaces it.

## The socket

| Path | When |
| ---- | ---- |
| `$TDE_SOCKET` | set: the daemon gives it to the navs it opens (`nav.every_window`), and they to the tde panes they open, never to a pane running your command |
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

1. The first message is `hello` with the versions the client speaks (this build: 1
   to 6; version 2 adds `cwd` to `get work_item`, version 3 `server` to `get panes`,
   version 4 `get pollers`, version 5 `default_server` to `get panes` and
   `unserved` to the reply to `get pollers`, version 6 `get work_items`).
   The daemon
   answers with the version it chose, or closes the connection if none is shared.
   Anything else first is refused and the connection closed.
2. Then `get`:
   - `snapshot`: what `tde snapshot --json` prints.
   - `needs_you`: the agents waiting on you, pushed `agent_status` records that are
     `blocked` or `error` included.
   - `work_item` with `ticket`, and from version 2 an optional absolute `cwd` (the
     asking surface's directory, where the sources run for it): the ticket from the
     daemon's ticket cache (see [Ticket sources](#ticket-sources)), as `item`. `stale`
     says why the ticket is an older copy, or why there is none (the sources' errors);
     `pending` says a source runs for the id now. A ticket not fetched yet is absent and
     `pending`: the daemon starts the fetch in the background and announces `changed:
     work_items` when it ends, so ask again then. A pushed ticket of the same id merges
     with the fetched one: whichever is newer is answered.
   - `work_items` (version 6 on): the open work items of every ticket source with a
     `list` command ([configuration](config.md#the-list-command-work-items-for-the-dashboard)),
     as `items`, each `{source, item}` where `item` is `{ticket, size?, plans?,
     anchors?}`. `lists` says whether any source has a `list` command, `failed` maps
     each source whose last run failed to its error, once (its items are its last
     good list), `warnings` the entries skipped (at most 20, then a count), and
     `pending` says a list runs now. The reply fits one line (256 KiB): a larger
     listing is cut to the first items that fit, and the first warning says how many
     were left out. Never waits: a list that is due runs in the background, and
     `changed: work_items` is announced when the answer changed. `tde dash` asks it
     on each snapshot, and runs the lists itself when no daemon of version 6 answers,
     or when the daemon's `lists` is false while it has list sources of its own.
   - `context` with `pane` (`tmux:%3`, `rex:<block>`, `zellij:<id>`): the agent in it
     (a hook's report, or a pushed `agent_status` for that pane, the newer one), and
     the links and notes pushed for that pane; `not_found` when nothing is known about
     it. Anything that is not a pane id is `refused`. The work item and checks are not
     filled in yet: they need the pane's branch.
   - `panes`, optionally with `mux` (`tmux`, `rex`, `zellij`), and from version 3 with
     `mux` an optional `server` (an absolute tmux socket path, or a Rex server as `rex
     -S` takes it): the session, window and pane tree of that multiplexer server, with
     each pane's process, cwd, title, whether it is active, and the agent that reported
     it (see [The multiplexer cache](#the-multiplexer-cache)). With no `server`, the
     daemon reads the server its own environment names; from version 5, `mux` with
     `default_server: true` asks for that multiplexer's default server instead (the
     asking surface's environment names none), which a daemon whose own environment
     names another server `refused`s rather than answer with that server's tree. A
     `server` or `default_server` without `mux`, a `server` for zellij, or one that is
     not a socket path or a Rex server (control characters, over 1024 bytes, a leading
     `-` in a Rex server, or whitespace in one that is not a Unix socket: a Rex socket
     path, `/...` or `unix:/...`, may hold spaces) is `refused`. Asked
     for one multiplexer whose read failed with nothing read before, the answer is an
     `internal` error; a later failure keeps the last tree and adds a line to
     `warnings`. Asked for every multiplexer, the reply also lists the daemon's
     `pollers`. Each `get panes` is an ask: it keeps its pollers alive, and may make
     one (evicting the idlest at the bound).
   - `pollers` (version 4 on): what every poller holds now, as a `panes` reply with
     `pollers`. Not an ask: no server is read, no poller made, kept alive or evicted.
     From version 5 it also carries `unserved`: each multiplexer server a surface asked
     for in the last 30 seconds that the daemon could not serve (it refused the
     server, the read failed, or it found no sessions), so that surface reads the
     multiplexer itself; with why, when it was last asked, and how often. `tde daemon
     status` uses it.
   A connection has 10 seconds to send `hello`, and is closed after 10 minutes with no
   request: reconnect when you need the daemon again. At most 64 connections are open
   at once. A reply that would be over 256 KiB is sent as an `internal` error instead.
3. `subscribe` with `topics` turns the connection into a one-way feed of
   `{"type":"changed","changed":"agents","seq":N}` lines. A line has no payload: read
   again with `get`. `seq` rises by one per change of a topic, so a gap means a missed
   change. A subscriber more than 64 unread changes behind is not closed: the newer
   changes are dropped, and it sees the gap in `seq` and re-reads. The client sends
   nothing more on a feed: anything it sends closes the connection. Use a second
   connection for `get`. `agents` is announced when the event log changes (its
   directory is watched: inotify, FSEvents or ReadDirectoryChangesW), `panes` when a multiplexer read gives a different tree, and
   `work_items`, `checks` and `agents` when a pushed record of theirs is added,
   replaced, forgotten or expires (see [Pushing](#pushing)).
4. `push` and `forget`: see [Pushing](#pushing).

A surface follows this feed itself: see [Surfaces follow the feed](#surfaces-follow-the-feed).

Try it by hand:

```sh
printf '%s\n' \
  '{"v":1,"id":1,"op":"hello","client":"me","ipc":{"min":1,"max":1}}' \
  '{"v":1,"id":2,"op":"get","what":"needs_you"}' \
  | socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/tde/tde.sock"
```

## Pushing

A producer (a CI watcher, an issue-sync script, any program of yours) pushes records
into tde instead of tde running it. Any client reads them back from the daemon with
`get`.

```sh
echo '{"name":"build","state":"failed","branch":"main","at":1767225600}' \
  | tde push check --source ci-watch --ttl 1h
```

`tde push <kind> [--source NAME] [--ttl D] [--no-daemon] < record.json` reads one
record on stdin, checks it the way the daemon does, and sends it on the socket, starting
a daemon first if none answers (as `tde daemon --ensure` does). It prints one line
(`pushed check from ci-watch, for 1h`) and exits 0; a refused record prints the reason
on stderr and exits 1. `--source` defaults to `tde-push`. On the socket the same push is
`{"v":1,"id":2,"op":"push","source":"ci-watch","ttl":3600,"kind":"check","data":{...}}`.

| Kind | Record | Announced as | Same record when |
| ---- | ------ | ------------ | ---------------- |
| `work_item` | a ticket, in the format a ticket source prints | `work_items` | same id |
| `check` | `name`, `state` (`pending`, `running`, `passed`, `failed`, `cancelled`), `at`; `branch`, `change`, `url` | `checks` | same name, branch and change |
| `link` | `target` (a ticket, branch or pane), `url`; `label` | `work_items` | same target and URL |
| `agent_status` | `agent`, `phase`, `at`; `message`, `session`, `pane`, `cwd` | `agents` | same agent, session and pane |
| `note` | `text`; `target` | `work_items` | same target |

The schemas are in `schema/ipc/` (`work_item`, `check`, `link`, `agent_status`, `note`).

### Per source

- Records are kept per source. A push replaces the same record of the same source,
  never another source's: two CI watchers can each report `build` for `main`.
- `ttl` (seconds on the socket; `30s`, `10m`, `2h` for `tde push`) drops the record
  when it runs out. Without one it stays until its source forgets it or the daemon
  stops. Expired records are dropped within a second, and announced.
- `forget` drops what a source pushed: `{"op":"forget","source":"ci-watch"}`, or only
  one kind with `"kind":"check"`. The reply says how many records went.
- Pushed records live in the daemon's memory only: a daemon that stops forgets them.
  Producers re-push on their next run.

### Limits

| Limit | Value | Past it |
| ----- | ----- | ------- |
| Line (one push) | 256 KiB | refused, connection closed |
| Records per source | 1000 | a new record is refused; replacing one is taken |
| Bytes of records per source, as JSON | 4 MiB | refused; a replacement counts its new size only |
| Sources | 64 | a new source takes the place of the source idle longest (the one whose newest record was pushed longest ago); its records go, announced like a forget. This keeps ttl-less sources from locking others out, but does not protect any source: a producer that pushes under 64 new source names evicts every source in turn. Only your own user can push, so that is a buggy producer, not an attacker |
| Pushes and forgets per connection | 50 a second | refused (`slow down`) until the second is over |
| `ttl` | 7 days | lowered to 7 days |
| One-line text (note, label, check name, message) | 512 characters | refused |
| URL | 2048 bytes | refused |

The values are constants in `crates/tde-daemon` (`push.rs`, `session.rs`, `validate.rs`).

### Checks

A record that breaks a rule tde already has is `refused`, never rewritten:

- a ticket id by the ticket id rules, a branch by `git check-ref-format --branch`'s, a
  pane as `rex:`, `tmux:` or `zellij:<id>`, a `cwd` as an absolute path;
- a source name: 1 to 64 letters, digits or `._-:/@%`, starting with a letter or digit;
- an unknown key or value anywhere in the request, as for every request;
- a URL that is not `http` or `https`, in any kind (a pushed ticket's links and `url`
  fields too, although a ticket source's may use any scheme);
- a control character, or an invisible formatting character (the bidirectional
  embeddings, overrides and isolates U+202A to U+202E and U+2066 to U+2069, the marks
  U+200E, U+200F and U+061C, the separators U+2028 and U+2029), in any of the names
  above or in a URL.

Text is kept, with terminal control characters (C0, DEL, C1) and those invisible
formatting characters stripped, so nothing pushed can move the cursor, clear the screen or reorder
a line. A ticket keeps newlines and tabs (its description is markdown); every other
string becomes one line. Text left empty is refused.

### A pushed value is data, never a command

Nothing pushed is executed, opened, or passed to a shell. A URL is shown, and opened
only when you press a key for it, and only an `http` or `https` one. Any local process
of yours can push (the socket is yours alone); each record is labelled with its source,
so you can see who said it and `forget` it.

### Without a daemon

`tde push --no-daemon` talks to no daemon and checks the record only on its side: it
prints `queued ... (applied when the daemon reads it)`, and appends the push to
`events/pushes.ndjson` in the state directory, beside the event log's day files, under a
lock. The daemon takes that queue when it starts and then whenever the event log's
directory changes (it is watched, and looked at every 60 seconds besides; every second
where it cannot be watched), checks each
record again (a refusal goes to its log, `daemon.log` for a daemon `--ensure` started),
and a queued record reaches the surfaces once one runs; its `ttl` counts from when it was queued, so
one that ran out meanwhile is dropped. The queue holds at most 4 MiB: past that
`tde push --no-daemon` fails until a daemon takes it.

### Not here yet

- An `ipc.sources` allowlist in the config, to take pushes only from named sources.
- `tde push` has no `forget`: send `{"op":"forget",...}` on the socket.
- Surfaces draw only pushed tickets: the sidebar and status line show the ticket of
  `get work_item`, where a newer push wins over a fetch, for the id they work out. The
  other records are in the daemon's `get` answers (`needs_you`, `context`) for any
  client, and their changes wake the surfaces that follow the feed; showing them in the
  nav, sidebar and dashboard is a later story. The pane tree of `get panes` does not
  carry pushed agents either.

## The multiplexer cache

Every surface (`tde nav`, `tde status`, the context sidebar, `tde dash`) shows the
multiplexer's sessions and panes and follows its focus. Each used to read tmux or Rex on
its own, every tick: six navs cost six times one. With a daemon running, the daemon
reads each multiplexer server for all of them, and only when it changes: it follows tmux
and Rex by their own events, so an idle machine is not read at all between safety
re-reads.

- **One poller per server.** The daemon keeps one poller per multiplexer server a
  surface asks about: a surface names its own (its tmux socket, from `$TMUX` or the
  default socket under `$TMUX_TMPDIR` or `/tmp`; its Rex server, from `$REX_SERVER`), so
  surfaces on two tmux sockets (`tmux -L`, `tmux -S`, another `$TMUX_TMPDIR`) or two Rex
  servers are each served from their own poller. The daemon reads another server with
  `tmux -S <path>` or `rex -S <server>`, passed as arguments, never through a shell; the
  server its own environment names it reads as before, and a client that names none
  (before version 3) gets that one. Two spellings of one tmux socket path that exists
  (`/a/./b`, `/a/c/../b`, a link to the directory) share one poller, and each asker gets
  the sessions under its own spelling; a Rex server name is taken as given. A poller is
  made and first read when a surface asks for it, kept while any surface asked for it in
  the last 30 seconds or a connection follows `panes`, then dropped with its event
  source. At most 16 are kept: a new one past that evicts the one asked about longest
  ago. One read per poller runs at a time.
- **Events, then a read.** Each poller starts its server's event source (below). An
  event says only that something changed: the daemon waits 50 ms for the rest of a burst
  (a split is several events), reads the tree once, and announces `changed: panes` if
  it differs. Session, window and focus changes reach a following surface in under
  200 ms; on tmux, a pane's title or command in about a second (the tick of tmux's own
  subscription), on Rex in under 200 ms. A `get panes` is answered at once from the last
  read.
- **The safety re-read.** Every `daemon.reread` seconds (default 60, at least 5; see
  [config.md](config.md#daemon)) the daemon reads a followed server even with no event.
  A re-read that finds a change no event announced, and no event announces within
  1.5 seconds (tmux checks titles and commands once a second), counts it as
  **missed** in `tde daemon status`: a number that grows means events are being lost. What no event
  carries is left out of that count: a session's last activity (any output moves it)
  and the agents (from the event log). Those show at the next event or re-read.
- **When events stop.** A control client that drops, a Rex connection that closes or
  skips an event, or a server too old for events falls back to polling about once a
  second, as before events, with a warning in `tde daemon status` (`polled every 1s
  (warning: events down: ...)`). The daemon connects again after 1 second, doubling to
  30, and reads the whole tree when it is back. A read an event asked for that fails
  is tried again on the poller's own clock (with its back-off) until one succeeds.
- **Changes.** `changed: panes` carries no server: any poller whose read gives a
  different tree announces it, and every surface following the feed re-reads its own.
  An agent's status change in the event log re-folds the agents into every tree too.
- **Back-off.** A read that fails doubles the time before the next, up to 16 times; a
  read slower than half a second, up to 4 times. A good, quick read resets it. While
  reads fail the last tree is served, with a warning.
- **Surfaces.** A surface asks the daemon with `get panes` for its rows, and for the
  focused pane (the active pane of the active window of its own session), so it runs no
  `tmux` or `rex` command to read. A surface asks the multiplexer itself for focus when
  the daemon's tree carries warnings, does not hold the surface's own pane yet, or is
  more than 2 seconds old and not followed by events. A surface still acts on the
  multiplexer directly: switching, focusing, opening or closing a nav and toggling are
  not routed through the daemon. What it changes comes back as an event.
- **Fallback.** With no daemon, or when the connection drops, a surface reads the
  multiplexer itself through the same poller, kept in-process for a second, so the reads
  of one tick (rows and status bar) are one read. It waits at most 2 seconds for the
  daemon's answer (a wedged daemon is dropped) and tries it again every few seconds. A
  surface also reads for itself when the daemon holds no sessions of its multiplexer,
  answers with a failure, or refuses its server; and, from a daemon before version 3
  (which cannot be told the server) or, before version 5, when the surface has no
  server to name (this machine's default Rex server), when the daemon's tree is of
  another server. `tde jump` always reads the multiplexer at once, so it finds a
  session created just before.
- **Never unseen.** While a daemon answers but the surface reads the multiplexer
  itself, the nav says so on its status line (`rex: this surface polls rex itself:`
  and why), and `tde daemon status` lists the server under `not served`, with why.
  With no daemon at all a surface reads for itself without a word, as before.
- **zellij** has no event source here: it is polled about once a second while asked
  for, as before.
- **Spawn lineage.** A session a read finds that the read before did not (every one,
  on the first read after the daemon starts) is placed by its environment when tde did
  not record where it was spawned from: [lineage.md](lineage.md#sessions-tde-did-not-make).

### tmux: one control client per server, in `_tde`

tmux's events come from a control-mode client (`tmux -C`), one per server, which needs
**tmux 3.2 or later**; an older tmux is polled. So that it is never one of your views,
the client attaches to a session of tde's own, `_tde`, which it creates detached
(80x24, running `cat`) and marks with the session option `@tde-control 1`:

- **Hidden.** Every tde surface leaves `_tde` out: the nav, the portal, the dashboard,
  `tde status`, `tde switch` and the rest never show or offer it. Other session pickers
  show it unless filtered: `tde keys export tmux` binds `prefix s` to tmux's own picker
  with the filter `#{?@tde-control,0,1}`, and the same filter works in any picker that
  reads tmux formats (sesh, a sessionizer script: `tmux list-sessions -f
  '#{?@tde-control,0,1}'`).
- **Changes nothing you see.** It attaches with `-f ignore-size,no-output`: it never
  resizes a window, never takes focus, receives no pane output, and is not `read-only`.
  It sits only in `_tde`, so it never counts as a client of your sessions: a session of
  yours with `destroy-unattached` still goes when its last real client leaves.
- **Never where you land.** With `detach-on-destroy off` (or `next`, `previous`) tmux
  moves a client whose session ends to another session, and `prefix (` and `)` cycle
  through every session: either can bring your client to `_tde`. The control client
  sees it arrive and sends it on to the next session at once. `_tde` sorts before
  lowercase names, so `prefix (` from your first session comes back to it instead of
  wrapping to the last.
- **Goes when you do.** `_tde` has `destroy-unattached on`, so it ends with the control
  client, and the daemon ends it when `_tde` is the only session left: tde never keeps a
  tmux server running on its own. A daemon that finds no server running starts none; it
  polls (finding nothing) and connects once a server appears.
- **Pane changes** (a title, a command, a split's new pane) come from a format
  subscription tmux checks once a second, hence "about a second" above. Session, window
  and focus changes are notifications, sent at once.

### Rex: the control API, or `rex events`

Rex's events come from the server's control API: a WebSocket on its Unix socket,
`session.attach_all` with every event, a snapshot, then events numbered without gaps.
It is used from API revision 37 (the revision tde was built and tested against); an
older server, one reached by a host label or address, one whose attach gives no
number to count from, or a platform without Unix sockets is followed through `rex
events --json --all` instead, the same events; `get pollers` says which, and why. A gap
in the numbering, a closed connection or a stopped server is treated like a dropped
control client.

- **tde's own reads never trigger a read.** Every `rex` call is a client, so it
  produces `client_*` events; the daemon ignores those, or it would feed itself.
- **The shared Rex cache.** Rex is read the way the surfaces read it: one listing per
  session, and every terminal block's process and title in one batched `rex do -e`
  script, with only new or expired blocks read again. That cache is on disk and shared
  with any surface reading Rex on its own. An event drops what it makes stale: a
  listing change drops the listings, a block's process, title, directory or exit drops
  that block, so the read the event triggers asks Rex.
- **Agents' status rides the same stream.** The daemon writes the agents' program status
  (OSC 7501) from its own Rex server's events to the event log, as `tde hook rex events`
  does from a `rex events` pipe. Both keep reading; one of them writes, by a lock in the
  state directory (`rex-events.lock`). The daemon takes it as its stream starts, if it
  is free, and lets go when the stream ends (Rex stopped, or no surface asked for Rex
  for 30 seconds); a hook pipe that is running then takes over at its next event. At
  that handover an event may be written twice, which changes no status.

To see the cache:

```sh
tde daemon status          # the servers, their size, and every poller: its server,
                           # its event source or why it is down, missed changes,
                           # last read, interval, last ask and age; then each
                           # server it could not serve, and why
tde daemon status --json   # the whole `get pollers` reply
```

`tde daemon status` only looks: it reads no multiplexer and does not count as an ask,
so it neither keeps a poller alive nor evicts one. A daemon before version 4 has no
`get pollers`; status then falls back to `get panes` of every multiplexer, which asks
for the daemon's own servers, and says so on stderr.

## Ticket sources

The commands of `tickets.sources` fetch the ticket a pane works on (see
[config.md](config.md#tickets)). Each surface used to run them itself, so six sidebars on one
branch ran a tracker's CLI six times per `cache_ttl`. With a daemon running, the daemon
runs them once for every surface.

- **One cache.** The daemon holds the one ticket cache. A source runs there as a
  surface runs it: the same argv (never a shell, the id one argument), standard input
  closed, its `timeout`, its own process group on Unix (a timeout kills everything it
  started), its `cache_ttl`, and sources tried in order until one answers. A run that
  fails keeps the last good copy, marked stale, and a failed source runs again no
  sooner than 5 seconds later. The daemon reads `tickets.sources` when it starts:
  restart it after changing them.
- **Where, and with what.** A surface sends its working directory as `cwd`, and the
  source runs there, as it would in the surface; answers are kept per source, id and
  directory, so two surfaces in different repositories each get their own. A client of
  version 1, which cannot send `cwd`, gets the config file's directory, never the
  daemon's own (`/`). The **environment is the daemon's**: whatever first started it
  (`tde daemon --ensure`, `tde push`) passed it on, and a surface's own variables do
  not reach a source run for it.
- **Never waits.** `get work_item` answers from the cache at once. An id that is due (not
  fetched, or older than its `cache_ttl`) starts a run in the background; a source that
  hangs is killed at its `timeout` and its error becomes the ticket's `stale` reason.
- **Announced.** When a run changes what a surface would show (a ticket arrived or
  changed, an error appeared or cleared) the daemon announces `changed: work_items`.
  The same answer again is quiet, unless a surface was given `loading` while it ran:
  then it is announced, so the placeholder goes. A failing source asked for over and
  over therefore costs a run and an announcement at most every 5 seconds.
- **Surfaces.** The context sidebar (`tde context`, `--ticket`, `--branch` and
  `--worktree` included) and the status line work out the ticket id themselves, from
  the pane's stored link, branch and directory, then ask the daemon with
  `get work_item` and run no source. The sidebar shows `loading` until the run ends and
  re-reads when `work_items` is announced. The one-shot status line (`tde status`) waits
  for a run in flight in the daemon, up to the sources' timeouts together, so it prints
  the ticket rather than nothing. Pushed tickets merge in the daemon, newest wins.
- **Fallback.** Without a daemon, or when the daemon does not answer, a surface runs the
  sources itself, as it always did. It uses the same connection as `get panes`, waits at
  most 2 seconds for an answer, and tries a dropped daemon again every few seconds.
  While the daemon answers, the surface runs nothing.
- **Not through the daemon.** `tde ticket show` always runs the sources itself: it is
  how to check a source, and `--source` names one. A surface's own `--source` is the
  same.

### Limitations

- **`r` in the sidebar** re-reads the daemon's copy; it does not make the daemon run the
  source before its `cache_ttl` is up, since `get work_item` has no way to ask for that
  yet. Follow-up: a `fresh` flag on the request, which takes an IPC version bump.
- **One config.** The daemon runs the sources of the config it started with. A
  surface with sources whose daemon has none (started before they were added, or with
  another `--config`) runs its own; a surface whose daemon has other sources still
  asks it.
- **The daemon's environment.** Sources run through the daemon see the environment
  it was started with, not the surface's (a token exported in one shell, a
  `GH_REPO`). Restart the daemon from a shell that has it, or have the source read it
  from a file.

## Surfaces follow the feed

`tde nav`, `tde dash`, the context sidebar (`tde context`) and the status line
(`tde status --line --follow`) start a daemon if none answers (see
[Starting it](#starting-it)) and subscribe when they start, and re-read when a change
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
  nobody announced (a branch checked out in a pane, a ticket source run by a surface
  without the daemon) still shows.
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
- **Not here yet.** The portal starts a daemon as it opens, like the other surfaces, but
  reads once and follows no feed; the preview float's follower runs on its own timers.

### Limitations

- **A surface on this machine's default Rex server** (one whose environment has no
  `$REX_SERVER`; when Rex sets it in its terminals, not a nav in Rex) asks for the
  default (`default_server`), which a daemon whose own environment names another Rex
  server cannot read: it refuses, and the surface reads Rex itself and says so. A
  daemon started with no `$REX_SERVER` serves both. A Rex server the daemon reads
  by name is read as a remote one: the macOS `login` fallback for a block's process is
  only tried on the default server.
- **Rex navs on macOS with a daemon started from tmux.** They were seen polling `rex`
  themselves. The likely cause, to be confirmed by measuring on a Mac, is a Rex server
  whose socket path holds a space, which the daemon used to refuse. Whatever the
  cause, `tde daemon status` and the nav now say when a nav is not served, and why.
- **tmux grouped sessions** share windows; the daemon's tree says which window is active
  in any of them, so focus in a grouped session can be the other session's.
