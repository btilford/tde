# Hosts

Hosts of your own, by name. This is the first part of remote hosts: the config and the
commands that read it. Nothing opens a connection yet except `tde observe --host`; the
snapshot, the cache and the portal read hosts in later stories.

```yaml
hosts:
  vps:
    ssh: me@vps.example.com    # what ssh is given; default: the name
    profile: vps               # a tag for the kind of host
  nas: {}                      # reached as `ssh nas`
```

This machine is implicit: it is never listed under `hosts:`.

A name and an `ssh` target may not be empty, hold a space or a control character, or
start with `-`: ssh would read that as an option, so tde refuses the config instead of
passing it on. Config drop-ins merge `hosts` by name, as they do the other maps.

## `tde host list`

```sh
tde host list           # this machine first, then each host
tde host list --json    # {"hosts": [{"name", "local", "ssh", "profile"}]}
```

```text
laptop  this machine
nas     ssh nas
vps     ssh me@vps.example.com  [vps]
```

## `tde host import ssh`

```sh
tde host import ssh                  # reads ~/.ssh/config and the files it includes
tde host import ssh --file FILE      # another ssh config
```

Prints `hosts:` YAML for the `Host` names the ssh config has and `hosts:` does not.
Patterns (`*`, `?`) and negations are left out, as are names with a character outside
letters, digits, `.`, `_` and `-`. Names are quoted, so `yes` stays a string. Like
`tde bookmark export`, it prints and never writes your config: paste what you want.

## `tde host refresh`

```sh
tde host refresh            # ask every host in the config
tde host refresh vps nas    # ask these (a name the config lacks goes to ssh as it is)
tde host refresh --json     # {"hosts": [{"name", "up", "via", "items", "why", ...}]}
```

Asks each host over ssh for `tde snapshot --json` and keeps the answer in
`remote/` under the state directory (one small file per host, owner-only). A host
without `tde` gives its tmux sessions through plain ssh instead (`via tmux`): thinner,
but it needs nothing installed there. Hosts are asked at once, and each gets 2 s,
connect included. One that does not answer is reported down with why, and with the
age of its last answer; nothing waits on it. ssh never asks for a password or a host
key here (`BatchMode`), so a host that needs one is down until your ssh can reach it
without asking.

```text
vps  up    42 items via tde
nas  down  no answer in 2 s (last answer 3h ago, 40 items)
```

What is kept is names and state, not what anything logged: saved conversations are
dropped, and an agent's last message and a pane's title are cleared before the file
is written, and a git remote loses the user and password of its URL. A host on another `tde-proto` version is named with both versions
(`tde-proto version 2 on the host, 1 here`) and not read.


## `tde host install`

`tde host install <host>` puts the `tde` that is running on a host, in `~/.local/bin/tde`,
and upgrades the one there. It asks the host what it is (`uname -sm`) and goes on only
when that is the same system and architecture as this machine, since the running binary
is the only build there is (there is no release pipeline yet, so no other target and no
Windows host). The file goes over `scp` to `~/.local/bin/tde.new`, and is moved over
`tde` only after it has run `tde --version` on the host and said this version: a copy
that does not run there (an older libc, say) is removed and the `tde` already there is
left alone. It then checks that a plain `tde` on the host finds it, and says if not:
`tde host refresh` asks with a plain `tde`, so `~/.local/bin` has to be on the `PATH`
that ssh commands get. A host that is not a plain name (a leading `-`, a space, a `:`)
is refused. The commands are fixed text; nothing the host says is run.

A host whose `tde-proto` version is not the one here is shown as down with that
reason, and the reason says to run `tde host install` again.

### One connection per host

ssh keeps one connection per host open (`ControlMaster=auto`, `ControlPersist=60`),
so the next ask of a host, from this process or another, is a command on a
connection that is already there and not a new handshake. The sockets live in
`<state dir>/ssh`, a directory tde makes private (`0700`). It is not used, and ssh
connects each time as before, when it cannot be trusted: it is a link, group or others
can reach it, another user owns it, its path has a space or `%` in it, or it is too
long to leave room for a socket's name (about 60 characters). The connection closes by
itself a minute after the last ask. Your `~/.ssh/config` is not touched, and a
`ControlPath` of your own for a host is overridden for tde's asks only.

## In the portal

`tde portal` asks each host of the config on its own worker, as it opens, and shows
the local rows at once. A `hosts` chip in the header stays while any host is out.

- **Until a host answers**, its rows are the ones kept from its last answer
  (`tde host refresh` keeps them too), shown as loading and quiet: a kept row never
  says something needs you.
- **A host that answers** shows what it said, and the answer is kept.
- **A host that does not** shows its kept rows as a cache, under a banner that
  names how old they are:

  ```text
  ✗ 1 host unreachable · showing cache from 3h ago
  ✗ 2 hosts unreachable · showing cache (nas 3h ago, vps 2d ago)
  ```

  why it did not answer is printed once you leave the portal. A host with nothing
  kept and no answer shows no rows.

Rows arriving never move the row under the cursor: it stays on its item whatever a
host adds above or below it. Of a host the portal lists its sessions, windows,
panes and agents; its conversations, projects and worktrees stay on it.

What a host sends is checked before anything of it is shown or kept, because it
comes from another machine. A host is shown under the name the config gives it, whatever it calls itself:
its hostname, which two machines can share, is written over in its items and ids.
An answer is refused whole, and said to be not valid, when it names no host or more
than one, has an item on any other host, has an id that is not its own host's
(`session:<host>:<key>`), has an id or host with a control character, would not build
a graph, or when the config's name for the host is this machine's or has a colon. Free text (names, directories,
commands, titles) is cleaned, edges that leave the host's own items are dropped,
and an id sent twice is kept once. A refused answer is never kept, and a kept one
that no longer passes is as good as none. A host's items are not given to this
machine's multiplexer bridge.

### Asking a host again

`C-r` in normal mode (`tde:retry-hosts`, rebindable) asks a host again, now. On a row
of a host other than this machine it asks that host; on any other row it asks every
host that is down; with none to ask it says so. While a host is asked again its kept
rows show as loading, as at the start, and the header's `hosts` chip spins. If it
fails again, why is said again once the terminal is back; if it answers, the rows are
what it said. A host whose read is still out is left to it. In insert mode `C-r` is
still fzf's History tab.

### Opening a host's session

Enter on a session of a host opens it through ssh and the host's own tmux
(`ssh -t -- <target> tmux new-session -A -s <name>`), where `<target>` is the host's
`ssh` value:

- Inside tmux it opens in a new window of this tmux, named `<host>:<name>`. tmux is
  then nested, so press your prefix key twice to reach the tmux on the host. That is
  said once, when the portal closes.
- Outside a multiplexer the terminal runs that command when the portal closes.
- A host that is down says `host <name> is down: <why>`, and one that has not
  answered yet says so. Neither runs ssh: the portal already knows.

The session's name comes from the host and goes to the host's shell and into a tmux
window title, so only a plain name opens: letters, digits and `_ - + = , @ %`. Any
other name is refused, not quoted, because the shell on either end may not read POSIX
quoting. tmux runs ssh directly, with no shell, and the window title is built from
that name with tmux's format characters escaped. Only a session opens. A window, a pane or an agent of a host says to open
its session, and the session of a host that runs Rex or zellij is not opened yet.

From inside Rex, a session, window or pane of a host that runs Rex opens on that
host's Rex server (`rex -S <label> do session.select …`). The label is the host's
entry in `rex hosts`: the name the config gives the host, else its `ssh` value, else
the part of that after an `@`. A host that `rex hosts` does not list says so. The id
the host sent must be the shape of a Rex one (`rex/session:<id>`, with `window:<id>` or
`block:<id>` after it for those), each id made of letters, digits and `_ . -`, or it
is refused: a part that does not start as its kind of id, such as one starting with
`-`, would be read by `rex` as an option. A tmux
session of a host opened from Rex opens in a new window of that Rex, running the same
`ssh -t … tmux new-session -A -s <name>` as in tmux (the host need not run Rex), and a
name a shell could read as more is refused. Any open from zellij says it is not built
yet. Rex needs a connected app to select in, and says so when there is none.

## `tde observe --host`

`--host` takes a configured name and reaches ssh as that host's `ssh:` target. A name
that is not configured passes through as an ssh alias, as before. The last list kept
for a down host is per ssh target, so the name and the target share it.

Not here yet: `import rex` (Rex has no host listing the importer can read), and any use of
the kept snapshots by the dashboard or `tde snapshot`. In the portal, the screenshots are not here yet.
