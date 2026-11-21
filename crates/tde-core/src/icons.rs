//! Glyphs for each entity kind and state (principle 9, decision 39).
//!
//! Three sets: Nerd Font glyphs by default, then plain Unicode, then ASCII for terminals
//! and fonts that have neither. The state glyphs of the `unicode` set are the ones
//! decision 39 fixes; the other sets keep each state distinct by shape.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::kind::{EntityKind, State};

/// Which glyph set to draw with: `icons: nerd | unicode | ascii`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IconSet {
    /// Nerd Font glyphs (needs a patched font).
    #[default]
    Nerd,
    /// Plain Unicode symbols that any modern font has.
    Unicode,
    /// 7-bit ASCII only.
    Ascii,
}

impl IconSet {
    /// All sets.
    pub const ALL: [Self; 3] = [Self::Nerd, Self::Unicode, Self::Ascii];

    /// The config spelling of this set.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nerd => "nerd",
            Self::Unicode => "unicode",
            Self::Ascii => "ascii",
        }
    }

    /// The glyph for an entity kind.
    pub const fn kind(self, kind: EntityKind) -> &'static str {
        use EntityKind as K;
        match self {
            // Font Awesome and Material Design ranges of Nerd Fonts v3.
            Self::Nerd => match kind {
                K::Host => "\u{f233}",         // nf-fa-server
                K::Root => "\u{f07c}",         // nf-fa-folder_open
                K::Project => "\u{f07b}",      // nf-fa-folder
                K::Worktree => "\u{f126}",     // nf-fa-code_fork
                K::WorkItem => "\u{f0ae}",     // nf-fa-tasks
                K::Session => "\u{f120}",      // nf-fa-terminal
                K::Window => "\u{f2d0}",       // nf-fa-window_maximize
                K::Pane => "\u{f0db}",         // nf-fa-columns
                K::Agent => "\u{f06a9}",       // nf-md-robot
                K::Conversation => "\u{f086}", // nf-fa-comments
                K::Bookmark => "\u{f02e}",     // nf-fa-bookmark
            },
            Self::Unicode => match kind {
                K::Host => "⌂",
                K::Root => "◫",
                K::Project => "▣",
                K::Worktree => "⑂",
                K::WorkItem => "☰",
                K::Session => "❯",
                K::Window => "□",
                K::Pane => "▯",
                K::Agent => "◆",
                K::Conversation => "≡",
                K::Bookmark => "★",
            },
            Self::Ascii => match kind {
                K::Host => "H",
                K::Root => "R",
                K::Project => "P",
                K::Worktree => "W",
                K::WorkItem => "I",
                K::Session => "S",
                K::Window => "N",
                K::Pane => "|",
                K::Agent => "A",
                K::Conversation => "C",
                K::Bookmark => "B",
            },
        }
    }

    /// The glyph for a state.
    pub const fn state(self, state: State) -> &'static str {
        use State as S;
        match self {
            Self::Nerd => match state {
                S::Blocked => "\u{f256}", // nf-fa-hand_paper_o (decision 47)
                S::Done => "\u{f00c}",    // nf-fa-check
                S::Working => "\u{f110}", // nf-fa-spinner
                S::Idle => "\u{f10c}",    // nf-fa-circle_o
                S::Error => "\u{f00d}",   // nf-fa-times
                S::Quiet => "\u{f068}",   // nf-fa-minus
            },
            // Decision 39.
            Self::Unicode => match state {
                S::Blocked => "?",
                S::Done => "✓",
                S::Working => "◔",
                S::Idle => "○",
                S::Error => "✗",
                S::Quiet => "·",
            },
            Self::Ascii => match state {
                S::Blocked => "?",
                S::Done => "+",
                S::Working => "~",
                S::Idle => "o",
                S::Error => "x",
                S::Quiet => ".",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_kind_and_state_has_a_distinct_glyph_in_every_set() {
        for set in IconSet::ALL {
            let kinds: HashSet<_> = EntityKind::ALL.iter().map(|k| set.kind(*k)).collect();
            assert_eq!(
                kinds.len(),
                EntityKind::ALL.len(),
                "{set:?} kind glyphs collide"
            );
            let states: HashSet<_> = State::ALL.iter().map(|s| set.state(*s)).collect();
            assert_eq!(
                states.len(),
                State::ALL.len(),
                "{set:?} state glyphs collide"
            );
            assert!(kinds.iter().chain(&states).all(|g| !g.is_empty()));
        }
    }

    #[test]
    fn ascii_set_is_ascii() {
        for k in EntityKind::ALL {
            assert!(IconSet::Ascii.kind(k).is_ascii());
        }
        for s in State::ALL {
            assert!(IconSet::Ascii.state(s).is_ascii());
        }
    }

    #[test]
    fn unicode_states_match_decision_39() {
        let got: Vec<_> = State::ALL
            .iter()
            .map(|s| IconSet::Unicode.state(*s))
            .collect();
        assert_eq!(got, ["?", "✓", "◔", "○", "✗", "·"]);
    }

    #[test]
    fn every_glyph_is_one_char_wide_in_chars() {
        for set in IconSet::ALL {
            for k in EntityKind::ALL {
                assert_eq!(set.kind(k).chars().count(), 1, "{set:?} {k:?}");
            }
            for s in State::ALL {
                assert_eq!(set.state(s).chars().count(), 1, "{set:?} {s:?}");
            }
        }
    }
}
