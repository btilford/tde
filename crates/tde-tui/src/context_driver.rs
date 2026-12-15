//! The context sidebar's reads, on workers: the panes, where focus is, the
//! work-item source, the agents' todo lists and the focused branch, each a
//! [`Section`] of its own, and the `:link` / `:unlink` lines the user runs. The
//! sidebar is drawn at once and fills in as each one arrives; a part not there yet
//! shows a spinner ([`crate::section`]). Nothing the loop runs waits on a
//! multiplexer, git, a forge or the event log: the source is made without reading
//! any of them ([`ContextSource`]), and `r` only marks the ticket to fetch again
//! (the fetch runs on the work-item source's own thread).
//!
//! [`ContextSource`] is what the workers read; [`ContextDriver`] owns the
//! [`Sidebar`] and decides when each read is due. [`crate::run::run_context`] is
//! the terminal loop around it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tde_core::{Check, Graph, ItemId, Locus, NoWork, Reference, WorkItemSource};

use crate::cmdline::Line;
use crate::context::{ContextLoad, PaneKey, Sidebar, resolve_target};
use crate::run::{NAV_DEADLINE, RELOAD, TICK, WOKEN_RELOAD, WokenReloads};
use crate::section::{Load, Section};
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

/// What the sidebar's workers read. Every method but [`ContextSource::own_pane`]
/// and [`ContextSource::now`] runs on a worker thread, and may take as long as a
/// multiplexer, git or a forge does; those two run on the UI thread and must not
/// block.
pub trait ContextSource: Send + Sync {
    /// The panes and agents now. `Err` says why not: the sidebar keeps the last.
    fn snapshot(&self) -> Result<ContextSnap, String>;
    /// The pane that has focus. `Ok(None)` keeps the one shown: focus is on the
    /// sidebar itself, or the multiplexer cannot say.
    fn focus(&self) -> Result<Option<ItemId>, String> {
        Ok(None)
    }
    /// The sidebar's own pane: what it shows while focus has never left it. On the
    /// UI thread, after a focus read answered.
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
    /// Run a `:` line the sidebar cannot answer itself (`:link`, `:unlink`, and
    /// `:run <name> <shown item>`) for the checkout at `at`: what it said, or the
    /// problem.
    fn command(&self, line: &Line, at: &Locus) -> Result<String, String> {
        let _ = at;
        Err(format!(":{} is not available here", line.verb.name))
    }
}

/// A `:` line that ran: the line, and what it said.
type Ran = (Line, Result<String, String>);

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
    /// Where focus is, asked every [`TICK`] while following it.
    focus: Section<Option<ItemId>>,
    work: Section<Work>,
    todos: Section<TodoLists>,
    /// The branch's links, with the checkout they were read for.
    branch: Section<(Locus, Vec<Reference>), Locus>,
    /// The checkout the last branch read was asked for.
    branch_asked: Option<Locus>,
    /// The `:` line running, for the checkout it was typed in.
    cmd: Fetch<Ran, (Line, Locus)>,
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
        let focus = Section::new("where focus is", move || s.focus(), deadline);
        let s = Arc::clone(&source);
        let work = Section::new("the ticket", move || s.work(), deadline);
        let s = Arc::clone(&source);
        let todos = Section::new("the todo lists", move || s.todos(), deadline);
        let s = Arc::clone(&source);
        let branch = Section::with_arg(
            "the branch",
            move |at: Locus| {
                let links = s.branch(&at);
                Ok((at, links))
            },
            deadline,
        );
        let s = Arc::clone(&source);
        let cmd = Fetch::with_arg(
            move |(line, at): (Line, Locus)| {
                let said = s.command(&line, &at);
                (line, said)
            },
            deadline,
        );
        let mut d = Self {
            sidebar,
            source,
            showing,
            snap,
            focus,
            work,
            todos,
            branch,
            branch_asked: None,
            cmd,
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

    /// Take in what the workers answered, run what the keys asked for (a `:` line,
    /// `r`), and start the reads that are due. Never waits on a read. Returns
    /// whether anything shown changed: the loop draws only then, or for a spinner.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        if let Some(line) = self.sidebar.take_command() {
            self.command(line);
            changed = true;
        }
        if self.sidebar.take_refresh() {
            self.refresh();
            changed = true;
        }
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
        if self.focus.poll() {
            again |= self.focused_on();
        }
        // A ticket fetched in the background, or a refresh: look again.
        again |= self.work.value().is_some_and(|w| w.changed());
        if again {
            self.show();
        }
        if self.branch.poll() {
            self.set_branch();
            changed = true;
        }
        if let Some((line, said)) = self.cmd.poll() {
            self.ran(&line, said);
            changed = true;
        }
        self.start_due();
        let before = self.sidebar.load().clone();
        self.publish_load();
        changed |= *self.sidebar.load() != before;
        let status = self.problem();
        changed |= self.sidebar.status() != status.as_deref();
        self.sidebar.set_status(status);
        changed || again
    }

    /// A focus read answered: whether what is shown moved.
    fn focused_on(&mut self) -> bool {
        match self.focus.load() {
            Load::Ready(Some(f)) => {
                if self.shown.as_ref() == Some(f) {
                    return false;
                }
                let f = f.clone();
                // A pane the graph does not have yet: read the panes now.
                if self.sidebar.graph().get(&f).is_none() {
                    self.snap.soon();
                }
                self.shown = Some(f);
                true
            }
            // Focus has never left the sidebar: show where it runs.
            Load::Ready(None) if self.shown.is_none() => {
                self.shown = self.source.own_pane();
                self.shown.is_some()
            }
            // A read that failed keeps the pane shown; the problem line says why.
            _ => false,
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
                self.target_problem = Some(format!("no pane or session named `{t}`"));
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
        if self.showing == Showing::Focus && self.focus.due(TICK) {
            self.focus.start();
        }
        let at = self.sidebar.locus().clone();
        let moved = self.branch_asked.as_ref() != Some(&at);
        if (moved || self.branch.due(every))
            && !self.branch.busy()
            && self.branch.start_with(at.clone())
        {
            self.branch_asked = Some(at);
        }
    }

    /// Tell the sidebar where each part stands. The branch's links read for another
    /// checkout than the one shown are loading again, for this one.
    fn publish_load(&mut self) {
        let here = self.sidebar.locus();
        let branch = match (self.branch.value(), &self.branch_asked, self.branch.asked()) {
            (Some((at, _)), Some(asked), Some(since)) if at != here && asked == here => {
                Load::Loading { since }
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

    /// The status line: the panes or focus slow to answer, a focus read that
    /// failed, a target not found, a `:` line still running, or what the last
    /// snapshot could not read.
    fn problem(&self) -> Option<String> {
        if self.snap.stalled() {
            return Some(if self.snap.is_loading() {
                "⋯ still reading the panes".to_owned()
            } else {
                "⋯ the panes are slow: showing the last ones".to_owned()
            });
        }
        if self.focus.stalled() {
            return Some("⋯ the multiplexer is slow to say where focus is".to_owned());
        }
        if self.cmd.stalled() {
            return Some("⋯ the command is slow".to_owned());
        }
        self.focus
            .load()
            .problem()
            .map(str::to_owned)
            .or_else(|| self.target_problem.clone())
            .or_else(|| self.snap.load().problem().map(str::to_owned))
            .or_else(|| self.snap.value().and_then(|s| s.problem.clone()))
    }

    /// Whether any part is still on its first read: its spinner turns.
    pub fn loading(&self) -> bool {
        self.sidebar.load().loading()
    }

    /// How long the loop may wait for an event: soon while a read is out, so its
    /// answer shows when it comes, else a tick. [`crate::section::Redraw::wait`]
    /// cuts it to a spinner's frame.
    pub fn wait(&self) -> Duration {
        if self.snap.busy()
            || self.focus.busy()
            || self.work.busy()
            || self.todos.busy()
            || self.branch.busy()
            || self.cmd.busy()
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

    /// Run a `:` line the sidebar handed over, on its worker: one at a time.
    fn command(&mut self, mut line: Line) {
        let at = self.sidebar.locus().clone();
        // `:run <name>` runs on what the sidebar shows, named by its id.
        if line.verb.name == "run"
            && line.words.len() == 1
            && let Some(shown) = &self.shown
        {
            line.words.push(shown.to_string());
        }
        let verb = line.verb.name;
        if self.cmd.start_with((line, at)) {
            self.sidebar.said(Ok(format!("⋯ running :{verb}")));
        } else {
            self.sidebar
                .said(Err(format!(":{verb}: the last command is still running")));
        }
    }

    /// A `:` line ran. After a `:link` or `:unlink`, the work-item source is made
    /// again, so the pane's ticket follows the link.
    fn ran(&mut self, line: &Line, said: Result<String, String>) {
        let ok = said.is_ok();
        self.sidebar.said(said);
        if ok && matches!(line.verb.name, "link" | "unlink") {
            self.work.soon();
            self.work.start();
        }
    }

    /// `r`: mark the ticket shown to fetch again. Nothing runs here: the source
    /// fetches on its own thread and [`WorkItemSource::changed`] says when.
    fn refresh(&self) {
        if let Some(w) = self.work.value() {
            w.refresh();
        }
    }
}

#[cfg(test)]
mod tests;
