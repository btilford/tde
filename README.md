# tde

A terminal development environment for projects, sessions and coding agents.

Early (0.0.1). Try everything on built-in sample data with `--fake`.

Docs site: <https://btilford.github.io/tde/>

![tde portal demo](docs/demo.gif)

## Install

Needs Rust 1.97 or newer. Build from source:

```sh
git clone https://github.com/btilford/tde.git
cd tde
cargo install --locked --path crates/tde-cli
tde setup    # writes the default config if there is none, then asks a few questions
tde doctor   # checks that `tde` runs from any folder
```

| Platform | Status |
| --- | --- |
| Linux | Built and tested in CI |
| macOS | Supported, not yet in CI (type-checked from Linux by hand) |
| Windows | Tier 2, not yet in CI (type-checked from Linux by hand) |

Multiplexers: tmux and Rex (zellij partial). Agent status hooks: Claude Code, Hermes,
opencode, pi (`tde setup <agent>`; `--status` to check, `--uninstall` to remove).

## Quick start

```sh
tde portal --fake            # find sessions, agents, projects
tde nav --fake               # nav sidebar
tde context --fake           # context sidebar
tde dash --fake              # dashboard
tde layout apply dev --fake  # a layout, in a throwaway tmux server
tde keys export tmux         # bind lines for your multiplexer (also: rex)
```

## Usage

`tde --help` lists every command; `tde <command> --help` its flags.

| Command | What it does | Docs |
| --- | --- | --- |
| `tde portal` | Find and switch to sessions, agents, projects, bookmarks | [projects](docs/projects.md) |
| `tde nav` | Sidebar of every host, session and agent | [nav](docs/nav.md) |
| `tde context` | Ticket, checks, plan, links and agents of the focused pane | [context](docs/context.md) |
| `tde status --line` | One status line for the focused work item | [status](docs/status.md) |
| `tde dash` | Dashboard: a card per work item | [dash](docs/dash.md) |
| `tde layout apply dev` | Open nav, context and status around your panes | [layouts](docs/layouts.md) |
| `tde cmd` (`prefix :`) | Run any verb against any target | [command line](docs/command-line.md) |
| `tde new`, `cd`, `worktree` | Start a session; jump to a worktree | [worktrees](docs/worktrees.md) |
| `tde host list`, `import ssh`, `refresh` | Hosts of your own; import them from `~/.ssh/config`; ask them for their items | [hosts](docs/hosts.md) |
| `tde mcp` | Read-only MCP server for coding agents | [mcp](docs/mcp.md) |

## Config

`~/.config/tde/config.yaml` plus drop-ins in `config.d/`; override with `--config` or
`TDE_CONFIG`.

```sh
tde config path      # where tde reads
tde config check     # validate
tde config show      # effective config
tde config init      # write the documented defaults
tde configure        # a few questions; shows the diff, writes after you confirm
```

Details: [docs/config.md](docs/config.md), every key in
[docs/config.example.yaml](docs/config.example.yaml).

## Project

[SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) · [AGENTS.md](AGENTS.md) ·
[LICENSE](LICENSE) (MIT)
