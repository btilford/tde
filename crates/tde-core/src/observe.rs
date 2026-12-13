//! `tde observe` (decision P7, principle 7: show, do not store): the sources of logs
//! and metrics for a service, and the command each one opens.
//!
//! tde writes the command and the pane runs it. Nothing here runs anything or keeps
//! anything: [`Source`] is a command line to show, copy or open, built from what an
//! adapter found (`tde_adapters::observe`) or from `observe.sources` in the config.
//!
//! A command is one POSIX shell line, run in its pane as `sh -c <line>`. Every value
//! tde puts into it is quoted with [`sh_quote`]; a target and a host are also held to
//! [`check_word`], so the part that `ssh` hands to the remote login shell (which may
//! be fish, whose quoting differs from POSIX) never needs a backslash.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `observe:` in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ObserveConfig {
    /// Sources of your own, listed beside the ones adapters find (journald, docker,
    /// coolify, traefik, netdata). Each is a shell command line with `{target}` and
    /// `{host}` filled in, quoted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ObserveSourceConfig>,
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
}

impl Source {
    /// The text a search matches: the adapter, the kind, the label, the tool and the
    /// subject, lowercased.
    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {} {}",
            self.origin.name(),
            self.kind.word(),
            self.label,
            self.tool,
            self.subject
        )
        .to_lowercase()
    }

    /// Whether every word of `query` is in [`Source::haystack`]. An empty query
    /// matches every source.
    pub fn matches(&self, query: &str) -> bool {
        let hay = self.haystack();
        query
            .split_whitespace()
            .all(|w| hay.contains(&w.to_lowercase()))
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
/// `. _ - @ :`. `what` names it in the error.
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

/// `argv` as a shell line, run on `host` through `ssh` when one is given. ssh joins
/// its arguments with spaces for the remote shell, so each is quoted here.
pub fn on_host(host: Option<&str>, argv: &[&str]) -> String {
    let words: Vec<String> = argv.iter().map(|a| sh_quote(a)).collect();
    match host {
        Some(h) => format!("ssh {} {}", sh_quote(h), words.join(" ")),
        None => words.join(" "),
    }
}

/// The jq filter that keeps a journal entry's time and message, as board
/// SurfObserve shows it.
const JOURNAL_JQ: &str = "{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}";

/// How many lines of a container's past a docker source starts with.
const DOCKER_TAIL: &str = "500";

/// A systemd unit's journal, followed, as JSON lines kept to time and message, in
/// lnav.
pub fn journald(host: Option<&str>, unit: &str) -> Source {
    Source {
        origin: Origin::Journald,
        kind: SignalKind::Logs,
        label: format!("{unit}, follow"),
        tool: "lnav".to_owned(),
        command: format!(
            "{} | jq -c {} | lnav",
            on_host(host, &["journalctl", "-u", unit, "-f", "-o", "json"]),
            sh_quote(JOURNAL_JQ)
        ),
        subject: unit.to_owned(),
    }
}

/// A container's log, followed from its last lines, in lnav. `coolify` marks one
/// Coolify manages.
pub fn docker(host: Option<&str>, container: &str, coolify: bool) -> Source {
    let (origin, label) = if coolify {
        (Origin::Coolify, format!("{container} container"))
    } else {
        (Origin::Docker, format!("{container} container"))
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
                &["docker", "logs", "-f", "--tail", DOCKER_TAIL, container]
            )
        ),
        subject: container.to_owned(),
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
                &["docker", "logs", "-f", "--tail", DOCKER_TAIL, proxy]
            ),
            sh_quote(&filter)
        ),
        subject: target.to_owned(),
    }
}

/// The netdata agent's charts whose id names `target` (its cgroup and service
/// charts), in visidata. `target` must pass [`check_word`].
pub fn netdata(host: Option<&str>, target: &str) -> Source {
    let filter = format!(r#".charts | with_entries(select(.key | contains("{target}")))"#);
    Source {
        origin: Origin::Netdata,
        kind: SignalKind::Metrics,
        label: format!("{} · {target} cgroup", host.unwrap_or("this machine")),
        tool: "visidata".to_owned(),
        command: format!(
            "{} | jq {} | vd -f json",
            on_host(
                host,
                &["curl", "-fsS", "http://localhost:19999/api/v1/charts"]
            ),
            sh_quote(&filter)
        ),
        subject: target.to_owned(),
    }
}

/// The host `{host}` stands for without `--host`.
pub const LOCAL_HOST: &str = "localhost";

impl ObserveSourceConfig {
    /// Whether it is offered for `target`.
    pub fn offers(&self, target: &str) -> bool {
        self.targets.is_empty() || self.targets.iter().any(|t| t == target)
    }

    /// The source, with `{target}` and `{host}` filled in, each shell-quoted.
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
        }
    }
}

impl ObserveConfig {
    /// The checks a schema cannot express: names unique and not empty, commands not
    /// empty.
    pub fn validate(&self) -> Result<(), String> {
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
            "ssh my-host journalctl -u api.service -f -o json \
             | jq -c '{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}' | lnav"
        );
        assert_eq!(s.label, "api.service, follow");
        let local = journald(None, "api.service");
        assert!(
            local.command.starts_with("journalctl -u api.service "),
            "{}",
            local.command
        );
    }

    #[test]
    fn docker_and_coolify_follow_the_container_log() {
        let d = docker(Some("my-host"), "api", false);
        assert_eq!(d.origin, Origin::Docker);
        assert_eq!(
            d.command,
            "ssh my-host docker logs -f --tail 500 api 2>&1 | lnav"
        );
        assert_eq!(docker(None, "api-1", true).origin, Origin::Coolify);
    }

    #[test]
    fn traefik_keeps_the_targets_hosts_and_netdata_its_charts() {
        let t = traefik(Some("my-host"), "proxy", "api");
        assert_eq!(
            t.command,
            "ssh my-host docker logs -f --tail 500 proxy 2>&1 | jq -cR \
             'fromjson? | select((.RequestHost // \"\") | startswith(\"api.\"))' | lnav"
        );
        let n = netdata(Some("my-host"), "api");
        assert_eq!(n.kind, SignalKind::Metrics);
        assert_eq!(
            n.command,
            "ssh my-host curl -fsS http://localhost:19999/api/v1/charts | jq \
             '.charts | with_entries(select(.key | contains(\"api\")))' | vd -f json"
        );
    }

    #[test]
    fn a_hostile_unit_name_stays_one_word() {
        let s = journald(Some("my-host"), "x; rm -rf ~");
        assert!(
            s.command
                .starts_with("ssh my-host journalctl -u 'x; rm -rf ~' -f"),
            "{}",
            s.command
        );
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
        };
        assert!(twice.validate().is_err());
        let empty = ObserveConfig {
            sources: vec![s("a", " ")],
        };
        assert!(empty.validate().is_err());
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
}
