//! Keys, actions and the keymap (decisions 20 and 23).
//!
//! A [`Key`] is one decoded key press. A key spec is text, as the config and
//! `tde keys` write it: tokens split by spaces, each a named key (`esc`, `enter`,
//! `tab`, `S-tab`, `space`, `bs`, `up`, `pgdn`, `f1` ...), a modified key (`C-k`,
//! `M-x`), one character, or a run of characters typed in order (`gg`). The
//! [`Keymap`] binds key sequences to [`Action`]s per [`Context`], starting from a
//! [`KeyPreset`] and applying the config's overrides. It refuses a binding that
//! starts with the multiplexer prefix.

use std::fmt;

use tde_core::{KeyPreset, KeysConfig};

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
pub enum KeyError {
    /// The spec is empty.
    #[error("empty key")]
    Empty,
    /// A token is not a key.
    #[error("{0:?} is not a key")]
    Bad(String),
    /// The action name is unknown.
    #[error("unknown action {0:?} (run `tde keys` for the names)")]
    UnknownAction(String),
    /// A binding starts with the multiplexer prefix.
    #[error("{keys} starts with the multiplexer prefix {prefix}; tde never binds it")]
    Prefix {
        /// The binding.
        keys: String,
        /// The prefix.
        prefix: String,
    },
    /// A key sequence where the multiplexer takes one key after its prefix.
    #[error("{0}: tmux binds one key after the prefix, not a sequence")]
    Sequence(String),
    /// A plain character bound in insert mode, where characters are typed.
    #[error("{0} is typed into the search in insert mode; bind it in normal mode")]
    Typed(String),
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

fn token(t: &str) -> Result<Vec<Key>, KeyError> {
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
                .ok_or_else(|| KeyError::Bad(t.into()));
        }
        if let Some(rest) = t.strip_prefix("M-") {
            return modified(rest, Key::Alt)
                .map(|k| vec![k])
                .ok_or_else(|| KeyError::Bad(t.into()));
        }
    }
    let keys: Vec<Key> = t.chars().map(Key::Char).collect();
    if keys.is_empty() || t.chars().any(char::is_control) {
        return Err(KeyError::Bad(t.into()));
    }
    Ok(keys)
}

/// Parse a key spec into the sequence it stands for.
pub fn parse_keys(spec: &str) -> Result<Vec<Key>, KeyError> {
    let mut out = Vec::new();
    for t in spec.split_whitespace() {
        out.extend(token(t)?);
    }
    if out.is_empty() {
        return Err(KeyError::Empty);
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

/// One surface's single keys, each to an action: its defaults, then the config's
/// over them (`keys.nav`, `keys.observe`). Shared by the nav ([`crate::nav::NavKeys`])
/// and `tde observe` ([`crate::observe::ObserveKeys`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTable<A> {
    map: Vec<(Key, A)>,
}

impl<A: Copy + Eq> KeyTable<A> {
    /// A table of these keys, first match wins.
    pub fn new(map: Vec<(Key, A)>) -> Self {
        Self { map }
    }

    /// Put the config's keys over the table: a key spec to an action's name, or to
    /// `none` to unbind it. A sequence, an unknown action or the multiplexer
    /// `prefix` is refused.
    pub fn configure(
        &mut self,
        overrides: &std::collections::BTreeMap<String, String>,
        prefix: &str,
        from_name: impl Fn(&str) -> Option<A>,
    ) -> Result<(), KeyError> {
        let prefix = parse_keys(prefix)?;
        for (spec, name) in overrides {
            let k = parse_keys(spec)?;
            if k.starts_with(&prefix) {
                return Err(KeyError::Prefix {
                    keys: spec.clone(),
                    prefix: format_keys(&prefix),
                });
            }
            let [key] = k.as_slice() else {
                return Err(KeyError::Sequence(spec.clone()));
            };
            self.map.retain(|(have, _)| have != key);
            if name != "none" {
                let a = from_name(name).ok_or_else(|| KeyError::UnknownAction(name.clone()))?;
                self.map.push((*key, a));
            }
        }
        Ok(())
    }

    /// The action on `key`.
    pub fn action(&self, key: Key) -> Option<A> {
        self.map.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
    }

    /// The keys of `action`, as `tde keys` writes them.
    pub fn keys_for(&self, action: A) -> Vec<String> {
        self.map
            .iter()
            .filter(|(_, a)| *a == action)
            .map(|(k, _)| k.to_string())
            .collect()
    }

    /// The first key of `action`, for a hint on screen: `⏎`, `space`, `esc`,
    /// `C-r`. `None` when it has none.
    pub fn hint(&self, action: A) -> Option<String> {
        self.map
            .iter()
            .find(|(_, a)| *a == action)
            .map(|(k, _)| match k {
                Key::Enter => "⏎".to_owned(),
                Key::Char(' ') => "space".to_owned(),
                other => other.to_string(),
            })
    }
}

/// A chord of plain characters as vim writes it, `gt` rather than `g t`; named keys
/// (`space`, `C-k`) keep their spaces.
fn compact(keys: String) -> String {
    let parts: Vec<&str> = keys.split(' ').collect();
    if parts.len() > 1 && parts.iter().all(|p| p.chars().count() == 1) {
        parts.concat()
    } else {
        keys
    }
}

/// A group of actions, for the `?` menu and `tde keys`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    /// The row actions, also in the actions menu.
    Act,
    /// Moving the cursor.
    Move,
    /// Changing the mode tab.
    Modes,
    /// Selecting rows.
    Select,
    /// The History view: days, grouping, sort and filters.
    History,
    /// The portal itself: search, menus, closing.
    Portal,
}

impl Group {
    /// The group's heading.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Act => "actions",
            Self::Move => "move",
            Self::Modes => "tabs",
            Self::Select => "select",
            Self::History => "history",
            Self::Portal => "portal",
        }
    }
}

macro_rules! actions {
    ($($v:ident => $name:literal, $group:ident, $what:literal;)*) => {
        /// Something a key does. Names are `tde:<verb>` (decision 53a).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Action {
            $(#[doc = $what] $v,)*
        }

        impl Action {
            /// Every action, in `tde keys` order.
            pub const ALL: &'static [Self] = &[$(Self::$v,)*];

            /// The name config and `tde keys` use.
            pub const fn name(self) -> &'static str {
                match self { $(Self::$v => $name,)* }
            }

            /// What it does, in a few words.
            pub const fn what(self) -> &'static str {
                match self { $(Self::$v => $what,)* }
            }

            /// Its group.
            pub const fn group(self) -> Group {
                match self { $(Self::$v => Group::$group,)* }
            }
        }
    };
}

actions! {
    Switch => "tde:switch", Act, "switch to it, or start it (the natural action)";
    NewSession => "tde:new", Act, "new session here";
    Rename => "tde:rename", Act, "rename the session";
    Kill => "tde:kill", Act, "kill, after asking";
    KillNow => "tde:kill-now", Act, "kill now (asks for several)";
    Edit => "tde:edit", Act, "open $EDITOR in its directory";
    CopyPath => "tde:copy-path", Act, "copy its path";
    Mark => "tde:bookmark", Act, "bookmark it on the next free letter";
    Send => "tde:send", Act, "send text to its agent";
    Command => "tde:command", Act, "command line";
    MarkAs => "tde:mark", Act, "bookmark it on the next letter typed";
    Jump => "tde:jump", Act, "jump to the bookmark on the next letter typed";
    Down => "tde:down", Move, "down one row";
    Up => "tde:up", Move, "up one row";
    Top => "tde:top", Move, "first row";
    Bottom => "tde:bottom", Move, "last row";
    PageDown => "tde:page-down", Move, "down a page";
    PageUp => "tde:page-up", Move, "up a page";
    AttentionNext => "tde:attention-next", Move, "next needing you";
    AttentionPrev => "tde:attention-prev", Move, "previous needing you";
    NextMode => "tde:next-mode", Modes, "next tab";
    PrevMode => "tde:prev-mode", Modes, "previous tab";
    ModeSessions => "tde:mode-sessions", Modes, "Sessions";
    ModeAgents => "tde:mode-agents", Modes, "Agents";
    ModeProjects => "tde:mode-projects", Modes, "Projects";
    ModeBookmarks => "tde:mode-bookmarks", Modes, "Bookmarks";
    ModeHistory => "tde:mode-history", Modes, "History";
    ModeAll => "tde:mode-all", Modes, "All";
    Visual => "tde:visual", Select, "visual range";
    Toggle => "tde:toggle", Select, "select or unselect the row";
    ToggleDown => "tde:toggle-down", Select, "select the row, then down";
    ToggleUp => "tde:toggle-up", Select, "select the row, then up";
    PrevDay => "tde:prev-day", History, "select the day before";
    NextDay => "tde:next-day", History, "select the day after";
    PrevWeek => "tde:prev-week", History, "the week before";
    NextWeek => "tde:next-week", History, "the week after";
    ClearDay => "tde:clear-day", History, "every day: clear the day filter";
    CycleGroup => "tde:group", History, "next grouping: day, project, agent, channel";
    PrevGroup => "tde:group-prev", History, "previous grouping";
    CycleSort => "tde:sort", History, "sort by last activity, start, name";
    PickDate => "tde:date", History, "date range (the date picker)";
    FilterBar => "tde:filter", History, "filter bar: key=value";
    FilterAgent => "tde:filter-agent", History, "keep only this agent, or stop";
    FilterProject => "tde:filter-project", History, "keep only this project, or stop";
    ClearFilters => "tde:clear-filters", History, "clear every filter and the day";
    OpenProject => "tde:open-project", History, "open the project's session, without resuming the agent";
    Hide => "tde:hide", History, "hide the conversation, or show it again";
    Pin => "tde:pin", History, "pin the conversation to the top of its group, or unpin";
    Tag => "tde:tag", History, "tag the conversation (tags space- or comma-separated; -tag removes)";
    CopyId => "tde:copy-id", History, "copy the conversation id";
    CopyResume => "tde:copy-resume", History, "copy the command that resumes it";
    Export => "tde:export", History, "export the transcript as markdown";
    Search => "tde:search", Portal, "search (insert mode)";
    Normal => "tde:normal", Portal, "normal mode";
    ClearQuery => "tde:clear", Portal, "clear the search";
    DeleteChar => "tde:delete-char", Portal, "delete a character";
    Actions => "tde:actions", Portal, "actions menu";
    Help => "tde:keys", Portal, "all keys, searchable";
    TogglePreview => "tde:preview", Portal, "show or hide the preview";
    Back => "tde:back", Portal, "leave visual, clear the selection, then close";
    Quit => "tde:close", Portal, "close";
}

impl Action {
    /// The action with this name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.name() == name)
    }

    /// Whether the key after this binding is its argument (`m` then a letter).
    pub const fn takes_char(self) -> bool {
        matches!(self, Self::MarkAs | Self::Jump)
    }
}

/// Which keymap a key is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Context {
    /// Search: unbound characters are typed.
    Insert,
    /// Normal and visual mode.
    Normal,
    /// Normal mode in History. Its own bindings come first; a normal binding they
    /// do not shadow still works (`j`, `k`, `a`, `?`), one they shadow does not
    /// (`g g` gives way to `g`).
    History,
    /// The dashboard's chords (`tde dash`): `]` and `[` only start one, as `g`
    /// does, and act on nothing alone ([`Keymap::dash`]).
    Dash,
}

impl Context {
    /// The name `tde keys` shows.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Normal => "normal",
            Self::History => "history",
            Self::Dash => "dash",
        }
    }
}

/// One binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The context it applies in.
    pub context: Context,
    /// The key sequence.
    pub keys: Vec<Key>,
    /// What it does.
    pub action: Action,
}

/// The result of looking up the keys pressed so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<'a> {
    /// A whole binding.
    Run(Action),
    /// The start of one or more bindings: these continue it (which-key).
    Pending(Vec<&'a Binding>),
    /// Nothing starts this way.
    None,
}

/// Every binding of a surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<Binding>,
    prefix: Vec<Key>,
}

type Spec = (&'static str, Action);

const SHARED: &[Spec] = &[
    ("C-c", Action::Quit),
    ("enter", Action::Switch),
    ("down", Action::Down),
    ("up", Action::Up),
    ("pgdn", Action::PageDown),
    ("pgup", Action::PageUp),
    ("C-u", Action::ClearQuery),
    ("f1", Action::Help),
    ("C-/", Action::TogglePreview),
];

const VI_INSERT: &[Spec] = &[
    ("esc", Action::Normal),
    ("tab", Action::Actions),
    ("bs", Action::DeleteChar),
    ("C-n", Action::Down),
    ("C-p", Action::Up),
];

const VI_NORMAL: &[Spec] = &[
    ("esc", Action::Back),
    ("q", Action::Quit),
    ("a", Action::Actions),
    ("j", Action::Down),
    ("k", Action::Up),
    ("g g", Action::Top),
    ("home", Action::Top),
    ("G", Action::Bottom),
    ("end", Action::Bottom),
    ("C-d", Action::PageDown),
    // Tabs as in vim: `gt` and `gT`. `]` and `[` are only prefixes (`]a` the next
    // agent that needs you), as in the dashboard and the sidebar.
    ("g t", Action::NextMode),
    ("g T", Action::PrevMode),
    ("] a", Action::AttentionNext),
    ("[ a", Action::AttentionPrev),
    ("/", Action::Search),
    ("i", Action::Search),
    ("?", Action::Help),
    (":", Action::Command),
    ("v", Action::Visual),
    ("space", Action::Toggle),
    ("x", Action::Kill),
    ("X", Action::KillNow),
    // `r` replies wherever an agent's card is open; rename is `R` and the menu's
    // `r` (P14).
    ("R", Action::Rename),
    ("b", Action::Mark),
    ("e", Action::Edit),
    ("y", Action::CopyPath),
    ("m", Action::MarkAs),
    ("'", Action::Jump),
    // One capital per tab, the same letter as the view's key after the multiplexer
    // prefix (`prefix S` opens Sessions, `S` in the portal goes to it). History's
    // own keys take A, P and H inside History.
    ("S", Action::ModeSessions),
    ("A", Action::ModeAgents),
    ("P", Action::ModeProjects),
    ("B", Action::ModeBookmarks),
    ("H", Action::ModeHistory),
    ("*", Action::ModeAll),
];

/// The dashboard's chords. `]` and `[` are pure prefixes, strict vim: a tab is `gt`
/// and `gT`, what needs a decision `]a` and `[a`.
const DASH: &[Spec] = &[
    ("g t", Action::NextMode),
    ("g T", Action::PrevMode),
    ("] a", Action::AttentionNext),
    ("[ a", Action::AttentionPrev),
];

/// History's own keys (decision 3 of the history design).
const HISTORY: &[Spec] = &[
    ("h", Action::PrevDay),
    ("left", Action::PrevDay),
    ("l", Action::NextDay),
    ("right", Action::NextDay),
    ("H", Action::PrevWeek),
    ("L", Action::NextWeek),
    ("0", Action::ClearDay),
    // `g` is a prefix here too, as in vim: `gg` the top, `gt` `gT` the tabs, and the
    // grouping `gn` `gN`, forward and back.
    ("g n", Action::CycleGroup),
    ("g N", Action::PrevGroup),
    ("s", Action::CycleSort),
    ("d", Action::PickDate),
    ("F", Action::FilterBar),
    ("A", Action::FilterAgent),
    ("P", Action::FilterProject),
    ("X", Action::ClearFilters),
    ("o", Action::OpenProject),
    ("D", Action::Hide),
    ("p", Action::Pin),
    ("t", Action::Tag),
    ("E", Action::Export),
];

/// fzf's keys, in insert mode only, where letters type (decision 20).
const FZF: &[Spec] = &[
    ("tab", Action::ToggleDown),
    ("S-tab", Action::ToggleUp),
    ("C-a", Action::ModeAll),
    ("C-s", Action::ModeSessions),
    ("C-g", Action::ModeAgents),
    ("C-x", Action::ModeProjects),
    ("C-o", Action::ModeBookmarks),
    ("C-r", Action::ModeHistory),
    ("C-]", Action::NextMode),
];

fn prefix_of(a: &[Key], b: &[Key]) -> bool {
    a.len() <= b.len() && b[..a.len()] == *a
}

impl Keymap {
    /// The preset's keymap, with no overrides, around the `C-b` prefix.
    pub fn preset(preset: KeyPreset) -> Self {
        let mut map = Self {
            bindings: Vec::new(),
            prefix: vec![Key::Ctrl('b')],
        };
        let mut add = |context: Context, specs: &[Spec]| {
            for (spec, action) in specs {
                // The presets are constants that the tests parse.
                if let Ok(keys) = parse_keys(spec) {
                    map.bind(context, keys, *action);
                }
            }
        };
        for ctx in [Context::Insert, Context::Normal] {
            add(ctx, SHARED);
        }
        add(Context::Insert, VI_INSERT);
        add(Context::Normal, VI_NORMAL);
        add(Context::History, HISTORY);
        // fzf's Ctrl keys in insert mode only, where letters type: normal mode keeps
        // one way to each thing, vim's.
        if preset == KeyPreset::Fzf {
            add(Context::Insert, FZF);
        }
        map
    }

    /// The dashboard's keymap: its chords in [`Context::Dash`], where `]`, `[` and
    /// `g` are only prefixes ([`Lookup::Pending`]). Its single keys (`hjkl`, digits,
    /// `v`, `Tab`) are the dashboard's own.
    pub fn dash() -> Self {
        let mut map = Self {
            bindings: Vec::new(),
            prefix: vec![Key::Ctrl('b')],
        };
        for (spec, action) in DASH {
            if let Ok(keys) = parse_keys(spec) {
                map.bind(Context::Dash, keys, *action);
            }
        }
        map
    }

    /// The keymap the config asks for: its preset, then its overrides.
    pub fn from_config(config: &KeysConfig) -> Result<Self, KeyError> {
        let mut map = Self::preset(config.preset);
        map.prefix = parse_keys(&config.prefix)?;
        // A preset key on the prefix gives way (fzf's C-a under a C-a prefix); only
        // a binding the user writes is refused.
        let prefix = map.prefix.clone();
        map.bindings.retain(|b| !prefix_of(&prefix, &b.keys));
        for (ctx, table) in [
            (Context::Normal, &config.normal),
            (Context::Insert, &config.insert),
            (Context::History, &config.history),
        ] {
            for (spec, name) in table {
                let keys = parse_keys(spec)?;
                if ctx == Context::Insert && matches!(keys.first(), Some(Key::Char(_))) {
                    return Err(KeyError::Typed(spec.clone()));
                }
                if name == "none" {
                    map.bindings
                        .retain(|b| !(b.context == ctx && b.keys == keys));
                    continue;
                }
                let action =
                    Action::from_name(name).ok_or_else(|| KeyError::UnknownAction(name.clone()))?;
                map.bind(ctx, keys, action);
            }
        }
        map.check_prefix()?;
        Ok(map)
    }

    /// Bind `keys` in `context`. A binding on the same keys, or one that would hide
    /// this one or be hidden by it (`g` and `g g`), is replaced.
    fn bind(&mut self, context: Context, keys: Vec<Key>, action: Action) {
        self.bindings.retain(|b| {
            b.context != context || !(prefix_of(&b.keys, &keys) || prefix_of(&keys, &b.keys))
        });
        self.bindings.push(Binding {
            context,
            keys,
            action,
        });
    }

    fn check_prefix(&self) -> Result<(), KeyError> {
        if let Some(b) = self
            .bindings
            .iter()
            .find(|b| prefix_of(&self.prefix, &b.keys))
        {
            return Err(KeyError::Prefix {
                keys: format_keys(&b.keys),
                prefix: format_keys(&self.prefix),
            });
        }
        Ok(())
    }

    /// Every binding, in the order they were made.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// The multiplexer prefix this keymap stays off.
    pub fn prefix(&self) -> &[Key] {
        &self.prefix
    }

    /// The bindings that apply in `context`: its own, and in History the normal ones
    /// History does not shadow.
    fn effective(&self, context: Context) -> impl Iterator<Item = &Binding> {
        let own = self.bindings.iter().filter(move |b| b.context == context);
        let inherited = self.bindings.iter().filter(move |b| {
            context == Context::History
                && b.context == Context::Normal
                && !self.bindings.iter().any(|h| {
                    h.context == Context::History
                        && (prefix_of(&h.keys, &b.keys) || prefix_of(&b.keys, &h.keys))
                })
        });
        own.chain(inherited)
    }

    /// Look up the keys pressed so far in `context`.
    pub fn lookup(&self, context: Context, pressed: &[Key]) -> Lookup<'_> {
        let mut pending = Vec::new();
        for b in self.effective(context) {
            if b.keys == pressed {
                return Lookup::Run(b.action);
            }
            if prefix_of(pressed, &b.keys) {
                pending.push(b);
            }
        }
        if pending.is_empty() {
            Lookup::None
        } else {
            Lookup::Pending(pending)
        }
    }

    /// The keys bound to `action` in `context`, shortest first, for hints.
    pub fn keys_for(&self, context: Context, action: Action) -> Vec<String> {
        let mut out: Vec<&Binding> = self
            .effective(context)
            .filter(|b| b.action == action)
            .collect();
        // Letters before named keys (`j` over `down`, `?` over `f1`), then shorter.
        out.sort_by_key(|b| (!matches!(b.keys[0], Key::Char(_)), b.keys.len()));
        out.into_iter().map(|b| format_keys(&b.keys)).collect()
    }

    /// The first key bound to `action` in `context`, for the mode line. A chord of
    /// plain characters is written as vim writes it, `gt` rather than `g t`.
    pub fn hint(&self, context: Context, action: Action) -> Option<String> {
        self.keys_for(context, action)
            .into_iter()
            .next()
            .map(compact)
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self::preset(KeyPreset::Vi)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn history_groups_on_g_n_so_g_is_a_prefix_for_tabs_and_the_top_there_too() {
        let map = Keymap::preset(KeyPreset::Vi);
        let k = |s: &str| parse_keys(s).expect("keys");
        for (spec, action) in [
            ("g n", Action::CycleGroup),
            ("g N", Action::PrevGroup),
            ("g t", Action::NextMode),
            ("g T", Action::PrevMode),
            ("g g", Action::Top),
            ("t", Action::Tag),
        ] {
            assert_eq!(
                map.lookup(Context::History, &k(spec)),
                Lookup::Run(action),
                "{spec}"
            );
        }
        assert!(matches!(
            map.lookup(Context::History, &k("g")),
            Lookup::Pending(_)
        ));
        assert_eq!(
            map.hint(Context::History, Action::NextMode).as_deref(),
            Some("gt")
        );
    }

    #[test]
    fn the_dash_brackets_are_pure_prefixes() {
        let map = Keymap::dash();
        let k = |s: &str| parse_keys(s).expect("keys");
        for (spec, action) in [
            ("g t", Action::NextMode),
            ("g T", Action::PrevMode),
            ("] a", Action::AttentionNext),
            ("[ a", Action::AttentionPrev),
        ] {
            assert_eq!(map.lookup(Context::Dash, &k(spec)), Lookup::Run(action));
        }
        // Tabs are vim's `gt` `gT` only: `]t` and `[t` are no tab keys.
        assert_eq!(map.lookup(Context::Dash, &k("] t")), Lookup::None);
        // Alone, `]` acts on nothing: it waits, as `g` does.
        for p in ["]", "[", "g"] {
            assert!(matches!(
                map.lookup(Context::Dash, &k(p)),
                Lookup::Pending(_)
            ));
        }
        assert_eq!(map.lookup(Context::Dash, &k("] x")), Lookup::None);
        // The portal agrees: `]` alone is a prefix there too.
        let portal = Keymap::preset(KeyPreset::Vi);
        assert!(matches!(
            portal.lookup(Context::Normal, &k("]")),
            Lookup::Pending(_)
        ));
        assert_eq!(portal.lookup(Context::Normal, &k("] t")), Lookup::None);
        assert_eq!(
            portal.lookup(Context::Normal, &k("g t")),
            Lookup::Run(Action::NextMode)
        );
    }

    #[test]
    fn c_slash_toggles_the_preview_everywhere_and_collides_with_nothing() {
        for preset in [KeyPreset::Vi, KeyPreset::Fzf] {
            let map = Keymap::preset(preset);
            for ctx in [Context::Insert, Context::Normal, Context::History] {
                assert_eq!(
                    map.lookup(ctx, &[Key::Ctrl('/')]),
                    Lookup::Run(Action::TogglePreview),
                    "{preset:?} {ctx:?}"
                );
                // Nothing else is on C-/, and it starts no longer binding.
                let on: Vec<_> = map
                    .bindings()
                    .iter()
                    .filter(|b| b.keys.first() == Some(&Key::Ctrl('/')))
                    .collect();
                assert!(
                    on.iter().all(|b| b.action == Action::TogglePreview),
                    "{on:?}"
                );
            }
            assert_eq!(
                map.hint(Context::Normal, Action::TogglePreview).as_deref(),
                Some("C-/")
            );
        }
    }

    #[test]
    fn c_underscore_is_the_same_key_as_c_slash() {
        assert_eq!(parse_keys("C-_"), Ok(vec![Key::Ctrl('/')]));
        assert_eq!(parse_keys("C-/"), Ok(vec![Key::Ctrl('/')]));
        assert_eq!(parse_keys("M-_"), Ok(vec![Key::Alt('_')]));
    }

    #[test]
    fn the_preview_key_can_be_rebound() {
        let config = KeysConfig {
            normal: [("p".to_owned(), "tde:preview".to_owned())].into(),
            ..KeysConfig::default()
        };
        let map = Keymap::from_config(&config).expect("keymap");
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('p')]),
            Lookup::Run(Action::TogglePreview)
        );
    }

    #[test]
    fn key_specs_parse_and_print_back() {
        for (spec, keys) in [
            ("C-k", vec![Key::Ctrl('k')]),
            ("g g", vec![Key::Char('g'), Key::Char('g')]),
            ("gg", vec![Key::Char('g'), Key::Char('g')]),
            ("space", vec![Key::Char(' ')]),
            ("S-tab", vec![Key::BackTab]),
            ("M-x", vec![Key::Alt('x')]),
            ("C-]", vec![Key::Ctrl(']')]),
            ("f1", vec![Key::F(1)]),
            ("G", vec![Key::Char('G')]),
            ("esc", vec![Key::Esc]),
        ] {
            assert_eq!(parse_keys(spec), Ok(keys.clone()), "{spec}");
            assert_eq!(parse_keys(&format_keys(&keys)), Ok(keys), "{spec}");
        }
        assert_eq!(parse_keys(""), Err(KeyError::Empty));
        assert!(parse_keys("C-xy").is_err());
    }

    #[test]
    fn every_preset_spec_parses() {
        for (spec, _) in SHARED
            .iter()
            .chain(VI_INSERT)
            .chain(VI_NORMAL)
            .chain(HISTORY)
            .chain(FZF)
        {
            assert!(parse_keys(spec).is_ok(), "{spec}");
        }
        let n = SHARED.len() * 2 + VI_INSERT.len() + VI_NORMAL.len() + HISTORY.len();
        assert_eq!(Keymap::preset(KeyPreset::Vi).bindings().len(), n);
    }

    #[test]
    fn a_bracket_is_only_a_prefix_and_its_chords_step() {
        let map = Keymap::preset(KeyPreset::Vi);
        let one = |c: char| [Key::Char(c)];
        assert!(matches!(
            map.lookup(Context::Normal, &one(']')),
            Lookup::Pending(_)
        ));
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('['), Key::Char('t')]),
            Lookup::None
        );
        let chord = [Key::Char(']'), Key::Char('a')];
        assert_eq!(
            map.lookup(Context::Normal, &chord),
            Lookup::Run(Action::AttentionNext)
        );
        assert_eq!(
            map.keys_for(Context::Normal, Action::AttentionPrev),
            ["[ a"]
        );
        // Never in search, where `]` and `a` are typed.
        assert_eq!(map.lookup(Context::Insert, &chord), Lookup::None);
        // A chord the user writes under `]` joins the others.
        let mut keys = KeysConfig::default();
        keys.normal.insert("] x".to_owned(), "tde:kill".to_owned());
        let map = Keymap::from_config(&keys).expect("keys");
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char(']'), Key::Char('x')]),
            Lookup::Run(Action::Kill)
        );
    }

    #[test]
    fn action_names_round_trip_and_are_unique() {
        for a in Action::ALL {
            assert_eq!(Action::from_name(a.name()), Some(*a));
            assert!(a.name().starts_with("tde:"));
        }
    }

    #[test]
    fn vi_is_the_default_and_never_binds_the_prefix() {
        let map = Keymap::default();
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('j')]),
            Lookup::Run(Action::Down)
        );
        assert_eq!(
            map.lookup(Context::Insert, &[Key::Tab]),
            Lookup::Run(Action::Actions)
        );
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('a')]),
            Lookup::Run(Action::Actions)
        );
        assert_eq!(map.lookup(Context::Insert, &[Key::Ctrl('k')]), Lookup::None);
        assert_eq!(map.lookup(Context::Insert, &[Key::Char('j')]), Lookup::None);
        assert!(
            matches!(map.lookup(Context::Normal, &[Key::Char('g')]), Lookup::Pending(v) if v.len() == 3)
        );
        assert!(map.bindings().iter().all(|b| b.keys[0] != Key::Ctrl('b')));
    }

    #[test]
    fn each_tab_has_a_capital_in_normal_mode_and_history_keeps_its_own() {
        let map = Keymap::default();
        for (c, want) in [
            ('S', Action::ModeSessions),
            ('A', Action::ModeAgents),
            ('P', Action::ModeProjects),
            ('B', Action::ModeBookmarks),
            ('H', Action::ModeHistory),
            ('*', Action::ModeAll),
        ] {
            assert_eq!(
                map.lookup(Context::Normal, &[Key::Char(c)]),
                Lookup::Run(want),
                "{c}"
            );
        }
        // Inside History, A, P and H stay its filters and week step; the other
        // capitals still leave for their tab.
        for (c, want) in [
            ('A', Action::FilterAgent),
            ('P', Action::FilterProject),
            ('H', Action::PrevWeek),
            ('S', Action::ModeSessions),
            ('B', Action::ModeBookmarks),
            ('*', Action::ModeAll),
        ] {
            assert_eq!(
                map.lookup(Context::History, &[Key::Char(c)]),
                Lookup::Run(want),
                "{c}"
            );
        }
        // Typed into the query in insert mode, never a tab switch.
        assert_eq!(map.lookup(Context::Insert, &[Key::Char('S')]), Lookup::None);
    }

    #[test]
    fn no_preset_binds_the_navigator_keys() {
        // Navigator plugins own C-h/j/k/l in the multiplexer's root table, so tde
        // never receives them (decision 57).
        for preset in [KeyPreset::Vi, KeyPreset::Fzf] {
            let map = Keymap::preset(preset);
            for b in map.bindings() {
                assert!(
                    !matches!(b.keys[0], Key::Ctrl('h' | 'j' | 'k' | 'l')),
                    "{preset:?} binds {}",
                    format_keys(&b.keys)
                );
            }
        }
    }

    #[test]
    fn fzf_adds_its_keys() {
        let map = Keymap::preset(KeyPreset::Fzf);
        assert_eq!(
            map.lookup(Context::Insert, &[Key::Tab]),
            Lookup::Run(Action::ToggleDown)
        );
        // Tab selects in fzf, so insert mode has no default actions key; `a` opens
        // the menu from normal mode.
        assert!(
            map.bindings()
                .iter()
                .all(|b| b.context != Context::Insert || b.action != Action::Actions)
        );
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('a')]),
            Lookup::Run(Action::Actions)
        );
        assert_eq!(
            map.lookup(Context::Insert, &[Key::Ctrl('s')]),
            Lookup::Run(Action::ModeSessions)
        );
        assert_eq!(
            map.lookup(Context::Insert, &[Key::Ctrl('r')]),
            Lookup::Run(Action::ModeHistory)
        );
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('j')]),
            Lookup::Run(Action::Down)
        );
    }

    fn config(normal: &[(&str, &str)], insert: &[(&str, &str)]) -> KeysConfig {
        let map = |kv: &[(&str, &str)]| -> BTreeMap<String, String> {
            kv.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        KeysConfig {
            normal: map(normal),
            insert: map(insert),
            ..KeysConfig::default()
        }
    }

    #[test]
    fn config_overrides_replace_unbind_and_refuse() {
        let map = Keymap::from_config(&config(
            &[("d d", "tde:kill"), ("x", "none"), ("g", "tde:top")],
            &[],
        ))
        .expect("valid");
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('d'), Key::Char('d')]),
            Lookup::Run(Action::Kill)
        );
        assert_eq!(map.lookup(Context::Normal, &[Key::Char('x')]), Lookup::None);
        // `g` replaced `g g`, which it would have hidden.
        assert_eq!(
            map.lookup(Context::Normal, &[Key::Char('g')]),
            Lookup::Run(Action::Top)
        );

        let err = |c: KeysConfig| Keymap::from_config(&c).expect_err("refused");
        assert!(matches!(
            err(config(&[("C-b x", "tde:kill")], &[])),
            KeyError::Prefix { .. }
        ));
        assert!(matches!(
            err(config(&[("x", "tde:nope")], &[])),
            KeyError::UnknownAction(_)
        ));
        assert!(matches!(
            err(config(&[], &[("x", "tde:kill")])),
            KeyError::Typed(_)
        ));
        // A preset key on the prefix is dropped, not an error.
        let mut c = config(&[], &[]);
        c.preset = KeyPreset::Fzf;
        c.prefix = "C-a".to_owned();
        let map = Keymap::from_config(&c).expect("fzf under a C-a prefix");
        assert_eq!(map.lookup(Context::Insert, &[Key::Ctrl('a')]), Lookup::None);
        assert_eq!(
            map.lookup(Context::Insert, &[Key::Ctrl('s')]),
            Lookup::Run(Action::ModeSessions)
        );
        c.normal.insert("C-a".to_owned(), "tde:kill".to_owned());
        assert!(
            matches!(err(c), KeyError::Prefix { .. }),
            "a user binding on the prefix is refused"
        );
    }
}
