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
│  ≈ netdata my-host · api cgroup                                  visidata │
│                                                                           │
│ THE COMMAND · tde writes it, the pane runs it                             │
│ $ ssh my-host journalctl -u api.service -f -o json \                      │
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
| `t` | open it in a new tab (a tmux window, a Rex block) |
| `y` | copy it (OSC 52, which reaches your clipboard through ssh and tmux) |
| `e` | edit it first: `⏎` opens it beside, `C-t` in a new tab, `Esc` cancels |
| `/` | search the sources; from a target nothing matched, every source |
| `?` | where the sources come from |
| `C-r` | ask the host again |
| `Esc` `q` | close |

Opening a command closes the picker. The pane runs it with `sh -c`, never your login
shell, so the quoting is POSIX whatever your shell is. Outside tmux and Rex there is
no pane to open: `y` or `--print` give you the command. zellij has no new tab yet.
The keys are fixed for now; they are not in `keys` of the config.

## Where the sources come from

One probe asks the host for everything at once: on this machine with `sh -c`, on
`--host` with one `ssh` connection (`BatchMode=yes`, `ConnectTimeout=5`, so it never
asks for a password). The whole probe has 8 seconds; the picker draws at once and
fills in when it answers.

| Adapter | Finds | Opens |
|---|---|---|
| journald | every service unit `systemctl list-units` lists | `journalctl -u <unit> -f -o json \| jq … \| lnav` |
| docker | every container `docker ps` lists | `docker logs -f --tail 500 <container> \| lnav` |
| coolify | containers labelled `coolify.managed=true` | as docker |
| traefik | a container of the `traefik` image: its access log, kept to `<target>.*` hosts | `docker logs … \| jq -cR 'fromjson? \| select(…)' \| lnav` |
| netdata | a `netdata` container or unit: the charts whose id names the target | `curl … /api/v1/charts \| jq … \| vd -f json` |
| config | `observe.sources` | your command |

A compose service name counts as a container's name, so `api` finds a container
Coolify named `api-app` for its service `api`. traefik and netdata are offered only
for a target a unit or container names. The traefik source expects traefik's access
log in JSON (`accessLog.format: json`); lines that are not JSON are skipped.

The commands need `jq`, `lnav` and, for metrics, `visidata` (`vd`) on this machine,
and `journalctl`, `docker` or `curl` on the host. tde does not check: the pane shows
what is missing.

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
with `-`, so neither can be read as an ssh option or as shell syntax. Every value tde
puts into a command, units and container names included, is a quoted shell word.

## Not built yet

- **The last list of a down host** (board SurfEmpty): tde stores nothing, so there is
  no earlier list to grey out.
- **Request rate from traefik** (board SurfObserve's second metric): it needs
  traefik's metrics endpoint, which the probe does not look for.
- **Netdata in the browser**: the netdata source opens the charts in visidata, not a
  browser, since a pane cannot open one on every system.
- **`tde observe --full`** (board SurfPhoneMore): the picker draws at 50 columns,
  but there is no phone layout with a button yet.
- **Configurable keys** (`keys.observe`) and the `prefix t o` key.
