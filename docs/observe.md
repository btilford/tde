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
tde observe api --env prod               # hosted providers of prod only
tde observe api --env staging --project my-project   # and another GCP project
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
| `E` | the next environment of the [hosted providers](#hosted-providers): all, then each in turn |
| `?` | where the sources come from, and why the host is down when it is |
| `C-r` | ask the host again |
| `Esc` `q` | close |

These are normal mode's keys, and `keys.observe` in the config rebinds them: one key
to an `observe:` action, or `none` to unbind one (`tde keys` lists the actions, and
[config.md](config.md#observe) has an example). The help (`?`) is left with the keys
of `observe:help` and `observe:quit` as bound there. The search line (`⏎` or `Esc`
back, `C-u` clear) and the edited command (`⏎`, `C-t`, `Esc`) keep their keys.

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
| docker | every container `docker ps` lists | `docker logs -f --tail 500 -- <container> \| lnav` |
| coolify | containers labelled `coolify.managed=true` | as docker |
| traefik | a container of the `traefik` image: its access log, kept to `<target>.*` hosts | `docker logs … \| jq -cR 'fromjson? \| select(…)' \| lnav` |
| traefik | the same container: the request rate of its routers named by the target, over the last hour from a Prometheus server on the host | `ssh … 'docker exec -- <prometheus> wget … /api/v1/query?query=…' \| jq … \| vd -f jsonl` (`curl` for a unit) |
| traefik | else, when the proxy's Prometheus metrics are on: the same, over 10 seconds | `ssh … 'sh -c "docker exec -- <proxy> wget … /metrics; sleep 10; …"' \| jq -cRs … \| vd -f jsonl` |
| netdata | a `netdata` container or unit: the current values of the charts whose id names the target | `curl … /api/v1/allmetrics?format=json \| jq … \| vd -f jsonl` |
| netdata | the same: its dashboard, `http://<host>:19999/` | the browser (`xdg-open`, `open`) |
| config | `observe.sources` | your command |

A compose service name counts as a container's name, so `api` finds a container
Coolify named `api-app` for its service `api`. traefik and netdata are offered only
for a target a unit or container names. The traefik source expects traefik's access
log in JSON (`accessLog.format: json`); lines that are not JSON are skipped.

The request rate is kept to the routers (and services) named by the target: one
whose name starts with it (`api@docker`, `api-app@docker`), or one the target's
containers define in their labels (`traefik.http.routers.<name>.rule`, read from
`docker ps`). Coolify names its routers by an id (`http-0-<id>`), not the service, so
for its apps the labels are what find them.

**Over the last hour**, when the probe finds a Prometheus server on the host: a
container of the `prometheus` image, else a `prometheus.service` unit. The command
asks its HTTP API at `127.0.0.1:9090` (inside the container with `docker exec -- …
wget`, on the host with `curl`) for
`sum by (router, code) (rate(traefik_router_requests_total{router=~"…"}[1h]))`, and
jq gives one row per router and status code with its requests a second. tde keeps
nothing for it: the history is Prometheus's. That server must scrape traefik; when it
does not, the rows are empty. The row says `last 1h`.

**Over 10 seconds** otherwise, from traefik's own Prometheus endpoint, which the
probe finds in the proxy's arguments (`docker inspect`): `--metrics.prometheus` (or
any of its options) turns it on, on the entry point `--metrics.prometheus.entrypoint`
names (`traefik` by default), at that entry point's `--entrypoints.<name>.address`
(`:8080` for `traefik`). The command reads `/metrics` on `127.0.0.1`, or on the
address the entry point is bound to when it names one (`192.0.2.5:8082`), after
checking that it is an address. A traefik configured from a file, not flags, gets no
10-second rate. The endpoint has counters, not rates, so the command reads it twice,
10 seconds apart, inside the container (`docker exec -- <proxy> wget`, which the
traefik image has), in one ssh connection; jq then gives one row per router or
service and status code, with its requests a second over those 10 seconds and its
total. The row says `over 10s`.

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

## Hosted providers

`observe.providers` in the config adds hosted log and metric providers. tde stores
nothing of theirs: it writes the command of the provider's own CLI, or of `curl`
against its API where no CLI reads logs, and the pane runs it. A provider is offered
only when the config names it; tde never looks for credentials.

```yaml
observe:
  providers:
    - name: aws-prod               # unique; drop-ins replace by name
      kind: cloudwatch
      env: prod                    # on its rows; --env prod keeps it
      targets: [api, web]          # default: every target
      service: /ecs/{target}-{env} # the provider's name for a target; default {target}
      services: {web: /aws/lambda/frontend}   # one target's own name
      profile: prod                # default: the AWS CLI's (AWS_PROFILE, else default)
      region: us-east-1            # default: the profile's
    - name: aws-staging
      kind: cloudwatch
      env: staging
      service: /ecs/{target}-{env}
      profile: staging
    - name: gcp
      kind: gcp
      env: prod
      project: my-project          # default: gcloud's current project
    - name: datadog
      kind: datadog
      env: prod                    # the env: tag
      metric: trace.http.request.hits   # optional: a metrics row
    - name: kibana
      kind: elasticsearch
      env: prod
      url: https://es.example.com:9200
      ui_url: https://kibana.example.com
      index: logs-*
      auth_env: ES_API_KEY         # the variable's name, never the key
```

Every key but `name` and `kind` is optional, and a key the kind does not read is an
error that names the provider. Two providers of one kind differ by `env` (and
whatever else): prod and staging side by side. Their rows follow the host's in each
section, under `hosted · runs on this machine`, as `<kind> <env> · <what>`.

`--env NAME` keeps the providers whose `env` is NAME, and those that name none, and
the picker starts on it; `E` steps to the next environment (all, then each in the
order listed). `--project ID` replaces `project` for the kinds that read one. Both
take the characters of a target, and an `--env` no provider names is said on
stderr.

| `kind` | Reads | Writes | Default fields |
|---|---|---|---|
| `cloudwatch` | `profile`, `region` | `aws logs tail <service> --follow --since 10m --format short \| lnav`; the service is the log group | |
| `gcp` | `project`, `service_field`, `env_field` | `gcloud beta logging tail '<filter>' \| lnav` (Logging's tail is beta), and the last hour with `gcloud logging read '<filter>' --freshness=1h --format=json \| jq \| lnav` | `resource.labels.service_name`, `labels.env` |
| `datadog` | `url` (default `https://api.datadoghq.com`), `ui_url`, `index`, `metric` | the Logs API's search of the last 15 minutes (`service:"api" env:"prod"`) with curl, `\| jq \| lnav`; `metric`'s average over the last hour, `\| vd`; the Log Explorer in the browser | the `service:` and `env:` tags |
| `elasticsearch`, `opensearch` | `url` (needed), `ui_url`, `index` (`logs-*`), `service_field`, `env_field`, `auth_env` | `curl … <url>/<index>/_search` of the last 15 minutes, newest 500, `\| jq \| lnav`; with `ui_url`, Kibana's (or Dashboards') Discover with the query, in the browser | `service.name`, `service.environment` |
| `loki` | `url` (default: logcli's, `LOKI_ADDR`), `project` (the tenant, `--org-id`), `service_field`, `env_field` | `logcli query --tail '{service_name="api",env="prod"}' \| lnav` | `service_name`, `env` |
| `azure` | `project` (the workspace id, needed), `index` (the table, `AppTraces`), `service_field`, `env_field` | `az monitor log-analytics query --workspace … --analytics-query '<KQL>' \| jq \| lnav`, the last 15 minutes | `AppRoleName`, none |
| `splunk` | `url` (the management port, needed), `index`, `service_field`, `env_field`, `auth_env` (`SPLUNK_TOKEN`) | `curl … <url>/services/search/v2/jobs/export` of the last 15 minutes, `\| jq \| lnav` | `service`, `env` |
| `newrelic` | `project` (the account id, needed), `service_field`, `env_field` | `newrelic nrql query` of the service's logs (last 15 minutes) `\| jq \| lnav`, and its transactions a minute over the last hour `\| vd` | `service.name`, `environment` |

`env` filters only where the kind has an env field (or `env_field` names one): Azure
has none by default, and CloudWatch scopes by `profile`, `region` and the log group,
so there `env` is a label and `{env}` in `service`.

**Where they run.** On this machine, never through `--host`'s ssh, whatever the
host: the credentials (an AWS profile, `gcloud auth login`, `az login`, the New Relic
CLI's profile, an API key in your environment) are on the workstation. A host that
is down does not grey them.

**Keys and tokens.** A key never enters a command, the config, `--print`'s output or
the last list (which holds a host's names only, never a provider's). Datadog reads
`DD_API_KEY` and `DD_APP_KEY`; Elasticsearch (`Authorization: ApiKey`), OpenSearch
(`Authorization: Basic`, the base64 of `user:password`) and Splunk (`Authorization:
Bearer`) read the variable `auth_env` names. The pane's `sh` reads the variable and
hands curl the header on its standard input, `printf 'DD-API-KEY: %s\n' "$DD_API_KEY"
| curl -H @- …`, so the key is in neither the command line nor curl's arguments. An
unset variable sends an empty header, and the provider says so in the pane.

**Missing programs.** A provider's row needs its program (`aws`, `gcloud`, `curl`,
`logcli`, `az`, `newrelic`) on this machine's `PATH`, checked each run. Without it the
row is greyed, its tool reads `aws not on PATH`, and `⏎` says how to install it.
`jq` and `lnav` are not checked, as for the host's rows.

**In the browser.** A row whose tool is `browser ↗` (Kibana's Discover, Datadog's
Log Explorer, netdata's dashboard) opens its URL in the browser with `⏎` or `t`, and
the picker stays. The opener is `open` on macOS and `xdg-open` elsewhere, run with
the URL as its one argument, no shell; its command line is what `y` and `--print`
give. netdata's dashboard is `http://<host>:19999/`, the host as ssh names it without
its user, so that name must resolve here and the port be reachable.

**Quoting.** Every value from the config or a flag is checked first: `env`,
`project`, `profile`, `region` and `targets` as a target is; URLs as `http(s)` with no
quote, space or backslash; index patterns, field names and variable names by their
own narrow rules. Then each lands quoted twice: as a string of the query language it
is in (LogQL, KQL, SPL, NRQL, a Logging filter, JSON, a Datadog query, rison in a
Kibana URL), and as one shell word. A service name may hold anything printable.

**Not built.** CloudWatch metrics (`get-metric-data` needs a namespace, a metric,
dimensions and a time window the shell would have to work out per platform), GCP and
Azure metrics (no CLI reads a time series without a resource id or a monitoring
query), and Grafana dashboards. A follow mode for the API kinds (Datadog,
Elasticsearch, Splunk, New Relic): their rows read the last 15 minutes once; reopen
for newer lines. `observe.sources` covers any of these with your own command.

## The last list

Each time a host answers, tde keeps what it found: the names of its units,
containers (and the traefik routers their labels define) and traefik's metrics
address, in a small JSON file per host, `observe/<host>.json` under tde's state
directory (`$TDE_STATE_DIR`, else `$XDG_STATE_HOME/tde`, else
`~/.local/state/tde`). The list is the host's, whatever the target: a probe finds
everything a host runs, and the target picks from it when it is shown. The directory
is readable by you only (0700) and each file too (0600), written whole by rename
through a new temporary file, so a reader never sees half of one. It holds no
command, no log line and no metric: the commands are rebuilt from the names each
run, and a name with a control character, or one that starts with `-`, is dropped on
reading, as from the host.

The file's name is the host with every byte but lowercase letters, digits, `.`, `_`
and `-` written `%XX`, so it is a valid name everywhere and a file system that ignores
case (macOS, Windows) never folds `My-Host` onto `my-host`; a name too long for a
file system is cut and ends in a hash of the host. The file records its host, and a
file whose host is not the one asked for is an error, never another host's list.

A probe whose docker failed (`permission denied`) keeps the containers of the list
before it, so a docker hiccup does not wipe them from what a down host shows later.
A list that cannot be kept (a full disk, a read-only state directory) is said once,
on the footer, or on `--print`'s stderr. Files named `<host>+<target>.json`, kept
per target by earlier builds, are never read; delete them.

When the host is down, that list stands in (board SurfEmpty): `The last list is
from 2h ago, and every source is greyed.` A greyed source cannot be opened or edited,
since its host is not there; `y` copies every command shown anyway, one a line, for
when the host is back.

`--fresh` forgets the host's list before asking, and shows none if the host is
down. Deleting the `observe/` directory forgets every host. `--fake`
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
  how old [the last list](#the-last-list) is, and `C-r retry   y copy the commands
  anyway`, as board SurfEmpty has it. ssh's reason is not in the body: it is on the
  right of the footer, whose keys are only `esc close`, and in full behind `?`.
  Retry stays in the body, where the board puts it, and in `?`. The last list and
  your own sources are listed, the last list greyed, and `y` copies their commands
  anyway. With no last list (never asked, or `--fresh`) it says there is no earlier
  list; with one that cannot be read (an edited or damaged file), it says so and
  why: `the last list could not be read: …`.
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
`docker exec` whatever it holds. A container's name always follows `--` (`docker
logs`, `docker exec`, `docker inspect`), and a unit or container whose name starts
with `-` is dropped, so no name is read as an option. Router names from labels are
kept to letters, digits, `_` and `-` before they go into a regex; the Prometheus
query is URL-encoded into one word.

What a host prints back (ssh's error, docker's) is shown on one line with control
characters removed, in the picker and on `--print`'s stderr.

## Not built yet

- **Netdata's history**: its values row is the latest values, not a range; its
  dashboard row opens the browser for that.
- **The request rate over the last hour without Prometheus** (board SurfObserve):
  that needs a store of samples, which is observability data tde does not keep. A
  host with no Prometheus server gets the rate over 10 seconds, labelled so.
- **The `prefix a o` key**: decision P13 put observe at `prefix t o`; decision 46
  moved every tde pane key behind `prefix a`, and `prefix a o` comes with the
  sub-prefix keys, on their own branch. `tde keys export` prints no observe line yet.
- **A new tab in zellij.**
