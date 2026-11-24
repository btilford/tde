# Ticket source example: markdown notes

`md-ticket` is a reference ticket source: a POSIX `sh` + `awk` command that reads a
folder of markdown notes with frontmatter and prints one ticket as JSON, in the
format `tde ticket schema` publishes. `notes/` holds invented fixtures.

```console
$ examples/ticket-sources/md-ticket examples/ticket-sources/notes DEMO-7
{"id": "DEMO-7", "title": "Paint the bikeshed", "status": "in-progress", ...}
```

## Use it

Copy the script somewhere of your own and point a source at it in
`~/.config/tde/config.d/tickets.yaml` (tde never writes that file):

```yaml
tickets:
  sources:
    - name: notes
      command: ~/bin/md-ticket
      args: [/path/to/notes]      # the id is appended as the last argument
      cache_ttl: 5m               # the default
      timeout: 10s                # the default
  # Find an id in a branch tde did not name, e.g. feat/DEMO-7-paint.
  id_patterns: ['(?P<id>[A-Z]+-\d+)']

worktree:
  path: ~/worktrees/{ticket}/{repo}
  branch: feat/{ticket}
```

Then:

```sh
tde ticket show DEMO-7              # one ticket, as text
tde ticket show --json              # the ticket of this worktree, for scripts
tde context --ticket DEMO-7         # the sidebar, pinned to that ticket
```

## The contract

- tde runs `command` with `args`, then the ticket id as **one** argument. No shell is
  involved: the id is never word-split or expanded. An argument that is exactly
  `{id}` receives the id instead of it being appended.
- The id is a validated ticket id (`[A-Za-z0-9][A-Za-z0-9._-]*`, at most 64 bytes,
  no `--` or `..`, not ending in `-`, `.` or `.lock`), so it is safe in a path.
- Print one JSON object on stdout and exit 0. A non-zero exit means "no ticket"
  (stderr's first line is shown); bad JSON or a ticket that does not match the schema
  is reported and skipped. Every section but `id` is optional.
- The command must answer, and close its output, within `timeout`. Past it, tde
  kills the command with everything in its process group (Unix; on Windows the
  command alone) and stops waiting. A process that left the group (`setsid`, a
  daemon) is not killed, but tde still stops waiting at `timeout`.
- Sources are read-only: tde never asks a source to change anything.

A source whose output uses other key names can `map` them onto the core ones and
`hide` the rest:

```yaml
    - name: tracker
      command: tracker-show
      map: {summary: title, state: status}
      hide: [internal_id, fields.secret]
```

## Layout: cards and tabs

The source sends flat fields; the config groups them. A **card** is a bordered block
in the Ticket tab, a **tab** is one more tab in the sidebar:

```yaml
    - name: notes
      command: ~/bin/md-ticket
      args: [/path/to/notes]
      layout:
        groups:
          - {name: planning, label: Planning, position: 1}   # a card
          - {name: meta, kind: tab, label: Meta}             # a tab
        fields: {points: planning, due: planning, labels: meta}
```

See [the config reference](../../docs/config.md#layout-cards-and-tabs).

## Why sh and awk

So the example runs anywhere tde does on Unix without installing anything. A real
source can be any program: a script against a tracker's API, or a query against a
local index.
