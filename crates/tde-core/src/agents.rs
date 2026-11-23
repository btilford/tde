//! The agents tde knows by name, as surfaces draw them: the two-cell text label and
//! the `agents.<name>` config key (a logo path that overrides or fills in discovery).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The agent programs tde draws a logo for, in display order.
pub const AGENTS: [&str; 4] = ["claude", "hermes", "opencode", "pi"];

/// The width, in cells, of the slot an agent's type is drawn in: its logo or its
/// text label. Fixed, so columns never shift between the two.
pub const SLOT_WIDTH: usize = 2;

/// The text an agent's slot shows without a logo: exactly [`SLOT_WIDTH`] cells.
/// `cl`, `he`, `op`, `pi` for the known agents; any other program gets its first
/// two ASCII letters or digits, padded.
pub fn label(program: &str) -> String {
    let known = match program {
        "claude" => Some("cl"),
        "hermes" => Some("he"),
        "opencode" => Some("op"),
        "pi" => Some("pi"),
        _ => None,
    };
    let mut out: String = match known {
        Some(l) => l.to_owned(),
        None => program
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(SLOT_WIDTH)
            .collect(),
    };
    while out.len() < SLOT_WIDTH {
        out.push(' ');
    }
    out
}

/// The `agents` key: per-agent settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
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

/// One agent's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// A PNG or SVG to draw as this agent's logo, instead of the one found in its
    /// install (or where none is found). `~` is your home directory; a relative
    /// path is relative to the config file. tde never ships a logo.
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
    fn every_label_is_exactly_the_slot_width() {
        for p in AGENTS
            .iter()
            .copied()
            .chain(["x", "", "codex", "é-agent", "a1"])
        {
            let l = label(p);
            assert_eq!(l.chars().count(), SLOT_WIDTH, "{p:?} -> {l:?}");
            assert!(l.is_ascii(), "{p:?} -> {l:?}");
        }
        assert_eq!(
            AGENTS.map(label),
            ["cl", "he", "op", "pi"].map(str::to_owned)
        );
        assert_eq!(label("codex"), "co");
        assert_eq!(label("x"), "x ");
        assert_eq!(label(""), "  ");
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
