# tde

A terminal development environment for projects, sessions and coding agents.

**Status: early (0.0.1).** Expect rough edges and changes. Try everything on built-in
sample data first (`--fake`): nothing reads or writes your machine.

Links: site <https://btilford.github.io/tde/> (once published).

![tde portal demo](docs/demo.gif)

## Install

Needs Rust 1.97 or newer. There are no release binaries yet; build from source:

```sh
git clone https://github.com/btilford/tde.git
cd tde
cargo install --locked --path crates/tde-cli
tde setup          # writes the documented default config if there is none
tde doctor         # checks that the `tde` on your PATH runs from any folder
```

`mise run install` does the same two steps. `tde setup` never overwrites an existing
config, so an update leaves your settings alone. tde writes
`~/.config/tde/config.yaml` only through `tde config init`, and never edits an rc file.

| Platform | Status |
| --- | --- |
| Linux | Built and tested in CI |
| macOS | Tier 1: type-checked in CI, no runner yet |
| Windows | Tier 2: type-checked in CI, no runner yet |

Multiplexers: tmux and Rex today. zellij is partial (for example `tde layout apply`
says "not yet"). Agents that report status through hooks: Claude Code, Hermes,
opencode and pi (`tde setup <agent>`, `--status` to check, `--uninstall` to remove).

## Quick start

```sh
tde portal --fake            # the portal on sample data: find sessions, agents, projects
tde nav --fake               # the nav sidebar
tde context --fake           # the context sidebar
tde dash --fake              # the dashboard
tde layout apply dev --fake  # a layout in a throwaway tmux server
tde config show              # the effective config
tde keys export tmux         # bind lines for your multiplexer; tde never writes them
```

Run `tde --help` for every command and `tde <command> --help` for its flags. Config:
[docs/config.md](docs/config.md), with every key at its default in
[docs/config.example.yaml](docs/config.example.yaml).

## Surfaces

The context sidebar (`tde context`) follows the focused pane and shows its ticket,
checks, plan, links and agents: [docs/context.md](docs/context.md). The status bar
(`tde status --line`) puts the work item, its MR and stack, and how many things need
you on one line: [docs/status.md](docs/status.md). `tde layout apply dev` opens the
nav, the context sidebar and the status bar around your panes in one go:
[docs/layouts.md](docs/layouts.md). `prefix :` opens the command line: any verb,
any target, with completion, history and a send guard
([docs/command-line.md](docs/command-line.md)). `tde dash` is the dashboard: a card
per work item, sorted by what needs you ([docs/dash.md](docs/dash.md)).

Source of truth for commands and flags is `tde --help`; the pages above go deeper.

More: [screenshots](docs/screenshots/README.md) ·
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

## Contributing and security

[CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) ·
[CHANGELOG.md](CHANGELOG.md) · agents: [AGENTS.md](AGENTS.md).

## License

MIT. See [LICENSE](LICENSE).
