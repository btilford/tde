//! Where actions show and which keys run them: `menus:`, the action keys under
//! `keys:`, and an action's own `menu:` and `bind:` shorthand (story
//! tde-custom-actions, slice B).
//!
//! - `menus:` is keyed by surface ([`Surface`]): ordered sections, each a list of
//!   action names, a built-in (`tde:rename`) or yours (`lazygit`).
//! - `keys:` maps a key to an action per scope ([`Scope`]). `keys.global` (after
//!   `prefix a x`), `keys.root` (no prefix) and `keys.context` are new; the portal's
//!   scope is the existing `keys.normal` and the nav's `keys.nav`, which take one of
//!   your actions by its bare name beside the built-in `tde:` and `nav:` ones.
//! - `menu: [nav, portal]` and `bind: [g, {key: G, scope: nav}]` on an action append
//!   it: `menus:` and `keys:` come first, so they win on order.
//!
//! Every name and key is checked here ([`validate`]) and a bad one names the entry
//! it is in, which [`crate::Config::validate_with`] turns into a file, line and
//! column. A key in `keys:` replaces what tde binds there, as `keys.normal` always
//! has; a `bind:` that lands on a key tde binds by default ([`defaults`]) is refused
//! unless it says `override: true`.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{ActionDef, ActionKey, find};
use crate::keys::{Key, KeysConfig, parse_keys};

/// A surface with a menu of actions.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    /// The portal's actions menu (`a` in normal mode, `Tab` in insert).
    Portal,
    /// The nav. It has no menu of its own yet: the key menu lists these, and `:run`
    /// completes them first.
    Nav,
    /// The context sidebar, as the nav.
    Context,
}

impl Surface {
    /// Its name in the config.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Portal => "portal",
            Self::Nav => "nav",
            Self::Context => "context",
        }
    }

    /// The scope of the keys that work on it.
    pub const fn scope(self) -> Scope {
        match self {
            Self::Portal => Scope::Portal,
            Self::Nav => Scope::Nav,
            Self::Context => Scope::Context,
        }
    }

    /// The built-in actions its menu can hold, in their default order.
    pub const fn built_ins(self) -> &'static [&'static str] {
        match self {
            Self::Portal => &PORTAL_MENU,
            Self::Nav | Self::Context => &[],
        }
    }
}

/// The portal's built-in menu items, in the default order. `tde-tui`'s menu holds
/// the same names, each with its fixed letter (a test keeps them equal).
pub const PORTAL_MENU: [&str; 9] = [
    "tde:switch",
    "tde:new",
    "tde:rename",
    "tde:kill",
    "tde:edit",
    "tde:copy-path",
    "tde:bookmark",
    "tde:send",
    "tde:command",
];

/// Each of [`PORTAL_MENU`]'s items' letter inside the actions menu, in the same
/// order. `tde-tui`'s menu takes its letters from here by position (a test keeps
/// its names in this order).
pub const PORTAL_MENU_LETTERS: [char; 9] = ['s', 'n', 'r', 'x', 'e', 'y', 'b', 'a', ':'];

/// The letters the actions menu reads as its own whatever the items are: `q`
/// closes it, `j` and `k` move.
pub const MENU_KEYS: [char; 3] = ['q', 'j', 'k'];

/// Whether the portal's actions menu reads `key` itself: a built-in item's letter
/// or one of [`MENU_KEYS`]. An action keyed on one is given a digit there instead,
/// so a preset never takes one.
pub fn menu_reads(key: Key) -> bool {
    PORTAL_MENU_LETTERS
        .iter()
        .chain(&MENU_KEYS)
        .any(|c| key == Key::Char(*c))
}

/// Where a key runs an action.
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
pub enum Scope {
    /// From any pane, after `prefix a x` (`keys.global`, an action's `key`).
    #[default]
    Global,
    /// From any pane with no prefix: the multiplexer's root table (`keys.root`).
    Root,
    /// The portal, in normal mode (`keys.normal`).
    Portal,
    /// The nav (`keys.nav`).
    Nav,
    /// The context sidebar (`keys.context`).
    Context,
}

impl Scope {
    /// Its name in the config.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Root => "root",
            Self::Portal => "portal",
            Self::Nav => "nav",
            Self::Context => "context",
        }
    }

    /// Where its keys work, as `tde keys` lists them.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Global => "any pane, after prefix a x",
            Self::Root => "any pane, no prefix",
            Self::Portal => "the portal, normal mode",
            Self::Nav => "the nav",
            Self::Context => "the context sidebar",
        }
    }

    /// The `keys:` map that holds this scope's keys.
    pub const fn keys_entry(self) -> &'static str {
        match self {
            Self::Global => "keys.global",
            Self::Root => "keys.root",
            Self::Portal => "keys.normal",
            Self::Nav => "keys.nav",
            Self::Context => "keys.context",
        }
    }
}

/// One section of a menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuSection {
    /// A heading drawn above its items. None: the items follow the section before
    /// with no heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Action names, in order: a built-in (`tde:rename`) or one of yours.
    #[serde(default)]
    pub items: Vec<String>,
}

/// `menus:`, by surface.
pub type Menus = BTreeMap<Surface, Vec<MenuSection>>;

/// One entry of an action's `bind:`: a key alone (after `prefix a x`), or a key
/// with its scope and whether it may take a key tde binds there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Bind {
    /// `g`: after `prefix a x`, like `key`.
    #[schemars(with = "String")]
    Key(ActionKey),
    /// `{key: G, scope: nav, override: true}`.
    Full(BindFull),
}

/// The long form of a `bind:` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BindFull {
    /// One key, as tde writes keys: `g`, `G`, `C-g`, `M-g`, `f5`.
    #[schemars(with = "String")]
    pub key: ActionKey,
    /// `global` (after `prefix a x`, the default), `root` (no prefix), `portal`,
    /// `nav` or `context`.
    #[serde(default)]
    pub scope: Scope,
    /// Take the key even where tde binds it by default (`j` in the nav, say). No
    /// preset ever binds `C-h` `C-j` `C-k` `C-l` (decision 57); a `bind:` may only
    /// with this.
    #[serde(
        default,
        rename = "override",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub override_default: bool,
}

impl Bind {
    fn parts(&self) -> (&ActionKey, Scope, bool) {
        match self {
            Self::Key(k) => (k, Scope::Global, false),
            Self::Full(f) => (&f.key, f.scope, f.override_default),
        }
    }
}

/// A key that runs one of your actions, resolved from `keys:`, `key` and `bind:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    /// Where it runs.
    pub scope: Scope,
    /// The key.
    pub key: Key,
    /// The action.
    pub action: String,
    /// Whether it may take a key tde binds there by default: a `keys:` entry always
    /// may, a `bind:` only with `override: true`.
    pub override_default: bool,
    /// The config entry that set it, as `--check` and errors name it
    /// (`keys.global.g`, `actions[lazygit].bind[1]`).
    pub entry: String,
}

/// Whether a `keys.normal` or `keys.nav` value names one of your actions rather
/// than a built-in (`tde:kill`, `nav:toggle`) or `none`.
pub fn names_action(value: &str) -> bool {
    !value.contains(':') && value != "none"
}

/// The entry path of a map key, as the loader records it.
fn map_entry(map: &str, key: &str) -> String {
    format!("{map}.{key}")
}

/// What tde binds `key` to in `scope` with `keys` over its defaults, said for an
/// error (`the nav's nav:go`, `the start of a portal key (g …)`): the keys a
/// `bind:` may take only with `override: true`. `None` when it is free, and always
/// for `global` and `root`, where tde binds nothing of its own.
pub fn held(keys: &KeysConfig, scope: Scope, key: Key) -> Option<String> {
    match scope {
        Scope::Portal => defaults::portal(keys, key),
        Scope::Nav => defaults::nav(keys, key),
        Scope::Context => defaults::context(keys, key),
        Scope::Global | Scope::Root => None,
    }
}

/// Every key bound to one of your actions: the `keys:` maps first, then each
/// action's `key` and `bind:` in config order. The same key on the same action
/// twice (`key: g` and `bind: [g]`) is one binding. A `keys:` entry of `none`
/// unbinds tde's own key in the portal, the nav and the sidebar, which frees it for
/// a `bind:`; tde binds nothing of its own in `global` and `root`, so `none` there
/// is an error that says so.
///
/// Checked: the names exist, each key is one key, no two actions hold one key in
/// one scope, no `keys.normal` or `keys.nav` entry puts one of your actions on a
/// digit (a blocked agent's card answers on it), the multiplexer prefix is never
/// bound, and a `bind:` takes `C-h` `C-j` `C-k` `C-l` or a key tde binds in its scope
/// ([`held`]) only with `override: true`. The error is `(entry, message)`.
pub fn bindings(keys: &KeysConfig, actions: &[ActionDef]) -> Result<Vec<Bound>, (String, String)> {
    let mut out: Vec<Bound> = Vec::new();
    let maps: [(Scope, &BTreeMap<String, String>); 5] = [
        (Scope::Global, &keys.global),
        (Scope::Root, &keys.root),
        (Scope::Portal, &keys.normal),
        (Scope::Nav, &keys.nav),
        (Scope::Context, &keys.context),
    ];
    for (scope, map) in maps {
        let shared = matches!(scope, Scope::Portal | Scope::Nav);
        for (spec, name) in map {
            let entry = map_entry(scope.keys_entry(), spec);
            let one_key = || {
                ActionKey::parse(spec).map(|k| k.key()).map_err(|e| {
                    (
                        entry.clone(),
                        format!("{e} (an action of yours takes one key in {})", scope.name()),
                    )
                })
            };
            if name == "none" {
                match scope {
                    // The surface's own keymap reads it (a sequence too).
                    Scope::Portal | Scope::Nav => {}
                    Scope::Context => drop(one_key()?),
                    Scope::Global | Scope::Root => {
                        return Err((
                            entry,
                            format!(
                                "none unbinds one of tde's keys, and tde binds none of its \
                                 own in {} ({}); to drop an action's key here, remove its \
                                 key or bind:",
                                scope.name(),
                                scope.label()
                            ),
                        ));
                    }
                }
                continue;
            }
            if shared && !names_action(name) {
                // A built-in: the surface's own keymap reads it.
                continue;
            }
            if name.contains(':') {
                return Err((
                    entry,
                    format!(
                        "{name}: {} takes your actions (actions:) by name, not tde's own",
                        scope.keys_entry()
                    ),
                ));
            }
            find(actions, name).map_err(|e| (entry.clone(), e.to_string()))?;
            let key = one_key()?;
            if shared && defaults::card_digit(key) {
                return Err((
                    entry,
                    format!(
                        "{key}: in {} the digits answer a blocked agent's card; to run {name} \
                         on it when no card is open, bind it on the action with \
                         {{key: {key}, scope: {}, override: true}}",
                        if scope == Scope::Portal {
                            "the portal"
                        } else {
                            "the nav"
                        },
                        scope.name()
                    ),
                ));
            }
            out.push(Bound {
                scope,
                key,
                action: name.clone(),
                override_default: true,
                entry,
            });
        }
    }
    for a in actions {
        let at = format!("actions[{}]", a.name);
        let shorthand = a
            .key
            .iter()
            .map(|k| (k, Scope::Global, false, format!("{at}.key")))
            .chain(a.bind.iter().enumerate().map(|(i, b)| {
                let (key, scope, override_default) = b.parts();
                (key, scope, override_default, format!("{at}.bind[{i}]"))
            }));
        for (key, scope, override_default, entry) in shorthand {
            let key = key.key();
            // The same key on the same action again: one binding, and it may take
            // tde's key if either says so.
            if let Some(same) = out
                .iter_mut()
                .find(|b| b.scope == scope && b.key == key && b.action == a.name)
            {
                same.override_default |= override_default;
                continue;
            }
            out.push(Bound {
                scope,
                key,
                action: a.name.clone(),
                override_default,
                entry,
            });
        }
    }
    let prefix = parse_keys(&keys.prefix).ok();
    let mut seen: BTreeMap<(Scope, Key), &Bound> = BTreeMap::new();
    for b in &out {
        if let Some(other) = seen.insert((b.scope, b.key), b) {
            return Err((
                b.entry.clone(),
                format!(
                    "{} {} runs {:?} ({}) and {:?}: one key, one action",
                    b.scope.name(),
                    b.key,
                    other.action,
                    other.entry,
                    b.action
                ),
            ));
        }
        if b.scope != Scope::Global && prefix.as_deref() == Some(&[b.key][..]) {
            return Err((
                b.entry.clone(),
                format!(
                    "{} is the multiplexer prefix (keys.prefix), which tde never binds",
                    b.key
                ),
            ));
        }
        if b.override_default {
            continue;
        }
        if b.scope != Scope::Global && navigator_key(b.key) {
            return Err((
                b.entry.clone(),
                format!(
                    "{}: no tde key takes C-h C-j C-k C-l, which pane navigators own \
                     (decision 57); add override: true to take it",
                    b.key
                ),
            ));
        }
        if let Some(what) = held(keys, b.scope, b.key) {
            return Err((
                b.entry.clone(),
                format!(
                    "{} is {what}; add override: true to take it for {}",
                    b.key, b.action
                ),
            ));
        }
    }
    Ok(out)
}

/// `C-h` `C-j` `C-k` `C-l`: the pane navigators' keys, which no preset binds.
pub const fn navigator_key(key: Key) -> bool {
    matches!(key, Key::Ctrl('h' | 'j' | 'k' | 'l'))
}

/// A menu as it shows: its sections, each with its items' names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    /// The heading, if any.
    pub title: Option<String>,
    /// Action names, built-in or yours, in order.
    pub items: Vec<String>,
}

/// The menu of `surface`: `menus.<surface>` when set, else the default (the
/// portal's built-ins then your actions; nothing on the nav and the sidebar), with
/// each action whose `menu:` names the surface appended when not listed already.
/// An action with no `menu:` is in the portal's default menu, as before `menus:`.
pub fn menu(surface: Surface, menus: &Menus, actions: &[ActionDef]) -> Vec<Section> {
    let wants = |a: &ActionDef| a.menu.as_ref().is_some_and(|m| m.contains(&surface));
    let mut sections: Vec<Section> = match menus.get(&surface) {
        Some(set) => set
            .iter()
            .map(|s| Section {
                title: s.title.clone(),
                items: s.items.clone(),
            })
            .collect(),
        None => {
            let mut items: Vec<String> = surface
                .built_ins()
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            if surface == Surface::Portal {
                items.extend(
                    actions
                        .iter()
                        .filter(|a| a.menu.is_none() || wants(a))
                        .map(|a| a.name.clone()),
                );
            }
            vec![Section { title: None, items }]
        }
    };
    let listed: BTreeSet<String> = sections.iter().flat_map(|s| s.items.clone()).collect();
    let extra: Vec<String> = actions
        .iter()
        .filter(|a| wants(a) && !listed.contains(&a.name))
        .map(|a| a.name.clone())
        .collect();
    if !extra.is_empty() {
        match sections.last_mut() {
            Some(last) => last.items.extend(extra),
            None => sections.push(Section {
                title: None,
                items: extra,
            }),
        }
    }
    sections
}

/// Your actions in the menu of `surface` ([`menu`]), in its order, its sections run
/// together and its built-ins left out.
pub fn menu_actions(surface: Surface, menus: &Menus, actions: &[ActionDef]) -> Vec<String> {
    menu(surface, menus, actions)
        .into_iter()
        .flat_map(|s| s.items)
        .filter(|n| !n.contains(':'))
        .collect()
}

/// The checks on `menus:` and the action keys: every name is an action (or a
/// built-in the surface's menu holds), no menu lists one twice, and
/// [`bindings`]'s. The error is `(entry, message)`: the entry is the place the
/// loader recorded (`menus.portal[0].items[2]`, `keys.global.g`).
pub fn validate(
    menus: &Menus,
    keys: &KeysConfig,
    actions: &[ActionDef],
) -> Result<(), (String, String)> {
    for (surface, sections) in menus {
        let mut seen = BTreeSet::new();
        for (i, s) in sections.iter().enumerate() {
            for (j, name) in s.items.iter().enumerate() {
                let entry = format!("menus.{}[{i}].items[{j}]", surface.name());
                if name.contains(':') {
                    if !surface.built_ins().contains(&name.as_str()) {
                        let there = surface.built_ins();
                        let there = if there.is_empty() {
                            "none yet".to_owned()
                        } else {
                            there.join(", ")
                        };
                        return Err((
                            entry,
                            format!(
                                "{name} is not a built-in of the {} menu (those are: {there})",
                                surface.name()
                            ),
                        ));
                    }
                } else {
                    find(actions, name).map_err(|e| (entry.clone(), e.to_string()))?;
                }
                if !seen.insert(name.as_str()) {
                    return Err((
                        entry,
                        format!("{name} is in menus.{} twice", surface.name()),
                    ));
                }
            }
        }
    }
    bindings(keys, actions).map(drop)
}

pub mod defaults;

#[cfg(test)]
mod tests;
