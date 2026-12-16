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
| `on`, `auto` | The events it is [suggested](#suggestions-on-and-auto) on (`agent.done`, `mr.opened`, `pipeline.failed`, `plan.changed`): one key runs it. `auto: true` opens it on the event without asking, and without taking focus. `auto` needs `on`. |
| `menu` | The menus it is in besides what [`menus:`](#menus) lists: `[portal, nav, context]`. Unset: the portal's (when `menus.portal` is unset). `[]`: none. |
| `bind` | More [keys](#keys) that run it: `g` (after `prefix a x`, as `key`) or `{key: G, scope: nav}`. |

The name `none` is refused: under `keys:` it unbinds a key.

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
shell reads), `tmux run-shell`, `xargs sh -c`, `let`, `trap`, `alias`,
`.`/`source` and `fc`. Bash also evaluates arithmetic, and `$(…)` inside it, in
`[[ $TDE_FILE -eq 1 ]]`, `(( … ))`, an array subscript `a[$TDE_FILE]`, an
assignment to a `declare -i` variable, and in commands that take a variable name
(`printf -v "$TDE_FILE"`, `read`, `declare`, `unset`, `test -v`). Pass a value to
such a command as data (`sh -c 'nvim "$1"' sh "$TDE_FILE"`), or not at all.

**Actions need a POSIX shell.** They run through `sh -c`. On macOS and Linux that is
always there; Windows is not supported yet.

The checkout, branch and change are read with git, for rows on this machine only.
A row on another host runs there ([remote rows](#remote-rows)). In the portal git is read off the screen's thread: the menu opens at
once, an action that needs git shows `(reading git…)` until it has answered, and one
run before then opens when it has. `Esc` cancels it while it waits; if git has not
answered within five seconds it is not run, and the portal says so.

## Remote rows

An action on a row of another host runs on that host. tde picks the way from what
is already set up, and never connects to a host to find out. The row's host, as
tde names it, must be a host label `rex hosts` lists or a `Host` name in the ssh
config:

1. **Rex**, when the row is in a Rex session and `rex hosts` lists the host's
   label. The command goes to that server through its API (`rex -S <host> api
   call … session.new_layer`, or `session.new_split` for `open: split`), as a list
   of arguments in JSON. It opens in the row's session there, in its directory.
   tde uses the API rather than `rex run` so that `open` keeps its meaning (a
   floating layer or a split), and so that no shell on the host reads the
   command again.
2. **ssh**, when the ssh config (`~/.ssh/config`, and the files it `Include`s)
   names the host on a `Host` line. Patterns (`Host *.example.com`) and `Match`
   conditions are not read, and neither is a host name typed nowhere: add a
   `Host my-host` entry. tde runs `ssh -t -- my-host …`, opened where `open` says,
   as on this machine. This is also the way for a tmux or zellij row: Rex can
   only open in a Rex session, so a tmux row on a host only Rex knows is hidden.
3. **Anything else hides the action**: `my-host is neither a Rex host nor a Host
   in the ssh config`.

Over ssh, the script `sh` runs on the host is `cd -- '<dir>' || exit 1`, a
newline, then the line it runs here: the variables set and exported, then your
template, unchanged. ssh hands its command to the login shell on the host, which
may be sh, bash, zsh, fish, csh or tcsh, and they quote differently. So the script
never crosses as text: each byte goes as a `printf` octal escape, and a fixed
`sh -c 'exec sh -c "$(printf "$1")" sh'` on the host turns them back into the
same bytes and runs them. That needs only POSIX `sh` and `printf` there. Values
cross only inside the script, single-quoted, never in ssh's environment.
`tde run --print` shows the whole `ssh` line. On a Rex row it shows the line Rex
runs, and says on standard error which server, session and directory.

What a remote row gives and hides:

- `{host}` is the row's. A host that is not a plain name (letters, digits and
  `. _ - @ :`, not starting with `-`) hides the action and never reaches ssh. A
  Rex row whose ids name another host is hidden too.
- `{worktree}` and `{branch}` come from the snapshot, the worktree the row's
  session is in. No git runs on the host. Without one, an action that needs them
  hides.
- `{repo}` and `{mr}` need git there, so they hide the action (unless `--set`
  gives them). So does a `when` with `in`, `remote` or `files`.
- `{file}` and `{plan}` come from `--set`, as everywhere.

The directory is the snapshot's worktree, else the row's directory. A row with
neither hides the action: it never runs wherever the login lands. If the
directory is gone on the host, the command does not run.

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
  `key`. In tmux it opens the which-key again, listing your actions' keys.
- **A key of yours** in the portal, the nav or the sidebar, or with no prefix
  ([keys](#keys)).
- **The nav's and the sidebar's menus**, listed by the key menu ([menus](#menus)).
- **`tde run <name> [--target …]`** from a shell.

## Menus

`menus:` says what each surface's menu shows and in what order: sections, each an
optional `title` and its `items`. An item is one of your actions or a built-in by
its name.

```yaml
menus:
  portal:
    - items: [lazygit, tde:switch, tde:rename]
    - title: session
      items: [tde:kill, tde:copy-path]
```

| Surface | Built-ins it can hold |
| --- | --- |
| `portal` | `tde:switch` `tde:new` `tde:rename` `tde:kill` `tde:edit` `tde:copy-path` `tde:bookmark` `tde:send` `tde:command` |
| `nav` | none yet |
| `context` | none yet |

- **With no `menus:`** the portal's actions menu is what it was: the built-ins in the
  order above, then every action whose `menu:` is unset or names `portal`.
- **A surface you set shows exactly its sections.** A built-in you leave out is
  hidden, its letter with it (`a a`, send to agent, is gone when `tde:send` is). A
  built-in keeps its letter wherever you put it; your actions take their `key`, else
  the next free digit. A `title` is drawn above its section in the side panel.
- **`menu: [nav, portal]` on an action appends it** to those menus, after what
  `menus:` lists there. An action `menus:` lists already stays where `menus:` puts it.
- **The nav and the context sidebar have no menu of their own yet.** Their menu,
  `menus.nav` or `menus.context` (and `menu: [nav]`), is listed in the key menu
  (`prefix a ?`, `tde keys`) as `:run <name>`, and `:run` there completes those
  names first, in that order. A key of yours there (below) runs one at once.
- History's menu is its own and does not change.

A name that is not an action, a built-in the surface's menu does not hold, or an
item listed twice is an error with its file, line and column.

## Keys

A key runs an action in one scope. Write it under `keys:`, or on the action as
`key` and `bind:`.

| Scope | Under `keys:` | Where the key works |
| --- | --- | --- |
| `global` | `keys.global` | from any pane, after `prefix a x` (as `key`) |
| `root` | `keys.root` | from any pane, no prefix: the multiplexer's root table |
| `portal` | `keys.normal` | the portal, normal mode, on the cursor's row |
| `nav` | `keys.nav` | the nav, on the cursor's row |
| `context` | `keys.context` | the context sidebar, on the pane it shows |

```yaml
keys:
  global: {g: lazygit}      # prefix a x g
  root: {M-g: lazygit}      # M-g in any pane
  normal: {G: lazygit}      # the portal's own keys, now with one of yours
  nav: {G: lazygit}
actions:
  - name: review
    run: tuicr {mr}
    bind: [r, {key: R, scope: nav}, {key: C-k, scope: root, override: true}]
```

`keys.normal` and `keys.nav` are the maps that already rebind the portal's and the
nav's own keys: a value with a `:` (`tde:kill`, `nav:toggle`) or `none` is tde's, a
bare name is one of your actions. Each takes one key.

- **One key, one action** in a scope: two entries on the same key in one scope are
  an error. The same key in two scopes is fine. `keys:` comes first, then each
  action's `key` and `bind:` in config order.
- **A key under `keys:` replaces what tde binds there,** as `keys.normal` always
  has: `keys.nav: {j: lazygit}` takes `j` from the nav's down (`↓` still moves).
- **The same key on the same action twice** (`key: g` and `bind: [g]`) is one
  binding.
- **A `bind:` on a key tde binds by default is refused** unless it says
  `override: true`, when the config loads, with its file, line and column:
  `bind: [{key: o, scope: nav}]` fails with `o is the nav's nav:go`. A key that
  starts one of tde's (`g` in the portal starts `gg`) counts. Your own
  `keys.normal` and `keys.nav` entries count too: `keys.nav: {o: none}` frees `o`.
- **Digits answer a blocked agent's card** in the portal and the nav, so
  `keys.normal` and `keys.nav` refuse one of your actions on a digit (`"1": lazygit`).
  A built-in there still loads (`"1": tde:down`). A `bind:` with `override: true` takes it,
  and runs your action only when no card is open: an open card answers first. In
  the sidebar a digit is a count (`3gt`), refused there without `override` too.
- **`none` unbinds tde's own key** under `keys.normal`, `keys.nav` and
  `keys.context` (`keys.context: {r: none}`), which frees it for a `bind:`. tde binds
  nothing of its own in `global` and `root`, so `none` there is an error: remove the
  action's `key` or `bind:` instead.
- **No preset binds `C-h` `C-j` `C-k` `C-l`** (decision 57): pane navigators own
  them. A `bind:` outside `global` may take one only with `override: true`.
- **The multiplexer prefix** (`keys.prefix`) is never bound, override or not.
- In the portal your keys work in normal mode; in search a letter is typed.

`tde keys` lists every key of yours with its scope, the which-key and the key menu
(`prefix a ?`) list them, and the portal's `?` and the nav's `?` list the keys that
work there. `tde keys export` binds `global` and `root`; the others are tde's own.
`tde keys --check` reports a `root` key the multiplexer's root table holds, and a
key of yours inside a surface that the multiplexer takes first:

```text
  M-g        keys.root.M-g    collides with bind-key -n M-g display-popup lazygit (/path/to/tmux.conf:2)
```

## Presets

`tde configure actions` (and the actions section of a full `tde configure`) offers a
preset for each of these tools on the PATH, and adds the ones you check under
`actions:`. A preset is not offered again when `actions:` has its name (also with
`-` read as `_`), or an action whose `run` starts with the preset's tool (below):
`review: tuicr --theme dark` counts as tuicr, and so does a path to it with or without
`.exe` (`'C:\tools\tuicr.exe'`). Once added it is yours to edit.

| Preset | Needs on the PATH | `run` | `when`, `on` | `key` |
| --- | --- | --- | --- | --- |
| `tuicr` | `tuicr` | `tuicr` | `in: repo` | `t` |
| `lazygit` | `lazygit` | `lazygit -p {worktree}` | `in: repo` | `g` |
| `gh-dash` | `gh`, with the dash extension (`gh extension list` names `gh-dash`) | `gh dash` | | `d` |
| `glab-ci` | `glab` | `glab ci view` | `remote: [gitlab]`, `on: [pipeline.failed]` | `c` |
| `lazydocker` | `lazydocker` | `lazydocker` | | `D` |
| `plannotator` | `plannotator-tui` | `plannotator-tui {plan}` | `on: [plan.changed]` | `p` |

`plannotator` stays hidden until something gives `{plan}` a value, which today is only
`tde run plannotator --set plan=PATH`; configure says so beside it.

Each opens as a popup (the default, so the entry does not say `open`). The keys are
after `prefix a x` (`a` being tde's sub-prefix, the first key of `keys.nav_toggle`;
configure writes the one you have); none is a letter the portal's actions menu reads
itself, and none takes a key with `override`. The presets are data
in the repo (`crates/tde-core/data/action-presets.yaml`), loaded and checked by the
same rules as your `actions:`.

**tmux binds.** Run inside tmux, configure reads the prefix table (`tmux list-keys
-T prefix`) only: a root-table bind pressed without the prefix, such as `bind -n M-g`,
is not imported, nor is any other table. Outside tmux it says it imports no keys. A
bind opens an offered tool when it is a `display-popup`, `new-window`, `split-window` or `run-shell` whose shell
command, past the flags, starts with the tool's words, whole: `tuicr`, `lazygit`,
`gh dash`, `glab ci`, `lazydocker`, `plannotator-tui` (after `exec`, `env`,
`NAME=value`, or `&&` and `;`; a path such as `/usr/bin/tuicr` counts). `tuicr-foo`,
`echo tuicr` and `gh dashboard` do not. It lists them, and asks whether the presets you add take those
keys: `prefix P` running `display-popup -E tuicr` gives the tuicr action `key: P`, so
it runs as `prefix a x P`. Your tmux bind is left as it is.

A key that another action's `key` or `bind:`, or `keys.global`, already holds, or a
letter the portal's actions menu reads itself (`prefix e` would be its `$EDITOR`), is
not taken. The action keeps the preset's own key instead, or, when that is held too, is
added with no key; configure says which, and never adds `override`. Each entry is
loaded back with the strict loader before it is kept.

Without a terminal nothing is asked and no preset is added: `tde configure actions
--dry-run` lists the presets it would offer.

## Suggestions: `on` and `auto`

An action with `on:` is offered when one of its events happens in a pane it applies
to. The nav's footer shows it first, `! review api`; the status bar shows it beside
the count, `! review · agent.done · api` (`! review` when narrow). Nothing moves:
neither the cursor nor focus.

```yaml
actions:
  - name: review
    run: tuicr
    on: [agent.done]
  - name: ci
    run: glab ci view
    on: [pipeline.failed]
    auto: true
```

| Key | Where | Runs |
| --- | --- | --- |
| `!` | the nav (`nav:suggested`, rebind under `keys.nav`) | the newest suggestion, on its own row |
| `prefix a !` | any pane, after the [sub-prefix](config.md#the-sub-prefix-prefix-a) | the same: `tde run --suggested` (the built-in `tde:suggested`) |

The events come from the hook event log:

| Event | Written by |
| --- | --- |
| `agent.done` | an agent's finished turn, from its hooks or Rex (`tde setup`) |
| `mr.opened`, `pipeline.failed`, `plan.changed` | `tde hook tde <event>`, from whatever knows: a git-spice or git hook, a CI wrapper, a plan tool, a forge tool where the native CLI has no hook |

```sh
tde hook tde mr.opened        # in the pane (or directory) it is about
tde hook tde pipeline.failed
```

`tde hook tde` records the pane it runs in (`$TMUX_PANE`, `$REX_BLOCK`,
`$ZELLIJ_PANE_ID`) and its directory. Outside a pane, the event goes to a pane of
yours in that directory. An event name it does not know is refused with exit 2, so a
typo shows once instead of never suggesting anything. Unlike an agent's `tde hook`,
it fails when the log cannot be written.

Which ones show:

- **Per pane and event, the newest.** A `mr.opened` and a later `agent.done` in one
  pane are both offered. A second `pipeline.failed` replaces the first, as a new
  suggestion, offered even if the first was dismissed. The same event within 10
  seconds is one occurrence reported twice (a hook and Rex reporting one turn).
- **They go when the pane moves on.** An `agent.done` goes when the agent starts a
  turn or blocks; every event of the pane goes when its session starts or ends. A
  notice (`mr.opened`, `pipeline.failed`, `plan.changed`) outlives the agent's next
  turn. Else each stands for 30 minutes, or until dismissed.
- **Only where it would run.** An action whose `when` does not hold on that row, or
  that names a variable with no value there, is not suggested: never run empty.
- **Once acted on or dismissed, it is gone everywhere.** `!` and `prefix a !` record
  it once the multiplexer opened it (one it refuses is offered again), `tde run
  --suggested --dismiss` at once: a file per suggestion under `actions/seen/` in tde's state
  directory, which the nav and the status bar both read.

Outside a pane, an event goes to a pane of yours whose directory is the event's or
holds it: the deepest, then the one active last.

`prefix a !` runs the newest suggestion when you press it. If a newer event came in
since the status bar drew, that is the one it runs, not the one the bar showed.

Suggestions are worked out when the nav or the status bar reads the event log,
which the daemon wakes them for. With neither running, nothing is suggested.

**`auto: true`** opens the action on its event instead of offering it, beside the
event's pane:

- **Once**, by the first surface to see the event (it claims `actions/auto/<id>` in
  the state directory), and only for an event under two minutes old; an older one
  is suggested as usual.
- **At most once per row every five minutes.** An event repeated sooner is
  suggested, not opened again.
- **Only from the nav and `tde status --follow`.** A one-off `tde status --line` or
  `--json`, as a script runs it, never opens anything.
- **Without focus:** in tmux a split with `-d`, and a popup as a background window
  (`new-window -d`), since a popup always takes the client; in Rex a layer or split
  with focus off. A Rex layer is drawn over the view, but your keys stay in the
  pane you were typing in. zellij cannot open a pane without focus, so there an
  `auto` action is only suggested.
- **Only on an event a hook reported:** an agent's hooks (`tde setup`) or `tde hook
  tde`. An `agent.done` read from Rex's program status comes from the terminal's
  output, which anything printed there can forge, so it is only suggested. An agent
  in Rex with tde's hooks reports the same turn from its hook too, and that opens it.
- **A failed open** is written to `actions.log` in the state directory. One that
  fails before the action is started (its check, or starting `tde run`) is
  suggested instead. Once `tde run` has started, the suggestion is recorded as
  acted on: a multiplexer refusing it after that is only logged, and it is not
  offered again.

Any process running as you, an agent included, can write these events with `tde hook
tde`, and so open an `auto` action. Give `auto` to actions that are safe to open
unasked. The log line only says which event happened and in which pane: the row an
action runs on and every value it gets come from the multiplexer and git, never from
the line.

## `tde run`

```sh
tde run                                   # every action, and whether it applies here
tde run lazygit                           # run it on the pane you are in
tde run review --target web               # on a session or agent, by name
tde run review --target %3                # on a tmux pane
tde run notes --set file=src/main.rs      # give a variable a value
tde run review --print                    # the line it would run, values included, and nothing else (the ssh line on a remote row)
tde run lazygit --here                    # in this terminal, whatever open says
tde run --suggested                       # the newest suggestion (prefix a !), on its own row
tde run --suggested --dismiss             # drop it without running it
tde run --suggested --beside %3           # open it beside tmux pane %3 (what prefix a ! passes)
tde run ci --no-focus                     # open without taking focus, as auto does
tde run --fake --target web               # the built-in sample data and a recording multiplexer
```

`--suggested` runs on the suggestion's own row, so it takes no `--target`: name the
pane it opens beside with `--beside`.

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

In tmux, `tde keys export tmux` binds the keys in a `tde-actions` table. `x` in
the `tde-nav` table opens the which-key over them (`tde keys --which-key
--actions`) and replays the key you press there; a key it cannot replay leaves `x`
a plain `switch-client -T tde-actions`. A `root` key is bound with `-n`:

```
bind-key -T tde-actions g run-shell -b "tde run lazygit --target '#{pane_id}'"
bind-key -n M-g run-shell -b "tde run lazygit --target '#{pane_id}'"
```

In Rex the export binds `ctrl+b>a>x>g` (and a `root` key as itself, `alt+g`) to an
action named `tde_run_lazygit`, which tde does not define. It prints how after the binds: a floating layer running
`tde run lazygit --here`. That float runs on its own directory, not the pane you
pressed the keys in; use `:run` from a surface for another row.
