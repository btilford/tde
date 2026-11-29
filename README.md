# tde

A terminal development environment for projects, sessions and coding agents.

**Status: early.** The portal lists and searches sessions, agents, projects and
bookmarks from built-in sample data (`tde portal --fake`). Multiplexer and agent
adapters come next.

![tde portal demo](docs/demo.gif)

The context sidebar (`tde context`) follows the focused pane and shows its ticket,
checks, plan, links and agents: [docs/context.md](docs/context.md). The status bar
(`tde status --line`) puts the work item, its MR and stack, and how many things need
you on one line: [docs/status.md](docs/status.md). `tde layout apply dev` opens the
nav, the context sidebar and the status bar around your panes in one go:
[docs/layouts.md](docs/layouts.md). `prefix :` opens the command line: any verb,
any target, with completion, history and a send guard
([docs/command-line.md](docs/command-line.md)). `tde dash` is the dashboard: a card
per work item, sorted by what needs you ([docs/dash.md](docs/dash.md)).

More: [screenshots of every surface](docs/screenshots/README.md) ·
[how they are made](docs/media.md) · [config](docs/config.md) ·
[worktrees](docs/worktrees.md) · [projects](docs/projects.md).

## Why

Work spreads across many repos, worktrees, hosts, multiplexer sessions and coding
agents. Existing tools each show one slice: session finders do not show agents, agent
dashboards assume one fixed repo-to-worktree layout and one multiplexer, and status
popups have no grouping or history. Ideas get captured and then wait.

tde's job: continue or start work from any device, and know within seconds where every
piece of work stands.

## Principles

- tde owns no work data. Issues, notes, merge requests and code stay with their
  owners; tde keeps links, its own event log and history, and writes back to the owner.
- Everything is an adapter: hosts and multiplexers, work sources, notification sinks.
- Agents report their own status through hooks. tde never scrapes screens.

## License

MIT. See [LICENSE](LICENSE).
