//! The searchable key menu, `tde keys --menu` (P5, board SurfKeys): every key,
//! grouped TDE and the current multiplexer (tmux or Rex), filtered as you type. `prefix a ?` opens it.
//!
//! ```text
//! ╭─ tde · keys ─────────────────────────────────────────────── ? or :keys ─╮
//! │ / split                                                       4 of 212   │
//! │                                                                          │
//! │ TMUX · from tmux list-keys                                               │
//! │ ▌prefix % split pane left/right                        split-window -h   │
//! │  prefix " split pane top/bottom                        split-window -v   │
//! │                                                                          │
//! │ TDE                                                                      │
//! │  no match in TDE keys                                                    │
//! │                                                                          │
//! │  INS  ⏎ run it  C-y copy the binding  esc normal  groups: TDE tmux       │
//! ╰──────────────────────────────────────────────────────────────────────────╯
//! ```
//!
//! The TDE group comes from the one source every other key list reads: the
//! sub-prefix's keys ([`crate::bindfiles::Exports::sub_entries`]), the portal's
//! keymap and the nav's keys. The multiplexer's group (the one tde runs in, else
//! `default_mux`) comes from it running (`tmux list-keys`, `rex keymap`) or, outside
//! it, from the bind file `tde keys --check` reads, view only. The search is smart case (story tde-key-menu-case-filter): a
//! capital in the query matches case-sensitively, and a query that is exactly one key
//! puts the entries bound to that key first. The portal's `?` menu filters the same
//! way ([`matches`], [`bound_to`], [`order`]).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::bindfiles::{BindSource, Exports, MuxBinds, NAV_TABLE, to_rex, to_tmux};
use crate::keys::{Action, Context, Key, Keymap};
use crate::nav::{NavAction, NavKeys};
use crate::view::{Look, Sel, badge, bar, fit, pad, select, spread, width};

/// Below this many columns the menu drops the command column and the group notes
/// (board SurfPhoneMore).
pub const NARROW: u16 = 60;

/// Where an entry comes from: the group it is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// tde's own keys.
    Tde,
    /// tmux's.
    Tmux,
    /// Rex's.
    Rex,
}

impl Source {
    /// The group's heading.
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Tde => "TDE",
            Self::Tmux => "TMUX",
            Self::Rex => "REX",
        }
    }

    /// The group's name in the footer.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tde => "TDE",
            Self::Tmux => "tmux",
            Self::Rex => "Rex",
        }
    }
}

/// What Enter does on an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    /// Nothing runs from here: Enter says what the key does and where.
    None,
    /// A key after tde's sub-prefix (`prefix a p`): replayed in the multiplexer.
    Sub(Key),
    /// The multiplexer binding at this index of the list the entries were built
    /// from ([`live_entries`]).
    Mux(usize),
}

/// One key in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The group.
    pub source: Source,
    /// The keys as written, alternatives two spaces apart: `prefix %`, `j  down`.
    pub keys: String,
    /// What it does.
    pub what: String,
    /// The command or action name, in the right-hand column where there is room.
    pub detail: String,
    /// What Enter does.
    pub run: Run,
    /// What `C-y` copies: the bind line, or the keys and the action name.
    pub copy: String,
    /// What Enter says when it runs nothing.
    pub note: String,
}

/// A multiplexer key as the menu takes it: from its root or prefix table, the keys
/// as the multiplexer writes them (`C-b %`, `ctrl+b>|`, `C-h`), the command and
/// what it does in words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bind {
    /// In the prefix table (else the root table).
    pub prefix: bool,
    /// The keys, prefix first for a prefix-table key.
    pub keys: String,
    /// What it runs: a tmux command line, or a Rex action and its arguments.
    pub command: String,
    /// What it does in words (tmux's `list-keys -N` note), or empty.
    pub note: String,
    /// tmux's `bind-key -r`: it repeats without the prefix.
    pub repeat: bool,
}

/// A group of the menu: where its keys were read from, or why none were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The group.
    pub source: Source,
    /// Where its keys come from (`from tmux list-keys`), after the heading; or why
    /// none were read (`not read: not in Rex and no keys.rex`).
    pub from: String,
}

/// Whether `hay` holds every word of `query`. Smart case, as in vim and fzf: a
/// query with a capital letter matches case-sensitively, an all-lowercase one
/// regardless of case.
pub fn matches(hay: &str, query: &str) -> bool {
    if query.chars().any(char::is_uppercase) {
        query.split_whitespace().all(|t| hay.contains(t))
    } else {
        let hay = hay.to_lowercase();
        query.split_whitespace().all(|t| hay.contains(t))
    }
}

/// Whether `hay` starts with `query`, by the same smart case as [`matches`].
pub fn starts_with(hay: &str, query: &str) -> bool {
    if query.chars().any(char::is_uppercase) {
        hay.starts_with(query)
    } else {
        hay.to_lowercase().starts_with(query)
    }
}

/// Whether `query` is exactly one key: `A`, `]`, `C-s`, `esc`.
fn one_key(query: &str) -> bool {
    let q = query.trim();
    !q.is_empty()
        && !q.contains(char::is_whitespace)
        && crate::keys::parse_keys(q).is_ok_and(|k| k.len() == 1)
}

/// Whether `keys` (alternatives two spaces apart) binds exactly the one key
/// `query`: an alternative that is that key, or ends in it (`prefix A`, `g A`).
pub fn bound_to(keys: &str, query: &str) -> bool {
    let q = query.trim();
    if !one_key(q) {
        return false;
    }
    keys.split("  ").any(|alt| {
        let alt = alt.trim().trim_end_matches(" {letter}");
        alt == q || alt.rsplit(' ').next() == Some(q)
    })
}

/// `items` in the order a filtered list shows them: when the query is one key,
/// the groups holding an entry bound to it come first, and inside a group those
/// entries do. The order is otherwise kept, and so is each group together.
pub fn order<T>(
    items: Vec<T>,
    group: impl Fn(&T) -> String,
    keys: impl Fn(&T) -> String,
    query: &str,
) -> Vec<T> {
    let exact: Vec<bool> = items.iter().map(|i| bound_to(&keys(i), query)).collect();
    let mut groups: Vec<(String, bool)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let g = group(item);
        match groups.iter_mut().find(|(have, _)| *have == g) {
            Some((_, hit)) => *hit |= exact[i],
            None => groups.push((g, exact[i])),
        }
    }
    let rank = |g: &str| {
        let at = groups.iter().position(|(have, _)| have == g).unwrap_or(0);
        (!groups[at].1, at)
    };
    let mut keyed: Vec<((bool, usize), bool, usize, T)> = items
        .into_iter()
        .enumerate()
        .map(|(i, item)| (rank(&group(&item)), !exact[i], i, item))
        .collect();
    keyed.sort_by_key(|(g, e, i, _)| (*g, *e, *i));
    keyed.into_iter().map(|(_, _, _, item)| item).collect()
}

/// tde's own keys, in the order `tde keys` lists them: the keys after the
/// sub-prefix (from `exports`, when the config has one), the portal's actions, then
/// the nav's.
pub fn tde_entries(keymap: &Keymap, nav: &NavKeys, exports: Option<&Exports>) -> Vec<Entry> {
    let mut out = Vec::new();
    if let Some(e) = exports
        && let Some(sub) = e.sub_prefix()
    {
        for s in e.sub_entries() {
            let keys = format!("prefix {sub} {}", s.key);
            let (what, run, note) = if !s.live {
                (
                    format!("{} (not yet)", s.label),
                    Run::None,
                    format!("{keys}: {} is not there yet", s.label),
                )
            } else if s.key == Key::Char('?') {
                (s.label.to_owned(), Run::None, format!("{keys}: this menu"))
            } else {
                (s.label.to_owned(), Run::Sub(s.key), String::new())
            };
            out.push(Entry {
                source: Source::Tde,
                copy: keys.clone(),
                keys,
                what,
                detail: format!("after prefix {sub}"),
                run,
                note,
            });
        }
    }
    if let Some(e) = exports
        && let Some(sub) = e.sub_prefix()
    {
        for (name, key) in &e.actions {
            let keys = format!("prefix {sub} x {key}");
            out.push(Entry {
                source: Source::Tde,
                copy: format!("{keys}  tde run {name}"),
                note: format!("{keys}: tde run {name} on the pane"),
                keys,
                what: format!("run {name}"),
                detail: format!("tde run {name}"),
                run: Run::None,
            });
        }
    }
    if let Some(e) = exports {
        use tde_core::custom_actions::binds::{Scope, Surface};
        for (name, key, by) in &e.root {
            let keys = key.to_string();
            out.push(Entry {
                source: Source::Tde,
                copy: format!("{keys}  tde run {name}"),
                note: format!("{keys}: tde run {name} on the pane, with no prefix ({by})"),
                keys,
                what: format!("run {name}"),
                detail: format!("tde run {name}, no prefix"),
                run: Run::None,
            });
        }
        for b in &e.inside {
            let surface = match b.scope {
                Scope::Portal => "the portal",
                Scope::Nav => "the nav",
                _ => "the context sidebar",
            };
            let keys = b.key.to_string();
            out.push(Entry {
                source: Source::Tde,
                copy: format!("{keys}  {}", b.action),
                note: format!("{keys}: run {} (in {surface})", b.action),
                keys,
                what: format!("run {}", b.action),
                detail: format!("{} · {}", b.action, b.entry),
                run: Run::None,
            });
        }
        for (surface, name) in &e.menu_only {
            let where_ = if *surface == Surface::Nav {
                "the nav"
            } else {
                "the context sidebar"
            };
            let keys = format!(":run {name}");
            out.push(Entry {
                source: Source::Tde,
                copy: keys.clone(),
                note: format!("{keys}: in {where_}'s menu (menus.{})", surface.name()),
                keys,
                what: format!("run {name}"),
                detail: format!("menus.{}", surface.name()),
                run: Run::None,
            });
        }
    }
    let menu = crate::portal::MENU.iter().map(|(k, a, _)| (*k, *a));
    for a in Action::ALL {
        let mut keys = crate::portal::action_keys(
            keymap,
            Context::Normal,
            *a,
            menu.clone().collect::<Vec<_>>(),
        );
        // History's own keys (`A` filters by agent there) when it has nothing else.
        if keys.is_empty() {
            keys = keymap.keys_for(Context::History, *a);
        }
        if keys.is_empty() {
            continue;
        }
        let suffix = if a.takes_char() { " {letter}" } else { "" };
        let keys = keys
            .iter()
            .map(|k| format!("{k}{suffix}"))
            .collect::<Vec<_>>()
            .join("  ");
        let surface = if a.group() == crate::keys::Group::History {
            "the portal's History tab"
        } else {
            "the portal"
        };
        out.push(Entry {
            source: Source::Tde,
            copy: format!("{keys}  {}", a.name()),
            note: format!("{keys}: {} (in {surface})", a.what()),
            keys,
            what: a.what().to_owned(),
            detail: a.name().to_owned(),
            run: Run::None,
        });
    }
    for a in NavAction::ALL {
        let keys = nav.keys_for(a).join("  ");
        if keys.is_empty() {
            continue;
        }
        out.push(Entry {
            source: Source::Tde,
            copy: format!("{keys}  {}", a.name()),
            note: format!("{keys}: {} (in the nav)", a.what()),
            keys,
            what: a.what().to_owned(),
            detail: a.name().to_owned(),
            run: Run::None,
        });
    }
    out
}

/// The keys after the prefix of a prefix-table key as the multiplexer writes it,
/// space-separated: tmux's `C-b %` is `%`, Rex's `ctrl+b>a>p` is `a p`. Keys with
/// no prefix in front come back as they are.
pub fn after_prefix(keys: &str, rex: bool) -> String {
    if rex {
        let rest: Vec<&str> = keys.split('>').skip(1).collect();
        if rest.is_empty() {
            keys.to_owned()
        } else {
            rest.join(" ")
        }
    } else {
        keys.split_once(' ').map_or(keys, |(_, k)| k).to_owned()
    }
}

/// The keys as the menu shows them: `prefix %` for a key after the prefix (tmux's
/// `C-b %`, Rex's `ctrl+b>%`), a root key as the multiplexer writes it.
fn shown_keys(b: &Bind, rex: bool) -> String {
    if b.prefix {
        format!("prefix {}", after_prefix(&b.keys, rex))
    } else {
        b.keys.clone()
    }
}

/// A tmux key name as one `.tmux.conf` argument: quoted as [`tmux_key_arg`] quotes
/// it, or, for a name tde does not know, as it is when that needs no quoting and in
/// single quotes otherwise.
///
/// [`tmux_key_arg`]: crate::bindfiles::tmux_key_arg
fn tmux_conf_key(key: &str) -> String {
    match crate::bindfiles::tmux_key(key) {
        Some(k) => crate::bindfiles::tmux_key_arg(k),
        None if key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            key.to_owned()
        }
        None => format!("'{key}'"),
    }
}

/// The `.tmux.conf` line that makes a tmux binding: `bind-key [-r] -T <table> <key>
/// <command>`, its key quoted where tmux would read it as syntax.
pub fn tmux_bind_line(b: &Bind) -> String {
    let (table, key) = if b.prefix {
        ("prefix", after_prefix(&b.keys, false))
    } else {
        ("root", b.keys.clone())
    };
    let r = if b.repeat { "-r " } else { "" };
    format!(
        "bind-key {r}-T {table} {} {}",
        tmux_conf_key(&key),
        b.command
    )
}

/// The running multiplexer's keys, its root and prefix tables, as `tmux list-keys`
/// or `rex keymap` report them: what each does in words where the multiplexer keeps
/// a note, with the command on the right, else the command. An entry runs the bind
/// at its index in `binds` when `runnable` (not for the sample keys of `--fake`).
pub fn live_entries(source: Source, binds: &[Bind], runnable: bool) -> Vec<Entry> {
    let rex = source == Source::Rex;
    binds
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let keys = shown_keys(b, rex);
            let copy = if rex {
                format!("{} {}", b.keys, b.command)
            } else {
                tmux_bind_line(b)
            };
            let (what, detail) = if b.note.is_empty() {
                (b.command.clone(), String::new())
            } else {
                (b.note.clone(), b.command.clone())
            };
            Entry {
                source,
                note: format!("{keys}: {what} (a sample key, not run)"),
                keys,
                what,
                detail,
                run: if runnable { Run::Mux(i) } else { Run::None },
                copy,
            }
        })
        .collect()
}

/// The keys a bind file binds, as `tde keys --check` reads it (`shown` names the
/// file): its prefix table (for tmux, tmux's defaults with the file over them) and
/// its keys with no prefix. Nothing runs: the file may not be what is loaded.
pub fn file_entries(source: Source, binds: &MuxBinds, shown: &str) -> Vec<Entry> {
    let key = |k: Key| {
        if source == Source::Rex {
            to_rex(k)
        } else {
            to_tmux(k)
        }
    };
    let mut out = Vec::new();
    for t in &binds.table {
        // Rex keeps the whole sequence, prefix first.
        let after = if source == Source::Rex && t.keys.len() > 1 {
            &t.keys[1..]
        } else {
            &t.keys[..]
        };
        let keys = format!(
            "prefix {}",
            after.iter().map(|k| key(*k)).collect::<Vec<_>>().join(" ")
        );
        let detail = match &t.source {
            BindSource::Default => "tmux default".to_owned(),
            BindSource::Line(n) => format!("{}:{n}", base(shown)),
            BindSource::Sourced(f, n) => format!("{}:{n}", base(f)),
            BindSource::Live => "live".to_owned(),
        };
        out.push(Entry {
            source,
            note: format!("{keys}: {} ({detail}; not run from a file)", t.text),
            copy: t.text.clone(),
            keys,
            what: t.text.clone(),
            detail,
            run: Run::None,
        });
    }
    for r in &binds.root {
        let at = base(r.file.as_deref().unwrap_or(shown));
        let keys = key(r.key);
        out.push(Entry {
            source,
            note: format!("{keys}: {} ({at}:{}; not run from a file)", r.text, r.line),
            copy: r.text.clone(),
            keys,
            what: r.text.clone(),
            detail: format!("{at}:{}", r.line),
            run: Run::None,
        });
    }
    out
}

/// A file's name without its directory, for the right-hand column: the group's
/// heading names the whole path.
fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A few of each multiplexer's default keys, for `--fake`: the screenshots never
/// show this machine's binds.
pub fn sample_bindings(source: Source) -> Vec<Bind> {
    let b = |prefix: bool, keys: &str, command: &str, note: &str| Bind {
        prefix,
        keys: keys.to_owned(),
        command: command.to_owned(),
        note: note.to_owned(),
        repeat: false,
    };
    match source {
        Source::Tde => Vec::new(),
        Source::Tmux => vec![
            b(true, "C-b c", "new-window", "new window"),
            b(true, "C-b n", "next-window", "next window"),
            b(true, "C-b p", "previous-window", "previous window"),
            b(true, "C-b %", "split-window -h", "split pane left/right"),
            b(true, "C-b \"", "split-window -v", "split pane top/bottom"),
            b(true, "C-b z", "resize-pane -Z", "zoom the pane"),
            b(true, "C-b d", "detach-client", "detach"),
            b(true, "C-b s", "choose-tree -Zs", "choose a session"),
            b(true, "C-b [", "copy-mode", "copy mode"),
            b(false, "C-h", "select-pane -L", "pane to the left"),
        ],
        Source::Rex => vec![
            b(true, "ctrl+b>|", "block.split right", "split block right"),
            b(true, "ctrl+b>-", "block.split down", "split block down"),
            b(true, "ctrl+b>c", "client.tab.new", "new tab"),
            b(true, "ctrl+b>x", "block.close", "close block"),
        ],
    }
}

/// The tmux commands that replay a key after the popup closed, as if typed:
/// `switch-client -T <table> ; send-keys -K <key>`. The key is passed as the
/// which-key passes it ([`crate::bindfiles::which_key_replay`]); a key tde has no
/// name for goes by tmux's name when that needs no quoting. `None` otherwise.
fn tmux_replay(table: Option<&str>, key: &str) -> Option<String> {
    let arg = match crate::bindfiles::tmux_key(key) {
        Some(k) => crate::bindfiles::which_key_replay(k)?,
        None if !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            format!("'{key}'")
        }
        None => return None,
    };
    Some(match table {
        Some(t) => format!("switch-client -T {t} ; send-keys -K {arg}"),
        None => format!("send-keys -K {arg}"),
    })
}

/// What replays a tmux binding (as `tmux list-keys` lists it) once the menu's popup
/// closed: its key typed again in its table.
pub fn tmux_replay_binding(b: &Bind) -> Option<String> {
    if b.prefix {
        tmux_replay(Some("prefix"), &after_prefix(&b.keys, false))
    } else {
        tmux_replay(None, &b.keys)
    }
}

/// What replays a key after the sub-prefix: the key in tde's [`NAV_TABLE`] table,
/// exactly as the which-key replays it.
pub fn tmux_replay_sub(k: Key) -> Option<String> {
    let arg = crate::bindfiles::which_key_replay(k)?;
    Some(format!("switch-client -T {NAV_TABLE} ; send-keys -K {arg}"))
}

/// What a key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Keep going.
    Continue,
    /// Close with nothing run.
    Close,
    /// Close and run this entry (an index into [`KeyMenu::entries`]).
    Run(usize),
    /// Copy this text (the run loop writes it with OSC 52, then says so with
    /// [`KeyMenu::copied`]).
    Copy(String),
}

/// The menu's state.
#[derive(Debug, Clone)]
pub struct KeyMenu {
    groups: Vec<Group>,
    entries: Vec<Entry>,
    query: String,
    cursor: usize,
    insert: bool,
    note: Option<String>,
    /// The entries the query keeps, in the order shown.
    shown: Vec<usize>,
    /// The groups whose keys are still being read, what reads them, and since when.
    loading: Vec<(Source, String, std::time::Instant)>,
}

impl KeyMenu {
    /// A menu of `entries` under `groups`, in insert mode with nothing typed.
    pub fn new(groups: Vec<Group>, entries: Vec<Entry>) -> Self {
        let mut m = Self {
            groups,
            entries,
            query: String::new(),
            cursor: 0,
            insert: true,
            note: None,
            shown: Vec::new(),
            loading: Vec::new(),
        };
        m.refilter();
        m
    }

    /// `source`'s keys are being read by `what` (`tmux list-keys`): its group shows
    /// a spinner until [`KeyMenu::fill`].
    pub fn loading(&mut self, source: Source, what: impl Into<String>) {
        self.loading
            .push((source, what.into(), std::time::Instant::now()));
    }

    /// Whether a group's keys are still being read.
    pub fn is_loading(&self) -> bool {
        !self.loading.is_empty()
    }

    /// `source`'s keys have been read: `entries` join the menu under its group,
    /// which says `from` (where they came from, or why none were read). What is
    /// typed and the entry under the cursor stay.
    pub fn fill(&mut self, source: Source, entries: Vec<Entry>, from: impl Into<String>) {
        self.loading.retain(|(s, _, _)| *s != source);
        if let Some(g) = self.groups.iter_mut().find(|g| g.source == source) {
            g.from = from.into();
        }
        let on = self.shown.get(self.cursor).copied();
        // The groups stay in the order they are drawn: the new keys take the place
        // their group's spinner had, so nothing above it moves (a one-key query would
        // otherwise rank a group bound to it first). The next key orders afresh.
        let drawn = self.drawn_order();
        self.entries.extend(entries);
        self.refilter();
        let entries = &self.entries;
        self.shown.sort_by_key(|&i| {
            drawn
                .iter()
                .position(|&s| s == entries[i].source)
                .unwrap_or(usize::MAX)
        });
        if let Some(c) = on.and_then(|i| self.shown.iter().position(|&j| j == i)) {
            self.cursor = c;
        }
    }

    /// The groups in the order the body draws them: those with entries shown, in
    /// their order, then the rest (no match, or still being read) in the groups'.
    fn drawn_order(&self) -> Vec<Source> {
        let mut out: Vec<Source> = Vec::new();
        for &i in &self.shown {
            let s = self.entries[i].source;
            if !out.contains(&s) {
                out.push(s);
            }
        }
        for g in &self.groups {
            if !out.contains(&g.source) {
                out.push(g.source);
            }
        }
        out
    }

    /// Every entry.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The groups, in the order shown.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// What is typed.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The entries the query keeps, in the order shown.
    pub fn shown(&self) -> Vec<&Entry> {
        self.shown.iter().map(|i| &self.entries[*i]).collect()
    }

    /// The entry under the cursor.
    pub fn current(&self) -> Option<&Entry> {
        self.shown.get(self.cursor).map(|i| &self.entries[*i])
    }

    /// Whether typing goes into the query.
    pub const fn insert(&self) -> bool {
        self.insert
    }

    /// Say `note` in the footer until the next key (a run that failed, say).
    pub fn say(&mut self, note: impl Into<String>) {
        self.note = Some(note.into());
    }

    fn group_rank(&self, s: Source) -> usize {
        self.groups
            .iter()
            .position(|g| g.source == s)
            .unwrap_or(usize::MAX)
    }

    fn refilter(&mut self) {
        let q = self.query.trim().to_owned();
        let mut hits: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                matches(&format!("{} {} {}", e.keys, e.what, e.detail), &q)
            })
            .collect();
        // What starts with the query (`new-window` for `new-win`) before what only
        // holds it somewhere (a long `display-menu` line), by the filter's case rule.
        hits.sort_by_key(|&i| {
            let e = &self.entries[i];
            !(starts_with(&e.what, &q) || starts_with(&e.detail, &q))
        });
        // Nothing holds every word: the closest fuzzy matches instead.
        if hits.is_empty() && !q.is_empty() {
            let mut search = crate::rank::Search::new();
            let mut scored: Vec<(u32, usize)> = (0..self.entries.len())
                .filter_map(|i| {
                    let e = &self.entries[i];
                    search
                        .score(&q, &format!("{} {} {}", e.keys, e.what, e.detail))
                        .map(|s| (s, i))
                })
                .collect();
            scored.sort_by_key(|&(s, i)| (std::cmp::Reverse(s), i));
            hits = scored.into_iter().map(|(_, i)| i).collect();
        }
        // Each group together, in the groups' order (stable: the fuzzy order holds
        // inside a group); a group with no match is drawn after them, saying so.
        hits.sort_by_key(|&i| self.group_rank(self.entries[i].source));
        let entries = &self.entries;
        let shown = order(
            hits,
            |&i| entries[i].source.heading().to_owned(),
            |&i| entries[i].keys.clone(),
            &q,
        );
        self.shown = shown;
        self.cursor = 0;
    }

    /// Take a key.
    pub fn key(&mut self, key: Key) -> Outcome {
        self.note = None;
        let n = self.shown.len();
        match key {
            Key::Enter => return self.enter(),
            Key::Ctrl('y') => return self.copy(),
            Key::Ctrl('c') => return Outcome::Close,
            Key::Down | Key::Ctrl('n' | 'j') => {
                self.cursor = (self.cursor + 1).min(n.saturating_sub(1))
            }
            Key::Up | Key::Ctrl('p' | 'k') => self.cursor = self.cursor.saturating_sub(1),
            Key::PageDown | Key::Ctrl('d') => {
                self.cursor = (self.cursor + 10).min(n.saturating_sub(1));
            }
            Key::PageUp | Key::Ctrl('u') if !self.insert || key == Key::PageUp => {
                self.cursor = self.cursor.saturating_sub(10);
            }
            _ if self.insert => return self.typed(key),
            _ => return self.normal(key),
        }
        Outcome::Continue
    }

    fn typed(&mut self, key: Key) -> Outcome {
        match key {
            // Nothing typed: nothing to keep, so Esc closes at once.
            Key::Esc if self.query.is_empty() => return Outcome::Close,
            Key::Esc => self.insert = false,
            Key::Backspace => {
                self.query.pop();
                self.refilter();
            }
            Key::Ctrl('u') => {
                self.query.clear();
                self.refilter();
            }
            Key::Ctrl('w') => {
                let t = self.query.trim_end().len();
                let cut = self.query[..t].rfind(' ').map_or(0, |i| i + 1);
                self.query.truncate(cut);
                self.refilter();
            }
            Key::Char(c) => {
                self.query.push(c);
                self.refilter();
            }
            _ => {}
        }
        Outcome::Continue
    }

    fn normal(&mut self, key: Key) -> Outcome {
        let n = self.shown.len();
        match key {
            Key::Esc | Key::Char('q') => return Outcome::Close,
            Key::Char('j') => self.cursor = (self.cursor + 1).min(n.saturating_sub(1)),
            Key::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Key::Char('g') | Key::Home => self.cursor = 0,
            Key::Char('G') | Key::End => self.cursor = n.saturating_sub(1),
            Key::Char('y') => return self.copy(),
            Key::Char('i' | 'a' | '/') => self.insert = true,
            _ => {}
        }
        Outcome::Continue
    }

    fn enter(&mut self) -> Outcome {
        let Some(&i) = self.shown.get(self.cursor) else {
            return Outcome::Continue;
        };
        match self.entries[i].run {
            Run::None => {
                self.note = Some(self.entries[i].note.clone());
                Outcome::Continue
            }
            _ => Outcome::Run(i),
        }
    }

    fn copy(&mut self) -> Outcome {
        self.current()
            .map_or(Outcome::Continue, |e| Outcome::Copy(e.copy.clone()))
    }

    /// Say how the copy of the current entry went: as the portal says its copies,
    /// `copied …` once the OSC 52 sequence is written (whether the terminal takes it
    /// cannot be seen from here), else why not.
    pub fn copied(&mut self, written: Result<(), String>) {
        let keys = self.current().map(|e| e.keys.clone()).unwrap_or_default();
        self.note = Some(match written {
            Ok(()) => format!("copied the binding of {keys}"),
            Err(e) => format!("could not copy: {e}"),
        });
    }

    /// The body lines and the line the cursor is on.
    fn body(&self, look: &Look, w: usize, narrow: bool) -> (Vec<Vec<Span<'static>>>, usize) {
        let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
        let mut cursor_line = 0;
        let key_w = self
            .shown
            .iter()
            .map(|&i| unicode_width::UnicodeWidthStr::width(self.entries[i].keys.as_str()))
            .max()
            .unwrap_or(0)
            .min(if narrow { 12 } else { 18 });
        let heading = |g: &Group| {
            let mut l = vec![Span::styled(
                g.source.heading().to_owned(),
                Style::new().add_modifier(Modifier::BOLD),
            )];
            if !narrow && !g.from.is_empty() {
                l.push(Span::styled(format!(" · {}", g.from), look.muted()));
            }
            l
        };
        let mut done: Vec<Source> = Vec::new();
        let mut at = 0;
        while at < self.shown.len() {
            let source = self.entries[self.shown[at]].source;
            done.push(source);
            if !lines.is_empty() {
                lines.push(Vec::new());
            }
            if let Some(g) = self.groups.iter().find(|g| g.source == source) {
                lines.push(heading(g));
            }
            while at < self.shown.len() && self.entries[self.shown[at]].source == source {
                let e = &self.entries[self.shown[at]];
                let on = at == self.cursor;
                if on {
                    cursor_line = lines.len();
                }
                let mut l = vec![
                    bar(
                        Sel {
                            cursor: on,
                            chosen: false,
                        },
                        look,
                    ),
                    Span::styled(pad(&e.keys, key_w), look.accent()),
                    Span::raw(format!(" {}", e.what)),
                ];
                if !narrow && !e.detail.is_empty() {
                    let right = vec![Span::styled(format!("{}   ", e.detail), look.muted())];
                    let room = w.saturating_sub(width(&right) + 2);
                    let left = fit(l, room.max(1));
                    l = spread(left, right, w);
                }
                l = fit(l, w);
                if on {
                    l = select(l, look, w);
                }
                lines.push(l);
                at += 1;
            }
        }
        // A group with nothing matching still shows, last, and says so (SurfKeys).
        for g in self.groups.iter().filter(|g| !done.contains(&g.source)) {
            if !lines.is_empty() {
                lines.push(Vec::new());
            }
            lines.push(heading(g));
            if let Some((_, what, since)) = self.loading.iter().find(|(s, _, _)| *s == g.source) {
                let mut l = vec![Span::raw(" ")];
                l.extend(crate::section::loading_spans(look, what, since.elapsed()));
                lines.push(l);
                continue;
            }
            let have = self.entries.iter().any(|e| e.source == g.source);
            let say = if !have {
                format!(" no {} keys read", g.source.name())
            } else {
                format!(" no match in {} keys", g.source.name())
            };
            lines.push(vec![Span::styled(say, look.muted())]);
        }
        (lines, cursor_line)
    }

    /// The footer: the mode, then what the keys do, widest first to go.
    fn footer(&self, look: &Look, w: usize, narrow: bool) -> Vec<Span<'static>> {
        let mode = if self.insert { " INS " } else { " NOR " };
        let mut out = vec![Span::raw(" "), badge(mode, look.theme.accent)];
        if let Some(n) = &self.note {
            out.push(Span::styled(format!(" {n}"), look.muted()));
            return fit(out, w);
        }
        let runs = self.current().is_some_and(|e| e.run != Run::None);
        let enter = match (runs, narrow) {
            (true, false) => "run it",
            (true, true) => "run",
            (false, _) => "what it does",
        };
        let esc = if self.insert && !self.query.is_empty() {
            "normal"
        } else {
            "close"
        };
        let mut pairs: Vec<(String, String)> = vec![("⏎".to_owned(), enter.to_owned())];
        if !narrow {
            pairs.push(("C-y".to_owned(), "copy the binding".to_owned()));
        }
        pairs.push(("esc".to_owned(), esc.to_owned()));
        for (k, what) in pairs {
            out.push(Span::raw("  "));
            out.push(Span::styled(k, look.accent()));
            out.push(Span::raw(format!(" {what}")));
        }
        if !narrow {
            let names: Vec<&str> = self.groups.iter().map(|g| g.source.name()).collect();
            out.push(Span::styled(
                format!("  groups: {}", names.join(" ")),
                look.muted(),
            ));
        }
        fit(out, w)
    }
}

/// Draw the menu over the whole of `area`: a frame, the search line, the groups and
/// the footer.
pub fn render_key_menu(m: &KeyMenu, look: &Look, area: Rect, buf: &mut Buffer) {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 24 || h < 6 {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: pane too small"),
            area.width,
        );
        return;
    }
    let narrow = area.width < NARROW;
    let edge = look.muted();
    let inner = w - 2;
    let (title, right) = if narrow {
        ("tde", "keys")
    } else {
        ("tde · keys", "? or :keys")
    };
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    rows.push(crate::focus::top(
        vec![Span::styled(
            title.to_owned(),
            Style::new().add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(right.to_owned(), look.muted())],
        edge,
        w,
    ));
    let total = m.entries.len();
    let mut count = Vec::new();
    // A group still being read shows a spinner here too: its own place in the list
    // is below every other group's keys.
    for (source, _, since) in &m.loading {
        count.push(Span::styled(format!("{} ", source.name()), look.muted()));
        count.push(Span::styled(
            crate::section::spinner(look.icons, since.elapsed(), look.motion()),
            look.state(tde_core::State::Working),
        ));
        count.push(Span::styled(" · ", look.muted()));
    }
    count.push(Span::styled(
        format!("{} of {total}   ", m.shown.len()),
        look.muted(),
    ));
    let q = if m.query.is_empty() {
        Span::styled("type to filter…".to_owned(), look.muted())
    } else {
        Span::raw(m.query.clone())
    };
    let search = vec![
        Span::styled(" / ", look.accent().add_modifier(Modifier::BOLD)),
        q,
    ];
    rows.push(crate::focus::side(spread(search, count, inner), edge, w));
    rows.push(crate::focus::side(Vec::new(), edge, w));
    // Body: everything between the search and the footer, with a blank above it.
    let body_h = h.saturating_sub(6);
    let (lines, at) = m.body(look, inner.saturating_sub(1), narrow);
    let skip = (at + 1).saturating_sub(body_h);
    for i in 0..body_h {
        let mut l = vec![Span::raw(" ")];
        l.extend(lines.get(skip + i).cloned().unwrap_or_default());
        rows.push(crate::focus::side(l, edge, w));
    }
    rows.push(crate::focus::side(Vec::new(), edge, w));
    rows.push(crate::focus::side(m.footer(look, inner, narrow), edge, w));
    rows.push(crate::focus::bottom(edge, w));
    for (y, row) in rows.into_iter().enumerate() {
        let y = area.y + u16::try_from(y).unwrap_or(u16::MAX);
        if y < area.y + area.height {
            buf.set_line(area.x, y, &Line::from(row), area.width);
        }
    }
}

#[cfg(test)]
mod tests;
