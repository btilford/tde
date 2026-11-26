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

## More sources

Three more sources sit beside `md-ticket`. Each takes the id as its last argument
and prints the same format. Copy the one you need somewhere of your own.

### `vault-ticket`: Obsidian, Operon, an LLM wiki, any markdown vault

```yaml
tickets:
  sources:
    - name: vault
      command: ~/bin/vault-ticket
      args: [/path/to/vault]
  # Branches named after a story's slug (`garden-shed`, `feat/garden-shed`).
  id_patterns: ['^(?:[a-z]+/)?(?P<id>[a-z0-9]+(?:-[a-z0-9]+)+)$']
```

It finds the note for an id anywhere in the vault: a frontmatter `id:` (also
`story-<id>`, `task-<id>` and the other ticket kinds), then Operon's `operonId:`, then
a file named `<id>.md`. A note outside `Archive/` wins, and dot directories
(`.obsidian`, `.git`) are skipped. It reads:

- the title, status (without Operon's `Project.` pipeline prefix), type, priority
  and assignee (`assignee:` or `assigned_to:`);
- the description, acceptance criteria (an `## Acceptance` section, or every
  checkbox, for Operon subtasks) and an `## Activity Log`;
- `mr:` and `url:` links, and `[[wiki links]]` in `epic:`, `depends_on:`,
  `sources:` and the other relationship keys;
- points, estimate, area, due, updated and tags.

The script's header lists every key. `vault/` holds invented fixtures:

```console
$ examples/ticket-sources/vault-ticket examples/ticket-sources/vault garden-shed
{"id": "garden-shed", "title": "Build the garden shed", "status": "in-progress", ...}
```

POSIX `sh`, `find`, `grep` and `awk`; nothing to install.

### `shortcut-ticket`: Shortcut stories

```yaml
tickets:
  sources:
    - name: shortcut
      command: ~/bin/shortcut-ticket
  id_patterns: ['sc-(?P<id>\d+)']     # Shortcut names branches <user>/sc-123/title
```

It runs `short story <n> -q -f '%j'` from
[shortcut-cli](https://github.com/shortcut-cli/shortcut-cli) and maps the story:
the workflow state, owners, tasks as acceptance criteria, comments, pull and merge
requests, the epic as parent, and story links as blocks, blocked by and related.
Auth is `short`'s own (`short install` or `SHORTCUT_API_TOKEN`). It needs `jq`.

### `jira-ticket`: Jira issues

```yaml
tickets:
  sources:
    - name: jira
      command: ~/bin/jira-ticket
  id_patterns: ['(?P<id>[A-Z][A-Z0-9]+-\d+)']
```

It runs `acli jira workitem view KEY --fields '*all' --json` from
[Atlassian's CLI](https://developer.atlassian.com/cloud/acli/) and maps the issue:
status, type, priority, assignee, the description and comments (Atlassian Document
Format becomes plain text), the parent, subtasks, and issue links as blocks,
blocked by and related. Auth is `acli`'s own. It needs `jq`. Atlassian does not
document the exact shape of `--json`, so try one issue with
`jira-ticket KEY` before you rely on it; the mapping also accepts the issue's keys
without the REST `fields` wrapper.

Neither script sees a token, and both are tested against invented fixtures in
`fixtures/` with a stand-in for the CLI, so the tests need no account.

## Why sh and awk

So `md-ticket` and `vault-ticket` run anywhere tde does on Unix without installing
anything. The Shortcut and Jira sources add `jq`, since their CLIs speak nested JSON. A real
source can be any program: a script against a tracker's API, or a query against a
local index.
