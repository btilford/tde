# The command line

Run any tde verb against any target from one line, from any pane (decision 22,
P4). The same line, with the same completion and history, is the `:` of the
portal, the `:` of the nav, the `:` of the context sidebar, and `tde cmd`. Each offers
the verbs that make sense there (the "Typed in" column below).

```sh
tde cmd                                   # type a line in this terminal
tde cmd --open                            # what `prefix :` runs: a line along the bottom
tde cmd ':send @agents:blocked "yes"'     # run one line and print what it says
tde cmd --fake                            # the built-in sample data and a recording multiplexer
tde cmd --verbs                           # the verb table below, as markdown
```

![the command line sending to the blocked agents](screenshots/cmd-send-preview-120.png)

## `prefix :` and `prefix M-:`

`tde keys export tmux` and `tde keys export rex` bind `prefix :` to the command line,
the same key in both for muscle memory, and `prefix a :` behind the
[sub-prefix](config.md#the-sub-prefix-prefix-a) too:

```
# tde command line: prefix : opens it along the bottom (`tde cmd --open`); tmux's own prompt moves to prefix M-:.
bind-key : run-shell -b "tde cmd --open --client '#{client_name}'"
bind-key M-: command-prompt
```

```lua
rex.bind("ctrl+b>:", "tde_cmd") -- tde cmd: the command line
```

In tmux, tde takes `:` from tmux's own command prompt and moves that prompt to
`prefix M-:`. `:tmux <cmd>` runs a tmux command from tde's line instead (below).
`tde_cmd` is your Rex action that opens a one-line split along the bottom running
`tde cmd`; dotfiles defines it beside `tde_portal`. tde never writes either file.

`tde keys --check` does not report tde's own `:`, nor tmux's prompt on `:` (the
default, or `bind-key : command-prompt` written out), since the export moves it. It
does report any other binding a user has on `prefix :` or `prefix M-:`.

## The line

`tde cmd --open` splits a one-line pane off the bottom of the window, full width, so
it covers no pane. The pane that had focus is the line's default target (`@pane`).
The pane grows to about ten lines while completion or short output shows, and shrinks
back to one line after. Output longer than six lines opens in a pane of its own (in
`$PAGER`, else `less`). `Esc` closes the line, and its pane goes with it: nothing is
left behind, whatever `remain-on-exit` says. A second `prefix :` moves the focus to
the line already open rather than opening another.

The line opens below the status bar of a [layout](layouts.md); it does not take the
status bar's row in its place yet.

Outside tmux (Rex, a plain terminal), `tde cmd` draws the line at the bottom of its
own terminal and leaves the terminal its size.

| Key | Does |
| --- | --- |
| `Tab`, `S-Tab` | complete the word under the cursor; again for the next candidate |
| `↑`, `↓` (`C-p`, `C-n`) | older and newer lines from the history |
| `⏎` | run the line; on an empty line, close |
| `Esc`, `C-c` | close, running nothing |
| `C-u`, `C-w` | clear the line, the last word |

## Verbs

Every command is a CLI verb: `:send @agents:blocked "yes"` is
`tde send @agents:blocked yes`, and a test checks each verb of the table against
tde's command tree. Verbs typed where they do not belong say which verbs that line
takes. The table is generated from the code (`tde cmd --verbs`).

<!-- verbs:start -->
| Verb | Does | Example | CLI verb | Typed in |
| --- | --- | --- | --- | --- |
| `:send` | send text to a target | `:send @agents:blocked "yes"` | `tde send` | portal, tde cmd |
| `:new` | start a session | `:new notes` | `tde new` | portal, tde cmd |
| `:kill` | kill sessions | `:kill @sessions:notes` | `tde kill` | portal, tde cmd |
| `:rename` | rename a session | `:rename @notes journal` | `tde rename` | portal, tde cmd |
| `:switch` | switch to a session or agent | `:switch @web` | `tde switch` | portal, tde cmd |
| `:mode` | show one kind of row | `:mode agents` | `tde portal --mode` | portal, tde cmd |
| `:lens` | group the nav by a lens | `:lens status` | `tde nav --lens` | nav, tde cmd |
| `:cd` | print a feature's worktree directory | `:cd api-v2` | `tde cd` | tde cmd |
| `:yank` | copy the targets' paths | `:yank @web` | `tde yank` | portal, tde cmd |
| `:tmux` | run a tmux command | `:tmux display-message hello` | `tmux` | tde cmd |
| `:keys` | show every key | `:keys` | `tde keys --menu` | portal, nav, tde cmd |
| `:prune` | close every leftover of a removed worktree (prune! without asking) | `:prune` | `tde nav` | nav |
| `:edit` `:e` | open $EDITOR in the row's directory, or on a file in it | `:e Cargo.toml` | `tde portal` | portal |
| `:bookmark` | bookmark the row on a mark | `:bookmark` | `tde bookmark` | portal |
| `:project` | switch to a conversation's project | `:project` | `tde switch` | portal |
| `:copy-id` | copy a conversation's id | `:copy-id` | `tde conversation show` | portal |
| `:copy-resume` | copy a conversation's resume command | `:copy-resume` | `tde conversation resume --print` | portal |
| `:hide` `:unhide` | hide or unhide conversations | `:hide` | `tde portal` | portal |
| `:pin` `:unpin` | pin or unpin conversations | `:pin` | `tde portal` | portal |
| `:tag` | tag conversations (-tag removes) | `:tag review` | `tde portal` | portal |
| `:export` | export a conversation as markdown | `:export notes.md` | `tde portal` | portal |
| `:filter` | filter History | `:filter agent:claude` | `tde portal --view` | portal |
| `:group` | group History | `:group project` | `tde portal --view` | portal |
| `:sort` | sort History | `:sort started` | `tde portal --view` | portal |
| `:link` | link this checkout to a work item (no id: show the link) | `:link API-142` | `tde link` | context, tde cmd |
| `:unlink` | remove this checkout's link | `:unlink` | `tde unlink` | context, tde cmd |
| `:run` | run one of your actions on the row or the pane | `:run lazygit` | `tde run` | portal, nav, tde cmd, context |
| `:q` `:quit` `:close` | close | `:q` | `tde portal` | portal, nav, tde cmd, context |
<!-- verbs:end -->

The words after the verb are split on spaces, with `"…"` and `'…'` keeping spaces in
one word. Nothing else is special: no `$`, no globs, no escapes. `:tmux` passes its
words to `tmux` as argv, one word per argument, so `:tmux set-option -g @x "a b; c"`
sets `@x` to `a b; c`. A command is never handed to a shell. Outside tmux `:tmux` is
refused, since it would reach the default tmux server and not the line's.

The portal's History verbs (`:hide`, `:pin`, `:tag`, `:export`, `:filter`, `:group`,
`:sort`), `:edit` and `:q` act on the portal itself, so the CLI verb they map to is
`tde portal`.

## Switching inside or outside the multiplexer

A switch works from inside the multiplexer or from a plain terminal outside it. That
holds for every surface that switches: `⏎` in the portal, a jump in the nav, opening
an entry on the dashboard, `:switch` and `tde switch`, `tde jump`, `tde conversation
resume` and `tde new`.

- **Inside** a tmux or zellij client, the client moves to the target, as it always
  has (tmux `switch-client`, with `-c` when a key bind's `run-shell` names the client).
- **Outside** one (no `$TMUX`, no `$ZELLIJ`), there is no client to move, so the
  terminal attaches instead. A TUI closes first and gives the terminal back, then tde
  replaces itself with the attach, so nothing of tde stays underneath:

  | Multiplexer | Target | What runs |
  | --- | --- | --- |
  | tmux | session | `tmux attach-session -t <session>`, by its `$N` id or as `=<name>` |
  | tmux | window, pane | `select-window` (and `select-pane`) first, then `tmux attach-session -t <session>` |
  | zellij | session, tab, pane | `zellij attach <session>`: zellij cannot pick a tab or pane before a client is attached, so tde says so |

  A tmux target on a server of its own (`-L <name>`) is attached on that server.
- **Rex** switches its app (`session.select`), from inside a Rex block or outside it. A
  pane in another tab is shown by that tab's id: `rex focus` moves only the server's
  active tab, not the one the app shows. Needs Remote Control on in the app.
  Rex has no terminal client to attach, so with no Rex app connected to the server
  the switch fails, says to open the app, and gives the command to run then.

  The app takes actions from other programs only with **Remote Control** turned on
  (Rex: Settings > General > Remote Control). Without it every switch and jump fails
  with `Rex.app is not accepting actions`, which the nav shows on its status line.

  With more than one Rex app connected (an old one still running after an update),
  tde switches the one named by `$REX_CLIENT`, else the one showing the block tde runs
  in. Rex 1.0 apps take `session_id=`; tde falls back to `session=` for older ones.

  tde runs `rex` from `PATH`, else from `$REX_BIN_DIR`. Rex puts its CLI on `PATH`
  only inside its terminals, so a Rex key binding that runs tde (it runs on the
  server, with the server's `PATH`) needs its config to add the CLI's directory.

From a script, with no terminal to attach (standard input or output is not a tty),
`tde switch`, `tde cmd ':switch …'`, `tde jump` and `tde conversation resume` never
attach and never wait: they print the attach command alone on standard output, say
why on standard error, and exit non-zero. `tde new` from a script still only starts
the session, detached, as before.

## Targets

| Target | Names |
| --- | --- |
| `@pane` | the pane that had focus (`tde cmd`'s default) |
| `@sel` | the selection, else the cursor's row (the portal's default) |
| `@agents` | every agent |
| `@agents:blocked` | the agents that are blocked (any state works: `@agents:done`) |
| `@sessions`, `@sessions:<name>` | every session, the session called `<name>` |
| `@<name>` | the session or agent called `<name>` |

A line names its targets first, then its text: `:send @web @api "go on"`. With no
target, the line acts on its surface's own: the focused pane for `tde cmd`, the
selected rows in the portal.

## Completion

`Tab` completes the verb, then its arguments: a mode for `:mode`, a lens for `:lens`,
a grouping or sort for History, and the targets of `:send`, `:kill`, `:rename`,
`:switch` and `:yank`. Each target group shows how many it names, and each row shows
the target's state, its agent and host, and what it is asking.

Once the targets are typed, the rows are what the line acts on, under a header that
names them, with a line that says what `⏎` does:

```
 @agents:blocked · the agents this target sends to
 ? web              claude · host-a · Which ADR number for this?                  6m
 ? api-refactor     claude · host-b · Allow Bash: rm -rf dist/                    2m
 send "yes" to both? ⏎ sends to each after the send guard checks it is still blocked
───────────────────────────────────────────────────────────────────────────────────
:send @agents:blocked "yes"                2 targets · tab complete · ↑ history · esc cancel
```

Completion shows at most 6 rows above the line, and 3 at 60 columns and narrower.
The input is always one row: where the keys do not all fit beside what is typed,
whole hints are dropped, `↑ history` first, then `tab complete`. The targets count
and `esc cancel` stay as long as there is room for them:

### While the targets load

The line takes keys from its first frame. The targets (this machine's panes and
agents) are read on a worker: until they arrive the line's right side says
`sessions ⠹`, and past the verb the rows' place says `⠹ reading the sessions…`
rather than that a target names nothing. The rows fill in when they arrive, the
typed line kept. A line run before then that acts on a target or on the
multiplexer (`:send`, `:kill`, `:rename`, `:switch`, `:yank`, `:keys`, `:run`) says the
sessions are still loading and does nothing; other verbs run at once. A read that
fails says `targets not read: …` on the line.
`tde cmd LINE`, run from a shell, reads the targets first, as before.

## `:e [path]`

In the portal, `:e` with no path is `tde:edit` (`e`): `$EDITOR` in the directory of
the row under the cursor. `:e <path>` opens that file in `$EDITOR` instead:

| Typed | Opens |
| --- | --- |
| `:e Cargo.toml`, `:e src/main.rs` | a path relative to the row's directory |
| `:e %/Cargo.toml` | the same: `%` is the row's directory |
| `:e ~/notes.md` | a path under `$HOME` |
| `:e /path/to/file` | an absolute path |
| `:e %//x`, `:e ~//x` | the same as `%/x` and `~/x`: slashes after `%` or `~` change nothing |
| `:e "my notes.md"`, `:e my notes.md` | a name with a space, quoted or not |

- With several rows marked, `:e` uses the row under the cursor.
- A path is not confined to the row's directory: an absolute path, `~/…` and `..`
  open what the editor could open. Only completion is careful (symlinks, below).
- A quote opened and not closed is not part of the name: `:e "my notes` opens
  `my notes`.
- A row with no directory (a host, an agent with no working directory) says
  `<name> has no directory` and opens nothing.
- A path that does not exist opens `$EDITOR` on it as a new file, as vim does. tde
  does not create it.
- The editor is `$VISUAL`, else `$EDITOR`, else `vi`. It runs in the row's
  directory, with the path as one argument. The path never goes through a shell.
- The portal suspends while the editor runs. When the editor exits, the portal
  redraws with its keys and mouse back.
- Under `--fake` no editor starts: the line says what it would open.

`:e` is a portal verb. `tde cmd` runs in a one-line pane, which is no place for an
editor, so `tde cmd` does not take `:e`.

### Path completion

After `:e `, the rows over the line are the entries of the row's directory.
`Tab` puts the next one in the line, and `S-Tab` the one before.

- What follows the last `/` typed is matched fuzzily against the entries of the
  directory the path so far names: `:e src/mn` offers `src/main.rs`.
- Directories come first, and end in `/`. `Tab` on a directory puts no space after
  it, so the next `Tab` lists what is inside.
- Entries that git ignores are left out: `.gitignore` files from the directory up to
  the repository's root, the repository's `info/exclude` (in a linked worktree or a
  submodule, the one its `.git` file leads to) and your global excludes. Outside a
  git repository nothing is left out, as for git.
- Dotfiles are hidden until the part being typed starts with `.`. Then `.git/` is
  offered, as git does not ignore it. Only git's own ignore files are read:
  `.ignore` and `.rgignore` files are not.
- The whole of what follows `:e` is the path being typed, spaces and no-break
  spaces included, quoted or not: `:e my no` offers `my notes.md`, and so does
  `:e "my no`. `Tab` puts the name in the line as it is, so a quote you opened stays
  open and `:e` reads it as above.
- `%/`, `~/` and `/` complete the same way, from the row's directory, `$HOME` and
  the root.

Completion only reads, and only one directory at a time:

- It reads at most 2000 entries of a directory, so a huge one cannot stall the line.
  Every entry read counts, including ones git ignores, so a directory of ignored
  build output stops at 2000 too. In such a directory, an entry past the first 2000
  read is not offered: type its path.
- It reads each directory once per line. Typing more of a name filters what was
  read; only a change to the directory part of the path reads the disk again. A
  file created while the line is open shows on the next `:`.
- It never goes through a symlink that leads out of the tree the path started in.
  Such a link is offered by its name, but `Tab` into it says
  `<path>/ is a link out of this tree: not listed`.

Under `--fake`, completion lists an invented sample tree (`src/`, `docs/`,
`Cargo.toml` and so on) and reads nothing on disk.

## `:run <name> [target]`

Runs one of your [actions](actions.md) (`actions:` in the config) through
`tde run`. Without a target it runs on the cursor's row in the portal and the nav,
on the pane the context sidebar shows, and on the pane `tde cmd` was opened from.
`Tab` completes the names. An action that does not apply says why on the line
(`review: not for api: {mr} has no value here`) and runs nothing.

## History

Each line that reads is kept, run or not, so `↑` brings a mistyped one back to fix.
The history is one file, `cmd-history` in tde's state directory
(`$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else `~/.local/state/tde`), shared by
the portal, the nav and `tde cmd`: a line run in one is offered by `↑` in the others.
Each line is kept with its `:`, and the portal's and the nav's `:` show it without
one, since their prompt opens with it. It keeps the newest 500 lines; a line typed
twice in a row is kept once, and what another surface added meanwhile is kept, even
when two surfaces save at the same moment: a save reads, merges and writes under a
lock (`cmd-history.lock`, beside the file), one at a time. Under
`--fake` the history is kept in memory and never saved. A history file that does not
read (not UTF-8, no permission) is never overwritten: the line is kept in memory for
that run and the save says it did not happen.

## The send guard

`:send` types the text, then Enter, into each target in turn. Right before each send,
every agent target is read again from the status log (never a cached snapshot), and
it is sent to only while it is as it was when the line was typed:

- one that was blocked must still be blocked on the same message, since the same
  time: the check the portal's and the nav's cards make before an answer, from the
  same code;
- one that was not blocked (working, idle) must still not be blocked, so a line
  typed to a working agent never answers a permission prompt that came up since.

The preview under the completion says which check each send gets: `still blocked`,
`still not blocked`, or `unchanged` for a mix of both. A pane that runs no agent has
no check, and the preview says nothing of one.

A read that does not come back is a late read, as it is for a card: it waits at most
two seconds for one agent, and ten for the whole line, so a slow or hung status log
cannot hold the portal. The target is skipped (`it did not read in time`) and the
line goes on to the next.

A target that fails the check is skipped, nothing is sent to it, and the result line
names it and why:

```
sent to site-deploy, api-refactor · skipped web: it is asking something else now
```

| Why | Means |
| --- | --- |
| `it is asking something else now` | it is blocked on another message, or on the same text asked again later |
| `it is no longer blocked` | it went back to work, finished, or is gone |
| `it is asking something now` | it was not blocked when the line was typed, and is now |
| `its state cannot be read again` | the status log does not read: nothing is sent to an agent |

A target that runs no agent (a shell pane) has no state to read, and is sent to as
typed. The exit code of `tde cmd LINE` and `tde send` is 1 when any target was skipped or failed.
