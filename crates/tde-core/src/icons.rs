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

    /// The glyph for a shell, by its program name (`fish`, `zsh`, `-zsh` for a login
    /// shell). Only the Nerd set has one per shell; the plain sets draw a pane as
    /// any pane and let the name say which shell. `None` for a program that is not a
    /// shell tde knows.
    pub fn shell(self, name: &str) -> Option<&'static str> {
        if self != Self::Nerd {
            return None;
        }
        Some(match name.trim_start_matches('-') {
            "fish" => "\u{f023a}",                                       // nf-md-fish
            "zsh" => "\u{e6b9}",                                         // nf-custom-zsh
            "bash" => "\u{ebca}",                                        // nf-cod-terminal_bash
            "pwsh" | "powershell" => "\u{ebc7}", // nf-cod-terminal_powershell
            "sh" | "dash" | "ksh" | "tcsh" | "csh" | "nu" => "\u{f489}", // nf-oct-terminal
            _ => return None,
        })
    }

    /// The glyph for a host's operating system (`macos`, `linux`, `windows`,
    /// `freebsd`, as [`std::env::consts::OS`] names them), and on Linux its
    /// distribution (`/etc/os-release`'s `ID`) where the set has one, else Tux.
    /// Only the Nerd set draws one; `None` in the plain sets and for an OS tde does
    /// not know, which keep the header as it was.
    pub fn os(self, os: &str, distro: Option<&str>) -> Option<&'static str> {
        if self != Self::Nerd {
            return None;
        }
        Some(match os {
            "macos" => "\u{f179}",   // nf-fa-apple
            "windows" => "\u{f17a}", // nf-fa-windows
            "freebsd" => "\u{f30c}", // nf-linux-freebsd
            "linux" => match distro.unwrap_or_default() {
                "arch" => "\u{f303}",        // nf-linux-archlinux
                "cachyos" => "\u{f385}",     // nf-linux-cachyos
                "manjaro" => "\u{f312}",     // nf-linux-manjaro
                "endeavouros" => "\u{f322}", // nf-linux-endeavour
                "ubuntu" => "\u{f31b}",      // nf-linux-ubuntu
                "debian" => "\u{f306}",      // nf-linux-debian
                "fedora" => "\u{f30a}",      // nf-linux-fedora
                "nixos" => "\u{f313}",       // nf-linux-nixos
                "alpine" => "\u{f300}",      // nf-linux-alpine
                _ => "\u{f17c}",             // nf-fa-linux
            },
            _ => return None,
        })
    }

    /// The glyph of a pinned History row.
    pub const fn pin(self) -> &'static str {
        match self {
            Self::Nerd => "\u{f08d}", // nf-fa-thumb_tack
            Self::Unicode => "▲",
            Self::Ascii => "^",
        }
    }

    /// The glyph of a hidden History row, shown in the hidden view.
    pub const fn hidden(self) -> &'static str {
        match self {
            Self::Nerd => "\u{f070}", // nf-fa-eye_slash
            Self::Unicode => "⊘",
            Self::Ascii => "-",
        }
    }

    /// The dashboard's agent mark beside an agent's state (story
    /// tde-dashboard-overview): `λ` in the plain set, as the boards draw it. The
    /// Nerd and ASCII marks are [`IconSet::kind`]'s for an agent. Only the dashboard
    /// uses it; the other surfaces keep `kind`'s `◆`.
    pub const fn agent(self) -> &'static str {
        match self {
            Self::Unicode => "λ",
            other => other.kind(EntityKind::Agent),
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
                S::Stalled => "\u{f252}", // nf-fa-hourglass_half
                S::Idle => "\u{f10c}",    // nf-fa-circle_o
                S::Error => "\u{f00d}",   // nf-fa-times
                S::Quiet => "\u{f068}",   // nf-fa-minus
            },
            // Decision 39.
            Self::Unicode => match state {
                S::Blocked => "?",
                S::Done => "✓",
                S::Working => "◔",
                S::Stalled => "◑",
                S::Idle => "○",
                S::Error => "✗",
                S::Quiet => "·",
            },
            Self::Ascii => match state {
                S::Blocked => "?",
                S::Done => "+",
                S::Working => "~",
                S::Stalled => "z",
                S::Idle => "o",
                S::Error => "x",
                S::Quiet => ".",
            },
        }
    }
}

/// The `icons` key: the glyph set, and how agent types are drawn.
///
/// Written either as the set alone (`icons: nerd`) or as a map
/// (`icons: {set: nerd, agents: auto}`). The short form is printed back whenever
/// `agents` is at its default, so a config that never names it reads the same.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Icons {
    /// The glyph set for entity kinds and states.
    pub set: IconSet,
    /// How the agent type is drawn in rows: its logo, or a short text label.
    pub agents: AgentIconMode,
}

impl PartialEq<IconSet> for Icons {
    fn eq(&self, other: &IconSet) -> bool {
        self.set == *other
    }
}

/// The map form of [`Icons`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct IconsMap {
    /// Glyph set for entity kinds and states: `nerd` (default), `unicode` or `ascii`.
    set: IconSet,
    /// Agent logos: `auto` (default) draws each agent's logo with kitty graphics when
    /// the terminal answers for them, `image` always tries, `text` never does.
    agents: AgentIconMode,
}

impl Serialize for Icons {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.agents == AgentIconMode::default() {
            self.set.serialize(serializer)
        } else {
            IconsMap {
                set: self.set,
                agents: self.agents,
            }
            .serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for Icons {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Icons;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("`nerd`, `unicode`, `ascii`, or a map with `set` and `agents`")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Icons, E> {
                let set = IconSet::deserialize(serde::de::value::StrDeserializer::<E>::new(v))?;
                Ok(Icons {
                    set,
                    agents: AgentIconMode::default(),
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Icons, A::Error> {
                let m = IconsMap::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(Icons {
                    set: m.set,
                    agents: m.agents,
                })
            }
        }
        deserializer.deserialize_any(V)
    }
}

impl JsonSchema for Icons {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Icons".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let set = generator.subschema_for::<IconSet>();
        let map = generator.subschema_for::<IconsMap>();
        schemars::json_schema!({
            "description": "The glyph set alone (`nerd`, `unicode`, `ascii`), or a map: `set`, and `agents` (`auto`, `image` or `text`) for agent logos.",
            "anyOf": [set, map]
        })
    }
}

/// How agent types are drawn: `icons.agents`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgentIconMode {
    /// Draw logos when the terminal answers a kitty graphics query, else text.
    #[default]
    Auto,
    /// Draw logos without asking the terminal (where one is found).
    Image,
    /// Always the short text label.
    Text,
}

impl AgentIconMode {
    /// The config spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Image => "image",
            Self::Text => "text",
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
    fn the_dashboards_agent_mark_is_lambda_in_the_plain_set_and_stands_apart() {
        assert_eq!(IconSet::Unicode.agent(), "λ");
        assert_eq!(IconSet::Nerd.agent(), IconSet::Nerd.kind(EntityKind::Agent));
        assert!(IconSet::Ascii.agent().is_ascii());
        // The other surfaces keep the kind glyph.
        assert_eq!(IconSet::Unicode.kind(EntityKind::Agent), "◆");
        for set in IconSet::ALL {
            assert!(
                State::ALL.iter().all(|s| set.state(*s) != set.agent()),
                "{set:?}: the agent mark reads as a state"
            );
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
        assert_eq!(got, ["?", "✓", "◔", "◑", "○", "✗", "·"]);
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
