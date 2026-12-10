# The MCP server

`tde mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over
stdio. A coding agent that speaks MCP adds it to its config and can then ask tde what
runs in your terminals, which agents wait on you, a ticket by id, and what is known of
a pane.

It is **read-only**: none of its tools pushes, starts or changes anything, and each is
annotated `readOnlyHint: true`. An agent cannot report its own status through it yet.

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
no sooner than 5 seconds later. `tde mcp` never starts a daemon. Start one yourself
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
- `initialize` negotiates the version: the client's when it is one of `2025-11-25`,
  `2025-06-18` or `2024-11-05`, else `2025-11-25`. `2025-03-26` is not spoken: it
  requires JSON-RPC batches, which this server refuses, so a client asking for it is
  offered `2025-11-25`. Then
  `notifications/initialized`, `ping`, `tools/list` and `tools/call`. Tools answer only
  after `initialize`.
- The newer per-request versions (`server/discover`) are not spoken: `server/discover`
  is an unknown method, so a client that speaks both falls back to `initialize`.
- A protocol fault is a JSON-RPC error: unparsable JSON (`-32700`), not a request, a
  batch, a line too long or a request before `initialize` (`-32600`), an unknown
  method (`-32601`), params of the wrong shape or an unknown tool (`-32602`). A line
  too long is skipped; the session goes on.

The protocol is in `crates/tde-mcp`; the reads behind it in `crates/tde-cli/src/mcp.rs`.

## Not here yet

- Push tools (`post_status`, `attach_link`, `attach_check`, `note`), off unless
  `mcp.allow_push` is set.
- Windows: `tde mcp` says it needs a Unix system and exits.
- Any transport but stdio.
