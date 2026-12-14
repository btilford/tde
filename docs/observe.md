# Observe

`tde observe` opens the logs or metrics of a service in a pane, without remembering
the command (decision P7, story tde-observe). It finds the sources a host has, shows
the command it wrote for the one you pick, and opens it beside you. tde writes the
command and the pane runs it.

Principle 7, "show, do not store", is about observability data: tde never keeps a
log line or a metric, and opens a tool for them instead. It does not forbid tde
keeping its own discovery: the names the last probe of a host found are kept, so a
down host still shows its sources ([the last list](#the-last-list)).

```sh
tde observe api                     # sources of `api` on this machine
tde observe api --host my-host      # on another host, through ssh
tde observe api --logs              # logs only (--metrics: metrics only)
tde observe api --host my-host --print   # print the first source's command, open nothing
tde observe api --print --source 2       # print the second (stderr lists them, numbered)
tde observe api --print --source coolify # or the first whose row matches these words
tde observe api --host my-host --fresh   # forget the last list kept for my-host
tde observe api --full                   # the phone's layout
tde observe api --fake --host my-host    # the built-in sample host
```

```text
╭─ tde · observe ─────────────────────────────────────────── api · my-host ─╮
│ / api                                                              5 of 9 │
│                                                                           │
│ LOGS · api on my-host                                                     │
│ ▌≡ journald api.service, follow                                      lnav │
│  ≡ coolify api-app container (api)                                   lnav │
│  ≡ traefik access log api.* hosts                               lnav + jq │
│                                                                           │
│ METRICS                                                                   │
│  ≈ netdata my-host · api values                                  visidata │
│  ≈ traefik request rate api.*, over 10s                          visidata │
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

These are normal mode's keys, and `keys.observe` in the config rebinds them: one key
to an `observe:` action, or `none` to unbind one (`tde keys` lists the actions, and
[config.md](config.md#observe) has an example). The search line (`⏎` or `Esc` back,
`C-u` clear) and the edited command (`⏎`, `C-t`, `Esc`) keep their keys.

Opening a command closes the picker. The pane runs it with `sh -c`, never your login
shell, so the quoting is POSIX whatever your shell is. Outside tmux and Rex there is
no pane to open: the picker says so on its footer, and `y` or `--print` give you the
command. zellij has no new tab yet.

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
| traefik | the same container, when its Prometheus metrics are on: the request rate of its routers and services named by the target | `ssh … 'sh -c "docker exec … wget … /metrics; sleep 10; …"' \| jq -cRs … \| vd -f jsonl` |
| netdata | a `netdata` container or unit: the current values of the charts whose id names the target | `curl … /api/v1/allmetrics?format=json \| jq … \| vd -f jsonl` |
| config | `observe.sources` | your command |

A compose service name counts as a container's name, so `api` finds a container
Coolify named `api-app` for its service `api`. traefik and netdata are offered only
for a target a unit or container names. The traefik source expects traefik's access
log in JSON (`accessLog.format: json`); lines that are not JSON are skipped.

The request rate reads traefik's Prometheus endpoint, which the probe finds in the
proxy's arguments (`docker inspect`): `--metrics.prometheus` (or any of its options)
turns it on, on the entry point `--metrics.prometheus.entrypoint` names (`traefik` by
default), at that entry point's `--entrypoints.<name>.address` (`:8080` for
`traefik`). A traefik configured from a file, not flags, gets no request rate. The
endpoint has counters, not rates, and tde keeps no history, so the command reads it
twice, 10 seconds apart, inside the container (`docker exec <proxy> wget`, which the
traefik image has), in one ssh connection; jq then gives one row per router or
service whose name starts with the target (`api@docker`, `api-app@docker`) and status
code, with its requests a second over those 10 seconds and its total. Coolify names
its routers by an id, not the service, so for its apps nothing may match; `e` edits
the filter first.

The netdata source reads `/api/v1/allmetrics`, which holds the latest value of every
chart, and keeps the charts whose id has a name starting with the target
(`cgroup_api.cpu`, `systemd_api.mem`): one row per dimension, with its chart, value
and units. It is a snapshot; reopen it, or reload in visidata, for newer values.

The commands need `jq` and `lnav` on this machine, and `journalctl`, `docker` or
`curl` on the host; tde does not check those, and the pane shows what is missing.
Metrics open in visidata (`vd`) when it is on this machine's `PATH`, checked each time
`tde observe` runs; without it the netdata and request-rate rows are a plain table
(`jq -r … @tsv | less -S`), with the row's tool shown as `jq + less`.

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

They need no probe, so they stay when the host is down, and are not greyed.

## The last list

Each time a host answers, tde keeps what it found for the target: the names of its
units, containers and traefik's metrics port, in a small JSON file per host and
target, `observe/<host>+<target>.json` under tde's state directory
(`$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else `~/.local/state/tde`). It holds
no command, no log line and no metric: the commands are rebuilt from the names each
run, and a name with a control character is dropped on reading, as from the host.

When the host is down, that list stands in (board SurfEmpty): `The last list is
from 2h ago, and every source is greyed.` A greyed source cannot be opened or edited,
since its host is not there; `y` copies every command shown anyway, one a line, for
when the host is back.

`--fresh` forgets the list for that host and target before asking, and shows none if
the host is down. Deleting the `observe/` directory forgets every host. `--fake`
never reads or writes it: its sample host, `--down`, has a last list from 2h ago, or
none with `--fresh`.

## The phone layout

`--full` draws board SurfPhoneMore: the whole screen in one frame titled `tde` and
`observe`, the search line taking the keys from the start (`Esc` for normal mode),
the sources without sections or tools, the command in two lines (its first stage cut
to fit, then its last), and a `[ Open in a pane ]` button. It takes the mouse: a tap
selects a source, the button opens it beside, and the wheel moves. A down host's
greyed list has no button.

## When there is nothing to show

- **The host is down** (ssh failed or did not answer in time): `✗ my-host is down`,
  ssh's reason, how old [the last list](#the-last-list) is, and `C-r` to ask again.
  The last list and your own sources are listed, the last list greyed, and `y` copies
  their commands anyway. With no last list (never asked, or `--fresh`) it says there
  is no earlier list.
- **No source for the target**: `No sources for "thing"`, and which adapters answered.
  `/` searches every source the host has, and `?` shows how to add your own.

`--print` says the same on stderr and exits 1. With the host down, it still prints
your first own source for the target, else the last list's first, and says which on
stderr.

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

The request rate runs a short list on the host (two samples and a sleep), so its
line is quoted three times: each word, then the line as `sh -c`'s one argument, then
all of that as ssh's command word. The proxy's name stays one argument of
`docker exec` whatever it holds.

What a host prints back (ssh's error, docker's) is shown on one line with control
characters removed, in the picker and on `--print`'s stderr.

## Not built yet

- **Netdata in the browser** (board SurfObserve's `browser ↗`): tde has no portable
  way to open a URL (no `xdg-open`, `open` or `start` helper), and a pane on a remote
  host could not reach the browser anyway, so the netdata source opens its values in
  visidata. No history either: the values are the latest, not a range.
- **The request rate over the last hour** (board SurfObserve): that needs a store of
  samples, which is observability data tde does not keep, or a Prometheus server tde
  does not look for. The rate is over 10 seconds, read when it opens.
- **The `prefix a o` key**: decision P13 put observe at `prefix t o`; decision 46
  moved every tde pane key behind `prefix a`, and `prefix a o` comes with the
  sub-prefix keys, on their own branch. `tde keys export` prints no observe line yet.
- **A new tab in zellij.**
