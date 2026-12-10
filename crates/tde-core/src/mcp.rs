//! The `mcp:` section of the config: whether `tde mcp` may push, and which kinds.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `mcp:` in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Whether `tde mcp` offers the push tools at all. `false` (the default): it
    /// offers the read tools only. Even `true` offers nothing until `push_kinds`
    /// names a kind.
    pub allow_push: bool,
    /// The push tools to offer when `allow_push` is `true`: any of `status`
    /// (`post_status`), `link` (`attach_link`), `check` (`attach_check`) and `note`
    /// (`note`). Empty (the default): none.
    pub push_kinds: Vec<McpPushKind>,
}

/// A kind of record an MCP client may push, as `mcp.push_kinds` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpPushKind {
    /// `post_status`: the agent's own status.
    Status,
    /// `attach_link`: a link on a ticket, branch or pane.
    Link,
    /// `attach_check`: a check result.
    Check,
    /// `note`: a short line.
    Note,
}

impl McpConfig {
    /// The kinds that may be pushed: none unless `allow_push`, in the order of
    /// [`McpPushKind::ALL`], each once.
    pub fn allowed_kinds(&self) -> Vec<McpPushKind> {
        if !self.allow_push {
            return Vec::new();
        }
        McpPushKind::ALL
            .into_iter()
            .filter(|k| self.push_kinds.contains(k))
            .collect()
    }
}

impl McpPushKind {
    /// Every kind, in the order the tools are listed.
    pub const ALL: [Self; 4] = [Self::Status, Self::Link, Self::Check, Self::Note];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_allowed_by_default_or_by_either_key_alone() {
        assert!(McpConfig::default().allowed_kinds().is_empty());
        let kinds_only = McpConfig {
            allow_push: false,
            push_kinds: vec![McpPushKind::Note],
        };
        assert!(kinds_only.allowed_kinds().is_empty());
        let flag_only = McpConfig {
            allow_push: true,
            push_kinds: vec![],
        };
        assert!(flag_only.allowed_kinds().is_empty());
    }

    #[test]
    fn allowed_kinds_are_ordered_and_unique() {
        let c = McpConfig {
            allow_push: true,
            push_kinds: vec![McpPushKind::Note, McpPushKind::Status, McpPushKind::Note],
        };
        assert_eq!(c.allowed_kinds(), [McpPushKind::Status, McpPushKind::Note]);
    }

    #[test]
    fn unknown_keys_and_kinds_are_refused() {
        assert!(serde_saphyr::from_str::<McpConfig>("allow_pushes: true\n").is_err());
        assert!(serde_saphyr::from_str::<McpConfig>("push_kinds: [work_item]\n").is_err());
        let c: McpConfig = serde_saphyr::from_str("allow_push: true\npush_kinds: [status, note]\n")
            .expect("parses");
        assert_eq!(c.allowed_kinds(), [McpPushKind::Status, McpPushKind::Note]);
    }
}
