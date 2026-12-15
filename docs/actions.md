# Actions

Your own tools (lazygit, tuicr, `gh dash`, lazydocker ...) opened on the row you
picked or the pane you are in, with its directory, branch and change put into the
command for you. Declare them under `actions:` in the config file; tde never writes
that file.

```yaml
actions:
  - name: lazygit
    run: lazygit -p {worktree}
    when: { in: repo }
    key: g                      # prefix a x g
  - name: review
    run: tuicr {mr} --branch {branch}
    when: { remote: [github, gitlab] }
    open: split
  - name: notes
    run: nvim {file}            # hidden until something gives {file} a value
```

| Field | What it is |
| --- | --- |
| `name` | Letters, digits, `-` and `_`. What `:run` and `tde run` take. Unique across the config and its drop-ins, also with `-` read as `_` (Rex names its action `tde_run_<name>` with `_` for `-`, so `lazy-git` and `lazy_git` would collide). |
| `run` | The command line: a simple one with variables in braces, or any shell that reads them as `"$TDE_FILE"` (below). |
| `when` | Where it applies. Every part set must hold; with none set it applies everywhere. |
| `open` | `popup` (the default) or `split`. |
| `key` | One key after `prefix a x`. Two actions may not share one. In the portal's actions menu, a key the menu reads itself (`q`, `j`, `k`, or a built-in item's letter) gives the action a digit there instead. |
| `on`, `auto` | The events it is suggested on (`agent.done`, `mr.opened`, `pipeline.failed`, `plan.changed`). Checked when the config loads; nothing acts on them yet. `auto` needs `on`. |

A drop-in in `config.d/` that names an action already declared replaces that action
whole; a new name is added ([drop-ins](config.md#drop-ins-and-merge-rules)).

## Variables

| Variable | In the environment | Its value |
| --- | --- | --- |
| `{worktree}` | `TDE_WORKTREE` | The top of the git checkout the row's directory is in |
| `{repo}` | `TDE_REPO` | `owner/name` from the checkout's `origin` |
| `{branch}` | `TDE_BRANCH` | The branch checked out there |
| `{mr}` | `TDE_MR` | The number of the branch's change request, as git-spice knows it |
| `{file}`, `{plan}` | `TDE_FILE`, `TDE_PLAN` | Only what `--set` gives |
| `{host}` | `TDE_HOST` | The row's host |

**A variable with no value hides the action.** It is never run with an empty one:
the actions menu leaves it out, and `:run` and `tde run` say which variable is
missing. An empty value counts as missing, `--set mr=` included.

Where the values come from today:

- `{mr}` comes only from git-spice's record of the branch (`git-spice log`), read on
  this machine. tde asks no forge for it, so a branch git-spice does not track has
  none: `--set mr=36` gives it one.
- `{file}` and `{plan}` come only from `--set`. No surface picks a file or a plan
  for them yet, so an action that needs one is hidden in the menus.
- `--set worktree=…` is also the directory the action runs in.

**Two ways to write `run`.** tde never reads your template as shell. It puts every
variable the action uses in the environment, then appends your template as written.
The line `sh -c` runs, whatever your login shell is, starts with a prefix tde writes:

```sh
TDE_WORKTREE='/path/to/api'; TDE_FILE='src/main.rs'; export TDE_WORKTREE TDE_FILE;
nvim "$TDE_FILE"
```

Each value is single-quoted there, so a branch named `x; rm -rf ~` or a file named
`$(reboot)` is only data. `tde run <name> --print` shows the whole line.

1. **A simple command line may use `{file}`.** `lazygit -p {worktree}`,
   `tuicr {mr} --branch={branch}`. Each placeholder is replaced by its
   single-quoted value. Every other character in such a template must be a letter,
   a digit, a space, a tab, a newline or one of `- _ . / : = , @ % + ; & | < >`,
   and `<<` is not allowed. Anything else (a quote, `$`, `\`, a backtick, `[ ]`,
   `( )`, `{ }`, `#`, `~`, `!`, `*`, `?`, `^`, a non-ASCII or control character)
   is shell syntax. The shell would read a value placed beside it by rules of its
   own, so a template with both is refused when the config loads, with its line and
   column.
2. **Anything with shell syntax uses `"$TDE_FILE"`.** A template with no `{…}`
   placeholder may be any shell. It reads its values from the environment:

   ```yaml
   - name: lines
     run: echo "$(wc -l < "$TDE_FILE")"
   - name: where
     run: |
       cat <<EOF
       on branch $TDE_BRANCH
       EOF
   ```

   **Always double-quote** `"$TDE_FILE"`. Unquoted, the shell splits the value on
   blanks and expands `*` in it.

`{{` and `}}` are literal braces, and `${HOME}` is the shell's own. They count as
shell syntax next to a placeholder.

**A variable is needed when the template names it,** as `{file}` or as `TDE_FILE`
anywhere in its text. tde does not parse the shell to check: a `TDE_FILE` in a
comment still counts, and still hides the action when `{file}` has no value.

**Some commands run their argument as code.** Neither form helps then. `eval`,
`sh -c`, `bash -c`, `ssh my-host …` (ssh joins its arguments into a line the far
shell reads), `tmux run-shell`, `xargs sh -c`, `let`, `trap`, `alias`, `.`/`source` and
`fc`. Bash also evaluates
arithmetic, and `$(…)` inside it, in `[[ $TDE_FILE -eq 1 ]]`, `(( … ))`, an array
subscript `a[$TDE_FILE]`, an assignment to a `declare -i` variable, and in commands that take a variable name
(`printf -v "$TDE_FILE"`, `read`, `declare`, `unset`, `test -v`). Pass a value to
such a command as data (`sh -c 'nvim "$1"' sh "$TDE_FILE"`), or not at all.

**Actions need a POSIX shell.** They run through `sh -c`. On macOS and Linux that is
always there; Windows is not supported yet.

The checkout, branch and change are read with git, for rows on this machine only.
A row on another host gets `{host}` and what its row says, so an action that needs
git hides there. In the portal git is read off the screen's thread: the menu opens at
once, an action that needs git shows `(reading git…)` until it has answered, and one
run before then opens when it has. `Esc` cancels it while it waits; if git has not
answered within five seconds it is not run, and the portal says so.

## `when`

| Key | Holds when |
| --- | --- |
| `in: repo` | the directory is in a git checkout |
| `in: worktree` | it is in a linked worktree (`git worktree add`), not the main clone |
| `remote: [github, gitlab]` | `origin` is on one of these forges: its host names it (`github.com`, `gitlab.example.com`), or git-spice is told the forge is there (`spice.forge.gitlab.url`, for a self-hosted GitLab) |
| `files: [Cargo.toml, "*.go"]` | each name or glob (`*`, `?`, `/` between directories) is at the top of the checkout |
| `kind: [session, agent, mr, ...]` | the row is one of these: `session`, `agent`, `mr`, `project`, `worktree`, `pane`, `conversation`, `work_item`, `host`. `mr` means the branch has a change request. |
| `state: [done, blocked, error]` | the row is in one of these states |

## Where actions show

- **The portal's actions menu** (`Tab`, `tde:actions`): after the built-in items,
  the actions that apply to the cursor's row. Each takes its own `key` when that
  letter is free there, else the next free digit.
- **`:run <name>`** on the command line of the portal, the nav, the context sidebar
  and `tde cmd`. It runs on the cursor's row, the pane the sidebar shows, or the pane
  `tde cmd` was opened from (`:run <name> <target>` names another). `Tab` completes
  the names.
- **`prefix a x` then its key**, from any pane: `tde run <name>` on that pane.
  `prefix a x` is listed by the which-key and the key menu once an action has a
  `key`.
- **`tde run <name> [--target …]`** from a shell.

## `tde run`

```sh
tde run                                   # every action, and whether it applies here
tde run lazygit                           # run it on the pane you are in
tde run review --target web               # on a session or agent, by name
tde run review --target %3                # on a tmux pane
tde run notes --set file=src/main.rs      # give a variable a value
tde run review --print                    # the line it would run, values included, and nothing else
tde run lazygit --here                    # in this terminal, whatever open says
tde run --fake --target web               # the built-in sample data and a recording multiplexer
```

It exits 1, and runs nothing, when the action is unknown or does not apply. Outside
a multiplexer pane, `@pane` is this directory; inside one that tde cannot read, it
says so rather than run here.

From `:run` in the nav, the context sidebar or `tde cmd`, the action is checked
first, then opened by a `tde run` left running. What goes wrong after the check, the
multiplexer refusing to open it say, is appended to `actions.log` in tde's state
directory (`$TDE_STATE_DIR`, else `~/.local/state/tde`).

## Where it opens

| | `open: popup` | `open: split` |
| --- | --- | --- |
| tmux | `display-popup` | `split-window -h` beside the pane |
| Rex | a floating layer | a split beside the block |
| zellij | a floating pane | a pane to the right |
| none | this terminal | this terminal |

tmux cannot open a popup over a popup, so an action run from inside one (from the
portal in its popup, say) takes the popup's place instead.

In tmux, `tde keys export tmux` binds the keys in a `tde-actions` table:

```
bind-key -T tde-nav x switch-client -T tde-actions
bind-key -T tde-actions g run-shell -b "tde run lazygit --target '#{pane_id}'"
```

In Rex the export binds `ctrl+b>a>x>g` to an action named `tde_run_lazygit`, which
tde does not define. It prints how after the binds: a floating layer running
`tde run lazygit --here`. That float runs on its own directory, not the pane you
pressed the keys in; use `:run` from a surface for another row.
