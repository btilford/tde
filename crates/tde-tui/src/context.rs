//! The context sidebar (surface P2, decisions 43, 43a): the ticket, checks, plan,
//! links and agents of whatever pane has focus.
//!
//! [`Sidebar`] holds what is shown and answers keys; [`crate::context_view`] draws
//! it; [`crate::run::run_context`] is the loop that follows focus. Nothing here talks
//! to a multiplexer: the loop hands in the focused pane, the work item source and
//! the agents' todo lists.
//!
//! - A pane finds its work item through itself, its session, then its worktree
//!   ([`anchors`]), whichever the source links.
//! - A tab shows only when it has data ([`Sidebar::tabs`]); with none, the sidebar
//!   shows its empty state. The branch's own MR and stack ([`Sidebar::set_branch`])
//!   show in Links with or without a work item.
//! - Checks start from the ticket's acceptance criteria and the plan's or handoff's
//!   tasks, grow from the agents' todo lists (an agent item with a check's words
//!   ticks that check), and shrink to this worktree's repo for work that spans
//!   several ([`Sidebar::checks`]).

use std::path::PathBuf;

use tde_core::{
    Anchor, Check, CheckState, Detail, EntityKind, Graph, HostId, Item, ItemId, LinkKind, Locus,
    Reference, State, WorkItem, WorkItemSource,
};

use crate::keys::Key;
use crate::section::{Load, Status};

/// Where each part the sidebar reads stands, while its loop reads them on workers
/// ([`crate::context_driver::ContextDriver`]). All ready by default: a sidebar
/// handed its data directly shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextLoad {
    /// The panes and agents: where focus is and who works there.
    pub panes: Status,
    /// The work-item source: the ticket shown.
    pub ticket: Status,
    /// The agents' todo lists, from the event log.
    pub todos: Status,
    /// The focused branch's change and stack.
    pub branch: Status,
}

impl Default for ContextLoad {
    fn default() -> Self {
        Self {
            panes: Load::Ready(()),
            ticket: Load::Ready(()),
            todos: Load::Ready(()),
            branch: Load::Ready(()),
        }
    }
}

impl ContextLoad {
    /// Each part, with what its spinner says it reads.
    pub const fn parts(&self) -> [(&'static str, &Status); 4] {
        [
            ("the panes", &self.panes),
            ("the ticket", &self.ticket),
            ("the todo lists", &self.todos),
            ("the branch", &self.branch),
        ]
    }

    /// Whether any part is still on its first read.
    pub fn loading(&self) -> bool {
        self.parts().iter().any(|(_, s)| s.is_loading())
    }
}

/// The sidebar's tabs, in bar order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Tab {
    /// The work item: title, status, description, and counts.
    Ticket,
    /// Acceptance criteria, plan tasks and agent todos.
    Checks,
    /// Plans and handoffs.
    Plan,
    /// Code, environments, notes and other places.
    Links,
    /// The agents on this work.
    Agents,
    /// A tab group of the ticket's layout, by its name (story tde-ticket-layout).
    Group(String),
}

impl Tab {
    /// Every built-in tab, in bar order. A ticket's tab groups come after these.
    pub const ALL: [Self; 5] = [
        Self::Ticket,
        Self::Checks,
        Self::Plan,
        Self::Links,
        Self::Agents,
    ];

    /// The label on the bar for a built-in tab; a group's is its name (the sidebar
    /// knows its label: [`Sidebar::label`]).
    pub fn label(&self) -> &str {
        match self {
            Self::Ticket => "Ticket",
            Self::Checks => "Checks",
            Self::Plan => "Plan",
            Self::Links => "Links",
            Self::Agents => "Agents",
            Self::Group(name) => name,
        }
    }

    /// The built-in tab named `s` (any case), for `--tab`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.label().eq_ignore_ascii_case(s))
    }
}

/// One agent on this work, for the Agents tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    /// The program: `claude`, `opencode`, `pi`.
    pub program: String,
    /// Its state, if known.
    pub state: Option<State>,
    /// Its last change, seconds since the Unix epoch.
    pub changed_at: Option<i64>,
    /// Where it runs: `host-b · api-refactor · pane 1`.
    pub place: String,
    /// The title its program set on its pane: Claude Code's is the conversation's.
    pub title: Option<String>,
    /// The name the user gave its session in the agent (Claude Code's `/rename`),
    /// shown after its icon. `None` when it has none.
    pub name: Option<String>,
    /// Whether its pane's directory is gone (a removed worktree): a leftover with
    /// no state, whatever it last reported.
    pub gone: bool,
}

impl AgentRow {
    /// What its row calls it: its session's name, else the program.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.program)
    }
}

/// Where focus is, for the header and the empty state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// The pane or session item.
    pub id: Option<ItemId>,
    /// What it runs, for example `zsh` or `claude`.
    pub command: Option<String>,
    /// Its directory.
    pub cwd: Option<String>,
    /// Its session's name.
    pub session: Option<String>,
    /// Whether its directory is gone (a removed worktree).
    pub gone: bool,
}

impl Place {
    /// The header's right side: the command, else the session.
    pub fn label(&self) -> Option<&str> {
        self.command.as_deref().or(self.session.as_deref())
    }
}

/// How the sidebar picks its pane (`--follow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Follow {
    /// Whatever pane has focus.
    Focus,
    /// One pane or session, by id or name.
    Target(String),
}

impl Follow {
    /// `focus`, or a target.
    pub fn parse(s: &str) -> Self {
        if s == "focus" {
            Self::Focus
        } else {
            Self::Target(s.to_owned())
        }
    }
}

/// The parent of `item` of `kind`, through `contains`, at most four levels up.
fn ancestor<'a>(graph: &'a Graph, item: &'a Item, kind: EntityKind) -> Option<&'a Item> {
    let mut at = item;
    for _ in 0..4 {
        if at.kind() == kind {
            return Some(at);
        }
        at = at.parents.iter().find_map(|p| graph.get(p))?;
    }
    (at.kind() == kind).then_some(at)
}

/// What a work item may be linked through, for the pane or session `id`: the pane,
/// its session, then the session's worktree.
pub fn anchors(graph: &Graph, id: &ItemId) -> Vec<Anchor> {
    let Some(item) = graph.get(id) else {
        // Not in the snapshot yet: the source may still know the pane itself.
        return match id.as_str().split(':').next() {
            Some("pane") => vec![Anchor::Pane(id.clone())],
            Some("session") => vec![Anchor::Session(id.clone())],
            _ => Vec::new(),
        };
    };
    let mut out = Vec::new();
    if item.kind() == EntityKind::Pane {
        out.push(Anchor::Pane(id.clone()));
    }
    if let Some(s) = ancestor(graph, item, EntityKind::Session) {
        out.push(Anchor::Session(s.id.clone()));
        if let Some(w) = s
            .parents
            .iter()
            .filter_map(|p| graph.get(p))
            .find(|p| p.kind() == EntityKind::Worktree)
        {
            out.push(Anchor::Worktree(w.id.clone()));
        }
    }
    out
}

/// The pane or session `target` names: an item id, else a session's or pane's name.
/// A workmux name (`<icon> api-lint`) finds the session tde shows as `api-lint`.
pub fn resolve_target(graph: &Graph, target: &str) -> Option<ItemId> {
    let id = ItemId::new(target);
    if graph.get(&id).is_some() {
        return Some(id);
    }
    let bare = tde_core::marks::without_icon(target);
    let named = |kind: EntityKind| {
        graph
            .items()
            .find(|i| i.kind() == kind && (i.name == target || i.name == bare))
            .map(|i| i.id.clone())
    };
    named(EntityKind::Session).or_else(|| named(EntityKind::Pane))
}

/// Where an agent's todo list is kept: the host the pane is on, and the event-log
/// key of the pane there (`tmux:%3`, `rex:<block>`). Pane ids repeat across hosts
/// (every tmux server has a `%1`), so the host is part of the key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PaneKey {
    /// The pane's host.
    pub host: HostId,
    /// The status-log key on that host.
    pub key: String,
}

/// The [`PaneKey`] of a pane item. `mux` is its session's.
pub fn pane_key(pane: &Item, mux: &str) -> Option<PaneKey> {
    let rest = pane.id.as_str().strip_prefix("pane:")?;
    let (_, key) = rest.split_once(':')?;
    let last = key.rsplit('/').next()?;
    (!last.is_empty()).then(|| PaneKey {
        host: pane.host.clone(),
        key: format!("{mux}:{last}"),
    })
}

/// The panes of a session, through its windows or directly.
fn panes_of<'a>(graph: &'a Graph, session: &ItemId) -> Vec<&'a Item> {
    let mut out = Vec::new();
    for c in graph.children(session) {
        match c.kind() {
            EntityKind::Pane => out.push(c),
            EntityKind::Window => out.extend(
                graph
                    .children(&c.id)
                    .into_iter()
                    .filter(|p| p.kind() == EntityKind::Pane),
            ),
            _ => {}
        }
    }
    out
}

/// The sessions a work item covers: those it tracks (directly, through a
/// worktree, or through a pane), and every session in a clone of its project.
fn sessions_of(graph: &Graph, work: &Item) -> Vec<ItemId> {
    let mut out: Vec<ItemId> = Vec::new();
    let mut add = |id: &ItemId| {
        if !out.contains(id) {
            out.push(id.clone());
        }
    };
    let sessions_in = |wt: &ItemId| -> Vec<ItemId> {
        graph
            .children(wt)
            .into_iter()
            .filter(|c| c.kind() == EntityKind::Session)
            .map(|c| c.id.clone())
            .collect()
    };
    for l in work.links.iter().filter(|l| l.kind == LinkKind::Tracks) {
        let Some(t) = graph.get(&l.to) else { continue };
        match t.kind() {
            EntityKind::Session => add(&t.id),
            EntityKind::Worktree => sessions_in(&t.id).iter().for_each(&mut add),
            EntityKind::Pane => {
                if let Some(s) = ancestor(graph, t, EntityKind::Session) {
                    add(&s.id);
                }
            }
            _ => {}
        }
    }
    for p in &work.parents {
        if graph
            .get(p)
            .is_some_and(|p| p.kind() == EntityKind::Project)
        {
            for wt in graph.clones(p) {
                sessions_in(&wt.id).iter().for_each(&mut add);
            }
        }
    }
    out
}

/// The agents in `sessions`, through their panes, in session order.
fn agents_in(graph: &Graph, sessions: &[ItemId]) -> Vec<AgentRow> {
    let mut out = Vec::new();
    for s in sessions {
        let Some(session) = graph.get(s) else {
            continue;
        };
        for pane in panes_of(graph, s) {
            for l in pane.links.iter().filter(|l| l.kind == LinkKind::Runs) {
                let Some(agent) = graph.get(&l.to) else {
                    continue;
                };
                let (program, name) = match &agent.detail {
                    Detail::Agent { program, name, .. } => (program.clone(), name.clone()),
                    _ => (agent.name.clone(), None),
                };
                let gone = pane.cwd_gone();
                let title = match &pane.detail {
                    Detail::Pane { title, .. } => title.clone(),
                    _ => None,
                };
                out.push(AgentRow {
                    program,
                    state: agent.state.filter(|_| !gone),
                    changed_at: agent.changed_at,
                    place: format!("{} · {} · pane {}", session.host, session.name, pane.name),
                    title,
                    name,
                    gone,
                });
            }
        }
    }
    out
}

/// The context sidebar's state.
#[derive(Debug, Clone)]
pub struct Sidebar {
    graph: Graph,
    now: i64,
    full: bool,
    following: Option<String>,
    place: Place,
    locus: Locus,
    work: Option<WorkItem>,
    agent_checks: Vec<Check>,
    agents: Vec<AgentRow>,
    repo: Option<String>,
    all_repos: bool,
    tab: Tab,
    scroll: usize,
    /// The first key of a two-key command (`g`), held for the next.
    held: Option<char>,
    /// A count typed before a command, as in vim: `3gt` is the third tab.
    count: Option<usize>,
    /// What a held key could have started, after a key that starts nothing: a
    /// plain hint until the next key, never the problem line.
    flash: Option<String>,
    quit: bool,
    status: Option<String>,
    refresh: bool,
    /// The `:` line, while it is open.
    cmd: Option<crate::cmdline::LineEdit>,
    /// The history `:` shares with the portal, the nav and `tde cmd`.
    cmd_history: crate::cmdline::History,
    /// Your actions, for `:run`'s completion.
    action_names: Vec<(String, String)>,
    /// Keys that run your actions ([`Sidebar::with_action_keys`]).
    action_keys: Vec<(Key, String)>,
    /// Its own keys that `keys.context` unbinds ([`Sidebar::with_unbound_keys`]).
    unbound: Vec<Key>,
    /// A `:` line for the loop to run, which needs tde's state (`:link`).
    command: Option<crate::cmdline::Line>,
    /// What the last `:` line went wrong with, until the next key.
    cmd_problem: Option<String>,
    /// The focused branch's own links: its MR or PR and its stack.
    branch: Vec<Reference>,
    /// Where each part read on a worker stands.
    load: ContextLoad,
}

impl Sidebar {
    /// A sidebar over `graph`, showing nothing until [`Sidebar::show`].
    pub fn new(graph: Graph, now: i64) -> Self {
        Self {
            graph,
            now,
            full: false,
            following: None,
            place: Place::default(),
            locus: Locus::default(),
            work: None,
            agent_checks: Vec::new(),
            agents: Vec::new(),
            repo: None,
            all_repos: false,
            tab: Tab::Ticket,
            scroll: 0,
            held: None,
            count: None,
            flash: None,
            quit: false,
            status: None,
            refresh: false,
            cmd: None,
            cmd_history: crate::cmdline::History::default(),
            action_names: Vec::new(),
            action_keys: Vec::new(),
            unbound: Vec::new(),
            command: None,
            cmd_problem: None,
            branch: Vec::new(),
            load: ContextLoad::default(),
        }
    }

    /// Where each part read on a worker stands: what is still loading draws a
    /// spinner in its place.
    pub fn set_load(&mut self, load: ContextLoad) {
        self.load = load;
    }

    /// Where each part stands.
    pub const fn load(&self) -> &ContextLoad {
        &self.load
    }

    /// Your actions' names and commands, for `:run`'s completion.
    #[must_use]
    pub fn with_actions(mut self, actions: Vec<(String, String)>) -> Self {
        self.action_names = actions;
        self
    }

    /// Keys that run one of your actions on the pane the sidebar shows
    /// (`keys.context: {G: lazygit}`, a `bind:` with scope context), before the
    /// sidebar's own.
    #[must_use]
    pub fn with_action_keys(mut self, keys: Vec<(Key, String)>) -> Self {
        self.action_keys = keys;
        self
    }

    /// Its own keys that `keys.context` unbinds (`{r: none}`,
    /// [`tde_core::custom_actions::binds::defaults::context_unbound`]): they do
    /// nothing, unless a key of yours runs an action on one.
    #[must_use]
    pub fn with_unbound_keys(mut self, keys: Vec<Key>) -> Self {
        self.unbound = keys;
        self
    }

    /// The `:` line's history, shared with the other surfaces.
    #[must_use]
    pub fn with_cmd_history(mut self, history: crate::cmdline::History) -> Self {
        self.cmd_history = history;
        self
    }

    /// What `:` completes against: the sidebar's verbs.
    pub fn cmd_ctx(&self) -> crate::cmdline::Ctx {
        let mut ctx = crate::cmdline::Ctx::new(crate::cmdline::Surface::Context, self.now);
        ctx.actions = self.action_names.clone();
        ctx
    }

    /// The `:` line, while it is open.
    pub const fn cmd_line(&self) -> Option<&crate::cmdline::LineEdit> {
        self.cmd.as_ref()
    }

    /// The `:` line submitted for the loop to run (`:link`, `:unlink`); clears it.
    pub const fn take_command(&mut self) -> Option<crate::cmdline::Line> {
        self.command.take()
    }

    /// What running a `:` line said: a line for the mode line, or a problem.
    pub fn said(&mut self, said: Result<String, String>) {
        match said {
            Ok(m) => self.flash = Some(m),
            Err(e) => self.cmd_problem = Some(e),
        }
    }

    /// What the last `:` line went wrong with.
    pub fn cmd_problem(&self) -> Option<&str> {
        self.cmd_problem.as_deref()
    }

    /// A paste: into the `:` line, on one line. With no line open it is dropped,
    /// never read as keys.
    pub fn paste(&mut self, text: &str) {
        if let Some(edit) = &mut self.cmd {
            let (clean, _) = crate::card::clean_paste(text);
            edit.paste(&clean);
        }
    }

    fn submit(&mut self, line: &str) {
        use crate::cmdline::{ParseError, Surface, parse};
        let parsed = parse(Surface::Context, line);
        if !matches!(parsed, Err(ParseError::Unknown(_)))
            && let Err(e) = self.cmd_history.push(line)
        {
            self.cmd_problem = Some(format!("command history not saved: {e}"));
        }
        match parsed {
            Ok(None) => {}
            Err(e) => self.cmd_problem = Some(e.to_string()),
            Ok(Some(l)) => match l.verb.name {
                "q" => self.quit = true,
                "link" | "unlink" | "run" => self.command = Some(l),
                other => self.cmd_problem = Some(format!(":{other} is not a context command")),
            },
        }
    }

    /// The 50-column layout (`--full`): the Ticket tab lists the acceptance
    /// criteria, links and agents instead of counting them.
    #[must_use]
    pub const fn with_full(mut self, full: bool) -> Self {
        self.full = full;
        self
    }

    /// Open on `tab` once it has data.
    #[must_use]
    pub fn with_tab(mut self, tab: Tab) -> Self {
        self.tab = tab;
        self
    }

    /// Following one named target rather than focus: the header says which.
    #[must_use]
    pub fn following(mut self, target: Option<String>) -> Self {
        self.following = target;
        self
    }

    /// Replace the graph (a fresh snapshot), keeping what is shown until the next
    /// [`Sidebar::show`].
    pub fn set_graph(&mut self, graph: Graph) {
        self.graph = graph;
    }

    /// The graph it reads.
    pub const fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Move "now", for ages.
    pub const fn set_now(&mut self, now: i64) {
        self.now = now;
    }

    /// Now.
    pub const fn now(&self) -> i64 {
        self.now
    }

    /// Show the pane or session `id`: find its work item in `source`, its agents
    /// in the graph, and the todo lists `todos` gives for a pane key.
    pub fn show(
        &mut self,
        id: Option<&ItemId>,
        source: &dyn WorkItemSource,
        todos: &dyn Fn(&PaneKey) -> Vec<Check>,
    ) {
        let item = id.and_then(|i| self.graph.get(i));
        let session = item.and_then(|i| ancestor(&self.graph, i, EntityKind::Session));
        let (command, cwd) = match item.map(|i| &i.detail) {
            Some(Detail::Pane { cwd, command, .. }) => (command.clone(), cwd.clone()),
            _ => (None, None),
        };
        let worktree = session.and_then(|s| {
            s.parents
                .iter()
                .filter_map(|p| self.graph.get(p))
                .find(|p| p.kind() == EntityKind::Worktree)
        });
        let cwd = cwd.or_else(|| match worktree.map(|w| &w.detail) {
            Some(Detail::Worktree { path, .. }) => Some(path.clone()),
            _ => None,
        });
        self.repo = worktree.and_then(|w| {
            w.parents
                .iter()
                .filter_map(|p| self.graph.get(p))
                .find(|p| p.kind() == EntityKind::Project)
                .map(|p| p.name.clone())
        });
        self.place = Place {
            id: id.cloned(),
            command,
            cwd,
            session: session.map(|s| s.name.clone()),
            gone: item.is_some_and(|i| match i.kind() {
                // A session is gone when every pane it has is.
                EntityKind::Session => {
                    // tde's own panes do not count, as in the nav and the portal.
                    let panes: Vec<_> = panes_of(&self.graph, &i.id)
                        .into_iter()
                        .filter(|p| !p.is_chrome())
                        .collect();
                    !panes.is_empty() && panes.iter().all(|p| p.cwd_gone())
                }
                _ => i.cwd_gone(),
            }),
        };
        let anchors = id.map(|i| anchors(&self.graph, i)).unwrap_or_default();
        // A ticket id can come from the worktree's branch or directory: the
        // worktree item's, else the pane's own directory.
        let locus = match worktree.map(|w| &w.detail) {
            Some(Detail::Worktree { path, branch, .. }) => Locus {
                worktree: Some(PathBuf::from(path)),
                branch: branch.clone(),
            },
            _ => Locus {
                worktree: self.place.cwd.as_ref().map(PathBuf::from),
                branch: None,
            },
        };
        self.work = source.locate(&anchors, &locus);
        self.locus = locus;
        let sessions = match self.work.as_ref().and_then(|w| w.item.as_ref()) {
            Some(w) => self
                .graph
                .get(w)
                .map(|w| sessions_of(&self.graph, w))
                .unwrap_or_default(),
            None => session.map(|s| vec![s.id.clone()]).unwrap_or_default(),
        };
        self.agents = if self.work.is_some() {
            agents_in(&self.graph, &sessions)
        } else {
            Vec::new()
        };
        // Todo lists of every agent pane on this work, the focused one first.
        let mut keys: Vec<PaneKey> = Vec::new();
        if let (Some(i), Some(s)) = (item, session)
            && i.kind() == EntityKind::Pane
            && let Detail::Session { mux, .. } = &s.detail
            && let Some(k) = pane_key(i, mux)
        {
            keys.push(k);
        }
        for s in &sessions {
            let Some(Detail::Session { mux, .. }) = self.graph.get(s).map(|s| &s.detail) else {
                continue;
            };
            for p in panes_of(&self.graph, s) {
                if let Some(k) = pane_key(p, mux)
                    && !keys.contains(&k)
                {
                    keys.push(k);
                }
            }
        }
        self.agent_checks = if self.work.is_some() {
            keys.iter().flat_map(todos).collect()
        } else {
            Vec::new()
        };
        self.scroll = 0;
    }

    /// A problem for the status line (a snapshot that failed), or `None`.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }

    /// The first key of a two-key command, while it waits for the second.
    pub const fn held(&self) -> Option<char> {
        self.held
    }

    /// The count typed so far, before `gt` or `gT`.
    pub const fn count(&self) -> Option<usize> {
        self.count
    }

    /// What a held key could have started, after a key that started nothing.
    pub fn flash(&self) -> Option<&str> {
        self.flash.as_deref()
    }

    /// The status line's problem, if any.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Where focus is.
    pub const fn place(&self) -> &Place {
        &self.place
    }

    /// Where the shown pane is: its worktree and branch, what the work item was
    /// located by. The status bar reads the stack position from it.
    pub const fn locus(&self) -> &Locus {
        &self.locus
    }

    /// The work item shown, if any.
    pub const fn work(&self) -> Option<&WorkItem> {
        self.work.as_ref()
    }

    /// The focused branch's own links (its MR or PR, its stack), from the loop:
    /// shown in Links whether or not a work item links them.
    pub fn set_branch(&mut self, links: Vec<Reference>) {
        self.branch = links;
    }

    /// The Links tab's rows: the work item's, then the branch's that it does not
    /// already have (the same change, or a stack).
    pub fn links(&self) -> Vec<Reference> {
        let mut out: Vec<Reference> = self.work.iter().flat_map(|w| w.links.clone()).collect();
        let key = |l: &Reference| -> String {
            let mut words = l.label.split_whitespace();
            let first = words.next().unwrap_or_default().to_ascii_lowercase();
            match first.as_str() {
                "mr" | "pr" => words.next().unwrap_or_default().to_owned(),
                _ => first,
            }
        };
        let have: std::collections::HashSet<String> = out.iter().map(key).collect();
        out.extend(
            self.branch
                .iter()
                .filter(|l| !have.contains(&key(l)))
                .cloned(),
        );
        out
    }

    /// The agents on this work.
    pub fn agents(&self) -> &[AgentRow] {
        &self.agents
    }

    /// The target it follows, when not focus.
    pub fn target(&self) -> Option<&str> {
        self.following.as_deref()
    }

    /// The 50-column layout.
    pub const fn full(&self) -> bool {
        self.full
    }

    /// This worktree's repo, when the focused pane is in one.
    pub fn repo(&self) -> Option<&str> {
        self.repo.as_deref()
    }

    /// Whether Checks shows every repo's items (`A`).
    pub const fn all_repos(&self) -> bool {
        self.all_repos
    }

    /// Every check of the work: the ticket's, then the plans', then what agents
    /// added. An agent todo with a check's words updates that check (who ticked it
    /// is the agent) instead of adding a row.
    pub fn all_checks(&self) -> Vec<Check> {
        let Some(w) = &self.work else {
            return Vec::new();
        };
        let mut out: Vec<Check> = w.acceptance.clone();
        out.extend(w.plans.iter().flat_map(|p| p.tasks.iter().cloned()));
        for a in &self.agent_checks {
            if let Some(c) = out.iter_mut().find(|c| c.same_text(&a.text)) {
                if c.state != CheckState::Done && a.state != CheckState::Open {
                    c.state = a.state;
                    c.ticked.clone_from(&a.ticked);
                }
            } else if !out.iter().any(|c| c.same_text(&a.text)) {
                out.push(a.clone());
            }
        }
        out
    }

    /// The checks Checks shows, and the repos of those it hides: with a repo
    /// focused and `A` off, items of other repos are counted, not listed.
    pub fn checks(&self) -> (Vec<Check>, Vec<String>) {
        let all = self.all_checks();
        let Some(repo) = self.repo.as_deref().filter(|_| !self.all_repos) else {
            return (all, Vec::new());
        };
        let mut hidden: Vec<String> = Vec::new();
        let mut shown = Vec::new();
        for c in all {
            match c.repo.as_deref() {
                Some(r) if r != repo => {
                    if !hidden.iter().any(|h| h == r) {
                        hidden.push(r.to_owned());
                    }
                }
                _ => shown.push(c),
            }
        }
        (shown, hidden)
    }

    /// How many hidden items `checks` leaves out.
    pub fn hidden_count(&self) -> usize {
        let (shown, _) = self.checks();
        self.all_checks().len() - shown.len()
    }

    /// The tabs with data (decision 43). Empty: show the empty state.
    pub fn tabs(&self) -> Vec<Tab> {
        let Some(w) = &self.work else {
            // No work item: the branch's own links, if it has any.
            return if self.branch.is_empty() {
                Vec::new()
            } else {
                vec![Tab::Links]
            };
        };
        let has = |t: &Tab| match t {
            Tab::Ticket => true,
            Tab::Checks => !self.all_checks().is_empty() || !w.done.is_empty(),
            Tab::Plan => !w.plans.is_empty(),
            Tab::Links => !self.links().is_empty(),
            Tab::Agents => !self.agents.is_empty(),
            Tab::Group(_) => true,
        };
        let mut tabs: Vec<Tab> = Tab::ALL.into_iter().filter(|t| has(t)).collect();
        if let Some(t) = &w.ticket {
            let groups = t
                .layout()
                .tabs
                .into_iter()
                .map(|(g, _)| Tab::Group(g.name.clone()));
            tabs.extend(groups);
        }
        tabs
    }

    /// The tab shown: the chosen one, or the first with data when it has none.
    pub fn tab(&self) -> Option<Tab> {
        let tabs = self.tabs();
        if tabs.contains(&self.tab) {
            Some(self.tab.clone())
        } else {
            tabs.first().cloned()
        }
    }

    /// What the bar calls `tab`: a group's label, else its name.
    pub fn label(&self, tab: &Tab) -> String {
        if let Tab::Group(name) = tab
            && let Some(t) = self.work.as_ref().and_then(|w| w.ticket.as_deref())
            && let Some(g) = t.groups.iter().find(|g| &g.name == name)
        {
            return g.title().to_owned();
        }
        tab.label().to_owned()
    }

    /// How far the body is scrolled.
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// Whether the user closed it.
    pub const fn closed(&self) -> bool {
        self.quit
    }

    /// `{n}gt`: tab `n`, counted from 1 among the tabs shown, as vim's tab pages.
    fn go_to(&mut self, n: usize) {
        let tabs = self.tabs();
        match n.checked_sub(1).and_then(|i| tabs.get(i)) {
            Some(t) => {
                self.tab = t.clone();
                self.scroll = 0;
            }
            None => self.flash = Some(format!("no tab {n}: {} tabs", tabs.len())),
        }
    }

    fn cycle(&mut self, forward: bool) {
        let tabs = self.tabs();
        let Some(cur) = self.tab() else { return };
        let i = tabs.iter().position(|t| *t == cur).unwrap_or(0);
        let n = tabs.len();
        let next = if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        self.tab = tabs[next].clone();
        self.scroll = 0;
    }

    /// Whether `r` asked for the ticket to be fetched again; clears the request.
    pub const fn take_refresh(&mut self) -> bool {
        std::mem::replace(&mut self.refresh, false)
    }

    /// Answer one key, as in vim: `gt` `gT` (or Tab, Shift-Tab) cycle tabs and
    /// `{n}gt` goes to tab `n` (`{n}gT` back `n`), `gg` the top, `A` all worktrees,
    /// `j` `k` scroll, `r` fetch the ticket again, `:` the command line (`:link`),
    /// `c` hide (close: the layout
    /// reopens it), also `q` or Esc. The sidebar has no digit keys of its own, so a
    /// count never answers anything.
    pub fn key(&mut self, key: Key) {
        self.flash = None;
        self.cmd_problem = None;
        if let Some(mut edit) = self.cmd.take() {
            let ctx = self.cmd_ctx();
            match edit.key(key, &self.cmd_history, &ctx) {
                crate::cmdline::Edit::Cancel => {}
                crate::cmdline::Edit::Submit(line) => self.submit(&line),
                crate::cmdline::Edit::Continue => self.cmd = Some(edit),
            }
            return;
        }
        if let Some(first) = self.held.take() {
            let count = self.count.take();
            match (first, key) {
                ('g', Key::Char('g')) => self.scroll = 0,
                ('g', Key::Char('t')) => match count {
                    Some(n) => self.go_to(n),
                    None => self.cycle(true),
                },
                ('g', Key::Char('T')) => {
                    for _ in 0..count.unwrap_or(1).min(self.tabs().len()) {
                        self.cycle(false);
                    }
                }
                // Esc only lets go of the held key; C-c still quits.
                (_, Key::Esc) => {}
                (_, Key::Ctrl('c')) => self.quit = true,
                _ => self.flash = Some("gt gT tab · {n}gt tab n · gg top".to_owned()),
            }
            return;
        }
        // A key of yours runs its action, as `:run <name>` does.
        if let Some(name) = self
            .action_keys
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, n)| n.clone())
        {
            self.count = None;
            match crate::cmdline::parse(crate::cmdline::Surface::Context, &format!("run {name}")) {
                Ok(Some(l)) => self.command = Some(l),
                Ok(None) => {}
                Err(e) => self.cmd_problem = Some(e.to_string()),
            }
            return;
        }
        if self.unbound.contains(&key) {
            self.count = None;
            return;
        }
        // A count: digits, a leading 0 never one (vim's `0` is a motion).
        if let Key::Char(d @ '0'..='9') = key
            && (d != '0' || self.count.is_some())
        {
            let digit = usize::from(u8::try_from(d).unwrap_or(b'0') - b'0');
            self.count = Some(
                self.count
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(digit),
            );
            return;
        }
        let act = own_key(key);
        if act == Some(OwnKey::Hold) {
            self.held = Some('g');
            return;
        }
        // Any other key drops a count it does not take.
        self.count = None;
        match act {
            Some(OwnKey::Refresh) => self.refresh = true,
            Some(OwnKey::Command) => self.cmd = Some(crate::cmdline::LineEdit::new()),
            Some(OwnKey::NextTab) => self.cycle(true),
            Some(OwnKey::PrevTab) => self.cycle(false),
            Some(OwnKey::AllRepos) => self.all_repos = !self.all_repos,
            Some(OwnKey::Down) => self.scroll += 1,
            Some(OwnKey::Up) => self.scroll = self.scroll.saturating_sub(1),
            Some(OwnKey::Top) => self.scroll = 0,
            Some(OwnKey::Hide) => self.quit = true,
            Some(OwnKey::Hold) | None => {}
        }
    }
}

/// What the sidebar does on one of its own keys when none is held: its dispatch
/// table. tde-core holds the same keys as data
/// ([`tde_core::custom_actions::binds::defaults::CONTEXT`]), which a `bind:` with
/// scope `context` may take only with `override: true`; a test keeps them equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnKey {
    Refresh,
    Command,
    NextTab,
    PrevTab,
    AllRepos,
    Down,
    Up,
    Top,
    /// `g`: held for the key after it (`gg`, `gt`, `gT`).
    Hold,
    Hide,
}

const fn own_key(key: Key) -> Option<OwnKey> {
    Some(match key {
        Key::Char('r') => OwnKey::Refresh,
        Key::Char(':') => OwnKey::Command,
        Key::Tab => OwnKey::NextTab,
        Key::BackTab => OwnKey::PrevTab,
        Key::Char('A') => OwnKey::AllRepos,
        Key::Char('j') | Key::Down => OwnKey::Down,
        Key::Char('k') | Key::Up => OwnKey::Up,
        Key::Home => OwnKey::Top,
        Key::Char('g') => OwnKey::Hold,
        Key::Char('c' | 'q') | Key::Esc | Key::Ctrl('c') => OwnKey::Hide,
        _ => return None,
    })
}

/// Counts for a list of checks: `(done, total)`.
pub fn tally(checks: &[Check]) -> (usize, usize) {
    (
        checks
            .iter()
            .filter(|c| c.state == CheckState::Done)
            .count(),
        checks.len(),
    )
}

#[cfg(test)]
mod tests;
