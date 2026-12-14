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
tde observe                         # asks which service first (what `prefix a o` runs)
tde observe api --host my-host      # on another host, through ssh
tde observe api --logs              # logs only (--metrics: metrics only)
tde observe api --host my-host --print   # print the first source's command, open nothing
tde observe api --print --source 2       # print the second (stderr lists them, numbered)
tde observe api --print --source coolify # or the first whose row matches these words
tde observe api --host my-host --fresh   # forget the last list kept for my-host
tde observe api --full                   # the phone's layout
tde observe api --fake --host my-host    # the built-in sample host
tde observe api --env prod               # start on prod's hosted providers; E steps on
tde observe api --env staging --project my-project   # another GCP project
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

### From a pane: `prefix a o`

`tde keys export` binds `prefix a o`, after the [sub-prefix](config.md#the-sub-prefix-prefix-a),
to `tde observe` with no target: it asks which service on the terminal (`Enter` on
nothing closes it), then shows the picker for it on this machine. In tmux it runs in a
popup sized like the portal's, 80% x 70%, and below 60 columns the whole window in
[the phone layout](#the-phone-layout) (`--full`). In Rex it runs the action
`tde_observe`, which tde does not define; the export prints it as a comment after the
bind, a float the size of the portal's running `tde observe`. `⏎` on a source opens it
in a pane beside the one you pressed the key in.

Without a target and without a terminal to ask on (or with `--print`), `tde observe`
says it needs one and exits non-zero.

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
  envs:                            # defaults per env, merged under its providers
    prod:
      profile: prod                # CloudWatch takes it (Dash0 sets its own)
      region: us-east-1
      project: my-project          # GCP takes it
      service: /ecs/{target}-{env} # every kind takes it
    staging:
      profile: staging
      project: my-project-staging
  providers:
    - name: aws-prod               # unique; drop-ins replace by name
      kind: cloudwatch
      env: prod                    # on its rows; the picker's E steps to it
      targets: [api, web]          # default: every target
      services: {web: /aws/lambda/frontend}   # one target's own name
      dashboard_url: https://console.aws.amazon.com/cloudwatch/home#dashboards/dashboard/api-prod
    - name: aws-staging
      kind: cloudwatch
      env: staging
    - name: gcp-prod
      kind: gcp
      env: prod
    - name: datadog
      kind: datadog
      env: prod                    # the env: tag
      site: datadoghq.eu           # DD_SITE; default datadoghq.com
      metric: trace.http.request.hits   # optional: a metrics row
    - name: dash0                  # Dash0 (dash0.com), not Datadog
      kind: dash0
      env: prod                    # deployment.environment.name
      region: eu-west-1            # or url:; default: the dash0 CLI's
      profile: dash0-prod          # the dash0 CLI's --profile; default: DASH0_PROFILE, its active one
      dataset: prod-data           # default: the CLI's (DASH0_DATASET, its profile)
      auth_env: DASH0_PROD_TOKEN   # default DASH0_AUTH_TOKEN
      metric: http_server_request_duration_seconds_count   # optional: its rate
    - name: kibana
      kind: elasticsearch
      env: prod
      url: https://es.example.com:9200
      ui_url: https://kibana.example.com
      data_view: logs-view         # the data view Discover opens on
      index: logs-*
      auth_env: ES_API_KEY         # the variable's name, never the key
```

Every key but `name` and `kind` is optional, and a key the kind does not read is an
error that names the provider. Two providers of one kind differ by `env` (and
whatever else): prod and staging side by side. In each section their rows follow
the host's, under a heading of their own, `LOGS · hosted · runs on this machine`, as
`<kind> <env> · <what>`.

**Defaults per env.** `observe.envs` maps an env to keys its providers share:
`service`, `profile`, `region`, `project`, `tenant`, `workspace`, `account`,
`site` and `dataset`. Each is merged under every provider whose `env` names it, and
only where the kind reads that key: `profile` reaches CloudWatch only (a Dash0
provider sets its own CLI profile), `project` GCP,
`account` New Relic, `dataset` Dash0, `service` every kind. `region` reaches
CloudWatch, and Dash0 only when it is one of Dash0's regions and the Dash0 provider
sets no `url`. A provider's own key wins. An env in `observe.envs` that
no provider names is an error, so a typo is not silently ignored.

**Picking an env.** Every env's rows are built. `--env NAME` starts the picker on
NAME (its providers, and those that name none); `E` steps to the next env, in the
order listed, then to all. With `--print`, `--env` keeps NAME's alone. An `--env` no
provider names is said on stderr. `--project ID` replaces `project` for the `gcp`
providers only (the one kind where "project" is the provider's own word); the other
kinds name theirs in the config (`tenant`, `workspace`, `account`). The provider is
checked again after that, as the config is.

| `kind` | Reads | Writes | Default fields |
|---|---|---|---|
| `cloudwatch` | `profile`, `region` | `aws logs tail --follow --since 10m --format short [--profile …] [--region …] -- <service> \| lnav`, the service being the log group; the log group in the CloudWatch console | |
| `gcp` | `project`, `service_field`, `env_field` | `gcloud beta logging tail '<filter>' \| lnav` (Logging's tail is beta), and the last hour with `gcloud logging read '<filter>' --freshness=1h --format=json \| jq \| lnav`; the Logs Explorer on the filter | `resource.labels.service_name`, `labels.env` |
| `datadog` | `site` (default `datadoghq.com`), `index`, `metric` | the Logs API's search of the last 15 minutes (`service:"api" env:"prod"`) with curl, `\| jq \| lnav`; `metric`'s average over the last hour, `\| vd`; the Log Explorer in the browser | the `service:` and `env:` tags |
| `dash0` | `profile` (the CLI's `--profile`), `region` or `url` (default: the CLI's, `DASH0_API_URL` or its profile), `dataset`, `service_field`, `env_field`, `auth_env` (`DASH0_AUTH_TOKEN`), `metric` | `dash0 logs query [--profile …] [--api-url …] [--dataset …] --filter '<JSON>' --from now-15m --limit 1000 -o json \| jq \| lnav`; with `metric` (needs `region` or `url`, and a static token), `sum(rate(<metric>{service_name="api",deployment_environment_name="prod"}[5m]))` over the last hour from the Prometheus API with curl, `\| vd`; the logs explorer in the browser | `service.name`, `deployment.environment.name` |
| `elasticsearch`, `opensearch` | `url` (needed), `ui_url`, `data_view`, `index` (`logs-*`), `service_field`, `env_field`, `auth_env` | `curl … <url>/<index>/_search` of the last 15 minutes, newest 500, `\| jq \| lnav`; with `ui_url`, Kibana's (or Dashboards') Discover with the query | `service.name`, `service.environment` |
| `loki` | `url` (default: logcli's, `LOKI_ADDR`), `tenant` (`--org-id`), `ui_url` (Grafana), `datasource`, `service_field`, `env_field` | `logcli query --tail '{service_name="api",env="prod"}' \| lnav`; with `ui_url`, Grafana's Explore on the same query | `service_name`, `env` |
| `azure` | `workspace` (needed), `index` (the table, `AppTraces`), `service_field`, `env_field` | `az monitor log-analytics query --workspace … --analytics-query '<KQL>' \| jq \| lnav`, the last 15 minutes | `AppRoleName`, none |
| `splunk` | `url` (the management port, needed), `index`, `service_field`, `env_field`, `auth_env` (`SPLUNK_TOKEN`) | `curl … <url>/services/search/v2/jobs/export` of the last 15 minutes, `\| jq \| lnav` | `service`, `env` |
| `newrelic` | `account` (needed, digits), `service_field`, `env_field` | `newrelic nrql query` of the service's logs (last 15 minutes) `\| jq \| lnav`, and its transactions a minute over the last hour `\| vd` | `service.name`, `environment` |

Every kind also reads `dashboard_url`: a dashboard of your own (CloudWatch, GCP,
Grafana) for that provider's env, opened in the browser from a `dashboard` row.

`env` filters only where the kind has an env field (or `env_field` names one): Azure
has none by default, and CloudWatch scopes by `profile`, `region` and the log group,
so there `env` is a label and `{env}` in `service`. `{env}` in `service` on a
provider with no `env` is an error. A `service` that starts with `-` is refused, so
no CLI reads it as an option, and `aws logs tail` gets `--` before the log group.

**Datadog's site.** `site` takes `DD_SITE`'s values: `datadoghq.com` (the default),
`us3.datadoghq.com`, `us5.datadoghq.com`, `datadoghq.eu`, `ap1.datadoghq.com`,
`ap2.datadoghq.com` and `ddog-gov.com`. The API is `api.<site>`; the app is the site
itself where it starts with a region (`https://us3.datadoghq.com`), else
`app.<site>` (`https://app.datadoghq.eu`).

**Dash0 is not Datadog.** `kind: dash0` is [Dash0](https://www.dash0.com/), the
OpenTelemetry-native platform; `kind: datadog` is Datadog. Dash0's logs come from its
own CLI, `dash0` ([dash0hq/dash0-cli](https://github.com/dash0hq/dash0-cli)), which
filters on OpenTelemetry resource attributes: `service.name` for the service and
`deployment.environment.name` for the env, unless `service_field` and `env_field`
name others. The filter is the CLI's JSON form, the one Dash0's UI copies, so a
service name lands inside a JSON string. `logs query` reads the last 15 minutes
once; it has no follow mode. `--limit 1000` raises the CLI's default of 50 (its
docs give no maximum), and the CLI's adaptive sampling (`--precision`) is left at
the server's default. Its OTLP/JSON goes through jq to one plain line a record,
`<time> <level> [<service>] <body>`, which lnav's generic format reads: the time to
the millisecond, the level from `severityText` (else `severityNumber`), the body's
string (else its JSON).

`region` names the API, as Dash0's API reference lists them: `eu-west-1`,
`eu-central-1`, `us-east-1` and `us-west-2` are `https://api.<region>.aws.dash0.com`,
`europe-west4` is `https://api.europe-west4.gcp.dash0.com`. `url` names any other
(it must be https: the token goes with every call), and a provider sets one or the
other. With neither, the CLI's own `DASH0_API_URL` or profile stands, and there is
no metric row. `dataset` is the dataset's slug, not its display name; without it,
the CLI's `DASH0_DATASET` or profile picks it, and for the metric the token's
default dataset. `profile` picks the CLI's profile for the logs row (`--profile`;
without it, `DASH0_PROFILE`, else the active one): its URL, token and dataset,
under any of `region`, `url`, `dataset` and `auth_env`. The logs explorer is the
app's `/goto/logs` link, carrying the same filter, the last 15 minutes and the
dataset (left out when it is `default`, as the CLI does), on `https://app.dash0.com` (for
every region) or, with `url`, on `app.` and the host's last two labels, as the CLI
derives it; a `url` on an IP address or `localhost` has no browser row. `metric`
must be a Prometheus metric name (a counter: Dash0 names OpenTelemetry metrics the
Prometheus way, `http.server.request.duration` as
`http_server_request_duration_seconds_count`), and the attributes are labels with
every other character as `_` and a run of `_` as one (`service.name` is
`service_name`). The window is the last hour in unix seconds, worked out by the
pane's `sh` (`$(date +%s)`).

**Dash0's metric needs a static token.** curl reads only the variable (`auth_env`,
else `DASH0_AUTH_TOKEN`), never a CLI profile, so a `dash0 login` (OAuth) profile is
not enough for it: with the variable unset or empty, the row says so and does not
call the API. Set it to a static `auth_…` token from Dash0's settings.

**Where they run.** On this machine, never through `--host`'s ssh, whatever the
host: the credentials (an AWS profile, `gcloud auth login`, `az login`, the New Relic
CLI's profile, an API key in your environment) are on the workstation. A host that
is down does not grey them. Two CLIs need more than themselves: `gcloud beta logging
tail` needs the `beta` component and the `grpcio` Python package (`pip install
grpcio`, in gcloud's Python), and `az monitor log-analytics query` is in the
`log-analytics` extension, which `az` may prompt to install the first time (in a
pane, answer there, or install it first with `az extension add --name
log-analytics`).

**Keys and tokens.** A key never enters a command, the config, `--print`'s output or
the last list (which holds a host's names only, never a provider's). Datadog reads
`DD_API_KEY` and `DD_APP_KEY`; the Dash0 CLI reads `DASH0_AUTH_TOKEN` itself (or
its profile's token, after `dash0 login`), and an `auth_env` of another name is
handed to it in its environment by the pane's `sh` when it is set and not empty
(`(if [ -n "$DASH0_PROD_TOKEN" ]; then export DASH0_AUTH_TOKEN="$DASH0_PROD_TOKEN";
fi; dash0 logs query …)`, so an unset one leaves the profile's token), never as
`--auth-token`; Dash0's metric reads the same variable
for its `Authorization: Bearer` header; Elasticsearch (`Authorization: ApiKey`), OpenSearch
(`Authorization: Basic`, the base64 of `user:password`) and Splunk (`Authorization:
Bearer`) read the variable `auth_env` names. The pane's `sh` reads the variable and
hands curl the header on its standard input, `printf 'DD-API-KEY: %s\n' "$DD_API_KEY"
| curl -H @- …`, so the key is in neither the command line nor curl's arguments. An
unset variable sends an empty header, and the provider says so in the pane. A `url`
that gets a key (Splunk's, Dash0's, or one with `auth_env`) must be https, except to this
machine (`localhost`, `127.0.0.1`, `[::1]`); Datadog's is always https. Every curl
call runs with `--globoff`, so `[` `]` `{` `}` in a URL are never read as a range.

**Missing programs.** A provider's row needs its program (`aws`, `gcloud`, `curl`,
`dash0`, `logcli`, `az`, `newrelic`) on this machine's `PATH`, checked each run. Without it the
row is greyed, its tool reads `aws not on PATH`, and `⏎` says how to install it.
`jq` and `lnav` are not checked, as for the host's rows.

**In the browser.** A row whose tool is `browser ↗` opens its URL in the browser with
`⏎` or `t`, and the picker stays: CloudWatch's log group, GCP's Logs Explorer,
Datadog's Log Explorer, Dash0's logs explorer, Kibana's or Dashboards' Discover, Grafana's Explore, a
`dashboard_url`, and netdata's dashboard. The opener is `open` on macOS and
`xdg-open` elsewhere, run with the URL as its one argument, no shell, and it opens
only an `http(s)` URL with no space or control character (a `file:` URL or a path
would run what it names); a row with any other URL is greyed and says why. Its
command line is what `y` and `--print` give. netdata's dashboard is
`http://<host>:19999/`, the host as ssh names it without its user, so that name must
resolve here and the port be reachable.

- Kibana: `<ui_url>/app/discover#/?_g=(time:…)&_a=(index:'<data_view>',query:…)`.
  `data_view` is the data view's id (in its URL in Kibana, or Stack Management),
  not its name: Discover's URL takes no other. Without it, Discover opens on the
  default data view.
- OpenSearch Dashboards: the data explorer's Discover, 2.11 and later,
  `<ui_url>/app/data-explorer/discover#?_a=(…metadata:(indexPattern:'<data_view>',view:discover))&_g=(…)&_q=(…query:…)`,
  `data_view` being the index pattern's id. Older Dashboards redirect `/app/discover`
  but not this form.
- Grafana (Loki's `ui_url`): `<ui_url>/explore?schemaVersion=1&panes=<JSON>`, the
  query over the last 15 minutes, on `datasource` (the Loki data source's uid) when
  set, else Grafana's default data source.
- Dash0: `https://app.dash0.com/goto/logs?dataset=<dataset>&filter=<JSON>&from=now-15m&to=now`,
  the link the Dash0 CLI prints for `logs query`.
- CloudWatch: the log group's page in the console, in `region` when set.
- GCP: `https://console.cloud.google.com/logs/query;query=<filter>?project=<project>`.

**Quoting.** Every value from the config or a flag is checked first: `env`,
`project`, `tenant`, `workspace`, `profile` and `targets` as a target is; `region` as
an AWS region, `account` as digits, `site` against Datadog's list, Dash0's
`region` against its list and `dataset` as a slug; URLs as `http(s)`
with no quote, space, backslash or `user@` before the host; ids, index patterns,
field names and variable names by their own narrow rules. Then each lands quoted
twice: as a string of the query language it is in (LogQL, KQL, SPL, NRQL, a Logging
filter, JSON, a Datadog query, a PromQL string, rison in a Kibana URL), and as one shell word. In KQL
a field segment that is not an identifier is bracketed (`['service-name']`). A
service name may hold anything printable but a leading `-`.

**Not built.** CloudWatch metrics (`get-metric-data` needs a namespace, a metric,
dimensions and a time window the shell would have to work out per platform), GCP and
Azure metrics (no CLI reads a time series without a resource id or a monitoring
query); link those with `dashboard_url`. A follow mode for the API kinds (Datadog,
Dash0, Elasticsearch, Splunk, New Relic): their rows read the last 15 minutes once; reopen
for newer lines. A config shape per kind (a tagged enum, so a kind's keys are the
schema's): the keys are checked by `tde` instead. `observe.sources` covers anything
else with your own command.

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
- **A new tab in zellij.**
