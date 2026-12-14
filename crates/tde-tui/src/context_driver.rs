//! The context sidebar's reads, on workers: the panes, where focus is, the
//! work-item source, the agents' todo lists and the focused branch, each a
//! [`Section`] of its own. The sidebar is drawn at once and fills in as each one
//! arrives; a part not there yet shows a spinner ([`crate::section`]). The UI thread
//! never waits on a multiplexer, git, a forge or the event log.
//!
//! [`ContextSource`] is what the workers read; [`ContextDriver`] owns the
//! [`Sidebar`] and decides when each read is due. [`crate::run::run_context`] is
//! the terminal loop around it.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tde_core::{Check, Graph, ItemId, Locus, NoWork, Reference, WorkItemSource};

use crate::context::{ContextLoad, PaneKey, Sidebar, resolve_target};
use crate::run::{NAV_DEADLINE, RELOAD, TICK, WOKEN_RELOAD, WokenReloads};
use crate::section::{Load, SPIN, Section};
use crate::wake::{Listener, Wake};
use crate::worker::Fetch;

/// The agents' todo lists, by pane: what [`ContextSource::todos`] read.
pub type TodoLists = Arc<dyn Fn(&PaneKey) -> Vec<Check> + Send + Sync>;

/// A work-item source made on a worker ([`ContextSource::work`]).
pub type Work = Box<dyn WorkItemSource + Send>;

/// One read of the panes and agents.
#[derive(Debug, Clone, Default)]
pub struct ContextSnap {
    /// The panes, sessions and agents, filtered to the profile shown.
    pub graph: Graph,
    /// What this read could not read, for the status line.
    pub problem: Option<String>,
}

/// What the sidebar's workers read. Every method but [`ContextSource::command`]
/// and [`ContextSource::now`] runs on a worker thread, and may take as long as a
/// multiplexer, git or a forge does.
pub trait ContextSource: Send + Sync {
    /// The panes and agents now. `Err` says why not: the sidebar keeps the last.
    fn snapshot(&self) -> Result<ContextSnap, String>;
    /// The pane that has focus. `Ok(None)` keeps the one shown: focus is on the
    /// sidebar itself, or the multiplexer cannot say.
    fn focus(&self) -> Result<Option<ItemId>, String> {
        Ok(None)
    }
    /// The sidebar's own pane: what it shows while focus has never left it.
    fn own_pane(&self) -> Option<ItemId> {
        None
    }
    /// Where work items come from. Made once, and again after `:link`.
    fn work(&self) -> Result<Work, String>;
    /// The agents' todo lists, read again.
    fn todos(&self) -> Result<TodoLists, String> {
        Ok(Arc::new(|_: &PaneKey| Vec::new()))
    }
    /// The links of the branch checked out at `at`: its MR or PR and its stack.
    fn branch(&self, at: &Locus) -> Vec<Reference> {
        let _ = at;
        Vec::new()
    }
    /// Now, in seconds since the Unix epoch. On the UI thread: must not block.
    fn now(&self) -> i64;
    /// Run a `:` line the sidebar cannot answer itself (`:link`, `:unlink`) for the
    /// checkout at `at`, on the UI thread: what it said, or the problem.
    fn command(&self, line: &crate::cmdline::Line, at: &Locus) -> Result<String, String> {
        let _ = at;
        Err(format!(":{} is not available here", line.verb.name))
    }
}

/// What the sidebar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Showing {
    /// The focused pane, asked every [`TICK`].
    Focus,
    /// One pane or session, named by its id or name, found in the first snapshot
    /// that has it.
    Target(String),
    /// No pane: the work item is pinned (`--ticket`, `--branch`, `--worktree`).
    Pinned,
}

/// The sidebar and its workers.
pub struct ContextDriver {
    sidebar: Sidebar,
    source: Arc<dyn ContextSource>,
    showing: Showing,
    snap: Section<ContextSnap>,
    focus: Fetch<Result<Option<ItemId>, String>>,
    /// When the last focus read was asked.
    focused: Option<Instant>,
    focus_problem: Option<String>,
    work: Section<Work>,
    todos: Section<TodoLists>,
    /// The branch's links, with the checkout they were read for.
    branch: Section<(Locus, Vec<Reference>)>,
    /// The checkout the next branch read is for.
    branch_at: Arc<Mutex<Locus>>,
    /// The checkout the last branch read was asked for, and when.
    branch_asked: Option<(Locus, Instant)>,
    shown: Option<ItemId>,
    target_problem: Option<String>,
    woken: WokenReloads,
    listener: Listener,
}

impl std::fmt::Debug for ContextDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextDriver")
            .field("showing", &self.showing)
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl ContextDriver {
    /// A driver for `sidebar`, reading from `source`, showing what `showing` says.
    pub fn new(sidebar: Sidebar, source: Arc<dyn ContextSource>, showing: Showing) -> Self {
        Self::with_deadline(sidebar, source, showing, NAV_DEADLINE)
    }

    /// [`ContextDriver::new`] with its own deadline, for tests.
    pub fn with_deadline(
        sidebar: Sidebar,
        source: Arc<dyn ContextSource>,
        showing: Showing,
        deadline: Duration,
    ) -> Self {
        let s = Arc::clone(&source);
        let snap = Section::new("the panes", move || s.snapshot(), deadline);
        let s = Arc::clone(&source);
        let focus = Fetch::new(move || s.focus(), deadline);
        let s = Arc::clone(&source);
        let work = Section::new("the ticket", move || s.work(), deadline);
        let s = Arc::clone(&source);
        let todos = Section::new("the todo lists", move || s.todos(), deadline);
        let branch_at = Arc::new(Mutex::new(Locus::default()));
        let (s, at) = (Arc::clone(&source), Arc::clone(&branch_at));
        let branch = Section::new(
            "the branch",
            move || {
                let at = at.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let links = s.branch(&at);
                Ok((at, links))
            },
            deadline,
        );
        let mut d = Self {
            sidebar,
            source,
            showing,
            snap,
            focus,
            focused: None,
            focus_problem: None,
            work,
            todos,
            branch,
            branch_at,
            branch_asked: None,
            shown: None,
            target_problem: None,
            woken: WokenReloads::new(WOKEN_RELOAD),
            listener: Listener::process(),
        };
        d.publish_load();
        d
    }

    /// Listen to `wake` instead of this process's, for tests.
    #[must_use]
    pub fn with_wake(mut self, wake: Arc<Wake>) -> Self {
        self.listener = Listener::new(wake);
        self
    }

    /// The sidebar, to draw it.
    pub const fn sidebar(&self) -> &Sidebar {
        &self.sidebar
    }

    /// The sidebar, to give it a key.
    pub const fn sidebar_mut(&mut self) -> &mut Sidebar {
        &mut self.sidebar
    }

    /// The pane or session shown.
    pub const fn shown(&self) -> Option<&ItemId> {
        self.shown.as_ref()
    }

    /// Take in what the workers answered and start the reads that are due. Never
    /// waits on a read.
    pub fn pump(&mut self) {
        self.sidebar.set_now(self.source.now());
        let mut again = false;
        if self.snap.poll() {
            if let Some(s) = self.snap.value() {
                self.sidebar.set_graph(s.graph.clone());
                self.find_target();
            }
            again = true;
        }
        again |= self.work.poll();
        again |= self.todos.poll();
        if let Some(r) = self.focus.poll() {
            again |= self.focused_on(r);
        }
        // A ticket fetched in the background, or a refresh: look again.
        again |= self.work.value().is_some_and(|w| w.changed());
        if again {
            self.show();
        }
        if self.branch.poll() {
            self.set_branch();
        }
        self.start_due();
        self.publish_load();
        self.sidebar.set_status(self.problem());
    }

    /// A focus read answered.
    fn focused_on(&mut self, r: Result<Option<ItemId>, String>) -> bool {
        match r {
            Ok(Some(f)) => {
                self.focus_problem = None;
                if self.shown.as_ref() == Some(&f) {
                    return false;
                }
                // A pane the graph does not have yet: read the panes now.
                if self.sidebar.graph().get(&f).is_none() {
                    self.snap.soon();
                }
                self.shown = Some(f);
                true
            }
            Ok(None) => {
                self.focus_problem = None;
                // Focus has never left the sidebar: show where it runs.
                if self.shown.is_none()
                    && let Some(own) = self.source.own_pane()
                {
                    self.shown = Some(own);
                    return true;
                }
                false
            }
            Err(e) => {
                self.focus_problem = Some(e);
                false
            }
        }
    }

    /// With a named target not found yet, look for it in the graph.
    fn find_target(&mut self) {
        let Showing::Target(t) = &self.showing else {
            return;
        };
        if self.shown.is_some() {
            return;
        }
        match resolve_target(self.sidebar.graph(), t) {
            Some(id) => {
                self.shown = Some(id);
                self.target_problem = None;
            }
            None => {
                self.target_problem = Some(format!("--follow: no pane or session named `{t}`"));
            }
        }
    }

    /// Show what is shown with what has arrived.
    fn show(&mut self) {
        let work: &dyn WorkItemSource = match self.work.value() {
            Some(w) => w.as_ref(),
            None => &NoWork,
        };
        let todos = self.todos.value().cloned();
        let todos = |k: &PaneKey| todos.as_ref().map_or_else(Vec::new, |t| t(k));
        self.sidebar.show(self.shown.as_ref(), work, &todos);
        self.set_branch();
    }

    /// The branch's links, if they were read for the checkout shown.
    fn set_branch(&mut self) {
        let links = match self.branch.value() {
            Some((at, links)) if at == self.sidebar.locus() => links.clone(),
            _ => Vec::new(),
        };
        self.sidebar.set_branch(links);
    }

    fn start_due(&mut self) {
        // The daemon said something changed: read the panes, agents and todo lists
        // again now, spaced out ([`WokenReloads`]).
        if self.woken.due(self.listener.woke(), Instant::now()) {
            self.snap.soon();
            self.todos.soon();
            self.branch.soon();
        }
        let every = self.listener.every(RELOAD);
        if self.snap.due(every) {
            self.snap.start();
        }
        if self.todos.due(every) {
            self.todos.start();
        }
        // Made once; again only after `:link`.
        if self.work.due(Duration::MAX) {
            self.work.start();
        }
        if self.showing == Showing::Focus
            && self.focused.is_none_or(|t| t.elapsed() >= TICK)
            && self.focus.start()
        {
            self.focused = Some(Instant::now());
        }
        let at = self.sidebar.locus().clone();
        let moved = self.branch_asked.as_ref().is_none_or(|(a, _)| a != &at);
        if (moved || self.branch.due(every)) && !self.branch.busy() {
            *self
                .branch_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = at.clone();
            if self.branch.start() {
                self.branch_asked = Some((at, Instant::now()));
            }
        }
    }

    /// Tell the sidebar where each part stands. The branch's links read for another
    /// checkout than the one shown are loading again, for this one.
    fn publish_load(&mut self) {
        let here = self.sidebar.locus();
        let branch = match (self.branch.value(), &self.branch_asked) {
            (Some((at, _)), Some((asked, since))) if at != here && asked == here => {
                Load::Loading { since: *since }
            }
            _ => self.branch.status(),
        };
        self.sidebar.set_load(ContextLoad {
            panes: self.snap.status(),
            ticket: self.work.status(),
            todos: self.todos.status(),
            branch,
        });
    }

    /// The status line: a focus read that failed, a target not found, what the
    /// last snapshot could not read, or that the panes are slow.
    fn problem(&self) -> Option<String> {
        if self.snap.stalled() {
            return Some(if self.snap.is_loading() {
                "⋯ still reading the panes".to_owned()
            } else {
                "⋯ the panes are slow: showing the last ones".to_owned()
            });
        }
        self.focus_problem
            .clone()
            .or_else(|| self.target_problem.clone())
            .or_else(|| self.snap.load().problem().map(str::to_owned))
            .or_else(|| self.snap.value().and_then(|s| s.problem.clone()))
    }

    /// Whether any part is still on its first read: its spinner turns.
    pub fn loading(&self) -> bool {
        self.sidebar.load().loading()
    }

    /// How long the loop may wait for an event: a spinner's turn while a part
    /// loads (with `motion`), soon while a read is out, else a tick.
    pub fn wait(&self, motion: bool) -> Duration {
        if motion && self.loading() {
            SPIN
        } else if self.snap.busy()
            || self.focus.busy()
            || self.work.busy()
            || self.todos.busy()
            || self.branch.busy()
        {
            Duration::from_millis(60)
        } else {
            TICK
        }
    }

    /// Wait up to `wait` for a terminal event or the daemon's wake: whether an
    /// event is ready.
    pub fn poll(&self, wait: Duration) -> std::io::Result<bool> {
        self.listener.poll(wait)
    }

    /// Run a `:` line the sidebar handed over; after a `:link` or `:unlink`, the
    /// work-item source is made again, so the pane's ticket follows the link.
    pub fn command(&mut self, line: &crate::cmdline::Line) {
        let at = self.sidebar.locus().clone();
        let said = self.source.command(line, &at);
        let ok = said.is_ok();
        self.sidebar.said(said);
        if ok && matches!(line.verb.name, "link" | "unlink") {
            self.work.soon();
            self.work.start();
        }
    }

    /// `r`: fetch the ticket shown again.
    pub fn refresh(&self) {
        if let Some(w) = self.work.value() {
            w.refresh();
        }
    }
}

#[cfg(test)]
mod tests;
