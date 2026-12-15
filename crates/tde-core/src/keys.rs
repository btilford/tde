//! Key and mouse settings in the config file (decisions 20, 23, 27 and 37).
//!
//! The config holds key specs as text. `tde-tui` parses them into a keymap, so a bad
//! spec is reported when a surface or `tde keys` loads the config. tde reads the
//! multiplexer bind files named here and never writes them: `tde keys export`
//! prints the lines for dotfiles to hold.
//!
//! [`Key`] and [`parse_keys`] are the one key-spec grammar: `tde-tui` builds its
//! keymaps from them, and the config checks a key it holds itself (an action's
//! `key`) with them, so a bad one is an error with its line and column.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The keymap a surface starts from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum KeyPreset {
    /// vi keys (decision 20): opens in search, `Esc` for normal mode, `j`/`k`/`gg`/`G`,
    /// `]`/`[` for modes, `v` and `space` to select, letter actions, and the actions menu on
    /// `a` (normal) or `Tab` (insert). Binds none of `C-h/j/k/l` (decision 57).
    #[default]
    Vi,
    /// The vi keys plus fzf's: `Tab`/`S-Tab` toggle the selection (so insert mode has no actions key), `C-a` All,
    /// `C-s` Sessions, `C-g` Agents, `C-x` Projects, `C-o` Bookmarks, `C-r` History, `C-]` cycle.
    Fzf,
}

/// `keys:` in the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct KeysConfig {
    /// The keymap to start from: `vi` (the default) or `fzf`.
    pub preset: KeyPreset,
    /// The multiplexer prefix, which tde never binds (decision 20). Write it as tde
    /// writes keys: `C-b`, `C-a`, `M-space`.
    pub prefix: String,
    /// Normal-mode keys added over the preset: a key spec to an action name, for
    /// example `x: tde:kill` or `"d d": tde:kill`. `none` unbinds the key. Run
    /// `tde keys` for the action names. One key to one of your actions by its bare
    /// name (`G: lazygit`) runs it on the cursor's row.
    pub normal: BTreeMap<String, String>,
    /// Insert-mode (search) keys added over the preset, in the same form. Plain
    /// characters are always typed into the query in insert mode.
    pub insert: BTreeMap<String, String>,
    /// History's keys added over the preset, in the same form: `h`, `l`, `g`, `s`,
    /// `d`, `F`, `X` and the rest. Normal-mode keys History does not bind still work
    /// there.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub history: BTreeMap<String, String>,
    /// Keys after the prefix that open the portal, for `tde keys export`
    /// (decision 27). Default `C-s`. `S`, `A`, `B` and `H` open the built-in sessions,
    /// agents, bookmarks and history views (`views:`).
    pub launch: Vec<String>,
    /// Keys after the prefix that start a jump to a bookmark: the prefix, one of
    /// these, then a mark letter, for `tde keys export` (decision 33). Default `'`;
    /// empty prints no jump lines.
    pub jump: Vec<String>,
    /// The nav's keys added over its defaults: one key to a `nav:` action, for
    /// example `n: nav:toggle`, or `none` to unbind it. Run `tde keys` for the names.
    /// One of your actions by its bare name (`G: lazygit`) runs it on the row.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub nav: BTreeMap<String, String>,
    /// The context sidebar's keys for your actions: one key to an action's name
    /// (`G: lazygit`), run on the pane the sidebar shows. It replaces the sidebar's
    /// own key there.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
    /// Keys after `prefix a x` that run one of your actions on the pane you are in,
    /// for `tde keys export`: one key to an action's name (`g: lazygit`), as an
    /// action's own `key` does.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub global: BTreeMap<String, String>,
    /// Keys with no prefix (the multiplexer's root table) that run one of your
    /// actions on the pane you are in, for `tde keys export`: `M-g: lazygit`. They
    /// reach no program in the pane any more; `tde keys --check` lists the root
    /// keys they take.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub root: BTreeMap<String, String>,
    /// Keys after the prefix that show or hide the nav, for `tde keys export`
    /// (decision 42). Default `a n`: the prefix, then `a`, then `n`. One or two keys;
    /// empty prints no nav lines.
    pub nav_toggle: Vec<String>,
    /// Keys after the prefix that open the portal on the first item that needs you
    /// (`tde portal --attention`), for `tde keys export`. Default `a a`: the prefix,
    /// `a`, `a`, sharing the `a` table with `nav_toggle`. `]a` and `[a` then step
    /// through the rest. One or two keys; empty prints no lines.
    pub attention: Vec<String>,
    /// Keys after the prefix that open the dashboard (`tde dash`) in a float, for
    /// `tde keys export`. Default `a d`: the prefix, `a`, `d`, sharing the `a` table
    /// with `nav_toggle` and `attention`. One or two keys; empty prints no lines.
    pub dash: Vec<String>,
    /// Keys after the prefix that show or hide the context sidebar
    /// (`tde context --toggle`), for `tde keys export`. Default `a c`: the prefix,
    /// `a`, `c`, sharing the `a` table with `nav_toggle`. One or two keys; empty
    /// prints no lines.
    pub context_toggle: Vec<String>,
    /// `tde observe`'s keys added over its defaults: one key to an `observe:`
    /// action, for example `o: observe:open`, or `none` to unbind it. Run `tde keys`
    /// for the names. The search line and the edited command keep their keys.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub observe: BTreeMap<String, String>,
    /// Rex's `keys.lua`, for `tde keys --check`. Relative to the config file's
    /// directory; `~` is the home directory. Read only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex: Option<String>,
    /// tmux's `.tmux.conf`, for `tde keys --check`. Same rules as `rex`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmux: Option<String>,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            preset: KeyPreset::Vi,
            prefix: "C-b".to_owned(),
            normal: BTreeMap::new(),
            insert: BTreeMap::new(),
            history: BTreeMap::new(),
            launch: vec!["C-s".to_owned()],
            jump: vec!["'".to_owned()],
            nav: BTreeMap::new(),
            context: BTreeMap::new(),
            global: BTreeMap::new(),
            root: BTreeMap::new(),
            nav_toggle: vec!["a n".to_owned()],
            attention: vec!["a a".to_owned()],
            dash: vec!["a d".to_owned()],
            context_toggle: vec!["a c".to_owned()],
            observe: BTreeMap::new(),
            rex: None,
            tmux: None,
        }
    }
}

/// `mouse:` in the config file: mouse and touch support, on by default (decision 37).
/// The keyboard always works; this only stops tde capturing the mouse, so the
/// terminal keeps plain text selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Mouse(pub bool);

impl Default for Mouse {
    fn default() -> Self {
        Self(true)
    }
}

impl Mouse {
    /// Whether tde captures mouse events.
    pub const fn on(self) -> bool {
        self.0
    }
}

/// A key, already decoded from the terminal, so the portal never sees crossterm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A printable character. Space is `Char(' ')`.
    Char(char),
    /// Control plus a character, lowercase: `C-k` is `Ctrl('k')`.
    Ctrl(char),
    /// Alt (meta) plus a character.
    Alt(char),
    /// Escape.
    Esc,
    /// Enter.
    Enter,
    /// Tab.
    Tab,
    /// Shift-Tab.
    BackTab,
    /// Backspace.
    Backspace,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Home.
    Home,
    /// End.
    End,
    /// A function key, `F(1)` to `F(12)`.
    F(u8),
    /// Anything else. Never bound.
    Other,
}

const NAMED: &[(&str, Key)] = &[
    ("esc", Key::Esc),
    ("escape", Key::Esc),
    ("enter", Key::Enter),
    ("ret", Key::Enter),
    ("tab", Key::Tab),
    ("s-tab", Key::BackTab),
    ("btab", Key::BackTab),
    ("space", Key::Char(' ')),
    ("spc", Key::Char(' ')),
    ("bs", Key::Backspace),
    ("backspace", Key::Backspace),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("pgup", Key::PageUp),
    ("pageup", Key::PageUp),
    ("pgdn", Key::PageDown),
    ("pagedown", Key::PageDown),
    ("home", Key::Home),
    ("end", Key::End),
];

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Char(' ') => f.write_str("space"),
            Self::Char(c) => write!(f, "{c}"),
            Self::Ctrl(' ') => f.write_str("C-space"),
            Self::Ctrl(c) => write!(f, "C-{c}"),
            Self::Alt(' ') => f.write_str("M-space"),
            Self::Alt(c) => write!(f, "M-{c}"),
            Self::Esc => f.write_str("esc"),
            Self::Enter => f.write_str("enter"),
            Self::Tab => f.write_str("tab"),
            Self::BackTab => f.write_str("S-tab"),
            Self::Backspace => f.write_str("bs"),
            Self::Up => f.write_str("up"),
            Self::Down => f.write_str("down"),
            Self::Left => f.write_str("left"),
            Self::Right => f.write_str("right"),
            Self::PageUp => f.write_str("pgup"),
            Self::PageDown => f.write_str("pgdn"),
            Self::Home => f.write_str("home"),
            Self::End => f.write_str("end"),
            Self::F(n) => write!(f, "f{n}"),
            Self::Other => f.write_str("?"),
        }
    }
}

/// A key spec that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeySpecError {
    /// The spec is empty.
    #[error("empty key")]
    Empty,
    /// A token is not a key.
    #[error("{0:?} is not a key")]
    Bad(String),
}

fn modified(rest: &str, wrap: fn(char) -> Key) -> Option<Key> {
    if rest.eq_ignore_ascii_case("space") {
        return Some(wrap(' '));
    }
    // C-_ and C-/ are one byte (0x1f) on a terminal: one key, named `C-/`.
    if rest == "_" && wrap('_') == Key::Ctrl('_') {
        return Some(Key::Ctrl('/'));
    }
    let mut cs = rest.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) => Some(wrap(c.to_ascii_lowercase())),
        _ => None,
    }
}

fn token(t: &str) -> Result<Vec<Key>, KeySpecError> {
    let lower = t.to_ascii_lowercase();
    if let Some((_, k)) = NAMED.iter().find(|(n, _)| *n == lower) {
        return Ok(vec![*k]);
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=12).contains(&n)
    {
        return Ok(vec![Key::F(n)]);
    }
    if t.chars().count() > 2 {
        if let Some(rest) = t.strip_prefix("C-") {
            return modified(rest, Key::Ctrl)
                .map(|k| vec![k])
                .ok_or_else(|| KeySpecError::Bad(t.into()));
        }
        if let Some(rest) = t.strip_prefix("M-") {
            return modified(rest, Key::Alt)
                .map(|k| vec![k])
                .ok_or_else(|| KeySpecError::Bad(t.into()));
        }
    }
    let keys: Vec<Key> = t.chars().map(Key::Char).collect();
    if keys.is_empty() || t.chars().any(char::is_control) {
        return Err(KeySpecError::Bad(t.into()));
    }
    Ok(keys)
}

/// Parse a key spec into the sequence it stands for.
pub fn parse_keys(spec: &str) -> Result<Vec<Key>, KeySpecError> {
    let mut out = Vec::new();
    for t in spec.split_whitespace() {
        out.extend(token(t)?);
    }
    if out.is_empty() {
        return Err(KeySpecError::Empty);
    }
    Ok(out)
}

/// A key sequence as the config writes it: `g g`, `C-k`, `m`.
pub fn format_keys(keys: &[Key]) -> String {
    keys.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}
