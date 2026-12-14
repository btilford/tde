//! Hosted log and metric providers for `tde observe` (`observe.providers`):
//! CloudWatch Logs, Google Cloud Logging, Datadog, Dash0, Elasticsearch and
//! OpenSearch (with Kibana or Dashboards), Grafana Loki, Azure Monitor, Splunk and
//! New Relic.
//!
//! Principle 7 holds here as on a host: tde stores no log line and no metric. It
//! writes the command of the provider's own CLI (`aws`, `gcloud`, `dash0`,
//! `logcli`, `az`, `newrelic`), or of `curl` against the provider's API where there is no CLI that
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
    /// Dash0 (dash0.com, OpenTelemetry-native; not Datadog), through the Dash0
    /// CLI (`dash0 logs query`), and its Prometheus API with curl for a metric.
    Dash0,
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
    pub const ALL: [Self; 10] = [
        Self::Cloudwatch,
        Self::Gcp,
        Self::Datadog,
        Self::Dash0,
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
            Self::Dash0 => "dash0",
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
            Self::Dash0 => "dash0",
            Self::Loki => "logcli",
            Self::Azure => "az",
            Self::Newrelic => "newrelic",
        }
    }

    /// The optional keys of `observe.providers` it reads, beside `name`, `kind`,
    /// `env`, `targets`, `service`, `services` and `dashboard_url`, which every
    /// kind reads.
    const fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Cloudwatch => &["profile", "region"],
            Self::Gcp => &["project", "service_field", "env_field"],
            Self::Datadog => &["site", "index", "metric"],
            Self::Dash0 => &[
                "profile",
                "region",
                "url",
                "dataset",
                "service_field",
                "env_field",
                "auth_env",
                "metric",
            ],
            Self::Elasticsearch | Self::Opensearch => &[
                "url",
                "ui_url",
                "data_view",
                "index",
                "service_field",
                "env_field",
                "auth_env",
            ],
            Self::Loki => &[
                "url",
                "ui_url",
                "datasource",
                "tenant",
                "service_field",
                "env_field",
            ],
            Self::Azure => &["workspace", "index", "service_field", "env_field"],
            Self::Splunk => &["url", "index", "service_field", "env_field", "auth_env"],
            Self::Newrelic => &["account", "service_field", "env_field"],
        }
    }

    /// The keys it cannot do without.
    const fn required(self) -> &'static [&'static str] {
        match self {
            Self::Elasticsearch | Self::Opensearch | Self::Splunk => &["url"],
            Self::Azure => &["workspace"],
            Self::Newrelic => &["account"],
            _ => &[],
        }
    }

    /// The field (or label, or tag) that names a service, when `service_field`
    /// is not set.
    const fn service_field(self) -> &'static str {
        match self {
            Self::Gcp => "resource.labels.service_name",
            Self::Elasticsearch | Self::Opensearch | Self::Newrelic | Self::Dash0 => "service.name",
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
            Self::Dash0 => Some("deployment.environment.name"),
            Self::Azure | Self::Cloudwatch | Self::Datadog => None,
        }
    }

    /// How to get its program, for a row whose program is not on `PATH`.
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Cloudwatch => "install the AWS CLI v2 (https://aws.amazon.com/cli/)",
            Self::Gcp => "install the Google Cloud CLI (https://cloud.google.com/sdk/docs/install)",
            Self::Datadog | Self::Elasticsearch | Self::Opensearch | Self::Splunk => "install curl",
            Self::Dash0 => "install the Dash0 CLI (https://github.com/dash0hq/dash0-cli)",
            Self::Loki => "install logcli (https://grafana.com/docs/loki/latest/query/logcli/)",
            Self::Azure => "install the Azure CLI (https://aka.ms/installazurecli)",
            Self::Newrelic => {
                "install the New Relic CLI (https://github.com/newrelic/newrelic-cli)"
            }
        }
    }
}

/// The Datadog sites (`DD_SITE`'s values) `site` takes.
pub const DATADOG_SITES: [&str; 7] = [
    "datadoghq.com",
    "us3.datadoghq.com",
    "us5.datadoghq.com",
    "datadoghq.eu",
    "ap1.datadoghq.com",
    "ap2.datadoghq.com",
    "ddog-gov.com",
];

/// A Datadog site's API and app base URLs: the API is `api.<site>` everywhere;
/// the app is the site itself where it has a region in front
/// (`us3.datadoghq.com`), else `app.<site>` (`app.datadoghq.eu`).
pub fn datadog_hosts(site: &str) -> (String, String) {
    let ui = if site.matches('.').count() >= 2 {
        format!("https://{site}")
    } else {
        format!("https://app.{site}")
    };
    (format!("https://api.{site}"), ui)
}

/// jq that turns `dash0 logs query -o json` (OTLP/JSON) into one plain line a
/// record, which lnav's generic format reads: `<ISO time> <level> [<service>]
/// <body>`. The time is the record's (its observed time when that is unset),
/// to the millisecond; the level its `severityText`, else its
/// `severityNumber`'s; the body its string, else its JSON.
const DASH0_LOG_LINES: &str = concat!(
    "def ts: ((.timeUnixNano // \"0\" | tostring) as $t",
    " | if $t == \"0\" then (.observedTimeUnixNano // \"0\" | tostring) else $t end) as $s",
    " | ($s | tonumber / 1e9 | floor | todate) as $d",
    " | if ($s | test(\"^[0-9]{10,}$\")) then $d[:-1] + \".\" + $s[-9:-6] + \"Z\" else $d end;",
    " def lvl: (.severityText // \"\") as $x | if $x != \"\" then $x",
    " else (.severityNumber // 0) as $n",
    " | if ($n | type) == \"string\" then ($n | ltrimstr(\"SEVERITY_NUMBER_\") | sub(\"[0-9]+$\"; \"\"))",
    " elif $n < 1 then \"INFO\"",
    " else [\"TRACE\", \"DEBUG\", \"INFO\", \"WARN\", \"ERROR\", \"FATAL\"][($n - 1) / 4 | floor] // \"FATAL\" end end;",
    " .resourceLogs[]?",
    " | ([.resource.attributes[]? | select(.key == \"service.name\") | .value.stringValue][0] // \"-\") as $svc",
    " | .scopeLogs[]?.logRecords[]?",
    " | \"\\(ts) \\(lvl) [\\($svc)] \\(.body.stringValue // (.body // \"\" | tostring))\"",
);

/// The Dash0 regions `region` takes, and the cloud each is in: the API of one is
/// `https://api.<region>.<cloud>.dash0.com`, as Dash0's API reference lists them.
pub const DASH0_REGIONS: [(&str, &str); 5] = [
    ("eu-west-1", "aws"),
    ("eu-central-1", "aws"),
    ("us-east-1", "aws"),
    ("us-west-2", "aws"),
    ("europe-west4", "gcp"),
];

/// The base URL of Dash0's API in `region`, or `None` for a region Dash0 does
/// not list.
pub fn dash0_api_url(region: &str) -> Option<String> {
    DASH0_REGIONS
        .iter()
        .find(|(r, _)| *r == region)
        .map(|(r, cloud)| format!("https://api.{r}.{cloud}.dash0.com"))
}

/// The Dash0 web app for an API base URL, as the Dash0 CLI derives it: `app.`
/// and the host's last two labels (`api.us-west-2.aws.dash0.com` gives
/// `https://app.dash0.com`). `None` for a host with one label or an IP address,
/// where no app can be named.
pub fn dash0_app_url(api: &str) -> Option<String> {
    let (_, authority) = after_scheme(api)?;
    let host = host_of(authority);
    if host.starts_with('[') {
        return None;
    }
    let host = host.trim_end_matches('.');
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    match labels.as_slice() {
        [.., a, b] if !a.is_empty() && !b.is_empty() => {
            Some(format!("https://app.{a}.{b}").to_ascii_lowercase())
        }
        _ => None,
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
    /// `cloudwatch`, `gcp`, `datadog`, `dash0`, `elasticsearch`, `opensearch`,
    /// `loki`, `azure`, `splunk` or `newrelic`.
    pub kind: ProviderKind,
    /// The environment it reads, for example `prod`: shown on its rows, picked
    /// with `tde observe --env`, filled in for `{env}` in `service`, a filter in
    /// the query (Datadog's `env:` tag, `env_field` elsewhere), and the key of its
    /// defaults in `observe.envs`. Two providers of one kind can differ only by it
    /// (prod and staging).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// The targets it is offered for, for example `[api, web]`. Empty (the
    /// default): every target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The provider's name for a target: a CloudWatch log group, a service tag or
    /// field. `{target}` and `{env}` are filled in (`{env}` needs `env`). Default:
    /// `{target}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The provider's name for some targets, over `service`: `{api: /ecs/api-v2}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, String>,
    /// GCP: the project id. `tde observe --project` overrides it. Default:
    /// gcloud's current project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Loki: the tenant (`X-Scope-OrgID`, logcli's `--org-id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// Azure: the Log Analytics workspace id. Needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// New Relic: the account id, digits. Needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// CloudWatch: the AWS CLI profile. Default: the CLI's (`AWS_PROFILE`, else
    /// `default`). Dash0: the Dash0 CLI's profile (`--profile`). Default: its
    /// `DASH0_PROFILE`, else its active profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// CloudWatch: the AWS region. Default: the profile's. Dash0: its region
    /// (`eu-west-1`, `eu-central-1`, `us-east-1`, `us-west-2`, `europe-west4`),
    /// which names the API; or `url`. Default: the Dash0 CLI's (`DASH0_API_URL`,
    /// else its profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Datadog: the site, as `DD_SITE` names it (`datadoghq.com`,
    /// `us3.datadoghq.com`, `us5.datadoghq.com`, `datadoghq.eu`,
    /// `ap1.datadoghq.com`, `ap2.datadoghq.com`, `ddog-gov.com`). The API and the
    /// app's URLs follow from it. Default: `datadoghq.com`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// The API's base URL: Elasticsearch, OpenSearch and Splunk (its management
    /// port, `https://splunk.example.com:8089`) need it; Loki's defaults to
    /// logcli's (`LOKI_ADDR`); Dash0's to its `region`'s. https where a key is
    /// sent (Splunk, Dash0, `auth_env`), unless the host is this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The web UI's base URL, for a row that opens it in the browser: Kibana,
    /// OpenSearch Dashboards (2.11 or later), Grafana for Loki.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_url: Option<String>,
    /// Elasticsearch and OpenSearch: the id of the Kibana data view (or
    /// Dashboards index pattern) that Discover opens on, from its URL. Default:
    /// the UI's default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_view: Option<String>,
    /// Loki: the uid of Grafana's Loki data source that Explore opens on.
    /// Default: Grafana's default data source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    /// Elasticsearch and OpenSearch: the index pattern (default `logs-*`). Splunk:
    /// the index. Datadog: the log index. Azure: the table (default `AppTraces`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// Dash0: the dataset's slug (`Dash0-Dataset`; letters, digits, `_` and `-`,
    /// 3 to 26). Default: the CLI's (`DASH0_DATASET`, else its profile's), and
    /// the token's default dataset for the metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    /// The field that names the service, when not the kind's usual one (see
    /// docs/observe.md): `service.name`, `resource.labels.service_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_field: Option<String>,
    /// The field that names the environment, as `service_field`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_field: Option<String>,
    /// The name of the environment variable that holds the API key or token
    /// (never the key): Elasticsearch `ApiKey`, OpenSearch `Basic`, Splunk
    /// `Bearer` (default `SPLUNK_TOKEN`), Dash0 `Bearer` (default
    /// `DASH0_AUTH_TOKEN`). Datadog always reads `DD_API_KEY` and `DD_APP_KEY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_env: Option<String>,
    /// Datadog: a metric to chart over the last hour for the service, for
    /// example `trace.http.request.hits`. Dash0: a Prometheus counter whose
    /// per-second rate over the last hour is charted, for example
    /// `http_server_request_duration_seconds_count`; needs `region` or `url`.
    /// Without it, no metrics row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    /// A dashboard of your own for this provider (a CloudWatch, GCP or Grafana
    /// dashboard of this env), opened in the browser from a `dashboard` row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard_url: Option<String>,
}

/// One environment's defaults in `observe.envs`, merged under each provider whose
/// `env` names it. A provider's own key wins, and a provider takes only the keys
/// its kind reads: `profile` reaches CloudWatch, `project` GCP, and so on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvDefaults {
    /// The providers' name for a target, as a provider's `service`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// CloudWatch's AWS CLI profile. A Dash0 provider never takes it: its CLI
    /// profile is set on the provider itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// CloudWatch's AWS region; Dash0's too, when it is one of Dash0's and the
    /// Dash0 provider sets no `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// GCP's project id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Loki's tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// Azure's workspace id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// New Relic's account id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Datadog's site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// Dash0's dataset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
}

impl EnvDefaults {
    /// Its values, checked by the rules a provider's are, so a default no
    /// provider takes is still sane; each is checked again in every provider that
    /// takes it.
    pub fn check(&self) -> Result<(), String> {
        for (what, v) in [
            ("profile", &self.profile),
            ("project", &self.project),
            ("tenant", &self.tenant),
            ("workspace", &self.workspace),
        ] {
            if let Some(v) = v {
                check_word(what, v)?;
            }
        }
        check_region(self.region.as_deref())?;
        check_account(self.account.as_deref())?;
        check_site(self.site.as_deref())?;
        check_dataset(self.dataset.as_deref())?;
        if let Some(n) = &self.service {
            check_service(n)?;
        }
        Ok(())
    }
}

/// `region`, when set, is an AWS region.
fn check_region(r: Option<&str>) -> Result<(), String> {
    match r {
        Some(r) if !region(r) => Err(format!(
            "region {r:?} is not an AWS region (lowercase letters, digits and -)"
        )),
        _ => Ok(()),
    }
}

/// `account`, when set, is a New Relic account id.
fn check_account(a: Option<&str>) -> Result<(), String> {
    match a {
        Some(a) if a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) => Err(format!(
            "account {a:?} is not a New Relic account id (digits)"
        )),
        _ => Ok(()),
    }
}

/// `site`, when set, is a Datadog site.
fn check_site(s: Option<&str>) -> Result<(), String> {
    match s {
        Some(s) if !DATADOG_SITES.contains(&s) => Err(format!(
            "site {s:?} is not a Datadog site: {}",
            DATADOG_SITES.join(", ")
        )),
        _ => Ok(()),
    }
}

/// `dataset`, when set, is a Dash0 dataset's slug: `[a-zA-Z0-9_-]{3,26}`, as
/// Dash0's API takes it, and not starting with `-`.
fn check_dataset(d: Option<&str>) -> Result<(), String> {
    match d {
        Some(d)
            if !(3..=26).contains(&d.len())
                || d.starts_with('-')
                || !d
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) =>
        {
            Err(format!(
                "dataset {d:?} is not a Dash0 dataset's slug (3 to 26 letters, digits, _ and -)"
            ))
        }
        _ => Ok(()),
    }
}

/// Whether `s` is an environment variable's name: `[A-Za-z_][A-Za-z0-9_]*`.
fn env_var(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `s` is a field name a query can hold: letters, digits, `_`, `.`, `@`
/// and `-`, starting with a letter, `_` or `@`. KQL writes the segments that are
/// not identifiers in brackets ([`kql_field`]).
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

/// Whether `s` is an AWS region: lowercase letters, digits and `-`.
fn region(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.len() <= 32
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Whether `s` is an id of a UI's object (a data view, a data source): letters,
/// digits and `. _ - : *`, not starting with `-`.
fn ui_id(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.len() <= 128
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '*'))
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

/// What follows `http(s)://` in `s`, and the authority: up to the first `/`, `?`
/// or `#`. `None` for any other scheme.
fn after_scheme(s: &str) -> Option<(&str, &str)> {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    Some((rest, authority))
}

/// Whether `s` is an http(s) URL whose characters are all `allowed`, with a host
/// and no user info (`user@host`, which could hide where it really goes).
fn url_of(s: &str, allowed: impl Fn(char) -> bool) -> bool {
    after_scheme(s).is_some_and(|(rest, authority)| {
        !authority.is_empty()
            && !authority.starts_with('-')
            && !authority.contains('@')
            && s.len() <= 2048
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || allowed(c))
    })
}

/// Whether `s` is an http(s) URL tde puts in a command or builds a URL on: the
/// scheme, then characters no shell or query here reads specially once quoted.
/// No quote, backslash, space, control character, query or fragment.
fn http_url(s: &str) -> bool {
    url_of(s, |c| {
        matches!(
            c,
            '-' | '.' | '_' | '~' | ':' | '/' | '[' | ']' | '@' | '%' | '+'
        )
    })
}

/// Whether `s` is an http(s) URL of a page that only the browser opens (as one
/// argument, never through a shell): as [`http_url`], with a query and a
/// fragment. Still no quote, backslash, space or control character.
fn page_url(s: &str) -> bool {
    url_of(s, |c| {
        matches!(
            c,
            '-' | '.'
                | '_'
                | '~'
                | ':'
                | '/'
                | '?'
                | '#'
                | '['
                | ']'
                | '@'
                | '!'
                | '$'
                | '&'
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '='
                | '%'
        )
    })
}

/// The host of an authority, without its port: an IPv6 address keeps its
/// brackets (`[::1]`).
fn host_of(authority: &str) -> &str {
    if authority.starts_with('[') {
        authority
            .find(']')
            .map_or(authority, |end| &authority[..=end])
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

/// Whether `url`'s host is this machine (`localhost`, `127.0.0.1`, `[::1]`), where
/// plain http carries a key no further than the loopback.
fn loopback(url: &str) -> bool {
    after_scheme(url).is_some_and(|(_, authority)| {
        matches!(host_of(authority), "localhost" | "127.0.0.1" | "[::1]")
    })
}

/// Whether `s` is a Datadog metric name: letters, digits, `_` and `.`.
fn metric(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.len() <= 200
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
}

/// Whether `s` is a Prometheus metric name: `[a-zA-Z_:][a-zA-Z0-9_:]*`.
fn prom_metric(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | ':'))
        && s.len() <= 200
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
}

/// An OpenTelemetry attribute as Dash0's PromQL names it: every character that
/// is no letter, digit or `_` becomes `_`, and a run of `_` is one
/// (`service.name` is `service_name`, `app@-name` is `app_name`). `f` passed
/// [`field`], so it starts with no digit.
fn prom_label(f: &str) -> String {
    let mut out = String::with_capacity(f.len());
    for c in f.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '_' };
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    out
}

/// Whether `s` is a Datadog tag value tde writes unquoted in a metric query.
fn tag_value(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':'))
}

/// A `service` or `services` name: printable, not empty, not too long, and not
/// starting with `-`, which a CLI would read as an option.
fn check_service(n: &str) -> Result<(), String> {
    if n.trim().is_empty() || !crate::text::is_clean(n) || n.len() > 512 {
        return Err(format!("service {n:?} is empty, too long or unprintable"));
    }
    if n.starts_with('-') {
        return Err(format!("service {n:?} starts with `-`"));
    }
    Ok(())
}

/// `s` in double quotes, `\` and `"` escaped: a string in LogQL, KQL, SPL, a
/// Logging filter and Datadog's query syntax alike.
fn dquote(s: &str) -> String {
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

/// A field as KQL names it: each `.`-separated segment bare when it is an
/// identifier, else in brackets (`['service-name']`, `Properties['@env']`), its
/// `\` and `'` escaped.
fn kql_field(f: &str) -> String {
    let mut out = String::new();
    for (i, seg) in f.split('.').enumerate() {
        if env_var(seg) {
            if i > 0 {
                out.push('.');
            }
            out.push_str(seg);
        } else {
            out.push_str("['");
            for c in seg.chars() {
                if matches!(c, '\'' | '\\') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push_str("']");
        }
    }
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

/// `printf … | ` that hands curl one header line per `(prefix, var)` pair,
/// `<prefix> <value of $var>`, on its standard input (curl's `-H @-`): the key is
/// read from the environment by the pane's `sh`, never written in the command.
/// Each `var` passes [`env_var`].
fn headers_from_env(lines: &[(&str, &str)]) -> String {
    let format: String = lines.iter().map(|(h, _)| format!("{h} %s\\n")).collect();
    let args: Vec<String> = lines.iter().map(|(_, v)| format!("\"${v}\"")).collect();
    format!("printf {} {} | ", sh_quote(&format), args.join(" "))
}

/// The argv that opens `url` in the browser on this platform: `open` on macOS,
/// `rundll32 url.dll,FileProtocolHandler` on Windows (no `cmd` parsing of `&`),
/// `xdg-open` elsewhere. Only an http(s) URL with no space or control character
/// is opened: an opener given a `file:` URL or a path would run what it names.
pub fn open_url_argv(url: &str) -> Result<Vec<String>, String> {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || !crate::text::is_clean(url)
        || url.contains(char::is_whitespace)
    {
        return Err(format!(
            "{:?} is not an http(s) URL; not opened",
            crate::text::clean_line(url)
        ));
    }
    let program: &[&str] = if cfg!(target_os = "macos") {
        &["open"]
    } else if cfg!(windows) {
        &["rundll32", "url.dll,FileProtocolHandler"]
    } else {
        &["xdg-open"]
    };
    Ok(program
        .iter()
        .map(|s| (*s).to_owned())
        .chain([url.to_owned()])
        .collect())
}

/// A row that opens `url` in the browser: its command is the opener's, for `y`
/// and `--print`; `⏎` opens the URL itself. A URL the opener refuses
/// ([`open_url_argv`]) makes a greyed row that says why, with no URL.
pub fn browser_row(
    origin: Origin,
    kind: SignalKind,
    label: String,
    subject: &str,
    url: String,
) -> Source {
    let (command, url, needs, missing) = match open_url_argv(&url) {
        Ok(argv) => {
            let words: Vec<&str> = argv.iter().map(String::as_str).collect();
            (
                on_host(None, &words),
                Some(url),
                argv.first().cloned(),
                None,
            )
        }
        Err(e) => (String::new(), None, None, Some(e)),
    };
    Source {
        origin,
        kind,
        label,
        tool: "browser ↗".to_owned(),
        command,
        subject: subject.to_owned(),
        env: None,
        url,
        needs,
        missing,
    }
}

impl ProviderConfig {
    /// A provider named `name` of `kind`, every other key unset.
    pub fn new(name: &str, kind: ProviderKind) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            env: None,
            targets: Vec::new(),
            service: None,
            services: BTreeMap::new(),
            project: None,
            tenant: None,
            workspace: None,
            account: None,
            profile: None,
            region: None,
            site: None,
            url: None,
            ui_url: None,
            data_view: None,
            datasource: None,
            index: None,
            dataset: None,
            service_field: None,
            env_field: None,
            auth_env: None,
            metric: None,
            dashboard_url: None,
        }
    }

    /// The keys it sets beyond the common ones, by name.
    fn set_keys(&self) -> Vec<&'static str> {
        [
            ("project", self.project.is_some()),
            ("tenant", self.tenant.is_some()),
            ("workspace", self.workspace.is_some()),
            ("account", self.account.is_some()),
            ("profile", self.profile.is_some()),
            ("region", self.region.is_some()),
            ("site", self.site.is_some()),
            ("url", self.url.is_some()),
            ("ui_url", self.ui_url.is_some()),
            ("data_view", self.data_view.is_some()),
            ("datasource", self.datasource.is_some()),
            ("index", self.index.is_some()),
            ("dataset", self.dataset.is_some()),
            ("service_field", self.service_field.is_some()),
            ("env_field", self.env_field.is_some()),
            ("auth_env", self.auth_env.is_some()),
            ("metric", self.metric.is_some()),
        ]
        .into_iter()
        .filter_map(|(k, set)| set.then_some(k))
        .collect()
    }

    /// Whether it reads `key`.
    fn reads(&self, key: &str) -> bool {
        self.kind.keys().contains(&key)
    }

    /// It with `d` merged under its own keys: a key it leaves unset and its kind
    /// reads takes `d`'s value (`service` every kind reads).
    pub fn with_defaults(&self, d: &EnvDefaults) -> Self {
        let mut p = self.clone();
        let reads: Vec<bool> = [
            "profile",
            "region",
            "project",
            "tenant",
            "workspace",
            "account",
            "site",
            "dataset",
        ]
        .iter()
        .map(|k| self.reads(k))
        .collect();
        let slots = [
            (&mut p.profile, &d.profile),
            (&mut p.region, &d.region),
            (&mut p.project, &d.project),
            (&mut p.tenant, &d.tenant),
            (&mut p.workspace, &d.workspace),
            (&mut p.account, &d.account),
            (&mut p.site, &d.site),
            (&mut p.dataset, &d.dataset),
        ];
        for ((slot, from), reads) in slots.into_iter().zip(reads) {
            if reads && slot.is_none() {
                slot.clone_from(from);
            }
        }
        // The env's region is CloudWatch's first: Dash0 takes it only when it is
        // one of Dash0's, and never beside its own `url`.
        if p.kind == ProviderKind::Dash0
            && self.region.is_none()
            && (self.url.is_some() || p.region.as_deref().and_then(dash0_api_url).is_none())
        {
            p.region = None;
        }
        // The env's profile names an AWS CLI profile; a Dash0 CLI profile is set on
        // the provider itself, so one env can hold both without them clashing.
        if p.kind == ProviderKind::Dash0 && self.profile.is_none() {
            p.profile = None;
        }
        if p.service.is_none() {
            p.service.clone_from(&d.service);
        }
        p
    }

    /// Whether it sends a key or token with its API calls: Splunk and Dash0
    /// always, and
    /// Elasticsearch and OpenSearch with `auth_env`. Datadog does too, always to
    /// its site over https.
    fn sends_key(&self) -> bool {
        match self.kind {
            ProviderKind::Splunk | ProviderKind::Dash0 => true,
            ProviderKind::Elasticsearch | ProviderKind::Opensearch => self.auth_env.is_some(),
            _ => false,
        }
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
        let set = self.set_keys();
        for k in &set {
            if !self.reads(k) {
                return Err(at(format!("{} does not read `{k}`", kind.name())));
            }
        }
        for k in kind.required() {
            if !set.contains(k) {
                return Err(at(format!("{} needs `{k}`", kind.name())));
            }
        }
        for (what, v) in [
            ("env", &self.env),
            ("project", &self.project),
            ("tenant", &self.tenant),
            ("workspace", &self.workspace),
            ("profile", &self.profile),
        ] {
            if let Some(v) = v {
                check_word(what, v).map_err(at)?;
            }
        }
        check_region(self.region.as_deref()).map_err(at)?;
        check_account(self.account.as_deref()).map_err(at)?;
        check_site(self.site.as_deref()).map_err(at)?;
        check_dataset(self.dataset.as_deref()).map_err(at)?;
        if kind == ProviderKind::Dash0 {
            self.check_dash0().map_err(at)?;
        }
        for t in &self.targets {
            check_word("a target", t).map_err(at)?;
        }
        for (what, v) in [("url", &self.url), ("ui_url", &self.ui_url)] {
            if let Some(v) = v
                && !http_url(v)
            {
                return Err(at(format!(
                    "{what} {v:?} is not an http(s) URL of letters, digits and - . _ ~ : / [ ] @ % +, \
                     with no user@ before the host"
                )));
            }
        }
        if let Some(u) = &self.url
            && self.sends_key()
            && !u.starts_with("https://")
            && !loopback(u)
        {
            return Err(at(format!(
                "url {u:?} gets a key: use https (http only to localhost, 127.0.0.1 or [::1])"
            )));
        }
        if let Some(v) = &self.dashboard_url
            && !page_url(v)
        {
            return Err(at(format!(
                "dashboard_url {v:?} is not an http(s) URL with no quote, space or user@ before the host"
            )));
        }
        for (what, v) in [
            ("data_view", &self.data_view),
            ("datasource", &self.datasource),
        ] {
            if let Some(v) = v
                && !ui_id(v)
            {
                return Err(at(format!(
                    "{what} {v:?}: use letters, digits and . _ - : *"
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
            && kind != ProviderKind::Dash0
            && !metric(m)
        {
            return Err(at(format!("metric {m:?}: use letters, digits, _ and .")));
        }
        for n in self.service.iter().chain(self.services.values()) {
            check_service(n).map_err(at)?;
            if n.contains("{env}") && self.env.is_none() {
                return Err(at(format!(
                    "service {n:?} has {{env}}, and the provider names no env"
                )));
            }
        }
        for t in self.services.keys() {
            check_word("a target in services", t).map_err(at)?;
        }
        Ok(())
    }

    /// Dash0's own rules: a region Dash0 lists, not both `region` and `url`, a
    /// Prometheus metric name, and an API to ask for it.
    fn check_dash0(&self) -> Result<(), String> {
        if let Some(r) = &self.region
            && dash0_api_url(r).is_none()
        {
            let names: Vec<&str> = DASH0_REGIONS.iter().map(|(r, _)| *r).collect();
            return Err(format!(
                "region {r:?} is not a Dash0 region: {} (or set `url`)",
                names.join(", ")
            ));
        }
        if self.region.is_some() && self.url.is_some() {
            return Err("dash0 takes `region` or `url`, not both".to_owned());
        }
        if let Some(m) = &self.metric {
            if !prom_metric(m) {
                return Err(format!(
                    "metric {m:?} is not a Prometheus metric name (letters, digits, _ and :)"
                ));
            }
            if self.dash0_api().is_none() {
                return Err("dash0's `metric` needs `region` or `url`".to_owned());
            }
        }
        Ok(())
    }

    /// Dash0's API base URL: `url`, else `region`'s. `None` leaves it to the
    /// Dash0 CLI (`DASH0_API_URL`, else its profile).
    fn dash0_api(&self) -> Option<String> {
        match (&self.url, &self.region) {
            (Some(u), _) => Some(base(u).to_owned()),
            (None, Some(r)) => dash0_api_url(r),
            (None, None) => None,
        }
    }

    /// Whether it is offered for `target`. Every environment's are: the picker
    /// and `--print` keep one ([`Source::in_env`]).
    pub fn offers(&self, target: &str) -> bool {
        self.targets.is_empty() || self.targets.iter().any(|t| t == target)
    }

    /// The provider's name for `target`: `services`, else `service`, else the
    /// target, with `{target}` and `{env}` filled in (as they are: the target
    /// passed [`check_word`], and so did the env; [`ProviderConfig::check`]
    /// refuses `{env}` without one).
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

    /// Its env and the field that names it, when the query can filter by env.
    fn env_filter(&self) -> Option<(&str, &str)> {
        Some((self.env.as_deref()?, self.env_field()?))
    }

    /// What its rows say first: `prod · ` or the provider's name.
    fn lead(&self) -> String {
        format!("{} · ", self.env.as_deref().unwrap_or(&self.name))
    }

    /// Its sources for `target`, as the kind writes them: logs first, then a
    /// metrics row where the kind has one, then the browser rows (its UI, then
    /// `dashboard_url`). `project` (`--project`) stands in for a GCP provider's
    /// `project`; the provider is checked again after that, so no flag skips
    /// [`ProviderConfig::check`]. `target` passed [`check_word`].
    pub fn sources(
        &self,
        target: &str,
        project: Option<&str>,
        viewer: Viewer,
    ) -> Result<Vec<Source>, String> {
        let mut p = self.clone();
        if let Some(project) = project
            && p.kind == ProviderKind::Gcp
        {
            p.project = Some(project.to_owned());
        }
        p.check()?;
        let service = p.service_for(target);
        let mut out = match p.kind {
            ProviderKind::Cloudwatch => p.cloudwatch(&service),
            ProviderKind::Gcp => p.gcp(&service),
            ProviderKind::Datadog => p.datadog(&service, viewer),
            ProviderKind::Dash0 => p.dash0(&service, viewer),
            ProviderKind::Elasticsearch | ProviderKind::Opensearch => p.search(&service),
            ProviderKind::Loki => p.loki(&service),
            ProviderKind::Azure => vec![p.azure(&service)],
            ProviderKind::Splunk => vec![p.splunk(&service)],
            ProviderKind::Newrelic => p.newrelic(&service, viewer),
        };
        if let Some(url) = &p.dashboard_url {
            out.push(p.ui_row(SignalKind::Metrics, "dashboard", url.clone()));
        }
        for s in &mut out {
            s.env.clone_from(&p.env);
            s.subject = format!("{target} {service} {}", p.name);
            if s.url.is_none() && s.missing.is_none() && s.needs.is_none() {
                s.needs = Some(p.kind.program().to_owned());
            }
        }
        Ok(out)
    }

    /// A row of this provider that runs `command` in a pane.
    fn row(&self, kind: SignalKind, what: String, tool: &str, command: String) -> Source {
        Source {
            origin: Origin::Provider(self.kind),
            kind,
            label: format!("{}{what}", self.lead()),
            tool: tool.to_owned(),
            command,
            subject: String::new(),
            env: None,
            url: None,
            needs: None,
            missing: None,
        }
    }

    /// A row of this provider that opens `url` in the browser.
    fn ui_row(&self, kind: SignalKind, what: &str, url: String) -> Source {
        browser_row(
            Origin::Provider(self.kind),
            kind,
            format!("{}{what}", self.lead()),
            "",
            url,
        )
    }

    /// `aws logs tail <group> --follow`, in lnav, the log group being the
    /// service; and the log group in the CloudWatch console.
    fn cloudwatch(&self, group: &str) -> Vec<Source> {
        let mut argv = vec!["aws", "logs", "tail", "--follow", "--since", "10m"];
        argv.extend(["--format", "short"]);
        if let Some(p) = &self.profile {
            argv.extend(["--profile", p]);
        }
        if let Some(r) = &self.region {
            argv.extend(["--region", r]);
        }
        // `--` ends the options: the group is never read as one.
        argv.extend(["--", group]);
        // The console's fragment encodes the group twice over, `%` as `$25`.
        let encoded = url_encode(group).replace('%', "$25");
        let console = match &self.region {
            Some(r) => format!(
                "https://{r}.console.aws.amazon.com/cloudwatch/home?region={r}#logsV2:log-groups/log-group/{encoded}"
            ),
            None => format!(
                "https://console.aws.amazon.com/cloudwatch/home#logsV2:log-groups/log-group/{encoded}"
            ),
        };
        vec![
            self.row(
                SignalKind::Logs,
                format!("{group}, follow"),
                "lnav",
                format!("{} | lnav", on_host(None, &argv)),
            ),
            self.ui_row(SignalKind::Logs, "CloudWatch console", console),
        ]
    }

    /// The Logging filter for the service and env.
    fn gcp_filter(&self, service: &str) -> String {
        let mut f = format!("{}={}", self.service_field(), dquote(service));
        if let Some((env, field)) = self.env_filter() {
            f.push_str(&format!(" AND {field}={}", dquote(env)));
        }
        f
    }

    /// `gcloud beta logging tail` (Logging's tail is beta-only), and the last hour
    /// with `gcloud logging read`, in lnav; the Logs Explorer in the browser.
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
        let mut explorer = format!(
            "https://console.cloud.google.com/logs/query;query={}",
            url_encode(&filter)
        );
        if let Some(p) = &self.project {
            explorer.push_str(&format!("?project={}", url_encode(p)));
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
            self.ui_row(SignalKind::Logs, "Logs Explorer", explorer),
        ]
    }

    /// The Datadog query for the service and env: `service:"api" env:"prod"`.
    fn datadog_query(&self, service: &str) -> String {
        let mut q = format!("service:{}", dquote(service));
        if let Some(env) = &self.env {
            q.push_str(&format!(" env:{}", dquote(env)));
        }
        q
    }

    /// Datadog's logs of the last [`LOOKBACK`] from its Logs API (it has no CLI
    /// that reads logs), a metric of the last hour when `metric` is set, and its
    /// app's Log Explorer in the browser, all on `site`.
    fn datadog(&self, service: &str, viewer: Viewer) -> Vec<Source> {
        let (api, ui) = datadog_hosts(self.site.as_deref().unwrap_or(DATADOG_SITES[0]));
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
                    "--globoff",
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
                    "--globoff",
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
        let url = format!("{ui}/logs?query={}", url_encode(&query));
        out.push(self.ui_row(SignalKind::Logs, "Log Explorer", url));
        out
    }

    /// Dash0's filter for the service and env, as the Dash0 CLI's `--filter`
    /// takes it in JSON and the web app's `filter` parameter does:
    /// `[{"key":"service.name","operator":"is","value":"api"}, …]`. JSON, so
    /// no value can end its string.
    fn dash0_filter(&self, service: &str) -> String {
        let mut f = vec![serde_json::json!({
            "key": self.service_field(),
            "operator": "is",
            "value": service,
        })];
        if let Some((env, field)) = self.env_filter() {
            f.push(serde_json::json!({"key": field, "operator": "is", "value": env}));
        }
        serde_json::Value::Array(f).to_string()
    }

    /// Dash0: the service's logs of the last [`LOOKBACK`] with `dash0 logs
    /// query` in lnav; with `metric`, its summed per-second rate over the last
    /// hour from the Prometheus API with curl; and the web app's logs explorer
    /// in the browser.
    ///
    /// The token never enters a command: the CLI reads `DASH0_AUTH_TOKEN` (or its
    /// profile) itself, and `auth_env` other than that is handed over in the
    /// CLI's environment by the pane's `sh`; curl gets it on its standard input.
    fn dash0(&self, service: &str, viewer: Viewer) -> Vec<Source> {
        let api = self.dash0_api();
        let filter = self.dash0_filter(service);
        let mut out = vec![self.dash0_logs(service, api.as_deref(), &filter)];
        if let (Some(m), Some(a)) = (&self.metric, &api) {
            out.push(self.dash0_metric(m, a, service, viewer));
        }
        out.extend(self.dash0_app(api.as_deref(), &filter));
        out
    }

    /// The variable that holds Dash0's token: `auth_env`, else
    /// `DASH0_AUTH_TOKEN`.
    fn dash0_token(&self) -> &str {
        self.auth_env.as_deref().unwrap_or("DASH0_AUTH_TOKEN")
    }

    /// `dash0 logs query`'s OTLP/JSON, one log line each record
    /// ([`DASH0_LOG_LINES`]), in lnav. An `auth_env` of another name becomes
    /// the CLI's `DASH0_AUTH_TOKEN` only when it is set and not empty: an empty
    /// one would mask the token of the CLI's profile.
    fn dash0_logs(&self, service: &str, api: Option<&str>, filter: &str) -> Source {
        let from = format!("now-{LOOKBACK}");
        let mut argv = vec!["dash0", "logs", "query"];
        if let Some(p) = &self.profile {
            argv.extend(["--profile", p]);
        }
        if let Some(a) = api {
            argv.extend(["--api-url", a]);
        }
        if let Some(d) = &self.dataset {
            argv.extend(["--dataset", d]);
        }
        argv.extend([
            "--filter", filter, "--from", &from, "--to", "now", "--limit", "1000", "-o", "json",
        ]);
        let mut query = on_host(None, &argv);
        let token = self.dash0_token();
        if token != "DASH0_AUTH_TOKEN" {
            query = format!(
                "(if [ -n \"${token}\" ]; then export DASH0_AUTH_TOKEN=\"${token}\"; fi; {query})"
            );
        }
        self.row(
            SignalKind::Logs,
            format!("{} {service}, last {LOOKBACK}", self.service_field()),
            "lnav + jq",
            format!("{query} | jq -r {} | lnav", sh_quote(DASH0_LOG_LINES)),
        )
    }

    /// `sum(rate(<metric>{…}[5m]))` over the last hour from Dash0's Prometheus
    /// API at `api`, with curl. curl reads only the token's variable (no
    /// profile), so the row says so and stops when it is empty. The window is
    /// unix seconds, worked out by the pane's `sh`.
    fn dash0_metric(&self, m: &str, api: &str, service: &str, viewer: Viewer) -> Source {
        let mut matchers = format!("{}={}", prom_label(self.service_field()), dquote(service));
        if let Some((env, field)) = self.env_filter() {
            matchers.push_str(&format!(",{}={}", prom_label(field), dquote(env)));
        }
        let q = format!("query=sum(rate({m}{{{matchers}}}[5m]))");
        let token = self.dash0_token();
        let keys = headers_from_env(&[("Authorization: Bearer", token)]);
        let dataset = self.dataset.as_ref().map(|d| format!("dataset={d}"));
        let endpoint = format!("{api}/api/prometheus/api/v1/query_range");
        let mut ask = vec![
            "curl",
            "-fsS",
            "--globoff",
            "-G",
            "-H",
            "@-",
            "--data-urlencode",
            &q,
            "--data-urlencode",
            "step=60",
        ];
        if let Some(d) = &dataset {
            ask.extend(["--data-urlencode", d]);
        }
        ask.push(&endpoint);
        let rows = ".data.result[] | .values[] | {time: (.[0] | floor | todate), value: .[1]}";
        let (tool, tail) = view(rows, &["time", "value"], false, viewer);
        let unset = sh_quote(&format!(
            "dash0 metric: set {token} to a static auth token; a dash0 login profile is not enough"
        ));
        let mut row = self.row(
            SignalKind::Metrics,
            format!("rate({m}), last 1h"),
            tool,
            format!(
                "if [ -z \"${token}\" ]; then echo {unset} >&2; exit 1; fi; now=$(date +%s); \
                 {keys}{} --data-urlencode \"start=$((now - 3600))\" --data-urlencode \"end=$now\" | {tail}",
                on_host(None, &ask)
            ),
        );
        row.needs = Some("curl".to_owned());
        row
    }

    /// The web app's logs explorer for the filter, on the app of `api` (the
    /// default one without), as the Dash0 CLI links it: its `dataset` only when
    /// it is not `default`. `None` where no app can be named.
    fn dash0_app(&self, api: Option<&str>, filter: &str) -> Option<Source> {
        let app = match api {
            Some(a) => dash0_app_url(a)?,
            None => "https://app.dash0.com".to_owned(),
        };
        let mut params = String::new();
        if let Some(d) = self.dataset.as_deref().filter(|d| *d != "default") {
            params.push_str(&format!("dataset={}&", url_encode(d)));
        }
        params.push_str(&format!(
            "filter={}&from={}&to=now",
            url_encode(filter),
            url_encode(&format!("now-{LOOKBACK}"))
        ));
        Some(self.ui_row(
            SignalKind::Logs,
            "Dash0 logs",
            format!("{app}/goto/logs?{params}"),
        ))
    }

    /// Discover's URL in Kibana, or in OpenSearch Dashboards 2.11 and later (the
    /// data explorer's), with the KQL query over the last [`LOOKBACK`], on
    /// `data_view` when set.
    fn discover_url(&self, ui: &str, kql: &str) -> String {
        let query = url_encode(&rison(kql));
        let view = self.data_view.as_deref().map(|v| url_encode(&rison(v)));
        let time = format!("time:(from:now-{LOOKBACK},to:now)");
        if self.kind == ProviderKind::Opensearch {
            let metadata = match &view {
                Some(v) => format!("indexPattern:'{v}',view:discover"),
                None => "view:discover".to_owned(),
            };
            format!(
                "{}/app/data-explorer/discover#?_a=(discover:(columns:!(_source),isDirty:!f,sort:!()),metadata:({metadata}))&_g=(filters:!(),refreshInterval:(pause:!t,value:0),{time})&_q=(filters:!(),query:(language:kuery,query:'{query}'))",
                base(ui)
            )
        } else {
            let index = view.map(|v| format!("index:'{v}',")).unwrap_or_default();
            format!(
                "{}/app/discover#/?_g=({time})&_a=({index}query:(language:kuery,query:'{query}'))",
                base(ui)
            )
        }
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
        if let Some((env, field)) = self.env_filter() {
            filter.insert(1, serde_json::json!({"term": {field: env}}));
        }
        let body = serde_json::json!({
            "size": 500,
            "sort": [{"@timestamp": "desc"}],
            "query": {"bool": {"filter": filter}},
        })
        .to_string();
        let endpoint = format!("{url}/{index}/_search");
        let mut argv = vec!["curl", "-fsS", "--globoff"];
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
            let mut kql = format!("{}:{}", self.service_field(), dquote(service));
            if let Some((env, field)) = self.env_filter() {
                kql.push_str(&format!(" and {field}:{}", dquote(env)));
            }
            let what = if self.kind == ProviderKind::Opensearch {
                "Dashboards Discover"
            } else {
                "Kibana Discover"
            };
            out.push(self.ui_row(SignalKind::Logs, what, self.discover_url(ui, &kql)));
        }
        out
    }

    /// `logcli query --tail` of the service's stream, in lnav; Grafana's Explore
    /// on the same query with `ui_url`.
    fn loki(&self, service: &str) -> Vec<Source> {
        let mut selector = format!("{}={}", self.service_field(), dquote(service));
        if let Some((env, field)) = self.env_filter() {
            selector.push_str(&format!(",{field}={}", dquote(env)));
        }
        let selector = format!("{{{selector}}}");
        let addr = self.url.as_ref().map(|u| format!("--addr={u}"));
        let org = self.tenant.as_ref().map(|t| format!("--org-id={t}"));
        let mut argv = vec!["logcli", "query", "--tail", "--quiet"];
        argv.extend(addr.iter().map(String::as_str));
        argv.extend(org.iter().map(String::as_str));
        argv.push(&selector);
        let mut out = vec![self.row(
            SignalKind::Logs,
            format!("{selector}, follow"),
            "lnav",
            format!("{} | lnav", on_host(None, &argv)),
        )];
        if let Some(ui) = &self.ui_url {
            let mut query =
                serde_json::json!({"refId": "A", "expr": selector, "queryType": "range"});
            let mut pane =
                serde_json::json!({"range": {"from": format!("now-{LOOKBACK}"), "to": "now"}});
            if let Some(uid) = &self.datasource {
                query["datasource"] = serde_json::json!({"type": "loki", "uid": uid});
                pane["datasource"] = serde_json::json!(uid);
            }
            pane["queries"] = serde_json::json!([query]);
            let panes = serde_json::json!({"a": pane}).to_string();
            let url = format!(
                "{}/explore?schemaVersion=1&panes={}",
                base(ui),
                url_encode(&panes)
            );
            out.push(self.ui_row(SignalKind::Logs, "Grafana Explore", url));
        }
        out
    }

    /// Azure Monitor's table, the last [`LOOKBACK`] of the service, oldest first,
    /// with `az monitor log-analytics query`, in lnav.
    fn azure(&self, service: &str) -> Source {
        let table = self.index.as_deref().unwrap_or("AppTraces");
        let mut kql = format!(
            "{table} | where TimeGenerated > ago({LOOKBACK}) | where tostring({}) == {}",
            kql_field(self.service_field()),
            dquote(service)
        );
        if let Some((env, field)) = self.env_filter() {
            kql.push_str(&format!(
                " | where tostring({}) == {}",
                kql_field(field),
                dquote(env)
            ));
        }
        kql.push_str(" | order by TimeGenerated asc");
        let workspace = self.workspace.as_deref().unwrap_or_default();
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
            spl.push_str(&format!(" index={}", dquote(i)));
        }
        spl.push_str(&format!(" {}={}", self.service_field(), dquote(service)));
        if let Some((env, field)) = self.env_filter() {
            spl.push_str(&format!(" {field}={}", dquote(env)));
        }
        let token = self.auth_env.as_deref().unwrap_or("SPLUNK_TOKEN");
        let keys = headers_from_env(&[("Authorization: Bearer", token)]);
        let search = format!("search={spl}");
        let earliest = format!("earliest_time=-{LOOKBACK}");
        let endpoint = format!("{url}/services/search/v2/jobs/export");
        let argv = [
            "curl",
            "-fsS",
            "--globoff",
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
        let account = self.account.as_deref().unwrap_or_default();
        let mut logs = format!(
            "SELECT * FROM Log WHERE `{}` = {}",
            self.service_field(),
            nrql_str(service)
        );
        if let Some((env, field)) = self.env_filter() {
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

/// The sample providers of `--fake`, for the tapes: CloudWatch (with a
/// dashboard) in prod, Datadog and Dash0 in staging, and Elasticsearch with
/// Kibana in prod, for the target `api`.
/// Placeholders only.
pub fn sample() -> Vec<ProviderConfig> {
    let p = |name: &str, kind, env: &str| ProviderConfig {
        env: Some(env.to_owned()),
        targets: vec!["api".to_owned()],
        ..ProviderConfig::new(name, kind)
    };
    vec![
        ProviderConfig {
            service: Some("/ecs/{target}-{env}".to_owned()),
            profile: Some("prod".to_owned()),
            region: Some("us-east-1".to_owned()),
            dashboard_url: Some(
                "https://console.aws.amazon.com/cloudwatch/home?region=us-east-1#dashboards/dashboard/api-prod"
                    .to_owned(),
            ),
            ..p("aws-prod", ProviderKind::Cloudwatch, "prod")
        },
        p("datadog-staging", ProviderKind::Datadog, "staging"),
        ProviderConfig {
            region: Some("eu-west-1".to_owned()),
            dataset: Some("staging".to_owned()),
            ..p("dash0-staging", ProviderKind::Dash0, "staging")
        },
        ProviderConfig {
            url: Some("https://es.example.com:9200".to_owned()),
            ui_url: Some("https://kibana.example.com".to_owned()),
            ..p("elastic-prod", ProviderKind::Elasticsearch, "prod")
        },
    ]
}

#[cfg(test)]
mod tests;
