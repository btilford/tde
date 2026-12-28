# Config

tde reads `config.yaml` plus drop-ins from `config.d/` beside it. The only commands that
write `config.yaml` are `tde config init` and [`tde configure`](#tde-configure), and
nothing ever writes `config.d/`.
`tde config path` prints the path, `tde config check` loads and validates,
`tde config show [--origin]` prints the effective config, `tde config schema` prints the
JSON Schema, and `tde config example` prints the documented defaults.

## The documented defaults and `tde config init`

[`docs/config.example.yaml`](config.example.yaml) is every setting at its default, each
one preceded by its doc comment. It is generated from the config types, so it cannot
disagree with them: `tde config example` prints it, and a test (`committed_example_is_current`,
run by `rust-test` in CI) fails when the committed file drifts. Regenerate with:

```sh
tde config example > docs/config.example.yaml
```

Settings that have no default value, and sections of which nothing is set, appear as
`# key:` lines. Remove the `# ` to set one. Strings are always double-quoted.

`tde config init` writes that text to the config path (`--config`, `TDE_CONFIG`, else
`$XDG_CONFIG_HOME/tde/config.yaml`), creating the folder. `tde setup` with no agent does
the same on first install and leaves an existing file alone, so an update never touches
your config. `mise run install` runs `cargo install` and then `tde setup`.

**Rust from mise needs a global version.** With a mise-managed Rust, mise puts a shim
named `tde` on the PATH, usually ahead of the cargo bin folder. The shim resolves only
where a Rust version is set, so with none set globally, `tde` works inside a project
that pins Rust and fails everywhere else: in agents' hooks and in the multiplexer's
key bindings, with `No version is set for shim: tde`. Set one with
`mise use -g rust@stable`, or put the cargo bin folder ahead of mise's shims.
`tde doctor` checks for this.

With a file already there, `init` refuses unless you say what to do:

| Flag | Effect |
| ---- | ------ |
| `--preserve` | Keep every key `config.yaml` sets (even one equal to its default), add the missing keys at their defaults, and re-render with the doc comments. Reads `config.yaml` alone: values from `config.d/` do not count as set. |
| `--force` | Replace the file with the example. |
| `--yes` | Do not ask before writing. |
| `--dry-run` | Show the diff and stop. Nothing is written, not even the backup. |

`--preserve` and `--force` first save `config.yaml.bak-<UTC time>` beside the file (a
`-1`, `-2` ... is added if that name is taken), show a unified diff, and ask. With no
terminal and no `--yes`, `init` refuses and says so; it never guesses. The write goes
through a temp file and a rename. If the file changed on disk between the read and the
write (you edited it while `init` or `configure` waited for an answer), nothing is
written and it says to run the command again: your edits are never overwritten.

- **A file the loader rejects** (unknown or duplicate keys) is never merged: `init`
  stops, writes nothing, and prints the `file:line:column` errors. `--preserve` also
  checks that the new file loads to the same config as the old one before it writes.
- **A symlink** (a stow package, decision 44) is written through, so the link stays a
  link. `init` says where it points and asks first. With no terminal it refuses unless
  `--yes`, and `tde config example` prints the YAML to put in the target by hand. A link
  to nothing is an error for `init` (and a warning for `tde setup`, which then exits 0 so
  `mise run install` goes on). The backup goes beside the link, not into the dotfiles.
- **A symlinked config folder** (stow folds `~/.config/tde` into one link when nothing
  conflicts) counts the same: `init` says where it resolves, asks, and with no terminal
  refuses unless `--yes`. `tde setup` on a first install there asks too, and with no
  terminal leaves the config unwritten (exit 0) and says so. Here the backup is written to
  `$TDE_STATE_DIR/config-backups/` (default `~/.local/state/tde/config-backups/`), so it
  never lands in the linked tree.
- **`tde setup --home DIR`** (no agent) uses `DIR/.config/tde/config.yaml`, ahead of
  `--config` and `TDE_CONFIG`.

Any config path whose parent folder is a symlink takes the symlink route above, whoever made
the link (on macOS `/tmp` is one). That is only ever safe: `--yes` writes through it.
- **`config.d/`** is never read, written or deleted by `init`.

The modeline at the top of the example points at the schema URL in
`schema/schemastore-entry.json` (a placeholder until the schema has a public home).

## `tde configure`

`tde configure [section]` asks a few questions and fills in `config.yaml`, so a first
install works without reading the rest of this page. With no section it asks every one,
in this order; with one, only that one, as often as you like.

| Section | Asks | Sets |
| ------- | ---- | ---- |
| `multiplexer` (`mux`) | The multiplexer to use outside one; says which of tmux, Rex and zellij are on the PATH | `default_mux` |
| `hosts` | Nothing yet: the form does not ask about hosts. Write them in `hosts:` ([Hosts](#hosts)) | nothing |
| `layout` | How the nav opens (full or condensed); whether `tde layout apply dev` opens the context sidebar; the nav's status line; the preview layout | `nav.start`, `layouts.dev.panes` (only when you change it), `nav.status_line`, `preview.layout` |
| `hooks` (`agent-hooks`) | For each of claude, opencode, pi and hermes: install its status hooks, and in which file? None by default | nothing in `config.yaml`: runs `tde setup <agent>`, after the confirmation |
| `keys` | The preset, the multiplexer prefix, and tde's sub-prefix (the `a` in `a n`, `a a`, `a c`, `a d`) | `keys.preset`, `keys.prefix`, `keys.nav_toggle`, `keys.attention`, `keys.context_toggle`, `keys.dash` |
| `theme` | The icon set; full screen, also every `theme:` color, with a swatch | `icons` (or `icons.set` when `icons` is a map), `theme.<token>` |
| `groups` | New groups, each a name and its directories | appends to `groups` |
| `actions` | Which [presets](actions.md#presets) to add, for the tools on the PATH that `actions:` lacks (none checked by default); whether each takes the key tmux binds the tool to (only when run inside tmux) | appends to `actions` |
| `dispatch` | Nothing yet: filling idle capacity (decision 48) arrives with the dashboard's Dispatch tab | nothing |

### Full screen or a line prompt

![tde configure at 120 columns, on the agent hooks](screenshots/configure-hooks-120.png)

In a terminal of at least 60 columns and 16 rows it opens full screen (the
SurfConfigure board): the sections with their progress on the left (`✓` answered,
`◔` the one shown, `○` not yet), the questions of one in the middle, and on the right a
live preview of the YAML diff the answers would write, with the agent hooks they would
install and any answer that cannot be written. Each section's line in the list sums up
its answers as the board does: `tmux (found)` (the multiplexer, and whether it is on
the PATH), `nav full, ctx on`, `prefix a` (tde's sub-prefix; the multiplexer's prefix
is added only when it is not `C-b`, the preset only when it is not `vi`), and for the
theme the colors the answers need (`terminal colors`; `256 colors` once one is `color16` or
above; `RGB` once one is `#rrggbb`) and the icon set. Hosts and dispatch say
`nothing yet`. Under 120 columns the section list goes: a one-line strip of its marks
(`3/10 layout ✓✓◔○○○○○○○`) heads the questions instead, and under 80 the preview moves
below the questions.

The preview is drafted on a worker, so the form draws and takes keys at once. Until
the draft of the latest answers is in, the preview pane says `⠹ drafting the
preview…` (`drafting the preview again…` over the last draft, after a change).
Answers changed while a draft runs are drafted next, once. A draft that fails says
`✗ the preview could not be drafted: …` in the pane, and the next change drafts
again.

| Keys | |
| ---- | - |
| `j` `k` | the row |
| `g` `G` | the first or last row |
| `h` `l` | the previous or next value (a choice, on or off, a color; `default` unsets a color) |
| `space` | check an agent's hooks or a preset, or the next value |
| `i` `e` | type a value: a key, a color (`color0` to `color255`, `"#rrggbb"`) |
| `a` | add a group: its name, then its directories |
| `x` `d` | remove a group added |
| `⏎` | the next section |
| `b` | back a section; `1` to `9` go to that section, `0` to review and write, `Tab` opens the section list |
| `C-d` `C-u` | scroll the preview |
| `w` `p` `n` | at "review and write": write (and install the hooks), print the YAML, skip |
| `q`, `C-c` | quit: nothing written, nothing installed |
| `?` | these keys |

Every answer is kept until the end, so going back finds it as you left it, and
nothing is written or installed before the last step, which shows the summary and asks
once. `--dry-run` works there too: the last step finishes, prints the diff and the hooks
it would install, and writes nothing.

The line prompt asks the same questions one after another, the theme's colors
excepted: they want to be seen while chosen, so a line prompt says to run
`tde configure theme` full screen, or to set `theme:` in `config.yaml` and check it
with `tde theme --check`. It is used:

- with `--plain`;
- with `--yes`, which is for scripts and asks no confirmation, so it has no review to
  show;
- in a terminal under 60 columns or 16 rows, too small for the form.

With no terminal it asks nothing at all: answers are never read from a pipe, so
`printf 'zellij\n' | tde configure` refuses like any other run without a terminal. Only
`--dry-run` and `--yes` run there, with every question at its current value (see
below).

On the line prompt Enter keeps the answer in brackets (the current value). `q` at a
choice, or Ctrl-D at any question, quits with nothing written.

`tde configure --fake` opens the form on sample data (a first install, tmux, tuicr,
lazygit and `gh dash` on the PATH, tmux keys for tuicr and `gh dash`, the config behind
a stow link) and writes nothing: what the screenshots show.
Only its look comes from your config (`--config` or `TDE_CONFIG`): the theme and icons,
so a theme such as a `bg.focus` fill can be seen on the form.

Not asked yet, and why:

- **Hosts and dispatch**: the form does not ask about hosts (write `hosts:` by hand,
  see [Hosts](#hosts)), and filling idle capacity has no setting until the dashboard's
  Dispatch tab. Both sections say so and set nothing.

How it behaves:

- **It edits, it does not re-render.** It starts from your `config.yaml`, or from what
  `tde config init` writes when there is none, and changes only the lines of the keys
  you answered differently. Your comments, your other keys, their order and the file's
  line endings (LF or CRLF) stay as they were. Comments always survive: a block that a
  new value replaces keeps its comment lines, below the key. Each edit is loaded back
  with the strict loader and must change that key and nothing else; if it would not (a
  value the loader rejects), that one answer is dropped and said so. A key the editor
  cannot reach line by line is refused the same way, never rewritten: a key under a
  flow mapping (`icons: {set: nerd}`), under an anchor, alias or tag (`keys: &k`), a
  flow value written over several lines, or a `key:` with no space after the colon.
  The message names the key to set by hand. A file that does not load is not edited at
  all: fix it first (`tde config check`).
- **A color back at `default` loses its line.** The theme's colors always offer
  `default` first (unset: the default theme applies). Choosing it for a token
  the file sets removes the token's line, with the comment lines directly above it, and
  a `status:` or `theme:` it leaves with no key goes the same way, so the file never
  keeps an empty `theme:`. It is refused, like a set, where the editor cannot reach the
  key line by line.
- **Nothing to change, nothing written.** When every answer keeps the current value
  and no hooks were chosen, it says `nothing to change` and leaves the file alone; it
  does not add the modeline on its own.
- **One confirmation, for everything.** Full screen, that is the last step. On the
  line prompt it shows the diff and lists the agent hooks it would install (agent and
  file), then asks once: `Write <file>?`, `Write <file> and
  install these hooks?`, or `Install these hooks?`. Enter is no, and no writes nothing
  and installs nothing. `--yes` skips the question; `--dry-run` stops after the diff
  and the list. The previous file is saved as `config.yaml.bak-<UTC time>` first, and
  the write goes through a temp file and a rename, as for `init`, refusing if the file
  changed meanwhile. A written file starts with the `# yaml-language-server: $schema=`
  modeline, added if yours has none.
- **No terminal, no questions.** With stdin or stdout not a terminal (`tde configure >
  file`, or answers piped in) it refuses and writes nothing, unless `--dry-run` or
  `--yes` is given; then
  every question keeps the current value, so `--yes` changes nothing you set. That
  includes `default_mux` on a first run: the documented default stays, whatever is on
  the PATH, because nobody was asked. A choice whose current value is not one of its
  options stops the run with an error instead. Agent hooks are never installed, and no
  preset is added, without a terminal: the actions section lists the presets it would
  offer and adds none.
- **A symlink** (stow) is never replaced. It says where the link points, shows the diff,
  then offers `w` write through the link (and install the listed hooks), `p` print the
  YAML (to copy into your dotfiles yourself; no hooks), or `n` skip both. `--yes` writes
  through the link without asking, as `tde config init --yes` does. A link to nothing is
  an error, as for `init`.
- **Only `config.yaml`.** `config.d/` is never read, written or deleted (decision 56). A
  drop-in that sets the same key still wins over what `configure` wrote.
- **Agent hooks go through `tde setup <agent>`**, after the confirmation and the config
  write, for the agents you said yes to. That merges tde's hooks into the agent's config
  and keeps every other tool's; `tde setup <agent> --uninstall` takes them out.

### First install, never on update

`tde setup` with no agent (what `mise run install` runs) is the first-install step. When
it writes a new config and has a terminal, it goes straight on to `tde configure`, every
section. Without a terminal it says to run `tde configure`. When the file already
exists, which is every update, it leaves the file alone and asks nothing.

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
`theme.accent`, ...). A value is `default`, `dim`, `inverse` (for `bg.selected`), one
of the 16 ANSI names, `color0` to `color255` (a slot of the 256-color palette; `color0`
to `color15` are the ANSI colors), or a quoted `"#rrggbb"`. An ANSI color above 15 is a
config error naming the key, never masked into one of the 16.

**Color depth.** 256 colors is the floor: tde draws for no fewer, and the `color0`
to `color15` ANSI colors are slots of that palette, so a theme that names them stays
valid. Truecolor is optional and used when detected, because `COLORTERM` does not
survive SSH, `sudo` or some launchers. The depth changes one thing: a color written
as `"#rrggbb"` (in `theme:` or in an `icons:` color, and Claude's brand color) is sent
as is at truecolor, and as the nearest slot of the 256-color palette (16 to 255: the
6x6x6 cube or the grey ramp, by distance in RGB) at 256. `colorN` and ANSI colors are
the same at both. tde decides once, at start:

- `--colors 256|truecolor` (on `tde portal`, `nav`, `context`, `dash`, `observe` and
  `status`) wins. `--colors 16` is an error: 256 is the minimum.
- Inside tmux (`$TMUX` set) tde asks tmux for `#{client_termfeatures}`: truecolor if
  it lists `RGB`. That also covers SSH into a tmux session. If tmux cannot answer in
  half a second, or no client is attached, it falls back to `COLORTERM`.
  `tde status` without `--follow` never asks tmux (a status bar runs it on every
  refresh) and reads `--colors` and `COLORTERM` only; with `--follow` it asks once.
- Anywhere else, `COLORTERM=truecolor` or `24bit` is truecolor; everything else, any
  `TERM` included, is 256 colors.
- A `TERM` of exactly `screen` or `tmux` draws at 256 colors but warns once on stderr
  before the TUI starts: in tmux, add `set -g default-terminal "tmux-256color"` to
  `tmux.conf`. `tde status` stays quiet, since it runs on a timer.

**Preset.** `theme.preset` decides where the colors you do not set come from. At
truecolor tde ships its own palette, measured to read on a dark and a light
background, so a light terminal or a red/green colour-blind viewer is not left with
whatever the ANSI slots happen to be:

| `theme.preset` | Truecolor, background known | Truecolor, background unknown | 256 colors |
| --- | --- | --- | --- |
| `auto` (default) | tde's palette, dark or light | the terminal's colors | the terminal's colors |
| `tde` | tde's palette | tde's palette, dark | tde's palette at its 256-color fallback slots |
| `terminal` | the terminal's colors | the terminal's colors | the terminal's colors |

The background is `theme.background` (see below). `terminal` is the way out for a
palette that follows wallust or a color scheme: tde draws the ANSI slots, as it did
before the preset. A token set under `theme:` always wins over the preset, and the
rest stay the preset's. `tde theme` names the preset in use and why (`tde (dark):
truecolor`), and lists its values.

| Token | Dark | Light |
| --- | --- | --- |
| `text.body` | `#d4d4dc` | `#26262c` |
| `text.muted` | `#9e9ea8` | `#5c5c66` |
| `text.faint` | `#6c6c78` | `#8a8a96` |
| `status.blocked`, `status.error` | `#ff6b9a` | `#c8144f` |
| `status.done` | `#2fd6b4` | `#007c67` |
| `status.working` | `#f4cf57` | `#8a6100` |
| `status.silent` | `#a89f78` | `#716a55` |
| `status.warn` | `#ff8a3d` | `#b54700` |
| `status.quiet` | `#8a8a96` | `#696972` |
| `border.focus` | `#a8b4ff` | `#4f55c9` |
| `accent` (and `syntax.function`) | `#d39cff` | `#8a3fc4` |
| `mark` | `#79d0ff` | `#0b6fa4` |
| `syntax.keyword` | `#82aaff` | `#2f5fd0` |
| `syntax.string` | `#a6da95` | `#2b7a2b` |
| `syntax.number` | `#f5a97f` | `#a04a00` |
| `syntax.type` | `#7dd3e4` | `#006f87` |

Every foreground color is 4.5:1 or better on `#1e1e2e` (dark) and on white and
Catppuccin Latte `#eff1f5` (light); the light `done`, `silent` and `quiet` are a few
percent darker than the first mock-up for Latte. `done` and `working` stay at least
ΔE 10 apart for a protan or deutan viewer, `mark` is not `working`'s color, and
`blocked` and `done` are ΔE 5.6 apart (dark) or 6.0 (light) for a deutan viewer; the
glyph, the word, bold and the wash say the rest. `tde theme --check` lists the
pairs that are close by design as notes. At 256 colors the same tokens use hand-picked
slots (body 252 or 235, muted 247 or 240, blocked 204 or 161, done 43 or 29, working
221 or 94, accent 183 or 98, border.focus 147 or 62, mark 117 or 25). At truecolor the
selected row is a tint, `bg.selected` `#2e3250` (dark) or `#d5dcf6` (light), and the
focused section a fainter panel, `bg.focus` `#25273a` or `#f2f3f8`, and what needs you
(blocked or in error) a rose wash, `bg.attention` `#3b2233` or `#fbe3ea`; at 256 colors
the selected row stays a reverse-video fill of the body text and there is no panel and
no wash.
Claude's brand color stays on its glyph.

**Text color and the background.** Body text is `text.body`, an explicit color, not
the terminal's default foreground: tmux's inactive `window-style` (a dim `fg=` for
unfocused panes) remaps only the default foreground, so text in a color of its own
stays as it is when a tde pane loses focus. Every token set to `default` or `dim` as a
foreground is drawn in `text.body` too (`dim` with the dim attribute once, never
dimmed again by tmux). The default depends on the background, `theme.background`:

| `theme.background` | `text.body` | `text.muted` |
| --- | --- | --- |
| dark | `color252` (`#d0d0d0`) | `color247` |
| light | `color235` (`#262626`) | `color240` |
| unknown, outside tmux | `default` (the terminal's own) | `color247` |

`auto` (the default) reads `COLORFGBG` (rxvt, Konsole and iTerm2 set it; the last
field is the background's ANSI index). Inside tmux an unknown background is taken as
dark, as tmux itself treats one. That is a guess, and on a light terminal it is wrong:
the text is near-white on white. `tde theme --check` says so (`background dark,
assumed`). **On a light terminal inside tmux that sets no `COLORFGBG`, set
`theme.background: light`.** tmux's `#{client_theme}` is not used: it has been seen to
report `light` for a dark terminal. Outside tmux nothing remaps the default foreground,
so an unknown background keeps the terminal's own. Or set `text.body: default` to keep
the terminal's own foreground everywhere (tmux then greys unfocused tde panes again).

```yaml
theme:
  background: light      # auto (default), dark or light
  preset: auto           # auto (default), tde or terminal
  text:
    body: color235       # or "#rrggbb", or default for the terminal's own
```

Separately, `ui.undim_sidebars` (default `true`) keeps the context sidebar and the
status bar at full color when unfocused, the other panes keeping your focus dimming:
see [layouts.md](layouts.md#unfocused-panes).

- `status.silent` (default: `color136`, a dim yellow) is a working agent tde has
  heard nothing from (see Silent agents below). Working is yellow; silent is the same
  hue, dimmer. It was `status.stalled` before, which still loads. A dim yellow is
  outside the 16 ANSI colors, so it is a 256-color slot. Silent also has its own
  glyph and the word `silent`, so color is never the only cue; the palette's ANSI 7
  and 8 are never assumed to be grey.
- `status.warn` (default: `color208`, orange) is the tone of a real warning, not of a
  state: a quota getting close (75 to 89%, on the status line, the dashboard and the
  nav bar) and a refused key. It stays orange whatever `status.silent` is. Set it
  apart from `status.silent`, which is only the silent agent state.
- `text.muted` (default: `color247`, the grey `#9e9e9e`) is secondary text: paths,
  ages, labels such as `follows focus` and `from branch`, key hints. It carries
  information, so it is held to 4.5:1, not the 3:1 for decoration. On the default
  dark background it measures **6.1:1** (Catppuccin Mocha's `#1e1e2e`, the
  screenshots' theme) and 7.8:1 on xterm's black. It used to be `dim`, which measured
  3.9:1 on that background. Its RGB is fixed, so it is 2.7:1 on white: with
  `theme.background: light` (or a light background detected) the default is
  `color240` (7.1:1 on white) instead. A value you set wins.
- `text.faint` is decoration only, never information: frames, rules and the `·` and `│`
  between fields. It is one step under `text.muted`, so a frame does not weigh as much
  as the paths and ages beside it. It is a part of the UI, so it is held to 3:1, not the
  4.5:1 of text. In tde's palette it is `#6c6c78` (3.2:1 on the dark background) or
  `#8a8a96` (3.4:1 on the light one). At 256 colors it is the `text.muted` slot, as is
  any palette that is not tde's. Set `text.muted` alone and `text.faint` follows it, so
  a grey you raised for contrast raises the frames too; set `text.faint` to split them.
- `status.quiet` defaults to `dim`: `text.body` with the dim attribute (SGR 2). It needs no palette slot, so it stays readable on a palette that
  shifts ANSI 7 and 8 (some invert them), and the cached and quiet rows it colors
  say their state in a word as well.
- `bg.selected` (default: the preset's tint at truecolor, else `inverse`) is the
  selected row's fill, also used by the current button of a
  sheet and the armed chip of the dashboard. One style everywhere: the portal's and
  history's rows, the actions sheet, the nav's rows and the dashboard's focused
  card are on it, with `▌` in `accent` at the left edge. On the tint the row keeps
  its own colors (state words and glyphs, muted text, the accent bar), bold, instead
  of one `text.selected`; a sheet's other buttons are the faint `bg.focus` panel.
  The tint reads like this on the dark `#1e1e2e` terminal: every state color 4.5:1
  or better. On the light tint the state colors are 3.8 to 4.8:1 (Latte `#eff1f5`
  with a visible tint cannot hold 4.5:1 for all of them), so `tde theme --check`
  measures them there at 3:1, the floor for glyphs; the word says the state too.
  `inverse` is the default at 256 colors, and what a `bg.selected` you set that is
  not `#rrggbb` draws. `inverse` is reverse video: the fill is the
  terminal's foreground and the text on it is the terminal's background, the
  palette's own main pair, so it reads in every palette without tde knowing one RGB
  value. A palette color as the fill cannot promise that: the default foreground
  nearly vanishes on a pastel blue (most modern dark themes), the background on
  xterm's dark blue. Set a color to get a colored fill.
- `text.selected` (default: `default`) is every text on an `inverse` or a palette
  fill you set (on the preset's tint text keeps its own colors, see above): muted text,
  status words and glyphs, match highlights, the selection bar. No palette color is
  drawn on the fill (a red `blocked` on blue nearly vanished) and nothing there is
  dim. The state glyph is the exception: on the selected row it is a chip of its own
  state color (reverse video of that color), so a blocked row still reads as blocked. On the `inverse` fill `default`
  means the terminal's background. With a colored `bg.selected`, pick a
  `text.selected` that reads on it; tde never assumes ANSI 7 is grey.
- `border.focus` (default: blue) marks the focused section where a surface has more
  than one to move between: the dashboard's cards and its "needs a decision" column,
  and `tde configure`'s section list and questions. The focused section's frame and
  title are drawn in it, the title bold; the other frames are `text.faint`. The
  focused dashboard card used to be framed in `accent`: it is `border.focus` now,
  like every other focused section. The date picker's sections share their edges,
  so there it colors a name, not a frame: `Date` (the input), `Presets` and `Month`
  sit in the edge above each section, the focused one in `border.focus`, bold, with
  a `▌` in it down the section's left column, and every edge stays muted (Tab moves
  the focus). The dashboard below 120 columns marks the focused section's heading
  the same way. The configure preview is never
  focused. It also colors the portal's rule under its tabs and the `NORMAL` badge, which every surface
  draws in it (`NOR` in the nav, the dashboard, the sidebar, the key menu, the configure form and the
  picker). `INSERT`, `VISUAL` and `ACTIONS` are the `accent`; a confirm (`KILL?`, `CLOSE?`) is `status.error`.
- `bg.focus` (default: the preset's panel at truecolor, else `default`, no fill) is the background of the focused section,
  inside its frame (never the frame itself). A 256-color slot (`color236`) or an RGB
  color is drawn as set. No fill is right for a light or a dark palette; on a dark
  palette, `color236` or `"#1e2030"` gives the focused section a faint panel. The selected row keeps its
  own `bg.selected` on top of it, and text keeps its colors. `tde theme --check`
  warns when `bg.focus` is close to `bg.selected` (the selected row would not stand
  out in the focused section) and fails when text or `text.muted` does not read on
  it; it skips those checks, and says so, when this terminal draws no fill for
  `bg.focus`. `tde configure theme` shows a focused and an unfocused frame in its
  swatch.
- `bg.attention` (default: the preset's wash at truecolor, else `default`, no fill) is the
  background under a row or card that needs you: a blocked or errored agent or work item
  in the portal, the nav and the dashboard, each entry of the dashboard's decision
  column, and the destructive button of a kill or overwrite confirm. It adds a cue that does not depend on hue, for the viewer who cannot tell
  `blocked` from `done` by color. The word and the glyph still say the state. Under the
  cursor, and on the dashboard's focused card, the selected row's fill replaces the wash,
  and the row keeps `▌` and bold. A 256-color slot or an RGB color is drawn as set.
  `tde theme --check` fails when `text.body`, `text.muted`, `accent`, `status.blocked` or
  `status.error` does not reach 4.5:1 on it, and holds the other state colors to the 3:1
  of glyphs (light `done` is 4.2:1 on the wash); the preset's wash is close to
  `bg.selected` and `bg.focus` on purpose, and those pairs are notes.
- `selection` (default: foreground, bold) is the `●` on rows in the selection. Selected
  rows also draw their name bold and underlined, so the mark never depends on telling
  two palette colors apart. A row that is both the cursor's and selected keeps `▌` and
  shows `●` beside the mark.

- `mark` (default: yellow, bold) is a bookmark's mark letter, drawn bare (`b`, not `'b`)
  in the bookmarks pane, and on bookmarked rows only while the pane is not beside them.
- `syntax.*` color code in previews: inline code and **strong** text in History's
  messages, and a project's README in the portal: Markdown
  headings (the accent, bold), list markers, inline code and fenced blocks, each block
  by its info string (`rust`, `sh`, `py`, `ts`, `go`, `c`, `lua`, `sql`, `toml`,
  `yaml`, `json` and their usual aliases). `syntax.comment` (default: the
  muted grey, `color247`, or `color240` on a light background), `syntax.keyword` (blue),
  `syntax.string` (green; inline code too), `syntax.number` (cyan; constants such
  as `true` and `None` too), `syntax.function` (magenta) and `syntax.type` (cyan).
  Yellow (working, dirty) and the accent's magenta on a heading are left to what
  they mean elsewhere. The ANSI defaults are the palette's own, so they follow a
  light or dark scheme; the comment grey is fixed RGB and follows
  `text.muted`: `color240` when the background is light (`theme.background`). Set a
  token to `default` to draw that kind as plain text. A language tde does not know,
  input over 64 KiB or with a NUL byte stays plain. Strings and comments end with their
  line (a block comment excepted), so a docstring is colored line by line. The highlighter is tde's own
  small lexer, not a parser: it colors a README on the preview worker and only the
  lines shown, and leaves what it does not recognise plain; History's few message
  lines are colored as they are drawn. A pane's screen (the nav's float, a session
  or agent preview) is drawn in the colors the program in it chose, so it is not
  highlighted again. The float's header, the agent's last message, is plain for now.

`tde theme --check` lints the colors the terminal will actually show. The palette is,
in order: `--palette`, `theme.palette`, a wallust palette found in
`$XDG_CACHE_HOME/wallust/` (`colors.json`, else the newest `*.json` there that
parses), else a stand-in: xterm's colors on the background drawn for (black text on
white for a light one), named as a stand-in in the output. Either JSON shape works: wallust's (`special` and `colors`) or
the flat one (`background`, `foreground`, `color0` to `color15`). The output names the
file. It lints the defaults for the background the surfaces draw for, found as they
find it (`theme.background`, else `COLORFGBG`, else dark inside tmux), and prints which
and why. On the tmux guess that is one warning line that names the fix:
`background dark, assumed (inside tmux, no COLORFGBG); on a light terminal set
theme.background: light`. With a real palette it also warns when the palette's own
background (light when it is lighter than mid grey) is not the one drawn for. With no
background known (outside tmux, nothing says), it lints the defaults for the palette's
background.

It also says which color depth the surfaces draw at and why (`colors truecolor (tmux
reports RGB for this client)`, from `--colors`, tmux's `RGB` feature for the client,
`COLORTERM`, or the 256-color floor) and measures contrast on the colors as drawn at
that depth. On a 256-color terminal it warns about each tint (`bg.selected`,
`bg.focus`, `bg.attention`) set as `#rrggbb`, naming the slot it becomes and how far
that is from what you set (`bg.selected is #2e3250, but this terminal draws 256
colors: it becomes color237 (#3a3a3a), 5.7 away; a tint this faint may shift or fold
into the background`): a tint a few percent off the background has little room in the
cube and gray ramp. `tde theme` (no `--check`) prints the same depth line, and beside
each `#rrggbb` token at truecolor the slot a 256-color terminal would use
(`bg.selected  #2e3250  #2e3250 → color237`). The theme swatch in `tde configure`
shows the depth in its header and, at truecolor, where the three tints land at 256.

**Only a color you set fails the check.** A finding made only of tde's own defaults
is a warning: tde's text, muted grey and dim on the wrong palette, `text.selected` on
`bg.selected`, and so on. `default` and `dim` are drawn in `text.body`, so once you
set `text.body` they count as yours. It checks
`text.body` (when it is a color, 4.5:1), `text.muted` and `status.quiet` on the terminal
background: a color
needs 4.5:1, `dim` 3:1. `text.faint`, which is decoration, needs 3:1 on it. Every color that carries a state, the accent or a mark
(`status.*`, `accent`, `mark`, ANSI and `default` ones included) is measured on the
background too: the words and letters they color need 4.5:1, and `border.focus`, a
line, needs 3:1. A palette's own green, yellow or blue can fail on its own
background, so tde's default `status.working` (ANSI yellow) is 2.3:1 on Catppuccin
Latte and 1.7:1 on the xterm stand-in on white. Those are **warnings** while the color
is tde's default, and failures once you set it. A `syntax.*` token set to a 256-color
slot (the comment grey) needs 3:1: its RGB is fixed, so it is measured on any palette.
The default silent dim yellow is 3.4:1 on white, and the orange warn about 2.3:1, so
on a light palette tde's own defaults for `status.silent` and `status.warn` are
warnings that do not fail the check. Set them to something darker, for example
`color130` for silent and `color166` for warn.
Dim is modelled as the foreground blended halfway to the background, an estimate
because terminals render dim differently, and the report says so. It checks the
selection pair, `text.selected` on `bg.selected`, at 4.5:1: that covers every muted
and status text on the selected row, since they are all drawn in `text.selected` there
(a dim `text.selected` is drawn at full foreground on the fill; on `inverse` the pair
is the terminal's foreground and background). It also checks that `bg.selected` stands
out from the terminal background, and warns when `selection` and `accent`, `mark` and
`working`, `accent` and `border.focus`, or two status colors (`blocked` and `error`
excepted), resolve to nearly the same color. "Nearly" is perceptual: OKLab distance
(ΔE × 100, black to white is 100) under 10, not a gap in RGB. The five states
(`blocked`, `done`, `working`, `silent`, `warn`) are also compared as a viewer with
protan or deutan vision sees them (Machado 2009, severity 1.0): on Catppuccin Mocha
`done` and `working` are ΔE 2.9 apart under protan and 6.6 under deutan, and the check
says so. A color you give an icon (`icons.kinds`, `icons.programs`) or Claude's brand
color is held against the state colors the same way: an icon in `working`'s yellow
reads as `working`.
`status.idle` and `status.quiet` left at tde's defaults are the body text and its dim,
told apart by the dim attribute on purpose: that pair is a `note`, not a warning.

## Keys

`keys.preset` picks `vi` (the default) or `fzf`. Run `tde keys` for every action with
the keys bound to it.

Every surface follows vim for the keys they share. `]` and `[` are only prefixes,
never a key alone: what follows says what to step to.

| Keys | Portal | Dashboard | Nav | Context sidebar |
| --- | --- | --- | --- | --- |
| `gt` `gT` | next, previous tab | next, previous tab | none (`L` cycles lenses) | next, previous tab; `{n}gt` tab `n`, `{n}gT` back `n` |
| `]a` `[a` | next, previous that needs you or wants a look | next, previous decision | next, previous that needs you or wants a look | |
| `gg` `G` | first, last row | | `g` `G`: first, last row | `gg`: top |
| `j` `k` | down, up | down, up | down, up | scroll |
| capitals `S A P B H *` | that tab | | | |
| `:` `/` `?` | command, search, keys | | command, filter, keys | |

The fzf preset adds fzf's `C-` keys in insert mode only, where letters type: `C-]` the
next tab, `C-s` Sessions, `C-g` Agents, `C-x` Projects, `C-o` Bookmarks, `C-r`
History, `C-a` All. Normal mode keeps vim's. A `]` or `[` followed by a key that
starts nothing says what it starts (`]a next agent that needs you`).

Tabs are vim's `gt` and `gT` on every surface. vim's count (`3gt`, the third tab) works
only in the context sidebar: in the portal, the dashboard and the nav a digit answers
an agent's prompt, so a count would answer before `gt` arrived. The portal has a key
per tab instead (below).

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

`C-/` (`tde:preview`) shows or hides the preview, in insert, normal and History
alike, in both presets (fzf's own key for it). A terminal sends `C-/` and `C-_` as the
same byte, so either spelling binds it. It is a key inside the portal, so it is in
`tde keys` and the `?` menu but not in `tde keys export`, which prints only the
multiplexer bindings that open the portal. Rebind it like any other action:

```yaml
keys:
  normal:
    p: tde:preview
```

Send to agent has no key of its own: it is `a` in the actions menu, so **`a a`** from
normal mode is one chord (open the menu, then send). The `?` list shows it as `a a`
beside the action, and the actions menu says so under its items.

Rename is **`R`** in the portal (and `r` in the actions menu) and in the nav ([nav.md](nav.md#renaming)). Plain `r` replies
wherever an agent's card is open (below): one letter, one meaning on every surface.

No preset binds `C-h`, `C-j`, `C-k` or `C-l` (decision 57). Navigator plugins such as
vim-tmux-navigator bind them in the multiplexer's root table and pass them only to
vim, so tde never receives them.

### Your actions' keys

`keys:` binds your [actions](actions.md#keys) too, one map per scope. This extends
the maps above rather than adding a second meaning to `keys:`: `keys.normal` (the
portal) and `keys.nav` take one of your actions by its bare name beside tde's
`tde:` and `nav:` names, and three maps are new.

| Map | Scope | The key works |
| --- | --- | --- |
| `keys.global` | `global` | after `prefix a x`, from any pane |
| `keys.root` | `root` | with no prefix, from any pane |
| `keys.normal` | `portal` | in the portal, normal mode |
| `keys.nav` | `nav` | in the nav |
| `keys.context` | `context` | in the context sidebar |

`keys.dash` already names the dashboard's key, so there is no dashboard scope.
A key under `keys:` replaces tde's on that key, as these maps always have; a `bind:`
on an action needs `override: true` for that, and for `C-h` `C-j` `C-k` `C-l`
outside `global`. `keys.normal` and `keys.nav` refuse one of your actions on a
digit, which answers a blocked agent's card; a built-in on a digit (`"1": tde:down`)
still loads. An unknown action name, and a key a surface refuses, is an error
with its line and column when the config loads.

### Answering a blocked agent

On a blocked agent's row (or a session row carrying one), the preview shows its
card: the question, and the numbered choices read off the agent's screen. On the
phone the card is inline under the row. In normal mode (`esc` first, since in search
a digit is typed):

| Key | Does |
|---|---|
| `1`-`9` | answer that choice: the digit alone, with no Enter |
| `r` | a one-line reply, sent with Enter on `⏎` and never before. Only on a question whose screen shows no numbered menu: a line and Enter into a menu would pick an answer, so a permission card takes digits only. Rename is `R`, and `r` in the actions menu (`a`) |
| `esc`, `C-c` | cancel the reply, a choice waiting for its second press, or an answer being checked. With nothing to cancel they do what they always do |
| `⏎` | jump to the agent's pane |

These keys come before the keymap on a blocked row: a binding of your own on `r` or
a digit applies on every other row.

A choice that is anything but a plain yes or no (`Always`, for the session, for the
project, all edits) takes a second press of the same digit, after the key has been
quiet for three quarters of a second: a press within that of the last one is a repeat,
starts the wait again and never confirms, so a held key never sends. It shows in place
as `2 Always · press again`, and waits ten seconds. A new question disarms it. When the
agent's screen could not be read, the card says to answer in the pane: it takes neither
a digit nor a reply until a read says whether it shows a menu. Right before sending, tde reads
the agent's state again from the status log, past every cache, and sends nothing
unless it is still blocked on the same message, asked at the same time. The card then
shows what it asks now, marked `new`. A paste is never read as keys. Digits and
replies work in tmux and Rex. In zellij the card says to answer in the pane, and a
reply is not supported yet. The nav (`tde nav`) shares this card and its rules.

### The attention cycle

`]a` and `[a` step through everything that needs you, like vim's quickfix list: blocked
first, then error, and done-but-not-seen (the one definition of "needs you"), across every host, in the portal and
the nav. Inside a list the order is by host and name, never by age, so a row does not
move because a clock ticked, and the walk keeps the order it started with while you go
round. Each stop shows the inline answer: a blocked agent's card is the shared one
above, so digits and `r` answer it, and after an answer goes out the cursor moves to the
next item. The answered agent is not waiting again until it asks something else. `]` and
`[` alone do nothing until the next key: `]a` and `[a` step the agents. In search (insert mode) they are typed. The mode line pins `]a → name`, the next stop, and
shortens it to `]a next` at 80 columns and under. A step past the end says `wrapped to`
before the place. The walk keeps the order it started with, so an agent that starts
waiting partway round is visited last and its number can come out of order (`3 of 3
need you`, `1 of 1 to look at`, then `2 of 3 need you`). In the nav a filter does not hide what needs you: landing on a stop clears it. Rebind with `tde:attention-next` and
`tde:attention-prev` under `keys.normal`, or `nav:attention-next` and
`nav:attention-prev` under `keys.nav`.

`tde portal --attention` opens on the first item that needs you, in normal mode, with
the walk started. `tde keys export` prints `prefix a a` for it (`keys.attention`,
default `a a`), sharing the `a` key table with the nav toggle `prefix a n`, in both tmux
and Rex. It is a suggestion: tde never writes your bind files.

### The sub-prefix: `prefix a`

Every tde key from a pane sits behind one sub-prefix, `prefix a` (the first key of
`keys.nav_toggle`), so the bare prefix letters stay with tmux and Rex. After it:

| Key | Opens |
| --- | --- |
| `p` | the portal (`tde portal`) |
| `'` | a mark: then its letter (`tde jump <letter>`) |
| `:` | the command line (`tde cmd --open`) |
| `n` | the nav, shown or hidden (`keys.nav_toggle`) |
| `c` | the context sidebar (`keys.context_toggle`) |
| `d` | the dashboard (`keys.dash`) |
| `o` | observe a service: asks which, then `tde observe` ([observe.md](observe.md#from-a-pane-prefix-a-o)) |
| `x` | then an action's `key`: `tde run <name>` on the pane ([actions.md](actions.md)); shown once an action has a `key`. In tmux the which-key opens again, listing them |
| `!` | the suggested action, on its own row (`tde run --suggested`, [actions.md](actions.md#suggestions-on-and-auto)) |
| `a` | the next item that needs you (`keys.attention`) |
| `b` | back to the nav after a go (`tde nav --back`) |
| `?` | every key, searchable ([the key menu](#the-key-menu-tde-keys---menu), `tde keys --menu`) |

In tmux, `prefix a` opens tde's own which-key along the bottom
(`tde keys --which-key`): it lists the keys above, waits for one, and the bind line
replays it in the `tde-nav` table, so typing `prefix a n` without looking works the
same. `Esc` cancels. Every key the export binds in the `tde-nav` table, the
configured ones included, is one the which-key lists and replays. If
`tde keys --which-key` fails (a config error, say), the strip stays open with the
error until you press `Esc`.

The which-key hands the key back through a tmux user option,
`@tde-key-<client pid>`: tmux has no per-client options, so the bind line names
one per client, and unsets it before and after the replay. Two clients pressing
`prefix a` at the same time each read their own.

This needs **tmux 3.4 or later**: `send-keys -K`, which replays the key through
the key table, arrived in 3.4 (`display-popup -B` in 3.3); verified with tmux 3.8.
On an older tmux, change the `prefix a` line to `bind-key a switch-client -T tde-nav`:
the keys after it still work, without the which-key.

In Rex a key that starts a sequence cannot also run an action, so Rex
gets the sequences (`ctrl+b>a>p`, `ctrl+b>a>'>x` ...) and no which-key of tde's.
`prefix a ?` runs the action `tde_keys`, which tde does not define. The export prints
it as a comment after the bind; this is all your `keys.lua` needs:

```lua
rex.action({
  name = "tde_keys",
  title = "tde: every key",
  run = function(ctx)
    rex.session.new_layer({
      bounds = { 0.1, 0.15, 0.8, 0.7 },
      focus = true,
      layout = { block = {
        flavor = "com.superlogical.terminal.shell",
        label = "tde · keys",
        options = { command = { "tde", "keys", "--menu" } },
      } },
    })
  end,
})
```

`prefix a o` runs the action `tde_observe` the same way, printed after its bind: the
same float, `label = "tde · observe"`, running `{ "tde", "observe" }`. `prefix a !`
runs `tde_suggested`: the same float, `label = "tde · suggested"`, running
`{ "tde", "run", "--suggested", "--here" }`.

`p`, `'`, `:`, `o`, `x`, `!` and `?` are the sub-prefix's own: a two-key `keys.attention`,
`keys.dash` or `keys.context_toggle` that starts with the sub-prefix may not use them.

**Upgrading: `x` is new.** It is reserved for [actions](actions.md) whether or not
you declare any. If your `keys.attention`, `keys.dash` or `keys.context_toggle` is
`a x`, move it to another key: until you do, `tde keys export` (and so the
binds it writes) fails with `keys.…: a x is the sub-prefix's actions key`.
With a one-key `keys.nav_toggle` there is no sub-prefix and no which-key. The bare
`prefix C-s`, `prefix '` and `prefix :` binds stay as they were.

### The key menu: `tde keys --menu`

`prefix a ?` opens every key in one searchable list, grouped **TDE** and the current
multiplexer, **tmux** or **Rex** (in tmux a popup, 80% x 70%, the whole window below
60 columns; in Rex the float your `tde_keys` action opens). `:keys` in `tde cmd` opens it in the same place
(`tde keys --menu --float`); a line run from a shell (`tde cmd ':keys'`) prints the
`tde keys` list instead. Run `tde keys --menu` from a shell to open it there.

- **TDE**: the keys after `prefix a`, the portal's keys (the actions menu's chords,
  `a a`, included) and the nav's, with each action's name on the right.
- **tmux** or **Rex**: only the multiplexer tde runs in, or outside one the config's
  `default_mux` (zellij and `none` list tde's keys alone). Its root and prefix tables
  (`tmux list-keys`, `rex keymap`), so a plugin's binds are there. A tmux key reads as its
  note (`tmux list-keys -N`, which `bind-key -N` sets: `prefix % Split window
  horizontally`) with the command on the right; a key with no note, and every Rex
  key, reads as its command. Outside the multiplexer, the bind file
  `tde keys --check` reads (`keys.tmux`, `keys.rex`), tmux's defaults included, and
  the group line says `view only, not in tmux` (or Rex). A group with neither says
  so.

The menu draws at once with the TDE group. The running multiplexer's keys are read on
a worker: until they arrive its group shows `⠹ reading tmux list-keys…` in its place
and a spinner beside the count on the search line, and what you type meanwhile stays.
When they arrive they take that place: the rows above do not move and the cursor
stays on its key (the next key you type orders the groups afresh).
A read that fails, or takes more than five seconds, says why on the group line
(`not read: …`). In Rex, `Enter` on a `prefix a` key needs those keys: chosen before
they arrive it says so and runs nothing.

Type to filter: every word must match the keys, the command or the description. The
search is smart case, as in vim and fzf: `a` matches `a` and `A`, while `A` finds only
the capital, and a query that is one key (`A`, `C-s`, `]`) lists the entries bound to
that key first. When no entry holds every word, the closest fuzzy matches are listed
instead. The portal's `?` menu filters the same way.

`Enter` runs the key: in tmux the menu leaves the commands that replay it (the key,
typed again in its table) in `@tde-key-<client pid>`, as the which-key does, and the
bind line runs them once the popup has closed, so `prefix a p` opens the portal and
`prefix %` splits the pane you came from. In Rex the menu first minimizes its own
floating layer (`session.set_layer_state`), so focus goes back to the pane below and
the binding acts there. Opened from a shell rather than a popup or float, the
multiplexer runs the binding when the menu closes. Keys that live
inside the portal or the nav cannot run from here: `Enter` says what they do and
where. A tmux or Rex key read from a bind file does not run either: the file may not
be what is loaded. Outside a multiplexer the whole menu is view only: `Enter` on any
key says `not inside tmux or Rex`. `C-y` copies the binding with OSC 52: for tmux a line `.tmux.conf` takes back as it
is (`bind-key -r -T prefix Up select-pane -U`, `bind-key -T prefix "\;" last-pane`:
the table and `-r` kept, a key tmux reads as syntax quoted), for Rex the keys and the
action. The footer then says `copied the binding of <keys>`, as the portal says its
copies: tde cannot see whether the terminal took the sequence (tmux needs
`set-clipboard on`). `Esc` goes to normal mode
(`j` `k` `g` `G` move, `/` types again, `q` or `Esc` closes); with nothing typed it
closes at once. Below 60 columns the command column and the group notes go.

Off a terminal (piped, say), `tde keys --menu` prints the `tde keys` list instead.

### The dashboard key

`tde keys export` prints `prefix a d` for the [dashboard](dash.md) (`keys.dash`,
default `a d`). In tmux it opens `tde dash --client '#{client_name}'` in a popup the size the portal's float
gets (80% x 70%), and `tde dash --full`, the phone layout, over the whole window below
60 columns. In Rex it binds the action `tde_dash`, which your `keys.lua` defines beside
`tde_portal`. It shares the `a` key table with `prefix a n` and `prefix a a`: in tmux
that is one bind of `a` and a `d` in its `tde-nav` table. `keys.dash` takes one entry
of one or two keys after the prefix; `[]` prints no dashboard lines. A key another tde
bind starts with, or the nav toggle's or the attention key's own keys, is refused, and
`tde keys --check` reports a bind of yours on the same keys.

### The sidebar key

`tde keys export` prints `prefix a c` to show or hide the [context sidebar](context.md)
(`keys.context_toggle`, default `a c`): it runs `tde context --toggle`, which opens
the sidebar 42 columns wide on the right of the window, or closes it. In Rex it binds
the action `tde_context`. It shares the `a` key table with the other `prefix a` keys:
in tmux a `c` in the `tde-nav` table. One entry of one or two keys; `[]` prints no
sidebar lines. A key another tde bind starts with, the keys of the nav toggle, the
attention key or the dashboard key, or the nav's `prefix a b` (`tde nav --back`), is
refused. It opens without moving focus, so the sidebar shows the pane you were in.

### Silent agents

A working agent with no output and no tool event for `status.silent_after` (default
`20m`; `1h30m` works too, `1m30s` for ninety seconds; largest unit first) is silent:
`◌ silent` in `status.silent`, a dim yellow. Silent is an unknown, not a warning: tde
has heard nothing, which is all it knows (a 25 minute build in one tool call looks the
same), so it is not counted as needing you or wanting a look and is not a stop of the
attention cycle. Its row shows how long it has been silent, and the row under the cursor
is one line of what to act on: `◌ pi · no output 25m · ⏎ jump` in the portal. In the nav
the agent's row already says the program and the age, so the line under it says only `no output ·
⏎ jump`. A command reported by the shell hooks (`tde shell init`) never goes
silent: they say when it starts and ends and nothing between, so a TUI or an `ssh` left
open is working for as long as it runs.

The old names still load: `status.stalled_after` is read as `status.silent_after`, and
`theme.status.stalled` as `theme.status.silent`. The state is written `silent` in
snapshots and IPC messages (it was `stalled`; either is read).

"Needs you" has one meaning everywhere: waiting on you (blocked) or in error, what
only you can move on. `? N need you` in the nav, the portal's header and the status
line are the same number. An agent done and not seen wants a look but waits on no
one: the nav's footer counts it beside the number where it has room (`? 2 need you ·
3 done`, or `? 2 ✓3` when narrow), and the dashboard's summary has a column for it, and
one for silent agents. The `]a` cycle walks what needs you first, then what wants a
look, and says where it is within its group (`2 of 3 need you · web`, `1 of 1 to look
at · api-docs-sync`). An agent you answered stops counting at once and its row says
`checking`, then `sent`.

"Done and not seen" ends when you focus the agent's pane, which needs tde's tmux
focus hook: `tde shell init tmux` prints it, to source from your tmux.conf.

Every tool call is a heartbeat. **Existing installs must run `tde setup claude` again**
(and `tde setup opencode`, `tde setup pi`, `tde setup hermes` for those agents): without
the new hook a long turn of tool calls looks silent and shows as silent after 20
minutes. Claude Code gets a `PreToolUse` hook on every tool that tde reads nothing from
(it records only that a tool ran, never its input or output); opencode forwards a
throttled, payload-free message-part event, pi its tool calls and Hermes `pre_tool_call`.
`tde setup <agent> --status` lists a hook that is missing.

The hooks run the tde that ran `tde setup`, by its full path: an agent runs hooks with
the PATH it was started with (a login shell, an app, a service), which may not have
tde on it. `--status` prints that path and fails when the file is gone (tde moved, or
was reinstalled elsewhere): run `tde setup <agent>` again. `--bin <cmd>` writes another
command, such as plain `tde` to look it up on the agent's PATH. Looking at a result
(`Viewed`) is not output and does not reset the clock. The status machine decides it from the
hook event log (one place, with done-unseen), so the nav, the portal and the context
sidebar agree. A silent agent that moves again is working again. Idle agents still go
quiet after 15 minutes; a working one never does, it goes silent instead.

### The client a surface follows

A surface acts for the client that opened it: a switch from the portal, the dashboard
or the nav moves that client, not whichever one tmux would pick. The binds `tde keys
export tmux` prints pass it: the portal and dashboard popups run through `run-shell -C`,
which puts `#{client_name}` into their command as `--client` (tmux expands no format in
a popup's own command), and the nav's binds pass `--client '#{client_name}'`. In Rex,
pass `ctx.client_id` from each action that runs a tde surface (`tde_portal`,
`tde_dash`, `tde_nav`, `tde_context`): `tde portal --float --client ` .. `ctx.client_id`.
In a popup, a surface takes focus from its client too: which session it is on, and
the pane it shows. A surface started without `--client` in a popup or `run-shell` acts for
the client tmux names there, or the most recently active one of its own session; never
for tde's control client. When it picks among several clients it says so, as
`tde: acting for <client>, the most recently active of <N> clients`, on that client's
status line and in tmux's message log (`show-messages`). Pass `--client` to choose.

### The session picker

The daemon follows tmux through a control client in a session of tde's own, `_tde`
([daemon.md](daemon.md#tmux-one-control-client-per-server-in-_tde)). Every tde surface
hides it; tmux's own picker does not. `tde keys export tmux` therefore also prints

```tmux
bind-key s choose-tree -Zs -f '#{?@tde-control,0,1}'
```

tmux's default `prefix s` with a filter that leaves out sessions marked `@tde-control`
(it is left out when the export binds `prefix s` itself). Other pickers take the same
filter: `tmux list-sessions -f '#{?@tde-control,0,1}'` for a sesh or sessionizer script.

### Collisions

`tde keys --check` lists tde keys that the multiplexer takes first. It checks three
things:

- **tde's own keys** (the portal and nav keymap) against the multiplexer's prefix and
  the keys it binds with no prefix (its root table);
- **your actions' keys** ([actions.md](actions.md#keys)): a `keys.root` key the
  root table holds, and a key of yours in the portal, the nav or the sidebar that
  the prefix or the root table takes first;
- **the keys `tde keys export` binds after the prefix** (`keys.launch`, the views'
  keys, `keys.jump`, `keys.nav_toggle`, `keys.attention`, `keys.dash`,
  `keys.context_toggle`, and `prefix :`
  for the [command line](command-line.md), with `prefix M-:` for tmux's own prompt) against
  what the prefix table already holds. tmux's prompt on `:` is not a collision: the
  export moves it to `prefix M-:`. Any other binding on either key is.

It reads:

- the bind files named by `keys.tmux` and `keys.rex` (or `--tmux`, `--rex`). For tmux
  the prefix table is tmux's built-in defaults (from tmux 3.8) with the file's `bind`
  and `unbind` lines applied in order; for Rex it is the file's sequences
  (`ctrl+b>c`). Rex clients ship default shortcuts of their own that neither the
  file nor `rex keymap` shows, so those are not checked.
- for tmux, the files the rc file reads with `source-file [-q] <path>`, in place.
  `~` and `$HOME` are your home directory, except inside single quotes, where tmux
  takes them as written and so does tde. A glob in the file name (`conf.d/*.conf`) is
  expanded. A relative path is resolved from the directory of the file that sources
  it. That is tde's best guess: tmux itself resolves it from its working directory,
  so the two can differ. For a path that means the same to both, write
  `source-file -F '#{d:current_file}/keys.conf'`, which tde follows. A missing file
  is an error, as it is to tmux, unless the line says `-q`. A file that is already
  being read (a cycle) is read once, and a chain more than 16 files deep is cut off.
  These are listed as `not checked`, and so are a path with any other variable or
  `#{format}` and a `source-file` that another command runs (`if-shell ...
  'source-file x.conf'`). Plugins (TPM) bind their keys when they run, so a file
  check never sees them: only the live tables do.
- when it runs inside a multiplexer, the live tables, read-only: `tmux list-keys -T
  root` and `-T prefix` for the current server. These are reported as `tmux root
  (live)` and `tmux prefix (live)`.

Each prefix collision names the key, the config entry that binds it, what holds it
now and where that comes from: a file line, `tmux default`, or `live`:

```text
tmux: /path/to/tmux.conf (0 keys with no prefix, prefix C-a)
  prefix S   views.sessions.key collides with bind-key S display-popup -E 'my-session-picker' (/path/to/tmux.conf:3)
  prefix '   keys.jump        collides with tmux default: Prompt for window index to select
```

A key bound to one of tde's own export lines (the lines run `tde portal`, `tde jump`,
`tde nav` or open a `tde-` key table; in Rex, a `tde_` action) is not a collision when
it is what the current export binds on that key: the same tde command, with the same
view. Any other tde line is a **stale tde binding**, left over from an older export or
another config, and collides like any other line:

```text
  prefix S   views.sessions.key collides with a stale tde binding: bind S run-shell "tde portal --view repos" (/path/to/tmux.conf:3)
```

Paste the export after your own lines, since the last bind of a key wins, and paste
it again after you change a key or a view. A Rex sequence also collides with one it
starts: `ctrl+b>a` keeps `ctrl+b>a>n` from ever being reached.

A collision that a bind file and the live server both hold is listed once, under the
file, with what the live table says after `; also`:

```text
  prefix S   views.sessions.key collides with bind S display-popup -E 'my-session-picker' (/path/to/tmux.conf:3); also tmux prefix (live): S display-popup -E my-session-picker
```

The check reads your key config the way `tde keys export` does, first: a config the
export refuses (a key bound twice, a `keys.nav_toggle` that starts with another tde
key, a key tde cannot read) fails `--check` with that error, before any collision is
listed. Fix it, and run the check again.

Outside a multiplexer, or if the live read fails, it says so and checks the files
alone. It exits 1 on a collision.

## Lenses

A lens is a `group_by` path (headers, then the kind of row), a `filter` and a
`layout`. The nav, the dashboard and `:lens` share one set. Seven are built in:

| Lens | Picker key | Shows |
| --- | --- | --- |
| `host-project` | `1` | host headers over projects |
| `status-agent` | `2` | attention headers over agents |
| `work-item-session` | `3` | work-item headers over sessions |
| `repo-worktree` | `4` | project headers over worktrees (the nav's default) |
| `group-session` | `5` | your `groups:` over sessions |
| `lineage` | none | each spawn chain under the session at its root, read as a tree ([lineage.md](lineage.md)) |
| `work-item` | none | one card per work item, layout `cards` (`tde dash`'s default, [dash.md](dash.md#the-lens)) |

A lens of your own named `repo-worktree` replaces the built-in, so the nav opens on
it. The status line's `? N need you` still counts on the built-in one: a filter in
yours narrows the nav, never that count.

`--lens` and `:lens` take a name or, when only one lens starts with it, its first
word (`status`, `repo`). `work-item` is a name of its own, so `work-item-session` is
named in full. An entry in `lenses:` with a built-in's name replaces it; any other
name adds a lens. `lineage` and `work-item` have no picker key, so a lens of yours
can use `6`.

The levels of `group_by` are `host`, `project`, `worktree`, `work_item`, `session`
and `agent`, which can name the rows, and the header-only `status` (attention),
`group` (your `groups:`) and `parent` (what spawned the row: [lineage.md](lineage.md)).
The nav's lens picker leaves out lenses laid out as `cards`, `work-item` and any of
yours: they are the dashboard's. `tde nav --lens` and `:lens` still name them.

## Projects

Where projects come from: roots to scan, zoxide, the sesh config and named
directories. See [projects](projects.md).

## Portal views and placement

`⏎` in the portal, and a jump in the nav, switch the multiplexer client, or, from a
plain terminal outside the multiplexer, close and attach the terminal there: see
[switching inside or outside the multiplexer](command-line.md#switching-inside-or-outside-the-multiplexer).

`tde portal` opens a **view**: a named preset of the mode to open in, the layout, where
the cursor starts and whether the bookmarks pane shows. Six are built in:

| View | Mode | Start | Bookmarks pane | Key |
|---|---|---|---|---|
| `all` (the default) | all | search | auto: beside the results when there are bookmarks and 100+ columns | `keys.launch` |
| `sessions` | sessions | search | auto | `S` |
| `agents` | agents | search | auto | `A` |
| `bookmarks` | bookmarks | normal | none | `B` |
| `history` | history | normal | none | `H` |
| `search` | all | search | hidden: the search line and the results only | |

`views:` adds your own, or replaces a built-in of the same name:

```yaml
views:
  agents-list:
    mode: agents        # all, sessions, agents, projects, bookmarks, history
    layout: single      # combined (results + pane), single, bookmarks
    start: normal       # search, normal
    bookmarks_pane: hide  # auto, show, hide
    key: M-a            # after the prefix, for `tde keys export`; none by default
```

A view of yours with a built-in's name replaces all of it, key included: write
`key: A` in your `agents` view to keep `prefix A`.

Inside the portal, in normal mode, one capital per tab switches to it: `S` Sessions,
`A` Agents, `P` Projects, `B` Bookmarks, `H` History and `*` All. In History, `A`, `P`
and `H` stay its own keys (the agent and project filters, the week before). `gt` and
`gT` step through the tabs in order, All last, in History too: its grouping is on
`gn` and `gN`, so `g` is a prefix there as everywhere.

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

`tde keys export tmux|rex` prints the bind lines for `keys.launch` (default `C-s`,
after the prefix) and one for each view with a `key`, built-in or yours, running
`tde portal --view <name>`, so your dotfiles hold them; tde never writes those files.
The built-in `sessions`, `agents`, `bookmarks` and `history` views are on `S`, `A`,
`B` and `H`: the same capitals that switch to those tabs inside the portal. A view of
your own with a built-in's name replaces it, key and all.

> **`S`, `A`, `B` and `H` after the prefix.** `tde keys export` prints a bind for each
> of them (`ctrl+b>shift+s` and so on for Rex) for everyone. tmux binds none of them
> itself, but configs often use them: `prefix S` for a session picker, `prefix H`
> (with `J`, `K`, `L`) to resize panes. Whichever bind loads later wins. To keep
> yours, give the view another key or none:
>
> ```yaml
> views:
>   history: {mode: history, layout: single, start: normal, bookmarks_pane: hide}  # no key
>   # or: history: {mode: history, start: normal, key: M-h}
>   sessions: {mode: sessions}  # no key: prefix S stays yours
> ```

A key used twice (in `keys.launch` and a view, or by two views) is refused, because a
second bind would silently replace the first. The exception is a built-in view's key:
it is only a default, so when your config binds that key itself (in `keys.launch`,
`keys.jump`, a view of your own, or as the first key of `keys.nav_toggle`,
`keys.attention`, `keys.dash` or `keys.context_toggle`), the built-in view gets no bind and yours wins. A config written
before the `sessions` view existed has `launch: [C-s, S]` and so keeps the whole
portal on `S`; take `S` out of `launch` to get the sessions view. The export prints
a comment for each built-in view that gave its key away, naming the key and where your
config binds it.

`tde keys export` also prints the jump lines for `keys.jump` (default `'`): after the
prefix, that key and then a mark letter run `tde jump <letter>`, with no portal. tmux
gets a key table (`tde-jump`) with one bind per letter, a-z then A-Z. Rex gets one bind
and one action per letter (`tde_jump_a`, and `tde_jump_upper_a` for `A`), defined like
`tde_portal` below. `keys.jump: []` prints none, and a key that is also in
`keys.launch`, a view, or listed twice is refused. The default `'` replaces tmux's own
`prefix '` binding (the window-index prompt). The tmux binds pass the client that
pressed the key (`tde jump a --client '#{client_name}'`), so the switch goes to that
client when several are attached.

The portal's lines run through `run-shell -C`, which expands `#{client_name}` into
`tde portal --client` (see [The client a surface follows](#the-client-a-surface-follows)).
They pick the popup size with `if-shell` on `client_width`, because tmux does
not expand formats in `display-popup -w` and `-h`. The test is numeric,
`if-shell -F "#{e|<|:#{client_width},60}"`: tmux's plain `#{<:...}` compares strings, so
`#{<:100,60}` is true and a 100-column client would get the whole-window popup. Copy the
`e|<|` form if you write such a line by hand.

The Rex lines name an action, `tde_portal` for `keys.launch` and `tde_portal_<name>`
for each view key. tde does not define them: you define each in `keys.lua` as an
action that runs `tde portal --float` (with `--view <name>` for a view), by whatever
means your setup runs a command. For a view `agents` with `key: A`:

```lua
-- printed by `tde keys export rex`
rex.bind("ctrl+b>shift+a", "tde_portal_agents")

-- yours, in keys.lua: the action the bind names
rex.action({
  name = "tde_portal_agents",
  title = "tde portal: agents",
  run = function(ctx)
    -- run `tde portal --float --view agents --client ` .. ctx.client_id here,
    -- so the portal follows the client that pressed the key
  end,
})
```

## Icons

`icons` is the glyph set alone (`icons: nerd`, `unicode` or `ascii`), or a map that
also gives glyphs and colors of your own:

```yaml
icons:
  set: nerd
  agents: auto            # agent logos: auto, image or text
  # By kind of row: host, root, project, worktree, work_item, session, window,
  # pane, agent, conversation, bookmark.
  kinds:
    project: { glyph: "", color: blue }
    agent: { color: "#d97757" }
  # By program, an agent's or what a pane runs: over its kind's. An agent's glyph
  # is also its logo slot's label when no logo is drawn.
  programs:
    claude: { glyph: "󰚩" }
    nvim: { glyph: "", color: green }
  # By state: blocked, done, working, silent, idle, error, quiet. Glyph only:
  # states keep their status.* theme colors.
  states:
    blocked: { glyph: "!" }
```

- **Where:** every surface that draws them: the nav's rows and host headers, the
  portal's rows, the dashboard, the context sidebar, History and the status bar.
- **Which wins:** a program's entry, then its kind's, then the set's glyph.
- **Agents tde knows** (claude, pi, opencode, hermes) have a glyph of their own in
  every set, on the nav's agent rows and the preview's header: in `nerd` an
  asterisk, π, braces and a feather; in `unicode` `✱`, `π`, `{`, `☿`; in `ascii`
  `L`, `T`, `D`, `M`. A row that names an agent by its session's name still says
  the program this way. An `icons.programs` or `icons.kinds.agent` glyph of yours
  wins over it.
- **Colors** are written as theme colors are (an ANSI name, `color0` to `color255`,
  a quoted `"#rrggbb"`). A glyph with no color of yours stays muted, as before.
- **Claude's glyph** is drawn in its brand color, `"#d97757"`, unless
  `programs.claude.color` says otherwise. tde knows no other agent's brand color. The
  color is for the glyph: the short text label (`cl`) that stands in for a glyph is
  drawn muted, or in the color you gave the program, never in the brand's. Clay sits
  close to `status.warn` and `status.silent`, so on text it would read as a state.
- **A glyph is one character, one cell**, so no column shifts. Anything else, or
  an unknown kind or state, is a config error that names the key.
- **Logos** drawn as images keep their own colors; `agents.<name>.logo` still says
  which image.
- **Logos come after the first frame.** The portal, the nav and the context sidebar
  draw text labels at once. Finding the logos (and rasterizing an SVG) runs on a
  worker; once it is done, between two frames, tde asks the terminal whether it
  draws images, uploads them, and redraws with them. The question stays on the
  surface's own thread because the terminal answers on standard input, which the
  surface reads too: it waits at most 400 ms, keys typed meanwhile are kept apart
  from the reply and handed to the surface as if read after it, and a reply that
  comes later is not taken as keys. Every surface drawn after the logos are found
  gets them, one that closed before then included.

## Motion

Surfaces draw at once and fill in as what they read arrives; a part still loading
shows a spinner (`⠹`, or `|/-\` with ascii icons), and the surface redraws for each
of its frames.

The state glyphs of agents move too, on the same clock, in the nav, the portal and
`tde dash`:

- **Working:** the glyph is the spinner, about ten frames a second, one cell wide
  every frame so nothing shifts.
- **Blocked** (waiting on you): the glyph pulses about once a second. At truecolor
  its color eases from `status.blocked` toward the `bg.attention` wash and back,
  never far enough to lose the 3:1 a glyph needs on it; at 256 colors, where there
  is no wash, it flips to reverse video for the second half of the beat.
- Every other state (error, silent, done, idle, cached) draws still, and the row
  under the cursor keeps its still glyph.

The timer runs only while a surface shows a working or blocked agent (or something
still loading), and stops when none does; only the cells that change are redrawn.
`tde status` is the tmux status line: tmux redraws it on `status-interval`, so it
stays static.

`ui.motion: false` draws the still `working` glyph of the icon set (and the still
blocked glyph) instead, and the surface then redraws only as its data changes, or
for a key: a read that hangs draws nothing. The environment variable `TDE_MOTION=0`
(or `false`, `off`, `no`) does the same whatever the config says, for a screen
reader or a slow link; the screenshot captures set it so that a capture draws the
same frame every run.

```yaml
ui:
  motion: false
```

## Nav

`nav.share` says whether the navs in every session act as one nav: `all` (the
default) shares the lens, folds, filter and cursor through `nav.yaml` in the state
dir; `none` gives each nav its own. See
[nav.md](nav.md#one-nav-across-sessions).

`nav.status_line` puts the status line in the nav, just above its footer: `auto`
(the default) in Rex, where a layout has no room for the status bar's 1-row pane;
`always` in every multiplexer; `never`. See [nav.md](nav.md#the-status-line).

`nav.start` is how `tde nav` opens: `full` (the default, decision 42: session blocks
with their agents, cards and last output) or `condensed` (one row per session, what
`--dense` gives). `tde configure` asks it (decision 44). `z` switches either way once it
is open; `--dense` opens it condensed and `--no-dense` full, whatever `nav.start` says.
The phone's `--full` is never condensed. The nav `prefix a n` opens reads it too.

`nav.every_window` (off by default) keeps a nav in every window: the daemon opens one in
each window it has not seen, and a nav you close stays closed. With it on, `prefix a n`
acts in its own window only. See [nav.md](nav.md#a-nav-in-every-window).

## Daemon

`daemon.reread` (default `60`, at least `5`) is the seconds between the daemon's safety
re-reads of a multiplexer server it follows by events (tmux control mode, Rex's control
API): a change no event announced shows within this, and is counted as missed in
`tde daemon status`. A server whose events are down is polled about once a second
whatever this says. See [daemon.md](daemon.md#the-multiplexer-cache).

```yaml
daemon:
  reread: 60
```

## MCP

`mcp.allow_push` (default `false`) and `mcp.push_kinds` (default empty) say whether
`tde mcp` offers its push tools, and which. `push_kinds` lists any of `status`
(`post_status`), `link` (`attach_link`), `check` (`attach_check`) and `note` (`note`);
nothing is offered unless `allow_push` is `true` **and** the kind is listed. tde never
writes this section. See [mcp.md](mcp.md#pushing).

```yaml
mcp:
  allow_push: true
  push_kinds: [status, note]
```

## Actions

`actions:` declares your own tools, opened on the row you picked or the pane you
are in: a `name`, the command to `run` (it reads `"$TDE_WORKTREE"`, `"$TDE_BRANCH"`,
`"$TDE_FILE"` …, or a simple one writes `{worktree}`), `when` it applies, where it
`open`s, and a `key` after `prefix a x`. A variable with no value hides the action.
See [actions.md](actions.md).

`menus:` orders the menus by surface (`portal`, `nav`, `context`), built-ins
included, and `keys:` binds your actions per scope ([menus](actions.md#menus),
[keys](actions.md#keys)).

**Upgrading: an action may no longer be named `none`.** Under `keys:`, `none`
unbinds a key, so an action of that name could never be bound. Rename it: until you
do, the config fails to load with `action name "none"` and its line and column.

## Observe

`observe.sources` adds sources of your own to `tde observe`, beside the ones adapters
find (journald, docker, coolify, traefik, netdata). Each has a unique `name`, a `kind`
(`logs`, the default, or `metrics`), optional `targets` it is offered for (empty:
every target), a shell `command` with `{target}` and `{host}` filled in quoted, and an
optional `tool` shown on its row. Drop-ins merge the list by `name`. See
[observe.md](observe.md#your-own-sources).

```yaml
observe:
  sources:
    - name: nginx access log
      targets: [api]
      command: ssh {host} tail -F /var/log/nginx/{target}.log | lnav
```

`observe.providers` adds hosted log and metric providers: CloudWatch, Google Cloud
Logging, Datadog, Dash0 (`kind: dash0`, dash0.com; not Datadog), Elasticsearch (and Kibana), OpenSearch (and Dashboards), Grafana
Loki (and Grafana), Azure Monitor, Splunk and New Relic. Each has a unique `name` and
a `kind`; everything else is optional, with the provider CLI's own defaults: `env`
(shown on its rows, picked with `tde observe --env`), `targets`, `service` (the
provider's name for a target, `{target}` and `{env}` filled in; default
`{target}`), `services` (per-target overrides), `dashboard_url`, and the kind's own:
`project` (GCP), `tenant` (Loki), `workspace` (Azure), `account` (New Relic),
`profile` and `region` (CloudWatch), `site` (Datadog), `profile`, `region` and
`dataset` (Dash0), `url`, `ui_url`, `data_view`,
`datasource`, `index`, `service_field`, `env_field`, `auth_env` (the name of the
variable holding a key, never the key) and `metric`. A key the kind does not read is
an error. Drop-ins merge the list by `name`.

`observe.envs` holds defaults per env (`service`, `profile`, `region`, `project`,
`tenant`, `workspace`, `account`, `site`, `dataset`), merged under every provider whose `env`
names it, where the kind reads the key; a provider's own key wins. See
[observe.md](observe.md#hosted-providers) for what each kind reads and the command
it writes.

```yaml
observe:
  envs:
    prod: {profile: prod, region: us-east-1, service: "/ecs/{target}-{env}"}
    staging: {profile: staging, service: "/ecs/{target}-{env}"}
  providers:
    - name: aws-prod
      kind: cloudwatch
      env: prod
    - name: aws-staging
      kind: cloudwatch
      env: staging
```

`keys.observe` rebinds the picker's normal-mode keys, one key to an `observe:` action
(`observe:open`, `observe:tab`, `observe:copy`, `observe:edit`, `observe:retry`,
`observe:env` and the rest; `tde keys` lists them), or `none` to unbind one. The search line and the edited
command keep their keys. A sequence, an unknown action or the multiplexer prefix is
refused, as in `keys.nav`.

```yaml
keys:
  observe:
    o: observe:open
    enter: none
```

## Hosts

`hosts:` names the machines you reach over ssh: a name, the `ssh` target (default: the
name) and a free-text `profile` tag. This machine is implicit and never listed.
`tde host list` shows them, `tde host import ssh` prints the ones `~/.ssh/config`
names, and `tde observe --host <name>` reaches one. [hosts.md](hosts.md) has the
commands.

```yaml
hosts:
  vps:
    ssh: me@vps.example.com
    profile: vps
  nas: {}
```

## Layouts

`layouts:` adds named layouts for `tde layout apply <name>`, or replaces the built-in
`dev`: each a list of panes, each a `surface`, a `side` and a `size`. See
[layouts.md](layouts.md).

## Preview

The portal previews the row under the cursor (decision 18), read on a worker thread
with a deadline so a key never waits for it:

| Row | Preview |
|---|---|
| live session | its focused pane's screen, under its windows and panes with their state glyphs |
| live agent | its pane's screen, under its full name, its pane's title and last `msg` (its state, host and time in state are on the row beside it) |
| bookmarked pane or window | its screen |
| saved conversation | History's preview: title, times, model, last messages |
| project | its VCS summary, then the head of its README |
| bookmarked directory | the project preview of that directory |

A pane title is the one the nav shows ([nav.md](nav.md#rows)): Claude Code's is
the conversation's. A pane in a removed worktree says `worktree gone` in the session's
pane list, with no state glyph, and so does the header of its agent and of a session
whose every pane is gone, before the title, which is cut after a word to fit. It
offers no card: what it last asked is not a question to answer.

A screen is captured through the multiplexer tde runs in (tmux `capture-pane -p -e`,
Rex `capture --format=vt`, never starting a server); zellij has no capture of one pane
on request, so its previews say so. A row from a host that is down shows no live
screen. A live screen is read again every 2 seconds and on the portal's clock tick,
the old one shown meanwhile; a project's preview is read once. A capture that lands
after the cursor moved on is dropped. When a fresh read fails or times out, the last
good screen stays, marked `· stale`, and is tried again 2 seconds later. A read that
hangs (a wedged multiplexer) holds its worker thread; no second one starts for that
preview until it answers, so it shows as timed out and costs one thread, not one per
refresh.

```yaml
preview:
  layout: auto        # auto, columns, rows
  position: top       # rows only: top or bottom
  show: true          # C-/ shows or hides it while the portal is open
  project:
    command: [git, -C, "{path}", log, --oneline, --graph, -30]
  pane:
    command: [tail, -n, "40", --, "{path}/build.log"]
```

- **`layout`** (decision 34). `columns` puts the preview to the right of the results;
  `rows` puts it above or below them at the full width. `auto` uses columns when the
  preview gets 80 columns beside 40 of results (plus the 24-column bookmarks pane when
  it shows): from 127 columns without the pane, 154 with it, so about 160 in practice.
  Otherwise it uses rows. In columns the list gets up to half the width (at most 72
  columns), the preview the rest. `columns` falls back to rows when the preview would
  get fewer than 32 columns. The bookmarks pane sits left of the results in every
  layout, from 100 columns.
- **`position`**. With the preview on top, the search line sits under it, next to the
  results it filters.
- **Width and height.** A rows preview gets at most half the body, so the results
  always keep at least as many lines as it. Below 60 columns (a phone), or when that
  half is fewer than 7 lines (a body under 15 lines), there is no preview: a shorter
  one shows a title and a stub of the screen. A rows preview whose content is shorter
  than its band gives the empty lines to the results when they run out of room, down
  to 7, but not while it is still loading. Rows cut at the bottom of the list end in
  `… N more`, with or without the preview.
- **Rows.** Slim (one line: state, kind, name, state word, host, age) while the preview
  shows, since it carries the details; rich (two lines) without it.
- **`<kind>.command`** (`session`, `pane`, `agent`, `conversation`, `project`,
  `bookmark`) replaces that kind's preview with a program's output, colors kept. It is
  an argv list, never a shell string: `{id}`, `{name}`, `{path}` and `{host}` inside an
  argument are replaced by the row's, and the argument stays one argument. A value
  that starts with `-` still reaches the program as an option, so put `--` before
  filled arguments where the program takes it (as in the `pane` example). It runs on
  the worker thread and is killed after 2 seconds; a session's, pane's or agent's
  command is read again like a screen, a project's or conversation's once.
  `tde portal --fake` never runs it.

The History view keeps its own preview beside its list from 100 columns, rather than
following `preview.layout`: its preview is wrapped prose (the last messages), which
reads at 40 columns, while a pane screen needs 80; and its list is a fixed-width table
with the week strip above it, which a top preview would push down. `C-/` hides it too. The actions menu and the kill card take the preview's place while open.

Pane previews are text. The renderer behind them is a small SGR parser behind a
`Renderer` trait, ready for libghostty-vt; a scaled-down Kitty image of a pane (Rex,
Ghostty) is not done yet.

## Agents

An agent's program is drawn in a two-cell slot: its logo, a glyph from `icons.programs`,
or a text label. The label is the two letters `cl`, `he`, `op`, `pi` in the portal's
rows; the context sidebar's Agents tab and the History list spell the whole name
(`claude`) when the rows still fit with it, padded so the names after it line up, and
go back to the two letters when a row of the sidebar would overflow, or a History list is
under 64 columns wide. A logo or a glyph is never replaced by the name.

The Agents tab, and the agent rows in All, list what is live: agents running in a
pane now, plus saved conversations whose last activity is within `agents.live_window`
(default `1h`). An ended one reads `(ended 12m)` and resumes on Enter. The header
counts them: `2 running, 1 done, 1 ended 12m ago` (running means working, idle or
blocked on a host that answers). A bookmarked conversation stays
listed in All and Bookmarks whatever its age; Agents holds only what is live. A portal left open
re-reads the clock every 15 seconds, so rows age out and `(ended 12m)` moves. A typed search still matches every saved
conversation, so older ones stay reachable; while you type, each tab counts the rows
it holds that match, and the `n of total` on the search line reads against the whole set.
On the Agents tab the search line also says how many of the matches have ended (`3 ended · 5 of 41`),
in the warning colour, so an old conversation is not taken for a running agent.

```yaml
agents:
  live_window: 1h   # a number and ms, s, m or h; 0 lists running agents only
```

## History

Every saved conversation, from the `meta.db` cache: the **History** tab after
Bookmarks, `H` from normal mode in the portal, or `tde portal --view history`.

- **Week strip** on top: a bar per day of the selected week. `h`/`l` select the day
  before or after (starting on today), `H`/`L` the week, `0` every day again. A
  selected day filters the list; a click on a day selects it.
- **Groups**, `gn` cycles forward and `gN` back: day (Today, Yesterday, the weekdays of this week, then
  dates), project ("no project" last), agent, channel (terminal, tui, telegram,
  oneshot; only Hermes says, every other agent is terminal). Headers show counts.
- **Sort**, `s` cycles: last activity, start, name.
- **Filters**: `A` and `P` keep the agent or project of the row under the cursor
  (again to stop); `d` opens the date picker; `F` opens the filter bar, and
  `:filter key=value ...` sets the keys it names and keeps the others
  (`:filter agent=cl,op messages=20+`). The keys are `agent` (`claude`, `hermes`,
  `opencode`, `pi`, or `cl`, `he`, `op`, `pi`), `project`, `model` (any model
  containing the text), `channel`, `messages` (`10+`, `>=10`, `<5`, `10..50`),
  `date` (picker text: `7d`, `last week`, `since mon`), `tag`, `pinned` and `hidden`
  (see below). Pairs are separated by
  spaces and values of one key by commas; an empty value clears the key, and an
  unknown agent or a value holding `=`, `<` or `>` is an error. Active filters show
  as chips; `X` clears them all and the day.
- **Which time:** the list groups, the strip counts, the rows show and the date
  filter tests the last activity, or the start when sorted by start (`s`).
- **Preview** beside the list at 100 columns and wider: agent, model, project, start,
  message count, channel, then the last messages. Enter resumes the conversation.
- `history.window` follows the clock: `7d` in a portal left open past midnight is
  the seven days ending on the new day, until you pick another range.
- The fzf preset also opens History on `C-r`.

### Row actions

`a` on a History row opens its own actions menu; each action also has a key in
History (rebind them in `keys.history`) and a `:` command:

| Action | Key | Command | What it does |
|---|---|---|---|
| Resume | `Enter` | | The agent resumed in its directory: a new pane in the session already running in that checkout, else a session of its own named `<dir>-<agent>-<hash>`. One with no directory opens in the session tde runs in. The pane opens your shell and the resume is typed into it, so `C-z` suspends the agent to that shell and the shell stays when it exits; a command with a word that would need quoting starts on its own instead. |
| Open project | `o` | `:project` | Switch to the project's session, or create it in the conversation's directory. The agent is **not** resumed. |
| Hide / unhide | `D` | `:hide` | Keeps it out of History. tde-side only: the agent's own files are never touched. |
| Pin / unpin | `p` | `:pin` | Leads its group, and always outlasts the date range (`history.window`, `date=`). |
| Tag | `t` | `:tag work later` | Tags are separated by spaces or commas (`:tag work, later` is the same); `Tab` completes from tags in use, `-tag` removes one. |
| Copy id / resume command | menu (`i`, `c`) | `:copy-id`, `:copy-resume` | OSC 52, the same clipboard path as copy path. |
| Export | `E` | `:export [path]` | The whole transcript as markdown. |

The menu's letters are fixed, and match the default History keys (`o`, `D`, `p`, `t`, `E`); rebinding a key in `keys.history` does not change the menu. Hide, pin and tag apply to the selection (`space`, `v`) when there is one. Hiding a pinned conversation keeps its pin.

- **Filters:** `hidden=yes` lists only the hidden ones (to unhide them), `pinned=yes`
  only the pinned, `tag=work,later` the ones with any of those tags. They show as
  chips like the others; search (`/`) also matches tags.
- **Date range:** a pinned conversation is always listed, whatever `history.window` or
  `date=` says. A tag does not do that on its own: a tagged conversation outside the
  range is listed only while a `tag=` filter names one of its tags.
- **Export** asks for a path, prefilled with a name under `$TDE_DATA_DIR/exports`
  (else `$XDG_DATA_HOME/tde/exports`, else `~/.local/share/tde/exports`). A relative
  path is relative to that folder; `~` and `~/...` are your home. A path with no `.md`
  or `.markdown` ending gets `.md`; a directory, or a path ending in `/` (made if it
  is not there), gets the default file name. An existing file is replaced only after
  a confirmation card that names it.
- **Guarded folders.** An export is refused when its target is a symlink, or when
  any place the path passes through lies inside one of these:
  - each agent's home: `~/.claude`, `~/.pi`, `~/.hermes`, and opencode's data folder
    (`$XDG_DATA_HOME/opencode`, else `~/.local/share/opencode`) and config folder
    (`$XDG_CONFIG_HOME/opencode`, else `~/.config/opencode`);
  - the conversation stores on their own (`~/.claude/projects`,
    `~/.pi/agent/sessions`), wherever they really are;
  - where every symlink directly inside a home, or inside its `skills/`, really
    points: a stowed `~/.claude/agents` or `~/.claude/skills/<name>` is guarded in the
    dotfiles repo it lives in, typed directly or not.

  Each place is checked as written (with `..` applied as typed: `~/.claude/../notes.md`
  is in your home, not Claude's) and resolved (`..` applied, every symlink followed, a
  dangling one too), and each guarded folder is matched as written and resolved. So a
  `..` through a folder that does not exist, or a link followed by `..`, is refused
  before any folder is made. The links are listed once, when the portal opens. The
  check runs again just before the file is opened, and the open does not follow a
  symlink (`O_NOFOLLOW`). With `--fake` the sample exports go to a temp folder of that
  process, and the same folders are guarded.
- **Known limits.** Links deeper than a home's top level or its `skills/` (say
  `~/.claude/plugins/x/y` linked elsewhere) are guarded through the home, but their
  real folder typed directly is not. A folder on the way swapped for a symlink between
  the last check and the open is not caught; it takes another process of the same user
  racing the export. An existing file that is a hard link to an agent's file elsewhere
  looks like any other file: after the confirmation card it is overwritten, and with it
  the agent's file.
- **Transcript.** Claude and pi read their JSONL files, Hermes and
  opencode their databases, read-only; tool calls and results have no text and are
  left out, and a `#` line in prose is escaped so it cannot become a heading. Code
  fences are left as they are; one a message leaves open is closed after it.
- **State** lives in `history.yaml` under `$TDE_STATE_DIR` (else `$XDG_STATE_HOME/tde`,
  else `~/.local/state/tde`), written under the same advisory lock as `bookmarks.yaml`
  and re-read before each write, so two portals open at once keep each other's
  changes. It is keyed by conversation and independent of any search index.

Days are local: tde reads the zone from the system tz database (`$TZ`, else
`/etc/localtime`), so a day is midnight to midnight on DST days too. Without one
(Windows, or a zone file it cannot read) it says so and uses UTC.

```yaml
history:
  group: day        # day, project, agent, channel
  sort: recent      # recent, started, name
  window: all       # the range it opens with, as the date picker reads it: 30d, this month
```

History's keys are a keymap of their own: `keys.history` rebinds them as
`keys.normal` does, and normal-mode keys History does not bind (`j`, `k`, `a`, `?`)
still work there. `g g` gives way to `g`; `Home` goes to the top.

## Worktrees

`worktree.path` says where a feature's worktrees go. Placeholders: `{feature}`,
`{repo}`, `{branch}`, `{host}` and `{ticket}`; a leading `~` is the home directory. Each value
becomes one directory name, so the branch `feat/x` renders as `feat-x`. Values are
cleaned, never trusted: see [Names](#names-what-is-rewritten-and-what-is-rejected).

```yaml
worktree:
  path: ~/worktrees/{feature}/{repo}   # the default
  branch: feat/{ticket}                # optional: the branch a new worktree gets
```

`worktree.branch` takes the same placeholders and is made a valid branch name (see
below). Both templates are also read backwards: a worktree made from a ticket maps
back to it through `{ticket}` (see [Tickets](#tickets)). `{ticket}` must be a whole
directory name or branch component (`~/worktrees/{ticket}/{repo}`, `feat/{ticket}`);
`{repo}-{ticket}` is a config error, because ids often contain `-` and a value is
matched shortest first, so the split would be a guess.

With the default, a feature that spans several repos is one directory with one
worktree per repo inside it. An unknown placeholder is a config error. The commands
that read it are in [worktrees.md](worktrees.md).

`worktree.snapshot_dir` is where `tde worktree snapshot` writes its notes (a vault's
inbox, say). `~` is the home directory and a relative path is relative to the config
file. Unset, a snapshot writes nothing unless `--output` or `$TDE_SNAPSHOT_DIR` names
a directory; see `tde worktree snapshot` in [worktrees.md](worktrees.md).

### Names: what is rewritten and what is rejected

Three kinds of name reach a path, a git ref or a command argument. Each has its own
rule, and its own answer to bad input.

| Name | Rule | Bad input |
| --- | --- | --- |
| A placeholder value in `worktree.path` | Letters and digits (any script, NFC-normalized), `.`, `_` and `-` are kept. Everything else (whitespace, control characters, `/`, `\`, `~`, `:`, `*?[]`, quotes, `$`, backtick) becomes `-`. Runs of `-` collapse; leading and trailing `-` and `.` are trimmed; at most 64 bytes. | **Rewritten**. Rejected, naming the placeholder and the raw value, only when nothing is left (empty, `.`, `..`, all punctuation). |
| A branch built from a template | Git's `check-ref-format --branch` rules: no `..`, `@{`, `~^:?*[\`, spaces or control characters; no leading `-` or `.`; no trailing `/`, `.` or `.lock`; no empty component; not `@` or `HEAD`. `/` stays a separator. Stricter than git: Unicode whitespace (NBSP, U+2003) and C1 controls (U+0085) are refused too, because they are invisible. | **Rewritten** (bad characters become `-`, bad component edges are trimmed). |
| A branch given with `--branch` | The same rules. | **Rejected** with git's reason, never rewritten. |
| A ticket id | ASCII letters, digits, `.`, `_` and `-`; starts with a letter or digit; does not end with `-`, `.` or `.lock`; no `--` or `..`; at most 64 bytes. | **Rejected**, whether it came from a source command, a regex capture, a template capture or the CLI. |

`tde worktree adopt` reads a feature back out of a path with the template run
backwards. A directory name that the rule above would not have produced (a space, a
leading `.`, a doubled `-`, more than 64 bytes) is not a match, so adopt falls back to
the branch name, then to the directory name, both cleaned the same way
(`-rf` becomes `rf`, `my wt` becomes `my-wt`). Worktrees already recorded
are untouched: a record keeps the path it was made with, and `worktree ls` shows it
as it is.

The ticket id rule is the intersection of the other two: every valid id is a path
component and a branch component that survives unchanged, so `{ticket}` round-trips
through `worktree.path` and `worktree.branch` for every id.

## Tickets

tde has no built-in tracker. A ticket source is a command that prints one ticket as
JSON; any tracker plugs in through one. The format is published as JSON Schema by
`tde ticket schema`. [`examples/ticket-sources/`](../examples/ticket-sources/README.md)
has ready sources for a folder of markdown notes, an Obsidian or Operon vault or an
LLM wiki (`vault-ticket`), Shortcut (`shortcut-ticket`), Jira (`jira-ticket`),
Linear (`linear-ticket`) and Paperclip (`paperclip-ticket`).

```yaml
tickets:
  sources:
    - name: notes                 # unique; `tde ticket show --source notes`
      command: ~/bin/md-ticket    # a name on PATH, or a path (~ and relative work)
      args: [/path/to/notes]      # the id is appended as one more argument
      list: [/path/to/list-tickets, --open]   # optional: every open work item, for `tde dash`
      write: [/path/to/write-ticket]          # optional: `tde ticket state` and `comment`
      cache_ttl: 5m               # default 5m
      timeout: 10s                # default 10s; then it is killed with all it started
      map: {summary: title}       # rename the source's keys onto core ones
      hide: [internal, fields.x]  # drop keys (or one custom field) before checking
      settings: {team: core, project: 12345}   # values for the source's scripts
  id_patterns:                    # find an id in a branch tde did not name
    - '(?P<id>[A-Z]+-\d+)'
```

- **Killed whole.** On Unix the command leads its own process group, and a timeout
  kills the group, so a script that runs `curl` without `exec` leaves nothing
  behind. On Windows only the command itself is killed. A process that left the
  group (`setsid`, a daemon) is not killed, but tde stops waiting for the output at
  `timeout` either way.
- **Argv only.** The command runs with no shell; the ticket id is one argument. An
  argument that is exactly `{id}` receives the id in its place; `{id}` inside a longer
  argument is a config error.
- **Settings.** `settings` holds what a script needs to know that is not a ticket
  id: a workspace, team or project. tde does not read them; it passes each to
  `command` and `list` as the variable `TDE_SETTING_<KEY>` (`TDE_SETTING_TEAM`) and
  the whole map as JSON in `TDE_SETTINGS`. They are set for each run, so they reach
  a source through the daemon too, whatever the daemon's own environment is. Keys
  are lowercase letters, digits and `_`; values are text, whole numbers or booleans,
  and a list or a map is refused. A key with `token`, `secret`, `password` or `key`
  as a word (`api_key`) is refused: keep tokens in the tool's own auth, since the
  config is plain text.
- **Read-only unless `write` is set.** A source with no `write` command is read-only,
  and `tde ticket state` and `comment` refuse it. With one, tde runs it for
  `tde ticket state ID STATE` and `tde ticket comment ID TEXT` (`--source NAME` picks
  the source when more than one has a `write`; `--json` prints the result as JSON).
  The command is argv only, never `{id}`, runs with the source's `settings` as
  environment and its `timeout`, and reads one JSON object on standard input:
  `{"op": "state", "id": "ABC-1", "state": "In Review"}` or
  `{"op": "comment", "id": "ABC-1", "body": "text"}`. It prints the updated ticket in
  the ticket format, with the id it was asked about, or exits non-zero with a reason
  on standard error. State changes and comments run at once, with no confirmation
  (edits and creates, when they come, will ask first). tde does not change its cached
  copy: the new state shows when the ticket is next fetched.
- **Checked on read.** A non-zero exit, bad JSON or a ticket that does not match the
  schema (an unknown key, an unknown field type, an enum value outside its
  `options`) is reported and the next source is tried.
- **Run on focus, cached.** A source runs when a ticket first comes into focus, in the
  background, never per tick. The answer is reused for `cache_ttl`; `r` in the
  sidebar fetches it again. When a later run fails or times out, the last good copy
  stays on screen marked stale. A source that failed runs again no sooner than 5
  seconds later, whatever its `cache_ttl`.
- **Where it runs.** A source runs in the directory of the surface that asks (the
  sidebar's or the status line's working directory), so a command that reads where
  it runs (`gh issue view` finding its repository) behaves the same with or without
  a daemon. Through a daemon it gets the **daemon's environment**, not the
  surface's: the environment of whatever first started it (`tde daemon --ensure`, or
  a `tde push`). A source that needs a variable should set it itself or read it from
  a file; see [daemon.md](daemon.md#ticket-sources).

The format: `id` (required), `title`, `status`, `type`, `priority`, `assignee`,
`description` (markdown), `acceptance` (strings or `{text, done}`), `relationships`
(`parent`, `children`, `blocks`, `blocked_by`, `depends_on`, `related`; each
`{id, title?, status?}`), `links` (`{url, label?, kind?}` with kind `mr`, `pr`, `doc`
or `url`), `comments` (`{author, time, body}`), `activity` (`{time, actor, text}`)
and `fields`, custom fields shown in `position` order:

```json
{"name": "colour", "type": "enum", "position": 1, "label": "Colour",
 "value": "green", "options": ["green", "blue"], "group": "paint"}
```

`type` is one of `int`, `string`, `markdown`, `date` (ISO 8601), `url`, `list` (of
strings) or `enum` (its `value` must be one of `options`). `group` names a layout
group (next section); a ticket may also send `groups`.

Validation is strict: a field, comment or link that does not fit the format makes
the whole answer "not a valid ticket". **Activity is the one exception.** It is a
log, often written by hand in a note, so an entry that does not fit (a `time` that
is not an ISO 8601 date or date-time, such as `2026-13-45`) is skipped, and the rest
of the ticket loads. Each skipped entry is a warning: `tde ticket show` prints it on
stderr, and the context pane marks the ticket and lists it at the end of the Ticket
tab.

### The list command: work items for the dashboard

A source looks one ticket up by id. With `list`, it can also say which work items are
open, and `tde dash` shows a card for each, sessions or not. `list` is the program and
its arguments (argv only, no shell, no `{id}`; the program resolves like `command`).
It runs with the source's `timeout`, killed with its process group like `command`,
and its answer is kept for `cache_ttl`. With a daemon, the daemon runs it once for
every surface; without one, the dashboard runs it itself, in the background.

It prints a JSON array. Each entry is a ticket in the format below (`id` required;
`map`, `hide` and `layout` apply to each), plus three keys only a list has:

```json
[
  {"id": "DEMO-7", "title": "Paint the bikeshed", "type": "story",
   "status": "in-progress", "size": "M",
   "plans": [{"name": "Plans/paint.md", "kind": "plan",
              "tasks": [{"text": "primer", "done": true}, "two coats"]}],
   "anchors": {"branches": ["paint-it"], "worktrees": ["~/src/paint"]}}
]
```

- `size`: a string or a number, shown as `size M` after the type and status.
- `plans`: `{name, kind?, tasks}`; `kind` is free text, `plan` when unset (a
  `handoff`, say), and a task is a string or `{text, done}`. The card's `next:` is
  the first task not done, and its progress counts them all.
- `anchors`: the branches and worktree directories (absolute, or `~/...`) the work
  item is on, matched exactly.

An unknown key inside `plans` or `anchors` skips the entry, like an unknown ticket
key: map or hide it.

These three keys are taken out of an entry before `map` runs, so `map` cannot
rename a source's own key onto them: the list command must print them under these
names. `hide: [size]` (or `plans`, `anchors`) drops one.

A work item **tracks** each worktree whose ticket id tde infers as the sidebar does
([below](#which-ticket-a-pane-shows): the stored link, the branch, then the path), and
each worktree its `anchors` name. Its agents are the ones in those worktrees'
sessions. A work item that tracks nothing yet still gets a card.

The output is untrusted. More than 4 MiB is an error. An entry that is not valid, or
repeats an id, is skipped and the rest load; the dashboard's status line says why.
Past 1000 entries the rest are skipped. Through a daemon, the whole listing must also
fit in one 256 KiB IPC line: when it does not, the daemon answers the first items that
fit and the status line says how many were left out (keep descriptions and comments
out of a list; the sidebar fetches them by id). When a later run fails, that source's
last good list stays, its items marked stale; other sources' items are not. When two
sources list one id, the first source wins. A source with no `list` adds no work
items; a source with only `list` still needs `command`.

### Layout: cards and tabs

A ticket with many fields reads better grouped. A **group** is `{name, kind, label,
position}`:

- `kind: tab` adds a tab to the context sidebar after Agents (its label is the tab's
  name; it may not be named like a built-in tab).
- `kind: card` (the default) is a titled, bordered block. `tab: NAME` puts it in that
  tab group; without, it is in the Ticket tab.
- A group `name` is unique ignoring case, and a tab may not be named or labelled like
  a built-in tab (`ticket`, `checks`, `plan`, `links`, `agents`). A source group that
  breaks this is dropped with a warning, the first of a name winning; the ticket is
  kept. In the config the same mistakes are errors, except on a `hide: true` group.
- Groups show in ascending `position`. A field's `group` puts it in a group, in its
  own `position` order. A field with no group is in the Ticket tab's default list.
  A `group` that does not exist is a **warning**, not an error: the field stays in
  the default list, and `tde ticket show` and the sidebar say so.
- `sections` puts core sections in a group by name: `relationships`, `links`,
  `comments`, `activity` or `acceptance`. A section in a group leaves its default
  place (acceptance criteria and links also stay in their own tabs); a section in
  two groups shows in the first.
- A group with nothing in it is not drawn, and a tab with nothing in it is not shown.
  `--full`, the 50-column phone layout, stacks cards the same way and keeps the tabs.

A source sends `groups` in the ticket (`{"groups": [{"name": "when", "label": "When",
"position": 1}], ...}`). The config then adds, renames, reorders or hides groups and
moves fields; **config wins**:

```yaml
tickets:
  sources:
    - name: notes
      command: ~/bin/md-ticket
      layout:
        groups:
          - {name: planning, label: Planning, position: 1}    # a card, new
          - {name: review, kind: tab, label: Review, sections: [comments, acceptance]}
          - {name: when, label: Dates, position: 0}           # the source's, renamed and moved
          - {name: internal, hide: true}                      # hide it and what is in it
        fields: {points: planning, reviewer: review, old: null}   # null: back to the default list
```

A change to a group the source sent replaces only the keys it sets; `hide: false`
shows a group the source hid. Both
`docs/tickets.example.yaml` and [the example source](../examples/ticket-sources/README.md)
show one card and one tab.

### Which ticket a pane shows

With no id given, tde finds one for a pane in this order:

1. an explicit argument (`--ticket ID`, `tde ticket show ID`), never stored;
2. the stored link of the pane's worktree record (`tde worktree` records);
3. the branch: `worktree.branch` run backwards, then each of `tickets.id_patterns`.
   With patterns set, a template capture counts only when a pattern takes it whole,
   so `feat/{ticket}` reads `feat/DEMO-7-paint` (a branch tde did not name) as
   `DEMO-7` through the patterns, not as `DEMO-7-paint`. The flip side: a branch tde
   named from an id that no pattern matches does not map back through the branch; it
   still maps back through the worktree path;
4. the worktree directory: `worktree.path` run backwards.

The sidebar shows where the id came from (`from branch`, `from worktree`).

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

## Bookmarks

Bookmarks work like vim marks. In the portal, `'` and a letter jump, `m` and a letter
bookmark the row on that letter, and `b` bookmarks it on the next free letter (or takes
the bookmark off). Outside the portal, `tde jump <letter>` does the jump, which is what
the `prefix '` bind lines run (see `keys.jump` above).

Letters are `a`-`z` and `A`-`Z`. An automatic letter is the first letter of the name
when it is free, then the next free `a`-`z`, then `A`-`Z`. It is sticky: removing
another bookmark never reshuffles it. `m` and a letter moves whatever portal bookmark
held that letter to a free letter and says so.

Two sources feed one set of bookmarks:

- `bookmarks:` in the config, read only to tde. A letter set here always wins. A
  bookmark made in the portal that held it moves to the next free letter, and the
  portal says so once.
- The per-machine state file `bookmarks.yaml` under tde's state directory
  (`$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else `~/.local/state/tde`), written
  by the portal. One file per machine.

```yaml
bookmarks:
  - name: notes
    target: project:example.com/team/notes   # an item id, see `tde snapshot`
    key: n                                   # optional
```

`tde bookmark export` prints the bookmarks made in the portal as that YAML, so you can
move one into your config. tde never writes the config. A bookmark whose target is not
there now (a session that has ended) keeps its letter and is left out of the lists
until it comes back; a session that returns under a new id is found again by its name.
