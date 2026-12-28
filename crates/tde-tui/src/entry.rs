//! Portal rows, built from the entity graph (decision 38: the portal flattens).
//!
//! [`Entries::build`] turns a [`Graph`] into the rows every mode draws from: one per
//! session (carrying its lead agent), one per agent, one per saved conversation, one
//! per project, and one per bookmark whose target has no row of its own. A bookmark
//! on a row puts its jump key on that row instead of a second row, so the target
//! shows once. Build from a profile view ([`Graph::view`]); this module never widens
//! one.

use std::collections::{BTreeMap, HashMap, HashSet};

use tde_core::rollup::{Beneath, Rollup, beneath_session, lead_order, most_urgent, rollup};
use tde_core::{Attention, Detail, EntityKind, Graph, HostId, Item, ItemId, LinkKind, Said, State};

use crate::mode::Mode;

/// How tde currently reaches a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostStatus {
    /// The machine tde runs on.
    Local,
    /// A remote host that answered.
    Up,
    /// A remote host whose items are still arriving.
    Loading,
    /// A remote host that did not answer: its rows are the cache (decision 40).
    Down,
}

impl HostStatus {
    /// A host item's status. Hosts report `error` when unreachable and `working`
    /// while their adapters are still loading.
    pub fn of(item: &Item) -> Self {
        match (&item.detail, item.state) {
            (Detail::Host { local: true, .. }, _) => Self::Local,
            (_, Some(State::Error)) => Self::Down,
            (_, Some(State::Working)) => Self::Loading,
            _ => Self::Up,
        }
    }
}

/// An agent of a session row, with what the row shows when the agent leads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryAgent {
    /// The agent item.
    pub id: ItemId,
    /// Its program.
    pub program: String,
    /// The pane it runs in.
    pub pane: Option<ItemId>,
    /// The name its session has in the agent.
    pub name: Option<String>,
    /// Its state.
    pub state: Option<State>,
    /// Its last status message.
    pub message: Option<String>,
    /// When it last changed.
    pub changed_at: Option<i64>,
    /// Its pane's title.
    pub title: Option<String>,
    /// Whether its pane's directory is gone.
    pub gone: bool,
}

/// What a row stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// A session, carrying its lead agent if it has one.
    Session,
    /// One agent.
    Agent,
    /// A saved agent conversation.
    Conversation,
    /// A project.
    Project,
    /// A bookmark whose target has no row of its own.
    Bookmark,
}

/// One portal row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The item the row acts on.
    pub id: ItemId,
    /// What the row stands for.
    pub row: RowKind,
    /// The kind whose glyph the row shows. A session running an agent shows the agent
    /// glyph, so the row reads as the agent's (decision 38).
    pub kind: EntityKind,
    /// The name shown: the session name for session and agent rows.
    pub name: String,
    /// The agent program for session and agent rows, the saving program for a
    /// conversation.
    pub program: Option<String>,
    /// More agents in the same session. Not shown: a collapsed row counts the level
    /// beneath it, never agents ([`tde_core::rollup`]).
    pub more_agents: usize,
    /// The agents of a session row, for what it rolls up and for the one that leads
    /// it ([`Entry::pick_lead`]).
    pub agents: Vec<EntryAgent>,
    /// The item's own state, before an agent's replaced it.
    pub own_state: Option<State>,
    /// What a session row counts when nothing in it rolls up: its windows (its
    /// panes where there are none).
    pub beneath: Option<(Beneath, usize)>,
    /// A collapsed row's count in words, set on the copy a surface draws
    /// ([`Entry::collapsed`]).
    pub count: Option<String>,
    /// The live state, before the host's reachability is applied.
    pub state: Option<State>,
    /// The agent's last status message, for example what it is blocked on.
    pub message: Option<String>,
    /// The host shown on the row.
    pub host: HostId,
    /// That host's status.
    pub host_status: HostStatus,
    /// Last activity, in seconds since the Unix epoch.
    pub changed_at: Option<i64>,
    /// Whether a bookmark points at the row: it is pinned (decision 26).
    pub pinned: bool,
    /// The bookmark's jump key, when it has one.
    pub mark: Option<char>,
    /// The session the row belongs to, for the "current session last" rule.
    pub session: Option<ItemId>,
    /// The row's directory: a session's first pane cwd, a project's clone. For
    /// `$EDITOR` and copy path.
    pub path: Option<String>,
    /// The agent the row carries: its own id on an agent row, the lead agent on a
    /// session row. "Viewed" is keyed on it, so viewing an agent also demotes the
    /// session row that shows it (decision 26).
    pub agent: Option<ItemId>,
    /// The pane the row's agent runs in, for its screen preview: an agent row's, or a
    /// session row's lead agent's.
    pub pane: Option<ItemId>,
    /// A bookmark row's target and its kind, for the target's preview.
    pub target: Option<(ItemId, EntityKind)>,
    /// When the row's agent last changed (its own, not the session's): when what it
    /// is blocked on began, for the card's send guard.
    pub agent_since: Option<i64>,
    /// What the portal says about the row's agent right now, over its state: `checking`
    /// while an answer waits for its fresh read, `sent` once it went out. Such a row
    /// no longer counts as needing you.
    pub note: Option<&'static str>,
    /// What the row's agent is working on, as its pane's title says: Claude Code's
    /// conversation title. `None` when the pane has no title of its own.
    pub title: Option<String>,
    /// Whether the row's agent runs in a pane whose directory is gone (a removed
    /// worktree): a leftover to close.
    pub gone: bool,
    /// The name the user gave the row's agent's session in the agent (Claude
    /// Code's `/rename`): shown in place of the program. `None` when it has none.
    pub agent_name: Option<String>,
}

impl Entry {
    /// Whether the row comes from the cache of a host that is down or still loading:
    /// stale data never claims that something needs you (as in the nav).
    pub fn cached(&self) -> bool {
        matches!(self.host_status, HostStatus::Down | HostStatus::Loading)
    }

    /// The state to show: a cached row is quiet whatever it last reported.
    pub fn shown_state(&self) -> Option<State> {
        if self.cached() {
            Some(State::Quiet)
        } else {
            self.state
        }
    }

    /// The attention of an agent in `state`: a done result in `viewed` needs nothing
    /// (it is idle), as in the nav.
    fn attention_of(
        id: &ItemId,
        state: Option<State>,
        viewed: &HashSet<ItemId>,
    ) -> Option<Attention> {
        let a = state.map(Attention::from_state)?;
        Some(if a == Attention::DoneUnseen && viewed.contains(id) {
            Attention::Idle
        } else {
            a
        })
    }

    /// Lead the row with the agent that most needs the user, the nav's order
    /// ([`lead_order`] of its attention with `viewed` applied, then the latest
    /// change, then its id): so the row's glyph, its jump target, `]a` and its answer
    /// card are all of the agent the nav puts first. A done result seen does not
    /// lead over one not seen.
    pub fn pick_lead(&mut self, viewed: &HashSet<ItemId>) {
        if self.row != RowKind::Session || self.agents.is_empty() {
            return;
        }
        // On a host that is down or loading every agent is a cache, as in the nav:
        // none leads by what it last said, so the latest change does.
        let cached = self.cached();
        let lead = self
            .agents
            .iter()
            .min_by_key(|a| {
                let attention = if cached {
                    Some(Attention::Cached)
                } else {
                    Self::attention_of(&a.id, a.state, viewed)
                };
                (
                    attention.map_or(u8::MAX, lead_order),
                    std::cmp::Reverse(a.changed_at),
                    a.id.clone(),
                )
            })
            .cloned();
        let Some(lead) = lead else { return };
        self.kind = EntityKind::Agent;
        self.agent = Some(lead.id);
        self.pane = lead.pane;
        self.program = Some(lead.program);
        self.agent_name = lead.name;
        self.state = lead.state.or(self.own_state);
        self.message = lead.message;
        self.agent_since = lead.changed_at;
        self.title = lead.title;
        self.gone = lead.gone;
        self.more_agents = self.agents.len() - 1;
    }

    /// What a collapsed session row shows ([`tde_core::rollup`]): the most urgent
    /// attention of its agents, where a done result in `viewed` needs nothing, as in
    /// the nav. The session's own state counts only when it has no agent: an agent's
    /// state is the more specific, and the nav's block does the same.
    pub fn rollup(&self, viewed: &HashSet<ItemId>) -> Rollup {
        let attention = |id: &ItemId, state: Option<State>| Self::attention_of(id, state, viewed);
        let (unit, n) = self.beneath.unwrap_or((Beneath::Windows, 0));
        if self.cached() {
            return rollup(Some(Attention::Cached), unit, n);
        }
        let urgent = if self.agents.is_empty() {
            attention(self.viewed_key(), self.state)
        } else {
            most_urgent(self.agents.iter().filter_map(|a| attention(&a.id, a.state)))
        };
        rollup(urgent, unit, n)
    }

    /// The row as a surface draws it: a session row wears what it rolls up (its
    /// most urgent need, else a count of its windows), never a working or silent
    /// lead's state, and never an agent count. Other rows, and a cache, as they are.
    #[must_use]
    pub fn collapsed(&self, viewed: &HashSet<ItemId>) -> Self {
        let mut e = self.clone();
        if self.row != RowKind::Session || self.cached() {
            return e;
        }
        let r = self.rollup(viewed);
        e.state = r.state();
        e.count = r.count_text();
        e.more_agents = 0;
        e
    }

    /// The state word: `cached`, or the state's name. An ended conversation has
    /// none: its name says `(ended 12m)` ([`Entry::ended_note`]).
    pub fn word(&self) -> Option<&'static str> {
        if self.cached() {
            return Some("cached");
        }
        self.note.or_else(|| self.state.map(State::name))
    }

    /// The age to show: when the row last changed, but for a silent agent the time it
    /// has been silent (its own, not the session's: a session whose other agent is
    /// working reads `1m`, and the silent one `25m`).
    pub fn shown_age_at(&self) -> Option<i64> {
        match self.shown_state() {
            Some(State::Silent) => self.agent_since.or(self.changed_at),
            _ => self.changed_at,
        }
    }

    /// Whether this row is in `mode`.
    pub fn in_mode(&self, mode: Mode) -> bool {
        match mode {
            Mode::All => self.row != RowKind::Agent,
            Mode::Sessions => self.row == RowKind::Session,
            Mode::Agents => matches!(self.row, RowKind::Agent | RowKind::Conversation),
            Mode::Projects => self.row == RowKind::Project,
            Mode::Bookmarks => self.pinned,
            Mode::History => self.row == RowKind::Conversation,
        }
    }

    /// Whether the default list shows the row (decision 58). Everything but a saved
    /// conversation is listed. A conversation is when its agent runs in a pane now,
    /// or when its last activity is within `window` seconds of `now`; a `window` of
    /// 0 keeps running agents only. A typed search ignores this ([`crate::rank`]);
    /// [`Entry::listed_in`] adds the bookmark exception outside Agents.
    pub fn listed(&self, now: i64, window: i64) -> bool {
        self.row != RowKind::Conversation
            || self.running()
            || (window > 0 && self.changed_at.is_some_and(|t| now - t <= window))
    }

    /// Whether the default list of `mode` shows the row. Agents holds what is live
    /// only ([`Entry::listed`]); elsewhere a bookmarked conversation is listed
    /// whatever its age, as the bookmarks pane shows it.
    pub fn listed_in(&self, mode: Mode, now: i64, window: i64) -> bool {
        mode == Mode::History || self.listed(now, window) || (self.pinned && mode != Mode::Agents)
    }

    /// Whether the row is an agent running in a pane: an agent row, or a saved
    /// conversation merged with one ([`tde_adapters::conversations::merge_live`]
    /// gives it a state).
    pub fn running(&self) -> bool {
        match self.row {
            RowKind::Agent => true,
            RowKind::Conversation => self.state.is_some(),
            _ => false,
        }
    }

    /// `(ended 12m)` for a saved conversation that is not running, `now` being the
    /// time the age is taken against.
    pub fn ended_note(&self, now: i64) -> Option<String> {
        if !self.ended() {
            return None;
        }
        Some(match self.changed_at {
            Some(t) => format!("(ended {})", crate::view::age(now, t)),
            None => "(ended)".to_owned(),
        })
    }

    /// Whether the row is a saved conversation that is not running.
    pub fn ended(&self) -> bool {
        self.row == RowKind::Conversation && self.state.is_none()
    }

    /// Whether the row wants the user's attention, for the portal's ranking: what
    /// needs them (blocked, error) and what wants a look (done and not
    /// viewed). A silent agent is neither: tde has no evidence of a problem. Broader
    /// than [`tde_core::Attention::needs_you`], the count. Cached rows never do: their
    /// state is old.
    pub fn wants_attention(&self, viewed: bool) -> bool {
        match self.shown_state() {
            Some(State::Blocked | State::Error) => true,
            Some(State::Done) => !viewed,
            _ => false,
        }
    }

    /// The id the viewed set is keyed on: the agent's, else the row's own.
    pub fn viewed_key(&self) -> &ItemId {
        self.agent.as_ref().unwrap_or(&self.id)
    }

    /// The text fuzzy search matches: the name first, so match positions below its
    /// length are in the name, then the program and host.
    pub fn haystack(&self) -> String {
        let mut s = self.name.clone();
        if let Some(p) = &self.program {
            s.push(' ');
            s.push_str(p);
        }
        s.push(' ');
        s.push_str(self.host.as_str());
        s
    }
}

/// A host and its status, for the header and the banners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    /// The host.
    pub id: HostId,
    /// Its status.
    pub status: HostStatus,
    /// When its rows were last read, in seconds since the Unix epoch: the age of the
    /// cache a host that is down shows. `None` when its item says no.
    pub cached_at: Option<i64>,
}

/// What History shows of a saved conversation beyond its row: the metadata the
/// `meta.db` cache holds and the last messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConvMeta {
    /// The project it groups under.
    pub project: Option<String>,
    /// The model that last answered.
    pub model: Option<String>,
    /// Where it was held (Hermes).
    pub channel: Option<String>,
    /// User and assistant messages.
    pub messages: Option<u32>,
    /// When it started, seconds since the Unix epoch.
    pub started_at: Option<i64>,
    /// The newest messages, oldest first.
    pub last: Vec<Said>,
    /// The agent's own id for it, for History's copy id.
    pub session: Option<String>,
    /// The command that resumes it, for History's copy resume command.
    pub resume: Vec<String>,
}

/// One pane of a live session, for the session preview's pane list (decision 18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneInfo {
    /// The pane.
    pub id: ItemId,
    /// The window it is in: its index and name. `None` for a pane straight under
    /// the session.
    pub window: Option<(u32, String)>,
    /// Its foreground command.
    pub command: Option<String>,
    /// The name the multiplexer gives it, as a rename sets it: a Rex block's
    /// label, else its window's name (tmux names no pane). `None` when neither has
    /// one beyond an id: a block with no label, a pane straight under a session.
    pub name: Option<String>,
    /// The state of the agent it runs, else its own.
    pub state: Option<State>,
    /// The agent program it runs, if any.
    pub agent: Option<String>,
    /// Whether its directory is gone ([`Item::cwd_gone`]).
    pub gone: bool,
}

/// A pane's own name when it is one: a Rex block's label. A multiplexer that has
/// none names the pane by its id (`%3`, `block:…`), which its item id ends with.
fn own_name(p: &Item) -> Option<String> {
    let id = p.id.as_str();
    let by_id = id
        .strip_suffix(p.name.as_str())
        .is_some_and(|rest| rest.ends_with(['/', ':']));
    (!p.name.is_empty() && !by_id).then(|| p.name.clone())
}

/// The rows of one graph, plus what the header and the first-run block need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entries {
    /// Every row, in a stable order (by kind, then id).
    pub rows: Vec<Entry>,
    /// The History metadata of each saved conversation, by its row's id.
    pub conversations: HashMap<ItemId, ConvMeta>,
    /// Each live session's panes, in window order, by the session's id.
    pub panes: HashMap<ItemId, Vec<PaneInfo>>,
    /// The other project names on a project's directory, by the project row's id:
    /// two sesh sessions on one directory are two projects (`notes` and `reviews`),
    /// and each one's preview names the other.
    pub shared: HashMap<ItemId, Vec<String>>,
    /// Every host, ordered by name.
    pub hosts: Vec<HostInfo>,
    /// Whether any bookmark exists.
    pub has_bookmarks: bool,
    /// Whether any projects root is known.
    pub has_roots: bool,
    /// Whether any agent has reported a state, which needs its status hooks.
    pub has_agent_status: bool,
    /// The worktree each session is in, as the snapshot says: its path and branch,
    /// by the session's id. What a remote row's `{worktree}` and `{branch}` are.
    pub worktrees: HashMap<ItemId, SnapshotWorktree>,
}

/// A session's worktree, as the snapshot reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotWorktree {
    /// Its path on the session's host.
    pub path: String,
    /// Its branch; `None` when detached.
    pub branch: Option<String>,
}

impl Entries {
    /// Lead each session row with the agent that most needs the user, `viewed`
    /// applied ([`Entry::pick_lead`]).
    pub fn relead(&mut self, viewed: &HashSet<ItemId>) {
        for e in &mut self.rows {
            e.pick_lead(viewed);
        }
    }

    /// The rows of `graph`.
    pub fn build(graph: &Graph) -> Self {
        let hosts: BTreeMap<HostId, HostStatus> = graph
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .map(|i| (i.host.clone(), HostStatus::of(i)))
            .collect();
        let status = |h: &HostId| hosts.get(h).copied().unwrap_or(HostStatus::Up);
        let cached_at: BTreeMap<HostId, i64> = graph
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .filter_map(|i| Some((i.host.clone(), i.changed_at?)))
            .collect();

        // One pass for the child index, instead of a scan per session.
        let mut children: HashMap<&ItemId, Vec<&Item>> = HashMap::new();
        for item in graph.items() {
            for p in &item.parents {
                children.entry(p).or_default().push(item);
            }
        }
        let kids = |id: &ItemId| children.get(id).map_or(&[][..], Vec::as_slice);

        // The agents of each session, through its panes (directly or in windows).
        let mut agents_of: HashMap<&ItemId, Vec<&Item>> = HashMap::new();
        let mut cwd_of: HashMap<&ItemId, String> = HashMap::new();
        let mut session_of: HashMap<&ItemId, &Item> = HashMap::new();
        let mut pane_of: HashMap<&ItemId, ItemId> = HashMap::new();
        let mut pane_item_of: HashMap<&ItemId, &Item> = HashMap::new();
        let mut pane_lists: HashMap<ItemId, Vec<PaneInfo>> = HashMap::new();
        let mut beneath_of: HashMap<ItemId, (Beneath, usize)> = HashMap::new();
        for session in graph.items().filter(|i| i.kind() == EntityKind::Session) {
            let mut panes: Vec<&Item> = Vec::new();
            let mut windows: HashMap<&ItemId, (u32, String)> = HashMap::new();
            for c in kids(&session.id) {
                match c.kind() {
                    EntityKind::Pane => panes.push(c),
                    EntityKind::Window => {
                        if let Detail::Window { index } = c.detail {
                            windows.insert(&c.id, (index, c.name.clone()));
                        }
                        panes.extend(
                            kids(&c.id)
                                .iter()
                                .copied()
                                .filter(|p| p.kind() == EntityKind::Pane),
                        );
                    }
                    _ => {}
                }
            }
            // tde's own panes (a layout's nav, context and status line, a toggled
            // nav) are not the user's work: no surface lists or counts them, and
            // none of them is where the session is.
            panes.retain(|p| !p.is_chrome());
            let mut list: Vec<PaneInfo> = panes
                .iter()
                .map(|p| {
                    let agent = p
                        .links
                        .iter()
                        .find(|l| l.kind == LinkKind::Runs)
                        .and_then(|l| graph.get(&l.to));
                    let window = p.parents.iter().find_map(|w| windows.get(w).cloned());
                    PaneInfo {
                        id: p.id.clone(),
                        name: own_name(p).or_else(|| window.as_ref().map(|w| w.1.clone())),
                        window,
                        command: match &p.detail {
                            Detail::Pane { command, .. } => command.clone(),
                            _ => None,
                        },
                        state: agent.and_then(|a| a.state).or(p.state),
                        agent: agent.map(|a| a.name.clone()),
                        gone: p.cwd_gone(),
                    }
                })
                .collect();
            list.sort_by_key(|p| p.window.as_ref().map_or(0, |w| w.0));
            beneath_of.insert(
                session.id.clone(),
                beneath_session(list.iter().map(|p| p.window.as_ref().map(|w| w.0))),
            );
            if !list.is_empty() {
                pane_lists.insert(session.id.clone(), list);
            }
            // A pane whose directory is gone is not where the session is.
            if let Some(cwd) =
                panes
                    .iter()
                    .filter(|p| !p.cwd_gone())
                    .find_map(|p| match &p.detail {
                        Detail::Pane { cwd, .. } => cwd.clone(),
                        _ => None,
                    })
            {
                cwd_of.insert(&session.id, cwd);
            }
            for pane in panes {
                for l in pane.links.iter().filter(|l| l.kind == LinkKind::Runs) {
                    if let Some(agent) = graph.get(&l.to) {
                        agents_of.entry(&session.id).or_default().push(agent);
                        session_of.insert(&agent.id, session);
                        pane_of.insert(&agent.id, pane.id.clone());
                        pane_item_of.insert(&agent.id, pane);
                    }
                }
            }
        }

        let mut rows = Vec::new();
        let mut conversations = HashMap::new();
        for item in graph.items() {
            let base = |row: RowKind, kind: EntityKind| Entry {
                id: item.id.clone(),
                row,
                kind,
                name: item.name.clone(),
                program: None,
                more_agents: 0,
                agents: Vec::new(),
                own_state: item.state,
                beneath: None,
                count: None,
                state: item.state,
                message: None,
                host: item.host.clone(),
                host_status: status(&item.host),
                changed_at: item.changed_at,
                pinned: false,
                mark: None,
                session: None,
                path: None,
                agent: None,
                pane: None,
                target: None,
                agent_since: None,
                note: None,
                title: None,
                gone: false,
                agent_name: None,
            };
            match &item.detail {
                Detail::Session { .. } => {
                    let agents = agents_of.get(&item.id).cloned().unwrap_or_default();
                    let mut e = base(RowKind::Session, EntityKind::Session);
                    e.session = Some(item.id.clone());
                    e.beneath = beneath_of.get(&item.id).copied();
                    e.agents = agents
                        .iter()
                        .map(|a| {
                            let pane = pane_item_of.get(&a.id);
                            EntryAgent {
                                id: a.id.clone(),
                                program: a.name.clone(),
                                pane: pane_of.get(&a.id).cloned(),
                                name: agent_name(a),
                                state: a.state,
                                message: agent_message(a),
                                changed_at: a.changed_at,
                                title: pane.and_then(|p| pane_title(p)),
                                gone: pane.is_some_and(|p| p.cwd_gone()),
                            }
                        })
                        .collect();
                    e.path = cwd_of.get(&item.id).cloned();
                    if !agents.is_empty() {
                        e.pick_lead(&HashSet::new());
                        e.changed_at = agents
                            .iter()
                            .filter_map(|a| a.changed_at)
                            .chain(item.changed_at)
                            .max();
                    }
                    rows.push(e);
                }
                Detail::Agent { .. } => {
                    let mut e = base(RowKind::Agent, EntityKind::Agent);
                    e.agent = Some(item.id.clone());
                    e.pane = pane_of.get(&item.id).cloned();
                    e.program = Some(item.name.clone());
                    e.agent_name = agent_name(item);
                    e.message = agent_message(item);
                    e.agent_since = item.changed_at;
                    if let Some(p) = pane_item_of.get(&item.id) {
                        e.title = pane_title(p);
                        e.gone = p.cwd_gone();
                    }
                    if let Some(s) = session_of.get(&item.id) {
                        e.name = s.name.clone();
                        e.session = Some(s.id.clone());
                        e.path = cwd_of.get(&s.id).cloned();
                    }
                    rows.push(e);
                }
                Detail::Conversation {
                    program,
                    cwd,
                    project,
                    model,
                    channel,
                    messages,
                    started_at,
                    last,
                    session,
                    resume,
                    ..
                } => {
                    let mut e = base(RowKind::Conversation, EntityKind::Conversation);
                    e.program = Some(program.clone());
                    e.path.clone_from(cwd);
                    conversations.insert(
                        item.id.clone(),
                        ConvMeta {
                            project: project.clone(),
                            model: model.clone(),
                            channel: channel.clone(),
                            messages: *messages,
                            started_at: *started_at,
                            last: last.clone(),
                            session: session.clone(),
                            resume: resume.clone(),
                        },
                    );
                    rows.push(e);
                }
                Detail::Project { .. } => {
                    let mut e = base(RowKind::Project, EntityKind::Project);
                    // A project spans hosts: show the clone tde can reach best, the
                    // local one first. Cached only when every clone is down.
                    let clones = graph.clones(&item.id);
                    if let Some(c) = clones.iter().min_by_key(|c| host_order(status(&c.host))) {
                        e.host = c.host.clone();
                        e.host_status = status(&c.host);
                        if let Detail::Worktree { path, .. } = &c.detail {
                            e.path = Some(path.clone());
                        }
                    }
                    e.changed_at = clones
                        .iter()
                        .filter_map(|c| c.changed_at)
                        .chain(item.changed_at)
                        .max();
                    rows.push(e);
                }
                _ => {}
            }
        }

        // Projects that share a directory on one host: each names the others.
        let mut by_dir: BTreeMap<(&HostId, &str), Vec<&Entry>> = BTreeMap::new();
        for r in rows.iter().filter(|r| r.row == RowKind::Project) {
            if let Some(path) = &r.path {
                by_dir.entry((&r.host, path.as_str())).or_default().push(r);
            }
        }
        let mut shared: HashMap<ItemId, Vec<String>> = HashMap::new();
        for group in by_dir.values().filter(|g| g.len() > 1) {
            for r in group {
                let mut others: Vec<String> = group
                    .iter()
                    .filter(|o| o.id != r.id)
                    .map(|o| o.name.clone())
                    .collect();
                others.sort();
                shared.insert(r.id.clone(), others);
            }
        }

        // Bookmarks: a key on the target's row, or a row of their own.
        let mut has_bookmarks = false;
        let mut own = Vec::new();
        for bm in graph.items().filter(|i| i.kind() == EntityKind::Bookmark) {
            has_bookmarks = true;
            let Detail::Bookmark { key } = bm.detail else {
                continue;
            };
            let target = bm
                .links
                .iter()
                .find(|l| l.kind == LinkKind::Bookmarked)
                .map(|l| &l.to);
            let on_row = target.and_then(|t| {
                rows.iter_mut()
                    .find(|r| &r.id == t && r.row != RowKind::Agent)
            });
            match on_row {
                Some(r) => {
                    r.pinned = true;
                    r.mark = r.mark.or(key);
                }
                None => {
                    let host_status = status(&bm.host);
                    let to = target.and_then(|t| graph.get(t));
                    let path = to.and_then(|t| match &t.detail {
                        Detail::Worktree { path, .. } | Detail::Root { path } => Some(path.clone()),
                        Detail::Pane { cwd, .. } => cwd.clone(),
                        _ => None,
                    });
                    own.push(Entry {
                        id: bm.id.clone(),
                        row: RowKind::Bookmark,
                        kind: EntityKind::Bookmark,
                        name: bm.name.clone(),
                        program: None,
                        more_agents: 0,
                        agents: Vec::new(),
                        own_state: None,
                        beneath: None,
                        count: None,
                        state: None,
                        message: None,
                        host: bm.host.clone(),
                        host_status,
                        changed_at: bm.changed_at,
                        pinned: true,
                        mark: key,
                        session: None,
                        path,
                        agent_since: None,
                        note: None,
                        title: None,
                        gone: false,
                        agent_name: None,
                        agent: None,
                        pane: None,
                        target: to.map(|t| (t.id.clone(), t.kind())),
                    });
                }
            }
        }
        rows.extend(own);

        let has_agent_status = graph
            .items()
            .any(|i| i.kind() == EntityKind::Agent && i.state.is_some());
        let worktrees = graph
            .items()
            .filter(|i| i.kind() == EntityKind::Session)
            .filter_map(|s| {
                s.parents
                    .iter()
                    .filter_map(|p| graph.get(p))
                    .find_map(|p| match &p.detail {
                        Detail::Worktree { path, branch, .. } => Some(SnapshotWorktree {
                            path: path.clone(),
                            branch: branch.clone(),
                        }),
                        _ => None,
                    })
                    .map(|w| (s.id.clone(), w))
            })
            .collect();
        Self {
            rows,
            conversations,
            panes: pane_lists,
            shared,
            hosts: hosts
                .into_iter()
                .map(|(id, status)| HostInfo {
                    cached_at: cached_at.get(&id).copied(),
                    id,
                    status,
                })
                .collect(),
            has_bookmarks,
            has_roots: graph.items().any(|i| i.kind() == EntityKind::Root),
            has_agent_status,
            worktrees,
        }
    }

    /// The number of rows in `mode`.
    pub fn count(&self, mode: Mode) -> usize {
        self.rows.iter().filter(|r| r.in_mode(mode)).count()
    }

    /// The rows of `mode` the default list shows ([`Entry::listed`]).
    pub fn count_listed(&self, mode: Mode, now: i64, window: i64) -> usize {
        self.rows
            .iter()
            .filter(|r| r.in_mode(mode) && r.listed_in(mode, now, window))
            .count()
    }

    /// The hosts with this status.
    pub fn hosts_with(&self, status: HostStatus) -> impl Iterator<Item = &HostInfo> {
        self.hosts.iter().filter(move |h| h.status == status)
    }
}

fn pane_title(pane: &Item) -> Option<String> {
    match &pane.detail {
        Detail::Pane { title, .. } => title.clone(),
        _ => None,
    }
}

fn agent_name(agent: &Item) -> Option<String> {
    match &agent.detail {
        Detail::Agent { name, .. } => name.clone(),
        _ => None,
    }
}

fn agent_message(agent: &Item) -> Option<String> {
    match &agent.detail {
        Detail::Agent { message, .. } => message.clone(),
        _ => None,
    }
}

const fn host_order(s: HostStatus) -> u8 {
    match s {
        HostStatus::Local => 0,
        HostStatus::Up => 1,
        HostStatus::Loading => 2,
        HostStatus::Down => 3,
    }
}

#[cfg(test)]
mod tests {
    use tde_adapters::{Adapter, Fake};
    use tde_core::{Profile, ProfileFilter};

    use super::*;

    fn entries(filter: ProfileFilter) -> Entries {
        let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
        Entries::build(&g.view(filter))
    }

    fn row<'a>(e: &'a Entries, row: RowKind, name: &str) -> &'a Entry {
        e.rows
            .iter()
            .find(|r| r.row == row && r.name == name)
            .unwrap_or_else(|| panic!("no {row:?} row {name}"))
    }

    #[test]
    fn one_row_per_session_carrying_its_agent() {
        let e = entries(ProfileFilter::only(Profile::Personal));
        let sessions: Vec<_> = e
            .rows
            .iter()
            .filter(|r| r.row == RowKind::Session)
            .collect();
        // api-refactor, api-docs-sync, api-gateway-tests, api-ios-build, infra.
        assert_eq!(sessions.len(), 5);
        let r = row(&e, RowKind::Session, "api-refactor");
        assert_eq!(r.kind, EntityKind::Agent);
        assert_eq!(r.program.as_deref(), Some("claude"));
        assert_eq!(r.state, Some(State::Blocked));
        assert_eq!(r.message.as_deref(), Some("approval: Bash: rm -rf dist/"));
        assert_eq!(r.host.as_str(), "host-b");
        let plain = row(&e, RowKind::Session, "infra");
        assert_eq!(plain.kind, EntityKind::Session);
        assert_eq!(plain.program, None);
    }

    #[test]
    fn extra_agents_in_one_session_become_plus_n() {
        let mut items = Fake::mockup().snapshot().expect("snapshot");
        // A second, idle agent in the blocked session.
        let h = HostId::new("host-b");
        let s = ItemId::on_host(EntityKind::Session, &h, "rex/api-refactor");
        let agent = Item::new(
            ItemId::on_host(EntityKind::Agent, &h, "2"),
            "pi",
            h.clone(),
            Profile::Personal,
            Detail::Agent {
                program: "pi".to_owned(),
                message: None,
                name: None,
                name_set: false,
            },
        )
        .with_state(State::Idle);
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "2"),
            "2",
            h,
            Profile::Personal,
            Detail::pane(None, None),
        )
        .child_of(&s)
        .link(LinkKind::Runs, &agent.id);
        items.extend([agent, pane]);
        let e = Entries::build(&Graph::build(items).expect("graph"));
        let r = row(&e, RowKind::Session, "api-refactor");
        assert_eq!(r.more_agents, 1);
        assert_eq!(r.program.as_deref(), Some("claude"), "blocked agent leads");
        // Agents mode still lists each agent on its own.
        let agents: Vec<_> = e
            .rows
            .iter()
            .filter(|r| r.row == RowKind::Agent && r.name == "api-refactor")
            .collect();
        assert_eq!(agents.len(), 2);
    }

    /// Story tde-nav-live-noise: a `dev` layout's nav, context and status panes are
    /// tde's own and no surface lists them; a pane where `tde nav` was run by hand,
    /// with no mark, is the user's and is listed.
    #[test]
    fn a_layouts_marked_panes_are_never_listed_and_a_hand_run_nav_is() {
        let mut items = Fake::mockup().snapshot().expect("snapshot");
        let h = HostId::new("host-a");
        let s = ItemId::on_host(EntityKind::Session, &h, "tmux/infra");
        let pane = |key: &str, chrome: Option<&str>| {
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, key),
                key,
                h.clone(),
                Profile::Personal,
                Detail::Pane {
                    // tde's panes come first in the window: the session's directory
                    // is still the user's pane's.
                    cwd: Some("/path/to/elsewhere".to_owned()),
                    command: Some("tde".to_owned()),
                    chrome: chrome.map(str::to_owned),
                    title: None,
                    idle: false,
                    foreground_started: None,
                },
            )
            .child_of(&s)
        };
        items.extend([
            pane("tmux/%20", Some("dev/nav")),
            pane("tmux/%21", Some("dev/context")),
            pane("tmux/%22", Some("dev/status")),
        ]);
        let only_chrome = Entries::build(&Graph::build(items.clone()).expect("graph"));
        assert_eq!(only_chrome.panes.get(&s), None, "{:?}", only_chrome.panes);
        let r = row(&only_chrome, RowKind::Session, "infra");
        assert_ne!(r.path.as_deref(), Some("/path/to/elsewhere"));

        items.push(pane("tmux/%23", None));
        let e = Entries::build(&Graph::build(items).expect("graph"));
        let listed: Vec<&str> = e.panes[&s].iter().map(|p| p.id.as_str()).collect();
        assert_eq!(listed, ["pane:host-a:tmux/%23"]);
    }

    #[test]
    fn agents_mode_lists_each_agent_by_its_session_name() {
        let e = entries(ProfileFilter::only(Profile::Personal));
        let mut agents: Vec<_> = e
            .rows
            .iter()
            .filter(|r| r.row == RowKind::Agent)
            .map(|r| (r.name.as_str(), r.program.as_deref()))
            .collect();
        agents.sort_unstable();
        assert_eq!(
            agents,
            [
                ("api-docs-sync", Some("claude")),
                ("api-gateway-tests", Some("pi")),
                ("api-refactor", Some("claude")),
            ]
        );
        assert!(
            e.rows
                .iter()
                .all(|r| r.row != RowKind::Agent || !r.in_mode(Mode::All))
        );
    }

    #[test]
    fn bookmarks_mark_their_targets_rather_than_repeat_them() {
        let e = entries(ProfileFilter::only(Profile::Personal));
        assert_eq!(row(&e, RowKind::Project, "api").mark, Some('a'));
        assert_eq!(row(&e, RowKind::Session, "api-refactor").mark, Some('r'));
        assert_eq!(e.count(Mode::Bookmarks), 4);
        assert!(e.rows.iter().all(|r| r.row != RowKind::Bookmark));
        assert!(e.has_bookmarks);
    }

    #[test]
    fn rows_on_a_down_host_are_cached_and_quiet() {
        let e = entries(ProfileFilter::ALL);
        let r = row(&e, RowKind::Session, "api-ios-build");
        assert!(r.cached());
        assert_eq!(r.shown_state(), Some(State::Quiet));
        assert_eq!(r.word(), Some("cached"));
        assert!(!row(&e, RowKind::Session, "infra").cached());
        let statuses: Vec<_> = e.hosts.iter().map(|h| h.status).collect();
        assert_eq!(
            statuses,
            [
                HostStatus::Local,
                HostStatus::Up,
                HostStatus::Loading,
                HostStatus::Down
            ]
        );
    }

    #[test]
    fn a_project_shows_its_local_clone() {
        let e = entries(ProfileFilter::ALL);
        let api = row(&e, RowKind::Project, "api");
        assert_eq!(api.host.as_str(), "host-a");
        assert_eq!(api.host_status, HostStatus::Local);
    }

    #[test]
    fn counts_follow_the_profile_view() {
        let personal = entries(ProfileFilter::only(Profile::Personal));
        let all = entries(ProfileFilter::ALL);
        assert!(personal.rows.iter().all(|r| r.name != "billing-fix"));
        assert_eq!(
            all.count(Mode::Sessions),
            personal.count(Mode::Sessions) + 1
        );
        assert_eq!(personal.count(Mode::Projects), 4);
        assert_eq!(personal.hosts.len(), 4, "hosts show in every view");
    }

    /// A pane in a removed worktree is not where its session is, and marks the
    /// agent in it gone. One live pane keeps the session's directory, and the
    /// session itself is not gone.
    #[test]
    fn a_gone_pane_neither_places_its_session_nor_hides_a_live_one() {
        let mut items = Fake::nav().snapshot().expect("snapshot");
        let h = HostId::new("host-a");
        let old = ItemId::on_host(EntityKind::Session, &h, "tmux/old-flags");
        let build = |items: &[Item]| {
            let g = Graph::build(items.to_vec()).expect("graph");
            Entries::build(&g.view(ProfileFilter::ALL))
        };
        let e = build(&items);
        let s = row(&e, RowKind::Session, "old-flags");
        assert_eq!(s.path, None, "no live pane, no directory");
        assert!(s.gone, "its lead agent is in the removed worktree");
        assert!(e.panes[&old].iter().all(|p| p.gone));
        // A live shell opened after the removal, listed after the gone ones.
        items.push(
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, "%42"),
                "%42",
                h.clone(),
                Profile::Personal,
                Detail::pane(Some("/path/to/src/cli"), Some("zsh")),
            )
            .child_of(&old),
        );
        let e = build(&items);
        let s = row(&e, RowKind::Session, "old-flags");
        assert_eq!(s.path.as_deref(), Some("/path/to/src/cli"));
        let gone: Vec<bool> = e.panes[&old].iter().map(|p| p.gone).collect();
        assert!(gone.contains(&true) && gone.contains(&false), "{gone:?}");
    }
}
