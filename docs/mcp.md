# The MCP server

`tde mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over
stdio. A coding agent that speaks MCP adds it to its config and can then ask tde what
runs in your terminals, which agents wait on you, a ticket by id, and what is known of
a pane.

Its four read tools are **read-only**: none pushes, starts or changes anything, and each
is annotated `readOnlyHint: true`. Four push tools exist for an agent that has MCP but
no hooks; they are **off** unless you turn them on ([Pushing](#pushing)).

## Adding it to an agent

The agent starts `tde mcp` as a child process and talks to it on stdin and stdout. In
the usual MCP config shape:

```json
{
  "mcpServers": {
    "tde": {
      "command": "tde",
      "args": ["mcp"]
    }
  }
}
```

Where the file lives and what the top-level key is called depend on the agent; see its
docs. Use the full path to `tde` if the agent does not start servers with your shell's
`PATH`. To use another config file, pass it: `"args": ["--config", "/path/to/config.yaml", "mcp"]`.

The server runs in the directory the agent starts it in. Ticket sources run there, as
`tde ticket show` would.

## Tools

| Tool | Arguments | Returns |
| ---- | --------- | ------- |
| `snapshot` | none | Every item tde shows: what `tde snapshot --json` prints. |
| `needs_you` | none | `{"agents": [...]}`: the agents blocked on a question or a permission, or failed. |
| `work_item` | `id`: a ticket id, e.g. `ABC-123` | `{"item"?, "stale"?, "pending"?}`: the ticket, why it is old or missing, and whether a source still runs for it. |
| `context` | `pane`: `<mux>:<id>`, e.g. `tmux:%3` | The pane's agent, work item, checks, links and notes. |

Each answer is the matching `get` reply of the [daemon](daemon.md#the-protocol),
without its `type` tag. It comes twice in the tool result: as JSON text (`content`) and
as `structuredContent`.

Arguments are checked, never rewritten. A ticket id must be letters, digits, `.`, `_`
and `-`, starting with a letter or digit; a pane id must name `rex`, `tmux` or `zellij`
and hold no control character. A bad argument, a pane nothing is known about, or a read
that fails is a tool result with `isError: true` and the reason as its text, so the
model sees it.

## Daemon or direct reads

Each call asks the [daemon](daemon.md) when one runs, and reads directly when none
answers, as the surfaces do: within 2 seconds, then directly, trying the daemon again
no sooner than 5 seconds later. A read never starts a daemon (a push does, see
[Pushing](#pushing)). Start one yourself
with `tde daemon --ensure` (or a login service) to share one ticket cache and the
records scripts push.

What differs:

| | With a daemon | Direct (`--no-daemon`, or none runs) |
| - | ------------- | ------------------------------------ |
| Pushed records (`tde push`) | in `needs_you`, `work_item` and `context` | not seen |
| `work_item` | from the daemon's ticket cache, sources run there by `cache_ttl` | every source runs now, in this process |
| `context` of a pane | the agent a hook reported there, and what was pushed for it | the agent a hook reported there |

A `work_item` the daemon has not fetched yet is `pending`: the tool asks again for up
to 10 seconds, then answers with what it has, still `pending`.

`tde mcp --no-daemon` never asks the daemon.

## Protocol

- JSON-RPC 2.0, one message per line on stdin and stdout, at most 256 KiB a line. stdout
  carries protocol only; anything else goes to stderr.
- Two styles of MCP, and one process serves both. Each request picks its own: one
  that carries a per-request version is answered in the per-request style, an
  `initialize` begins the handshake. Nothing earlier in the process decides it.
- **Handshake** (`2025-11-25`, `2025-06-18`, `2024-11-05`): `initialize` negotiates the
  version: the client's when it is one of these, else `2025-11-25`. `2025-03-26` is not
  spoken: it requires JSON-RPC batches, which this server refuses, so a client asking
  for it is offered `2025-11-25`. Then `notifications/initialized`, `ping`,
  `tools/list` and `tools/call`. Tools answer only after `initialize`.
- **Per request** (`2026-07-28`): no `initialize`. Every request carries its version in
  `params._meta["io.modelcontextprotocol/protocolVersion"]` and its capabilities in
  `params._meta["io.modelcontextprotocol/clientCapabilities"]`. `server/discover`
  (optional) lists the versions; `tools/list` and `tools/call` work from the first
  request. Every result carries `resultType: "complete"` and the server's name in
  `_meta["io.modelcontextprotocol/serverInfo"]`; `server/discover` and `tools/list`
  carry `ttlMs: 0` and `cacheScope: "private"`, since what they list follows your
  config. `ping` is gone in this revision.
- A protocol fault is a JSON-RPC error: unparsable JSON (`-32700`), not a request, a
  batch, a line too long or a request before `initialize` (`-32600`), an unknown
  method (`-32601`), params of the wrong shape or an unknown tool (`-32602`). A line
  too long is skipped; the session goes on. In the per-request style a request without
  its version or capabilities is `-32602` (so is `server/discover` with no `_meta`),
  and a version this server does not speak is `-32022` with
  `data: {"supported": ["2026-07-28"], "requested": ...}`.

### Which revision

Each request is answered in the style it is written in, whatever came before it in
the process. The 2026-07-28 revision asks this of a server: it "MUST NOT rely on prior
requests over the same connection to establish context", and a server that speaks both
revisions "MAY serve both eras concurrently on the same endpoint or process".

| The request | Is answered |
| ----------- | ----------- |
| carries `_meta` `io.modelcontextprotocol/protocolVersion` (or another per-request key) | in the per-request style, on its own: `server/discover`, `tools/list`, `tools/call` |
| `initialize` | by the handshake, the first time; a second `initialize` is `-32600` |
| `tools/list` or `tools/call` with no per-request `_meta` | in the version `initialize` negotiated; before any `initialize`, `-32600` |
| `ping` | `{}` |
| `server/discover` with no per-request `_meta` | `-32602`: its version is required, so a client that speaks both falls back to `initialize`, as the spec tells it to |

A client that speaks only one style needs nothing: it just works. A client that speaks
both and probes with `server/discover` first (as the 2026-07-28 stdio transport
recommends) gets the per-request style.

The protocol is in `crates/tde-mcp`; the reads behind it in `crates/tde-cli/src/mcp.rs`.

## Pushing

An agent whose harness speaks MCP but has no hooks can still report through tde: four
push tools. They are off by default, and an agent can never turn them on. Enable them in
your config (tde never writes it):

```yaml
mcp:
  allow_push: true
  push_kinds: [status, note]   # any of status, link, check, note
```

Both keys are needed: `allow_push: false` (the default) offers none whatever
`push_kinds` says, and `allow_push: true` with an empty `push_kinds` (the default)
offers none either. A config that cannot be read turns them off. The config is read
when `tde mcp` starts, so restart the agent's MCP server after changing it.

| Kind in `push_kinds` | Tool | Pushes | Arguments |
| -------------------- | ---- | ------ | --------- |
| `status` | `post_status` | the agent's status | `phase` (`working`, `blocked`, `idle`, `done`, `error`, `ended`); `message`, `session` |
| `link` | `attach_link` | a link | `target` (`{"type":"ticket","id":...}`, `{"type":"branch","name":...}` or `{"type":"pane","id":...}`), `url`; `label` |
| `check` | `attach_check` | a check | `name`, `state` (`pending`, `running`, `passed`, `failed`, `cancelled`); `branch`, `change`, `url` |
| `note` | `note` | a short line | `text`; `target` |

Only the allowed kinds are listed by `tools/list`, and none carries `readOnlyHint`. A
call to one that is not allowed is refused with a tool error (`isError: true`), even
when a client calls it without listing it. There is no tool that pushes a ticket
(`work_item`): tickets come from your ticket sources. The `pane` and `agent` of a status
and the `at` of a status or check are set by tde, not by the agent; an argument that is
not in the table is refused.

### The label

Every push is made under the source `mcp:<agent>/<pane>`, which the agent cannot choose
or change:

- `<agent>` is the `clientInfo.name` the agent gave in `initialize` (in the
  per-request style, the `name` in that call's own
  `_meta["io.modelcontextprotocol/clientInfo"]`), with every character a
  [source name](daemon.md#pushing) does not allow turned into `_`; `unknown` when it
  gave none.
- `<pane>` is the pane `tde mcp` runs in, found the way the hooks find it: `$TMUX_PANE`
  (as `tmux:%3`), else `$ZELLIJ_PANE_ID`, else `$REX_BLOCK`, the innermost winning;
  `none` outside any multiplexer.
- The label is at most 64 bytes. When it would be longer the pane keeps up to 40 bytes
  and the agent's name is cut to fit, the same way every time.

Two agents of the same program in different panes push under different labels, so a
re-push replaces only that agent's own record, and never another source's. Rate limits,
the time to live cap and the eviction of idle sources are the daemon's, unchanged.

To see what an agent pushed, look at the pane's `context`. To drop it, `forget` the
label: `{"op":"forget","source":"mcp:claude/tmux:%3"}` on the daemon's socket (see
[Pushing](daemon.md#pushing); `tde push` has no `forget`). Pushed records live in the
daemon's memory, so stopping the daemon drops them too.

### Where a push goes

To the [daemon](daemon.md), as `tde push` sends it. A push, unlike a read, starts a
daemon when none answers: a record in a queue shows nowhere. With `--no-daemon`, or when
no daemon can be had, the push is queued in the event log as `tde push --no-daemon`
queues it, and the daemon that runs next takes it. A push the daemon refuses is a tool
error with its reason and is not queued.

What a push carries is data, never a command: tde does not run it, does not pass it to a
shell, and opens a URL only when you press a key for it, and only an http or https one
(any other is refused). The daemon's checks of names, URLs and sizes apply as to any
push.

## Not here yet

- Windows: `tde mcp` says it needs a Unix system and exits.
- Any transport but stdio.
