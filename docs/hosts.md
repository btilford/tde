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

## `tde observe --host`

`--host` takes a configured name and reaches ssh as that host's `ssh:` target. A name
that is not configured passes through as an ssh alias, as before. The last list kept
for a down host is per ssh target, so the name and the target share it.

Not here yet: `import rex` (Rex has no host listing the importer can read), and any
use of hosts by the portal, the dashboard or `tde snapshot`.
