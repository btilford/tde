//! The agents tde knows by name, as surfaces draw them: the two-cell text label and
//! the `agents.<name>` config key (a logo path that overrides or fills in discovery).

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ticket::Span;

/// The agent programs tde draws a logo for, in display order.
pub const AGENTS: [&str; 4] = ["claude", "hermes", "opencode", "pi"];

/// The width, in cells, of the slot an agent's type is drawn in: its logo or its
/// text label. Fixed, so columns never shift between the two.
pub const SLOT_WIDTH: usize = 2;

/// The text an agent's slot shows without a logo. For the four known agents it is
/// exactly [`SLOT_WIDTH`] cells (`cl`, `he`, `op`, `pi`), the same width as a logo,
/// so a list's columns never shift between the two. Any other program keeps its
/// whole name: two letters cannot tell `codex` from `copilot`, and in the context
/// sidebar's Agents tab the slot is the only thing that names the program. Rows
/// right-align what follows, so a longer name only pushes the name column.
pub fn label(program: &str) -> String {
    match program {
        "claude" => "cl".to_owned(),
        "hermes" => "he".to_owned(),
        "opencode" => "op".to_owned(),
        "pi" => "pi".to_owned(),
        "" => " ".repeat(SLOT_WIDTH),
        other => other.to_owned(),
    }
}

/// The `agents` key: per-agent settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    /// How long a conversation stays in the default agent list after its last
    /// activity: a number and ms, s, m or h (`1h`), or `0` for running agents only.
    /// A typed search still finds every saved conversation.
    #[serde(skip_serializing_if = "LiveWindow::is_default")]
    pub live_window: LiveWindow,
    /// Claude Code.
    #[serde(skip_serializing_if = "AgentConfig::is_default")]
    pub claude: AgentConfig,
    /// Hermes.
    #[serde(skip_serializing_if = "AgentConfig::is_default")]
    pub hermes: AgentConfig,
    /// opencode.
    #[serde(skip_serializing_if = "AgentConfig::is_default")]
    pub opencode: AgentConfig,
    /// pi.
    #[serde(skip_serializing_if = "AgentConfig::is_default")]
    pub pi: AgentConfig,
}

impl AgentsConfig {
    /// The settings for an agent program, if tde knows it.
    pub fn get(&self, program: &str) -> Option<&AgentConfig> {
        match program {
            "claude" => Some(&self.claude),
            "hermes" => Some(&self.hermes),
            "opencode" => Some(&self.opencode),
            "pi" => Some(&self.pi),
            _ => None,
        }
    }
}

/// `agents.live_window`: how long after its last activity a saved conversation
/// still counts as live. `0` keeps only agents running in a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveWindow(pub Span);

impl LiveWindow {
    /// The default: one hour.
    pub const DEFAULT_SECS: u64 = 3600;

    /// The window in seconds.
    pub fn secs(self) -> i64 {
        i64::try_from(self.0.0.as_secs()).unwrap_or(i64::MAX)
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for LiveWindow {
    fn default() -> Self {
        Self(Span(std::time::Duration::from_secs(Self::DEFAULT_SECS)))
    }
}

impl fmt::Display for LiveWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.0.is_zero() {
            f.write_str("0")
        } else {
            self.0.fmt(f)
        }
    }
}

impl Serialize for LiveWindow {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for LiveWindow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Number(0) => Ok(Self(Span(std::time::Duration::ZERO))),
            Raw::Number(n) => Err(serde::de::Error::custom(format!(
                "`{n}` needs a unit: a number and ms, s, m or h, like `1h` (or `0`)"
            ))),
            Raw::Text(t) if t == "0" => Ok(Self(Span(std::time::Duration::ZERO))),
            Raw::Text(t) => t.parse().map(Self).map_err(serde::de::Error::custom),
        }
    }
}

impl JsonSchema for LiveWindow {
    fn schema_name() -> Cow<'static, str> {
        "LiveWindow".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A duration (a number and ms, s, m or h, like 1h) or 0 for running agents only.",
            "type": ["string", "integer"],
            "pattern": "^[0-9]+(ms|s|m|h)$",
            "default": "1h"
        })
    }
}

/// One agent's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// A PNG, SVG or macOS `.icns` to draw as this agent's logo, instead of the one
    /// found in its install (or where none is found). `~` is your home directory; a
    /// relative path is relative to the config file. tde never ships a logo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

impl AgentConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_labels_fill_the_slot_and_others_keep_their_name() {
        for p in AGENTS {
            assert_eq!(label(p).chars().count(), SLOT_WIDTH, "{p}");
        }
        assert_eq!(
            AGENTS.map(label),
            ["cl", "he", "op", "pi"].map(str::to_owned)
        );
        assert_eq!(label("codex"), "codex");
        assert_eq!(label("copilot"), "copilot");
        assert_eq!(label("x"), "x");
        assert_eq!(label(""), "  ");
    }

    #[test]
    fn live_window_defaults_to_an_hour_and_zero_means_running_only() {
        let parse = |y: &str| serde_json::from_str::<AgentsConfig>(y);
        assert_eq!(parse("{}").expect("parses").live_window.secs(), 3600);
        assert_eq!(
            parse(r#"{"live_window":"30m"}"#)
                .expect("parses")
                .live_window
                .secs(),
            1800
        );
        assert_eq!(
            parse(r#"{"live_window":0}"#)
                .expect("parses")
                .live_window
                .secs(),
            0
        );
        assert_eq!(
            parse(r#"{"live_window":"0"}"#)
                .expect("parses")
                .live_window
                .secs(),
            0
        );
        assert!(parse(r#"{"live_window":"soon"}"#).is_err());
        assert!(parse(r#"{"live_window":5}"#).is_err());
        let zero = parse(r#"{"live_window":0}"#).expect("parses");
        assert_eq!(
            serde_json::to_value(&zero).expect("parses")["live_window"],
            "0"
        );
        let d = serde_json::to_value(AgentsConfig::default()).expect("parses");
        assert!(d.get("live_window").is_none());
    }

    #[test]
    fn get_knows_the_four_agents_only() {
        let mut c = AgentsConfig::default();
        c.opencode.logo = Some("/path/to/opencode.svg".to_owned());
        assert_eq!(
            c.get("opencode").and_then(|a| a.logo.as_deref()),
            Some("/path/to/opencode.svg")
        );
        assert!(c.get("claude").is_some_and(|a| a.logo.is_none()));
        assert!(c.get("codex").is_none());
    }
}
