//! The portal's state and keys (decisions 20, 22, 23, 32, 33, 35 and 37).
//!
//! The portal opens in search (insert): typed characters go to the query. `Esc` goes
//! to normal mode, where the [`Keymap`] decides what each key does: moving, modes,
//! visual range and multi-select, letter actions, the actions menu, `?` for
//! every key and `:` for the command line. A key that starts a longer binding waits,
//! and the view shows which keys can follow (which-key).
//!
//! [`Portal::handle`] is pure: a key in, the new state and an [`Outcome`] out. An
//! action that needs the outside world (the multiplexer, `$EDITOR`, the clipboard)
//! comes back as [`Outcome::Run`] with a [`Request`] for the caller to carry out;
//! the caller reports back with [`Portal::finish`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use ratatui::layout::Rect;
use tde_core::bookmarks::{Applied, Change};
use tde_core::custom_actions::binds::{Scope, Surface as MenuSurface};
use tde_core::daterange::{Date, WeekStart, Zone};
use tde_core::history::{self, Grouping, HistoryConfig, Sort};
use tde_core::history_state::{self, Change as HistoryChange, HistoryMarks};
use tde_core::{BookmarksPane, EntityKind, HostId, ItemId, Marks, MuxKey, PreviewConfig, Target};

use crate::cmdline::{self, Surface};
use crate::cycle::{Cycle, Dir};
use crate::datepicker::{DatePicker, Outcome as PickOutcome};
use crate::entry::{Entries, Entry, HostStatus, RowKind};
use crate::history::HistoryState;
use crate::keys::{Action, Context, Group, Key, Keymap, Lookup, format_keys};
use crate::mode::Mode;
use crate::portal_feed::Part;
use crate::preview::{Preview, PreviewState, Previews, Want};
use crate::rank::{Frecency, MemoryFrecency, Search, Signals, rank};

/// vi-style input mode (decision 35).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputMode {
    /// Typing goes to the search query.
    Insert,
    /// Keys are commands.
    Normal,
    /// Normal mode with a range growing from where `v` was pressed.
    Visual,
}

/// Something the caller carries out for the portal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Switch to the row's session, or start it. The portal closes after.
    Switch(Target),
    /// Start a session named `name` in the target's directory.
    New {
        /// Where.
        target: Target,
        /// The session name.
        name: String,
    },
    /// Rename a session.
    Rename {
        /// The session.
        target: Target,
        /// The new name.
        name: String,
    },
    /// Kill these sessions. The user has confirmed.
    Kill(Vec<Target>),
    /// Open `$EDITOR` in the target's directory: on `file` when there is one (`:e
    /// <path>`), else on the directory itself. `file` may not exist yet: the editor
    /// opens it as a new file.
    Edit {
        /// The row, whose directory the editor runs in.
        target: Target,
        /// The file to open, resolved (`:e <path>`).
        file: Option<PathBuf>,
    },
    /// Copy these paths, one per line.
    CopyPath(Vec<Target>),
    /// Send text to these agents. Each agent target is read again right before its
    /// send, and skipped unless it is as it was when the line was typed: still
    /// blocked on the same ask, or still not blocked (the send guard,
    /// [`crate::cmdline::send_each`]).
    Send {
        /// The agents' rows.
        targets: Vec<Target>,
        /// What to type.
        text: String,
        /// What each target's send expects of its agent, in the same order: `None`
        /// for one that runs no agent.
        guards: Vec<Option<crate::card::Expect>>,
    },
    /// Run a multiplexer key chosen in the `?` menu.
    MuxKey(MuxKey),
    /// Open one of your actions, prepared for its row. The portal closes after.
    Open(tde_core::custom_actions::Prepared),
    /// `--multi`: the selection is the answer. The portal closes after.
    Accept(Vec<Target>),
    /// Switch to the session of a conversation's project, or create it in the
    /// conversation's directory, without resuming the agent. The portal closes
    /// after.
    OpenProject(Target),
    /// Answer a blocked agent: a choice's digit with no Enter, or a reply line then
    /// Enter. Made only after a fresh read said the agent is still blocked on what
    /// its card asked ([`Portal::checked`]).
    Answer {
        /// The agent it answers.
        agent: ItemId,
        /// The agent's pane.
        target: Target,
        /// What to type.
        text: String,
        /// Press Enter after it: a reply is a line, a choice is a key.
        enter: bool,
        /// What it answers, for the mode line: `claude in api-refactor: yes`.
        what: String,
    },
    /// Ask these hosts again, now: the feed starts each one's read over, and the
    /// portal stays open.
    RetryHosts(Vec<HostId>),
    /// Copy `text` to the clipboard; `what` names it for the mode line.
    Copy {
        /// What to copy.
        text: String,
        /// What it is: `id`, `resume command`.
        what: String,
    },
}

/// Writes a saved conversation out as markdown: the caller reads the agent's own
/// store, the portal only decides where the file goes (story tde-history-actions).
pub trait Exporter: std::fmt::Debug {
    /// The conversation `id` as markdown, with the user's `tags` in its header.
    ///
    /// # Errors
    /// Why the conversation could not be read.
    fn markdown(&self, id: &ItemId, tags: &[String]) -> Result<String, String>;

    /// The agent whose own files `path` is in, if any. The caller asks for every
    /// place an export path passes through, as written and resolved; the answer
    /// should compare against each guarded folder both as written and resolved. An
    /// export never goes there: it could replace the agent's own file.
    fn store_of(&self, _path: &std::path::Path) -> Option<String> {
        None
    }
}

/// What the caller should do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Keep going.
    Continue,
    /// Close the portal.
    Quit,
    /// Carry this out, then call [`Portal::finish`].
    Run(Request),
}

/// Which row variant to draw (decision 34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowStyle {
    /// One line: state, kind, name, state word, host, age. Used while the preview
    /// (or the actions menu in its place) shows, since that pane carries the details.
    Slim,
    /// Two lines, with the agent, host and state under the name. Used with no preview.
    Rich,
}

impl RowStyle {
    /// The style for a preview that is shown or not.
    pub const fn for_preview(shown: bool) -> Self {
        if shown { Self::Slim } else { Self::Rich }
    }
}

/// The letters the actions menu reads as its own whatever the items are: `q`
/// closes it, `j` and `k` move. An action whose `key` is one of these is given a
/// digit instead.
pub const MENU_KEYS: [char; 3] = tde_core::custom_actions::binds::MENU_KEYS;

/// The actions menu, in order, with each item's key inside the menu (decision 20).
/// The letters are `tde-core`'s, which `tde configure` keeps presets off.
pub const MENU: [(char, Action, &str); 9] = {
    use tde_core::custom_actions::binds::PORTAL_MENU_LETTERS as L;
    [
        (L[0], Action::Switch, "switch"),
        (L[1], Action::NewSession, "new session"),
        (L[2], Action::Rename, "rename"),
        (L[3], Action::Kill, "kill"),
        (L[4], Action::Edit, "$EDITOR"),
        (L[5], Action::CopyPath, "copy path"),
        (L[6], Action::Mark, "bookmark"),
        (L[7], Action::Send, "send to agent"),
        (L[8], Action::Command, "command line"),
    ]
};

/// `action` as a chord through an actions menu: `keymap`'s normal-mode actions key,
/// then the action's letter in `menu` (`a a` for send to agent in [`MENU`],
/// decision 57 as amended). `None` when the action is not in the menu or the menu
/// has no normal-mode key. The portal's `?` list and `tde keys` both list it.
pub fn menu_chord(
    keymap: &Keymap,
    menu: impl IntoIterator<Item = (char, Action)>,
    action: Action,
) -> Option<String> {
    let open = keymap.keys_for(Context::Normal, Action::Actions);
    let open = open.first()?;
    let (letter, _) = menu.into_iter().find(|(_, a)| *a == action)?;
    Some(format!("{open} {letter}"))
}

/// The keys of `action` as the `?` menu lists them: `first`'s keys, then insert
/// mode's that differ; with none, the actions key then its letter in `menu` (`a a`
/// sends to the agent, decision 57). The portal's `?` menu and `tde keys --menu`
/// both list them.
pub fn action_keys(
    keymap: &Keymap,
    first: Context,
    action: Action,
    menu: impl IntoIterator<Item = (char, Action)>,
) -> Vec<String> {
    let mut keys = keymap.keys_for(first, action);
    for k in keymap.keys_for(Context::Insert, action) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    if keys.is_empty()
        && let Some(chord) = menu_chord(keymap, menu, action)
    {
        keys.push(chord);
    }
    keys
}

/// The actions menu of a History row: its own list, not the session actions that
/// mean nothing for a saved conversation. A letter is the key History binds to the
/// action where it has one (`D`, `p`, `t`, `o`, `E`), so the menu teaches the keys.
pub const HISTORY_MENU: [(char, Action, &str); 10] = [
    ('r', Action::Switch, "resume in pane"),
    ('o', Action::OpenProject, "open project"),
    ('D', Action::Hide, "hide"),
    ('p', Action::Pin, "pin"),
    ('t', Action::Tag, "tag"),
    ('i', Action::CopyId, "copy id"),
    ('c', Action::CopyResume, "copy resume command"),
    ('E', Action::Export, "export markdown"),
    ('b', Action::Mark, "bookmark"),
    (':', Action::Command, "command line"),
];

/// What a text prompt is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptKind {
    /// The new name of the session.
    Rename,
    /// The name of a new session.
    New,
    /// Text for the agents.
    Send,
    /// The `:` command line (decision 22).
    Command,
    /// History's filter bar: `key=value` pairs.
    Filter,
    /// Tags for the History rows.
    Tag,
    /// The path to export a conversation to.
    Export,
    /// A reply to a blocked agent, typed into its pane on `⏎` ([`answer`]).
    Reply,
}

impl PromptKind {
    /// The mode-line label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rename => "RENAME",
            Self::New => "NEW",
            Self::Send => "SEND",
            Self::Command => ":",
            Self::Filter => "FILTER",
            Self::Tag => "TAG",
            Self::Export => "EXPORT",
            Self::Reply => "REPLY",
        }
    }
}

/// What a `?` menu entry runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpRun {
    /// A tde action.
    Tde(Action),
    /// A multiplexer key.
    Mux(MuxKey),
    /// One of your actions (`actions:`), run on the cursor's row.
    Mine(String),
    /// Nothing to run from here (a key after `prefix a x`, say).
    None,
}

/// What an actions menu item runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuRun {
    /// A built-in.
    Tde(Action),
    /// One of your actions, by name.
    Mine(String),
}

/// One item of the actions menu ([`Portal::menu_entries`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// Its key in the menu; `None` when none is left (Enter still runs it).
    pub key: Option<char>,
    /// What it says.
    pub label: String,
    /// What it runs.
    pub run: MenuRun,
    /// The heading of the section it starts (`menus.portal[].title`).
    pub heading: Option<String>,
}

/// One `?` menu entry (decision 23).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpItem {
    /// The heading it sits under: `tde · move`, `tmux`.
    pub group: String,
    /// The keys, as written.
    pub keys: String,
    /// What it does.
    pub what: String,
    /// What Enter runs.
    pub run: HelpRun,
}

impl HelpItem {
    /// Smart case, as `tde keys --menu` filters: `A` finds the capital key, `a`
    /// both (story tde-key-menu-case-filter).
    fn matches(&self, query: &str) -> bool {
        crate::keymenu::matches(
            &format!("{} {} {}", self.group, self.keys, self.what),
            query,
        )
    }
}

/// A panel over the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// The actions menu: in the preview's place at 80 columns and wider, a bottom
    /// sheet below that (decision 32).
    Actions {
        /// The highlighted item of [`MENU`].
        cursor: usize,
    },
    /// The `?` menu of every key, searchable.
    Help {
        /// The filter.
        query: String,
        /// The highlighted entry among the matches.
        cursor: usize,
    },
    /// Kill asks first.
    Confirm(Vec<Target>),
    /// An export would replace a file: ask first, never overwrite without it.
    Overwrite {
        /// The conversation.
        id: ItemId,
        /// The file that exists.
        path: String,
    },
    /// A one-line text prompt in the mode line.
    Prompt {
        /// What for.
        kind: PromptKind,
        /// The text so far.
        text: String,
        /// The rows it applies to.
        targets: Vec<Target>,
    },
}

/// What a mouse click landed on (decision 37). The view records these as it draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hit {
    /// A row, by its place in the list.
    Row(usize),
    /// A mode tab.
    Tab(Mode),
    /// An item of [`MENU`].
    Menu(usize),
    /// The kill card's answer: `true` kills.
    Confirm(bool),
    /// A `?` menu entry, by its place among the matches.
    Help(usize),
    /// A day of History's week strip.
    Day(Date),
}

/// Which preview a row gets (decision 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewKind {
    /// A live session: its focused pane's screen and its windows and panes.
    Session,
    /// A live pane (a bookmarked pane or window): its screen.
    Pane,
    /// A live agent: its screen, state, message and time in state.
    Agent,
    /// A saved conversation: History's preview.
    Conversation,
    /// A project: its VCS summary and README.
    Project,
    /// A bookmark: its target's preview (a directory's).
    Bookmark,
}

/// The preview of the row under the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// The row.
    pub entry: Entry,
    /// Which preview it gets.
    pub kind: PreviewKind,
    /// What to read for it: a screen, a project, a command. `None` when there is
    /// nothing to read (a conversation's preview is in the row; a cached row).
    pub want: Option<Want>,
}

/// `argv` with `{id}`, `{name}`, `{path}` and `{host}` replaced by the row's. Each
/// argument stays one argument: nothing is split or read by a shell.
fn fill(argv: &[String], e: &Entry) -> Vec<String> {
    argv.iter()
        .map(|a| {
            a.replace("{id}", e.id.as_str())
                .replace("{name}", &e.name)
                .replace("{path}", e.path.as_deref().unwrap_or(""))
                .replace("{host}", e.host.as_str())
        })
        .collect()
}

/// A source of the current time, in seconds since the Unix epoch.
struct Clock(Box<dyn Fn() -> i64>);

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

/// The portal.
#[derive(Debug)]
pub struct Portal {
    /// Your actions (`actions:`) and git's answers for them, read off this thread;
    /// those the actions menu offers for the cursor's row, read when the menu opens
    /// and again when git answers.
    prober: crate::custom::Prober,
    offered: Vec<crate::custom::Offered>,
    /// An action run before git had answered for its row: run once it has.
    pending_run: Option<(String, tde_core::custom_actions::Context, String)>,
    entries: Entries,
    mode: Mode,
    input: InputMode,
    query: String,
    order: Vec<usize>,
    /// Whether the preview shows: `preview.show`, then `C-/` (`tde:preview`). A
    /// portal with no preview source draws none, and this alone picks the row
    /// style (tests).
    pub preview: bool,
    preview_config: PreviewConfig,
    current: Option<ItemId>,
    viewed: HashSet<ItemId>,
    /// Each project's startup command, by `(name, directory)`, for its preview.
    startups: HashMap<(String, String), String>,
    frecency: Box<dyn FrecencyDebug>,
    /// The `:` line being typed, with its place in the history and completion.
    cmd: cmdline::LineEdit,
    /// The command line's history, shared with the nav and `tde cmd`.
    cmd_history: cmdline::History,
    /// Where `:e` completes paths from: the disk, or the sample's tree (`--fake`).
    cmd_files: cmdline::files::Files,
    /// The last directory `:e` listed, kept across the frames of one `:` line.
    cmd_listings: cmdline::files::Listings,
    now: i64,
    live_window: i64,
    clock: Option<Clock>,
    search: Search,
    /// What each tab holds under the typed query: the rows of that mode the query
    /// matches. Empty while no query is typed (the tabs then count the default list).
    matched: Vec<(Mode, usize)>,
    keymap: Keymap,
    cursor: usize,
    /// The first row drawn; the view keeps the cursor in sight.
    pub(crate) top: usize,
    selected: Vec<ItemId>,
    anchor: Option<usize>,
    pending: Vec<Key>,
    arg_for: Option<Action>,
    overlay: Option<Overlay>,
    flash: Option<String>,
    /// The flash is a quiet state note (`preview hidden`), not news: drawn muted.
    flash_quiet: bool,
    multi: bool,
    mux_keys: Vec<MuxKey>,
    pane: BookmarksPane,
    marks: Marks,
    marks_path: Option<PathBuf>,
    previews: PreviewState,
    history: HistoryState,
    exporter: Option<Box<dyn Exporter>>,
    export_dir: Option<PathBuf>,
    export_label: Option<String>,
    picker: Option<DatePicker>,
    /// The first History line drawn (headers count); the view keeps the cursor in
    /// sight.
    pub(crate) history_top: usize,
    pub(crate) hits: Vec<(Rect, Hit)>,
    /// The inline card of a blocked agent ([`answer`]).
    card: answer::CardState,
    /// The attention cycle's walk ([`cycle`]).
    cycle: Cycle,
    /// The sources the rows come from, while they load ([`crate::portal_feed`]).
    parts: Vec<Part>,
    /// `--attention` with no key pressed yet: each new set of rows walks to the
    /// first that needs you again, since it may have just arrived.
    attention_wait: bool,
}

/// [`Frecency`] plus `Debug`, so [`Portal`] can derive it.
pub trait FrecencyDebug: Frecency + std::fmt::Debug {}
impl<T: Frecency + std::fmt::Debug> FrecencyDebug for T {}

const PAGE: usize = 10;

/// The bookmarks the rows already carry, for a portal given no [`Marks`] of its own.
fn marks_of(entries: &Entries) -> Marks {
    let state = entries
        .rows
        .iter()
        .filter(|e| e.pinned)
        .map(|e| tde_core::StateMark {
            name: e.name.clone(),
            target: e.id.to_string(),
            key: e.mark,
            auto: false,
        })
        .collect();
    Marks::new(&[], state).0
}

fn target(e: &Entry) -> Target {
    Target {
        id: e.id.clone(),
        name: e.name.clone(),
        path: e.path.clone(),
    }
}

/// The session a session or agent row belongs to, as a [`Target`]: what
/// [`tde_core::MuxActions::kill`] and `rename` act on. An agent row names its
/// session, so its target is the session's id, not the agent's.
fn session_target(e: &Entry) -> Option<Target> {
    if !matches!(e.row, RowKind::Session | RowKind::Agent) {
        return None;
    }
    e.session.as_ref().map(|id| Target {
        id: id.clone(),
        name: e.name.clone(),
        path: e.path.clone(),
    })
}

/// `targets` with each id once, first wins.
fn dedupe(targets: impl IntoIterator<Item = Target>) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    for t in targets {
        if !out.iter().any(|o| o.id == t.id) {
            out.push(t);
        }
    }
    out
}

/// `path` with the home directory written `~`, as the shell would show it.
fn tilde(path: &str) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let Some(home) = home.and_then(|h| h.into_string().ok()) else {
        return path.to_owned();
    };
    match path.strip_prefix(home.trim_end_matches(['/', '\\'])) {
        Some(rest) if !home.is_empty() && rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// The word being typed in a tag prompt: after the last space or comma, without a
/// leading `-` (the removal mark).
fn last_word(text: &str) -> &str {
    let w = text.rsplit([' ', ',']).next().unwrap_or("");
    w.strip_prefix('-').unwrap_or(w)
}

/// `words` as one shell line: a word with anything but letters, digits and
/// `-_./:=@%+` is single-quoted.
fn shell_line(words: &[String]) -> String {
    words
        .iter()
        .map(|w| {
            let plain = !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+".contains(c));
            if plain {
                w.clone()
            } else {
                format!("'{}'", w.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

impl Portal {
    /// A portal over `entries` at time `now`, in All mode and search, with no
    /// bookmarks pane ([`Portal::with_bookmarks_pane`] turns it on).
    pub fn new(entries: Entries, now: i64) -> Self {
        let mut p = Self {
            prober: crate::custom::Prober::new(crate::custom::Actions::default()),
            offered: Vec::new(),
            pending_run: None,
            marks: marks_of(&entries),
            entries,
            mode: Mode::All,
            input: InputMode::Insert,
            query: String::new(),
            order: Vec::new(),
            preview: false,
            preview_config: PreviewConfig::default(),
            current: None,
            viewed: HashSet::new(),
            startups: HashMap::new(),
            frecency: Box::new(MemoryFrecency::new()),
            cmd: cmdline::LineEdit::new(),
            cmd_history: cmdline::History::default(),
            cmd_files: cmdline::files::Files::Disk,
            cmd_listings: cmdline::files::Listings::default(),
            now,
            live_window: tde_core::agents::LiveWindow::DEFAULT_SECS.cast_signed(),
            clock: None,
            search: Search::new(),
            matched: Vec::new(),
            keymap: Keymap::default(),
            cursor: 0,
            top: 0,
            selected: Vec::new(),
            anchor: None,
            pending: Vec::new(),
            arg_for: None,
            overlay: None,
            flash: None,
            flash_quiet: false,
            multi: false,
            mux_keys: Vec::new(),
            pane: BookmarksPane::Hide,
            marks_path: None,
            previews: PreviewState::default(),
            history: HistoryState::new(now),
            exporter: None,
            export_dir: None,
            export_label: None,
            picker: None,
            history_top: 0,
            hits: Vec::new(),
            card: answer::CardState::default(),
            cycle: Cycle::default(),
            parts: Vec::new(),
            attention_wait: false,
        };
        p.refresh();
        p
    }

    /// Take in a new set of rows: a source arrived ([`crate::portal_feed`]). The
    /// query, the mode and the row the user moved the cursor to stay; the rows
    /// re-rank around them. A cursor no one moved stays on the first row. The
    /// bookmarks given with [`Portal::with_marks`] mark the new rows.
    pub fn set_entries(&mut self, entries: Entries) {
        // A cursor on the first row of an unscrolled list was put there by no one:
        // it stays on the first row, whatever arrives above what was first. Only a
        // cursor the user moved stays on its row.
        let at_head = self.cursor == 0 && self.top == 0;
        let keep = self
            .cursor_entry()
            .filter(|_| !at_head)
            .map(|e| e.id.clone());
        let anchor = self
            .anchor
            .and_then(|a| self.order.get(a))
            .map(|&i| self.entries.rows[i].id.clone());
        let top = self
            .order
            .get(self.top)
            .map(|&i| self.entries.rows[i].id.clone());
        self.entries = entries;
        self.order.clear();
        self.apply_marks();
        self.refresh();
        let at = |p: &Self, id: &ItemId| p.order.iter().position(|&i| p.entries.rows[i].id == *id);
        if let Some(c) = keep.as_ref().and_then(|id| at(self, id)) {
            self.cursor = c;
        } else if at_head {
            self.cursor = 0;
        }
        // The first row drawn stays where it was, so rows arriving below do not
        // scroll the list; the view still keeps the cursor in sight.
        if let Some(t) = top.as_ref().and_then(|id| at(self, id)) {
            self.top = t.min(self.cursor);
        }
        self.anchor = anchor.as_ref().and_then(|id| at(self, id));
        if self.anchor.is_none() && self.input == InputMode::Visual {
            self.input = InputMode::Normal;
        }
        self.previews.invalidate();
        if self.attention_wait {
            self.start_attention();
        }
    }

    /// Where each source of the rows stands, for the header's chips.
    pub fn set_parts(&mut self, parts: Vec<Part>) {
        self.parts = parts;
    }

    /// The sources of the rows and where each stands: empty once all are in, or
    /// for a portal given its rows whole.
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Whether a source of the rows is still loading.
    pub fn loading(&self) -> bool {
        self.parts.iter().any(|p| p.status.is_loading())
    }

    /// Whether a row's state glyph moves: an agent works (its spinner) or asks (its
    /// pulse). A cache is still.
    pub fn animating(&self) -> bool {
        self.visible().any(|e| {
            matches!(
                e.shown_state(),
                Some(tde_core::State::Working | tde_core::State::Blocked)
            )
        })
    }

    /// Replace the frecency, once what seeds it (zoxide's scores) has arrived.
    pub fn set_frecency(&mut self, frecency: impl Frecency + std::fmt::Debug + 'static) {
        self.frecency = Box::new(frecency);
        self.refresh();
    }

    /// The session the portal was opened from, once the multiplexer has said.
    pub fn set_current(&mut self, current: Option<ItemId>) {
        self.current = current;
        self.refresh();
    }

    /// The projects' startup commands, once the projects have arrived.
    pub fn set_startups(&mut self, startups: HashMap<(String, String), String>) {
        self.startups = startups;
    }

    /// The agents whose done result has been seen, once the event log is read.
    pub fn set_viewed(&mut self, viewed: HashSet<ItemId>) {
        self.viewed = viewed;
        self.refresh();
    }

    /// The multiplexer's keys for the `?` menu, once they are read.
    pub fn set_mux_keys(&mut self, keys: Vec<MuxKey>) {
        self.mux_keys = keys;
    }

    /// A new exporter, once the conversations it exports have arrived. The export
    /// directory stays.
    pub fn set_exporter(&mut self, exporter: impl Exporter + 'static) {
        self.exporter = Some(Box::new(exporter));
    }

    /// The bookmarks, resolved against the rows once every source is in. Written
    /// where [`Portal::with_marks`] said.
    pub fn set_marks(&mut self, marks: Marks) {
        self.marks = marks;
        self.apply_marks();
        self.refresh();
    }

    /// The bookmarks as they stand, made or removed in the portal included.
    pub const fn marks(&self) -> &Marks {
        &self.marks
    }

    /// With History's zone (for days and the date filter), first day of the week
    /// (`ui.week_start`) and defaults (`history.group`, `history.sort`,
    /// `history.window`). Without it History reads days in UTC from Monday.
    #[must_use]
    pub fn with_history(
        mut self,
        zone: impl Zone + 'static,
        week: WeekStart,
        config: &HistoryConfig,
    ) -> Self {
        self.history
            .configure(Box::new(zone), week, config, self.now);
        self.refresh();
        self
    }

    /// With the hidden, pinned and tagged conversations of the History state file;
    /// a change made in the portal is written to `path`. `None` keeps them in
    /// memory (`--fake`).
    #[must_use]
    pub fn with_history_marks(mut self, marks: HistoryMarks, path: Option<PathBuf>) -> Self {
        self.history.set_marks(marks, path);
        self.refresh();
        self
    }

    /// Show the export directory as `label` (`--fake`: its temp dir is named for the
    /// process, which would make every capture differ).
    #[must_use]
    pub fn with_export_label(mut self, label: impl Into<String>) -> Self {
        self.export_label = Some(label.into());
        self
    }

    /// `path` as the prompt and the overwrite card show it: the export directory as
    /// its label when it has one, else the home directory as `~`.
    pub fn shown_path(&self, path: &str) -> String {
        if let (Some(label), Some(dir)) = (&self.export_label, &self.export_dir)
            && let Some(rest) = path.strip_prefix(dir.to_string_lossy().as_ref())
            && (rest.is_empty() || rest.starts_with(['/', '\\']))
        {
            return format!("{label}{rest}");
        }
        tilde(path)
    }

    /// With a notice for the first screen (the History state file did not read),
    /// after any others.
    #[must_use]
    pub fn with_notice(mut self, notice: Option<String>) -> Self {
        if let Some(n) = notice {
            self.flash = Some(match self.flash.take() {
                Some(f) => format!("{f}; {n}"),
                None => n,
            });
        }
        self
    }

    /// With a way to read a conversation as markdown, and the directory exports
    /// go to unless the prompt says otherwise (under the XDG data dir).
    #[must_use]
    pub fn with_exporter(mut self, exporter: impl Exporter + 'static, dir: PathBuf) -> Self {
        self.exporter = Some(Box::new(exporter));
        self.export_dir = Some(dir);
        self
    }

    /// With `agents.live_window`, in seconds: how long after its last activity an
    /// ended conversation stays in the default list. 0 lists running agents only.
    #[must_use]
    pub fn with_live_window(mut self, secs: i64) -> Self {
        self.live_window = secs.max(0);
        self.refresh();
        self
    }

    /// With a clock the run loop reads on each tick, so a portal left open ages rows
    /// out of the live window and updates `(ended 12m)`. Without one, `now` stays
    /// where [`Portal::new`] put it (the demo data's fixed time).
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> i64 + 'static) -> Self {
        self.clock = Some(Clock(Box::new(clock)));
        self
    }

    /// Whether the portal reads a clock, and so wants a tick.
    pub fn ticking(&self) -> bool {
        self.clock.is_some()
    }

    /// Read the clock; when the time moved, re-rank (rows age out, notes change)
    /// keeping the cursor on its row. Returns whether it moved.
    pub fn tick(&mut self) -> bool {
        let Some(now) = self.clock.as_ref().map(|c| (c.0)()) else {
            return false;
        };
        if now == self.now {
            return false;
        }
        self.now = now;
        self.history.set_now(now);
        // The snapshot tick: live screens are read again, projects are kept, and
        // git is asked again about a row's checkout.
        self.previews.invalidate();
        self.prober.forget();
        // The visual anchor is a list position: hold it to its row across the
        // re-rank. If that row aged out, leave visual mode and say so.
        let anchor = self
            .anchor
            .and_then(|a| self.order.get(a))
            .map(|&i| self.entries.rows[i].id.clone());
        self.refresh();
        if let Some(id) = anchor {
            match self
                .order
                .iter()
                .position(|&i| self.entries.rows[i].id == id)
            {
                Some(a) => self.anchor = Some(a),
                None => {
                    self.anchor = None;
                    if self.input == InputMode::Visual {
                        self.input = InputMode::Normal;
                    }
                    self.flash = Some("the range start aged out: visual mode ended".to_owned());
                    self.flash_quiet = false;
                }
            }
        }
        true
    }

    /// The seconds an ended conversation stays listed.
    pub const fn live_window(&self) -> i64 {
        self.live_window
    }

    /// The tab's count: the rows of `mode` in the list now, the live ones, or, while a
    /// query is typed, the ones it matches ([`Portal::total`] is what it searched).
    pub fn count(&self, mode: Mode) -> usize {
        if mode == Mode::History {
            return self.entries.count(mode);
        }
        if self.query.trim().is_empty() {
            return self.entries.count_listed(mode, self.now, self.live_window);
        }
        // A typed query: the rows of the tab it matches, as the list under it shows.
        self.matched
            .iter()
            .find(|(m, _)| *m == mode)
            .map_or_else(|| self.entries.count(mode), |&(_, n)| n)
    }

    /// The rows a search of `mode` goes through: the live ones, or every one while a
    /// query is typed. The search line's `n of total` reads against it.
    pub fn total(&self, mode: Mode) -> usize {
        if mode == Mode::History || !self.query.trim().is_empty() {
            self.entries.count(mode)
        } else {
            self.entries.count_listed(mode, self.now, self.live_window)
        }
    }

    /// What each tab holds under the typed query, so the tab counts and the list
    /// under the query agree: a search that matches 3 agents reads `Agents 3`, not
    /// every saved conversation.
    fn recount(&mut self) {
        self.matched.clear();
        if self.query.trim().is_empty() {
            return;
        }
        let signals = Signals {
            current: self.current.as_ref(),
            viewed: &self.viewed,
            frecency: self.frecency.as_ref(),
            now: self.now,
            live_window: self.live_window,
        };
        for mode in Mode::ALL.into_iter().filter(|m| *m != Mode::History) {
            let n = rank(
                &self.entries.rows,
                mode,
                &self.query,
                &signals,
                &mut self.search,
            )
            .len();
            self.matched.push((mode, n));
        }
    }

    /// With a source of previews (decision 18), drawn beside, above or below the
    /// results (decision 34). Shows the preview until the config or `C-/` says not.
    #[must_use]
    pub fn with_previews(mut self, source: impl Previews + std::fmt::Debug + 'static) -> Self {
        self.previews = PreviewState::with(source);
        self.card.screens = self.previews.sibling();
        self.preview = true;
        self
    }

    /// With the preview state given whole: a test's deadline or renderer.
    #[must_use]
    pub fn with_preview_state(mut self, state: PreviewState) -> Self {
        self.card.screens = state.sibling();
        self.previews = state;
        self.preview = true;
        self
    }

    /// With the `preview:` config: layout, position, whether it shows at first, and
    /// each kind's command override.
    #[must_use]
    pub fn with_preview_config(mut self, config: PreviewConfig) -> Self {
        self.preview = config.show;
        self.preview_config = config;
        self
    }

    /// The `preview:` config.
    pub const fn preview_config(&self) -> &PreviewConfig {
        &self.preview_config
    }

    /// Whether a preview source is set: without one the view draws no preview.
    pub fn has_previews(&self) -> bool {
        self.previews.has_source()
    }

    /// What the preview of the row under the cursor shows, and what it reads
    /// (decision 18). `None` with no rows.
    pub fn preview_subject(&self) -> Option<Subject> {
        let e = self.cursor_entry()?.clone();
        let kind = match (e.row, &e.target) {
            (RowKind::Session, _) => PreviewKind::Session,
            (RowKind::Agent, _) => PreviewKind::Agent,
            (RowKind::Conversation, _) => PreviewKind::Conversation,
            (RowKind::Project, _) => PreviewKind::Project,
            (RowKind::Bookmark, Some((_, EntityKind::Pane | EntityKind::Window))) => {
                PreviewKind::Pane
            }
            (RowKind::Bookmark, _) => PreviewKind::Bookmark,
        };
        let c = &self.preview_config;
        let over = match e.row {
            RowKind::Session => c.session.argv(),
            RowKind::Agent => c.agent.argv(),
            RowKind::Conversation => c.conversation.argv(),
            RowKind::Project => c.project.argv(),
            RowKind::Bookmark if kind == PreviewKind::Pane => {
                c.bookmark.argv().or_else(|| c.pane.argv())
            }
            RowKind::Bookmark => c.bookmark.argv(),
        };
        // A host that is down has only its cache: nothing live to read.
        let live = !e.cached();
        let want = if let Some(argv) = over {
            Some(Want::Command {
                argv: fill(argv, &e),
                live: matches!(
                    kind,
                    PreviewKind::Session | PreviewKind::Agent | PreviewKind::Pane
                ),
            })
        } else {
            match kind {
                PreviewKind::Session if live => e
                    .session
                    .clone()
                    .or_else(|| Some(e.id.clone()))
                    .map(Want::Screen),
                PreviewKind::Agent if live => e
                    .pane
                    .clone()
                    .or_else(|| e.session.clone())
                    .map(Want::Screen),
                PreviewKind::Pane if live => e.target.clone().map(|(t, _)| Want::Screen(t)),
                PreviewKind::Project | PreviewKind::Bookmark => e.path.clone().map(Want::Project),
                _ => None,
            }
        };
        Some(Subject {
            entry: e,
            kind,
            want,
        })
    }

    /// What the preview source has for `want` now; the first ask reads it on a
    /// worker thread. `None` with no source.
    pub fn preview_of(&mut self, want: &Want) -> Option<Preview<'_>> {
        self.previews.get(want)
    }

    /// How long until the live preview on screen should be read again: the loop
    /// wakes for it. `None` when nothing live shows.
    pub fn preview_due(&self) -> Option<std::time::Duration> {
        let shown = self.preview.then(|| self.previews.due()).flatten();
        [shown, self.card.screens.due()].into_iter().flatten().min()
    }

    /// Take in finished previews and give up on late ones; once per frame.
    pub fn preview_tick(&mut self) {
        self.previews.tick();
        self.card.screens.tick();
        self.probe_tick();
    }

    /// Whether a preview, a card's screen or an answer's fresh read is still out:
    /// the caller should redraw soon.
    pub fn preview_busy(&self) -> bool {
        self.previews.busy()
            || self.card.screens.busy()
            || self.checking()
            || self.prober.busy()
            || self.pending_run.is_some()
    }

    /// Record that `req` opened its rows: a visit for each, at `at` (seconds since
    /// the Unix epoch). The caller reports it only when the request succeeded, so a
    /// switch that failed is not history.
    pub fn record_visits(&mut self, req: &Request, at: i64) {
        let targets: &[Target] = match req {
            Request::Switch(t) | Request::New { target: t, .. } | Request::OpenProject(t) => {
                std::slice::from_ref(t)
            }
            Request::Accept(ts) => ts,
            _ => return,
        };
        for t in targets {
            // A project opened from a conversation may be one tde has no row for
            // (its id is made up): that is not a visit to anything.
            if matches!(req, Request::OpenProject(_))
                && !self.entries.rows.iter().any(|e| e.id == t.id)
            {
                continue;
            }
            self.frecency.visit(&t.id, at);
        }
    }

    /// With an open history.
    #[must_use]
    pub fn with_frecency(mut self, frecency: impl Frecency + std::fmt::Debug + 'static) -> Self {
        self.frecency = Box::new(frecency);
        self.refresh();
        self
    }

    /// With the session the portal was opened from, which ranks last.
    #[must_use]
    pub fn with_current(mut self, current: Option<ItemId>) -> Self {
        self.current = current;
        self.refresh();
        self
    }

    /// With the projects' startup commands, by `(name, directory)` as sesh and the
    /// projects config name them: a project's preview shows its own, so two names on
    /// one directory tell apart by what they run.
    #[must_use]
    pub fn with_startups(mut self, startups: HashMap<(String, String), String>) -> Self {
        self.startups = startups;
        self
    }

    /// The startup command of the project `name` in `dir`, if it has one.
    pub fn startup_of(&self, name: &str, dir: &str) -> Option<&str> {
        self.startups
            .get(&(name.to_owned(), dir.to_owned()))
            .map(String::as_str)
    }

    /// With the agents whose done result has been seen, by agent item id (from the
    /// event log). A session row counts as viewed when its lead agent is.
    #[must_use]
    pub fn with_viewed(mut self, viewed: HashSet<ItemId>) -> Self {
        self.viewed = viewed;
        self.refresh();
        self
    }

    /// Starting in `mode` (`tde portal --mode`).
    #[must_use]
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self.refresh();
        self
    }

    /// Starting in normal mode instead of search (`tde portal --start normal`).
    #[must_use]
    pub const fn with_normal_start(mut self) -> Self {
        self.input = InputMode::Normal;
        self
    }

    /// Whether the bookmarks pane shows beside the results (`--no-bookmarks` is
    /// [`BookmarksPane::Hide`]).
    #[must_use]
    pub const fn with_bookmarks_pane(mut self, pane: BookmarksPane) -> Self {
        self.pane = pane;
        self
    }

    /// With these bookmarks. A bookmark made or removed in the portal is written to
    /// `path`, the per-machine state file; `None` keeps them in memory (`--fake`).
    /// `notices` (a mark that moved because config took its letter) show once, on the
    /// first screen.
    #[must_use]
    pub fn with_marks(mut self, marks: Marks, path: Option<PathBuf>, notices: &[String]) -> Self {
        self.marks = marks;
        self.marks_path = path;
        self.flash = (!notices.is_empty()).then(|| notices.join("; "));
        self.apply_marks();
        self.refresh();
        self
    }

    /// The bookmarks pane setting.
    pub const fn bookmarks_pane(&self) -> BookmarksPane {
        self.pane
    }

    /// With this keymap instead of the vi preset.
    #[must_use]
    pub fn with_keymap(mut self, keymap: Keymap) -> Self {
        self.keymap = keymap;
        self
    }

    /// `--multi`: Enter answers with the selection instead of switching.
    #[must_use]
    pub const fn with_multi(mut self, multi: bool) -> Self {
        self.multi = multi;
        self
    }

    /// With the multiplexer's keys, for the `?` menu.
    #[must_use]
    pub fn with_mux_keys(mut self, keys: Vec<MuxKey>) -> Self {
        self.mux_keys = keys;
        self
    }

    fn refresh(&mut self) {
        // The agent that leads a session row depends on which results were seen.
        self.entries.relead(&self.viewed);
        self.recount();
        let keep = self.cursor_entry().map(|e| e.id.clone());
        if self.mode == Mode::History {
            self.order = self.history.arrange(&self.entries, &self.query);
            self.cursor = keep
                .and_then(|id| {
                    self.order
                        .iter()
                        .position(|&i| self.entries.rows[i].id == id)
                })
                .unwrap_or(0);
            self.clamp();
            return;
        }
        let signals = Signals {
            current: self.current.as_ref(),
            viewed: &self.viewed,
            frecency: self.frecency.as_ref(),
            now: self.now,
            live_window: self.live_window,
        };
        self.order = rank(
            &self.entries.rows,
            self.mode,
            &self.query,
            &signals,
            &mut self.search,
        );
        // Typing re-ranks: the best match is selected. Other changes (a bookmark,
        // a kill) keep the cursor on its row when it is still there.
        self.cursor = keep
            .and_then(|id| {
                self.order
                    .iter()
                    .position(|&i| self.entries.rows[i].id == id)
            })
            .unwrap_or(0);
        self.clamp();
    }

    /// After the query or mode changes: re-rank and select the best row.
    fn requery(&mut self) {
        self.refresh();
        self.cursor = 0;
        self.top = 0;
        self.history_top = 0;
    }

    fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.order.len().saturating_sub(1));
        if let Some(a) = self.anchor {
            self.anchor = Some(a.min(self.order.len().saturating_sub(1)));
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.anchor = None;
        if self.input == InputMode::Visual {
            self.input = InputMode::Normal;
        }
        self.requery();
    }

    /// The hosts `C-r` asks again: the one the cursor row is on, when it is a host
    /// other than this machine, else every host that is down.
    fn hosts_to_retry(&self) -> Vec<HostId> {
        let remote = |h: &HostId| {
            self.entries
                .hosts
                .iter()
                .any(|i| &i.id == h && i.status != HostStatus::Local)
        };
        if let Some(e) = self.cursor_entry()
            && remote(&e.host)
        {
            return vec![e.host.clone()];
        }
        self.entries
            .hosts_with(HostStatus::Down)
            .map(|h| h.id.clone())
            .collect()
    }

    fn cursor_entry(&self) -> Option<&Entry> {
        self.order.get(self.cursor).map(|&i| &self.entries.rows[i])
    }

    fn visual_range(&self) -> Option<(usize, usize)> {
        self.anchor
            .map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    /// Whether the row at `index` in the list is selected (toggled or in the range).
    pub fn is_selected(&self, index: usize) -> bool {
        if let Some((lo, hi)) = self.visual_range()
            && (lo..=hi).contains(&index)
        {
            return true;
        }
        self.order
            .get(index)
            .is_some_and(|&i| self.selected.contains(&self.entries.rows[i].id))
    }

    /// The rows an action applies to: the selection in list order, else the cursor's
    /// row.
    pub fn targets(&self) -> Vec<Target> {
        self.chosen().into_iter().map(target).collect()
    }

    /// The rows behind [`Portal::targets`].
    fn chosen(&self) -> Vec<&Entry> {
        let mut out: Vec<&Entry> = (0..self.order.len())
            .filter(|&i| self.is_selected(i))
            .map(|i| &self.entries.rows[self.order[i]])
            .collect();
        // Selected rows hidden by the query or mode still count.
        for id in &self.selected {
            if !out.iter().any(|e| &e.id == id)
                && let Some(e) = self.entries.rows.iter().find(|e| &e.id == id)
            {
                out.push(e);
            }
        }
        if out.is_empty() {
            out.extend(self.cursor_entry());
        }
        out
    }

    /// How many rows are selected.
    pub fn selection_len(&self) -> usize {
        let range = self.visual_range().map_or(0, |(lo, hi)| hi - lo + 1);
        let outside = self
            .selected
            .iter()
            .filter(|id| {
                !self.visual_range().is_some_and(|(lo, hi)| {
                    (lo..=hi).any(|i| self.entries.rows[self.order[i]].id == **id)
                })
            })
            .count();
        range + outside
    }

    fn commit_visual(&mut self) {
        if let Some((lo, hi)) = self.visual_range() {
            for i in lo..=hi {
                let id = self.entries.rows[self.order[i]].id.clone();
                if !self.selected.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
        self.anchor = None;
        self.input = InputMode::Normal;
    }

    fn toggle_cursor(&mut self) {
        let Some(id) = self.cursor_entry().map(|e| e.id.clone()) else {
            return;
        };
        if let Some(pos) = self.selected.iter().position(|s| *s == id) {
            self.selected.remove(pos);
        } else {
            self.selected.push(id);
        }
    }

    fn step(&mut self, delta: isize) {
        let n = self.order.len();
        if n == 0 {
            return;
        }
        self.cursor = self.cursor.saturating_add_signed(delta).min(n - 1);
    }

    /// The sessions behind the chosen session and agent rows, each once: a session
    /// and its own agent row are one session to kill or rename.
    fn kill_targets(&self) -> Vec<Target> {
        dedupe(self.chosen().into_iter().filter_map(session_target))
    }

    /// The chosen rows that run an agent, each once.
    fn agent_targets(&self) -> Vec<Target> {
        dedupe(
            self.chosen()
                .into_iter()
                .filter(|e| {
                    matches!(e.row, RowKind::Session | RowKind::Agent) && e.program.is_some()
                })
                .map(target),
        )
    }

    fn prompt(&mut self, kind: PromptKind, text: String, targets: Vec<Target>) -> Outcome {
        self.overlay = Some(Overlay::Prompt {
            kind,
            text,
            targets,
        });
        Outcome::Continue
    }

    /// The item a row's bookmark points at: the row's own id, or for a bookmark
    /// that has a row of its own, the item the bookmark names.
    fn mark_target(&self, e: &Entry) -> String {
        if e.row == RowKind::Bookmark
            && let Some(m) = e.mark.and_then(|c| self.marks.holder(c))
        {
            // The id it has now, not the stored one: after a restart or a re-key
            // the stored id names nothing, or another item.
            return self.marks.target(&m).to_owned();
        }
        e.id.to_string()
    }

    /// Bring the rows' marks in line with `self.marks` after a change.
    fn apply_marks(&mut self) {
        for e in &mut self.entries.rows {
            if e.row == RowKind::Bookmark {
                continue;
            }
            let m = self.marks.for_target(e.id.as_str());
            e.pinned = m.is_some();
            e.mark = m.and_then(|m| m.key);
        }
        // A bookmark row of its own goes when its bookmark does.
        self.history.invalidate();
        let marks = &self.marks;
        let stays = |e: &Entry| {
            e.row != RowKind::Bookmark || e.mark.is_some_and(|c| marks.holder(c).is_some())
        };
        // `order` holds row indices: map them past the rows that go, or the refresh
        // that follows reads past the end (or the wrong row).
        let mut next = 0;
        let moved: Vec<Option<usize>> = self
            .entries
            .rows
            .iter()
            .map(|e| {
                stays(e).then(|| {
                    next += 1;
                    next - 1
                })
            })
            .collect();
        self.entries.rows.retain(stays);
        self.order = self
            .order
            .iter()
            .filter_map(|&i| moved.get(i).copied().flatten())
            .collect();
        self.clamp();
        self.entries.has_bookmarks = !self.marks.all().is_empty();
    }

    fn bookmark(&mut self, letter: Option<char>) {
        let Some(&i) = self.order.get(self.cursor) else {
            return;
        };
        let name = self.entries.rows[i].name.clone();
        let target = self.mark_target(&self.entries.rows[i]);
        let removing = letter.is_none() && self.entries.rows[i].pinned;
        // Read before the change: a bookmark in the config stays, and says so.
        let in_config = self
            .marks
            .for_target(&target)
            .is_some_and(|m| m.from_config);
        let change = if removing {
            Change::Remove { target: &target }
        } else {
            Change::Assign {
                target: &target,
                name: &name,
                letter,
            }
        };
        // Written under a lock on the re-read file, so another portal's bookmarks
        // are kept.
        let done = self.marks.apply(self.marks_path.as_deref(), &change);
        self.flash = Some(match done {
            Ok(Applied::Removed(true)) => format!("removed the bookmark on {name}"),
            Ok(Applied::Removed(false)) if in_config => {
                format!("{name} is bookmarked in the config: remove it there")
            }
            // Another portal took it off first: there is nothing left to remove.
            Ok(Applied::Removed(false)) => format!("{name} was not bookmarked"),
            // The letter first: on a narrow bar the end is what gets cut.
            Ok(Applied::Assigned(a)) => match a.moved {
                Some((other, Some(to))) => {
                    format!("'{} bookmarked {name}; {other} moved to '{to}", a.key)
                }
                Some((other, None)) => format!(
                    "'{} bookmarked {name}; {other} lost its letter (all are taken)",
                    a.key
                ),
                None => format!("'{} bookmarked {name}", a.key),
            },
            Err(e) => e.to_string(),
        });
        self.apply_marks();
        self.refresh();
    }

    fn jump(&mut self, c: char) -> Outcome {
        if let Some(e) = self.entries.rows.iter().find(|e| e.mark == Some(c)) {
            return Outcome::Run(Request::Switch(target(e)));
        }
        self.flash = Some(match self.marks.holder(c) {
            Some(m) => format!("'{c} is {}, which is not here now", m.name),
            None => format!("no bookmark on '{c}"),
        });
        Outcome::Continue
    }

    /// Do `action`, as its key would.
    pub fn act(&mut self, action: Action) -> Outcome {
        let none = |p: &mut Self| {
            p.flash = Some(format!("no {} here", p.mode.noun()));
            Outcome::Continue
        };
        match action {
            Action::Switch => {
                if self.multi {
                    let t = self.targets();
                    return if t.is_empty() {
                        none(self)
                    } else {
                        Outcome::Run(Request::Accept(t))
                    };
                }
                return match self.cursor_entry() {
                    Some(e) => Outcome::Run(Request::Switch(target(e))),
                    None => none(self),
                };
            }
            Action::NewSession => {
                return match self.cursor_entry() {
                    Some(e) => {
                        let name = e.name.clone();
                        let t = vec![target(e)];
                        self.prompt(PromptKind::New, name, t)
                    }
                    None => none(self),
                };
            }
            Action::Rename => {
                let t = self.kill_targets();
                return match t.first() {
                    Some(first) => {
                        let name = first.name.clone();
                        self.prompt(PromptKind::Rename, name, t[..1].to_vec())
                    }
                    None => {
                        self.flash = Some("rename: select a session".to_owned());
                        Outcome::Continue
                    }
                };
            }
            Action::RetryHosts => {
                let hosts = self.hosts_to_retry();
                if hosts.is_empty() {
                    self.flash = Some("no host to ask again".to_owned());
                } else {
                    return Outcome::Run(Request::RetryHosts(hosts));
                }
            }
            Action::Kill => {
                let t = self.kill_targets();
                if t.is_empty() {
                    self.flash = Some("kill: select a session".to_owned());
                } else {
                    self.overlay = Some(Overlay::Confirm(t));
                }
            }
            Action::KillNow => {
                let t = self.kill_targets();
                match t.len() {
                    0 => self.flash = Some("kill: select a session".to_owned()),
                    // One slip on a selection must not kill them all: several ask.
                    1 => return Outcome::Run(Request::Kill(t)),
                    _ => self.overlay = Some(Overlay::Confirm(t)),
                }
            }
            Action::Edit => {
                return match self.cursor_entry() {
                    Some(e) if e.path.is_some() => Outcome::Run(Request::Edit {
                        target: target(e),
                        file: None,
                    }),
                    Some(e) => {
                        self.flash = Some(format!("{} has no directory", e.name));
                        Outcome::Continue
                    }
                    None => none(self),
                };
            }
            Action::CopyPath => {
                let t: Vec<Target> = self
                    .targets()
                    .into_iter()
                    .filter(|t| t.path.is_some())
                    .collect();
                if t.is_empty() {
                    self.flash = Some("no path to copy".to_owned());
                } else {
                    return Outcome::Run(Request::CopyPath(t));
                }
            }
            Action::Mark => self.bookmark(None),
            Action::Send => {
                let t = self.agent_targets();
                if t.is_empty() {
                    self.flash = Some("send: select an agent".to_owned());
                } else {
                    return self.prompt(PromptKind::Send, String::new(), t);
                }
            }
            Action::Command => {
                let t = self.targets();
                self.cmd = cmdline::LineEdit::new();
                // A new line reads the disk afresh: what changed since the last is seen.
                self.cmd_listings = cmdline::files::Listings::default();
                return self.prompt(PromptKind::Command, String::new(), t);
            }
            Action::MarkAs | Action::Jump => self.arg_for = Some(action),
            Action::Down => self.step(1),
            Action::Up => self.step(-1),
            Action::Top => self.cursor = 0,
            Action::Bottom => self.cursor = self.order.len().saturating_sub(1),
            Action::PageDown => self.step(PAGE.cast_signed()),
            Action::PageUp => self.step(-PAGE.cast_signed()),
            Action::AttentionNext => {
                self.attention(Dir::Next);
            }
            Action::AttentionPrev => {
                self.attention(Dir::Prev);
            }
            Action::NextMode => self.set_mode(self.mode.next()),
            Action::PrevMode => self.set_mode(self.mode.prev()),
            Action::ModeAll => self.set_mode(Mode::All),
            Action::ModeSessions => self.set_mode(Mode::Sessions),
            Action::ModeAgents => self.set_mode(Mode::Agents),
            Action::ModeProjects => self.set_mode(Mode::Projects),
            Action::ModeBookmarks => self.set_mode(Mode::Bookmarks),
            Action::ModeHistory => self.set_mode(Mode::History),
            Action::OpenProject
            | Action::Hide
            | Action::Pin
            | Action::Tag
            | Action::CopyId
            | Action::CopyResume
            | Action::Export => return self.history_row(action),
            Action::PrevDay
            | Action::NextDay
            | Action::PrevWeek
            | Action::NextWeek
            | Action::ClearDay
            | Action::CycleGroup
            | Action::PrevGroup
            | Action::CycleSort
            | Action::PickDate
            | Action::FilterBar
            | Action::FilterAgent
            | Action::FilterProject
            | Action::ClearFilters => return self.history_act(action),
            Action::Visual => {
                if self.anchor.is_some() {
                    self.commit_visual();
                } else if !self.order.is_empty() {
                    self.anchor = Some(self.cursor);
                    self.input = InputMode::Visual;
                }
            }
            Action::Toggle => {
                if self.anchor.is_some() {
                    self.commit_visual();
                } else {
                    self.toggle_cursor();
                }
            }
            Action::ToggleDown => {
                self.toggle_cursor();
                self.step(1);
            }
            Action::ToggleUp => {
                self.toggle_cursor();
                self.step(-1);
            }
            Action::Search => {
                self.anchor = None;
                self.input = InputMode::Insert;
            }
            Action::Normal => self.input = InputMode::Normal,
            Action::ClearQuery => {
                self.query.clear();
                self.requery();
            }
            Action::DeleteChar => {
                self.query.pop();
                self.requery();
            }
            Action::Actions => {
                if self.order.is_empty() {
                    return none(self);
                }
                // The menu says pin or unpin, hide or unhide: from the file as
                // another portal may have left it.
                if self.mode == Mode::History {
                    self.history.reload();
                    self.refresh();
                }
                self.offered = self.offer();
                self.overlay = Some(Overlay::Actions { cursor: 0 });
            }
            Action::Help => {
                self.overlay = Some(Overlay::Help {
                    query: String::new(),
                    cursor: 0,
                });
            }
            Action::TogglePreview => {
                self.preview = !self.preview;
                self.flash = Some(
                    if self.preview {
                        "preview shown"
                    } else {
                        "preview hidden"
                    }
                    .to_owned(),
                );
                self.flash_quiet = true;
            }
            Action::Back => {
                if self.anchor.is_some() {
                    self.anchor = None;
                    self.input = InputMode::Normal;
                } else if !self.selected.is_empty() {
                    self.selected.clear();
                } else {
                    return Outcome::Quit;
                }
            }
            Action::Quit => return Outcome::Quit,
        }
        Outcome::Continue
    }

    /// Handle one key.
    pub fn handle(&mut self, key: Key) -> Outcome {
        // A key of the user's: the attention walk no longer follows new rows.
        self.attention_wait = false;
        if key == Key::Ctrl('c') {
            // C-c cancels a reply, an answer being checked or one waiting for its
            // second press, or an action waiting on git; with none of them it closes.
            if self.cancel_pending_run() {
                return Outcome::Continue;
            }
            if let Some(said) = self.cancel_answer() {
                self.flash = Some(said);
                self.flash_quiet = false;
                return Outcome::Continue;
            }
            return Outcome::Quit;
        }
        self.flash = None;
        self.flash_quiet = false;
        // Esc cancels an action waiting on git. It still closes what it closes (the
        // actions menu reopened, say); with nothing open, that is all it does.
        if key == Key::Esc
            && self.cancel_pending_run()
            && self.picker.is_none()
            && self.overlay.is_none()
        {
            return Outcome::Continue;
        }
        if let Some(picker) = self.picker.as_mut() {
            picker.key(key);
            match picker.outcome() {
                PickOutcome::Open => {}
                PickOutcome::Picked(range) => {
                    self.picker = None;
                    self.history.set_range(range);
                    self.flash = Some(format!("date: {}", range.describe(self.history.today())));
                    self.requery();
                }
                PickOutcome::Cancelled => self.picker = None,
            }
            return Outcome::Continue;
        }
        if self.overlay.is_some() {
            return self.handle_overlay(key);
        }
        if let Some(a) = self.arg_for.take() {
            return match (a, key) {
                (Action::MarkAs, Key::Char(c)) if c.is_ascii_alphabetic() => {
                    self.bookmark(Some(c));
                    Outcome::Continue
                }
                (Action::Jump, Key::Char(c)) => self.jump(c),
                _ => Outcome::Continue,
            };
        }
        let ctx = self.context();
        // A blocked agent's card takes its keys first, in normal mode only: in
        // search a digit is typed.
        if self.pending.is_empty()
            && self.input == InputMode::Normal
            && let Some(out) = self.card_key(key)
        {
            return out;
        }
        // A key of yours (`keys.normal: {G: lazygit}`, a `bind:` with scope portal)
        // runs its action on the cursor's row, in normal mode.
        if self.pending.is_empty()
            && ctx == Context::Normal
            && let Some(name) = self
                .prober
                .actions()
                .key_action(Scope::Portal, key)
                .map(str::to_owned)
        {
            return self.run_action(&name);
        }
        self.pending.push(key);
        match self.keymap.lookup(ctx, &self.pending) {
            Lookup::Run(a) => {
                self.pending.clear();
                self.act(a)
            }
            Lookup::Pending(_) => Outcome::Continue,
            Lookup::None => {
                let typed = self.pending.len() == 1 && ctx == Context::Insert;
                // `]` alone once changed the tab: say what it starts now (not on
                // Esc, which only lets go of it). Short, to fit 42 columns.
                if ctx != Context::Insert
                    && let [Key::Char(b @ (']' | '[')), second] = self.pending.as_slice()
                    && *second != Key::Esc
                {
                    self.flash = Some(format!("{b}t tab · {b}a needs you"));
                }
                self.pending.clear();
                if let (true, Key::Char(c)) = (typed, key) {
                    self.query.push(c);
                    self.requery();
                }
                Outcome::Continue
            }
        }
    }

    /// The `?` menu's entries that match `query`; when it is one key, the ones bound
    /// to it first ([`crate::keymenu::order`]).
    fn help_matches(&self, query: &str) -> Vec<HelpItem> {
        let found: Vec<HelpItem> = self
            .help_items()
            .into_iter()
            .filter(|h| h.matches(query))
            .collect();
        crate::keymenu::order(found, |h| h.group.clone(), |h| h.keys.clone(), query)
    }

    /// Every `?` menu entry: tde's keys by group, then the multiplexer's. The keys are
    /// those of the tab it is opened on. In History its own group comes first and the
    /// normal keys it shadows are left out, so `A` shows as the agent filter there.
    /// Elsewhere History's own keys are left out, so `A` shows only as the Agents tab.
    pub fn help_items(&self) -> Vec<HelpItem> {
        let mut out: Vec<HelpItem> = Vec::new();
        let mut groups: Vec<Group> = Action::ALL.iter().map(|a| a.group()).collect();
        groups.dedup();
        let first = if self.mode == Mode::History {
            if let Some(i) = groups.iter().position(|g| *g == Group::History) {
                let history = groups.remove(i);
                groups.insert(0, history);
            }
            Context::History
        } else {
            Context::Normal
        };
        let menu: Vec<(char, Action)> = self.menu().into_iter().map(|(k, a, _)| (k, a)).collect();
        for g in groups {
            for a in Action::ALL.iter().filter(|a| a.group() == g) {
                let keys = action_keys(&self.keymap, first, *a, menu.iter().copied());
                if keys.is_empty() {
                    continue;
                }
                let suffix = if a.takes_char() { " {letter}" } else { "" };
                out.push(HelpItem {
                    group: format!("tde · {}", g.label()),
                    keys: keys
                        .iter()
                        .map(|k| format!("{k}{suffix}"))
                        .collect::<Vec<_>>()
                        .join("  "),
                    what: a.what().to_owned(),
                    run: HelpRun::Tde(*a),
                });
            }
        }
        let actions = self.prober.actions();
        for (scope, keys) in [
            (Scope::Portal, String::new()),
            (Scope::Global, "prefix a x ".to_owned()),
            (Scope::Root, String::new()),
        ] {
            for b in actions.keys_in(scope) {
                out.push(HelpItem {
                    group: "tde · your actions".to_owned(),
                    keys: format!("{keys}{}", b.key),
                    what: match scope {
                        Scope::Portal => format!("run {} on the row", b.action),
                        Scope::Root => format!("run {} on the pane (no prefix)", b.action),
                        _ => format!("run {} on the pane", b.action),
                    },
                    run: if scope == Scope::Portal {
                        HelpRun::Mine(b.action.clone())
                    } else {
                        HelpRun::None
                    },
                });
            }
        }
        for k in &self.mux_keys {
            out.push(HelpItem {
                group: k.mux.clone(),
                keys: k.keys.clone(),
                what: k.action.clone(),
                run: HelpRun::Mux(k.clone()),
            });
        }
        out
    }

    /// `action` as a chord through the actions menu, the normal-mode actions key and
    /// then the action's letter in the menu (`a a` for send to agent, decision 57
    /// as amended). `None` when the action is not in the menu or the menu has no
    /// normal-mode key.
    pub fn menu_chord(&self, action: Action) -> Option<String> {
        menu_chord(
            &self.keymap,
            self.menu().into_iter().map(|(k, a, _)| (k, a)),
            action,
        )
    }

    /// The built-in items of the actions menu for the cursor row: History's own
    /// list in History, else the session actions ([`MENU`]) that `menus.portal`
    /// keeps, in its order. A hidden or pinned row offers to undo.
    pub fn menu(&self) -> Vec<(char, Action, String)> {
        if self.mode != Mode::History {
            return self
                .prober
                .actions()
                .menu(MenuSurface::Portal)
                .iter()
                .flat_map(|s| s.items.iter())
                .filter_map(|n| MENU.iter().find(|(_, a, _)| a.name() == n))
                .map(|(k, a, l)| (*k, *a, (*l).to_owned()))
                .collect();
        }
        let hidden = self.all_marked(|m| m.hidden);
        let pinned = self.all_marked(|m| m.pinned);
        HISTORY_MENU
            .iter()
            .map(|(k, a, l)| {
                let label = match a {
                    Action::Hide if hidden => "unhide",
                    Action::Pin if pinned => "unpin",
                    _ => l,
                };
                (*k, *a, label.to_owned())
            })
            .collect()
    }

    fn run_menu(&mut self, i: usize) -> Outcome {
        self.overlay = None;
        match self.menu_entries().into_iter().nth(i).map(|e| e.run) {
            Some(MenuRun::Tde(a)) => self.act(a),
            Some(MenuRun::Mine(name)) => self.run_action(&name),
            None => Outcome::Continue,
        }
    }

    /// The actions menu's items in order: `menus.portal`'s sections (by default the
    /// built-ins, [`MENU`], then your actions), each built-in with its letter and
    /// each of your actions that applies to the cursor's row with its key
    /// ([`crate::custom::Offered`]). In History, History's own list.
    pub fn menu_entries(&self) -> Vec<MenuItem> {
        let builtins = self.menu();
        let tde = |(k, a, l): &(char, Action, String)| MenuItem {
            key: Some(*k),
            label: l.clone(),
            run: MenuRun::Tde(*a),
            heading: None,
        };
        if self.mode == Mode::History {
            return builtins.iter().map(tde).collect();
        }
        let mut out = Vec::new();
        for section in self.prober.actions().menu(MenuSurface::Portal) {
            let mut heading = section.title;
            for name in &section.items {
                let item = if let Some(b) = builtins.iter().find(|(_, a, _)| a.name() == name) {
                    tde(b)
                } else if let Some(o) = self.offered.iter().find(|o| &o.name == name) {
                    MenuItem {
                        key: o.key,
                        label: if o.loading {
                            format!("{} (reading git…)", o.name)
                        } else {
                            o.name.clone()
                        },
                        run: MenuRun::Mine(o.name.clone()),
                        heading: None,
                    }
                } else {
                    continue;
                };
                out.push(MenuItem {
                    heading: heading.take(),
                    ..item
                });
            }
        }
        out
    }

    /// The actions menu's items as `(key, label)` ([`Portal::menu_entries`]).
    pub fn menu_items(&self) -> Vec<(Option<char>, String)> {
        self.menu_entries()
            .into_iter()
            .map(|e| (e.key, e.label))
            .collect()
    }

    /// Your actions that apply to the cursor's row, keyed past the menu's own. Never
    /// waits on git: before it has answered for the row, the actions that need it
    /// are marked loading ([`crate::custom::Actions::offered_loading`]).
    fn offer(&mut self) -> Vec<crate::custom::Offered> {
        if self.prober.actions().is_empty() || self.mode == Mode::History {
            return Vec::new();
        }
        let Some(raw) = self
            .cursor_entry()
            .map(|e| crate::custom::context_of(e, &self.entries))
        else {
            return Vec::new();
        };
        let mut taken: Vec<char> = self.menu().iter().map(|(k, _, _)| *k).collect();
        taken.extend(MENU_KEYS);
        let names = self.prober.actions().menu_actions(MenuSurface::Portal);
        match self.prober.get(&raw) {
            Some(cx) => self.prober.actions().offered(&names, &cx, &taken),
            None => self.prober.actions().offered_loading(&names, &raw, &taken),
        }
    }

    /// Open your action `name` on the cursor's row, or say why it does not apply.
    /// When it needs git and git has not answered for the row yet, it opens once it
    /// has ([`Portal::ready_action`]).
    fn run_action(&mut self, name: &str) -> Outcome {
        if let Err(e) = tde_core::custom_actions::find(&self.prober.actions().defs, name) {
            self.flash = Some(e.to_string());
            return Outcome::Continue;
        }
        let Some((raw, row)) = self
            .cursor_entry()
            .map(|e| (crate::custom::context_of(e, &self.entries), e.name.clone()))
        else {
            self.flash = Some(format!(":run {name}: no row to run it on"));
            return Outcome::Continue;
        };
        match self.prober.get(&raw) {
            Some(cx) => self
                .prepared(name, &cx, &row)
                .map_or(Outcome::Continue, |p| Outcome::Run(Request::Open(p))),
            None => {
                self.flash = Some(format!("{name}: reading git for {row}…"));
                self.flash_quiet = false;
                self.pending_run = Some((name.to_owned(), raw, row));
                Outcome::Continue
            }
        }
    }

    /// `name` prepared for `cx`, or `None` with the flash saying why not.
    fn prepared(
        &mut self,
        name: &str,
        cx: &tde_core::custom_actions::Context,
        row: &str,
    ) -> Option<tde_core::custom_actions::Prepared> {
        let def = tde_core::custom_actions::find(&self.prober.actions().defs, name).ok()?;
        match def.prepare(cx) {
            Ok(p) => Some(p),
            Err(why) => {
                self.flash = Some(format!("{name}: not for {row}: {why}"));
                self.flash_quiet = false;
                None
            }
        }
    }

    /// The action run before git had answered for its row, now that it has: the
    /// request to carry out, or `None` (still reading, or the flash says why it does
    /// not apply). Called by the loop on every turn; never waits.
    pub fn ready_action(&mut self) -> Option<Request> {
        let (name, raw, row) = self.pending_run.take()?;
        match self.prober.get(&raw) {
            Some(cx) => self.prepared(&name, &cx, &row).map(Request::Open),
            None => {
                self.pending_run = Some((name, raw, row));
                None
            }
        }
    }

    /// Take in git's answer for a row, and offer again when the menu is open on
    /// it. Once per frame, with the previews.
    fn probe_tick(&mut self) {
        if self.prober.tick() && matches!(self.overlay, Some(Overlay::Actions { .. })) {
            self.offered = self.offer();
        }
        // Git is hung: the action waiting on it is dropped, not left to open
        // whenever git comes back.
        if self.prober.stalled()
            && let Some((name, _, row)) = self.pending_run.take()
        {
            self.flash = Some(format!(
                "{name}: git didn't answer for {row}; action not run"
            ));
            self.flash_quiet = false;
        }
    }

    /// Drop the action waiting on git, saying so. Returns whether there was one.
    fn cancel_pending_run(&mut self) -> bool {
        let Some((name, _, row)) = self.pending_run.take() else {
            return false;
        };
        self.flash = Some(format!("{name}: cancelled, not run on {row}"));
        self.flash_quiet = false;
        true
    }

    fn run_help(&mut self, item: Option<HelpItem>) -> Outcome {
        self.overlay = None;
        match item.map(|h| h.run) {
            Some(HelpRun::Tde(a)) => self.act(a),
            Some(HelpRun::Mux(k)) => Outcome::Run(Request::MuxKey(k)),
            Some(HelpRun::Mine(name)) => self.run_action(&name),
            Some(HelpRun::None) | None => Outcome::Continue,
        }
    }

    /// Whether `key` is a modified key bound to the actions menu, which closes it
    /// again. Plain keys and `Tab` stay the menu's own (item letters, cycling).
    fn closes_menu(&self, key: Key) -> bool {
        matches!(key, Key::Ctrl(_) | Key::Alt(_) | Key::F(_))
            && [Context::Normal, Context::Insert].iter().any(|c| {
                self.keymap
                    .bindings()
                    .iter()
                    .any(|b| b.context == *c && b.action == Action::Actions && b.keys == [key])
            })
    }

    fn handle_overlay(&mut self, key: Key) -> Outcome {
        let Some(overlay) = self.overlay.take() else {
            return Outcome::Continue;
        };
        match overlay {
            Overlay::Actions { cursor } => {
                let menu = self.menu_items();
                let n = menu.len();
                let cursor = match key {
                    Key::Esc | Key::Char('q') => return Outcome::Continue,
                    k if self.closes_menu(k) => return Outcome::Continue,
                    Key::Enter => return self.run_menu(cursor),
                    Key::Char('j') | Key::Down | Key::Ctrl('n') | Key::Tab => (cursor + 1) % n,
                    Key::Char('k') | Key::Up | Key::Ctrl('p') | Key::BackTab => {
                        (cursor + n - 1) % n
                    }
                    Key::Char(c) => match menu.iter().position(|(k, _)| *k == Some(c)) {
                        Some(i) => return self.run_menu(i),
                        None => cursor,
                    },
                    _ => cursor,
                };
                self.overlay = Some(Overlay::Actions { cursor });
            }
            Overlay::Help { mut query, cursor } => {
                let n = self.help_matches(&query).len();
                let mut cursor = cursor;
                match key {
                    Key::Esc => return Outcome::Continue,
                    Key::Enter => {
                        let item = self.help_matches(&query).into_iter().nth(cursor);
                        return self.run_help(item);
                    }
                    Key::Down | Key::Ctrl('n') | Key::Ctrl('j') => {
                        cursor = (cursor + 1).min(n.saturating_sub(1));
                    }
                    Key::Up | Key::Ctrl('p') => cursor = cursor.saturating_sub(1),
                    Key::Backspace => {
                        query.pop();
                        cursor = 0;
                    }
                    Key::Ctrl('u') => {
                        query.clear();
                        cursor = 0;
                    }
                    Key::Char(c) => {
                        query.push(c);
                        cursor = 0;
                    }
                    _ => {}
                }
                self.overlay = Some(Overlay::Help { query, cursor });
            }
            Overlay::Confirm(targets) => match key {
                Key::Char('y' | 'Y') => return Outcome::Run(Request::Kill(targets)),
                Key::Char('n' | 'N' | 'q') | Key::Esc => {}
                _ => self.overlay = Some(Overlay::Confirm(targets)),
            },
            Overlay::Overwrite { id, path } => match key {
                Key::Char('y' | 'Y') => self.export(&id, &path, true),
                Key::Char('n' | 'N' | 'q') | Key::Esc => {
                    self.flash = Some("export cancelled: the file is untouched".to_owned());
                }
                _ => self.overlay = Some(Overlay::Overwrite { id, path }),
            },
            Overlay::Prompt {
                kind: PromptKind::Command,
                targets,
                ..
            } => {
                let ctx = self.cmd_ctx();
                match self.cmd.key(key, &self.cmd_history, &ctx) {
                    cmdline::Edit::Cancel => {}
                    cmdline::Edit::Submit(line) => {
                        self.cmd = cmdline::LineEdit::new();
                        if !matches!(
                            cmdline::parse(Surface::Portal, &line),
                            Err(cmdline::ParseError::Unknown(_))
                        ) && let Err(e) = self.cmd_history.push(&line)
                        {
                            self.flash = Some(format!("command history not saved: {e}"));
                        }
                        return self.command(&line);
                    }
                    cmdline::Edit::Continue => {
                        self.overlay = Some(Overlay::Prompt {
                            kind: PromptKind::Command,
                            text: self.cmd.text().to_owned(),
                            targets,
                        });
                    }
                }
            }
            Overlay::Prompt {
                kind,
                mut text,
                targets,
            } => {
                match key {
                    Key::Esc if kind == PromptKind::Reply => {
                        self.card.reply_guard = None;
                        self.flash = Some("reply cancelled: nothing sent".to_owned());
                        return Outcome::Continue;
                    }
                    Key::Esc => return Outcome::Continue,
                    Key::Enter => return self.submit(kind, text.trim().to_owned(), targets),
                    Key::Backspace => {
                        text.pop();
                    }
                    Key::Ctrl('u') => text.clear(),
                    Key::Tab if kind == PromptKind::Tag => text = self.complete_tag(&text),
                    Key::Char(c) => text.push(c),
                    _ => {}
                }
                self.overlay = Some(Overlay::Prompt {
                    kind,
                    text,
                    targets,
                });
            }
        }
        Outcome::Continue
    }

    fn submit(&mut self, kind: PromptKind, text: String, targets: Vec<Target>) -> Outcome {
        let first = targets.first().cloned();
        match (kind, first) {
            (PromptKind::Command, _) => self.command(&text),
            (PromptKind::Filter, _) => {
                if let Err(e) = self.history.apply_line(&text) {
                    self.flash = Some(e.to_string());
                }
                self.requery();
                Outcome::Continue
            }
            (PromptKind::Tag, _) => {
                self.tag(&text, &targets);
                Outcome::Continue
            }
            (PromptKind::Export, Some(t)) => {
                self.export_to(&t, &text);
                Outcome::Continue
            }
            (PromptKind::Reply, t) => self.submit_reply(t, text),
            (_, _) if text.is_empty() => Outcome::Continue,
            (PromptKind::Rename, Some(target)) => {
                Outcome::Run(Request::Rename { target, name: text })
            }
            (PromptKind::New, Some(target)) => Outcome::Run(Request::New { target, name: text }),
            (PromptKind::Send, Some(_)) => {
                let guards = self.guards_for(&targets);
                Outcome::Run(Request::Send {
                    targets,
                    text,
                    guards,
                })
            }
            _ => Outcome::Continue,
        }
    }

    /// Run a `:` command line (decision 22): the portal's verbs of the one table
    /// ([`tde_core::cmdline::VERBS`]), read by its parser.
    pub fn command(&mut self, line: &str) -> Outcome {
        let parsed = match cmdline::parse(Surface::Portal, line) {
            Ok(Some(l)) => l,
            Ok(None) => return Outcome::Continue,
            Err(e) => {
                self.flash = Some(e.to_string());
                return Outcome::Continue;
            }
        };
        let rest = parsed.rest.as_str();
        let with_text = |p: &mut Self, kind: PromptKind, action: Action| {
            if rest.is_empty() {
                return p.act(action);
            }
            let targets = match kind {
                PromptKind::Rename => p.kill_targets(),
                _ => p.targets(),
            };
            p.submit(kind, rest.to_owned(), targets)
        };
        match parsed.verb.name {
            "q" => Outcome::Quit,
            "run" => match parsed.words.first() {
                Some(name) => self.run_action(&name.clone()),
                None => {
                    self.flash = Some("which action? :run <name> (tde run lists them)".to_owned());
                    Outcome::Continue
                }
            },
            "switch" | "kill" | "yank" if !parsed.words.is_empty() => self.on_targets(&parsed),
            "switch" => self.act(Action::Switch),
            "kill" => self.act(Action::Kill),
            "edit" if !rest.is_empty() => self.edit_path(&parsed.path()),
            "edit" => self.act(Action::Edit),
            "yank" => self.act(Action::CopyPath),
            "bookmark" => self.act(Action::Mark),
            "keys" => self.act(Action::Help),
            "hide" => self.act_in_history(Action::Hide),
            "pin" => self.act_in_history(Action::Pin),
            "project" => self.act_in_history(Action::OpenProject),
            "copy-id" => self.act_in_history(Action::CopyId),
            "copy-resume" => self.act_in_history(Action::CopyResume),
            "tag" if rest.is_empty() => self.act_in_history(Action::Tag),
            "export" if rest.is_empty() => self.act_in_history(Action::Export),
            "tag" => {
                self.enter_history();
                let t = self.history_targets();
                self.tag(rest, &t);
                Outcome::Continue
            }
            "export" => {
                self.enter_history();
                match self.history_targets().first() {
                    Some(t) => self.export_to(&t.clone(), rest),
                    None => self.flash = Some("no conversation here".to_owned()),
                }
                Outcome::Continue
            }
            "rename" if rest.starts_with('@') => self.on_targets(&parsed),
            "rename" => with_text(self, PromptKind::Rename, Action::Rename),
            "new" => with_text(self, PromptKind::New, Action::NewSession),
            "send" if rest.is_empty() => self.act(Action::Send),
            "send" => self.send_line(&parsed),
            "mode" => match Mode::ALL
                .iter()
                .find(|m| m.label().eq_ignore_ascii_case(rest))
            {
                Some(m) => {
                    self.set_mode(*m);
                    Outcome::Continue
                }
                None => {
                    self.flash = Some(
                        "mode: one of sessions, agents, projects, bookmarks, history, all"
                            .to_owned(),
                    );
                    Outcome::Continue
                }
            },
            "filter" if rest.is_empty() => self.history_act(Action::FilterBar),
            "filter" => {
                self.enter_history();
                if let Err(e) = self.history.set_filter(rest) {
                    self.flash = Some(e.to_string());
                }
                self.requery();
                Outcome::Continue
            }
            "group" => {
                self.enter_history();
                match Grouping::ALL.iter().find(|g| g.label() == rest) {
                    Some(g) => self.history.set_group(*g),
                    None => {
                        self.flash = Some("group: one of day, project, agent, channel".to_owned());
                    }
                }
                self.requery();
                Outcome::Continue
            }
            "sort" => {
                self.enter_history();
                match Sort::ALL.iter().find(|s| s.label() == rest) {
                    Some(s) => self.history.set_sort(*s),
                    None => self.flash = Some("sort: one of recent, started, name".to_owned()),
                }
                self.requery();
                Outcome::Continue
            }
            other => {
                self.flash = Some(format!(":{other} is not a portal command"));
                Outcome::Continue
            }
        }
    }

    /// `:e <path>`: open `typed` in `$EDITOR`, resolved against the cursor's row's
    /// directory (with several rows marked, still the cursor's). A row with no
    /// directory says so and opens nothing.
    fn edit_path(&mut self, typed: &str) -> Outcome {
        let Some(e) = self.cursor_entry() else {
            self.flash = Some(format!("no {} here", self.mode.noun()));
            return Outcome::Continue;
        };
        let Some(dir) = e.path.as_deref() else {
            self.flash = Some(format!("{} has no directory", e.name));
            return Outcome::Continue;
        };
        let home = cmdline::files::home();
        match cmdline::files::resolve(typed, std::path::Path::new(dir), home.as_deref()) {
            Ok(file) => Outcome::Run(Request::Edit {
                target: target(e),
                file: Some(file),
            }),
            Err(msg) => {
                self.flash = Some(msg);
                Outcome::Continue
            }
        }
    }

    /// Complete `:e` paths from the sample's invented tree, never the disk
    /// (`--fake`).
    #[must_use]
    pub fn with_sample_files(mut self) -> Self {
        self.cmd_files = cmdline::files::Files::Sample;
        self
    }

    /// Your actions (`actions:`), which the actions menu offers for the row they
    /// apply to and `:run <name>` runs on the cursor's row.
    #[must_use]
    pub fn with_actions(mut self, actions: crate::custom::Actions) -> Self {
        self.prober = crate::custom::Prober::new(actions);
        self
    }

    /// Keep the command line's history in this file (tde's state directory), shared
    /// with the nav and `tde cmd`.
    #[must_use]
    pub fn with_cmd_history(mut self, history: cmdline::History) -> Self {
        self.cmd_history = history;
        self
    }

    /// The `:` line being typed, while the command prompt is open.
    pub fn cmd_line(&self) -> Option<&cmdline::LineEdit> {
        matches!(
            self.overlay,
            Some(Overlay::Prompt {
                kind: PromptKind::Command,
                ..
            })
        )
        .then_some(&self.cmd)
    }

    /// What `:` completes against: the portal's verbs, modes and rows, the
    /// selection (else the cursor's row) as `@sel`.
    pub fn cmd_ctx(&self) -> cmdline::Ctx {
        let mut ctx = cmdline::Ctx::new(Surface::Portal, self.now);
        ctx.actions = self
            .prober
            .actions()
            .defs
            .iter()
            .map(|a| (a.name.clone(), a.run.as_str().to_owned()))
            .collect();
        ctx.scope = cmdline::Scope {
            rows: cmdline::rows_of(&self.entries.rows),
            selection: self
                .chosen()
                .into_iter()
                .filter_map(cmdline::TargetRow::of)
                .collect(),
            focused: None,
        };
        ctx.edit = self.cursor_entry().map(|e| cmdline::EditRow {
            name: e.name.clone(),
            dir: e.path.as_deref().map(PathBuf::from),
        });
        ctx.files = self.cmd_files;
        ctx.listings = self.cmd_listings.clone();
        ctx
    }

    /// `:send` with its text: to the `@` targets it names, else the selected agents.
    /// Each blocked one is checked again right before its send.
    fn send_line(&mut self, line: &cmdline::Line) -> Outcome {
        let (specs, text) = line.targets_and_text();
        if text.is_empty() {
            self.flash = Some("send: what to send, after the targets".to_owned());
            return Outcome::Continue;
        }
        let rows = if specs.is_empty() {
            let chosen: Vec<cmdline::TargetRow> = self
                .chosen()
                .into_iter()
                .filter(|e| e.program.is_some())
                .filter_map(cmdline::TargetRow::of)
                .collect();
            if chosen.is_empty() {
                self.flash = Some("no agent here to send to".to_owned());
                return Outcome::Continue;
            }
            chosen
        } else {
            match self.cmd_ctx().scope.resolve(&specs) {
                Ok(r) => r,
                Err(e) => {
                    self.flash = Some(e);
                    return Outcome::Continue;
                }
            }
        };
        Outcome::Run(Request::Send {
            guards: rows.iter().map(cmdline::TargetRow::expect).collect(),
            targets: rows.into_iter().map(|r| r.target).collect(),
            text,
        })
    }

    /// `:switch`, `:kill`, `:yank` and `:rename` with `@` targets of their own.
    fn on_targets(&mut self, line: &cmdline::Line) -> Outcome {
        let (specs, text) = line.targets_and_text();
        let rows = match self.cmd_ctx().scope.resolve(&specs) {
            Ok(r) => r,
            Err(e) => {
                self.flash = Some(e);
                return Outcome::Continue;
            }
        };
        let sessions = || -> Vec<Target> { dedupe(rows.iter().filter_map(|r| r.session.clone())) };
        match line.verb.name {
            "switch" => Outcome::Run(Request::Switch(rows[0].target.clone())),
            "yank" => Outcome::Run(Request::CopyPath(
                rows.iter().map(|r| r.target.clone()).collect(),
            )),
            "kill" => {
                let s = sessions();
                if s.is_empty() {
                    self.flash = Some("no session there to kill".to_owned());
                    return Outcome::Continue;
                }
                // The same card as `x`: a kill is asked before it is done.
                self.overlay = Some(Overlay::Confirm(s));
                Outcome::Continue
            }
            "rename" => match (sessions().into_iter().next(), text.is_empty()) {
                (Some(target), false) => Outcome::Run(Request::Rename { target, name: text }),
                (None, _) => {
                    self.flash = Some("no session there to rename".to_owned());
                    Outcome::Continue
                }
                (_, true) => {
                    self.flash = Some("rename: the new name, after the target".to_owned());
                    Outcome::Continue
                }
            },
            _ => Outcome::Continue,
        }
    }

    /// What a send to each of `targets` expects of its agent, while its row is one:
    /// checked again right before the send goes.
    fn guards_for(&self, targets: &[Target]) -> Vec<Option<crate::card::Expect>> {
        targets
            .iter()
            .map(|t| {
                self.entries
                    .rows
                    .iter()
                    .find(|e| e.id == t.id)
                    .and_then(cmdline::TargetRow::of)
                    .and_then(|r| r.expect())
            })
            .collect()
    }

    /// Report how a [`Request`] went: the message shows in the mode line, and a
    /// kill or rename that worked updates the rows at once.
    pub fn finish(&mut self, request: &Request, result: Result<String, String>) {
        match result {
            Ok(msg) => {
                let mut answered = None;
                match request {
                    Request::Kill(targets) => {
                        self.history.invalidate();
                        self.entries.rows.retain(|e| {
                            !targets
                                .iter()
                                .any(|t| t.id == e.id || e.session.as_ref() == Some(&t.id))
                        });
                        self.selected.clear();
                        self.anchor = None;
                        if self.input == InputMode::Visual {
                            self.input = InputMode::Normal;
                        }
                    }
                    Request::Answer { agent, what, .. } => {
                        self.answered(agent, what);
                        answered = Some(agent.clone());
                    }
                    Request::Rename { target, name } => {
                        self.history.invalidate();
                        for e in &mut self.entries.rows {
                            if e.id == target.id || e.session.as_ref() == Some(&target.id) {
                                e.name.clone_from(name);
                            }
                        }
                    }
                    _ => {}
                }
                self.refresh();
                let said = (!msg.is_empty()).then_some(msg);
                match answered {
                    Some(agent) => self.advance_after(&agent, said),
                    None => self.flash = said,
                }
            }
            Err(e) => {
                // A send that failed leaves the row what it was: back in the count
                // and the cycle, not stuck on `checking`.
                if let Request::Answer { agent, .. } = request {
                    self.note_agent(agent, None);
                    self.card.forget_ask(agent);
                }
                self.flash = Some(format!("not sent · {e}"));
                self.flash_quiet = false;
            }
        }
    }

    /// A mouse click at a cell (decision 37). `double` is a double click. A click on
    /// the selected row, or a double click on any row, opens it.
    pub fn click(&mut self, x: u16, y: u16, double: bool) -> Outcome {
        // The date picker floats over everything and has no mouse targets: nothing
        // behind it may be clicked while it is open.
        if self.picker.is_some() {
            return Outcome::Continue;
        }
        self.flash = None;
        self.flash_quiet = false;
        let Some(hit) = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
            .map(|(_, h)| *h)
        else {
            return Outcome::Continue;
        };
        // The actions menu and the kill card act on the rows they were opened on:
        // nothing behind them (a row, a tab, a day of the strip) may change those
        // rows while they are open. Their own items and buttons still work.
        let card = matches!(
            self.overlay,
            Some(Overlay::Actions { .. } | Overlay::Confirm(_) | Overlay::Overwrite { .. })
        );
        if card && matches!(hit, Hit::Row(_) | Hit::Tab(_) | Hit::Day(_)) {
            return Outcome::Continue;
        }
        // The History prompts (tags, export path) and the overwrite card hold their
        // rows: a click behind them changes nothing. Only the card's own buttons
        // answer.
        if self.holds_clicks() && !matches!(hit, Hit::Confirm(_)) {
            return Outcome::Continue;
        }
        match hit {
            Hit::Row(i) => {
                if matches!(
                    self.overlay,
                    Some(Overlay::Help { .. } | Overlay::Prompt { .. })
                ) {
                    return Outcome::Continue;
                }
                if (i == self.cursor || double) && self.overlay.is_none() {
                    return self.act(Action::Switch);
                }
                self.cursor = i.min(self.order.len().saturating_sub(1));
            }
            Hit::Tab(m) => {
                self.overlay = None;
                self.set_mode(m);
            }
            Hit::Day(_) if self.overlay.is_some() => {}
            Hit::Day(d) => {
                if self.history.day() == Some(d) {
                    self.history.clear_day();
                } else {
                    self.history.select(d);
                }
                self.requery();
            }
            // A menu item is an action: one click runs it (decision 37).
            Hit::Menu(i) => return self.run_menu(i),
            Hit::Confirm(yes) => match self.overlay.take() {
                Some(Overlay::Confirm(t)) if yes => return Outcome::Run(Request::Kill(t)),
                Some(Overlay::Overwrite { id, path }) => {
                    if yes {
                        self.export(&id, &path, true);
                    } else {
                        self.flash = Some("export cancelled: the file is untouched".to_owned());
                    }
                }
                _ => {}
            },
            Hit::Help(i) => {
                if let Some(Overlay::Help { query, cursor }) = &self.overlay {
                    if *cursor == i || double {
                        let item = self.help_matches(query).into_iter().nth(i);
                        return self.run_help(item);
                    }
                    let query = query.clone();
                    self.overlay = Some(Overlay::Help { query, cursor: i });
                }
            }
        }
        Outcome::Continue
    }

    /// The mouse wheel: three rows down (`true`) or up.
    pub fn wheel(&mut self, down: bool) {
        if self.picker.is_some()
            || self.holds_clicks()
            || matches!(
                self.overlay,
                Some(Overlay::Actions { .. } | Overlay::Confirm(_))
            )
        {
            return;
        }
        let d: isize = if down { 3 } else { -3 };
        if let Some(Overlay::Help { query, cursor }) = &self.overlay {
            let n = self.help_matches(query).len();
            let c = cursor.saturating_add_signed(d).min(n.saturating_sub(1));
            let query = query.clone();
            self.overlay = Some(Overlay::Help { query, cursor: c });
            return;
        }
        self.step(d);
    }

    /// The keymap context keys are looked up in.
    pub fn context(&self) -> Context {
        match self.input {
            InputMode::Insert => Context::Insert,
            InputMode::Normal | InputMode::Visual if self.mode == Mode::History => Context::History,
            InputMode::Normal | InputMode::Visual => Context::Normal,
        }
    }

    /// History's state: the strip, groups, chips and the zone it reads days in.
    pub const fn history(&self) -> &HistoryState {
        &self.history
    }

    /// The date picker, while it is open.
    pub const fn picker(&self) -> Option<&DatePicker> {
        self.picker.as_ref()
    }

    /// The saved-conversation metadata of `e`, for History's preview.
    pub fn conversation(&self, e: &Entry) -> Option<&crate::entry::ConvMeta> {
        self.entries.conversations.get(&e.id)
    }

    /// Whether a History prompt or the overwrite card is open: nothing behind it
    /// may be clicked or scrolled.
    fn holds_clicks(&self) -> bool {
        matches!(
            self.overlay,
            Some(
                Overlay::Overwrite { .. }
                    | Overlay::Prompt {
                        kind: PromptKind::Tag | PromptKind::Export,
                        ..
                    }
            )
        )
    }

    /// The conversation rows an action applies to: the selection, else the cursor.
    fn history_rows(&self) -> Vec<Entry> {
        self.chosen()
            .into_iter()
            .filter(|e| e.row == RowKind::Conversation)
            .cloned()
            .collect()
    }

    fn history_targets(&self) -> Vec<Target> {
        self.history_rows().iter().map(target).collect()
    }

    /// Whether every chosen conversation has what `is` tests for in its marks.
    fn all_marked(&self, is: impl Fn(&history_state::Mark) -> bool) -> bool {
        let rows = self.history_rows();
        !rows.is_empty()
            && rows
                .iter()
                .all(|e| self.history.marks().get(e.id.as_str()).is_some_and(&is))
    }

    /// A History row action from a `:` command: it works from any mode.
    fn act_in_history(&mut self, action: Action) -> Outcome {
        self.enter_history();
        self.history_row(action)
    }

    /// The row actions of the History menu: open project, hide, pin, tag, copy,
    /// export. They act on the selection, else the cursor's row, and change only
    /// tde's own state file: an agent's files are never touched.
    fn history_row(&mut self, action: Action) -> Outcome {
        // Another portal may have changed the marks since this one read them: toggle
        // and complete from the file as it is now.
        self.history.reload();
        let rows = self.history_rows();
        let Some(first) = rows.first().cloned() else {
            self.flash = Some("no conversation here".to_owned());
            return Outcome::Continue;
        };
        match action {
            Action::OpenProject => {
                return match self.project_target(&first) {
                    Some(t) => Outcome::Run(Request::OpenProject(t)),
                    None => {
                        self.flash = Some(format!("{} has no directory", first.name));
                        Outcome::Continue
                    }
                };
            }
            Action::Hide | Action::Pin => self.toggle_mark(action, &rows),
            Action::Tag => {
                let t = rows.iter().map(target).collect();
                return self.prompt(PromptKind::Tag, String::new(), t);
            }
            Action::CopyId => {
                let id = self
                    .conversation(&first)
                    .and_then(|m| m.session.clone())
                    .unwrap_or_else(|| {
                        first
                            .id
                            .as_str()
                            .rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .to_owned()
                    });
                return Outcome::Run(Request::Copy {
                    text: id,
                    what: "id".to_owned(),
                });
            }
            Action::CopyResume => {
                let argv = self.conversation(&first).map(|m| m.resume.clone());
                return match argv.filter(|a| !a.is_empty()) {
                    Some(argv) => Outcome::Run(Request::Copy {
                        text: shell_line(&argv),
                        what: "resume command".to_owned(),
                    }),
                    None => {
                        self.flash = Some("no resume command for this conversation".to_owned());
                        Outcome::Continue
                    }
                };
            }
            Action::Export => {
                if self.exporter.is_none() {
                    self.flash = Some("export is not available here".to_owned());
                    return Outcome::Continue;
                }
                let path = self.export_path(&first);
                return self.prompt(PromptKind::Export, path, vec![target(&first)]);
            }
            _ => {}
        }
        Outcome::Continue
    }

    /// The project session a conversation opens: its project row when the
    /// directory is a project tde knows, else a project named for the directory.
    fn project_target(&self, e: &Entry) -> Option<Target> {
        let path = e.path.clone().filter(|p| !p.trim().is_empty())?;
        if let Some(p) = self
            .entries
            .rows
            .iter()
            .find(|r| r.row == RowKind::Project && r.path.as_deref() == Some(path.as_str()))
        {
            return Some(target(p));
        }
        let name = self
            .conversation(e)
            .and_then(|m| m.project.clone())
            .filter(|p| !history::is_no_project(Some(p)))
            .or_else(|| {
                path.trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| path.clone());
        Some(Target {
            id: ItemId::new(format!("project:local/{path}")),
            name,
            path: Some(path),
        })
    }

    /// Hide or pin the rows (unhide or unpin when they all are already).
    fn toggle_mark(&mut self, action: Action, rows: &[Entry]) {
        let ids: Vec<String> = rows.iter().map(|e| e.id.to_string()).collect();
        let hide = action == Action::Hide;
        let all = ids.iter().all(|id| {
            if hide {
                self.history.marks().hidden(id)
            } else {
                self.history.marks().pinned(id)
            }
        });
        let on = !all;
        let changes: Vec<HistoryChange<'_>> = ids
            .iter()
            .map(|id| {
                if hide {
                    HistoryChange::Hide { id, hidden: on }
                } else {
                    HistoryChange::Pin { id, pinned: on }
                }
            })
            .collect();
        let what = match rows {
            [one] => one.name.clone(),
            many => plural(many.len(), "conversation"),
        };
        let at = self.cursor;
        let keep = self.cursor_entry().map(|e| e.id.clone());
        self.flash = Some(match self.history.apply(&changes) {
            Ok(()) => match (hide, on) {
                (true, true) => format!("hid {what}: :filter hidden=yes shows it again"),
                (true, false) => format!("unhid {what}"),
                (false, true) => format!("pinned {what}"),
                (false, false) => format!("unpinned {what}"),
            },
            Err(e) => e.to_string(),
        });
        self.refresh();
        // A row that left the list (hidden) leaves the cursor where it was.
        if self.cursor_entry().map(|e| &e.id) != keep.as_ref() {
            self.cursor = at;
            self.clamp();
        }
    }

    /// Add and remove the tags `text` says on `targets`.
    fn tag(&mut self, text: &str, targets: &[Target]) {
        let (mut add, mut remove) = history_state::parse_tags(text);
        // Said in the order the row keeps them.
        add.sort();
        remove.sort();
        if targets.is_empty() || (add.is_empty() && remove.is_empty()) {
            return;
        }
        let ids: Vec<String> = targets.iter().map(|t| t.id.to_string()).collect();
        let mut changes = Vec::new();
        for id in &ids {
            changes.extend(add.iter().map(|tag| HistoryChange::AddTag { id, tag }));
            changes.extend(
                remove
                    .iter()
                    .map(|tag| HistoryChange::RemoveTag { id, tag }),
            );
        }
        let what = match targets {
            [one] => one.name.clone(),
            many => plural(many.len(), "conversation"),
        };
        self.flash = Some(match self.history.apply(&changes) {
            Ok(()) => {
                let mut said = Vec::new();
                let hashed = |v: &[String]| {
                    v.iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                if !add.is_empty() {
                    said.push(format!("tagged {what} {}", hashed(&add)));
                }
                if !remove.is_empty() {
                    said.push(format!("untagged {}", hashed(&remove)));
                }
                said.join("; ")
            }
            Err(e) => e.to_string(),
        });
        self.refresh();
    }

    /// The tags in use that `text`'s last word starts: what Tab completes.
    pub fn tag_matches(&self, text: &str) -> Vec<String> {
        let word = last_word(text);
        let used: Vec<String> = history_state::parse_tags(text).0;
        self.history
            .marks()
            .all_tags()
            .into_iter()
            .filter(|t| t.starts_with(&word.to_lowercase()) && !used.contains(t))
            .collect()
    }

    /// `text` with its last word completed from the tags in use: to the tag when
    /// one matches, to what they share when several do.
    fn complete_tag(&self, text: &str) -> String {
        let word = last_word(text);
        let found = self.tag_matches(text);
        let Some(first) = found.first() else {
            return text.to_owned();
        };
        let head = &text[..text.len() - word.len()];
        if found.len() == 1 {
            return format!("{head}{first} ");
        }
        let mut common = first.clone();
        for t in &found[1..] {
            let n = common
                .chars()
                .zip(t.chars())
                .take_while(|(a, b)| a == b)
                .count();
            common = common.chars().take(n).collect();
        }
        format!("{head}{common}")
    }

    /// Where an export of `e` goes unless the prompt says otherwise: under the
    /// export directory, named for the agent, the conversation and its id.
    fn export_path(&self, e: &Entry) -> String {
        let slug: String = e
            .name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .chars()
            .take(40)
            .collect();
        let id = self
            .conversation(e)
            .and_then(|m| m.session.clone())
            .unwrap_or_default();
        let short: String = id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(8)
            .collect();
        let file = [
            e.program.as_deref().unwrap_or(""),
            slug.as_str(),
            short.as_str(),
        ]
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("-");
        let dir = self.export_dir.clone().unwrap_or_default();
        dir.join(format!("{file}.md"))
            .to_string_lossy()
            .into_owned()
    }

    /// Export to the path the prompt holds: `~` read as home, a directory given the
    /// default name, `.md` added when it has no markdown extension. The caller
    /// refuses a target inside an agent's store ([`Exporter::store_of`]).
    fn export_to(&mut self, t: &Target, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let home = || {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
        };
        let mut path = match text {
            "~" => home().unwrap_or_else(|| PathBuf::from(text)),
            _ => match text.strip_prefix("~/") {
                Some(rest) => home().map_or_else(|| PathBuf::from(text), |h| h.join(rest)),
                None => PathBuf::from(text),
            },
        };
        // A relative path is relative to the export directory, not to wherever the
        // portal was started.
        if path.is_relative()
            && let Some(dir) = &self.export_dir
        {
            path = dir.join(path);
        }
        // A directory, existing or typed with a trailing separator, gets the
        // default file name.
        if path.is_dir() || text.ends_with(['/', '\\']) || text == "~" {
            let name = self
                .entries
                .rows
                .iter()
                .find(|e| e.id == t.id)
                .map(|e| self.export_path(e))
                .and_then(|p| PathBuf::from(p).file_name().map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("conversation.md"));
            path.push(name);
        }
        let md = path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("md") || x.eq_ignore_ascii_case("markdown"));
        if !md {
            let mut s = path.into_os_string();
            s.push(".md");
            path = PathBuf::from(s);
        }
        self.export(&t.id, &path.to_string_lossy(), false);
    }

    /// Write the transcript of `id` to `path`. Without `overwrite` an existing file
    /// is never replaced: the overwrite card asks first.
    fn export(&mut self, id: &ItemId, path: &str, overwrite: bool) {
        let file = PathBuf::from(path);
        if let Err(why) = self.export_allowed(&file) {
            self.flash = Some(format!("export: {path}: {why}"));
            return;
        }
        // A dangling symlink is a file that exists, for this check.
        if !overwrite && std::fs::symlink_metadata(&file).is_ok() {
            self.overlay = Some(Overlay::Overwrite {
                id: id.clone(),
                path: path.to_owned(),
            });
            return;
        }
        let Some(exporter) = self.exporter.as_ref() else {
            self.flash = Some("export is not available here".to_owned());
            return;
        };
        let tags: Vec<String> = self
            .history
            .marks()
            .get(id.as_str())
            .map(|m| m.tags.iter().cloned().collect())
            .unwrap_or_default();
        let text = match exporter.markdown(id, &tags) {
            Ok(t) => t,
            Err(e) => {
                self.flash = Some(format!("export: {e}"));
                return;
            }
        };
        if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty())
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            self.flash = Some(format!("export: {path}: {e}"));
            return;
        }
        // Checked again now the folders exist, just before the open: a folder made
        // meanwhile could be a link into a store.
        if let Err(why) = self.export_allowed(&file) {
            self.flash = Some(format!("export: {path}: {why}"));
            return;
        }
        let write = || -> std::io::Result<()> {
            use std::io::Write as _;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true);
            // The file itself swapped for a link since the check: the open fails.
            // (A parent folder swapped in that window is not caught; it needs a
            // process of the same user racing the export.)
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits());
            }
            if overwrite {
                opts.create(true).truncate(true);
            } else {
                opts.create_new(true);
            }
            opts.open(&file)?.write_all(text.as_bytes())
        };
        match write() {
            Ok(()) => self.flash = Some(format!("exported to {path}")),
            // Made by someone between the check and the write: ask, do not replace.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                self.overlay = Some(Overlay::Overwrite {
                    id: id.clone(),
                    path: path.to_owned(),
                });
            }
            Err(e) => self.flash = Some(format!("export: {path}: {e}")),
        }
    }

    /// Whether an export may write `file`. Never through a symlink, and never
    /// anywhere inside an agent's own files: every place the path passes through is
    /// checked, both as written and resolved (`..` applied, every link followed, a
    /// dangling one too), so a linked folder inside a guarded home (a stowed
    /// `~/.claude/agents`) and a `..` through a missing folder are refused as well.
    fn export_allowed(&self, file: &std::path::Path) -> Result<(), String> {
        if std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("it is a symlink: give the file it points at".to_owned());
        }
        let abs = if file.is_absolute() {
            file.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(file)
        };
        // Every place on the way, as written (with `..` applied as typed, so
        // `~/.claude/../notes.md` is not in the home but `~/.claude/nope/../x` is)
        // and resolved; then where the kernel really lands, for a link followed
        // by `..`.
        let mut places = Vec::new();
        let mut prefix = PathBuf::new();
        for c in tde_core::paths::lexical(&abs).components() {
            prefix.push(c);
            places.push(prefix.clone());
            places.push(tde_core::paths::resolve(&prefix)?);
        }
        places.push(tde_core::paths::resolve(&abs)?);
        let guard = self.exporter.as_ref();
        match places
            .iter()
            .find_map(|p| guard.and_then(|x| x.store_of(p)))
        {
            Some(agent) => Err(format!(
                "that is in {agent}'s own files: pick another place"
            )),
            None => Ok(()),
        }
    }

    fn enter_history(&mut self) {
        if self.mode != Mode::History {
            self.set_mode(Mode::History);
        }
    }

    /// A History action. From another mode it switches to History first.
    fn history_act(&mut self, action: Action) -> Outcome {
        self.enter_history();
        match action {
            Action::PrevDay => self.history.step_day(-1),
            Action::NextDay => self.history.step_day(1),
            Action::PrevWeek => self.history.step_week(-1),
            Action::NextWeek => self.history.step_week(1),
            Action::ClearDay => self.history.clear_day(),
            Action::CycleGroup | Action::PrevGroup => {
                if action == Action::CycleGroup {
                    self.history.cycle_group();
                } else {
                    self.history.cycle_group_back();
                }
                self.flash = Some(format!("group: {}", self.history.group().label()));
            }
            Action::CycleSort => {
                self.history.cycle_sort();
                self.flash = Some(format!("sort: {}", self.history.sort().label()));
            }
            Action::PickDate => {
                self.picker = Some(DatePicker::new(
                    self.history.today(),
                    self.history.week_starts(),
                ));
                return Outcome::Continue;
            }
            Action::FilterBar => {
                let text = self.history.filter_line();
                return self.prompt(PromptKind::Filter, text, Vec::new());
            }
            Action::FilterAgent | Action::FilterProject => {
                let Some(e) = self.cursor_entry().cloned() else {
                    self.flash = Some("no conversation here".to_owned());
                    return Outcome::Continue;
                };
                self.flash = if action == Action::FilterAgent {
                    self.history.toggle_agent(&e)
                } else {
                    self.history.toggle_project(&self.entries, &e)
                };
            }
            Action::ClearFilters => {
                self.history.clear();
                self.flash = Some("filters cleared".to_owned());
            }
            _ => return Outcome::Continue,
        }
        self.requery();
        Outcome::Continue
    }

    /// The current mode.
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// The input mode.
    pub const fn input(&self) -> InputMode {
        self.input
    }

    /// The search query.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The keymap.
    pub const fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// The open panel, if any.
    pub const fn overlay(&self) -> Option<&Overlay> {
        self.overlay.as_ref()
    }

    /// The `?` menu entries that match its filter, when it is open.
    pub fn help_shown(&self) -> Vec<HelpItem> {
        match &self.overlay {
            Some(Overlay::Help { query, .. }) => self.help_matches(query),
            _ => Vec::new(),
        }
    }

    /// The keys pressed so far toward a longer binding, and the action waiting for
    /// its letter, for which-key.
    pub fn pending(&self) -> (&[Key], Option<Action>) {
        (&self.pending, self.arg_for)
    }

    /// The bindings that can follow the pending keys.
    pub fn continuations(&self) -> Vec<(String, Action)> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        match self.keymap.lookup(self.context(), &self.pending) {
            Lookup::Pending(bs) => bs
                .into_iter()
                .map(|b| (format_keys(&b.keys[self.pending.len()..]), b.action))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The message from the last action, until the next key.
    pub fn flash(&self) -> Option<&str> {
        self.flash.as_deref()
    }

    /// Whether the flash is a quiet state note, drawn muted rather than as news.
    pub const fn flash_quiet(&self) -> bool {
        self.flash_quiet
    }

    /// Whether `--multi` is on.
    pub const fn multi(&self) -> bool {
        self.multi
    }

    /// The cursor's place in the list.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// The row style the preview flag picks.
    pub const fn row_style(&self) -> RowStyle {
        RowStyle::for_preview(self.preview)
    }

    /// The rows to show, best first.
    pub fn visible(&self) -> impl Iterator<Item = &Entry> {
        self.order.iter().map(|&i| &self.entries.rows[i])
    }

    /// The row at list index `i`.
    pub fn row_at(&self, i: usize) -> Option<&Entry> {
        self.order.get(i).map(|&r| &self.entries.rows[r])
    }

    /// How many rows match the query in the current mode.
    pub fn shown(&self) -> usize {
        self.order.len()
    }

    /// Every row and host.
    pub const fn entries(&self) -> &Entries {
        &self.entries
    }

    /// Now, as the portal measures ages.
    pub const fn now(&self) -> i64 {
        self.now
    }

    /// Whether the row was viewed: the agent it carries, or the row itself.
    pub fn viewed(&self, entry: &Entry) -> bool {
        self.viewed.contains(entry.viewed_key())
    }

    /// The row as it is drawn: a session row wears what it rolls up
    /// ([`Entry::collapsed`]), judged against the agents whose result was seen.
    pub fn collapsed(&self, entry: &Entry) -> Entry {
        entry.collapsed(&self.viewed)
    }

    /// The char positions in `entry`'s name that the query matched.
    pub fn name_matches(&mut self, entry_name: &str, haystack: &str) -> Vec<usize> {
        if self.query.trim().is_empty() {
            return Vec::new();
        }
        let n = entry_name.chars().count();
        self.search
            .indices(self.query.trim(), haystack)
            .into_iter()
            .filter_map(|i| usize::try_from(i).ok())
            .filter(|&i| i < n)
            .collect()
    }

    /// Rows that need the user, for the header: waiting on them or in error
    /// ([`tde_core::Attention::needs_you`]). The `]a` cycle also visits what wants a
    /// look (done and not seen), after these. A row answered from here
    /// stops counting at once.
    pub fn need_you(&self) -> usize {
        self.entries
            .rows
            .iter()
            .filter(|r| {
                self.attention_of(r)
                    .is_some_and(tde_core::Attention::needs_you)
            })
            .count()
    }

    /// Describe the targets for a card: `api-refactor`, or `3 sessions`.
    pub fn describe(targets: &[Target]) -> String {
        match targets {
            [one] => one.name.clone(),
            many => plural(many.len(), "session"),
        }
    }
}

mod answer;
mod cycle;
pub use answer::{CardShown, CardStatus};
pub use cycle::SilentShown;

#[cfg(test)]
mod tests;
