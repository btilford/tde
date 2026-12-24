//! Glyphs for each entity kind and state (principle 9, decision 39).
//!
//! Three sets: Nerd Font glyphs by default, then plain Unicode, then ASCII for terminals
//! and fonts that have neither. The state glyphs of the `unicode` set are the ones
//! decision 39 fixes; the other sets keep each state distinct by shape.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::kind::{EntityKind, State};
use crate::theme::{Color, ColorDepth, Rgb};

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
                K::WorkItem => "▤",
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

    /// The glyph for an agent tde knows (`claude`, `pi`, `opencode`, `hermes`), so
    /// its program shows without color even where a row names it by its session's
    /// name. Plain sets use a letter or a symbol; `None` for any other program,
    /// which is drawn as an agent.
    pub fn agent_program(self, program: &str) -> Option<&'static str> {
        Some(match (self, program) {
            (Self::Nerd, "claude") => "\u{f069}",    // nf-fa-asterisk
            (Self::Nerd, "pi") => "\u{f03ff}",       // nf-md-pi
            (Self::Nerd, "opencode") => "\u{f0169}", // nf-md-code_braces
            (Self::Nerd, "hermes") => "\u{f06d3}",   // nf-md-feather
            // U+2731, not U+2733, which some fonts draw two cells wide as an emoji.
            (Self::Unicode, "claude") => "✱",
            (Self::Unicode, "pi") => "π",
            (Self::Unicode, "opencode") => "{",
            (Self::Unicode, "hermes") => "☿",
            // Letters no kind or state glyph uses, in either case: cLaude, π's
            // shape, coDe, herMes.
            (Self::Ascii, "claude") => "L",
            (Self::Ascii, "pi") => "T",
            (Self::Ascii, "opencode") => "D",
            (Self::Ascii, "hermes") => "M",
            _ => return None,
        })
    }

    /// The glyph for a state.
    pub const fn state(self, state: State) -> &'static str {
        use State as S;
        match self {
            Self::Nerd => match state {
                S::Blocked => "\u{f256}", // nf-fa-hand_paper_o (decision 47)
                S::Done => "\u{f00c}",    // nf-fa-check
                S::Working => "\u{f110}", // nf-fa-spinner
                S::Silent => "\u{f252}",  // nf-fa-hourglass_half
                S::Idle => "\u{f10c}",    // nf-fa-circle_o
                S::Error => "\u{f00d}",   // nf-fa-times
                S::Quiet => "\u{f068}",   // nf-fa-minus
            },
            // Decision 39.
            Self::Unicode => match state {
                S::Blocked => "?",
                S::Done => "✓",
                S::Working => "◔",
                S::Silent => "◌", // the working spinner gone faint
                S::Idle => "○",
                S::Error => "✗",
                S::Quiet => "·",
            },
            Self::Ascii => match state {
                S::Blocked => "?",
                S::Done => "+",
                S::Working => "~",
                S::Silent => ":",
                S::Idle => "o",
                S::Error => "x",
                S::Quiet => ".",
            },
        }
    }
}

/// A glyph and a color for one kind of row or one program (`icons.kinds.<kind>`,
/// `icons.programs.<name>`). Either may be left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct IconStyle {
    /// One cell, drawn instead of the set's glyph: a Nerd Font icon, a symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    /// Its color: an ANSI name (`blue`), `color0` to `color255`, or a quoted
    /// `"#rrggbb"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

/// A state's glyph (`icons.states.<state>`). States keep their `status.*` theme
/// colors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct StateGlyph {
    /// One cell, drawn instead of the set's glyph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
}

/// What the config changes of the set's glyphs, and the colors it gives them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
    /// By kind of row: `host`, `root`, `project`, `worktree`, `work_item`,
    /// `session`, `window`, `pane`, `agent`, `conversation`, `bookmark`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<EntityKind, IconStyle>,
    /// By program, an agent's (`claude`) or what a pane runs (`nvim`): its glyph
    /// and color, over its kind's, and the label an agent's logo slot shows when no
    /// logo is drawn. Claude's color is its brand's, `"#d97757"`, unless set here.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub programs: BTreeMap<String, IconStyle>,
    /// By state: `blocked`, `done`, `working`, `silent`, `idle`, `error`,
    /// `quiet`. Glyph only.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<State, StateGlyph>,
}

impl Overrides {
    /// No overrides: the set as it is.
    pub const NONE: Self = Self {
        kinds: BTreeMap::new(),
        programs: BTreeMap::new(),
        states: BTreeMap::new(),
    };

    fn is_empty(&self) -> bool {
        self.kinds.is_empty() && self.programs.is_empty() && self.states.is_empty()
    }

    /// Every glyph is one cell wide, so no column shifts; a program's name is not
    /// blank. The error names the key.
    ///
    /// # Errors
    /// The first glyph that is empty or wider than one cell.
    pub fn validate(&self) -> Result<(), String> {
        let check = |key: String, g: &Option<String>| -> Result<(), String> {
            let Some(g) = g else { return Ok(()) };
            let w = unicode_width::UnicodeWidthStr::width(g.as_str());
            if g.chars().count() == 1 && w <= 1 && !g.chars().any(char::is_control) {
                Ok(())
            } else {
                Err(format!(
                    "icons.{key}.glyph: {g:?} is {w} cells wide; a glyph is one character, one cell"
                ))
            }
        };
        for (k, s) in &self.kinds {
            check(format!("kinds.{}", k.name()), &s.glyph)?;
        }
        for (p, s) in &self.programs {
            if p.trim().is_empty() {
                return Err("icons.programs: a program's name is empty".to_owned());
            }
            check(format!("programs.{p}"), &s.glyph)?;
        }
        for (st, s) in &self.states {
            check(format!("states.{}", st.name()), &s.glyph)?;
        }
        Ok(())
    }
}

/// The brand color of an agent tde knows, when the config gives it none.
fn brand(program: &str) -> Option<Color> {
    match program {
        // Anthropic's clay.
        "claude" => Some(Color::Rgb(Rgb(0xd9, 0x77, 0x57))),
        _ => None,
    }
}

/// The glyphs to draw with: a set and what the config changes of it. Copy, so a
/// surface passes it around as it did the set: the overrides are read once per
/// process and kept for its life ([`Icons::glyphs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    set: IconSet,
    over: &'static Overrides,
    depth: ColorDepth,
}

/// What a set with no overrides points at.
static NO_OVERRIDES: Overrides = Overrides::NONE;

impl From<IconSet> for Glyphs {
    fn from(set: IconSet) -> Self {
        Self {
            set,
            over: &NO_OVERRIDES,
            depth: ColorDepth::TrueColor,
        }
    }
}

impl PartialEq<IconSet> for Glyphs {
    fn eq(&self, other: &IconSet) -> bool {
        self.set == *other
    }
}

impl Default for Glyphs {
    fn default() -> Self {
        IconSet::default().into()
    }
}

impl Glyphs {
    /// `set` with `over`. Kept for the life of the process: a surface makes these
    /// once, from its config.
    pub fn new(set: IconSet, over: &Overrides) -> Self {
        if over.is_empty() {
            return set.into();
        }
        Self {
            set,
            over: Box::leak(Box::new(over.clone())),
            depth: ColorDepth::TrueColor,
        }
    }

    /// The glyphs as a terminal of `depth` draws their colors: an RGB color (the
    /// config's, or Claude's brand color) is the nearest 256-color slot at
    /// [`ColorDepth::Indexed256`], as [`crate::Theme::for_depth`] does the theme's.
    #[must_use]
    pub fn for_depth(self, depth: ColorDepth) -> Self {
        Self { depth, ..self }
    }

    /// The set underneath.
    pub const fn set(self) -> IconSet {
        self.set
    }

    /// The glyph for an entity kind: the config's, else the set's.
    pub fn kind(self, kind: EntityKind) -> &'static str {
        self.over
            .kinds
            .get(&kind)
            .and_then(|s| s.glyph.as_deref())
            .unwrap_or_else(|| self.set.kind(kind))
    }

    /// A kind's color, when the config gives one.
    pub fn kind_color(self, kind: EntityKind) -> Option<Color> {
        self.over
            .kinds
            .get(&kind)
            .and_then(|s| s.color)
            .map(|c| c.for_depth(self.depth))
    }

    /// The glyph for a state: the config's, else the set's.
    pub fn state(self, state: State) -> &'static str {
        self.over
            .states
            .get(&state)
            .and_then(|s| s.glyph.as_deref())
            .unwrap_or_else(|| self.set.state(state))
    }

    /// The dashboard's agent mark ([`IconSet::agent`]), or the agent kind's glyph
    /// when the config gives one.
    pub fn agent(self) -> &'static str {
        self.over
            .kinds
            .get(&EntityKind::Agent)
            .and_then(|s| s.glyph.as_deref())
            .unwrap_or_else(|| self.set.agent())
    }

    /// A pinned History row's glyph.
    pub const fn pin(self) -> &'static str {
        self.set.pin()
    }

    /// A shell's glyph ([`IconSet::shell`]): the config's for that program, else
    /// the set's.
    pub fn shell(self, name: &str) -> Option<&'static str> {
        self.program(name).or_else(|| self.set.shell(name))
    }

    /// A host's OS glyph ([`IconSet::os`]).
    pub fn os(self, os: &str, distro: Option<&str>) -> Option<&'static str> {
        self.set.os(os, distro)
    }

    /// A hidden History row's glyph.
    pub const fn hidden(self) -> &'static str {
        self.set.hidden()
    }

    /// A program's glyph, when the config gives one.
    pub fn program(self, program: &str) -> Option<&'static str> {
        self.over
            .programs
            .get(program)
            .and_then(|s| s.glyph.as_deref())
    }

    /// A program's color the config gives it, never its brand's: for text, which the
    /// brand color does not draw (only the glyph).
    pub fn configured_program_color(self, program: &str) -> Option<Color> {
        self.over
            .programs
            .get(program)
            .and_then(|s| s.color)
            .map(|c| c.for_depth(self.depth))
    }

    /// A program's color: the config's, else its brand's for an agent tde knows.
    pub fn program_color(self, program: &str) -> Option<Color> {
        self.over
            .programs
            .get(program)
            .and_then(|s| s.color)
            .or_else(|| brand(program))
            .map(|c| c.for_depth(self.depth))
    }

    /// [`Glyphs::agent_mark`] for a row that may name the agent by its session's
    /// name rather than its program (the nav's): the glyph is what still says the
    /// program, color or none. The config's for its program, else the config's for
    /// agents, else the set's for its program ([`IconSet::agent_program`]), else
    /// the set's for agents.
    pub fn named_agent_mark(self, program: &str) -> (&'static str, Option<Color>) {
        let (glyph, color) = self.agent_mark(program);
        let configured = self.program(program).is_some()
            || self
                .over
                .kinds
                .get(&EntityKind::Agent)
                .is_some_and(|s| s.glyph.is_some());
        match self.set.agent_program(program) {
            Some(g) if !configured => (g, color),
            _ => (glyph, color),
        }
    }

    /// The glyph and color an agent's row shows: its program's, else the agent
    /// kind's.
    pub fn agent_mark(self, program: &str) -> (&'static str, Option<Color>) {
        (
            self.program(program)
                .unwrap_or_else(|| self.kind(EntityKind::Agent)),
            self.program_color(program)
                .or_else(|| self.kind_color(EntityKind::Agent)),
        )
    }
}

/// The `icons` key: the glyph set, how agent types are drawn, and the config's
/// own glyphs and colors.
///
/// Written either as the set alone (`icons: nerd`) or as a map
/// (`icons: {set: nerd, agents: auto, kinds: …}`). The short form is printed back
/// whenever nothing but the set is given, so a config that never names the rest
/// reads the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Icons {
    /// The glyph set for entity kinds and states.
    pub set: IconSet,
    /// How the agent type is drawn in rows: its logo, or a short text label.
    pub agents: AgentIconMode,
    /// Glyphs and colors the config gives kinds, programs and states.
    pub overrides: Overrides,
}

impl Icons {
    /// Every color icons are drawn in that the config or a brand chose, by name
    /// (`icons.kinds.project`, `icons.programs.claude`), for `tde theme --check` to
    /// hold against the state colors. A set's own glyphs are drawn in the theme and
    /// are not listed.
    pub fn colors(&self) -> Vec<(String, Color)> {
        let mut out: Vec<(String, Color)> = self
            .overrides
            .kinds
            .iter()
            .filter_map(|(k, s)| Some((format!("icons.kinds.{}", k.name()), s.color?)))
            .collect();
        out.extend(
            self.overrides
                .programs
                .iter()
                .filter_map(|(p, s)| Some((format!("icons.programs.{p}"), s.color?))),
        );
        if !self
            .overrides
            .programs
            .get("claude")
            .is_some_and(|s| s.color.is_some())
            && let Some(c) = brand("claude")
        {
            out.push(("icons.programs.claude (brand)".to_owned(), c));
        }
        out
    }

    /// The glyphs to draw with: the set, and these overrides.
    pub fn glyphs(&self) -> Glyphs {
        Glyphs::new(self.set, &self.overrides)
    }
}

impl PartialEq<IconSet> for Icons {
    fn eq(&self, other: &IconSet) -> bool {
        self.set == *other
    }
}

/// The map form of [`Icons`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct IconsMap {
    /// Glyph set for entity kinds and states: `nerd` (default), `unicode` or `ascii`.
    set: IconSet,
    /// Agent logos: `auto` (default) draws each agent's logo with kitty graphics when
    /// the terminal answers for them, `image` always tries, `text` never does.
    agents: AgentIconMode,
    /// Glyphs and colors by kind of row: `host`, `root`, `project`, `worktree`,
    /// `work_item`, `session`, `window`, `pane`, `agent`, `conversation`,
    /// `bookmark`. For example `project: {glyph: "", color: blue}`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    kinds: BTreeMap<EntityKind, IconStyle>,
    /// Glyphs and colors by program, an agent's (`claude`) or what a pane runs
    /// (`nvim`), over its kind's; also the label an agent's logo slot shows when no
    /// logo is drawn. Claude's color is its brand's, `"#d97757"`, unless set here.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    programs: BTreeMap<String, IconStyle>,
    /// Glyphs by state: `blocked`, `done`, `working`, `silent`, `idle`, `error`,
    /// `quiet`. States keep their `status.*` theme colors.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    states: BTreeMap<State, StateGlyph>,
}

impl Serialize for Icons {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.agents == AgentIconMode::default() && self.overrides.is_empty() {
            self.set.serialize(serializer)
        } else {
            IconsMap {
                set: self.set,
                agents: self.agents,
                kinds: self.overrides.kinds.clone(),
                programs: self.overrides.programs.clone(),
                states: self.overrides.states.clone(),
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
                    ..Icons::default()
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Icons, A::Error> {
                let m = IconsMap::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(Icons {
                    set: m.set,
                    agents: m.agents,
                    overrides: Overrides {
                        kinds: m.kinds,
                        programs: m.programs,
                        states: m.states,
                    },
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
    /// Draw logos when the terminal answers a kitty graphics query (inside tmux, when
    /// passthrough is on and the client terminal is one known to draw them), else text.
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

    fn parse(yaml: &str) -> Icons {
        serde_saphyr::from_str(yaml).expect("icons")
    }

    #[test]
    fn overrides_parse_and_win_over_the_set() {
        let icons = parse(
            "set: unicode\n\
             kinds:\n  project: {glyph: P, color: blue}\n  agent: {color: \"#112233\"}\n\
             programs:\n  nvim: {glyph: N, color: green}\n  claude: {glyph: C}\n\
             states:\n  blocked: {glyph: \"!\"}\n",
        );
        assert!(icons.overrides.validate().is_ok());
        let g = icons.glyphs();
        assert_eq!(g.kind(EntityKind::Project), "P");
        assert_eq!(
            g.kind(EntityKind::Host),
            IconSet::Unicode.kind(EntityKind::Host)
        );
        assert_eq!(g.kind_color(EntityKind::Project), Some(Color::Ansi(4)));
        assert_eq!(g.state(State::Blocked), "!");
        assert_eq!(g.state(State::Done), "✓");
        assert_eq!(g.program("nvim"), Some("N"));
        assert_eq!(g.program("zsh"), None);
        // An agent: its program's glyph, its brand color when the config gives none.
        assert_eq!(
            g.agent_mark("claude"),
            ("C", Some(Color::Rgb(Rgb(0xd9, 0x77, 0x57))))
        );
        // An agent with no program entry: the agent kind's.
        assert_eq!(
            g.agent_mark("pi"),
            (
                IconSet::Unicode.kind(EntityKind::Agent),
                Some(Color::Rgb(Rgb(0x11, 0x22, 0x33)))
            )
        );
        // Where a row may name it otherwise: the set's glyph for the program, with
        // the agent kind's color; a program tde does not know, the agent kind's.
        assert_eq!(
            g.named_agent_mark("pi"),
            ("π", Some(Color::Rgb(Rgb(0x11, 0x22, 0x33))))
        );
        assert_eq!(g.named_agent_mark("claude").0, "C", "the config's wins");
        assert_eq!(
            g.named_agent_mark("aider").0,
            IconSet::Unicode.kind(EntityKind::Agent)
        );
        // A glyph the config gives agents wins over the set's for a program.
        let g = parse("set: unicode\nkinds:\n  agent: {glyph: A}\n").glyphs();
        assert_eq!(g.named_agent_mark("pi").0, "A");
        // The config's color wins over the brand's.
        let g = parse("programs:\n  claude: {color: red}\n").glyphs();
        assert_eq!(g.program_color("claude"), Some(Color::Ansi(1)));
        // And with no config, the brand's alone, for Claude only.
        let plain = Glyphs::from(IconSet::Nerd);
        assert_eq!(
            plain.program_color("claude"),
            Some(Color::Rgb(Rgb(0xd9, 0x77, 0x57)))
        );
        assert_eq!(plain.program_color("opencode"), None);
        assert_eq!(
            plain.kind(EntityKind::Pane),
            IconSet::Nerd.kind(EntityKind::Pane)
        );
    }

    #[test]
    fn a_glyph_is_one_cell_and_the_error_names_its_key() {
        let err = |yaml: &str| parse(yaml).overrides.validate().expect_err("invalid");
        assert!(err("kinds:\n  project: {glyph: ab}\n").contains("icons.kinds.project.glyph"));
        assert!(err("programs:\n  nvim: {glyph: \"\"}\n").contains("icons.programs.nvim.glyph"));
        assert!(err("states:\n  done: {glyph: \"日\"}\n").contains("2 cells"));
        assert!(err("programs:\n  \" \": {glyph: x}\n").contains("empty"));
        // Unknown kinds, states and keys are refused by the schema.
        assert!(serde_saphyr::from_str::<Icons>("kinds:\n  folder: {glyph: x}\n").is_err());
        assert!(serde_saphyr::from_str::<Icons>("kinds:\n  project: {icon: x}\n").is_err());
    }

    #[test]
    fn icons_print_back_short_until_something_besides_the_set_is_given() {
        let short = parse("set: ascii\n");
        assert_eq!(serde_json::to_value(&short).expect("json"), "ascii");
        let long = parse("set: ascii\nprograms:\n  nvim: {glyph: N}\n");
        let v = serde_json::to_value(&long).expect("json");
        assert_eq!(v["programs"]["nvim"]["glyph"], "N");
        assert_eq!(parse(&serde_saphyr::to_string(&long).expect("yaml")), long);
    }

    #[test]
    fn rgb_glyph_colors_are_slots_at_256_and_kept_at_truecolor() {
        let g =
            parse("kinds:\n  project: {color: \"#d97757\"}\n  host: {color: color208}\n").glyphs();
        let clay = Color::Rgb(Rgb(0xd9, 0x77, 0x57));
        assert_eq!(g.kind_color(EntityKind::Project), Some(clay));
        let g256 = g.for_depth(ColorDepth::Indexed256);
        assert_eq!(
            g256.kind_color(EntityKind::Project),
            Some(Color::Indexed(173))
        );
        assert_eq!(g256.kind_color(EntityKind::Host), Some(Color::Indexed(208)));
        // Claude's brand color too.
        let plain = Glyphs::default();
        assert_eq!(plain.program_color("claude"), Some(clay));
        assert_eq!(
            plain
                .for_depth(ColorDepth::Indexed256)
                .program_color("claude"),
            Some(Color::Indexed(173))
        );
        assert_eq!(g.for_depth(ColorDepth::TrueColor), g);
    }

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

    /// Every kind's glyph takes one column in the plain sets: a wide one (the work item's
    /// `☰` was East Asian Wide) pushes the text after it a column out of line in a row
    /// and in the status bar, where the glyph leads the line. The work item's does not
    /// read as a menu button either.
    #[test]
    fn a_kind_glyph_is_one_column_wide_and_the_work_item_is_not_a_menu_button() {
        for set in [IconSet::Unicode, IconSet::Ascii] {
            for k in EntityKind::ALL {
                let g = set.kind(k);
                assert_eq!(
                    unicode_width::UnicodeWidthStr::width(g),
                    1,
                    "{set:?} {k:?} {g}"
                );
            }
        }
        assert_ne!(IconSet::Unicode.kind(EntityKind::WorkItem), "☰");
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
    fn blocked_is_a_question_mark_in_unicode_and_a_hand_in_nerd_font() {
        // Decision 47: `?` stays the key-menu key, so the Nerd Font default never
        // draws blocked as `?`; the plain sets keep it (a question for you).
        assert_eq!(IconSet::Unicode.state(State::Blocked), "?");
        assert_eq!(IconSet::Nerd.state(State::Blocked), "\u{f256}");
        assert_ne!(IconSet::Nerd.state(State::Blocked), "?");
    }

    /// The silent state is its own glyph in every set: never blocked's `?`, never an
    /// emoji hourglass (two cells), and one cell wide.
    #[test]
    fn silent_has_its_own_one_cell_glyph_in_every_set() {
        assert_eq!(IconSet::Nerd.state(State::Silent), "\u{f252}");
        assert_eq!(IconSet::Unicode.state(State::Silent), "◌");
        assert_eq!(IconSet::Ascii.state(State::Silent), ":");
        for set in IconSet::ALL {
            let g = set.state(State::Silent);
            assert_ne!(g, set.state(State::Blocked), "{set:?}");
            assert_ne!(g, "?", "{set:?}");
            assert!(!g.contains(['⌛', '⏳']), "{set:?}");
            for other in State::ALL.into_iter().filter(|s| *s != State::Silent) {
                assert_ne!(g, set.state(other), "{set:?} {other:?}");
            }
        }
    }

    #[test]
    fn unicode_states_match_decision_39() {
        let got: Vec<_> = State::ALL
            .iter()
            .map(|s| IconSet::Unicode.state(*s))
            .collect();
        assert_eq!(got, ["?", "✓", "◔", "◌", "○", "✗", "·"]);
    }

    /// Story tde-agent-session-name: once a row names an agent by its session's
    /// name, its glyph is what says the program, color or none: each agent tde
    /// knows has its own in every set, one cell wide, apart from the agent kind's.
    #[test]
    fn each_known_agent_has_its_own_one_cell_glyph_in_every_set() {
        let agents = ["claude", "pi", "opencode", "hermes"];
        for set in IconSet::ALL {
            let glyphs: Vec<&str> = agents
                .iter()
                .map(|a| {
                    set.agent_program(a)
                        .unwrap_or_else(|| panic!("{set:?} {a}"))
                })
                .collect();
            let mut unique = glyphs.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), agents.len(), "{set:?}: {glyphs:?}");
            // Nothing else in the set is drawn like it, in either case: `C` beside a
            // conversation's `C`, or `O` beside idle's `o`, would read as those.
            let others: Vec<String> = EntityKind::ALL
                .iter()
                .map(|k| set.kind(*k))
                .chain(State::ALL.iter().map(|s| set.state(*s)))
                .chain([set.agent(), set.pin(), set.hidden()])
                .map(str::to_lowercase)
                .collect();
            for g in &glyphs {
                assert_eq!(unicode_width::UnicodeWidthStr::width(*g), 1, "{set:?} {g}");
                assert!(
                    !others.contains(&g.to_lowercase()),
                    "{set:?}: {g} is also a kind's or a state's"
                );
                if set == IconSet::Ascii {
                    assert!(g.chars().all(|c| c.is_ascii_alphabetic()), "{g}");
                }
            }
            assert_eq!(set.agent_program("cargo"), None);
            assert_eq!(Glyphs::from(set).named_agent_mark("claude").0, glyphs[0]);
        }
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
