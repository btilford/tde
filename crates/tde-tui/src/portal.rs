//! The portal's state and the keys this story handles (decisions 20 and 35).
//!
//! The portal opens in search (insert): typed characters go to the query. `Esc` goes
//! to normal mode, where `]` and `[` cycle the modes and `/` returns to search. The
//! `C-k` menu, selection movement and multi-select come with the keys-and-actions
//! story. [`Portal::handle`] is pure: a key in, the new state, no terminal.

use std::collections::HashSet;

use tde_core::ItemId;

use crate::entry::{Entries, Entry};
use crate::mode::Mode;
use crate::rank::{Frecency, MemoryFrecency, Search, Signals, rank};

/// vi-style input mode (decision 35).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputMode {
    /// Typing goes to the search query.
    Insert,
    /// Keys are commands.
    Normal,
}

/// A key, already decoded from the terminal, so the portal never sees crossterm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A printable character.
    Char(char),
    /// Escape.
    Esc,
    /// Backspace.
    Backspace,
    /// `C-u`: clear the query (readline's kill-line).
    CtrlU,
    /// `C-c`: close the portal.
    CtrlC,
    /// Anything else. Ignored.
    Other,
}

/// What the caller should do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// Keep going.
    Continue,
    /// Close the portal.
    Quit,
}

/// Which row variant to draw (decision 34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowStyle {
    /// One line: state, kind, name, state word, host, age. Used while the preview
    /// shows, since the preview header carries the details.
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

/// The portal.
#[derive(Debug)]
pub struct Portal {
    entries: Entries,
    mode: Mode,
    input: InputMode,
    query: String,
    order: Vec<usize>,
    /// Whether the preview pane shows. It decides the row style. The preview itself
    /// is a later story, so the caller sets this.
    pub preview: bool,
    current: Option<ItemId>,
    viewed: HashSet<ItemId>,
    frecency: Box<dyn FrecencyDebug>,
    now: i64,
    search: Search,
}

/// [`Frecency`] plus `Debug`, so [`Portal`] can derive it.
pub trait FrecencyDebug: Frecency + std::fmt::Debug {}
impl<T: Frecency + std::fmt::Debug> FrecencyDebug for T {}

impl Portal {
    /// A portal over `entries` at time `now`, in All mode and search.
    pub fn new(entries: Entries, now: i64) -> Self {
        let mut p = Self {
            entries,
            mode: Mode::All,
            input: InputMode::Insert,
            query: String::new(),
            order: Vec::new(),
            preview: false,
            current: None,
            viewed: HashSet::new(),
            frecency: Box::new(MemoryFrecency::new()),
            now,
            search: Search::new(),
        };
        p.refresh();
        p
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

    /// With the rows whose done result has been seen.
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

    fn refresh(&mut self) {
        let signals = Signals {
            current: self.current.as_ref(),
            viewed: &self.viewed,
            frecency: self.frecency.as_ref(),
            now: self.now,
        };
        self.order = rank(
            &self.entries.rows,
            self.mode,
            &self.query,
            &signals,
            &mut self.search,
        );
    }

    fn clear_query(&mut self) {
        self.query.clear();
        self.refresh();
    }

    /// Handle one key.
    pub fn handle(&mut self, key: Key) -> Outcome {
        if key == Key::CtrlC {
            return Outcome::Quit;
        }
        match self.input {
            InputMode::Insert => match key {
                Key::Esc => self.input = InputMode::Normal,
                Key::Char(c) => {
                    self.query.push(c);
                    self.refresh();
                }
                Key::Backspace => {
                    self.query.pop();
                    self.refresh();
                }
                Key::CtrlU => self.clear_query(),
                Key::CtrlC | Key::Other => {}
            },
            InputMode::Normal => match key {
                Key::Char(']') => {
                    self.mode = self.mode.next();
                    self.refresh();
                }
                Key::Char('[') => {
                    self.mode = self.mode.prev();
                    self.refresh();
                }
                Key::Char('/') => self.input = InputMode::Insert,
                Key::Char('q') => return Outcome::Quit,
                Key::CtrlU => self.clear_query(),
                _ => {}
            },
        }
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

    /// The row style the preview flag picks.
    pub const fn row_style(&self) -> RowStyle {
        RowStyle::for_preview(self.preview)
    }

    /// The rows to show, best first.
    pub fn visible(&self) -> impl Iterator<Item = &Entry> {
        self.order.iter().map(|&i| &self.entries.rows[i])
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

    /// Whether the row was viewed.
    pub fn viewed(&self, id: &ItemId) -> bool {
        self.viewed.contains(id)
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

    /// Rows that need the user, for the header (decision 26's second tier).
    pub fn need_you(&self) -> usize {
        // Count sessions, not agents, so a session and its agent count once.
        self.entries
            .rows
            .iter()
            .filter(|r| r.in_mode(Mode::Sessions) && r.needs_you(self.viewed(&r.id)))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use tde_adapters::{Adapter, Fake};
    use tde_core::{Graph, Profile, ProfileFilter};

    use super::*;

    fn portal() -> Portal {
        let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
        Portal::new(
            Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
            tde_adapters::fake::FAKE_NOW,
        )
    }

    fn typed(p: &mut Portal, s: &str) {
        for c in s.chars() {
            p.handle(Key::Char(c));
        }
    }

    #[test]
    fn opens_in_search_and_typing_filters() {
        let mut p = portal();
        assert_eq!(p.input(), InputMode::Insert);
        assert_eq!(p.mode(), Mode::All);
        let all = p.shown();
        typed(&mut p, "dotf");
        assert_eq!(p.query(), "dotf");
        assert!(p.shown() < all);
        assert!(p.visible().all(|e| e.haystack().contains("dotf")));
        p.handle(Key::Backspace);
        assert_eq!(p.query(), "dot");
        p.handle(Key::CtrlU);
        assert_eq!(p.query(), "");
        assert_eq!(p.shown(), all);
    }

    #[test]
    fn brackets_are_typed_in_insert_and_cycle_in_normal() {
        let mut p = portal();
        p.handle(Key::Char(']'));
        assert_eq!(p.mode(), Mode::All);
        assert_eq!(p.query(), "]");
        p.handle(Key::CtrlU);

        p.handle(Key::Esc);
        assert_eq!(p.input(), InputMode::Normal);
        p.handle(Key::Char(']'));
        assert_eq!(p.mode(), Mode::Sessions);
        p.handle(Key::Char(']'));
        assert_eq!(p.mode(), Mode::Agents);
        p.handle(Key::Char('['));
        p.handle(Key::Char('['));
        p.handle(Key::Char('['));
        assert_eq!(p.mode(), Mode::Bookmarks);
        assert!(p.visible().all(|e| e.pinned));
        assert_eq!(p.query(), "", "normal-mode keys never reach the query");

        p.handle(Key::Char('/'));
        assert_eq!(p.input(), InputMode::Insert);
        typed(&mut p, "q");
        assert_eq!(p.query(), "q", "q is typed in insert, not quit");
    }

    #[test]
    fn mode_change_keeps_the_query() {
        let mut p = portal();
        typed(&mut p, "api");
        p.handle(Key::Esc);
        p.handle(Key::Char(']'));
        assert_eq!(p.query(), "api");
        assert!(p.visible().all(|e| e.in_mode(Mode::Sessions)));
    }

    #[test]
    fn quits_on_ctrl_c_anywhere_and_q_in_normal() {
        let mut p = portal();
        assert_eq!(p.handle(Key::CtrlC), Outcome::Quit);
        p.handle(Key::Esc);
        assert_eq!(p.handle(Key::Char('q')), Outcome::Quit);
    }

    #[test]
    fn empty_query_puts_bookmarks_then_the_blocked_agent_first() {
        let p = portal();
        let first: Vec<_> = p
            .visible()
            .take(5)
            .map(|e| (e.name.as_str(), e.pinned))
            .collect();
        // The four bookmarks (api-refactor is blocked and bookmarked), then the done
        // agent's session.
        assert!(first[..4].iter().all(|(_, pinned)| *pinned), "{first:?}");
        assert_eq!(first[4].0, "api-docs-sync");
        assert_eq!(p.need_you(), 2);
    }

    #[test]
    fn row_style_follows_the_preview_flag() {
        let mut p = portal();
        assert_eq!(p.row_style(), RowStyle::Rich);
        p.preview = true;
        assert_eq!(p.row_style(), RowStyle::Slim);
    }
}
