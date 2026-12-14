# Observe

`tde observe` opens the logs or metrics of a service in a pane, without remembering
the command (decision P7, story tde-observe). It finds the sources a host has, shows
the command it wrote for the one you pick, and opens it beside you. tde writes the
command and the pane runs it; tde keeps nothing (principle 7).

```sh
tde observe api                     # sources of `api` on this machine
tde observe api --host my-host      # on another host, through ssh
tde observe api --logs              # logs only (--metrics: metrics only)
tde observe api --host my-host --print   # print the first source's command, open nothing
tde observe api --print --source 2       # print the second (stderr lists them, numbered)
tde observe api --print --source coolify # or the first whose row matches these words
tde observe api --fake --host my-host    # the built-in sample host
```

```text
╭─ tde · observe ─────────────────────────────────────────── api · my-host ─╮
│ / api                                                              4 of 8 │
│                                                                           │
│ LOGS · api on my-host                                                     │
│ ▌≡ journald api.service, follow                                      lnav │
│  ≡ coolify api-app container (api)                                   lnav │
│  ≡ traefik access log api.* hosts                               lnav + jq │
│                                                                           │
│ METRICS                                                                   │
│  ≈ netdata my-host · api values                                  visidata │
│                                                                           │
│ THE COMMAND · tde writes it, the pane runs it                             │
│ $ ssh -- my-host 'journalctl -u api.service -f -o json' \                 │
│     | jq -c '{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}' \                   │
│     | lnav                                                                │
│                                                                           │
│ OPEN IN                                                                   │
│  ⏎  new pane beside    t  new tab    y  copy    e  edit first             │
```

## Keys

| Key | What it does |
|---|---|
| `j` `k` | move |
| `⏎` | open the command in a new pane beside this one (tmux, Rex) |
| `t` | open it in a new tab (a tmux window, a Rex tab) and switch to it |
| `y` | copy it (OSC 52, which reaches your clipboard through ssh and tmux) |
| `e` | edit it first: `⏎` opens it beside, `C-t` in a new tab, `Esc` cancels |
| `/` | search the sources; from a target nothing matched, every source |
| `?` | where the sources come from |
| `C-r` | ask the host again |
| `Esc` `q` | close |

Opening a command closes the picker. The pane runs it with `sh -c`, never your login
shell, so the quoting is POSIX whatever your shell is. Outside tmux and Rex there is
no pane to open: the picker says so on its footer, and `y` or `--print` give you the
command. zellij has no new tab yet. The keys are fixed for now; they are not in
`keys` of the config.

Windows has no `sh`, which both the probe and the commands need, so there
`tde observe` says so and stops (`--fake` still draws the sample).

## Which sources match

The target matches a name that starts with it, or a part of one that starts after
`-`, `_`, `.` or `@`: `api` finds `api`, `api.service`, `api-gateway`, `api@1` and
`my-api`, but not `rapid.service`. The search line (`/`) reads its words the same way,
so typing `gate` narrows to `api-gateway` and `jour` to journald's rows.

## `--print`

`--print` prints one command on stdout and opens nothing, so `sh -c "$(tde observe
api --print)"` runs it. Logs come first. With more than one source, stderr lists them
all, numbered; `--source N` prints the N-th, `--source WORDS` the first whose row
matches the words (as `/` reads them: `--source coolify`, `--source traefik`).

## Where the sources come from

One probe asks the host for everything at once: on this machine with `sh -c`, on
`--host` with one `ssh` connection (`BatchMode=yes`, `ConnectTimeout=5`, so it never
asks for a password). The whole probe has 8 seconds, the remote commands included:
past that, ssh and everything it started are killed and the host counts as down. The
picker draws at once and fills in when it answers. Closing the picker while it still
asks kills the probe too, so no ssh is left running after tde exits.

| Adapter | Finds | Opens |
|---|---|---|
| journald | every service unit `systemctl list-units` lists, and the login user's (`systemctl --user`), labelled `(user)` | `journalctl -u <unit> -f -o json \| jq … \| lnav` (`--user-unit` for a user's) |
| docker | every container `docker ps` lists | `docker logs -f --tail 500 <container> \| lnav` |
| coolify | containers labelled `coolify.managed=true` | as docker |
| traefik | a container of the `traefik` image: its access log, kept to `<target>.*` hosts | `docker logs … \| jq -cR 'fromjson? \| select(…)' \| lnav` |
| netdata | a `netdata` container or unit: the current values of the charts whose id names the target | `curl … /api/v1/allmetrics?format=json \| jq … \| vd -f jsonl` |
| config | `observe.sources` | your command |

A compose service name counts as a container's name, so `api` finds a container
Coolify named `api-app` for its service `api`. traefik and netdata are offered only
for a target a unit or container names. The traefik source expects traefik's access
log in JSON (`accessLog.format: json`); lines that are not JSON are skipped.

The netdata source reads `/api/v1/allmetrics`, which holds the latest value of every
chart, and keeps the charts whose id has a name starting with the target
(`cgroup_api.cpu`, `systemd_api.mem`): one row per dimension, with its chart, value
and units. It is a snapshot; reopen it, or reload in visidata, for newer values.

The commands need `jq` and `lnav` on this machine, and `journalctl`, `docker` or
`curl` on the host; tde does not check those, and the pane shows what is missing.
Metrics open in visidata (`vd`) when it is on this machine's `PATH`, checked each time
`tde observe` runs; without it the netdata rows are a plain table (`jq -r … @tsv |
less -S`), with the row's tool shown as `jq + less`.

A docker that is installed but fails (most often `permission denied` on its socket,
for a user not in the `docker` group) is not taken for one with no containers: the
empty state, and `--print`, name the failure. systemd's errors are not shown: a host
without it, or without a user manager over ssh, just has no units.

## Your own sources

`observe.sources` in the config adds sources of your own. Each is a shell command
line; `{target}` and `{host}` are filled in, each shell-quoted (`{host}` is
`localhost` without `--host`). A source with `targets` is offered only for those
targets; without, for every target. Drop-ins merge by `name`
([config.md](config.md#drop-ins-and-merge-rules)).

```yaml
observe:
  sources:
    - name: nginx access log
      kind: logs                   # logs (the default) or metrics
      targets: [api, web]
      command: ssh {host} tail -F /var/log/nginx/{target}.log | lnav
      tool: lnav                   # shown at the end of the row
```

They need no probe, so they stay when the host is down.

## When there is nothing to show

- **The host is down** (ssh failed or did not answer in time): `✗ my-host is down`,
  ssh's reason, and `C-r` to ask again. tde keeps no list of a host's sources, so it
  has none from earlier to show; your own sources are still listed, and `y` copies
  them anyway.
- **No source for the target**: `No sources for "thing"`, and which adapters answered.
  `/` searches every source the host has, and `?` shows how to add your own.

`--print` says the same on stderr and exits 1. With the host down, it still prints
your first own source for the target, if there is one.

## Safety

The target and `--host` take letters, digits and `. _ - @ :` only, and never start
with `-`, so neither can be read as an ssh option or as shell syntax, in any shell.
ssh also gets `--` before the host.

Unit and container names come from the host and can hold anything. Every value tde
puts into a command is a quoted shell word, and a command that runs on a host is
quoted twice: ssh joins its arguments with spaces and the login shell on the host
parses them again, so tde quotes each word, then the whole remote line as ssh's one
command word:

```sh
ssh -- my-host 'journalctl -u '\''x;touch${IFS}p.service'\'' -f -o json'
```

The pane's `sh` hands ssh `journalctl -u 'x;touch${IFS}p.service' -f -o json`, and
the host's shell runs `journalctl` with that name as one argument. The quoting never
puts a backslash inside single quotes, so it reads the same when the login shell is
fish. `{target}` and `{host}` in your own sources need no second quoting: the
characters they may hold mean nothing to any shell.

What a host prints back (ssh's error, docker's) is shown on one line with control
characters removed, in the picker and on `--print`'s stderr.

## Not built yet

- **The last list of a down host** (board SurfEmpty). Open question for the
  maintainer: the board shows a down host's sources "from 2h ago", greyed, which
  needs tde to store the list from an earlier run. That conflicts with principle 7
  (show, do not store), so tde shows no list and says it keeps none. Either the board
  or the principle has to give.
- **Request rate from traefik** (board SurfObserve's second metric): it needs
  traefik's metrics endpoint, which the probe does not look for.
- **Netdata in the browser**: the netdata source opens the values in visidata, not a
  browser, since a pane cannot open one on every system. No history either: the
  values are the latest, not a range.
- **`tde observe --full`** (board SurfPhoneMore): the picker draws at 50 columns,
  but there is no phone layout with a button yet.
- **Configurable keys** (`keys.observe`) and the `prefix t o` key.
