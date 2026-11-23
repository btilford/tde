# Config

tde reads `config.yaml` plus drop-ins from `config.d/` beside it. It never writes
either. `tde config path` prints the path, `tde config check` loads and validates,
`tde config show [--origin]` prints the effective config, and `tde config schema`
prints the JSON Schema.

## Drop-ins and merge rules

Files apply in order: `config.yaml` (optional), then `config.d/*.yaml` by file
name. Dotfiles and non-`.yaml` files are ignored. `config.yaml` may be absent.

- Maps merge key by key.
- Scalars and plain lists replace the earlier value.
- Named-entry lists merge by each entry's `name`: a later file replaces the whole
  entry of that name, and a new name is appended. A list is a named-entry list when
  its path is in `NAMED_LISTS` (`crates/tde-core/src/layers.rs`); that is declared
  per field, never guessed from the data.

Each file is strict on its own, so an error names that file, line and column. A single
file is exactly that file's own parse. Several files are merged as YAML nodes that
keep each scalar's source text and style, and the merged YAML goes through the same
strict parser. So `0x1F`, `007`, `1e3`, `.inf` or a huge integer mean the same
whether or not the value was merged.

A `config.yaml` that exists but cannot be read (a directory, a dangling symlink) is
an error. In `config.d/`, a `*.yaml` entry that is a directory or a dangling symlink
is an error, and so is a `*.yml` file: drop-ins must end in `.yaml`, and a misnamed
one is rejected rather than silently ignored. Every other entry (dotfiles, other
extensions) is ignored.

When more than one file is in use, two YAML features are errors, with the file,
line and column: the merge key `<<` (it would expand after the files merge, so an
earlier file could win over a later one) and a tag on a map or list. Write the keys
out instead. A single file on its own may still use both.

### Relative paths in drop-ins

A relative `theme.palette` resolves against the directory holding `config.yaml` (the
directory of the `--config` path), never against `config.d/` and never against the
working directory, whichever file set it. `~` is the home directory.

## Theme

Colors are tokens (`theme.text.muted`, `theme.status.quiet`, `theme.selection`,
`theme.accent`, ...). A value is `default`, `dim`, one of the 16 ANSI names, or a
quoted `"#rrggbb"`.

- `text.muted` and `status.quiet` default to `dim`: the terminal's default foreground
  with the dim attribute (SGR 2). They need no palette slot, so they stay readable on
  a palette that shifts ANSI 7 and 8 (some invert them). On the selected row's fill
  they draw at full foreground. A value you set wins.
- `selection` (default: foreground, bold) is the `●` on rows in the selection. Selected
  rows also draw their name bold and underlined, so the mark never depends on telling
  two palette colors apart. A row that is both the cursor's and selected keeps `▌` and
  shows `●` beside the mark.

`tde theme --check` lints the colors the terminal will actually show. The palette is,
in order: `--palette`, `theme.palette`, a wallust palette found in
`$XDG_CACHE_HOME/wallust/` (`colors.json`, else the newest `*.json` there that parses),
else xterm's. Either JSON shape works: wallust's (`special` and `colors`) or the flat
one (`background`, `foreground`, `color0` to `color15`). The output names the file.
It checks `text.muted` and `status.quiet` on the terminal background and on
`bg.selected`. A color needs 4.5:1 on both. `dim` needs 3:1 on the background; it is
modelled as the foreground blended halfway to the background, an estimate because
terminals render dim differently, and the report says so. On the selected row's fill
a dim token is drawn at full foreground (dim on a palette-colored fill is the worst
case), so there it is checked as the foreground at 4.5:1. It also warns when
`selection` and `accent`, or two status colors (`blocked` and `error` excepted),
resolve to nearly the same color.

## Keys

`keys.preset` picks `vi` (the default) or `fzf`. Run `tde keys` for every action with
the keys bound to it.

The actions menu is on **`a`** in normal mode and **`Tab`** in insert mode (the vi
preset). The fzf preset keeps `Tab` for selection in insert mode, so it has no default
actions key there; `a` still works in normal mode. Every hint in the portal (mode
line, `?` list, the actions panel title) reads the bound key from the keymap, so a
rebind shows up everywhere:

```yaml
keys:
  normal:
    A: tde:actions   # an extra key
    a: none          # and unbind the default
```

No preset binds `C-h`, `C-j`, `C-k` or `C-l` (decision 57). Navigator plugins such as
vim-tmux-navigator bind them in the multiplexer's root table and pass them only to
vim, so tde never receives them.

### Collisions

`tde keys --check` lists tde keys that the multiplexer takes first. It reads:

- the bind files named by `keys.tmux` and `keys.rex` (or `--tmux`, `--rex`), and
- when it runs inside a multiplexer, the live root table: `tmux list-keys -T root`
  for the current server, read-only. These are reported as `tmux root (live)`.

Outside a multiplexer, or if the live read fails, it says so and checks the files
alone. It exits 1 on a collision.

## Portal views and placement

`tde portal` opens a **view**: a named preset of the mode to open in, the layout, where
the cursor starts and whether the bookmarks pane shows. Three are built in:

| View | Mode | Start | Bookmarks pane |
|---|---|---|---|
| `all` (the default) | all | search | auto: beside the results when there are bookmarks and 100+ columns |
| `bookmarks` | bookmarks | normal | none |
| `search` | all | search | hidden: the search line and the results only |

`views:` adds your own, or replaces a built-in of the same name:

```yaml
views:
  agents:
    mode: agents        # all, sessions, agents, projects, bookmarks
    layout: single      # combined (results + pane), single, bookmarks
    start: normal       # search, normal
    bookmarks_pane: hide  # auto, show, hide
```

Flags beat the view: `--view <name>`, `--mode`, `--start search|normal`,
`--no-bookmarks` and `--layout combined|single|bookmarks`.

`tde portal --float` opens the portal where you are: a tmux `display-popup -E`, a Rex
floating layer or a zellij floating pane, centered at about 80% x 70% of the window
and the whole window below 60 columns. It runs `tde portal` again in the layer with
the same flags. The layer closes after a selection, on `Esc` in normal mode and on
`q`. The multiplexer is the one this process runs in, from `$TMUX`, `$REX_SESSION` or
`$ZELLIJ`; `default_mux` is never used for it, so outside all of them `--float`
exits with an error instead of opening a popup on some other client. The size comes
from the window width the multiplexer reports. The popup command is passed to tmux
as separate arguments, never through a shell.

`tde keys export tmux|rex` prints the bind lines for `keys.launch` (default `C-s` and
`S`, after the prefix) and one for each view with a `key`, running
`tde portal --view <name>`, so your dotfiles hold them; tde never writes those files.
A key used twice (in `keys.launch` and a view, or by two views) is refused, because a
second bind would silently replace the first.

The tmux lines pick the popup size with `if-shell` on `client_width`, because tmux does
not expand formats in `display-popup -w` and `-h`. The Rex lines name an action,
`tde_portal` for `keys.launch` and `tde_portal_<name>` for each view key. tde does not
define them: you define each in `keys.lua` as an action that runs
`tde portal --float` (with `--view <name>` for a view), by whatever means your setup
runs a command. For a view `agents` with `key: A`:

```lua
-- printed by `tde keys export rex`
rex.bind("ctrl+b>shift+a", "tde_portal_agents")

-- yours, in keys.lua: the action the bind names
rex.action({
  name = "tde_portal_agents",
  title = "tde portal: agents",
  run = function(ctx)
    -- run `tde portal --float --view agents` here
  end,
})
```

## Worktrees

`worktree.path` says where a feature's worktrees go. Placeholders: `{feature}`,
`{repo}`, `{branch}` and `{host}`; a leading `~` is the home directory. Each value
becomes one directory name, so the branch `feat/x` renders as `feat-x`. Values are
cleaned, never trusted: see [Names](#names-what-is-rewritten-and-what-is-rejected).

```yaml
worktree:
  path: ~/worktrees/{feature}/{repo}   # the default
```

With the default, a feature that spans several repos is one directory with one
worktree per repo inside it. An unknown placeholder is a config error. The commands
that read it are in [worktrees.md](worktrees.md).

### Names: what is rewritten and what is rejected

Three kinds of name reach a path, a git ref or a command argument. Each has its own
rule, and its own answer to bad input.

| Name | Rule | Bad input |
| --- | --- | --- |
| A placeholder value in `worktree.path` | Letters and digits (any script, NFC-normalized), `.`, `_` and `-` are kept. Everything else (whitespace, control characters, `/`, `\`, `~`, `:`, `*?[]`, quotes, `$`, backtick) becomes `-`. Runs of `-` collapse; leading and trailing `-` and `.` are trimmed; at most 64 bytes. | **Rewritten**. Rejected, naming the placeholder and the raw value, only when nothing is left (empty, `.`, `..`, all punctuation). |
| A branch built from a template | Git's `check-ref-format --branch` rules: no `..`, `@{`, `~^:?*[\`, spaces or control characters; no leading `-` or `.`; no trailing `/`, `.` or `.lock`; no empty component; not `@` or `HEAD`. `/` stays a separator. Stricter than git: Unicode whitespace (NBSP, U+2003) and C1 controls (U+0085) are refused too, because they are invisible. | **Rewritten** (bad characters become `-`, bad component edges are trimmed). |
| A branch given with `--branch` | The same rules. | **Rejected** with git's reason, never rewritten. |
| A ticket id | `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`. | **Rejected**, whether it came from a source command, a regex capture, a template capture or the CLI. |

`tde worktree adopt` reads a feature back out of a path with the template run
backwards. A directory name that the rule above would not have produced (a space, a
leading `.`, a doubled `-`, more than 64 bytes) is not a match, so adopt falls back to
the branch name, then to the directory name, both cleaned the same way
(`-rf` becomes `rf`, `my wt` becomes `my-wt`). Worktrees already recorded
are untouched: a record keeps the path it was made with, and `worktree ls` shows it
as it is.

A ticket id that is longer than 64 bytes, or ends in `-` or `.`, is a valid id but not
a path component that survives unchanged, so it does not round-trip through
`worktree.path`.

## Editor support (JSON Schema)

`schema/config.schema.json` is generated from the config types and committed. A test
(`committed_schema_is_current`, run by `rust-test` in CI) fails when it drifts;
regenerate with:

```sh
tde config schema > schema/config.schema.json
```

Point an editor at it with a modeline at the top of `config.yaml`:

```yaml
# yaml-language-server: $schema=/path/to/tde/schema/config.schema.json
```

JetBrains, VS Code (YAML extension) and Neovim (`yamlls`) all honor it.

### SchemaStore

`schema/schemastore-entry.json` is the catalog entry for SchemaStore, matching
`**/tde/config.yaml` and `**/tde/config.d/*.yaml`. Its `url` is a placeholder until
the schema has a public home. Submitting it is a separate, manual step.
