//! The keys tde binds inside its surfaces by default, as data: what a `bind:` on one
//! of your actions may take only with `override: true`. The config is checked
//! against these when it loads ([`super::bindings`]), so a config `tde run` accepts
//! is one every surface accepts. `tde-tui` builds the portal's keymap from
//! [`PORTAL_SHARED`] and [`PORTAL_NORMAL`]; its tests pin the nav's and the
//! sidebar's tables to these.

use crate::keys::{Key, KeysConfig, parse_keys};

use super::names_action;

/// The portal's keys in both insert and normal mode: a key spec (`g g` is a
/// sequence) and the `tde:` action it runs.
pub const PORTAL_SHARED: &[(&str, &str)] = &[
    ("C-c", "tde:close"),
    ("enter", "tde:switch"),
    ("down", "tde:down"),
    ("up", "tde:up"),
    ("pgdn", "tde:page-down"),
    ("pgup", "tde:page-up"),
    ("C-u", "tde:clear"),
    ("f1", "tde:keys"),
    ("C-/", "tde:preview"),
];

/// The portal's keys in normal mode (the vi and fzf presets alike: fzf adds keys in
/// insert mode only).
pub const PORTAL_NORMAL: &[(&str, &str)] = &[
    ("esc", "tde:back"),
    ("q", "tde:close"),
    ("a", "tde:actions"),
    ("j", "tde:down"),
    ("k", "tde:up"),
    ("g g", "tde:top"),
    ("home", "tde:top"),
    ("G", "tde:bottom"),
    ("end", "tde:bottom"),
    ("C-d", "tde:page-down"),
    // Tabs as in vim: `gt` and `gT`. `]` and `[` are only prefixes (`]a` the next
    // agent that needs you), as in the dashboard and the sidebar.
    ("g t", "tde:next-mode"),
    ("g T", "tde:prev-mode"),
    ("] a", "tde:attention-next"),
    ("[ a", "tde:attention-prev"),
    ("/", "tde:search"),
    ("i", "tde:search"),
    ("?", "tde:keys"),
    (":", "tde:command"),
    ("v", "tde:visual"),
    ("space", "tde:toggle"),
    ("x", "tde:kill"),
    ("X", "tde:kill-now"),
    // `r` replies wherever an agent's card is open; rename is `R` and the menu's
    // `r` (P14).
    ("R", "tde:rename"),
    ("b", "tde:bookmark"),
    ("e", "tde:edit"),
    ("y", "tde:copy-path"),
    ("m", "tde:mark"),
    ("'", "tde:jump"),
    // One capital per tab, the same letter as the view's key after the multiplexer
    // prefix (`prefix S` opens Sessions, `S` in the portal goes to it). History's
    // own keys take A, P and H inside History.
    ("S", "tde:mode-sessions"),
    ("A", "tde:mode-agents"),
    ("P", "tde:mode-projects"),
    ("B", "tde:mode-bookmarks"),
    ("H", "tde:mode-history"),
    ("*", "tde:mode-all"),
    // Ask a host again: the one under the cursor, else every host that is down.
    // Insert mode keeps `C-r` for History (fzf's).
    ("C-r", "tde:retry-hosts"),
];

/// The nav's single keys and the `nav:` action each runs, as `tde keys` names it.
pub const NAV: &[(&str, &str)] = &[
    ("j", "nav:down"),
    ("down", "nav:down"),
    ("k", "nav:up"),
    ("up", "nav:up"),
    ("g", "nav:top"),
    ("home", "nav:top"),
    ("G", "nav:bottom"),
    ("end", "nav:bottom"),
    ("C-d", "nav:page-down"),
    ("pgdn", "nav:page-down"),
    ("C-u", "nav:page-up"),
    ("pgup", "nav:page-up"),
    ("z", "nav:toggle"),
    ("space", "nav:fold"),
    ("tab", "nav:fold"),
    ("l", "nav:open"),
    ("right", "nav:open"),
    ("h", "nav:close"),
    ("left", "nav:close"),
    ("L", "nav:lens"),
    (":", "nav:command"),
    ("/", "nav:filter"),
    ("enter", "nav:jump"),
    ("p", "nav:peek"),
    ("o", "nav:go"),
    ("r", "nav:reply"),
    ("R", "nav:rename"),
    ("x", "nav:close"),
    ("X", "nav:close-now"),
    ("!", "nav:suggested"),
    ("?", "nav:help"),
    ("q", "nav:quit"),
    ("C-c", "nav:quit"),
];

/// The nav's two-key chords: the first key is held for the second.
pub const NAV_CHORDS: &[(&str, &str, &str)] = &[
    ("]", "a", "nav:attention-next"),
    ("[", "a", "nav:attention-prev"),
];

/// The context sidebar's own keys, each with what it does. Its digits are a count
/// (`{n}gt`) besides these.
pub const CONTEXT: &[(&str, &str)] = &[
    ("r", "fetch the ticket again"),
    (":", "command line"),
    ("tab", "next tab"),
    ("S-tab", "previous tab"),
    ("A", "all worktrees"),
    ("j", "scroll down"),
    ("down", "scroll down"),
    ("k", "scroll up"),
    ("up", "scroll up"),
    ("home", "top"),
    ("g", "gg top, gt gT tabs"),
    ("c", "hide"),
    ("q", "hide"),
    ("esc", "hide"),
    ("C-c", "hide"),
];

/// One key of a table: the tables are constants the tests parse, so a spec that
/// does not parse is a bug they catch, never the user's.
fn one(spec: &str) -> Option<Key> {
    match parse_keys(spec).ok()?.as_slice() {
        [k] => Some(*k),
        _ => None,
    }
}

/// The digits that answer a blocked agent's card in the portal and the nav.
pub const fn card_digit(key: Key) -> bool {
    matches!(key, Key::Char('1'..='9'))
}

fn starts(a: &[Key], b: &[Key]) -> bool {
    a.len() <= b.len() && b[..a.len()] == *a
}

/// What the portal does on `key` in normal mode with `keys` over its defaults, said
/// for an error: its action, the start of a sequence, or a card's answer. `None`
/// when the key is free.
pub fn portal(keys: &KeysConfig, key: Key) -> Option<String> {
    let mut binds: Vec<(Vec<Key>, String)> = PORTAL_SHARED
        .iter()
        .chain(PORTAL_NORMAL)
        .filter_map(|(spec, name)| Some((parse_keys(spec).ok()?, (*name).to_owned())))
        .collect();
    // A default on the prefix gives way to it.
    if let Ok(prefix) = parse_keys(&keys.prefix) {
        binds.retain(|(k, _)| !starts(&prefix, k));
    }
    for (spec, name) in &keys.normal {
        let Ok(k) = parse_keys(spec) else { continue };
        if name == "none" {
            binds.retain(|(b, _)| *b != k);
            continue;
        }
        binds.retain(|(b, _)| !(starts(b, &k) || starts(&k, b)));
        if !names_action(name) {
            binds.push((k, name.clone()));
        }
    }
    if let Some((_, name)) = binds.iter().find(|(k, _)| *k == [key]) {
        return Some(format!("the portal's {name}"));
    }
    if binds.iter().any(|(k, _)| k.len() > 1 && k[0] == key) {
        return Some(format!("the start of a portal key ({key} …)"));
    }
    card_digit(key).then(|| "a blocked agent's answer in the portal".to_owned())
}

/// What the nav does on `key` with `keys.nav` over its defaults, said for an
/// error: its action, the chord it starts, or a card's answer. `None` when free.
pub fn nav(keys: &KeysConfig, key: Key) -> Option<String> {
    let mut table: Vec<(Key, String)> = NAV
        .iter()
        .filter_map(|(spec, name)| Some((one(spec)?, (*name).to_owned())))
        .collect();
    for (spec, name) in &keys.nav {
        let Some(k) = one(spec) else { continue };
        table.retain(|(have, _)| *have != k);
        if name != "none" && !names_action(name) {
            table.push((k, name.clone()));
        }
    }
    if let Some((_, name)) = table.iter().find(|(k, _)| *k == key) {
        return Some(format!("the nav's {name}"));
    }
    if let Some((f, s, name)) = NAV_CHORDS.iter().find(|(f, _, _)| one(f) == Some(key)) {
        return Some(format!("the start of the nav's {f}{s} ({name})"));
    }
    card_digit(key).then(|| "a blocked agent's answer in the nav".to_owned())
}

/// The sidebar's own keys that `keys.context` unbinds (`{r: none}`): it ignores
/// them, and a `bind:` may take them.
pub fn context_unbound(keys: &KeysConfig) -> Vec<Key> {
    keys.context
        .iter()
        .filter(|(_, name)| *name == "none")
        .filter_map(|(spec, _)| one(spec))
        .collect()
}

/// What the context sidebar does on `key` with `keys.context` over it, said for an
/// error: one of its own keys, or a digit of a count. `None` when free.
pub fn context(keys: &KeysConfig, key: Key) -> Option<String> {
    if context_unbound(keys).contains(&key) {
        return None;
    }
    if let Some((_, what)) = CONTEXT.iter().find(|(spec, _)| one(spec) == Some(key)) {
        return Some(format!("the sidebar's {what}"));
    }
    matches!(key, Key::Char('0'..='9')).then(|| "a count in the sidebar ({n}gt)".to_owned())
}
