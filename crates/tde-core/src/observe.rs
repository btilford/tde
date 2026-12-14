//! `tde observe` (decision P7, principle 7: show, do not store): the sources of logs
//! and metrics for a service, and the command each one opens.
//!
//! tde writes the command and the pane runs it. Nothing here runs anything or keeps
//! anything: [`Source`] is a command line to show, copy or open, built from what an
//! adapter found (`tde_adapters::observe`) or from `observe.sources` in the config.
//!
//! A command is one POSIX shell line, run in its pane as `sh -c <line>`. Every value
//! tde puts into it is quoted with [`sh_quote`]. The part that runs on a host is
//! quoted twice ([`on_host`]): once as words, once as the one command ssh hands to
//! the remote login shell, which parses it again (and may be fish, whose quoting
//! differs from POSIX: [`sh_quote`] never puts a backslash inside quotes, so both
//! read it alike). A target and a host are also held to [`check_word`], whose
//! characters no shell reads specially, so `{target}` and `{host}` in a source of
//! the config are safe however many shells parse them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod provider;

pub use provider::{EnvDefaults, ProviderConfig, ProviderKind};

/// `observe:` in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ObserveConfig {
    /// Sources of your own, listed beside the ones adapters find (journald, docker,
    /// coolify, traefik, netdata). Each is a shell command line with `{target}` and
    /// `{host}` filled in, quoted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ObserveSourceConfig>,
    /// Hosted log and metric providers (CloudWatch, GCP, Datadog, Dash0,
    /// Elasticsearch/Kibana, OpenSearch, Loki, Azure Monitor, Splunk, New Relic):
    /// each a kind and the scope of its queries (env, project, region, profile,
    /// index, service names). tde writes the provider CLI's command; it runs on
    /// this machine, where the credentials are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderConfig>,
    /// Defaults per environment, merged under each provider whose `env` names
    /// it: `{prod: {profile: prod, region: us-east-1}}`. A provider's own key
    /// wins, and a provider takes only the keys its kind reads.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub envs: std::collections::BTreeMap<String, EnvDefaults>,
}

/// One source of your own in `observe.sources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObserveSourceConfig {
    /// The source's name, unique; a drop-in with the same name replaces it.
    pub name: String,
    /// `logs` (the default) or `metrics`: the section it is listed under, and what
    /// `--logs` and `--metrics` keep.
    #[serde(default)]
    pub kind: SignalKind,
    /// The targets it is offered for, for example `[api, web]`. Empty (the
    /// default): every target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The command line, run with `sh -c` in the pane. `{target}` is the target and
    /// `{host}` the `--host` value (`localhost` without one), each shell-quoted.
    pub command: String,
    /// The tool it opens, shown at the end of its row, for example `lnav`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

/// What a source shows: logs or metrics.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    /// A stream of log lines.
    #[default]
    Logs,
    /// Numbers over time.
    Metrics,
}

impl SignalKind {
    /// The word for it: `logs`, `metrics`.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Metrics => "metrics",
        }
    }
}

/// Where a source came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// A systemd unit's journal.
    Journald,
    /// A docker container's log.
    Docker,
    /// A container that Coolify manages (`coolify.managed=true`).
    Coolify,
    /// A traefik proxy's access log, kept to the target's hosts.
    Traefik,
    /// A netdata agent's charts for the target.
    Netdata,
    /// `observe.sources` in the config.
    Config,
    /// A hosted provider of `observe.providers`.
    Provider(ProviderKind),
}

impl Origin {
    /// The adapter's name, as a row shows it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Journald => "journald",
            Self::Docker => "docker",
            Self::Coolify => "coolify",
            Self::Traefik => "traefik",
            Self::Netdata => "netdata",
            Self::Config => "config",
            Self::Provider(kind) => kind.name(),
        }
    }
}

/// One source: where it came from, what it shows, and the command that opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The adapter that found it, or the config.
    pub origin: Origin,
    /// Logs or metrics.
    pub kind: SignalKind,
    /// What the row says after the adapter's name: `api.service, follow`.
    pub label: String,
    /// The tool the command opens, shown at the end of the row: `lnav`.
    pub tool: String,
    /// The command line, for `sh -c`.
    pub command: String,
    /// What it is about, searched with the rest: the unit, the container, or the
    /// target a derived or configured source was made for.
    pub subject: String,
    /// The environment of a provider's source (`prod`), which `--env` and the
    /// picker's env key pick by. `None`: every environment.
    pub env: Option<String>,
    /// A URL that `⏎` opens in the browser instead of running the command in a
    /// pane (the command is the opener's, for `y` and `--print`).
    pub url: Option<String>,
    /// The program the command needs on this machine's `PATH` (`aws`), for the
    /// sources tde runs here: a provider's, a browser row's.
    pub needs: Option<String>,
    /// Why it cannot run here, set by the caller when [`Source::needs`] is not
    /// on `PATH`: `aws is not on PATH: install …`. Such a row is greyed.
    pub missing: Option<String>,
}

impl Source {
    /// Whether it is shown when the picker (or `--print`) is on environment
    /// `want`: a source of no environment always is, and every source with no
    /// `want`.
    pub fn in_env(&self, want: Option<&str>) -> bool {
        match (want, self.env.as_deref()) {
            (Some(want), Some(have)) => want == have,
            _ => true,
        }
    }

    /// The text a search matches: the adapter, the kind, the label, the tool and the
    /// subject, lowercased.
    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {} {} {}",
            self.origin.name(),
            self.kind.word(),
            self.label,
            self.tool,
            self.subject,
            self.env.as_deref().unwrap_or_default()
        )
        .to_lowercase()
    }

    /// Whether every word of `query` starts a name in [`Source::haystack`]: at its
    /// start, or after a `-`, `_`, `.`, `@` or other mark. So `api` matches
    /// `api.service`, `api-gateway`, `api@1` and `my-api`, but not `rapid.service`.
    /// An empty query matches every source.
    pub fn matches(&self, query: &str) -> bool {
        let hay = self.haystack();
        query.split_whitespace().all(|w| {
            hay.split_whitespace()
                .any(|h| starts_a_name(h, &w.to_lowercase()))
        })
    }
}

/// Whether `word` holds `q` at the start of one of its names: at index 0 or right
/// after a character that is not a letter or digit. A `q` that itself starts with
/// a mark (`@1`) is looked for anywhere.
fn starts_a_name(word: &str, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    if !q.starts_with(|c: char| c.is_alphanumeric()) {
        return word.contains(q);
    }
    let mut after_mark = true;
    for (i, c) in word.char_indices() {
        if after_mark && word[i..].starts_with(q) {
            return true;
        }
        after_mark = !c.is_alphanumeric();
    }
    false
}

/// What `--print`, the picker and the empty states call the machine tde runs on.
pub const THIS_MACHINE: &str = "this machine";

/// What a probe that ran out of time says.
pub const NO_ANSWER: &str = "it did not answer in time";

/// What a probe of a host found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The host answered.
    Up {
        /// Every source it has, for any target: units, then containers, then the
        /// derived ones.
        sources: Vec<Source>,
        /// The adapters that answered, by name.
        adapters: Vec<&'static str>,
        /// What failed on the way, one line each (`docker: permission denied`):
        /// the empty state names it, so an adapter that could not answer is not
        /// mistaken for one that has nothing.
        problems: Vec<String>,
        /// What tde could not do with the answer, one line (the list could not be
        /// kept for a down host): said once, on the footer or stderr.
        note: Option<String>,
    },
    /// The host could not be reached, or the probe could not run: why, one line,
    /// with no control characters.
    Down(String),
    /// The host could not be reached, but an earlier probe of it for this target
    /// left its list (board SurfEmpty): the sources it had then, shown greyed, and
    /// how old the list is.
    Last {
        /// Why the host could not be reached, as [`Found::Down`] says it.
        why: String,
        /// The sources of the last list, rebuilt from what it found.
        sources: Vec<Source>,
        /// How long ago the list was made, in seconds; never negative.
        age: i64,
    },
    /// The host could not be reached, and the list kept from an earlier probe
    /// could not be read (an edited or damaged file): both reasons, one line each.
    Unread {
        /// Why the host could not be reached, as [`Found::Down`] says it.
        why: String,
        /// Why the kept list could not be read.
        error: String,
    },
}

/// `2h ago`, `9m ago`, `just now`: how old a last list is, as board SurfEmpty says
/// it. A list from the future (a clock set back, an edited file) is `just now`;
/// past a year it is `over a year ago`, however far.
pub fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "just now".to_owned(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s if s < 365 * 86_400 => format!("{}d ago", s / 86_400),
        _ => "over a year ago".to_owned(),
    }
}

/// How old a list made at `at` is at `now`, in seconds: never negative and never
/// an overflow, whatever an edited file says.
pub fn age(now: i64, at: i64) -> i64 {
    now.saturating_sub(at).max(0)
}

/// One container a probe found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Container {
    /// Its name.
    pub name: String,
    /// Its image, `traefik:v3`.
    pub image: String,
    /// Whether Coolify manages it (`coolify.managed=true`).
    pub coolify: bool,
    /// Its compose service, empty when it has none.
    pub service: String,
    /// The traefik routers and services its labels define
    /// (`traefik.http.routers.<name>.rule`): Coolify names them by an id, not by
    /// the service, so its request rate is found by these.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traefik_names: Vec<String>,
}

/// A traefik proxy whose Prometheus metrics are on (`--metrics.prometheus`), and
/// the port of the entry point that serves `/metrics` inside its container.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TraefikMetrics {
    /// The proxy's container.
    pub proxy: String,
    /// The port `/metrics` is served on, inside the container.
    pub port: u16,
    /// The address its entry point is bound to, when it names one
    /// (`192.0.2.5:8082`): an IP address or a host name. Empty for every address
    /// (`:8082`, `0.0.0.0:8082`), read on `127.0.0.1`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
}

impl TraefikMetrics {
    /// The URL of `/metrics` inside the proxy's container.
    pub fn url(&self) -> String {
        let host = match self.address.as_str() {
            "" => "127.0.0.1".to_owned(),
            a if a.contains(':') => format!("[{a}]"),
            a => a.to_owned(),
        };
        format!("http://{host}:{}/metrics", self.port)
    }
}

/// Whether `a` is an address a URL can hold bare: an IP address, or a host name of
/// letters, digits, `.` and `-` that does not start with `-`. Empty is not one.
pub fn bind_address(a: &str) -> bool {
    a.parse::<std::net::IpAddr>().is_ok()
        || (!a.is_empty()
            && !a.starts_with(['-', '.'])
            && a.len() <= 253
            && a.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')))
}

/// Whether `n` is a router or service name tde puts in a regex and a command:
/// letters, digits, `_` and `-`, not starting with `-`.
fn traefik_name(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with('-')
        && n.len() <= 128
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// What a probe found on a host, before it becomes sources: names, and nothing
/// a unit or container logged or measured. This is all tde keeps of a host between
/// runs (principle 7 covers observability data, not tde's own discovery), so a
/// down host still shows its last list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Discovery {
    /// The system's service units, `api.service`.
    pub units: Vec<String>,
    /// The login user's service units (`systemctl --user`).
    pub user_units: Vec<String>,
    /// Every container `docker ps` listed.
    pub containers: Vec<Container>,
    /// The traefik proxies that serve metrics.
    pub traefik_metrics: Vec<TraefikMetrics>,
}

/// Whether a docker image is `name`'s: `traefik:v3`, `netdata/netdata:stable`,
/// `registry.example.com/traefik`.
pub fn image_is(image: &str, name: &str) -> bool {
    let path = image.split(':').next().unwrap_or(image);
    path.rsplit('/').any(|part| part == name)
}

impl Discovery {
    /// Only the names that are safe in a command tde prints: no control character
    /// and no bidi mark anywhere, units that are `.service` units, and no name
    /// that starts with `-` (an option to the program it is given to). A probe's
    /// output and a kept list from disk both pass through here, so neither can
    /// bring a name into a command that `--print` would write to the terminal.
    pub fn cleaned(mut self) -> Self {
        use crate::text::is_clean;
        let unit = |u: &String| {
            u.ends_with(".service") && is_clean(u) && !u.contains(' ') && !u.starts_with('-')
        };
        self.units.retain(unit);
        self.user_units.retain(unit);
        self.containers.retain(|c| {
            !c.name.is_empty()
                && !c.name.contains(' ')
                && !c.name.starts_with('-')
                && [&c.name, &c.image, &c.service].iter().all(|s| is_clean(s))
        });
        for c in &mut self.containers {
            c.traefik_names.retain(|n| traefik_name(n));
        }
        let names: Vec<String> = self.containers.iter().map(|c| c.name.clone()).collect();
        self.traefik_metrics.retain(|t| {
            t.port > 0
                && names.contains(&t.proxy)
                && (t.address.is_empty() || bind_address(&t.address))
        });
        self
    }

    /// Keep the containers of `before` (and its proxies' metrics) when this probe's
    /// docker could not answer: a host whose docker failed still has them, and a
    /// list kept without them would lose them for a down host.
    #[must_use]
    pub fn with_containers_of(mut self, before: Self) -> Self {
        self.containers = before.containers;
        self.traefik_metrics = before.traefik_metrics;
        self
    }

    /// The Prometheus server on the host, if there is one: a container whose image
    /// is `prometheus`, else a `prometheus.service` unit.
    pub fn prometheus(&self) -> Option<Prometheus> {
        self.containers
            .iter()
            .find(|c| image_is(&c.image, "prometheus"))
            .map(|c| Prometheus::Container(c.name.clone()))
            .or_else(|| {
                self.units
                    .iter()
                    .any(|u| u == "prometheus.service")
                    .then_some(Prometheus::Unit)
            })
    }

    /// The traefik routers and services the labels of `target`'s containers
    /// define: one whose name or compose service is named by `target`.
    pub fn traefik_names_for(&self, target: &str) -> Vec<String> {
        let t = target.to_lowercase();
        let mut out: Vec<String> = Vec::new();
        for c in &self.containers {
            let named = [&c.name, &c.service]
                .iter()
                .any(|n| starts_a_name(&n.to_lowercase(), &t));
            if named {
                for n in &c.traefik_names {
                    if !out.contains(n) {
                        out.push(n.clone());
                    }
                }
            }
        }
        out
    }

    /// The sources it makes on `host` for `target`, and the adapters that had
    /// something: units, then containers, then traefik's and netdata's, which are
    /// kept to the target and offered only when a unit or a container names it.
    /// `viewer` is where the metrics rows go.
    pub fn sources(
        &self,
        host: Option<&str>,
        target: &str,
        viewer: Viewer,
    ) -> (Vec<Source>, Vec<&'static str>) {
        let mut adapters = Vec::new();
        if !self.units.is_empty() || !self.user_units.is_empty() {
            adapters.push(Origin::Journald.name());
        }
        if !self.containers.is_empty() {
            adapters.push(Origin::Docker.name());
        }
        if self.containers.iter().any(|c| c.coolify) {
            adapters.push(Origin::Coolify.name());
        }
        let mut sources: Vec<Source> = self.units.iter().map(|u| journald(host, u)).collect();
        sources.extend(self.user_units.iter().map(|u| journald_user(host, u)));
        sources.extend(
            self.containers
                .iter()
                .map(|c| docker(host, &c.name, &c.service, c.coolify)),
        );
        // traefik and netdata are offered for a service the host runs: one a unit
        // or a container already names. A target nothing names has no requests or
        // charts.
        let known = sources.iter().any(|s| s.matches(target));
        if known {
            let mut rate = None;
            if let Some(proxy) = self
                .containers
                .iter()
                .find(|c| image_is(&c.image, "traefik"))
            {
                adapters.push(Origin::Traefik.name());
                sources.push(traefik(host, &proxy.name, target));
                let names = self.traefik_names_for(target);
                // The last hour from a Prometheus server on the host, else two
                // samples of the proxy's own counters.
                rate = match self.prometheus() {
                    Some(p) => Some(prometheus_rate(host, &p, target, &names, viewer)),
                    None => self
                        .traefik_metrics
                        .iter()
                        .find(|m| m.proxy == proxy.name)
                        .map(|m| traefik_rate(host, m, target, &names, viewer)),
                };
            }
            let has_netdata = self
                .containers
                .iter()
                .any(|c| image_is(&c.image, "netdata"))
                || self.units.iter().any(|u| u == "netdata.service");
            if has_netdata {
                adapters.push(Origin::Netdata.name());
                sources.push(netdata(host, target, viewer));
                sources.push(netdata_browser(host, target));
            }
            // After netdata, as board SurfObserve lists the metrics.
            sources.extend(rate);
        }
        (sources, adapters)
    }
}

/// Characters a word passes through a shell unquoted, in sh and in fish alike.
fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '_' | '-')
}

/// `s` as one POSIX shell word: as it is when every character is plain, else in
/// single quotes, with each `'` written `'\''` and each `\` written `'\\'`, outside
/// the quotes. The quoted form reads the same in fish, whose single quotes differ
/// from sh only for a backslash inside them, and this never puts one there.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(plain) {
        return s.to_owned();
    }
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\'' => out.push_str(r"'\''"),
            '\\' => out.push_str(r"'\\'"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Check a target or host name typed on the command line: not empty, not starting
/// with `-` (an option to ssh or the tool), and only letters, digits and
/// `. _ - @ :`. `what` names it in the error. Every character it lets through is
/// one [`sh_quote`] leaves bare, so a checked word reads as itself however many
/// shells parse it (here, then on the far side of ssh).
pub fn check_word(what: &str, s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{what} is empty"));
    }
    if s.starts_with('-') {
        return Err(format!("{what} {s:?} starts with `-`"));
    }
    if let Some(c) = s
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ':')))
    {
        return Err(format!(
            "{what} {s:?} has {c:?}: use letters, digits and . _ - @ :"
        ));
    }
    Ok(())
}

/// `argv` as a shell line, run on `host` through `ssh` when one is given.
///
/// The line is parsed twice on the way to a remote host: by the pane's `sh -c`
/// here, then, since ssh joins the words it gets with spaces, by the login shell on
/// the host. So each word is quoted, and the joined remote line is quoted once more
/// as ssh's one command word: `ssh -- my-host 'journalctl -u '\''x;y'\'' -f'`. The
/// remote shell then sees `journalctl -u 'x;y' -f`, one word per argument, whatever
/// a unit or container is named. `--` ends ssh's options before the host.
pub fn on_host(host: Option<&str>, argv: &[&str]) -> String {
    let line = argv
        .iter()
        .map(|a| sh_quote(a))
        .collect::<Vec<_>>()
        .join(" ");
    match host {
        Some(h) => format!("ssh -- {} {}", sh_quote(h), sh_quote(&line)),
        None => line,
    }
}

/// The jq filter that keeps a journal entry's time and message, as board
/// SurfObserve shows it.
const JOURNAL_JQ: &str = "{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}";

/// How many lines of a container's past a docker source starts with.
const DOCKER_TAIL: &str = "500";

fn journal(host: Option<&str>, label: String, unit: &str, select: &[&str]) -> Source {
    let mut argv = vec!["journalctl"];
    argv.extend(select);
    argv.extend(["-f", "-o", "json"]);
    Source {
        origin: Origin::Journald,
        kind: SignalKind::Logs,
        label,
        tool: "lnav".to_owned(),
        command: format!(
            "{} | jq -c {} | lnav",
            on_host(host, &argv),
            sh_quote(JOURNAL_JQ)
        ),
        subject: unit.to_owned(),
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// A systemd unit's journal, followed, as JSON lines kept to time and message, in
/// lnav.
pub fn journald(host: Option<&str>, unit: &str) -> Source {
    journal(host, format!("{unit}, follow"), unit, &["-u", unit])
}

/// A user's systemd unit (`systemctl --user`) and its journal, as [`journald`]:
/// the user ssh logs in as on `host`, or the one tde runs as.
pub fn journald_user(host: Option<&str>, unit: &str) -> Source {
    journal(
        host,
        format!("{unit} (user), follow"),
        unit,
        &["--user-unit", unit],
    )
}

/// A container's log, followed from its last lines, in lnav. `service` is its
/// compose service, searched with its name and shown beside it when it differs.
/// `coolify` marks one Coolify manages.
pub fn docker(host: Option<&str>, container: &str, service: &str, coolify: bool) -> Source {
    let origin = if coolify {
        Origin::Coolify
    } else {
        Origin::Docker
    };
    let (label, subject) = if service.is_empty() || service == container {
        (format!("{container} container"), container.to_owned())
    } else {
        (
            format!("{container} container ({service})"),
            format!("{container} {service}"),
        )
    };
    Source {
        origin,
        kind: SignalKind::Logs,
        label,
        tool: "lnav".to_owned(),
        command: format!(
            "{} 2>&1 | lnav",
            on_host(
                host,
                &[
                    "docker",
                    "logs",
                    "-f",
                    "--tail",
                    DOCKER_TAIL,
                    "--",
                    container
                ]
            )
        ),
        subject,
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// A traefik proxy's access log (JSON), kept to requests for `target.*` hosts, in
/// lnav. `target` must pass [`check_word`]: it goes into a jq string as it is.
pub fn traefik(host: Option<&str>, proxy: &str, target: &str) -> Source {
    let filter = format!(r#"fromjson? | select((.RequestHost // "") | startswith("{target}."))"#);
    Source {
        origin: Origin::Traefik,
        kind: SignalKind::Logs,
        label: format!("access log {target}.* hosts"),
        tool: "lnav + jq".to_owned(),
        command: format!(
            "{} 2>&1 | jq -cR {} | lnav",
            on_host(
                host,
                &["docker", "logs", "-f", "--tail", DOCKER_TAIL, "--", proxy]
            ),
            sh_quote(&filter)
        ),
        subject: target.to_owned(),
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// Where a netdata source's rows go: visidata when it is installed here, else a
/// plain table in `less`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    /// `vd`, reading JSON lines.
    Visidata,
    /// `jq -r … @tsv | less -S`: needs nothing but jq.
    Plain,
}

/// Rows of JSON objects that the jq `program` makes, in `viewer`: visidata reads
/// them as JSON lines; the plain table prints `fields` of each, tab-separated, in
/// `less -S`. `slurp` reads jq's input as one raw string (`-Rs`). Returns the tool
/// the row shows and the pipeline's tail.
pub(crate) fn view(
    program: &str,
    fields: &[&str],
    slurp: bool,
    viewer: Viewer,
) -> (&'static str, String) {
    let raw = if slurp { "Rs" } else { "" };
    match viewer {
        Viewer::Visidata => (
            "visidata",
            format!("jq -c{raw} {} | vd -f jsonl", sh_quote(program)),
        ),
        Viewer::Plain => {
            let cols = fields
                .iter()
                .map(|f| format!(".{f}"))
                .collect::<Vec<_>>()
                .join(", ");
            (
                "jq + less",
                format!(
                    "jq -r{raw} {} | less -S",
                    sh_quote(&format!("{program} | [{cols}] | @tsv"))
                ),
            )
        }
    }
}

/// A jq regex that finds `target` at the start of a name, as [`Source::matches`]
/// reads one: at the start or after a mark. `target` must pass [`check_word`]:
/// a `.` is the only character it lets through that a regex reads specially, and
/// `\\.` in the jq string is `\.` to the regex.
fn name_regex(target: &str) -> String {
    format!("(^|[^a-z0-9]){}", target.replace('.', r"\\."))
}

/// The netdata agent's current values, one row per dimension of every chart whose
/// id has a name starting with `target` (`cgroup_api.cpu`, `systemd_api.mem`), as
/// [`Source::matches`] reads a name. Read from `/api/v1/allmetrics`, which holds
/// each chart's latest value, so the rows are numbers, not chart metadata.
/// `target` must pass [`check_word`]: it goes into a jq regex.
pub fn netdata(host: Option<&str>, target: &str, viewer: Viewer) -> Source {
    let rows = format!(
        r#"to_entries[] | select(.key | test("{}"; "i")) | .value as $c | $c.dimensions | to_entries[] | {{chart: $c.name, dimension: .value.name, value: .value.value, units: $c.units}}"#,
        name_regex(target)
    );
    let (tool, view) = view(
        &rows,
        &["chart", "dimension", "value", "units"],
        false,
        viewer,
    );
    Source {
        origin: Origin::Netdata,
        kind: SignalKind::Metrics,
        label: format!("{} · {target} values", host.unwrap_or(THIS_MACHINE)),
        tool: tool.to_owned(),
        command: format!(
            "{} | {view}",
            on_host(
                host,
                &[
                    "curl",
                    "-fsS",
                    "http://localhost:19999/api/v1/allmetrics?format=json"
                ]
            )
        ),
        subject: target.to_owned(),
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// The netdata agent's dashboard in the browser (board SurfObserve's
/// `browser ↗`): `http://<host>:19999/`, the host as ssh names it without its
/// user, or `localhost`. It opens on this machine, so the host's name must
/// resolve here and its port 19999 be reachable; the command is the opener's.
pub fn netdata_browser(host: Option<&str>, target: &str) -> Source {
    let name = host
        .map(|h| h.rsplit('@').next().unwrap_or(h))
        .unwrap_or(LOCAL_HOST);
    let name = if name.contains(':') {
        format!("[{name}]")
    } else {
        name.to_owned()
    };
    provider::browser_row(
        Origin::Netdata,
        SignalKind::Metrics,
        format!("{} · dashboard", host.unwrap_or(THIS_MACHINE)),
        target,
        format!("http://{name}:19999/"),
    )
}

/// How far apart, in seconds, the two samples of traefik's request counters are
/// that a request rate is worked out from.
pub const RATE_SECONDS: u32 = 10;

/// What the request-rate command prints between its two samples.
const NEXT_SAMPLE: &str = "@tde-next";

/// A jq regex for the routers and services a rate is kept to: one whose name
/// starts with `target` ([`name_regex`]), or one of `names`, the routers and
/// services the target's containers define in their labels (Coolify's, named by an
/// id), before their `@provider`. `names` pass `traefik_name`: no regex syntax.
fn rate_regex(target: &str, names: &[String]) -> String {
    let mut re = name_regex(target);
    if !names.is_empty() {
        re.push_str(&format!("|^({})@", names.join("|")));
    }
    re
}

/// The request rate of traefik's routers and services named by `target`
/// ([`rate_regex`]: by name, or by the routers its containers' labels define), per
/// status code, in requests a second. traefik's Prometheus endpoint has counters,
/// not rates, and tde keeps no history, so the command reads the counters twice,
/// [`RATE_SECONDS`] apart, on the host in one ssh connection
/// (`docker exec -- <proxy> wget … /metrics` on the entry point's address), and jq
/// works out the rate from the two. `target` must pass [`check_word`]: it goes into
/// a jq regex.
pub fn traefik_rate(
    host: Option<&str>,
    metrics: &TraefikMetrics,
    target: &str,
    names: &[String],
    viewer: Viewer,
) -> Source {
    let url = metrics.url();
    let sample = on_host(
        None,
        &["docker", "exec", "--", &metrics.proxy, "wget", "-qO-", &url],
    );
    let secs = RATE_SECONDS.to_string();
    // One shell line for the host, its words quoted, run there by `sh -c`; on_host
    // quotes it again for ssh.
    let twice = format!(
        "{sample}; echo {NEXT_SAMPLE}; {}; {sample}",
        on_host(None, &["sleep", &secs])
    );
    let rows = format!(
        r#"def samples: [splits("\n") | capture("^traefik_(?<kind>router|service)_requests_total[{{](?<labels>[^}}]*)[}}] (?<n>[^ ]+)") | (.labels | [scan("([a-z_]+)=\"([^\"]*)\"") | {{key: .[0], value: .[1]}}] | from_entries) as $l | {{kind, name: (if .kind == "router" then $l.router else $l.service end), code: $l.code, n: (.n | tonumber)}}]; def total($s; $k): [$s[] | select(.kind == $k.kind and .name == $k.name and .code == $k.code) | .n] | add // 0; split("{NEXT_SAMPLE}\n") | (.[0] | samples) as $a | ((.[1] // "") | samples) as $b | $b | map({{kind, name, code}}) | unique[] | select(.name // "" | test("{re}"; "i")) | . as $k | {{kind, name, code, per_second: ((total($b; $k) - total($a; $k)) / {secs}), total: total($b; $k)}}"#,
        re = rate_regex(target, names)
    );
    let (tool, view) = view(
        &rows,
        &["kind", "name", "code", "per_second", "total"],
        true,
        viewer,
    );
    Source {
        origin: Origin::Traefik,
        kind: SignalKind::Metrics,
        label: format!("request rate {target}.*, over {secs}s"),
        tool: tool.to_owned(),
        command: format!("{} | {view}", on_host(host, &["sh", "-c", &twice])),
        subject: target.to_owned(),
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// A Prometheus server on a host, found by the probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prometheus {
    /// In a container, by name: asked with `docker exec -- <name> wget`.
    Container(String),
    /// A `prometheus.service` unit: asked with `curl` on the host.
    Unit,
}

/// Where Prometheus serves its HTTP API, inside its container or on its host.
const PROMETHEUS_API: &str = "http://127.0.0.1:9090/api/v1/query";

/// `s` percent-encoded for a URL's query: every byte but `A-Z a-z 0-9 - . _ ~`.
pub(crate) fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The PromQL that gives the last hour's request rate of the routers named by
/// `target` ([`rate_regex`], as RE2 reads it, anchored and case-insensitive) or
/// listed in `names`, per router and status code. `target` must pass
/// [`check_word`]: a `.` is the only character in it a regex reads, escaped here.
pub fn prometheus_query(target: &str, names: &[String]) -> String {
    let mut re = format!("(?i)(.*[^a-z0-9])?{}.*", target.replace('.', r"\\."));
    if !names.is_empty() {
        re.push_str(&format!("|({})@.*", names.join("|")));
    }
    format!(r#"sum by (router, code) (rate(traefik_router_requests_total{{router=~"{re}"}}[1h]))"#)
}

/// The request rate over the last hour of traefik's routers named by `target`,
/// per status code, from the Prometheus server `prometheus` on the host: an
/// instant query of `rate(…[1h])` on its HTTP API ([`prometheus_query`]). tde
/// keeps nothing: Prometheus has the history. It needs that server to scrape
/// traefik's metrics; when it does not, the rows are empty.
pub fn prometheus_rate(
    host: Option<&str>,
    prometheus: &Prometheus,
    target: &str,
    names: &[String],
    viewer: Viewer,
) -> Source {
    let url = format!(
        "{PROMETHEUS_API}?query={}",
        url_encode(&prometheus_query(target, names))
    );
    let ask = match prometheus {
        Prometheus::Container(name) => {
            on_host(host, &["docker", "exec", "--", name, "wget", "-qO-", &url])
        }
        Prometheus::Unit => on_host(host, &["curl", "-fsS", &url]),
    };
    let rows = ".data.result[] | {router: .metric.router, code: .metric.code, per_second: (.value[1] | tonumber)}";
    let (tool, view) = view(rows, &["router", "code", "per_second"], false, viewer);
    Source {
        origin: Origin::Traefik,
        kind: SignalKind::Metrics,
        label: format!("request rate {target}.*, last 1h"),
        tool: tool.to_owned(),
        command: format!("{ask} | {view}"),
        subject: target.to_owned(),
        env: None,
        url: None,
        needs: None,
        missing: None,
    }
}

/// The host `{host}` stands for without `--host`.
pub const LOCAL_HOST: &str = "localhost";

impl ObserveSourceConfig {
    /// Whether it is offered for `target`.
    pub fn offers(&self, target: &str) -> bool {
        self.targets.is_empty() || self.targets.iter().any(|t| t == target)
    }

    /// The source, with `{target}` and `{host}` filled in, each shell-quoted. tde
    /// cannot tell which part of a command of the config runs on the host, so the
    /// values are not quoted a second time: the CLI holds both to [`check_word`],
    /// whose words read as themselves in every shell, here and past ssh.
    pub fn source(&self, target: &str, host: Option<&str>) -> Source {
        let command = self
            .command
            .replace("{target}", &sh_quote(target))
            .replace("{host}", &sh_quote(host.unwrap_or(LOCAL_HOST)));
        Source {
            origin: Origin::Config,
            kind: self.kind,
            label: self.name.clone(),
            tool: self.tool.clone().unwrap_or_default(),
            command,
            subject: target.to_owned(),
            env: None,
            url: None,
            needs: None,
            missing: None,
        }
    }
}

impl ObserveConfig {
    /// The checks a schema cannot express: names unique and not empty, commands not
    /// empty, providers' keys and values ([`ProviderConfig::check`]).
    pub fn validate(&self) -> Result<(), String> {
        for (env, defaults) in &self.envs {
            check_word("an env in observe.envs", env)?;
            defaults
                .check()
                .map_err(|e| format!("observe.envs.{env}: {e}"))?;
            if !self.providers.iter().any(|p| p.env.as_ref() == Some(env)) {
                return Err(format!(
                    "observe.envs.{env}: no provider in observe.providers has env {env}"
                ));
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for p in self.resolved_providers() {
            p.check()?;
            if !names.insert(p.name.clone()) {
                return Err(format!("observe.providers: {:?} is listed twice", p.name));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for s in &self.sources {
            if s.name.trim().is_empty() {
                return Err("observe.sources: a source has an empty name".to_owned());
            }
            if !seen.insert(s.name.as_str()) {
                return Err(format!("observe.sources: {:?} is listed twice", s.name));
            }
            if s.command.trim().is_empty() {
                return Err(format!("observe.sources[{}]: command is empty", s.name));
            }
        }
        Ok(())
    }

    /// The providers, each with its env's defaults (`observe.envs`) merged
    /// under its own keys.
    pub fn resolved_providers(&self) -> Vec<ProviderConfig> {
        self.providers
            .iter()
            .map(|p| match p.env.as_ref().and_then(|e| self.envs.get(e)) {
                Some(defaults) => p.with_defaults(defaults),
                None => p.clone(),
            })
            .collect()
    }

    /// The providers' sources offered for `target`, every environment's (the
    /// picker and `--print` keep one with [`Source::in_env`]), in the order
    /// listed, with `--project` over the GCP providers' `project`. Each provider
    /// is checked again after that ([`ProviderConfig::check`]); the error names
    /// it.
    pub fn provider_sources(
        &self,
        target: &str,
        project: Option<&str>,
        viewer: Viewer,
    ) -> Result<Vec<Source>, String> {
        let mut out = Vec::new();
        for p in self.resolved_providers() {
            if p.offers(target) {
                out.extend(p.sources(target, project, viewer)?);
            }
        }
        Ok(out)
    }

    /// The sources of the config offered for `target`, in the order listed.
    pub fn sources_for(&self, target: &str, host: Option<&str>) -> Vec<Source> {
        self.sources
            .iter()
            .filter(|s| s.offers(target))
            .map(|s| s.source(target, host))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_stay_bare_and_the_rest_are_single_quoted() {
        assert_eq!(sh_quote("api.service"), "api.service");
        assert_eq!(sh_quote("user@my-host"), "user@my-host");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote("a;b|c&d"), "'a;b|c&d'");
    }

    /// Whether a backslash appears between single quotes, where fish reads `\\` and
    /// `\'` as escapes and sh does not.
    fn backslash_inside_quotes(q: &str) -> bool {
        let mut inside = false;
        let mut chars = q.chars();
        while let Some(c) = chars.next() {
            match c {
                '\'' => inside = !inside,
                '\\' if inside => return true,
                // Outside quotes a backslash escapes the next character.
                '\\' => {
                    chars.next();
                }
                _ => {}
            }
        }
        false
    }

    #[test]
    fn quoted_words_never_hold_a_backslash_inside_quotes() {
        for s in ["it's", "a'b'c", "x y", "\\", "a\\'b", "unit\\x2d.service"] {
            let q = sh_quote(s);
            assert!(!backslash_inside_quotes(&q), "{s:?} -> {q}");
        }
        assert_eq!(sh_quote("a\\b"), r"'a'\\'b'");
    }

    #[test]
    fn targets_and_hosts_refuse_options_and_shell_syntax() {
        assert!(check_word("target", "api").is_ok());
        assert!(check_word("host", "user@my-host").is_ok());
        assert!(check_word("target", "api_v2.web-1").is_ok());
        assert!(check_word("target", "").is_err());
        assert!(check_word("host", "-oProxyCommand=x").is_err());
        assert!(check_word("target", "api; rm").is_err());
        assert!(check_word("target", "a'b").is_err());
        assert!(check_word("target", "a$b").is_err());
    }

    #[test]
    fn journald_reads_the_unit_over_ssh_as_board_surf_observe_shows() {
        let s = journald(Some("my-host"), "api.service");
        assert_eq!(
            s.command,
            "ssh -- my-host 'journalctl -u api.service -f -o json' \
             | jq -c '{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}' | lnav"
        );
        assert_eq!(s.label, "api.service, follow");
        let local = journald(None, "api.service");
        assert!(
            local.command.starts_with("journalctl -u api.service "),
            "{}",
            local.command
        );
        let user = journald_user(Some("my-host"), "sync.service");
        assert!(
            user.command
                .starts_with("ssh -- my-host 'journalctl --user-unit sync.service -f"),
            "{}",
            user.command
        );
        assert_eq!(user.label, "sync.service (user), follow");
    }

    #[test]
    fn docker_and_coolify_follow_the_container_log() {
        let d = docker(Some("my-host"), "api", "", false);
        assert_eq!(d.origin, Origin::Docker);
        assert_eq!(d.label, "api container");
        assert_eq!(
            d.command,
            "ssh -- my-host 'docker logs -f --tail 500 -- api' 2>&1 | lnav"
        );
        let c = docker(None, "api-app", "api", true);
        assert_eq!(c.origin, Origin::Coolify);
        assert_eq!(c.label, "api-app container (api)");
        assert_eq!(c.subject, "api-app api");
        assert_eq!(docker(None, "db", "db", false).label, "db container");
    }

    #[test]
    fn traefik_keeps_the_targets_hosts_and_netdata_reads_values() {
        let t = traefik(Some("my-host"), "proxy", "api");
        assert_eq!(
            t.command,
            "ssh -- my-host 'docker logs -f --tail 500 -- proxy' 2>&1 | jq -cR \
             'fromjson? | select((.RequestHost // \"\") | startswith(\"api.\"))' | lnav"
        );
        let n = netdata(Some("my-host"), "api", Viewer::Visidata);
        assert_eq!(n.kind, SignalKind::Metrics);
        assert_eq!(n.tool, "visidata");
        assert!(
            n.command.starts_with(
                "ssh -- my-host 'curl -fsS '\\''http://localhost:19999/api/v1/allmetrics?format=json'\\''' | jq -c "
            ),
            "{}",
            n.command
        );
        assert!(n.command.ends_with("| vd -f jsonl"), "{}", n.command);
        let plain = netdata(None, "api.v2", Viewer::Plain);
        assert_eq!(plain.tool, "jq + less");
        assert!(
            plain.command.ends_with("@tsv' | less -S"),
            "{}",
            plain.command
        );
        assert!(
            plain.command.contains(r"api'\\''\\'.v2"),
            "{}",
            plain.command
        );
    }

    /// One POSIX shell's split of `line` into words: quotes and backslashes
    /// removed, as `sh` would hand them to a program. Panics on anything that would
    /// make the shell do more than split (an unquoted `;`, `|`, `&`, `$`, a
    /// backtick, a redirect, a glob): a line that holds one would run it.
    fn sh_words(line: &str) -> Vec<String> {
        let mut commands = sh_commands(line, false);
        assert_eq!(commands.len(), 1, "one command in {line}");
        commands.remove(0)
    }

    /// [`sh_words`] for a list of commands: `; ` between them is the one piece of
    /// syntax let through, and only when `list` says so.
    fn sh_commands(line: &str, list: bool) -> Vec<Vec<String>> {
        let mut commands = Vec::new();
        let mut words = Vec::new();
        let mut word: Option<String> = None;
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                ';' if list => {
                    words.extend(word.take());
                    commands.push(std::mem::take(&mut words));
                }
                ' ' | '\t' => {
                    if let Some(w) = word.take() {
                        words.push(w);
                    }
                }
                '\'' => {
                    let w = word.get_or_insert_with(String::new);
                    loop {
                        match chars.next() {
                            Some('\'') => break,
                            Some(c) => w.push(c),
                            None => panic!("unclosed ' in {line}"),
                        }
                    }
                }
                '\\' => word
                    .get_or_insert_with(String::new)
                    .push(chars.next().expect("a character after \\")),
                ';' | '|' | '&' | '$' | '`' | '<' | '>' | '(' | ')' | '*' | '?' | '[' | '"'
                | '\n' | '~' | '#' => {
                    panic!("{c:?} unquoted in {line}")
                }
                c => word.get_or_insert_with(String::new).push(c),
            }
        }
        words.extend(word);
        commands.push(words);
        commands
    }

    const HOSTILE: [&str; 9] = [
        "x;touch${IFS}/tmp/p.service",
        "x; rm -rf ~",
        "$(reboot).service",
        "`reboot`.service",
        "a'b\"c.service",
        r"dev-disk-by\x2dlabel.service",
        "x\ny.service",
        "a b\\",
        "*",
    ];

    #[test]
    fn a_hostile_unit_name_is_one_word_on_the_far_side_of_ssh() {
        for name in HOSTILE {
            let argv = ["journalctl", "-u", name, "-f"];
            let line = on_host(Some("my-host"), &argv);
            // Here: the pane's sh hands ssh its options, the host and one command.
            let here = sh_words(&line);
            assert_eq!(here[..3], ["ssh", "--", "my-host"], "{line}");
            assert_eq!(here.len(), 4, "{line} -> {here:?}");
            // There: ssh joins what it got with spaces, and the login shell splits
            // it again, into the words tde meant.
            let there = sh_words(&here[3..].join(" "));
            assert_eq!(there, argv, "{name:?}: {line}");
            // And with no host, one split is all it gets.
            assert_eq!(sh_words(&on_host(None, &argv)), argv, "{name:?}");
        }
    }

    /// The same, through real shells: the pane's `sh -c`, a stand-in `ssh` that
    /// does what ssh does with its command (join the words, hand them to the
    /// remote shell), and `printf` printing each argument it got.
    #[cfg(unix)]
    #[test]
    fn a_hostile_unit_name_survives_two_real_shells() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("tde-observe-ssh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let ssh = dir.join("ssh");
        std::fs::write(
            &ssh,
            "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift 2\nexec sh -c \"$*\"\n",
        )
        .expect("stub");
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = format!(
            "{}:{}",
            dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        for name in HOSTILE {
            let name = name.replace("/tmp/p", &dir.join("p").display().to_string());
            let line = on_host(Some("my-host"), &["printf", "<%s>", "-u", &name]);
            let out = std::process::Command::new("sh")
                .args(["-c", &line])
                .current_dir(&dir)
                .env("PATH", &path)
                .output()
                .expect("sh");
            assert!(out.status.success(), "{line}: {out:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                format!("<-u><{name}>"),
                "{line}"
            );
        }
        assert!(!dir.join("p.service").exists(), "nothing ran");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn metrics(proxy: &str, port: u16) -> TraefikMetrics {
        TraefikMetrics {
            proxy: proxy.to_owned(),
            port,
            address: String::new(),
        }
    }

    #[test]
    fn traefik_s_request_rate_samples_twice_in_one_ssh() {
        let r = traefik_rate(
            Some("my-host"),
            &metrics("proxy", 8082),
            "api",
            &[],
            Viewer::Visidata,
        );
        assert_eq!(r.kind, SignalKind::Metrics);
        assert_eq!(r.origin, Origin::Traefik);
        assert_eq!(r.label, "request rate api.*, over 10s");
        assert_eq!(r.tool, "visidata");
        let (remote, view) = r.command.split_once(" | ").expect("a pipe");
        assert!(view.starts_with("jq -cRs '"), "{view}");
        assert!(view.ends_with("| vd -f jsonl"), "{view}");
        // Here: ssh, its `--`, the host and one command word.
        let here = sh_words(remote);
        assert_eq!(here[..3], ["ssh", "--", "my-host"], "{remote}");
        assert_eq!(here.len(), 4, "{here:?}");
        // There: `sh -c` and the line with both samples.
        let there = sh_words(&here[3]);
        assert_eq!(
            there,
            [
                "sh",
                "-c",
                "docker exec -- proxy wget -qO- http://127.0.0.1:8082/metrics; echo @tde-next; \
                 sleep 10; docker exec -- proxy wget -qO- http://127.0.0.1:8082/metrics"
            ]
        );
        let plain = traefik_rate(None, &metrics("proxy", 8080), "api.v2", &[], Viewer::Plain);
        assert!(plain.command.starts_with("sh -c "), "{}", plain.command);
        assert!(
            plain.command.ends_with("@tsv' | less -S"),
            "{}",
            plain.command
        );
        assert!(
            plain.command.contains(r"api'\\''\\'.v2"),
            "{}",
            plain.command
        );
    }

    /// A proxy named by a hostile host survives the three shells the rate command
    /// goes through: the pane's, the host's login shell, and the `sh -c` there.
    #[test]
    fn a_hostile_proxy_name_is_one_word_in_the_rate_command() {
        for name in HOSTILE {
            let r = traefik_rate(
                Some("my-host"),
                &metrics(name, 8080),
                "api",
                &[],
                Viewer::Visidata,
            );
            let (remote, _) = r.command.split_once(" | ").expect("a pipe");
            let here = sh_words(remote);
            assert_eq!(here.len(), 4, "{remote}");
            let there = sh_words(&here[3]);
            assert_eq!(there[..2], ["sh", "-c"], "{name:?}");
            // The line `sh -c` runs: a sample, a marker, a sleep, a sample.
            let line = &there[2];
            let sample = [
                "docker",
                "exec",
                "--",
                name,
                "wget",
                "-qO-",
                "http://127.0.0.1:8080/metrics",
            ];
            assert_eq!(
                sh_commands(line, true),
                [
                    sample.to_vec(),
                    vec!["echo", "@tde-next"],
                    vec!["sleep", "10"],
                    sample.to_vec()
                ],
                "{name:?}: {line}"
            );
        }
    }

    /// The rate's jq, run on two samples of traefik's counters, when jq is here:
    /// one row per router or service named by the target and status code, the
    /// difference over the interval.
    #[cfg(unix)]
    #[test]
    fn the_rate_is_the_counters_difference_over_the_interval() {
        if std::process::Command::new("jq")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let r = traefik_rate(None, &metrics("proxy", 8080), "api", &[], Viewer::Visidata);
        let from = r.command.find("| jq ").expect("jq") + 2;
        let to = r.command.rfind(" | vd").expect("vd");
        let jq = &r.command[from..to];
        let sample = |n: u32| {
            format!(
                "# TYPE traefik_service_requests_total counter\n\
                 traefik_service_requests_total{{code=\"200\",method=\"GET\",protocol=\"http\",service=\"api-app@docker\"}} {n}\n\
                 traefik_service_requests_total{{code=\"200\",method=\"GET\",protocol=\"http\",service=\"web@docker\"}} {n}\n\
                 traefik_router_requests_total{{code=\"200\",method=\"GET\",protocol=\"http\",router=\"api@docker\",service=\"api-app@docker\"}} {n}\n"
            )
        };
        let input = format!("{}@tde-next\n{}", sample(100), sample(150));
        let mut child = std::process::Command::new("sh")
            .args(["-c", jq])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        use std::io::Write as _;
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write");
        let out = child.wait_with_output().expect("jq");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "{\"kind\":\"router\",\"name\":\"api@docker\",\"code\":\"200\",\"per_second\":5,\"total\":150}\n\
             {\"kind\":\"service\",\"name\":\"api-app@docker\",\"code\":\"200\",\"per_second\":5,\"total\":150}\n"
        );
    }

    #[test]
    fn a_discovery_keeps_only_clean_names_and_known_proxies() {
        let d = Discovery {
            units: vec![
                "api.service".to_owned(),
                "x\u{1b}[2J.service".to_owned(),
                "api\u{202e}.service".to_owned(),
                "api.socket".to_owned(),
            ],
            user_units: vec!["sync.service".to_owned()],
            containers: vec![
                Container {
                    name: "proxy".to_owned(),
                    image: "traefik:v3".to_owned(),
                    ..Container::default()
                },
                Container {
                    name: "bad".to_owned(),
                    image: "app\u{7}".to_owned(),
                    ..Container::default()
                },
                Container {
                    name: "-api".to_owned(),
                    image: "app:1".to_owned(),
                    ..Container::default()
                },
                Container {
                    name: "api".to_owned(),
                    image: "app:1".to_owned(),
                    traefik_names: vec![
                        "http-0-abc".to_owned(),
                        "-x".to_owned(),
                        "a|b".to_owned(),
                        "a\u{1b}".to_owned(),
                    ],
                    ..Container::default()
                },
            ],
            traefik_metrics: vec![
                metrics("proxy", 8080),
                metrics("bad", 8080),
                metrics("-api", 8080),
                TraefikMetrics {
                    address: "x;y".to_owned(),
                    ..metrics("proxy", 8080)
                },
            ],
        }
        .cleaned();
        assert_eq!(d.units, ["api.service"]);
        assert_eq!(d.user_units, ["sync.service"]);
        assert_eq!(
            d.containers
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["proxy", "api"],
            "no control character, no leading -"
        );
        assert_eq!(d.containers[1].traefik_names, ["http-0-abc"]);
        assert_eq!(d.traefik_metrics, [metrics("proxy", 8080)]);
        let (sources, adapters) = d.sources(Some("my-host"), "api", Viewer::Visidata);
        assert_eq!(adapters, ["journald", "docker", "traefik"]);
        assert!(sources.iter().any(|s| s.label.starts_with("request rate")));
    }

    #[test]
    fn a_last_list_s_age_reads_short() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(-5), "just now");
        assert_eq!(ago(9 * 60), "9m ago");
        assert_eq!(ago(2 * 3600 + 59), "2h ago");
        assert_eq!(ago(3 * 86_400), "3d ago");
        assert_eq!(ago(400 * 86_400), "over a year ago");
        assert_eq!(ago(i64::MAX), "over a year ago");
        // An edited file's time: never an overflow, never a negative age.
        assert_eq!(age(1_000, i64::MIN), i64::MAX);
        assert_eq!(ago(age(1_000, i64::MIN)), "over a year ago");
        assert_eq!(age(1_000, 5_000), 0, "from the future");
        assert_eq!(ago(age(1_000, 5_000)), "just now");
        assert_eq!(age(i64::MIN, i64::MAX), 0);
    }

    #[test]
    fn a_unit_or_container_starting_with_a_dash_is_never_an_option() {
        let d = Discovery {
            units: vec!["-x.service".to_owned(), "api.service".to_owned()],
            containers: vec![Container {
                name: "--privileged".to_owned(),
                image: "app:1".to_owned(),
                ..Container::default()
            }],
            ..Discovery::default()
        }
        .cleaned();
        assert_eq!(d.units, ["api.service"]);
        assert!(d.containers.is_empty());
        // A container name is after `--` wherever it is an argument.
        assert!(docker(None, "api", "", false).command.contains(" -- api"));
        assert!(traefik(None, "proxy", "api").command.contains(" -- proxy"));
    }

    #[test]
    fn the_metrics_url_follows_the_entry_point_s_address() {
        assert_eq!(metrics("p", 8082).url(), "http://127.0.0.1:8082/metrics");
        let at = |a: &str| TraefikMetrics {
            address: a.to_owned(),
            ..metrics("p", 8082)
        };
        assert_eq!(at("192.0.2.5").url(), "http://192.0.2.5:8082/metrics");
        assert_eq!(at("2001:db8::1").url(), "http://[2001:db8::1]:8082/metrics");
        assert_eq!(at("traefik").url(), "http://traefik:8082/metrics");
        for bad in ["", "-x", "a b", "x;y", "a/b", "$(x)"] {
            assert!(!bind_address(bad), "{bad:?}");
        }
        let r = traefik_rate(None, &at("192.0.2.5"), "api", &[], Viewer::Visidata);
        assert!(
            r.command
                .contains("wget -qO- http://192.0.2.5:8082/metrics"),
            "{}",
            r.command
        );
    }

    /// Coolify names a router by an id: the rate is kept to the routers the
    /// target's containers define in their labels, as well as to the target's name.
    #[test]
    fn coolify_s_routers_are_found_by_their_containers_labels() {
        let d = Discovery {
            containers: vec![
                Container {
                    name: "proxy".to_owned(),
                    image: "traefik:v3".to_owned(),
                    coolify: true,
                    ..Container::default()
                },
                Container {
                    name: "abc123-api".to_owned(),
                    image: "app:1".to_owned(),
                    coolify: true,
                    service: "api".to_owned(),
                    traefik_names: vec!["http-0-abc123".to_owned(), "https-0-abc123".to_owned()],
                },
                Container {
                    name: "web".to_owned(),
                    image: "web:1".to_owned(),
                    traefik_names: vec!["http-0-web".to_owned()],
                    ..Container::default()
                },
            ],
            traefik_metrics: vec![metrics("proxy", 8082)],
            ..Discovery::default()
        };
        assert_eq!(
            d.traefik_names_for("api"),
            ["http-0-abc123", "https-0-abc123"]
        );
        assert!(d.traefik_names_for("thing").is_empty());
        let (sources, _) = d.sources(Some("my-host"), "api", Viewer::Visidata);
        let rate = sources
            .iter()
            .find(|s| s.label.starts_with("request rate"))
            .expect("a rate");
        assert!(
            rate.command
                .contains("(^|[^a-z0-9])api|^(http-0-abc123|https-0-abc123)@"),
            "{}",
            rate.command
        );
        assert!(!rate.command.contains("http-0-web"), "{}", rate.command);
    }

    /// The rate's jq keeps a router Coolify named by an id, when jq is here.
    #[cfg(unix)]
    #[test]
    fn the_rate_keeps_a_router_named_by_its_labels() {
        if std::process::Command::new("jq")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let names = vec!["http-0-abc123".to_owned()];
        let r = traefik_rate(
            None,
            &metrics("proxy", 8080),
            "api",
            &names,
            Viewer::Visidata,
        );
        let from = r.command.find("| jq ").expect("jq") + 2;
        let to = r.command.rfind(" | vd").expect("vd");
        let jq = &r.command[from..to];
        let sample = |n: u32| {
            format!(
                "traefik_router_requests_total{{code=\"200\",router=\"http-0-abc123@docker\",service=\"x\"}} {n}\n\
                 traefik_router_requests_total{{code=\"200\",router=\"http-0-web@docker\",service=\"y\"}} {n}\n"
            )
        };
        let input = format!("{}@tde-next\n{}", sample(10), sample(30));
        let mut child = std::process::Command::new("sh")
            .args(["-c", jq])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        use std::io::Write as _;
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write");
        let out = child.wait_with_output().expect("jq");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "{\"kind\":\"router\",\"name\":\"http-0-abc123@docker\",\"code\":\"200\",\"per_second\":2,\"total\":30}\n"
        );
    }

    /// With a Prometheus server on the host, the rate is its last hour, asked on
    /// its HTTP API: the query URL-encoded, one word on the far side of ssh.
    #[test]
    fn a_prometheus_server_gives_the_last_hour() {
        let names = vec!["http-0-abc123".to_owned()];
        assert_eq!(
            prometheus_query("api.v2", &names),
            r#"sum by (router, code) (rate(traefik_router_requests_total{router=~"(?i)(.*[^a-z0-9])?api\\.v2.*|(http-0-abc123)@.*"}[1h]))"#
        );
        let p = Prometheus::Container("prom".to_owned());
        let r = prometheus_rate(Some("my-host"), &p, "api", &names, Viewer::Visidata);
        assert_eq!(r.label, "request rate api.*, last 1h");
        assert_eq!(r.origin, Origin::Traefik);
        assert_eq!(r.kind, SignalKind::Metrics);
        let (remote, view) = r.command.split_once(" | ").expect("a pipe");
        assert!(view.starts_with("jq -c '.data.result[]"), "{view}");
        let here = sh_words(remote);
        assert_eq!(here[..3], ["ssh", "--", "my-host"], "{remote}");
        assert_eq!(here.len(), 4, "{here:?}");
        let there = sh_words(&here[3]);
        assert_eq!(there[..6], ["docker", "exec", "--", "prom", "wget", "-qO-"]);
        assert_eq!(there.len(), 7, "{there:?}");
        let url = &there[6];
        assert!(
            url.starts_with("http://127.0.0.1:9090/api/v1/query?query=sum%20by%20%28router"),
            "{url}"
        );
        assert!(
            url.chars()
                .all(|c| c.is_ascii_alphanumeric() || ":/?=%-._~".contains(c)),
            "{url}"
        );
        // A unit: curl on the host.
        let u = prometheus_rate(None, &Prometheus::Unit, "api", &[], Viewer::Plain);
        let (local, _) = u.command.split_once(" | ").expect("a pipe");
        let words = sh_words(local);
        assert_eq!(words[..2], ["curl", "-fsS"], "{local}");
        assert_eq!(words.len(), 3);
        // A hostile container name is one word after `--`.
        for name in HOSTILE {
            let r = prometheus_rate(
                Some("my-host"),
                &Prometheus::Container(name.to_owned()),
                "api",
                &[],
                Viewer::Visidata,
            );
            let (remote, _) = r.command.split_once(" | ").expect("a pipe");
            let here = sh_words(remote);
            assert_eq!(here.len(), 4, "{remote}");
            let there = sh_words(&here[3]);
            assert_eq!(there[..4], ["docker", "exec", "--", name], "{name:?}");
        }
    }

    #[test]
    fn the_probe_s_prometheus_replaces_the_ten_second_sample() {
        let mut d = Discovery {
            units: vec!["api.service".to_owned()],
            containers: vec![Container {
                name: "proxy".to_owned(),
                image: "traefik:v3".to_owned(),
                ..Container::default()
            }],
            traefik_metrics: vec![metrics("proxy", 8082)],
            ..Discovery::default()
        };
        let rate = |d: &Discovery| {
            d.sources(None, "api", Viewer::Visidata)
                .0
                .into_iter()
                .find(|s| s.label.starts_with("request rate"))
                .map(|s| s.label)
        };
        assert_eq!(rate(&d).as_deref(), Some("request rate api.*, over 10s"));
        d.units.push("prometheus.service".to_owned());
        assert_eq!(d.prometheus(), Some(Prometheus::Unit));
        assert_eq!(rate(&d).as_deref(), Some("request rate api.*, last 1h"));
        d.containers.push(Container {
            name: "prom".to_owned(),
            image: "prom/prometheus:v2".to_owned(),
            ..Container::default()
        });
        assert_eq!(
            d.prometheus(),
            Some(Prometheus::Container("prom".to_owned()))
        );
    }

    #[test]
    fn checked_words_are_bare_in_every_shell() {
        let allowed = ('a'..='z')
            .chain('A'..='Z')
            .chain('0'..='9')
            .chain(['.', '_', '-', '@', ':']);
        for c in allowed {
            let w = format!("a{c}");
            assert!(check_word("target", &w).is_ok(), "{w}");
            assert_eq!(sh_quote(&w), w, "{c:?} would need quoting");
        }
    }

    #[test]
    fn config_sources_fill_in_target_and_host_quoted() {
        let cfg = ObserveConfig {
            sources: vec![
                ObserveSourceConfig {
                    name: "nginx".to_owned(),
                    kind: SignalKind::Logs,
                    targets: vec!["api".to_owned()],
                    command: "ssh {host} tail -F /var/log/nginx/{target}.log | lnav".to_owned(),
                    tool: Some("lnav".to_owned()),
                },
                ObserveSourceConfig {
                    name: "grafana".to_owned(),
                    kind: SignalKind::Metrics,
                    targets: Vec::new(),
                    command: "echo {target}".to_owned(),
                    tool: None,
                },
            ],
            providers: Vec::new(),
            envs: std::collections::BTreeMap::new(),
        };
        assert!(cfg.validate().is_ok());
        let api = cfg.sources_for("api", Some("my-host"));
        assert_eq!(api.len(), 2);
        assert_eq!(
            api[0].command,
            "ssh my-host tail -F /var/log/nginx/api.log | lnav"
        );
        let web = cfg.sources_for("web", None);
        assert_eq!(web.len(), 1);
        assert_eq!(web[0].label, "grafana");
        let odd = cfg.sources_for("a b", None);
        assert_eq!(odd[0].command, "echo 'a b'");
    }

    #[test]
    fn config_names_are_unique_and_commands_not_empty() {
        let s = |name: &str, command: &str| ObserveSourceConfig {
            name: name.to_owned(),
            kind: SignalKind::Logs,
            targets: Vec::new(),
            command: command.to_owned(),
            tool: None,
        };
        let twice = ObserveConfig {
            sources: vec![s("a", "x"), s("a", "y")],
            ..ObserveConfig::default()
        };
        assert!(twice.validate().is_err());
        let empty = ObserveConfig {
            sources: vec![s("a", " ")],
            ..ObserveConfig::default()
        };
        assert!(empty.validate().is_err());
        let p = |name: &str| ProviderConfig {
            name: name.to_owned(),
            ..provider::sample()[0].clone()
        };
        let providers = ObserveConfig {
            providers: vec![p("aws"), p("aws")],
            ..ObserveConfig::default()
        };
        assert_eq!(
            providers.validate(),
            Err("observe.providers: \"aws\" is listed twice".to_owned())
        );
    }

    #[test]
    fn every_env_s_providers_are_offered_and_in_env_keeps_one() {
        let cfg = ObserveConfig {
            providers: provider::sample(),
            ..ObserveConfig::default()
        };
        let all = cfg
            .provider_sources("api", None, Viewer::Visidata)
            .expect("sources");
        assert!(all.iter().any(|s| s.env.as_deref() == Some("staging")));
        assert!(all.iter().any(|s| s.env.as_deref() == Some("prod")));
        let prod: Vec<_> = all.iter().filter(|s| s.in_env(Some("prod"))).collect();
        assert!(!prod.is_empty());
        assert!(
            prod.iter().all(|s| s.env.as_deref() == Some("prod")),
            "{prod:?}"
        );
        let host = journald(Some("my-host"), "api.service");
        assert!(host.in_env(Some("prod")), "a host's source has no env");
    }

    fn with_envs() -> ObserveConfig {
        let mut gcp = ProviderConfig::new("gcp-prod", ProviderKind::Gcp);
        gcp.env = Some("prod".to_owned());
        let mut aws = ProviderConfig::new("aws-prod", ProviderKind::Cloudwatch);
        aws.env = Some("prod".to_owned());
        aws.region = Some("eu-west-1".to_owned());
        let mut staging = ProviderConfig::new("aws-staging", ProviderKind::Cloudwatch);
        staging.env = Some("staging".to_owned());
        let prod = EnvDefaults {
            service: Some("/ecs/{target}-{env}".to_owned()),
            profile: Some("prod".to_owned()),
            region: Some("us-east-1".to_owned()),
            project: Some("my-project".to_owned()),
            ..EnvDefaults::default()
        };
        ObserveConfig {
            providers: vec![gcp, aws, staging],
            envs: [("prod".to_owned(), prod)].into(),
            ..ObserveConfig::default()
        }
    }

    #[test]
    fn env_defaults_merge_under_the_providers_of_that_env() {
        let cfg = with_envs();
        assert_eq!(cfg.validate(), Ok(()));
        let p = cfg.resolved_providers();
        // GCP takes the project and the service, not the AWS keys.
        assert_eq!(p[0].project.as_deref(), Some("my-project"));
        assert_eq!(p[0].profile, None);
        assert_eq!(p[0].service_for("api"), "/ecs/api-prod");
        // CloudWatch takes the profile; its own region wins.
        assert_eq!(p[1].profile.as_deref(), Some("prod"));
        assert_eq!(p[1].region.as_deref(), Some("eu-west-1"));
        assert_eq!(p[1].project, None);
        // Another env's provider takes none of them.
        assert_eq!(p[2].profile, None);
        assert_eq!(p[2].service, None);
    }

    #[test]
    fn env_defaults_are_checked_and_must_name_a_provider_s_env() {
        let mut cfg = with_envs();
        cfg.envs.insert("prd".to_owned(), EnvDefaults::default());
        assert_eq!(
            cfg.validate(),
            Err("observe.envs.prd: no provider in observe.providers has env prd".to_owned())
        );
        let mut cfg = with_envs();
        if let Some(d) = cfg.envs.get_mut("prod") {
            d.region = Some("US EAST".to_owned());
        }
        assert!(cfg.validate().is_err());
        let mut cfg = with_envs();
        if let Some(d) = cfg.envs.get_mut("prod") {
            d.region = Some("US_EAST".to_owned());
        }
        assert!(
            cfg.validate()
                .is_err_and(|e| e.contains("not an AWS region")),
            "a word, but no AWS region, even where no provider takes it"
        );
    }

    #[test]
    fn project_flag_reaches_gcp_only_and_is_checked_again() {
        let mut cfg = with_envs();
        let mut nr = ProviderConfig::new("nr", ProviderKind::Newrelic);
        nr.account = Some("1234567".to_owned());
        cfg.providers.push(nr);
        let all = cfg
            .provider_sources("api", Some("other-project"), Viewer::Plain)
            .expect("sources");
        let gcp: Vec<_> = all.iter().filter(|s| s.origin.name() == "gcp").collect();
        assert!(
            gcp[0].command.contains("--project=other-project"),
            "{gcp:?}"
        );
        let nr = all
            .iter()
            .find(|s| s.origin.name() == "newrelic")
            .expect("newrelic");
        assert!(nr.command.contains("--accountId 1234567"), "{}", nr.command);
        // A flag that would not pass the check is refused, not written.
        assert!(
            cfg.provider_sources("api", Some("a b"), Viewer::Plain)
                .is_err()
        );
    }

    #[test]
    fn netdata_s_dashboard_opens_in_the_browser_on_the_host_s_name() {
        let s = netdata_browser(Some("ops@my-host"), "api");
        assert_eq!(s.url.as_deref(), Some("http://my-host:19999/"));
        assert_eq!(s.tool, "browser ↗");
        assert_eq!(s.label, "ops@my-host · dashboard");
        assert_eq!(
            netdata_browser(None, "api").url.as_deref(),
            Some("http://localhost:19999/")
        );
    }

    #[test]
    fn a_query_matches_every_word_against_adapter_kind_and_label() {
        let s = journald(Some("my-host"), "api.service");
        assert!(s.matches("api logs"));
        assert!(s.matches("JOURNALD"));
        assert!(s.matches(""));
        assert!(!s.matches("api metrics"));
        assert!(!s.matches("web"));
    }

    #[test]
    fn a_target_matches_names_not_the_middle_of_words() {
        for unit in [
            "api",
            "api.service",
            "api-gateway.service",
            "api@1",
            "my-api.service",
        ] {
            assert!(journald(None, unit).matches("api"), "{unit}");
        }
        for unit in ["rapid.service", "tapir.service", "capi.service"] {
            assert!(!journald(None, unit).matches("api"), "{unit}");
        }
        // Typing narrows by the start of a name, and a name with marks matches whole.
        assert!(journald(None, "api-gateway.service").matches("api-gate"));
        assert!(journald(None, "api-gateway.service").matches("jour gate"));
        assert!(!journald(None, "api-gateway.service").matches("gateway-api"));
    }
}
