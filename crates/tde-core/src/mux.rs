//! The multiplexers tde drives (decision 12): one per context, never merged.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A terminal multiplexer.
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
#[serde(rename_all = "lowercase")]
pub enum MuxKind {
    /// Rex, through the `rex` CLI.
    Rex,
    /// tmux, through `tmux list-*` formats.
    #[default]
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
}

impl fmt::Display for MuxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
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
}
