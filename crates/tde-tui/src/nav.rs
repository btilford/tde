//! The nav sidebar (surface P1, decisions 37, 38, 42): every host, session and agent
//! in a 34-column pane, so you see where the work stands without leaving yours.
//!
//! The nav groups where the portal flattens (decision 38): a lens from the lens
//! engine gives the headers and their order ([`tde_core::Lenses`]), and each row the
//! lens lists becomes a session block with its agents and panes under it.
//!
//! - [`build`] is the pure step from a graph to [`Group`]s of [`Block`]s.
//! - [`Nav`] holds what is shown, the cursor, the folds and the inputs, and answers
//!   keys and clicks with a [`NavRequest`] for the loop to carry out.
//! - [`layout`] is the pure step from the state to the lines on screen at a width:
//!   which rows show, which fold, and how each one is cut ([`crate::nav_view`] draws
//!   them).
//!
//! Two forms: full (decision 42's default) shows the session blocks with their
//! agents, the inline card of a blocked agent and the last lines of a done one the
//! user has not seen. Condensed (`--dense`, `z`) keeps the 34 columns but shows one
//! row per session. `--full` is the phone's (decision 37): two-line tap targets.
//!
//! Nothing here talks to a multiplexer or reads a file: the loop
//! ([`crate::run::run_nav`]) hands in snapshots, focus and screens from its workers.

use std::collections::{BTreeMap, HashMap, HashSet};

use tde_core::lens::{Level, Row, Section, SectionKey, View};
use tde_core::{
    Attention, EntityKind, Graph, HostId, IconSet, Inputs, Item, ItemId, KeysConfig, Lens, Lenses,
    LinkKind, State, Target,
};
use unicode_width::UnicodeWidthStr;

use crate::entry::{Entries, Entry, HostStatus, PaneInfo, RowKind};
use crate::keys::{Key, KeyError, format_keys, parse_keys};

/// What the nav's source reads on its worker: one snapshot of everything shown.
#[derive(Debug, Clone, Default)]
pub struct NavData {
    /// The entity graph, already narrowed to the profiles shown.
    pub graph: Graph,
    /// The agents whose result the user has seen (the status machine's `viewed`).
    pub viewed: HashSet<ItemId>,
    /// Attention the graph cannot express, for example a stalled agent.
    pub attention: BTreeMap<ItemId, Attention>,
    /// What the snapshot could not read, for the status line.
    pub problem: Option<String>,
}

/// Where the nav's snapshots come from. Called on a worker thread, never the UI
/// thread: a source may run the multiplexer or read the event log.
pub trait NavSource: Send + Sync {
    /// Everything shown, read now. `Err` says why not: the nav keeps the last one.
    fn snapshot(&self) -> Result<NavData, String>;
    /// The pane that has focus. `Ok(None)` keeps the one known: focus is on the
    /// nav itself, or the multiplexer cannot say.
    fn focus(&self) -> Result<Option<ItemId>, String> {
        Ok(None)
    }
    /// What `agent` is blocked on now, read fresh, past any cache: `Ok(Some(message))`
    /// while it is blocked, `Ok(None)` when it is not. A choice is sent only when
    /// this still matches the card. `Err` when it cannot say: nothing is sent.
    fn blocked_on(&self, agent: &ItemId) -> Result<Option<Option<String>>, String> {
        let _ = agent;
        Err("cannot read the agent's state again".to_owned())
    }
    /// Now, in seconds since the Unix epoch.
    fn now(&self) -> i64;
}

/// One agent in a session block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// The agent item.
    pub id: ItemId,
    /// The pane it runs in: where `⏎` jumps and `r` types.
    pub pane: Option<ItemId>,
    /// The program: `claude`, `opencode`, `pi`.
    pub program: String,
    /// Its state as reported, before the host's reachability is applied.
    pub state: Option<State>,
    /// How urgent it is.
    pub attention: Attention,
    /// The last status message: what it is blocked on.
    pub message: Option<String>,
    /// Its last change, seconds since the Unix epoch.
    pub changed_at: Option<i64>,
    /// Whether the user has seen its result.
    pub viewed: bool,
}

impl Agent {
    /// Whether it waits on the user now: blocked, or done and not seen.
    pub fn needs_you(&self) -> bool {
        match self.state {
            Some(State::Blocked) => true,
            Some(State::Done) => !self.viewed,
            _ => false,
        }
    }

    /// Whether it finished and the user has not looked: its last lines show.
    pub fn unseen(&self) -> bool {
        self.state == Some(State::Done) && !self.viewed
    }
}

/// A session block (decision 38), or a row with no session under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The session, or the lens row when no session is under it.
    pub id: ItemId,
    /// Its name.
    pub name: String,
    /// Its host.
    pub host: HostId,
    /// How tde reaches that host.
    pub host_status: HostStatus,
    /// Whether it is a session (it has panes and agents); else a lone lens row.
    pub session: bool,
    /// Its agents, the most urgent first.
    pub agents: Vec<Agent>,
    /// Its panes that run no agent.
    pub panes: Vec<PaneInfo>,
    /// Every pane in it, for "focus is here".
    pub all_panes: Vec<ItemId>,
    /// Its own state, when it reports one.
    pub state: Option<State>,
    /// The most urgent attention in it.
    pub attention: Attention,
    /// Its last activity.
    pub changed_at: Option<i64>,
    /// Its directory, for a row the jump opens a session in.
    pub path: Option<String>,
}

impl Block {
    /// Whether the rows are the cache of a host that is down or still loading: they
    /// show `·` and their age, never a live state.
    pub fn cached(&self) -> bool {
        matches!(self.host_status, HostStatus::Down | HostStatus::Loading)
    }

    /// The agent that leads the block: the first, the most urgent.
    pub fn lead(&self) -> Option<&Agent> {
        self.agents.first()
    }

    /// The state to show: `·` (quiet) for a cached block, else the lead agent's or
    /// its own.
    pub fn shown_state(&self) -> Option<State> {
        if self.cached() {
            return Some(State::Quiet);
        }
        self.lead()
            .and_then(|a| a.state)
            .or(self.state)
            .or_else(|| self.session.then_some(State::Idle))
    }

    /// Whether `text` (lowercase) is in its name, an agent's program or its host.
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.name.to_lowercase().contains(needle)
            || self.host.as_str().to_lowercase().contains(needle)
            || self
                .agents
                .iter()
                .any(|a| a.program.to_lowercase().contains(needle))
    }
}

/// A header of the lens and what is under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// What the header is.
    pub key: SectionKey,
    /// What it says: the host, the status, the work item...
    pub label: String,
    /// The most urgent attention under it.
    pub attention: Attention,
    /// The host's status, for a host header.
    pub host_status: Option<HostStatus>,
    /// The next level's headers.
    pub groups: Vec<Group>,
    /// Its blocks, at the last header level.
    pub blocks: Vec<Block>,
}

impl Group {
    /// What a header counts: the agents under it, and a session with none as one.
    pub fn count(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| b.agents.len().max(1))
            .sum::<usize>()
            + self.groups.iter().map(Self::count).sum::<usize>()
    }
}

/// A lens applied and turned into blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    /// The headers. A lens with no header level has one unnamed group.
    pub groups: Vec<Group>,
    /// How many agents need the user, over everything in the graph.
    pub need_you: usize,
}

/// The lens's group-by path as the nav header writes it: `host › project`.
pub fn lens_label(lens: &Lens) -> String {
    lens.group_by
        .iter()
        .map(|l| l.name().replace('_', "-"))
        .collect::<Vec<_>>()
        .join(" › ")
}

/// The lens `--lens` or `:lens` names: its name, or the first word of one
/// (`status` for `status-agent`) when only one lens starts with it.
pub fn find_lens<'a>(lenses: &'a Lenses, name: &str) -> Result<&'a Lens, String> {
    if let Some(l) = lenses.get(name) {
        return Ok(l);
    }
    let want = name.replace('_', "-");
    let starts: Vec<&Lens> = lenses
        .all()
        .iter()
        .filter(|l| l.name.starts_with(&format!("{want}-")))
        .collect();
    if let [one] = starts.as_slice() {
        return Ok(one);
    }
    let known: Vec<&str> = lenses.all().iter().map(|l| l.name.as_str()).collect();
    Err(format!(
        "unknown lens `{name}`: one of {}",
        known.join(", ")
    ))
}

/// The attention the engine is told, over what states imply: a done agent the user
/// has seen is no longer "done, unseen", and an agent on a host that is down or
/// still loading is cached, whatever it last reported.
fn inputs(graph: &Graph, data: &NavData) -> Inputs {
    let mut attention = data.attention.clone();
    let cached: HashSet<&HostId> = graph
        .items()
        .filter(|i| i.kind() == EntityKind::Host)
        .filter(|i| matches!(HostStatus::of(i), HostStatus::Down | HostStatus::Loading))
        .map(|i| &i.host)
        .collect();
    for a in graph.items().filter(|i| i.kind() == EntityKind::Agent) {
        if cached.contains(&a.host) {
            attention.insert(a.id.clone(), Attention::Cached);
        } else if a.state == Some(State::Done) && data.viewed.contains(&a.id) {
            attention.entry(a.id.clone()).or_insert(Attention::Idle);
        }
    }
    Inputs {
        attention,
        tags: BTreeMap::new(),
    }
}

/// Every session under each item: its worktree, project, root and host, and the
/// work items that track it or anything above it.
fn sessions_under(graph: &Graph) -> HashMap<ItemId, Vec<ItemId>> {
    let mut up: HashMap<&ItemId, HashSet<ItemId>> = HashMap::new();
    for s in graph.items().filter(|i| i.kind() == EntityKind::Session) {
        let mut seen: HashSet<ItemId> = HashSet::new();
        let mut at: Vec<&Item> = vec![s];
        for _ in 0..6 {
            let mut next = Vec::new();
            for i in at {
                for p in &i.parents {
                    if seen.insert(p.clone())
                        && let Some(pi) = graph.get(p)
                    {
                        next.push(pi);
                    }
                }
            }
            at = next;
        }
        seen.insert(s.id.clone());
        up.insert(&s.id, seen);
    }
    let mut out: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    for (s, ups) in &up {
        for u in ups {
            out.entry(u.clone()).or_default().push((*s).clone());
        }
    }
    for w in graph.items().filter(|i| i.kind() == EntityKind::WorkItem) {
        let tracked: HashSet<&ItemId> = w
            .links
            .iter()
            .filter(|l| l.kind == LinkKind::Tracks)
            .map(|l| &l.to)
            .collect();
        let mut list: Vec<ItemId> = up
            .iter()
            .filter(|(_, ups)| ups.iter().any(|u| tracked.contains(u)))
            .map(|(s, _)| (*s).clone())
            .collect();
        list.sort();
        out.insert(w.id.clone(), list);
    }
    for list in out.values_mut() {
        list.sort();
        list.dedup();
    }
    out
}

/// What [`build`] looks rows up in.
struct Parts<'a> {
    graph: &'a Graph,
    entries: Entries,
    under: HashMap<ItemId, Vec<ItemId>>,
    data: &'a NavData,
    hosts: HashMap<HostId, HostStatus>,
    by_host: bool,
    attention: &'a BTreeMap<ItemId, Attention>,
}

impl Parts<'_> {
    fn agent(&self, e: &Entry) -> Agent {
        let viewed = self.data.viewed.contains(&e.id);
        let attention = self
            .attention
            .get(&e.id)
            .copied()
            .unwrap_or_else(|| e.state.map_or(Attention::Cached, Attention::from_state));
        Agent {
            id: e.id.clone(),
            pane: e.pane.clone(),
            program: e.program.clone().unwrap_or_default(),
            state: e.state,
            attention,
            message: e.message.clone(),
            changed_at: e.changed_at,
            viewed,
        }
    }

    fn agents_of(&self, session: &ItemId) -> Vec<Agent> {
        let mut out: Vec<Agent> = self
            .entries
            .rows
            .iter()
            .filter(|e| e.row == RowKind::Agent && e.session.as_ref() == Some(session))
            .map(|e| self.agent(e))
            .collect();
        sort_agents(&mut out);
        out
    }

    fn session_block(&self, session: &ItemId, agents: Vec<Agent>) -> Option<Block> {
        let item = self.graph.get(session)?;
        let panes = self.entries.panes.get(session).cloned().unwrap_or_default();
        let all_panes = panes.iter().map(|p| p.id.clone()).collect();
        let plain: Vec<PaneInfo> = panes.into_iter().filter(|p| p.agent.is_none()).collect();
        let host_status = self.status(&item.host);
        let row = self
            .entries
            .rows
            .iter()
            .find(|e| e.row == RowKind::Session && &e.id == session);
        let changed_at = agents
            .iter()
            .filter_map(|a| a.changed_at)
            .chain(item.changed_at)
            .chain(
                plain
                    .iter()
                    .filter_map(|p| self.graph.get(&p.id)?.changed_at),
            )
            .max();
        let mut attention = agents
            .iter()
            .map(|a| a.attention)
            .min()
            .unwrap_or_else(|| item.state.map_or(Attention::Idle, Attention::from_state));
        if matches!(host_status, HostStatus::Down | HostStatus::Loading) {
            attention = Attention::Cached;
        }
        Some(Block {
            id: session.clone(),
            name: item.name.clone(),
            host: item.host.clone(),
            host_status,
            session: true,
            agents,
            panes: plain,
            all_panes,
            state: item.state,
            attention,
            changed_at,
            path: row.and_then(|r| r.path.clone()),
        })
    }

    fn status(&self, h: &HostId) -> HostStatus {
        self.hosts.get(h).copied().unwrap_or(HostStatus::Up)
    }

    /// The blocks a lens row stands for.
    fn blocks_of(&self, row: &Row) -> Vec<Block> {
        match row.kind {
            EntityKind::Session => self
                .session_block(&row.id, self.agents_of(&row.id))
                .into_iter()
                .collect(),
            EntityKind::Agent => {
                let Some(e) = self
                    .entries
                    .rows
                    .iter()
                    .find(|e| e.row == RowKind::Agent && e.id == row.id)
                else {
                    return Vec::new();
                };
                let agent = self.agent(e);
                match &e.session {
                    Some(s) => self.session_block(s, vec![agent]).into_iter().collect(),
                    None => vec![self.lone(row, vec![agent])],
                }
            }
            _ => {
                let sessions: Vec<&ItemId> = self
                    .under
                    .get(&row.id)
                    .map(|l| l.iter().collect())
                    .unwrap_or_default();
                let mut out: Vec<Block> = sessions
                    .into_iter()
                    .filter(|s| {
                        !self.by_host || self.graph.get(s).is_some_and(|i| i.host == row.host)
                    })
                    .filter_map(|s| self.session_block(s, self.agents_of(s)))
                    .collect();
                out.sort_by(|a, b| {
                    (a.attention, std::cmp::Reverse(a.changed_at), &a.name).cmp(&(
                        b.attention,
                        std::cmp::Reverse(b.changed_at),
                        &b.name,
                    ))
                });
                out
            }
        }
    }

    fn lone(&self, row: &Row, agents: Vec<Agent>) -> Block {
        let item = self.graph.get(&row.id);
        let path = self
            .entries
            .rows
            .iter()
            .find(|e| e.id == row.id && e.row != RowKind::Agent)
            .and_then(|e| e.path.clone());
        Block {
            id: row.id.clone(),
            name: row.name.clone(),
            host: row.host.clone(),
            host_status: self.status(&row.host),
            session: false,
            agents,
            panes: Vec::new(),
            all_panes: Vec::new(),
            state: item.and_then(|i| i.state),
            attention: if matches!(
                self.status(&row.host),
                HostStatus::Down | HostStatus::Loading
            ) {
                Attention::Cached
            } else {
                row.attention
            },
            changed_at: row.changed_at,
            path,
        }
    }

    fn group(&self, s: &Section) -> Group {
        let mut blocks: Vec<Block> = Vec::new();
        for row in &s.rows {
            for b in self.blocks_of(row) {
                // A session reached through two rows of one header shows once, with
                // the agents of both.
                if let Some(have) = blocks.iter_mut().find(|h| h.id == b.id) {
                    for a in b.agents {
                        if !have.agents.iter().any(|x| x.id == a.id) {
                            have.agents.push(a);
                        }
                    }
                    sort_agents(&mut have.agents);
                } else {
                    blocks.push(b);
                }
            }
        }
        let host_status = match &s.key {
            SectionKey::Host(h) => Some(self.status(h)),
            _ => None,
        };
        let label = match &s.key {
            SectionKey::Host(h) => h.as_str().to_uppercase(),
            SectionKey::Status(a) => a.label().to_uppercase(),
            _ => s.label.clone(),
        };
        Group {
            key: s.key.clone(),
            label,
            attention: s.attention,
            host_status,
            groups: s.sections.iter().map(|c| self.group(c)).collect(),
            blocks,
        }
    }
}

fn placed(groups: &[Group], out: &mut HashSet<ItemId>) {
    for g in groups {
        out.extend(g.blocks.iter().map(|b| b.id.clone()));
        placed(&g.groups, out);
    }
}

fn place_orphans(parts: &Parts<'_>, lens: &Lens, groups: &mut Vec<Group>) {
    let mut have = HashSet::new();
    placed(groups, &mut have);
    let mut orphans: Vec<Block> = parts
        .graph
        .items()
        .filter(|i| i.kind() == EntityKind::Session && !have.contains(&i.id))
        .filter_map(|s| parts.session_block(&s.id, parts.agents_of(&s.id)))
        .collect();
    orphans.sort_by(|a, b| {
        (a.attention, std::cmp::Reverse(a.changed_at), &a.name).cmp(&(
            b.attention,
            std::cmp::Reverse(b.changed_at),
            &b.name,
        ))
    });
    let first = lens.group_by.first().filter(|_| lens.group_by.len() > 1);
    for b in orphans {
        let key = match first {
            Some(Level::Host) => SectionKey::Host(b.host.clone()),
            // A session with no agent has its own status: idle, cached.
            Some(Level::Status) => SectionKey::Status(b.attention),
            _ => SectionKey::Ungrouped,
        };
        if let Some(g) = groups.iter_mut().find(|g| g.key == key) {
            g.blocks.push(b);
            continue;
        }
        let at = match &key {
            SectionKey::Status(a) => groups
                .iter()
                .position(|g| {
                    matches!(g.key, SectionKey::Status(x) if x > *a)
                        || g.key == SectionKey::Ungrouped
                })
                .unwrap_or(groups.len()),
            _ => groups.len(),
        };
        let (label, host_status) = match &key {
            SectionKey::Status(a) => (a.label().to_uppercase(), None),
            SectionKey::Host(h) => (h.as_str().to_uppercase(), Some(parts.status(h))),
            _ => (
                lens.group_by
                    .first()
                    .filter(|_| lens.group_by.len() > 1)
                    .map_or_else(String::new, |l| l.none_label().to_uppercase()),
                None,
            ),
        };
        groups.insert(
            at,
            Group {
                key,
                label,
                attention: b.attention,
                host_status,
                groups: Vec::new(),
                blocks: vec![b],
            },
        );
    }
}

fn sort_agents(agents: &mut [Agent]) {
    agents.sort_by(|a, b| {
        (a.attention, std::cmp::Reverse(a.changed_at), &a.id).cmp(&(
            b.attention,
            std::cmp::Reverse(b.changed_at),
            &b.id,
        ))
    });
}

/// Apply `lens` to `data` and turn its rows into session blocks.
pub fn build(data: &NavData, lenses: &Lenses, lens: &Lens) -> Model {
    let graph = &data.graph;
    let inputs = inputs(graph, data);
    let view: View = lens.apply(graph, lenses.groups(), &inputs);
    let entries = Entries::build(graph);
    let hosts = entries
        .hosts
        .iter()
        .map(|h| (h.id.clone(), h.status))
        .collect();
    let parts = Parts {
        graph,
        under: sessions_under(graph),
        data,
        hosts,
        by_host: lens.group_by.contains(&Level::Host),
        attention: &inputs.attention,
        entries,
    };
    let mut groups: Vec<Group> = view.sections.iter().map(|s| parts.group(s)).collect();
    if !view.rows.is_empty() {
        let section = Section {
            key: SectionKey::Ungrouped,
            label: String::new(),
            attention: Attention::Cached,
            sections: Vec::new(),
            rows: view.rows.clone(),
        };
        groups.push(parts.group(&section));
    }
    // Sessions no row reached: a lens of projects over a multiplexer that reports
    // sessions with no project yet. The nav shows every session, so they go under
    // their host's header, or in a trailing group.
    if lens.filter == tde_core::lens::Filter::default() {
        place_orphans(&parts, lens, &mut groups);
    }
    // One predicate for the footer and the status lens's NEEDS YOU header: an agent
    // that is blocked, on a host that answers.
    let need_you = parts
        .entries
        .rows
        .iter()
        .filter(|e| e.row == RowKind::Agent)
        .filter(|e| {
            parts
                .attention
                .get(&e.id)
                .copied()
                .unwrap_or_else(|| e.state.map_or(Attention::Cached, Attention::from_state))
                == Attention::NeedsYou
        })
        .count();
    Model { groups, need_you }
}

/// What kind of question a blocked agent asks, from its block kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// A tool or command needs approval: numbered choices.
    Approval,
    /// A question to answer in words: `r` replies.
    Question,
    /// A password, login or token: answered in the pane only, never typed by tde.
    Secret,
}

/// One answer on a card, as the agent's own prompt numbers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The digit that answers it.
    pub key: char,
    /// What the prompt says.
    pub label: String,
    /// Whether the answer is anything but a plain yes or no: "always", "don't ask
    /// again", "allow all edits during this session". It needs a second press.
    pub persists: bool,
    /// What the card shows, never the same as another choice's: `Yes`,
    /// `Yes, session (2×)`, `Always (2×)`, `No`.
    pub short: String,
}

impl Choice {
    /// The short form a card shows ([`Choice::short`] as stored).
    pub fn short(&self) -> String {
        self.short.clone()
    }
}

/// The first word of a label, capitalised, without its punctuation.
fn first_word(label: &str) -> String {
    let w: String = label
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '-')
        .collect();
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Whether a choice is a plain yes or a no: the only answers one press may send.
/// Anything else (always, for the session, for the project, all edits, or words
/// tde does not know) lasts or may last, so it takes two.
fn plain(label: &str) -> bool {
    let l = label.trim().to_lowercase();
    let lasting = [
        "always",
        "don't ask",
        "do not ask",
        "session",
        "all edits",
        "allow all",
        "for this project",
        "project",
        "remember",
        "auto",
    ];
    if lasting.iter().any(|w| l.contains(w)) {
        return false;
    }
    let bare = l.trim_end_matches(['.', '!']);
    bare == "yes"
        || bare == "y"
        || bare == "no"
        || bare == "n"
        || l.starts_with("no,")
        || l.starts_with("no ")
}

/// The short forms of a prompt's choices, made distinct: a plain answer is its first
/// word; a lasting one says how it lasts, `Always (2×)` or `Yes, session (2×)`.
fn shorts(labels: &[(String, bool)]) -> Vec<String> {
    let mut out: Vec<String> = labels
        .iter()
        .map(|(label, persists)| {
            if !persists {
                return first_word(label);
            }
            let l = label.to_lowercase();
            let how = if l.contains("always") || l.contains("don't ask") || l.contains("do not ask")
            {
                return "Always (2×)".to_owned();
            } else if l.contains("session") {
                "session"
            } else if l.contains("project") {
                "project"
            } else if l.contains("all edits") || l.contains("allow all") {
                "all"
            } else {
                "more"
            };
            format!("{}, {how} (2×)", first_word(label))
        })
        .collect();
    // Two the same: say more of the label until they differ.
    for i in 0..out.len() {
        for j in 0..out.len() {
            if i != j && out[i] == out[j] {
                let words: Vec<&str> = labels[j].0.split_whitespace().take(4).collect();
                let mark = if labels[j].1 { " (2×)" } else { "" };
                out[j] = format!("{}{mark}", words.join(" ").trim_end_matches(','));
            }
        }
    }
    out
}

/// A blocked agent's inline card: the question and its choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The kind.
    pub kind: CardKind,
    /// The question.
    pub question: String,
    /// The numbered answers the agent's prompt shows, when they were read from its
    /// pane; empty until then, and for a question or a secret.
    pub choices: Vec<Choice>,
}

/// The card of a status message as the status machine writes it, `<kind>: <text>`.
/// The choices are not in the message: [`parse_choices`] reads them off the pane.
/// A question is answered with `r`; a sudo or auth prompt only in the pane.
pub fn card(message: Option<&str>) -> Card {
    let text = message.unwrap_or("").trim();
    let (kind, rest) = match text.split_once(':') {
        Some((k, rest)) => match k.trim() {
            "approval" => (CardKind::Approval, rest.trim()),
            "clarify" | "input" => (CardKind::Question, rest.trim()),
            "sudo" | "auth" => (CardKind::Secret, rest.trim()),
            _ => (CardKind::Question, text),
        },
        None => match text {
            "approval" => (CardKind::Approval, ""),
            "sudo" | "auth" => (CardKind::Secret, ""),
            _ => (CardKind::Question, text),
        },
    };
    // No `?` after a command: it would read as part of it, and it is a glob.
    let question = match (kind, rest.is_empty()) {
        (CardKind::Approval, false) => format!("Allow {rest}"),
        (CardKind::Approval, true) => "Wants approval".to_owned(),
        (CardKind::Secret, _) if rest.is_empty() => "Wants a password".to_owned(),
        (CardKind::Question, true) => "Waiting on you".to_owned(),
        _ => rest.to_owned(),
    };
    Card {
        kind,
        question,
        choices: Vec::new(),
    }
}

/// The numbered choices of the prompt at the bottom of a pane's screen: `1. Yes`
/// on lines of their own (a cursor `❯` before one is fine), or several on one line
/// (`1 yes   2 always   3 no`). They must run 1, 2, 3... with at least two; any
/// other screen has none. The answer that lasts is the one that says "always" or
/// "don't ask again".
pub fn parse_choices(screen: &[String]) -> Vec<Choice> {
    // Each line's choices, from the bottom up: the prompt is the last thing shown.
    let mut found: Vec<(char, String)> = Vec::new();
    for line in screen.iter().rev() {
        let mut here = choices_in(line);
        if here.is_empty() {
            if found.is_empty() {
                continue;
            }
            break;
        }
        here.extend(found);
        found = here;
        if found.first().is_some_and(|(k, _)| *k == '1') {
            break;
        }
    }
    let run = found
        .iter()
        .zip('1'..='9')
        .take_while(|((k, _), want)| k == want)
        .count();
    if run < 2 {
        return Vec::new();
    }
    let found: Vec<(char, String, bool)> = found
        .into_iter()
        .take(run)
        .map(|(key, label)| {
            let persists = !plain(&label);
            (key, label, persists)
        })
        .collect();
    let labels: Vec<(String, bool)> = found.iter().map(|(_, l, p)| (l.clone(), *p)).collect();
    found
        .into_iter()
        .zip(shorts(&labels))
        .map(|((key, label, persists), short)| Choice {
            key,
            label,
            persists,
            short,
        })
        .collect()
}

/// The `<digit> <label>` choices on one line.
fn choices_in(line: &str) -> Vec<(char, String)> {
    let t = line.trim().trim_start_matches(['❯', '>', '›', '│', ' ']);
    let chars: Vec<char> = t.chars().collect();
    let mut starts = Vec::new();
    for i in 0..chars.len() {
        let c = chars[i];
        if !('1'..='9').contains(&c) {
            continue;
        }
        // At the start, or after two spaces (or a cursor): a choice, not a number
        // inside a label.
        let lead = i == 0
            || (i >= 2 && chars[i - 1] == ' ' && chars[i - 2] == ' ')
            || (i >= 2 && chars[i - 1] == ' ' && matches!(chars[i - 2], '❯' | '>'));
        let next = chars.get(i + 1).copied();
        let sep = matches!(next, Some('.' | ')' | ' '));
        if lead && sep && chars.get(i + 2).is_some_and(|c| !c.is_ascii_digit()) {
            starts.push(i);
        }
    }
    let mut out = Vec::new();
    for (n, &i) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(chars.len());
        let label: String = chars[i + 1..end]
            .iter()
            .collect::<String>()
            .trim_start_matches(['.', ')'])
            .trim()
            .trim_start_matches(['❯', '>'])
            .trim()
            .to_owned();
        if label.is_empty() {
            return Vec::new();
        }
        out.push((chars[i], label));
    }
    out
}

/// The last `n` lines worth showing of a pane's screen: blank lines, rules and box
/// edges, and an empty prompt are dropped, so a finished agent shows what it said.
pub fn last_lines(screen: &[String], n: usize) -> Vec<String> {
    let worth = |l: &&String| {
        let t = l.trim();
        if t.is_empty() {
            return false;
        }
        // Only box-drawing and rule characters.
        if t.chars().all(|c| {
            matches!(
                c,
                '─' | '━' | '│' | '╭' | '╮' | '╰' | '╯' | '-' | '=' | '_' | ' '
            )
        }) {
            return false;
        }
        // An empty input prompt: `>`, `❯`, `$`, `│ >`.
        let bare = t.trim_matches(|c| c == '│' || c == ' ');
        !matches!(bare, ">" | "❯" | "$" | "%" | "#")
    };
    let kept: Vec<&String> = screen.iter().filter(worth).collect();
    kept[kept.len().saturating_sub(n)..]
        .iter()
        .map(|l| l.trim_end().to_owned())
        .collect()
}

/// What the cursor rests on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LineKey {
    /// A block's head (in condensed form, its one row).
    Block(ItemId),
    /// An agent in a block: the block's id and the agent's.
    Agent(ItemId, ItemId),
    /// A pane that runs no agent: the block's id and the pane's.
    Pane(ItemId, ItemId),
}

impl LineKey {
    fn block(&self) -> &ItemId {
        match self {
            Self::Block(b) | Self::Agent(b, _) | Self::Pane(b, _) => b,
        }
    }
}

/// What a click lands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// A row the cursor can rest on.
    Line(LineKey),
    /// A block's fold glyph.
    Fold(ItemId),
    /// A card's choice: the agent and the digit.
    Choice(ItemId, char),
    /// A lens in the picker, by its index.
    Lens(usize),
}

/// The nav's actions, which `keys.nav` binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavAction {
    /// The next row.
    Down,
    /// The row before.
    Up,
    /// The first row.
    Top,
    /// The last row.
    Bottom,
    /// Half a screen down.
    PageDown,
    /// Half a screen up.
    PageUp,
    /// Switch full and condensed (decision 42).
    Toggle,
    /// Fold or unfold the block under the cursor.
    Fold,
    /// Unfold the block.
    Open,
    /// Fold the block.
    Close,
    /// The lens picker.
    Lens,
    /// The command line (`:lens`).
    Command,
    /// Filter the blocks.
    Filter,
    /// Jump to the pane.
    Jump,
    /// Reply to the agent.
    Reply,
    /// The keys.
    Help,
    /// Close the nav.
    Quit,
}

impl NavAction {
    /// Every action, in `tde keys` order.
    pub const ALL: [Self; 17] = [
        Self::Down,
        Self::Up,
        Self::Top,
        Self::Bottom,
        Self::PageDown,
        Self::PageUp,
        Self::Toggle,
        Self::Fold,
        Self::Open,
        Self::Close,
        Self::Lens,
        Self::Command,
        Self::Filter,
        Self::Jump,
        Self::Reply,
        Self::Help,
        Self::Quit,
    ];

    /// The name `keys.nav` uses, `nav:toggle`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Down => "nav:down",
            Self::Up => "nav:up",
            Self::Top => "nav:top",
            Self::Bottom => "nav:bottom",
            Self::PageDown => "nav:page-down",
            Self::PageUp => "nav:page-up",
            Self::Toggle => "nav:toggle",
            Self::Fold => "nav:fold",
            Self::Open => "nav:open",
            Self::Close => "nav:close",
            Self::Lens => "nav:lens",
            Self::Command => "nav:command",
            Self::Filter => "nav:filter",
            Self::Jump => "nav:jump",
            Self::Reply => "nav:reply",
            Self::Help => "nav:help",
            Self::Quit => "nav:quit",
        }
    }

    /// What it does, for `tde keys` and `?`.
    pub const fn what(self) -> &'static str {
        match self {
            Self::Down => "next row",
            Self::Up => "previous row",
            Self::Top => "first row",
            Self::Bottom => "last row",
            Self::PageDown => "half a page down",
            Self::PageUp => "half a page up",
            Self::Toggle => "full or condensed",
            Self::Fold => "fold or unfold the block",
            Self::Open => "unfold the block",
            Self::Close => "fold the block",
            Self::Lens => "pick a lens",
            Self::Command => "command line (:lens)",
            Self::Filter => "filter",
            Self::Jump => "jump to the pane",
            Self::Reply => "reply to the agent",
            Self::Help => "these keys",
            Self::Quit => "close the nav",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

/// The nav's keys: its defaults, then `keys.nav`. One key each; the digits answer
/// a card and are not rebound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavKeys {
    map: Vec<(Key, NavAction)>,
}

impl Default for NavKeys {
    fn default() -> Self {
        use NavAction as A;
        let c = Key::Char;
        Self {
            map: vec![
                (c('j'), A::Down),
                (Key::Down, A::Down),
                (c('k'), A::Up),
                (Key::Up, A::Up),
                (c('g'), A::Top),
                (Key::Home, A::Top),
                (c('G'), A::Bottom),
                (Key::End, A::Bottom),
                (Key::Ctrl('d'), A::PageDown),
                (Key::PageDown, A::PageDown),
                (Key::Ctrl('u'), A::PageUp),
                (Key::PageUp, A::PageUp),
                (c('z'), A::Toggle),
                (c(' '), A::Fold),
                (Key::Tab, A::Fold),
                (c('l'), A::Open),
                (Key::Right, A::Open),
                (c('h'), A::Close),
                (Key::Left, A::Close),
                (c('L'), A::Lens),
                (c(':'), A::Command),
                (c('/'), A::Filter),
                (Key::Enter, A::Jump),
                (c('r'), A::Reply),
                (c('?'), A::Help),
                (c('q'), A::Quit),
                (Key::Ctrl('c'), A::Quit),
            ],
        }
    }
}

impl NavKeys {
    /// The defaults with `keys.nav` over them. A sequence, an unknown action or the
    /// multiplexer prefix is refused, like the portal's keys.
    pub fn from_config(config: &KeysConfig) -> Result<Self, KeyError> {
        let mut keys = Self::default();
        let prefix = parse_keys(&config.prefix)?;
        for (spec, name) in &config.nav {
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
            keys.map.retain(|(have, _)| have != key);
            if name != "none" {
                let a = NavAction::from_name(name)
                    .ok_or_else(|| KeyError::UnknownAction(name.clone()))?;
                keys.map.push((*key, a));
            }
        }
        Ok(keys)
    }

    /// The action on `key`.
    pub fn action(&self, key: Key) -> Option<NavAction> {
        self.map.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
    }

    /// The keys of `action`, as `tde keys` writes them.
    pub fn keys_for(&self, action: NavAction) -> Vec<String> {
        self.map
            .iter()
            .filter(|(_, a)| *a == action)
            .map(|(k, _)| k.to_string())
            .collect()
    }

    /// The first key of `action`, for a hint.
    pub fn hint(&self, action: NavAction) -> Option<String> {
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

/// A line being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// `/`: the filter, applied as it is typed.
    Filter(String),
    /// `:`: a command, `lens [name]`.
    Command(String),
    /// `r`: a reply to an agent, typed into its pane on `⏎`.
    Reply {
        /// The agent.
        agent: ItemId,
        /// Its program, for the prompt.
        program: String,
        /// Its session's name, for the prompt: `reply vol/claude ›`.
        session: String,
        /// Where it goes.
        target: Target,
        /// What has been typed.
        text: String,
    },
}

/// What the loop carries out for the nav.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavRequest {
    /// Switch the client to a pane or session, through the portal's jump path.
    Jump(Target),
    /// Type `text` into a pane, then Enter when `enter` is set.
    Send {
        /// The pane or session.
        target: Target,
        /// What to type.
        text: String,
        /// The agent it answers, for the status line.
        what: String,
        /// Press Enter after it. A reply is a line; a choice digit is a key, which a
        /// select prompt acts on by itself, and a stray Enter could confirm the next
        /// prompt's default.
        enter: bool,
        /// Send only if the agent is still blocked on this, read again right before
        /// sending ([`NavSource::blocked_on`]).
        guard: Option<Guard>,
    },
}

/// What a choice answers: the agent and what it was blocked on when the card was
/// drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    /// The agent.
    pub agent: ItemId,
    /// Its status message then.
    pub message: Option<String>,
}

/// What a key or click came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavOutcome {
    /// Nothing for the loop.
    Continue,
    /// Close the nav.
    Quit,
    /// Carry this out.
    Run(NavRequest),
}

/// An overlay over the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    /// The lens picker, with its cursor.
    Lenses(usize),
    /// The keys.
    Help,
}

/// The nav's state.
#[derive(Debug, Clone)]
pub struct Nav {
    lenses: Lenses,
    lens: String,
    data: NavData,
    model: Model,
    now: i64,
    focus: Option<ItemId>,
    dense: bool,
    phone: bool,
    folds: HashMap<ItemId, bool>,
    cursor: Option<LineKey>,
    scroll: usize,
    input: Option<Input>,
    filter: String,
    overlay: Option<Overlay>,
    armed: Option<(ItemId, char)>,
    status: Option<String>,
    keys: NavKeys,
    last: HashMap<ItemId, Vec<String>>,
    /// Each blocked agent's choices, with the message they were read for.
    choices: HashMap<ItemId, (Option<String>, Vec<Choice>)>,
    /// Digits are not answers until then: just after a send.
    quiet_until: Option<std::time::Instant>,
    loading: bool,
    /// The rows on screen and what a click on each hits: `(y, x0, x1, hit)`.
    hits: Vec<(usize, usize, usize, Hit)>,
    /// How many body rows the last frame had, for paging and scrolling.
    rows: usize,
}

impl Nav {
    /// A nav on `lens` of `lenses`, with no data yet: hosts show as loading until
    /// the first snapshot.
    pub fn new(lenses: Lenses, lens: &str, now: i64) -> Self {
        let lens = lenses
            .get(lens)
            .map_or_else(|| lenses.default_lens().name.clone(), |l| l.name.clone());
        Self {
            lenses,
            lens,
            data: NavData::default(),
            model: Model::default(),
            now,
            focus: None,
            dense: false,
            phone: false,
            folds: HashMap::new(),
            cursor: None,
            scroll: 0,
            input: None,
            filter: String::new(),
            overlay: None,
            armed: None,
            status: None,
            keys: NavKeys::default(),
            last: HashMap::new(),
            choices: HashMap::new(),
            quiet_until: None,
            loading: true,
            hits: Vec::new(),
            rows: 0,
        }
    }

    /// Start condensed (`--dense`).
    #[must_use]
    pub const fn with_dense(mut self, dense: bool) -> Self {
        self.dense = dense;
        self
    }

    /// The phone's layout (`--full`, decision 37): two-line rows.
    #[must_use]
    pub const fn with_phone(mut self, phone: bool) -> Self {
        self.phone = phone;
        if phone {
            self.dense = false;
        }
        self
    }

    /// Use these keys.
    #[must_use]
    pub fn with_keys(mut self, keys: NavKeys) -> Self {
        self.keys = keys;
        self
    }

    /// Take a snapshot.
    pub fn set_data(&mut self, data: NavData) {
        self.data = data;
        self.loading = false;
        self.rebuild();
        self.settle();
    }

    /// The pane that has focus now, when the multiplexer says.
    pub fn set_focus(&mut self, focus: Option<ItemId>) {
        if self.focus != focus {
            self.focus = focus;
        }
    }

    /// Now, for the ages.
    pub const fn set_now(&mut self, now: i64) {
        self.now = now;
    }

    /// A problem for the status line, or none.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }

    /// The last lines of a done agent's pane, read on the preview worker.
    pub fn set_last(&mut self, agent: &ItemId, lines: Vec<String>) {
        self.last.insert(agent.clone(), lines);
    }

    fn rebuild(&mut self) {
        let lens = self
            .lenses
            .get(&self.lens)
            .unwrap_or_else(|| self.lenses.default_lens())
            .clone();
        self.model = build(&self.data, &self.lenses, &lens);
    }

    /// The model shown.
    pub const fn model(&self) -> &Model {
        &self.model
    }

    /// The lens shown.
    pub fn lens(&self) -> &Lens {
        self.lenses
            .get(&self.lens)
            .unwrap_or_else(|| self.lenses.default_lens())
    }

    /// Every lens, for the picker.
    pub fn lenses(&self) -> &[Lens] {
        self.lenses.all()
    }

    /// Whether the lens at `i` came from the config, not the built-ins.
    pub fn from_config(&self, i: usize) -> bool {
        let builtins = Lens::builtins();
        self.lenses
            .all()
            .get(i)
            .is_some_and(|l| !builtins.iter().any(|b| b == l))
    }

    /// Show `name`.
    pub fn set_lens(&mut self, name: &str) -> Result<(), String> {
        let lens = find_lens(&self.lenses, name)?.name.clone();
        self.lens = lens;
        self.rebuild();
        self.scroll = 0;
        Ok(())
    }

    /// Whether the nav is condensed.
    pub const fn dense(&self) -> bool {
        self.dense
    }

    /// Whether the phone's layout is on.
    pub const fn phone(&self) -> bool {
        self.phone
    }

    /// Whether no snapshot has arrived yet.
    pub const fn loading(&self) -> bool {
        self.loading
    }

    /// Now.
    pub const fn now(&self) -> i64 {
        self.now
    }

    /// The line being typed, if any.
    pub const fn input(&self) -> Option<&Input> {
        self.input.as_ref()
    }

    /// The overlay open, if any.
    pub const fn overlay(&self) -> Option<Overlay> {
        self.overlay
    }

    /// The filter applied.
    pub fn filter(&self) -> &str {
        match &self.input {
            Some(Input::Filter(f)) => f,
            _ => &self.filter,
        }
    }

    /// The status line, if any: what was just done, or a problem.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref().or(self.data.problem.as_deref())
    }

    /// The keys.
    pub const fn keys(&self) -> &NavKeys {
        &self.keys
    }

    /// Where the cursor is.
    pub const fn cursor(&self) -> Option<&LineKey> {
        self.cursor.as_ref()
    }

    /// The first body row shown.
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// A choice waiting for its second press.
    pub const fn armed(&self) -> Option<&(ItemId, char)> {
        self.armed.as_ref()
    }

    /// The pane that has focus.
    pub const fn focus(&self) -> Option<&ItemId> {
        self.focus.as_ref()
    }

    /// The last lines read for a done agent.
    pub fn last(&self, agent: &ItemId) -> Option<&[String]> {
        self.last.get(agent).map(Vec::as_slice)
    }

    /// The done, unseen agents whose last lines show, with their panes: what the
    /// loop reads screens for.
    pub fn wants_last(&self) -> Vec<(ItemId, ItemId)> {
        if self.dense {
            return Vec::new();
        }
        let mut out = Vec::new();
        visit(&self.model.groups, &mut |b| {
            if b.cached() || !self.open(b) {
                return;
            }
            for a in b.agents.iter().filter(|a| a.unseen()) {
                if let Some(p) = &a.pane {
                    out.push((a.id.clone(), p.clone()));
                }
            }
        });
        out
    }

    /// Whether `block` is unfolded: by the user, else when it has live agents.
    pub fn open(&self, block: &Block) -> bool {
        self.folds
            .get(&block.id)
            .copied()
            .unwrap_or(!block.agents.is_empty() && !block.cached())
    }

    /// Whether focus is in `block`.
    pub fn here(&self, block: &Block) -> bool {
        self.focus
            .as_ref()
            .is_some_and(|f| block.all_panes.contains(f) || f == &block.id)
    }

    /// Whether `agent`'s pane has focus: its card folds to "answering in the pane".
    pub fn answering(&self, agent: &Agent) -> bool {
        self.focus.is_some() && agent.pane.as_ref() == self.focus.as_ref()
    }

    /// The blocks shown, in order, after the filter.
    fn blocks(&self) -> Vec<&Block> {
        let needle = self.filter().to_lowercase();
        let mut out = Vec::new();
        visit(&self.model.groups, &mut |b| {
            if b.matches(&needle) {
                out.push(b);
            }
        });
        out
    }

    fn block(&self, id: &ItemId) -> Option<&Block> {
        self.blocks().into_iter().find(|b| &b.id == id)
    }

    /// The rows the cursor can rest on, in order.
    fn keys_in_order(&self) -> Vec<LineKey> {
        let mut out = Vec::new();
        for b in self.blocks() {
            out.push(LineKey::Block(b.id.clone()));
            if self.dense || !self.open(b) {
                continue;
            }
            for a in &b.agents {
                out.push(LineKey::Agent(b.id.clone(), a.id.clone()));
            }
            for p in &b.panes {
                out.push(LineKey::Pane(b.id.clone(), p.id.clone()));
            }
        }
        out
    }

    /// The cursor's row, kept on its key when it still shows, else the first row.
    fn settle(&mut self) {
        let keys = self.keys_in_order();
        let ok = self.cursor.as_ref().is_some_and(|c| keys.contains(c));
        if !ok {
            // A row that went away: its block's head, else the first row.
            let block = self
                .cursor
                .as_ref()
                .map(|c| LineKey::Block(c.block().clone()));
            self.cursor = block
                .filter(|b| keys.contains(b))
                .or_else(|| keys.first().cloned());
        }
    }

    fn step(&mut self, by: isize) {
        self.settle();
        let keys = self.keys_in_order();
        if keys.is_empty() {
            return;
        }
        let at = self
            .cursor
            .as_ref()
            .and_then(|c| keys.iter().position(|k| k == c))
            .unwrap_or(0);
        let last = keys.len() - 1;
        let to = at.saturating_add_signed(by).min(last);
        self.cursor = Some(keys[to].clone());
    }

    /// The agent the cursor is on: an agent row, or a block's lead in condensed form
    /// or on a folded block.
    fn agent_at_cursor(&self) -> Option<(&Block, &Agent)> {
        match self.cursor.as_ref()? {
            LineKey::Agent(b, a) => {
                let b = self.block(b)?;
                Some((b, b.agents.iter().find(|x| &x.id == a)?))
            }
            LineKey::Block(b) => {
                let b = self.block(b)?;
                if self.dense || !self.open(b) || b.agents.len() == 1 {
                    Some((b, b.lead()?))
                } else {
                    None
                }
            }
            LineKey::Pane(..) => None,
        }
    }

    /// Where `⏎` goes from the cursor: the agent's pane, a pane, or the session.
    fn jump_target(&self) -> Option<Target> {
        let c = self.cursor.as_ref()?;
        let block = self.block(c.block())?;
        let (id, name) = match c {
            LineKey::Agent(..) | LineKey::Block(_) if self.agent_at_cursor().is_some() => {
                let (_, a) = self.agent_at_cursor()?;
                (
                    a.pane.clone().unwrap_or_else(|| a.id.clone()),
                    format!("{} in {}", a.program, block.name),
                )
            }
            LineKey::Pane(_, p) => (p.clone(), block.name.clone()),
            _ => (block.id.clone(), block.name.clone()),
        };
        Some(Target {
            id,
            name,
            path: block.path.clone(),
        })
    }

    /// Answer a key.
    pub fn key(&mut self, key: Key) -> NavOutcome {
        self.status = None;
        // C-c closes from anywhere: a line being typed is dropped, nothing is sent.
        if key == Key::Ctrl('c') {
            return NavOutcome::Quit;
        }
        if let Some(input) = self.input.take() {
            return self.typed(input, key);
        }
        if let Some(o) = self.overlay {
            return self.overlay_key(o, key);
        }
        self.settle();
        if let Key::Char(d @ '1'..='9') = key
            && let Some(out) = self.digit(d, false)
        {
            return out;
        }
        if key == Key::Esc {
            self.armed = None;
            if !self.filter.is_empty() {
                self.filter.clear();
                self.settle();
            }
            return NavOutcome::Continue;
        }
        self.armed = None;
        let Some(action) = self.keys.action(key) else {
            return NavOutcome::Continue;
        };
        self.act(action)
    }

    fn act(&mut self, action: NavAction) -> NavOutcome {
        let half = isize::try_from((self.rows / 2).max(1)).unwrap_or(1);
        match action {
            NavAction::Down => self.step(1),
            NavAction::Up => self.step(-1),
            NavAction::Top => self.step(isize::MIN / 2),
            NavAction::Bottom => self.step(isize::MAX / 2),
            NavAction::PageDown => self.step(half),
            NavAction::PageUp => self.step(-half),
            NavAction::Toggle => {
                self.dense = !self.dense;
                self.settle();
            }
            NavAction::Fold | NavAction::Open | NavAction::Close => {
                if let Some(id) = self.cursor.as_ref().map(|c| c.block().clone())
                    && let Some(b) = self.block(&id)
                {
                    let open = self.open(b);
                    let want = match action {
                        NavAction::Open => true,
                        NavAction::Close => false,
                        _ => !open,
                    };
                    self.folds.insert(id.clone(), want);
                    if !want {
                        self.cursor = Some(LineKey::Block(id));
                    }
                }
            }
            NavAction::Lens => {
                let at = self
                    .lenses
                    .all()
                    .iter()
                    .position(|l| l.name == self.lens)
                    .unwrap_or(0);
                self.overlay = Some(Overlay::Lenses(at));
            }
            NavAction::Command => self.input = Some(Input::Command(String::new())),
            NavAction::Filter => self.input = Some(Input::Filter(self.filter.clone())),
            NavAction::Jump => {
                return match self.jump_target() {
                    Some(t) => NavOutcome::Run(NavRequest::Jump(t)),
                    None => NavOutcome::Continue,
                };
            }
            NavAction::Reply => self.reply(),
            NavAction::Help => self.overlay = Some(Overlay::Help),
            NavAction::Quit => return NavOutcome::Quit,
        }
        NavOutcome::Continue
    }

    /// `r`: open the reply line for the agent under the cursor.
    fn reply(&mut self) {
        let Some((block, agent)) = self.agent_at_cursor() else {
            self.status = Some("r replies on an agent row".to_owned());
            return;
        };
        if block.cached() {
            self.status = Some(format!("{} is not reachable: nothing sent", block.host));
            return;
        }
        if agent.state == Some(State::Blocked)
            && card(agent.message.as_deref()).kind == CardKind::Secret
        {
            self.status = Some("answer a password or login in the pane".to_owned());
            return;
        }
        let Some(pane) = agent.pane.clone() else {
            self.status = Some(format!("{} has no pane to type into", agent.program));
            return;
        };
        self.input = Some(Input::Reply {
            agent: agent.id.clone(),
            program: agent.program.clone(),
            session: block.name.clone(),
            target: Target {
                id: pane,
                name: format!("{} in {}", agent.program, block.name),
                path: block.path.clone(),
            },
            text: String::new(),
        });
    }

    /// A digit on a blocked card answers it. An answer that lasts ("always"), and
    /// any answer by click, needs the same choice again to send.
    fn digit(&mut self, d: char, clicked: bool) -> Option<NavOutcome> {
        if self.dense {
            return None;
        }
        let (block, agent) = self.agent_at_cursor()?;
        if agent.state != Some(State::Blocked) || block.cached() {
            return None;
        }
        // A digit that comes right after a send is part of a paste or a burst the
        // terminal did not bracket: never an answer.
        if self
            .quiet_until
            .is_some_and(|t| std::time::Instant::now() < t)
        {
            self.status = Some("a key right after a send: not taken as an answer".to_owned());
            return Some(NavOutcome::Continue);
        }
        let c = self.card_of(agent);
        let choice = c.choices.iter().find(|x| x.key == d)?.clone();
        let pane = agent.pane.clone()?;
        let message = agent.message.clone();
        let aid = agent.id.clone();
        let what = format!("{} in {}", agent.program, block.name);
        let path = block.path.clone();
        let armed = self.armed.as_ref() == Some(&(aid.clone(), d));
        if (choice.persists || clicked) && !armed {
            self.armed = Some((aid, d));
            return Some(NavOutcome::Continue);
        }
        self.armed = None;
        Some(NavOutcome::Run(NavRequest::Send {
            target: Target {
                id: pane,
                name: what.clone(),
                path,
            },
            text: d.to_string(),
            what: format!("{what}: {}", choice.short().to_lowercase()),
            enter: false,
            guard: Some(Guard {
                agent: aid,
                message,
            }),
        }))
    }

    /// A paste: into the line being typed, on one line with control characters
    /// taken out, so a pasted Enter never sends and nothing after it becomes a key.
    /// With no line open a paste is dropped: it is never read as keys.
    pub fn paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .map(|c| {
                if matches!(c, '\r' | '\n' | '\t') {
                    ' '
                } else {
                    c
                }
            })
            .filter(|c| !c.is_control())
            .collect();
        let clean = clean.trim_end_matches(' ');
        match &mut self.input {
            Some(Input::Filter(t) | Input::Command(t) | Input::Reply { text: t, .. }) => {
                t.push_str(clean);
                if text.contains(['\r', '\n']) {
                    self.status = Some("pasted as one line: ⏎ sends it".to_owned());
                }
                self.settle();
            }
            None => {
                self.status =
                    Some("paste ignored: open a reply (r) or the filter (/) first".to_owned());
            }
        }
    }

    /// The card of `agent`, with the choices read off its pane for the question it
    /// asks now. Choices read for another message are not its: the card has none.
    pub fn card_of(&self, agent: &Agent) -> Card {
        let mut c = card(agent.message.as_deref());
        if c.kind == CardKind::Approval
            && let Some((message, ch)) = self.choices.get(&agent.id)
            && *message == agent.message
        {
            c.choices.clone_from(ch);
        }
        c
    }

    /// Whether choices were read for `agent`'s current message (none found counts).
    fn choices_read(&self, agent: &Agent) -> bool {
        self.choices
            .get(&agent.id)
            .is_some_and(|(m, _)| *m == agent.message)
    }

    /// The numbered choices read off a blocked agent's pane, for the message it is
    /// blocked on now.
    pub fn set_choices(&mut self, agent: &ItemId, choices: Vec<Choice>) {
        let mut message = None;
        visit(&self.model.groups, &mut |b| {
            if let Some(a) = b.agents.iter().find(|a| &a.id == agent) {
                message = Some(a.message.clone());
            }
        });
        if let Some(m) = message {
            self.choices.insert(agent.clone(), (m, choices));
        }
    }

    /// The blocked agents waiting on an approval, with their panes: what the loop
    /// reads screens for, to find the choices.
    pub fn wants_choices(&self) -> Vec<(ItemId, ItemId)> {
        if self.dense {
            return Vec::new();
        }
        let mut out = Vec::new();
        visit(&self.model.groups, &mut |b| {
            if b.cached() || !self.open(b) {
                return;
            }
            for a in &b.agents {
                if a.state == Some(State::Blocked)
                    && card(a.message.as_deref()).kind == CardKind::Approval
                    && let Some(p) = &a.pane
                {
                    out.push((a.id.clone(), p.clone()));
                }
            }
        });
        out
    }

    fn typed(&mut self, input: Input, key: Key) -> NavOutcome {
        let edit = |text: &mut String| match key {
            Key::Char(c) => {
                text.push(c);
                true
            }
            Key::Backspace => {
                text.pop();
                true
            }
            Key::Ctrl('u') => {
                text.clear();
                true
            }
            _ => false,
        };
        match input {
            Input::Filter(mut f) => match key {
                Key::Esc => {
                    self.filter.clear();
                    self.settle();
                }
                Key::Enter => {
                    self.filter = f;
                    self.settle();
                }
                Key::Down | Key::Up => {
                    self.filter.clone_from(&f);
                    self.input = Some(Input::Filter(f));
                    self.step(if key == Key::Down { 1 } else { -1 });
                }
                _ => {
                    edit(&mut f);
                    self.input = Some(Input::Filter(f));
                    self.settle();
                }
            },
            Input::Command(mut c) => match key {
                Key::Esc => {}
                Key::Enter => self.command(&c),
                _ => {
                    edit(&mut c);
                    self.input = Some(Input::Command(c));
                }
            },
            Input::Reply {
                agent,
                program,
                session,
                target,
                mut text,
            } => match key {
                Key::Esc => self.status = Some("reply cancelled: nothing sent".to_owned()),
                Key::Enter if text.trim().is_empty() => {
                    self.status = Some("empty reply: nothing sent".to_owned());
                }
                Key::Enter => {
                    let what = target.name.clone();
                    self.quiet_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
                    return NavOutcome::Run(NavRequest::Send {
                        target,
                        text,
                        what,
                        enter: true,
                        guard: None,
                    });
                }
                _ => {
                    edit(&mut text);
                    self.input = Some(Input::Reply {
                        agent,
                        program,
                        session,
                        target,
                        text,
                    });
                }
            },
        }
        NavOutcome::Continue
    }

    fn command(&mut self, line: &str) {
        let mut words = line.split_whitespace();
        match (words.next(), words.next()) {
            (Some("lens"), None) => self.act_lens_picker(),
            (Some("lens"), Some(name)) => {
                if let Err(e) = self.set_lens(name) {
                    self.status = Some(e);
                }
            }
            (None, _) => {}
            (Some(other), _) => self.status = Some(format!(":{other}: not a nav command (:lens)")),
        }
    }

    fn act_lens_picker(&mut self) {
        let _ = self.act(NavAction::Lens);
    }

    fn overlay_key(&mut self, o: Overlay, key: Key) -> NavOutcome {
        match o {
            Overlay::Help => {
                if matches!(key, Key::Esc | Key::Char('q' | '?') | Key::Enter) {
                    self.overlay = None;
                }
            }
            Overlay::Lenses(at) => {
                let n = self.lenses.all().len();
                let pick = |nav: &mut Self, i: usize| {
                    if let Some(name) = nav.lenses.all().get(i).map(|l| l.name.clone()) {
                        let _ = nav.set_lens(&name);
                    }
                    nav.overlay = None;
                    nav.settle();
                };
                match key {
                    Key::Esc | Key::Char('q') => self.overlay = None,
                    Key::Char('j') | Key::Down => {
                        self.overlay = Some(Overlay::Lenses((at + 1).min(n.saturating_sub(1))));
                    }
                    Key::Char('k') | Key::Up => {
                        self.overlay = Some(Overlay::Lenses(at.saturating_sub(1)));
                    }
                    Key::Enter => pick(self, at),
                    Key::Char(c) => {
                        if let Some(i) = self.lenses.all().iter().position(|l| l.key == Some(c)) {
                            pick(self, i);
                        }
                    }
                    _ => {}
                }
            }
        }
        NavOutcome::Continue
    }

    /// A click at `(x, y)` in the nav's area. A click on the cursor's row, or a
    /// double click, jumps; on a fold glyph, folds. With an overlay or an input
    /// open, only the overlay answers: nothing behind it is reached.
    pub fn click(&mut self, x: u16, y: u16, double: bool) -> NavOutcome {
        let (x, y) = (usize::from(x), usize::from(y));
        let hit = self
            .hits
            .iter()
            .find(|(hy, x0, x1, _)| *hy == y && (*x0..*x1).contains(&x))
            .map(|(.., h)| h.clone());
        if self.input.is_some() {
            return NavOutcome::Continue;
        }
        if let Some(Overlay::Lenses(_)) = self.overlay {
            if let Some(Hit::Lens(i)) = hit {
                self.overlay = Some(Overlay::Lenses(i));
                return self.overlay_key(Overlay::Lenses(i), Key::Enter);
            }
            return NavOutcome::Continue;
        }
        if self.overlay.is_some() {
            return NavOutcome::Continue;
        }
        self.status = None;
        match hit {
            Some(Hit::Line(k)) => {
                let again = self.cursor.as_ref() == Some(&k);
                self.cursor = Some(k);
                if again || double {
                    return self.act(NavAction::Jump);
                }
            }
            Some(Hit::Fold(b)) => {
                self.cursor = Some(LineKey::Block(b));
                return self.act(NavAction::Fold);
            }
            Some(Hit::Choice(agent, d)) => {
                if let Some(b) = self.find_agent_block(&agent) {
                    self.cursor = Some(LineKey::Agent(b, agent));
                }
                if let Some(out) = self.digit(d, true) {
                    return out;
                }
            }
            Some(Hit::Lens(_)) | None => {}
        }
        NavOutcome::Continue
    }

    fn find_agent_block(&self, agent: &ItemId) -> Option<ItemId> {
        self.blocks()
            .into_iter()
            .find(|b| b.agents.iter().any(|a| &a.id == agent))
            .map(|b| b.id.clone())
    }

    /// The wheel: the picker's cursor when it is open, else the rows'.
    pub fn wheel(&mut self, down: bool) {
        if self.input.is_some() || self.overlay == Some(Overlay::Help) {
            return;
        }
        if let Some(Overlay::Lenses(_)) = self.overlay {
            let _ = self.overlay_key(
                Overlay::Lenses(match self.overlay {
                    Some(Overlay::Lenses(i)) => i,
                    _ => 0,
                }),
                if down { Key::Down } else { Key::Up },
            );
            return;
        }
        self.step(if down { 1 } else { -1 });
    }

    /// What a request came to: its status line.
    pub fn finish(&mut self, req: &NavRequest, result: Result<(), String>) {
        self.status = Some(match (req, result) {
            (NavRequest::Jump(t), Ok(())) => format!("jumped to {}", t.name),
            (NavRequest::Send { what, .. }, Ok(())) => format!("sent to {what}"),
            (_, Err(e)) => e,
        });
    }

    /// Record the frame's click targets and body height ([`crate::nav_view`]).
    pub(crate) fn set_frame(&mut self, hits: Vec<(usize, usize, usize, Hit)>, rows: usize) {
        self.hits = hits;
        self.rows = rows;
    }

    /// Keep the cursor's row on screen in a body of `rows` rows, the cursor being
    /// on line `at`.
    pub(crate) fn follow(&mut self, at: Option<usize>, tall: usize, rows: usize) {
        if let Some(at) = at {
            if at < self.scroll {
                self.scroll = at;
            } else if rows > 0 && at + tall > self.scroll + rows {
                self.scroll = (at + tall).saturating_sub(rows);
            }
        }
    }

    /// The scroll offset, clamped to `len` lines in `rows`.
    pub(crate) fn clamp_scroll(&mut self, len: usize, rows: usize) {
        self.scroll = self.scroll.min(len.saturating_sub(rows));
    }
}

fn visit<'a>(groups: &'a [Group], f: &mut impl FnMut(&'a Block)) {
    for g in groups {
        for b in &g.blocks {
            f(b);
        }
        visit(&g.groups, f);
    }
}

/// How a piece of a line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The default.
    Plain,
    /// Quiet text.
    Muted,
    /// A state's color.
    State(State),
    /// The accent.
    Accent,
    /// A header.
    Header,
    /// The cursor's bar.
    Bar,
    /// The mode badge, `NOR` or `INS`.
    Badge,
    /// A padded button on the phone.
    Button,
}

/// A piece of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    /// The text.
    pub text: String,
    /// How it is drawn.
    pub tone: Tone,
}

fn seg(text: impl Into<String>, tone: Tone) -> Seg {
    Seg {
        text: text.into(),
        tone,
    }
}

/// One line of the body: a left part that gives way and a right part kept whole.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NavLine {
    /// The left part; cut with `…` when the line is too narrow.
    pub left: Vec<Seg>,
    /// The right part, flush right.
    pub right: Vec<Seg>,
    /// The row the line belongs to, for the cursor's fill.
    pub key: Option<LineKey>,
    /// What a click on the line hits, if not its row.
    pub hit: Option<Hit>,
    /// Click targets inside the line: `(x0, x1, hit)`.
    pub spots: Vec<(usize, usize, Hit)>,
}

impl NavLine {
    /// The line as plain text in `w` columns: the left cut to leave the right room.
    /// Never wider than `w`.
    pub fn text(&self, w: usize) -> String {
        let right: String = self.right.iter().map(|s| s.text.as_str()).collect();
        let rw = right.width();
        let left: String = self.left.iter().map(|s| s.text.as_str()).collect();
        let room = w.saturating_sub(rw + usize::from(rw > 0));
        let l = cut(&left, room);
        let gap = w.saturating_sub(l.width() + rw);
        // The frame clips what is still too wide: a right part wider than the pane.
        clip(&format!("{l}{}{right}", " ".repeat(gap)), w)
    }
}

impl NavLine {
    /// The line as the body draws it in `w` columns: a row of the cursor's kind
    /// gives its first column to the cursor's bar (a space here).
    pub fn body(&self, w: usize) -> String {
        if self.key.is_some() {
            format!(" {}", self.text(w.saturating_sub(1)))
        } else {
            self.text(w)
        }
    }
}

/// `s` cut hard at `w` columns, as the terminal's edge cuts it.
fn clip(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = UnicodeWidthStr::width(c.to_string().as_str());
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

/// `s` in at most `w` columns, ending in `…` when cut.
pub fn cut(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = UnicodeWidthStr::width(c.to_string().as_str());
        if used + cw + 1 > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push('…');
    out
}

/// The age of `t`, or nothing.
fn age_of(now: i64, t: Option<i64>) -> String {
    t.map(|t| crate::view::age(now, t)).unwrap_or_default()
}

/// The word an agent row shows: its attention when the status machine said more
/// than the state (stalled), else the state's name.
fn agent_word(a: &Agent) -> String {
    if a.attention == Attention::Stalled {
        return "stalled".to_owned();
    }
    a.state.map(|s| s.name().to_owned()).unwrap_or_default()
}

/// Wrap `text` into lines of at most `w` columns, at most `max` of them, the last
/// cut with `…`.
fn wrap(text: &str, w: usize, max: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let next = if cur.is_empty() {
            word.to_owned()
        } else {
            format!("{cur} {word}")
        };
        if next.width() <= w || cur.is_empty() {
            cur = next;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_owned();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max {
        let rest = lines[max - 1..].join(" ");
        lines.truncate(max - 1);
        lines.push(rest);
    }
    lines.into_iter().map(|l| cut(&l, w)).collect()
}

/// The body lines of `nav` at `w` columns: headers, blocks, cards, last lines.
/// Pure: what shows, folds and how each line is cut, for the view and the tests.
pub fn layout(nav: &Nav, g: IconSet, w: usize) -> Vec<NavLine> {
    let mut out: Vec<NavLine> = Vec::new();
    let needle = nav.filter().to_lowercase();
    for group in &nav.model.groups {
        group_lines(nav, g, group, 0, &needle, w, &mut out);
    }
    if out.is_empty() {
        let msg = if nav.loading() {
            "⋯ loading"
        } else if !needle.is_empty() {
            "no session matches"
        } else {
            "nothing to show"
        };
        out.push(NavLine {
            left: vec![seg(msg, Tone::Muted)],
            ..NavLine::default()
        });
    }
    // Trailing blank lines say nothing.
    while out
        .last()
        .is_some_and(|l| l.left.is_empty() && l.right.is_empty())
    {
        out.pop();
    }
    out
}

fn group_lines(
    nav: &Nav,
    g: IconSet,
    group: &Group,
    depth: usize,
    needle: &str,
    w: usize,
    out: &mut Vec<NavLine>,
) {
    let blocks: Vec<&Block> = group.blocks.iter().filter(|b| b.matches(needle)).collect();
    let shown_below = group.groups.iter().any(|c| has_match(c, needle));
    if blocks.is_empty() && !shown_below && !(needle.is_empty() && group.host_status.is_some()) {
        return;
    }
    if !group.label.is_empty() {
        // A blank line between groups, in the full form only.
        if !nav.dense && !out.is_empty() && depth == 0 {
            blank(out);
        }
        let mut left = Vec::new();
        let indent = " ".repeat(depth);
        let right = match (&group.key, group.host_status) {
            (_, Some(HostStatus::Loading)) => vec![seg("⋯ loading", Tone::Muted)],
            (_, Some(HostStatus::Down)) => vec![seg(
                format!("{} down", g.state(State::Error)),
                Tone::State(State::Error),
            )],
            (SectionKey::Status(_), _) => vec![seg(group.count().to_string(), Tone::Muted)],
            (SectionKey::Host(_), _) => Vec::new(),
            _ => vec![seg(group.count().to_string(), Tone::Muted)],
        };
        if let SectionKey::Status(a) = group.key {
            let st = attention_state(a);
            left.push(seg(format!("{indent}{} ", g.state(st)), Tone::State(st)));
            left.push(seg(group.label.clone(), Tone::Header));
        } else {
            left.push(seg(format!("{indent}{}", group.label), Tone::Header));
        }
        out.push(NavLine {
            left,
            right,
            ..NavLine::default()
        });
    }
    for b in blocks {
        block_lines(nav, g, b, w, out);
    }
    for c in &group.groups {
        group_lines(nav, g, c, depth + 1, needle, w, out);
    }
}

/// A blank line, unless the last one is blank already.
fn blank(out: &mut Vec<NavLine>) {
    if out
        .last()
        .is_some_and(|l| l.left.is_empty() && l.right.is_empty())
    {
        return;
    }
    out.push(NavLine::default());
}

fn has_match(g: &Group, needle: &str) -> bool {
    g.blocks.iter().any(|b| b.matches(needle)) || g.groups.iter().any(|c| has_match(c, needle))
}

/// The state whose glyph and color an attention header borrows.
const fn attention_state(a: Attention) -> State {
    match a {
        Attention::NeedsYou => State::Blocked,
        Attention::Error => State::Error,
        Attention::Stalled | Attention::Working => State::Working,
        Attention::DoneUnseen => State::Done,
        Attention::Idle => State::Idle,
        Attention::Cached => State::Quiet,
    }
}

fn block_lines(nav: &Nav, g: IconSet, b: &Block, w: usize, out: &mut Vec<NavLine>) {
    let now = nav.now();
    let key = LineKey::Block(b.id.clone());
    let state = b.shown_state();
    let glyph = |s: Option<State>| s.map_or(" ", |s| g.state(s));
    let tone = |s: Option<State>| s.map_or(Tone::Muted, Tone::State);
    if nav.dense() {
        // One row: glyph, name, agent (+N), age.
        let mut right = Vec::new();
        // The lead is the agent that most needs you (blocked, stalled, done...): its
        // state, its age, and `stalled` said in words, not by color alone.
        let lead = b.lead().filter(|_| !b.cached());
        if let Some(a) = lead {
            let more = if b.agents.len() > 1 {
                format!(" +{}", b.agents.len() - 1)
            } else {
                String::new()
            };
            right.push(seg(format!("{}{more}", a.program), Tone::Muted));
            if a.attention == Attention::Stalled {
                right.push(seg(" stalled", Tone::State(State::Working)));
            }
        }
        if let Some(m) = host_mark(nav, g, b) {
            right.push(seg(format!(" {m}"), Tone::Muted));
        }
        let age = age_of(now, lead.map_or(b.changed_at, |a| a.changed_at));
        if !age.is_empty() {
            right.push(seg(format!(" {age:>3}"), Tone::Plain));
        }
        out.push(NavLine {
            left: vec![
                seg(format!("{} ", glyph(state)), tone(state)),
                seg(
                    b.name.clone(),
                    if b.cached() { Tone::Muted } else { Tone::Plain },
                ),
            ],
            right,
            key: Some(key.clone()),
            hit: Some(Hit::Line(key)),
            spots: Vec::new(),
        });
        return;
    }
    let open = nav.open(b);
    let phone = nav.phone();
    if b.cached() || !b.session {
        // A cached session or a lone row: one line, `· name   cached 4m`. Where the
        // host's state is said instead (`4m · ✗ host-d`), `cached` would repeat it.
        let mark = host_mark(nav, g, b);
        let word = if b.cached() && mark.is_none() {
            "cached "
        } else {
            ""
        };
        out.push(NavLine {
            left: vec![
                seg(format!("{} ", glyph(state)), tone(state)),
                seg(
                    b.name.clone(),
                    if b.cached() { Tone::Muted } else { Tone::Plain },
                ),
            ],
            right: vec![seg(
                format!(
                    "{word}{}{}",
                    age_of(now, b.changed_at),
                    mark.map(|m| format!(" · {m}")).unwrap_or_default()
                ),
                Tone::Muted,
            )],
            key: Some(key.clone()),
            hit: Some(Hit::Line(key.clone())),
            spots: Vec::new(),
        });
        if phone {
            let what = b
                .lead()
                .map_or_else(|| "no agent".to_owned(), |a| a.program.clone());
            out.push(NavLine {
                left: vec![seg(format!("  {what}"), Tone::Muted)],
                key: Some(key.clone()),
                hit: Some(Hit::Line(key)),
                ..NavLine::default()
            });
            blank(out);
        }
        return;
    }
    let fold = if open { "▾" } else { "▸" };
    let mut left = vec![
        seg(format!("{fold} "), Tone::Muted),
        seg(b.name.clone(), Tone::Plain),
    ];
    let mut right = Vec::new();
    if nav.here(b) {
        right.push(seg("◀ here", Tone::Accent));
    } else if phone {
        // Under a host header the host is said once, by the header.
        if !nav.lens().group_by.contains(&Level::Host) {
            right.push(seg(format!("{} ", b.host), Tone::Muted));
        }
        // The age of the agent that most needs you, as condensed rows show it.
        let at = b.lead().map_or(b.changed_at, |a| a.changed_at);
        right.push(seg(age_of(now, at), Tone::Plain));
    } else if !open {
        if let Some(a) = b.lead() {
            right.push(seg(format!("{} ", glyph(a.state)), tone(a.state)));
            right.push(seg(age_of(now, b.changed_at), Tone::Plain));
        } else {
            right.push(seg(age_of(now, b.changed_at), Tone::Muted));
        }
    }
    if !open && b.agents.is_empty() && !b.panes.is_empty() {
        left.push(seg(
            format!(" · {}", crate::view::plural(b.panes.len(), "pane", "panes")),
            Tone::Muted,
        ));
    }
    out.push(NavLine {
        left,
        right,
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        spots: vec![(0, 2, Hit::Fold(b.id.clone()))],
    });
    if phone {
        // The second line of the tap target: who is in it and how it is.
        let what = match b.lead() {
            Some(a) => {
                let more = if b.agents.len() > 1 {
                    format!(" +{}", b.agents.len() - 1)
                } else {
                    String::new()
                };
                format!("{}{more} · {}", a.program, agent_word(a))
            }
            // What its panes run, since the head already counts them.
            None => {
                let cmds: Vec<String> = b.panes.iter().filter_map(|p| p.command.clone()).collect();
                if cmds.is_empty() {
                    "no agent".to_owned()
                } else {
                    cmds.join(", ")
                }
            }
        };
        out.push(NavLine {
            left: vec![seg(format!("  {what}"), Tone::Muted)],
            key: Some(key.clone()),
            hit: Some(Hit::Line(key)),
            ..NavLine::default()
        });
    }
    if !open {
        if phone {
            blank(out);
        }
        return;
    }
    for a in &b.agents {
        agent_lines(nav, g, b, a, w, out);
    }
    for p in &b.panes {
        let key = LineKey::Pane(b.id.clone(), p.id.clone());
        out.push(NavLine {
            left: vec![
                seg(format!("  {} ", g.kind(EntityKind::Pane)), Tone::Muted),
                seg(
                    p.command.clone().unwrap_or_else(|| "pane".to_owned()),
                    Tone::Muted,
                ),
            ],
            right: Vec::new(),
            key: Some(key.clone()),
            hit: Some(Hit::Line(key)),
            spots: Vec::new(),
        });
    }
    if phone {
        blank(out);
    }
}

/// Where a cached row's host stands, for a lens with no host header to say it:
/// `⋯ host-c` (loading) or `✗ host-d` (down).
fn host_mark(nav: &Nav, g: IconSet, b: &Block) -> Option<String> {
    if !b.cached() || nav.lens().group_by.contains(&Level::Host) {
        return None;
    }
    let sign = if b.host_status == HostStatus::Down {
        g.state(State::Error)
    } else {
        "⋯"
    };
    Some(format!("{sign} {}", b.host))
}

fn agent_lines(nav: &Nav, g: IconSet, b: &Block, a: &Agent, w: usize, out: &mut Vec<NavLine>) {
    let now = nav.now();
    let key = LineKey::Agent(b.id.clone(), a.id.clone());
    let st = a.state;
    let word = agent_word(a);
    let tone = st.map_or(Tone::Muted, Tone::State);
    let mut right = Vec::new();
    if !word.is_empty() {
        right.push(seg(format!("{word} "), tone));
    }
    right.push(seg(
        format!("{:>3}", age_of(now, a.changed_at)),
        Tone::Plain,
    ));
    out.push(NavLine {
        left: vec![
            seg(format!("  {} ", st.map_or(" ", |s| g.state(s))), tone),
            seg(format!("{} ", g.kind(EntityKind::Agent)), Tone::Muted),
            seg(a.program.clone(), Tone::Plain),
        ],
        right,
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        spots: Vec::new(),
    });
    // The card is indented four columns past the cursor's bar.
    let inner = w.saturating_sub(5);
    let sub = |text: String, tone: Tone| NavLine {
        left: vec![seg("    ", Tone::Plain), seg(text, tone)],
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        ..NavLine::default()
    };
    if st == Some(State::Blocked) {
        if nav.answering(a) {
            out.push(sub("answering in the pane →".to_owned(), Tone::Accent));
            return;
        }
        let c = nav.card_of(a);
        let reading = c.kind == CardKind::Approval && !nav.choices_read(a);
        let hint = match c.kind {
            CardKind::Question => "  ⏎ jump · r reply",
            CardKind::Secret => "  in the pane",
            CardKind::Approval if reading => "  ⋯ in the pane",
            CardKind::Approval if c.choices.is_empty() => "  in the pane",
            CardKind::Approval => "",
        };
        let q = c.question.clone();
        // The question, with the reply hint on its line when it fits (SurfWorkspace).
        if c.choices.is_empty() && q.width() + hint.width() <= inner {
            out.push(NavLine {
                left: vec![seg("    ", Tone::Plain), seg(q, Tone::Plain)],
                right: vec![seg(hint.trim_start().to_owned(), Tone::Muted)],
                key: Some(key.clone()),
                hit: Some(Hit::Line(key.clone())),
                ..NavLine::default()
            });
        } else {
            for l in wrap(&q, inner, 2) {
                out.push(sub(l, Tone::Plain));
            }
            if c.choices.is_empty() {
                out.push(sub(hint.trim_start().to_owned(), Tone::Muted));
            }
        }
        if !c.choices.is_empty() {
            if nav.phone() {
                // A blank row above and below the buttons (decision 37).
                out.push(sub(String::new(), Tone::Plain));
            }
            out.extend(choice_lines(nav, b, a, &c, w.saturating_sub(1)));
            if nav.phone() {
                out.push(sub(String::new(), Tone::Plain));
            }
            out.push(sub(
                format!(
                    "{} jump · {} reply",
                    nav.keys().hint(NavAction::Jump).unwrap_or_default(),
                    nav.keys().hint(NavAction::Reply).unwrap_or_default()
                ),
                Tone::Muted,
            ));
        }
        return;
    } else if a.unseen() {
        let lines = nav.last(&a.id).map(<[String]>::to_vec);
        match lines {
            Some(l) if !l.is_empty() => {
                for l in l.iter().take(3) {
                    out.push(sub(format!("│ {}", l.trim()), Tone::Muted));
                }
            }
            Some(_) => {}
            None => out.push(sub("│ ⋯".to_owned(), Tone::Muted)),
        }
    }
    if nav.phone() && nav.cursor() == Some(&key) && st != Some(State::Blocked) {
        // The cursor's row only: its hints. Other rows reserve no line for them.
        out.push(sub(
            format!(
                "{} jump · {} reply",
                nav.keys().hint(NavAction::Jump).unwrap_or_default(),
                nav.keys().hint(NavAction::Reply).unwrap_or_default()
            ),
            Tone::Muted,
        ));
    }
}

/// The choices of a card, `1 Yes  2 Always (2×)  3 No`, each its own click target,
/// on one row when it fits and one per row when not. A choice waiting for its second
/// press says so. On the phone they are padded buttons with a blank cell between.
fn choice_lines(nav: &Nav, b: &Block, a: &Agent, c: &Card, w: usize) -> Vec<NavLine> {
    let key = LineKey::Agent(b.id.clone(), a.id.clone());
    let phone = nav.phone();
    let text = |ch: &Choice| {
        let armed = nav.armed() == Some(&(a.id.clone(), ch.key));
        let t = if armed {
            format!("{} press again", ch.key)
        } else {
            format!("{} {}", ch.key, ch.short())
        };
        let tone = if armed {
            Tone::Accent
        } else if phone {
            Tone::Button
        } else {
            Tone::Plain
        };
        (if phone { format!(" {t} ") } else { t }, tone)
    };
    let gap = if phone { "   " } else { "  " };
    let mut left = vec![seg("    ", Tone::Plain)];
    let mut spots = Vec::new();
    let mut x = 4;
    for (i, ch) in c.choices.iter().enumerate() {
        if i > 0 {
            left.push(seg(gap, Tone::Plain));
            x += gap.width();
        }
        let (t, tone) = text(ch);
        let tw = t.width();
        left.push(seg(t, tone));
        spots.push((x, x + tw, Hit::Choice(a.id.clone(), ch.key)));
        x += tw;
    }
    let row = NavLine {
        left,
        key: Some(key.clone()),
        spots,
        ..NavLine::default()
    };
    if !row.text(w).contains('…') {
        return vec![row];
    }
    // Too wide for one row: one choice per row, as the agent's own menu has them.
    c.choices
        .iter()
        .map(|ch| {
            let (t, tone) = text(ch);
            let tw = t.width();
            NavLine {
                left: vec![seg("    ", Tone::Plain), seg(t, tone)],
                key: Some(key.clone()),
                spots: vec![(4, 4 + tw, Hit::Choice(a.id.clone(), ch.key))],
                ..NavLine::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
