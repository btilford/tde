//! Key and mouse settings in the config file (decisions 20, 23, 27 and 37).
//!
//! The config holds key specs as text. `tde-tui` parses them into a keymap, so a bad
//! spec is reported when a surface or `tde keys` loads the config. tde reads the
//! multiplexer bind files named here and never writes them: `tde keys export`
//! prints the lines for dotfiles to hold.

use std::collections::BTreeMap;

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
    /// `tde keys` for the action names.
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
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub nav: BTreeMap<String, String>,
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
