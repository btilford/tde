//! Hosted log and metric providers for `tde observe` (`observe.providers`):
//! CloudWatch Logs, Google Cloud Logging, Datadog, Elasticsearch and OpenSearch
//! (with Kibana or Dashboards), Grafana Loki, Azure Monitor, Splunk and New Relic.
//!
//! Principle 7 holds here as on a host: tde stores no log line and no metric. It
//! writes the command of the provider's own CLI (`aws`, `gcloud`, `logcli`, `az`,
//! `newrelic`), or of `curl` against the provider's API where there is no CLI that
//! reads logs (Datadog, Elasticsearch, Splunk), and the pane runs it. A provider
//! is offered only when the config names it: tde never guesses credentials.
//!
//! The commands run on this machine, never through `--host`'s ssh: the
//! credentials (an AWS profile, `gcloud auth`, an API key in the environment) live
//! on the workstation. A secret never enters a command line: an API key is read
//! from the environment variable the config names, by the pane's `sh`, and handed
//! to curl on its standard input (`printf … | curl -H @-`), so it is neither in
//! the command tde prints nor in curl's arguments.
//!
//! Every value from the config or a flag is checked first ([`ProviderConfig::check`])
//! and then quoted twice over where it lands: once for the query language it is
//! put in (LogQL, KQL, SPL, NRQL, a Logging filter, JSON), once as a shell word
//! ([`sh_quote`]).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Origin, SignalKind, Source, Viewer, check_word, on_host, sh_quote, url_encode, view};

/// How far back a query that cannot follow (an API, `gcloud logging read`) reads.
pub const LOOKBACK: &str = "15m";

/// The kinds of provider tde writes commands for.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// AWS CloudWatch Logs, through the AWS CLI (`aws logs tail`).
    Cloudwatch,
    /// Google Cloud Logging, through the Google Cloud CLI (`gcloud logging`).
    Gcp,
    /// Datadog, through its Logs API with curl: it has no CLI that reads logs.
    Datadog,
    /// Elasticsearch, through its `_search` API with curl; Kibana's Discover in
    /// the browser when `ui_url` is set.
    Elasticsearch,
    /// OpenSearch, as Elasticsearch; OpenSearch Dashboards' Discover when
    /// `ui_url` is set.
    Opensearch,
    /// Grafana Loki, through `logcli`.
    Loki,
    /// Azure Monitor Logs, through the Azure CLI (`az monitor log-analytics query`).
    Azure,
    /// Splunk, through its search REST API with curl.
    Splunk,
    /// New Relic, through the New Relic CLI (`newrelic nrql query`).
    Newrelic,
}

impl ProviderKind {
    /// Every kind, in the order the docs list them.
    pub const ALL: [Self; 9] = [
        Self::Cloudwatch,
        Self::Gcp,
        Self::Datadog,
        Self::Elasticsearch,
        Self::Opensearch,
        Self::Loki,
        Self::Azure,
        Self::Splunk,
        Self::Newrelic,
    ];

    /// Its name, as the config and a row write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cloudwatch => "cloudwatch",
            Self::Gcp => "gcp",
            Self::Datadog => "datadog",
            Self::Elasticsearch => "elasticsearch",
            Self::Opensearch => "opensearch",
            Self::Loki => "loki",
            Self::Azure => "azure",
            Self::Splunk => "splunk",
            Self::Newrelic => "newrelic",
        }
    }

    /// The program its commands run, looked for on `PATH`.
    pub const fn program(self) -> &'static str {
        match self {
            Self::Cloudwatch => "aws",
            Self::Gcp => "gcloud",
            Self::Datadog | Self::Elasticsearch | Self::Opensearch | Self::Splunk => "curl",
            Self::Loki => "logcli",
            Self::Azure => "az",
            Self::Newrelic => "newrelic",
        }
    }

    /// The optional keys of `observe.providers` it reads, beside `name`, `kind`,
    /// `env`, `targets`, `service` and `services`, which every kind reads.
    const fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Cloudwatch => &["profile", "region"],
            Self::Gcp => &["project", "service_field", "env_field"],
            Self::Datadog => &["url", "ui_url", "index", "metric"],
            Self::Elasticsearch | Self::Opensearch => &[
                "url",
                "ui_url",
                "index",
                "service_field",
                "env_field",
                "auth_env",
            ],
            Self::Loki => &["url", "project", "service_field", "env_field"],
            Self::Azure => &["project", "index", "service_field", "env_field"],
            Self::Splunk => &["url", "index", "service_field", "env_field", "auth_env"],
            Self::Newrelic => &["project", "service_field", "env_field"],
        }
    }

    /// The keys it cannot do without.
    const fn required(self) -> &'static [&'static str] {
        match self {
            Self::Elasticsearch | Self::Opensearch | Self::Splunk => &["url"],
            Self::Azure | Self::Newrelic => &["project"],
            _ => &[],
        }
    }

    /// The field (or label, or tag) that names a service, when `service_field`
    /// is not set.
    const fn service_field(self) -> &'static str {
        match self {
            Self::Gcp => "resource.labels.service_name",
            Self::Elasticsearch | Self::Opensearch | Self::Newrelic => "service.name",
            Self::Loki => "service_name",
            Self::Azure => "AppRoleName",
            Self::Cloudwatch | Self::Datadog | Self::Splunk => "service",
        }
    }

    /// The field that names an environment, when `env_field` is not set. Azure
    /// has no usual one: without `env_field`, its env is a label only.
    const fn env_field(self) -> Option<&'static str> {
        match self {
            Self::Gcp => Some("labels.env"),
            Self::Elasticsearch | Self::Opensearch => Some("service.environment"),
            Self::Loki | Self::Splunk => Some("env"),
            Self::Newrelic => Some("environment"),
            Self::Azure | Self::Cloudwatch | Self::Datadog => None,
        }
    }

    /// How to get its program, for a row whose program is not on `PATH`.
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Cloudwatch => "install the AWS CLI v2 (https://aws.amazon.com/cli/)",
            Self::Gcp => "install the Google Cloud CLI (https://cloud.google.com/sdk/docs/install)",
            Self::Datadog | Self::Elasticsearch | Self::Opensearch | Self::Splunk => "install curl",
            Self::Loki => "install logcli (https://grafana.com/docs/loki/latest/query/logcli/)",
            Self::Azure => "install the Azure CLI (https://aka.ms/installazurecli)",
            Self::Newrelic => {
                "install the New Relic CLI (https://github.com/newrelic/newrelic-cli)"
            }
        }
    }
}

/// One provider in `observe.providers`: a kind and the scope of its queries. Every
/// key but `name` and `kind` is optional; which ones a kind reads is in
/// docs/observe.md, and a key the kind does not read is an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// The provider's name, unique; a drop-in with the same name replaces it.
    pub name: String,
    /// `cloudwatch`, `gcp`, `datadog`, `elasticsearch`, `opensearch`, `loki`,
    /// `azure`, `splunk` or `newrelic`.
    pub kind: ProviderKind,
    /// The environment it reads, for example `prod`: shown on its rows, picked
    /// with `tde observe --env`, filled in for `{env}` in `service`, and a filter
    /// in the query (Datadog's `env:` tag, `env_field` elsewhere). Two providers of
    /// one kind can differ only by it (prod and staging).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// The targets it is offered for, for example `[api, web]`. Empty (the
    /// default): every target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The provider's name for a target: a CloudWatch log group, a service tag or
    /// field. `{target}` and `{env}` are filled in. Default: `{target}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The provider's name for some targets, over `service`: `{api: /ecs/api-v2}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, String>,
    /// The project it reads: GCP's project id, Loki's tenant (`X-Scope-OrgID`),
    /// Azure's Log Analytics workspace id, New Relic's account id. `tde observe
    /// --project` overrides it. Default: the CLI's own (GCP's current project).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// CloudWatch: the AWS CLI profile. Default: the CLI's (`AWS_PROFILE`, else
    /// `default`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// CloudWatch: the AWS region. Default: the profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// The API's base URL: Elasticsearch, OpenSearch and Splunk (its management
    /// port, `https://splunk.example.com:8089`) need it; Datadog's defaults to
    /// `https://api.datadoghq.com`, Loki's to logcli's (`LOKI_ADDR`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The web UI's base URL, for a row that opens it in the browser: Kibana,
    /// OpenSearch Dashboards, Datadog's app (default: `url` with `api.` made
    /// `app.`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_url: Option<String>,
    /// Elasticsearch and OpenSearch: the index pattern (default `logs-*`). Splunk:
    /// the index. Datadog: the log index. Azure: the table (default `AppTraces`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// The field that names the service, when not the kind's usual one (see
    /// docs/observe.md): `service.name`, `resource.labels.service_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_field: Option<String>,
    /// The field that names the environment, as `service_field`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_field: Option<String>,
    /// The name of the environment variable that holds the API key or token
    /// (never the key): Elasticsearch `ApiKey`, OpenSearch `Basic`, Splunk
    /// `Bearer` (default `SPLUNK_TOKEN`). Datadog always reads `DD_API_KEY` and
    /// `DD_APP_KEY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_env: Option<String>,
    /// Datadog: a metric to chart over the last hour for the service, for
    /// example `trace.http.request.hits`. Without it, no metrics row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
}

/// What `--env` and `--project` ask of the providers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scope<'a> {
    /// `--env`: only the providers of this environment (and those with none).
    pub env: Option<&'a str>,
    /// `--project`: over each provider's `project`, for the kinds that read one.
    pub project: Option<&'a str>,
}

/// Whether `s` is an environment variable's name: `[A-Za-z_][A-Za-z0-9_]*`.
fn env_var(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `s` is a field name a query can hold bare: letters, digits, `_`, `.`,
/// `@` and `-`, starting with a letter, `_` or `@`.
fn field(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '@')
        && s.len() <= 128
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'))
}

/// Whether `s` is a Loki or Prometheus label name: `[a-zA-Z_][a-zA-Z0-9_]*`.
fn label(s: &str) -> bool {
    env_var(s)
}

/// Whether `s` is an index pattern or table: letters, digits, `. _ - * , :`, not
/// starting with `-` or `_`.
fn index(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['-', '_'])
        && s.len() <= 255
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*' | ',' | ':'))
}

/// Whether `s` is an http(s) URL tde puts in a command: the scheme, then
/// characters a URL holds that no shell or query here reads specially once
/// quoted. No quote, backslash, space or control character.
fn http_url(s: &str) -> bool {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|r| {
        !r.is_empty()
            && !r.starts_with(['/', '-'])
            && s.len() <= 2048
            && r.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(
                        c,
                        '-' | '.' | '_' | '~' | ':' | '/' | '[' | ']' | '@' | '%' | '+'
                    )
            })
    })
}

/// Whether `s` is a Datadog metric name: letters, digits, `_` and `.`.
fn metric(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.len() <= 200
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
}

/// Whether `s` is a Datadog tag value tde writes unquoted in a metric query.
fn tag_value(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':'))
}

/// `s` in double quotes, `\` and `"` escaped: a string in LogQL, KQL, SPL, a
/// Logging filter and Datadog's query syntax alike.
fn dq(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// `s` in NRQL's single quotes, `\` and `'` escaped.
fn nrql_str(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        if matches!(c, '\'' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// `s` as a rison string's body: `!` and `'` escaped with `!`.
fn rison(s: &str) -> String {
    s.replace('!', "!!").replace('\'', "!'")
}

/// `url` without its trailing `/`s.
fn base(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// `printf … | ` that hands curl the header `name: <scheme> $VAR`, one line each,
/// on its standard input: the key is read from the environment by the pane's
/// `sh`, never written in the command. `vars` pass [`env_var`].
fn headers_from_env(lines: &[(&str, &str)]) -> String {
    let format: String = lines.iter().map(|(h, _)| format!("{h} %s\\n")).collect();
    let args: Vec<String> = lines.iter().map(|(_, v)| format!("\"${v}\"")).collect();
    format!("printf {} {} | ", sh_quote(&format), args.join(" "))
}

/// The argv that opens `url` in the browser on this platform: `open` on macOS,
/// `rundll32 url.dll,FileProtocolHandler` on Windows (no `cmd` parsing of `&`),
/// `xdg-open` elsewhere.
pub fn open_url_argv(url: &str) -> Vec<String> {
    let program: &[&str] = if cfg!(target_os = "macos") {
        &["open"]
    } else if cfg!(windows) {
        &["rundll32", "url.dll,FileProtocolHandler"]
    } else {
        &["xdg-open"]
    };
    program
        .iter()
        .map(|s| (*s).to_owned())
        .chain([url.to_owned()])
        .collect()
}

/// A row that opens `url` in the browser: its command is the opener's, for `y`
/// and `--print`; `⏎` opens the URL itself.
pub fn browser(
    origin: Origin,
    kind: SignalKind,
    label: String,
    subject: &str,
    url: String,
) -> Source {
    let argv = open_url_argv(&url);
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    Source {
        origin,
        kind,
        label,
        tool: "browser ↗".to_owned(),
        command: on_host(None, &words),
        subject: subject.to_owned(),
        needs: argv.first().cloned(),
        url: Some(url),
        ..Source::default()
    }
}

impl ProviderConfig {
    /// The keys it sets beyond the common ones, by name.
    fn set_keys(&self) -> Vec<&'static str> {
        [
            ("project", self.project.is_some()),
            ("profile", self.profile.is_some()),
            ("region", self.region.is_some()),
            ("url", self.url.is_some()),
            ("ui_url", self.ui_url.is_some()),
            ("index", self.index.is_some()),
            ("service_field", self.service_field.is_some()),
            ("env_field", self.env_field.is_some()),
            ("auth_env", self.auth_env.is_some()),
            ("metric", self.metric.is_some()),
        ]
        .into_iter()
        .filter_map(|(k, set)| set.then_some(k))
        .collect()
    }

    /// The checks a schema cannot express: keys the kind reads, and values that
    /// are safe and sane where they land. The error names the provider.
    pub fn check(&self) -> Result<(), String> {
        let at = |m: String| format!("observe.providers[{}]: {m}", self.name);
        if self.name.trim().is_empty() || !crate::text::is_clean(&self.name) {
            return Err(
                "observe.providers: a provider has an empty or unprintable name".to_owned(),
            );
        }
        let kind = self.kind;
        for k in self.set_keys() {
            if !kind.keys().contains(&k) {
                return Err(at(format!("{} does not read `{k}`", kind.name())));
            }
        }
        for k in kind.required() {
            if !self.set_keys().contains(k) {
                return Err(at(format!("{} needs `{k}`", kind.name())));
            }
        }
        for (what, v) in [
            ("env", &self.env),
            ("project", &self.project),
            ("profile", &self.profile),
            ("region", &self.region),
        ] {
            if let Some(v) = v {
                check_word(what, v).map_err(at)?;
            }
        }
        if kind == ProviderKind::Newrelic
            && let Some(p) = &self.project
            && !p.chars().all(|c| c.is_ascii_digit())
        {
            return Err(at(format!(
                "project {p:?} is not a New Relic account id (digits)"
            )));
        }
        for t in &self.targets {
            check_word("a target", t).map_err(at)?;
        }
        for (what, v) in [("url", &self.url), ("ui_url", &self.ui_url)] {
            if let Some(v) = v
                && !http_url(v)
            {
                return Err(at(format!(
                    "{what} {v:?} is not an http(s) URL of letters, digits and - . _ ~ : / [ ] @ % +"
                )));
            }
        }
        if let Some(i) = &self.index
            && !index(i)
        {
            return Err(at(format!(
                "index {i:?}: use letters, digits and . _ - * , :"
            )));
        }
        for (what, v) in [
            ("service_field", &self.service_field),
            ("env_field", &self.env_field),
        ] {
            if let Some(v) = v {
                let ok = if kind == ProviderKind::Loki {
                    label(v)
                } else {
                    field(v)
                };
                if !ok {
                    return Err(at(format!("{what} {v:?} is not a field name")));
                }
            }
        }
        if let Some(v) = &self.auth_env
            && !env_var(v)
        {
            return Err(at(format!(
                "auth_env {v:?} is not an environment variable's name"
            )));
        }
        if let Some(m) = &self.metric
            && !metric(m)
        {
            return Err(at(format!("metric {m:?}: use letters, digits, _ and .")));
        }
        let names = self.service.iter().chain(self.services.values());
        for n in names {
            if n.trim().is_empty() || !crate::text::is_clean(n) || n.len() > 512 {
                return Err(at(format!(
                    "service {n:?} is empty, too long or unprintable"
                )));
            }
        }
        for t in self.services.keys() {
            check_word("a target in services", t).map_err(at)?;
        }
        Ok(())
    }

    /// Whether it is offered for `target` under `scope`'s `--env`.
    pub fn offers(&self, target: &str, scope: Scope<'_>) -> bool {
        let env_ok = match (scope.env, &self.env) {
            (Some(want), Some(have)) => want == have,
            _ => true,
        };
        env_ok && (self.targets.is_empty() || self.targets.iter().any(|t| t == target))
    }

    /// The provider's name for `target`: `services`, else `service`, else the
    /// target, with `{target}` and `{env}` filled in (as they are: the target
    /// passed [`check_word`], and so did the env).
    pub fn service_for(&self, target: &str) -> String {
        let template = self
            .services
            .get(target)
            .or(self.service.as_ref())
            .map_or("{target}", String::as_str);
        template
            .replace("{target}", target)
            .replace("{env}", self.env.as_deref().unwrap_or(""))
    }

    fn service_field(&self) -> &str {
        self.service_field
            .as_deref()
            .unwrap_or(self.kind.service_field())
    }

    fn env_field(&self) -> Option<&str> {
        self.env_field.as_deref().or(self.kind.env_field())
    }

    /// What its rows say first: `prod · ` or the provider's name.
    fn lead(&self) -> String {
        format!("{} · ", self.env.as_deref().unwrap_or(&self.name))
    }

    /// Its sources for `target`, as the kind writes them: logs first, then a
    /// metrics row where the kind has one, then a browser row where it has a UI.
    /// `scope.project` stands in for `project`. The config passed
    /// [`ProviderConfig::check`], and `target` and `scope` [`check_word`].
    pub fn sources(&self, target: &str, scope: Scope<'_>, viewer: Viewer) -> Vec<Source> {
        let mut p = self.clone();
        if let Some(project) = scope.project
            && p.kind.keys().contains(&"project")
        {
            p.project = Some(project.to_owned());
        }
        let service = p.service_for(target);
        let mut out = match p.kind {
            ProviderKind::Cloudwatch => vec![p.cloudwatch(&service)],
            ProviderKind::Gcp => p.gcp(&service),
            ProviderKind::Datadog => p.datadog(&service, viewer),
            ProviderKind::Elasticsearch | ProviderKind::Opensearch => p.search(&service),
            ProviderKind::Loki => vec![p.loki(&service)],
            ProviderKind::Azure => vec![p.azure(&service)],
            ProviderKind::Splunk => vec![p.splunk(&service)],
            ProviderKind::Newrelic => p.newrelic(&service, viewer),
        };
        for s in &mut out {
            s.origin = Origin::Provider(p.kind);
            s.env.clone_from(&p.env);
            s.subject = format!("{target} {service} {}", p.name);
            if s.needs.is_none() {
                s.needs = Some(p.kind.program().to_owned());
            }
        }
        out
    }

    fn row(&self, kind: SignalKind, what: String, tool: &str, command: String) -> Source {
        Source {
            kind,
            label: format!("{}{what}", self.lead()),
            tool: tool.to_owned(),
            command,
            ..Source::default()
        }
    }

    /// `aws logs tail <group> --follow`, in lnav. The log group is the service.
    fn cloudwatch(&self, group: &str) -> Source {
        let mut argv = vec!["aws", "logs", "tail", group, "--follow", "--since", "10m"];
        argv.extend(["--format", "short"]);
        if let Some(p) = &self.profile {
            argv.extend(["--profile", p]);
        }
        if let Some(r) = &self.region {
            argv.extend(["--region", r]);
        }
        self.row(
            SignalKind::Logs,
            format!("{group}, follow"),
            "lnav",
            format!("{} | lnav", on_host(None, &argv)),
        )
    }

    /// The Logging filter for the service and env.
    fn gcp_filter(&self, service: &str) -> String {
        let mut f = format!("{}={}", self.service_field(), dq(service));
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            f.push_str(&format!(" AND {field}={}", dq(env)));
        }
        f
    }

    /// `gcloud beta logging tail` (Logging's tail is beta-only), and the last hour
    /// with `gcloud logging read`, in lnav.
    fn gcp(&self, service: &str) -> Vec<Source> {
        let filter = self.gcp_filter(service);
        let project = self.project.as_ref().map(|p| format!("--project={p}"));
        let mut tail = vec!["gcloud", "beta", "logging", "tail", filter.as_str()];
        let mut read = vec![
            "gcloud",
            "logging",
            "read",
            filter.as_str(),
            "--freshness=1h",
            "--limit=1000",
            "--format=json",
        ];
        if let Some(p) = &project {
            tail.push(p);
            read.push(p);
        }
        vec![
            self.row(
                SignalKind::Logs,
                format!("{service}, follow"),
                "lnav",
                format!("{} | lnav", on_host(None, &tail)),
            ),
            self.row(
                SignalKind::Logs,
                format!("{service}, last 1h"),
                "lnav + jq",
                format!("{} | jq -c '.[]' | lnav", on_host(None, &read)),
            ),
        ]
    }

    /// The Datadog query for the service and env: `service:"api" env:"prod"`.
    fn datadog_query(&self, service: &str) -> String {
        let mut q = format!("service:{}", dq(service));
        if let Some(env) = &self.env {
            q.push_str(&format!(" env:{}", dq(env)));
        }
        q
    }

    /// Datadog's logs of the last [`LOOKBACK`] from its Logs API (it has no CLI
    /// that reads logs), its app's Log Explorer in the browser, and a metric of
    /// the last hour when `metric` is set.
    fn datadog(&self, service: &str, viewer: Viewer) -> Vec<Source> {
        let api = base(self.url.as_deref().unwrap_or("https://api.datadoghq.com"));
        let keys = headers_from_env(&[
            ("DD-API-KEY:", "DD_API_KEY"),
            ("DD-APPLICATION-KEY:", "DD_APP_KEY"),
        ]);
        let query = self.datadog_query(service);
        let mut filter = serde_json::json!({
            "query": query,
            "from": format!("now-{LOOKBACK}"),
            "to": "now",
        });
        if let Some(i) = &self.index {
            filter["indexes"] = serde_json::json!(i.split(',').collect::<Vec<_>>());
        }
        let body = serde_json::json!({
            "filter": filter,
            "sort": "timestamp",
            "page": {"limit": 1000},
        })
        .to_string();
        let search = format!("{api}/api/v2/logs/events/search");
        let logs = format!(
            "{keys}{} | jq -c '.data[].attributes' | lnav",
            on_host(
                None,
                &[
                    "curl",
                    "-fsS",
                    "-H",
                    "@-",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &body,
                    &search,
                ]
            )
        );
        let mut out = vec![self.row(
            SignalKind::Logs,
            format!("service:{service}, last {LOOKBACK}"),
            "lnav + jq",
            logs,
        )];
        if let Some(m) = &self.metric
            && tag_value(service)
            && self.env.as_deref().is_none_or(tag_value)
        {
            let mut tags = format!("service:{service}");
            if let Some(env) = &self.env {
                tags.push_str(&format!(",env:{env}"));
            }
            let q = format!("query=avg:{m}{{{tags}}}");
            let rows = ".series[] | .scope as $s | .pointlist[] | {scope: $s, time: (.[0] / 1000 | todate), value: .[1]}";
            let (tool, tail) = view(rows, &["scope", "time", "value"], false, viewer);
            let ask = on_host(
                None,
                &[
                    "curl",
                    "-fsS",
                    "-G",
                    "-H",
                    "@-",
                    "--data-urlencode",
                    &q,
                    &format!("{api}/api/v1/query"),
                ],
            );
            // `date +%s` is POSIX enough for GNU and BSD alike; the window is the
            // last hour, worked out by the pane's sh.
            out.push(self.row(
                SignalKind::Metrics,
                format!("{m}, last 1h"),
                tool,
                format!(
                    "now=$(date +%s); {keys}{ask} --data-urlencode \"from=$((now - 3600))\" --data-urlencode \"to=$now\" | {tail}"
                ),
            ));
        }
        let ui = self
            .ui_url
            .clone()
            .unwrap_or_else(|| api.replacen("://api.", "://app.", 1));
        let url = format!("{}/logs?query={}", base(&ui), url_encode(&query));
        out.push(self.browse(SignalKind::Logs, "Log Explorer", url));
        out
    }

    /// A browser row of this provider.
    fn browse(&self, kind: SignalKind, what: &str, url: String) -> Source {
        let mut s = browser(Origin::Provider(self.kind), kind, String::new(), "", url);
        s.label = format!("{}{what}", self.lead());
        s
    }

    /// Elasticsearch's or OpenSearch's `_search` over the last [`LOOKBACK`], the
    /// newest 500 hits oldest first, in lnav; Discover in the browser with
    /// `ui_url`.
    fn search(&self, service: &str) -> Vec<Source> {
        let url = base(self.url.as_deref().unwrap_or_default());
        let index = self.index.as_deref().unwrap_or("logs-*");
        let mut filter = vec![
            serde_json::json!({"term": {self.service_field(): service}}),
            serde_json::json!({"range": {"@timestamp": {"gte": format!("now-{LOOKBACK}")}}}),
        ];
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            filter.insert(1, serde_json::json!({"term": {field: env}}));
        }
        let body = serde_json::json!({
            "size": 500,
            "sort": [{"@timestamp": "desc"}],
            "query": {"bool": {"filter": filter}},
        })
        .to_string();
        let endpoint = format!("{url}/{index}/_search");
        let mut argv = vec!["curl", "-fsS"];
        let auth = match &self.auth_env {
            Some(var) => {
                argv.extend(["-H", "@-"]);
                let scheme = if self.kind == ProviderKind::Opensearch {
                    "Authorization: Basic"
                } else {
                    "Authorization: ApiKey"
                };
                headers_from_env(&[(scheme, var)])
            }
            None => String::new(),
        };
        argv.extend([
            "-H",
            "Content-Type: application/json",
            "-d",
            &body,
            &endpoint,
        ]);
        let mut out = vec![self.row(
            SignalKind::Logs,
            format!("{index} {service}, last {LOOKBACK}"),
            "lnav + jq",
            format!(
                "{auth}{} | jq -c '.hits.hits | reverse | .[]._source' | lnav",
                on_host(None, &argv)
            ),
        )];
        if let Some(ui) = &self.ui_url {
            let mut kql = format!("{}:{}", self.service_field(), dq(service));
            if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
                kql.push_str(&format!(" and {field}:{}", dq(env)));
            }
            let what = if self.kind == ProviderKind::Opensearch {
                "Dashboards Discover"
            } else {
                "Kibana Discover"
            };
            let url = format!(
                "{}/app/discover#/?_g=(time:(from:now-{LOOKBACK},to:now))&_a=(query:(language:kuery,query:'{}'))",
                base(ui),
                url_encode(&rison(&kql))
            );
            out.push(self.browse(SignalKind::Logs, what, url));
        }
        out
    }

    /// `logcli query --tail` of the service's stream, in lnav.
    fn loki(&self, service: &str) -> Source {
        let mut selector = format!("{}={}", self.service_field(), dq(service));
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            selector.push_str(&format!(",{field}={}", dq(env)));
        }
        let selector = format!("{{{selector}}}");
        let addr = self.url.as_ref().map(|u| format!("--addr={u}"));
        let org = self.project.as_ref().map(|p| format!("--org-id={p}"));
        let mut argv = vec!["logcli", "query", "--tail", "--quiet"];
        argv.extend(addr.iter().map(String::as_str));
        argv.extend(org.iter().map(String::as_str));
        argv.push(&selector);
        self.row(
            SignalKind::Logs,
            format!("{selector}, follow"),
            "lnav",
            format!("{} | lnav", on_host(None, &argv)),
        )
    }

    /// Azure Monitor's table, the last [`LOOKBACK`] of the service, oldest first,
    /// with `az monitor log-analytics query`, in lnav.
    fn azure(&self, service: &str) -> Source {
        let table = self.index.as_deref().unwrap_or("AppTraces");
        let mut kql = format!(
            "{table} | where TimeGenerated > ago({LOOKBACK}) | where tostring({}) == {}",
            self.service_field(),
            dq(service)
        );
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            kql.push_str(&format!(" | where tostring({field}) == {}", dq(env)));
        }
        kql.push_str(" | order by TimeGenerated asc");
        let workspace = self.project.as_deref().unwrap_or_default();
        let argv = [
            "az",
            "monitor",
            "log-analytics",
            "query",
            "--workspace",
            workspace,
            "--analytics-query",
            &kql,
            "--output",
            "json",
        ];
        self.row(
            SignalKind::Logs,
            format!("{table} {service}, last {LOOKBACK}"),
            "lnav + jq",
            format!("{} | jq -c '.[]' | lnav", on_host(None, &argv)),
        )
    }

    /// Splunk's search export of the last [`LOOKBACK`] for the service, in lnav.
    fn splunk(&self, service: &str) -> Source {
        let url = base(self.url.as_deref().unwrap_or_default());
        let mut spl = String::from("search");
        if let Some(i) = &self.index {
            spl.push_str(&format!(" index={}", dq(i)));
        }
        spl.push_str(&format!(" {}={}", self.service_field(), dq(service)));
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            spl.push_str(&format!(" {field}={}", dq(env)));
        }
        let token = self.auth_env.as_deref().unwrap_or("SPLUNK_TOKEN");
        let keys = headers_from_env(&[("Authorization: Bearer", token)]);
        let search = format!("search={spl}");
        let earliest = format!("earliest_time=-{LOOKBACK}");
        let endpoint = format!("{url}/services/search/v2/jobs/export");
        let argv = [
            "curl",
            "-fsS",
            "-H",
            "@-",
            "--data-urlencode",
            &search,
            "-d",
            "output_mode=json",
            "-d",
            &earliest,
            &endpoint,
        ];
        self.row(
            SignalKind::Logs,
            format!("{service}, last {LOOKBACK}"),
            "lnav + jq",
            format!(
                "{keys}{} | jq -c '.result // empty' | lnav",
                on_host(None, &argv)
            ),
        )
    }

    /// New Relic: the service's logs of the last [`LOOKBACK`], and its
    /// transactions a minute over the last hour, with `newrelic nrql query`.
    fn newrelic(&self, service: &str, viewer: Viewer) -> Vec<Source> {
        let account = self.project.as_deref().unwrap_or_default();
        let mut logs = format!(
            "SELECT * FROM Log WHERE `{}` = {}",
            self.service_field(),
            nrql_str(service)
        );
        if let (Some(env), Some(field)) = (&self.env, self.env_field()) {
            logs.push_str(&format!(" AND `{field}` = {}", nrql_str(env)));
        }
        logs.push_str(" SINCE 15 minutes ago LIMIT MAX");
        let rate = format!(
            "SELECT rate(count(*), 1 minute) AS per_minute FROM Transaction WHERE appName = {} SINCE 1 hour ago TIMESERIES 5 minutes",
            nrql_str(service)
        );
        let nrql = |q: &str| {
            on_host(
                None,
                &[
                    "newrelic",
                    "nrql",
                    "query",
                    "--accountId",
                    account,
                    "--query",
                    q,
                ],
            )
        };
        let rows = ".[] | {time: (.beginTimeSeconds | todate), per_minute}";
        let (tool, tail) = view(rows, &["time", "per_minute"], false, viewer);
        vec![
            self.row(
                SignalKind::Logs,
                format!("{service}, last {LOOKBACK}"),
                "lnav + jq",
                format!("{} | jq -c '.[]' | lnav", nrql(&logs)),
            ),
            self.row(
                SignalKind::Metrics,
                format!("{service} transactions, last 1h"),
                tool,
                format!("{} | {tail}", nrql(&rate)),
            ),
        ]
    }
}

/// The environments named by `providers`, each once, in the order listed.
pub fn envs(providers: &[ProviderConfig]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in providers.iter().filter_map(|p| p.env.as_ref()) {
        if !out.contains(e) {
            out.push(e.clone());
        }
    }
    out
}

/// The sample providers of `--fake`, for the tapes: CloudWatch in prod, Datadog
/// in staging, and Elasticsearch with Kibana in prod, for the target `api`.
/// Placeholders only.
pub fn sample() -> Vec<ProviderConfig> {
    let p = |name: &str, kind, env: &str| ProviderConfig {
        name: name.to_owned(),
        kind,
        env: Some(env.to_owned()),
        targets: vec!["api".to_owned()],
        service: None,
        services: BTreeMap::new(),
        project: None,
        profile: None,
        region: None,
        url: None,
        ui_url: None,
        index: None,
        service_field: None,
        env_field: None,
        auth_env: None,
        metric: None,
    };
    vec![
        ProviderConfig {
            service: Some("/ecs/{target}-{env}".to_owned()),
            profile: Some("prod".to_owned()),
            region: Some("us-east-1".to_owned()),
            ..p("aws-prod", ProviderKind::Cloudwatch, "prod")
        },
        p("datadog-staging", ProviderKind::Datadog, "staging"),
        ProviderConfig {
            url: Some("https://es.example.com:9200".to_owned()),
            ui_url: Some("https://kibana.example.com".to_owned()),
            ..p("elastic-prod", ProviderKind::Elasticsearch, "prod")
        },
    ]
}

#[cfg(test)]
mod tests;
