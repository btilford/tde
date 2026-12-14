//! The multiplexers tde drives (decision 12): one per context, never merged.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A terminal multiplexer.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum MuxKind {
    /// Rex, through the `rex` CLI.
    Rex,
    /// tmux, through `tmux list-*` formats.
    Tmux,
    /// zellij, through `zellij action` and `list-sessions`.
    Zellij,
}

impl MuxKind {
    /// Every multiplexer.
    pub const ALL: [Self; 3] = [Self::Rex, Self::Tmux, Self::Zellij];

    /// The name tde shows and stores in ids and `Detail::Session::mux`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rex => "rex",
            Self::Tmux => "tmux",
            Self::Zellij => "zellij",
        }
    }

    /// The multiplexer [`MuxKind::name`] names.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

impl fmt::Display for MuxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The config's `default_mux`: the multiplexer to use when tde runs inside none
/// (decision 12), or `none` to use no multiplexer there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DefaultMux {
    /// Rex.
    Rex,
    /// tmux, on its default socket.
    #[default]
    Tmux,
    /// zellij.
    Zellij,
    /// No multiplexer outside one: tde reports only the host.
    None,
}

impl DefaultMux {
    /// The multiplexer this names, if any.
    pub const fn kind(self) -> Option<MuxKind> {
        match self {
            Self::Rex => Some(MuxKind::Rex),
            Self::Tmux => Some(MuxKind::Tmux),
            Self::Zellij => Some(MuxKind::Zellij),
            Self::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_through_serde() {
        for k in MuxKind::ALL {
            let json = serde_json::to_string(&k).expect("ser");
            assert_eq!(json, format!("\"{}\"", k.name()));
            let back: MuxKind = serde_json::from_str(&json).expect("de");
            assert_eq!(back, k);
        }
    }

    #[test]
    fn default_mux_none_names_no_multiplexer() {
        let none: DefaultMux = serde_json::from_str("\"none\"").expect("none");
        assert_eq!(none.kind(), None);
        assert_eq!(DefaultMux::default().kind(), Some(MuxKind::Tmux));
    }
}
