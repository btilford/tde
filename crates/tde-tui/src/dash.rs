//! The dashboard (story tde-dashboard-overview, boards SurfDashboard, SurfDash120,
//! SurfNarrow and SurfEmpty): one screen that says where every piece of work stands.
//!
//! - [`DashModel::build`] is the pure step from a snapshot to what the screen shows:
//!   a card per row of the lens (the `work-item` lens by default), sorted by
//!   attention, the summary counts, the hosts and the quota, and the items that need
//!   a decision ([`DashModel::decisions`]).
//! - [`Dash`] holds the model, the tab, the focused card and the status line, and
//!   answers keys with a [`DashOutcome`] for the loop to carry out.
//! - [`columns`] is the one rule from a width to cards across (or the list).
//!
//! A work item's own state is only part of the story: the agents on the sessions it
//! tracks are the rest. The lens engine rolls attention up through containment and
//! `runs` edges, not through `tracks`, so a card's attention here is the most urgent
//! of the row's own and its agents' ([`DashCard::attention`]).
//!
//! [`crate::dash_view`] draws it; [`crate::run::run_dash`] is the loop. Nothing here
//! talks to a multiplexer or reads a file.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use tde_core::lens::{Row, Section};
use tde_core::rollup::{Beneath, Rollup, beneath_session, most_urgent, rollup};
use tde_core::{
    Anchor, Attention, CheckState, Detail, EntityKind, Graph, HostId, Item, ItemId, Lenses,
    LinkKind, State, Target, WorkItem, WorkItemSource,
};

use crate::card::{Answers, Card, CardKind, Choice, Guard, Phase, Press, Reach, card};
use crate::entry::HostStatus;
use crate::keys::{Action, Context, Key, Keymap, Lookup};
use crate::nav::NavData;
use crate::section::{Load, Status};
use crate::status_bar::Quota;

/// The dashboard's tabs, in bar order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DashTab {
    /// Work-item cards and the summary line.
    #[default]
    Overview,
    /// Merge requests waiting on review.
    Review,
    /// Work that is ready to launch.
    Dispatch,
    /// Worktrees and sessions that are finished with.
    Cleanup,
    /// Timers and throughput.
    Metrics,
}

impl DashTab {
    /// Every tab, in bar order.
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Review,
        Self::Dispatch,
        Self::Cleanup,
        Self::Metrics,
    ];

    /// Its name on the bar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Review => "Review",
            Self::Dispatch => "Dispatch",
            Self::Cleanup => "Cleanup",
            Self::Metrics => "Metrics",
        }
    }

    /// The tab named `s`, in any case, for `--tab`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.label().eq_ignore_ascii_case(s))
    }

    /// The story that delivers a tab that is not built yet, for its placeholder.
    pub const fn story(self) -> Option<&'static str> {
        match self {
            Self::Overview => None,
            Self::Review | Self::Cleanup => Some("tde-dashboard-review-cleanup"),
            Self::Dispatch => Some("tde-dashboard-dispatch"),
            Self::Metrics => Some("tde-dashboard-metrics"),
        }
    }

    fn step(self, by: isize) -> Self {
        let n = Self::ALL.len().cast_signed();
        let i = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        let next = (i.cast_signed() + by).rem_euclid(n);
        Self::ALL[next.cast_unsigned()]
    }
}

/// One agent on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashAgent {
    /// The agent item.
    pub id: ItemId,
    /// The pane it runs in: where `⏎` goes.
    pub pane: Option<ItemId>,
    /// The program: `claude`, `opencode`, `pi`.
    pub program: String,
    /// The host it runs on.
    pub host: HostId,
    /// Whether that host is the one tde runs on: the card names only other hosts.
    pub local: bool,
    /// How urgent it is, after the status machine's verdicts and the host rules.
    pub attention: Attention,
    /// Its last change, seconds since the Unix epoch.
    pub changed_at: Option<i64>,
}

/// One card: a row of the lens, with what its work item and its agents say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashCard {
    /// The row's item: the work item, for the `work-item` lens.
    pub id: ItemId,
    /// Its name.
    pub name: String,
    /// The kind of row.
    pub kind: EntityKind,
    /// The most urgent of the row's own attention and its agents'. What the cards
    /// sort by.
    pub attention: Attention,
    /// Kind, status and size, for example `story`, `in-progress`, `size M`.
    pub meta: Vec<String>,
    /// The agents on it, most urgent first.
    pub agents: Vec<DashAgent>,
    /// The sessions it tracks (or holds), for `⏎` when it has no agent.
    pub sessions: Vec<(ItemId, String)>,
    /// The most urgent thing under it that needs you ([`tde_core::rollup`]): its
    /// agents', or its own error. Not [`DashCard::attention`], which also holds a
    /// work item's working or done state, for the sort.
    pub needs: Option<Attention>,
    /// What the card counts when nothing in it rolls up ([`DashCard::rollup`]):
    /// the windows of its sessions, or their panes where a multiplexer has none.
    pub beneath: (Beneath, usize),
    /// The first plan task that is not done. `None` when there is none: the card
    /// never makes a step up.
    pub next: Option<String>,
    /// Plan tasks done and in all, when it has any.
    pub progress: Option<(usize, usize)>,
    /// The latest change of the row and its agents.
    pub changed_at: Option<i64>,
}

impl DashCard {
    /// What the card shows of its sessions ([`tde_core::rollup`]): the most urgent
    /// of what needs you, else a count of their windows. Its sort order
    /// ([`DashCard::attention`]) is unchanged: working still sorts above idle.
    pub fn rollup(&self) -> Rollup {
        rollup(self.needs, self.beneath.0, self.beneath.1)
    }

    /// Where `⏎` goes: the most urgent agent's pane, else the first session.
    pub fn target(&self) -> Option<Target> {
        if let Some(a) = self.agents.first() {
            return Some(Target {
                id: a.pane.clone().unwrap_or_else(|| a.id.clone()),
                name: format!("{} on {}", a.program, self.name),
                path: None,
            });
        }
        self.sessions.first().map(|(id, name)| Target {
            id: id.clone(),
            name: name.clone(),
            path: None,
        })
    }
}

/// How many cards are at each attention level.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts(BTreeMap<Attention, usize>);

impl Counts {
    /// The cards at `level`.
    pub fn get(&self, level: Attention) -> usize {
        self.0.get(&level).copied().unwrap_or(0)
    }
}

/// One host of the summary line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDot {
    /// The host.
    pub host: HostId,
    /// How tde reaches it.
    pub status: HostStatus,
}

/// What an entry of the "needs a decision" column is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionKind {
    /// An agent waiting on you: an approval, a question, a password.
    NeedsYou,
    /// An agent, or a work item's own state, in error.
    Error,
}

/// One entry of the "needs a decision" column: an agent waiting on you, or
/// something in error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The agent, or the work item in error.
    pub id: ItemId,
    /// Which section it is in.
    pub kind: DecisionKind,
    /// The agent's session name, else its program (`claude`), or the work item's
    /// name.
    pub who: String,
    /// The host it is on.
    pub host: HostId,
    /// Whether that host is this one: an entry names only other hosts.
    pub local: bool,
    /// The session it runs in, when it is an agent in one.
    pub session: Option<String>,
    /// The pane it runs in: where `⏎` goes and where an answer is typed.
    pub pane: Option<ItemId>,
    /// Its state as reported: a digit answers only an agent that is blocked.
    pub state: Option<State>,
    /// The status message: what it is blocked on (`approval: Bash: ...`), or what
    /// failed.
    pub message: Option<String>,
    /// Its last change: when the block began, which a send guard checks too.
    pub changed_at: Option<i64>,
}

impl Decision {
    /// Where `⏎` goes: the agent's pane, else the item itself.
    pub fn target(&self) -> Target {
        Target {
            id: self.pane.clone().unwrap_or_else(|| self.id.clone()),
            name: self.name(),
            path: None,
        }
    }

    /// How the status line names it: `claude in api-refactor`, `claude on host-b`.
    pub fn name(&self) -> String {
        match (&self.session, self.local) {
            (Some(s), _) => format!("{} in {s}", self.who),
            (None, false) => format!("{} on {}", self.who, self.host.as_str()),
            (None, true) => self.who.clone(),
        }
    }

    /// Whether it waits on you now: a digit or `⏎` answers it.
    pub const fn needs_you(&self) -> bool {
        matches!(self.kind, DecisionKind::NeedsYou)
    }
}

/// What the dashboard shows, built from one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashModel {
    /// The lens the cards come from.
    pub lens: String,
    /// The cards, most urgent first.
    pub cards: Vec<DashCard>,
    /// Reporters per attention level, for the summary line: every agent, and each
    /// work item whose own state is an error. Not cards: a card holds several agents.
    pub counts: Counts,
    /// Every host, the local one first.
    pub hosts: Vec<HostDot>,
    /// The agent quota, only when a source reports one: the sample does, a real
    /// machine has no quota source yet.
    pub quota: Option<Quota>,
    /// What needs a decision, for the "needs a decision" column: agents waiting on
    /// you, then whatever is in error (agents, or a work item's own state), each most
    /// recent first. Review items join when a source has them (story
    /// tde-dashboard-review-cleanup).
    pub decisions: Vec<Decision>,
    /// [`DashModel::decisions`] per attention level: the column's section counts.
    pub decision_counts: Counts,
    /// How long you kept an agent waiting today ([`NavData::blocked_today`]), seconds.
    pub blocked_today: Option<i64>,
}

/// The rows of a view at any depth, each once, in order.
fn rows_of(sections: &[Section], rows: &[Row], out: &mut Vec<Row>, seen: &mut BTreeSet<ItemId>) {
    for r in rows {
        if seen.insert(r.id.clone()) {
            out.push(r.clone());
        }
    }
    for s in sections {
        rows_of(&s.sections, &s.rows, out, seen);
    }
}

/// Items one step down: contained ones, and the agent a pane runs.
fn below(graph: &Graph) -> BTreeMap<&ItemId, Vec<&ItemId>> {
    let mut down: BTreeMap<&ItemId, Vec<&ItemId>> = BTreeMap::new();
    for item in graph.items() {
        for p in &item.parents {
            down.entry(p).or_default().push(&item.id);
        }
        for l in item.links.iter().filter(|l| l.kind == LinkKind::Runs) {
            down.entry(&item.id).or_default().push(&l.to);
        }
    }
    down
}

/// Everything under `starts`, themselves included. Work items are skipped: one
/// work item under a project is not what the project's card is doing.
fn under<'a>(
    graph: &'a Graph,
    down: &BTreeMap<&ItemId, Vec<&ItemId>>,
    starts: &[&ItemId],
) -> Vec<&'a Item> {
    let mut seen: BTreeSet<&ItemId> = BTreeSet::new();
    let mut stack: Vec<&ItemId> = starts.to_vec();
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(item) = graph.get(id) else {
            continue;
        };
        out.push(item);
        for next in down.get(id).into_iter().flatten() {
            if graph
                .get(next)
                .is_some_and(|i| i.kind() != EntityKind::WorkItem)
            {
                stack.push(next);
            }
        }
    }
    out
}

/// The name of the session `id` is in, through its parents.
fn session_of(graph: &Graph, id: &ItemId) -> Option<String> {
    let mut seen: BTreeSet<&ItemId> = BTreeSet::new();
    let mut stack = vec![graph.get(id)?];
    while let Some(item) = stack.pop() {
        if item.kind() == EntityKind::Session {
            return Some(item.name.clone());
        }
        for p in &item.parents {
            if seen.insert(p)
                && let Some(parent) = graph.get(p)
            {
                stack.push(parent);
            }
        }
    }
    None
}

/// What a work item is found by: what it tracks, as anchors.
fn anchors(graph: &Graph, item: &Item) -> Vec<Anchor> {
    item.links
        .iter()
        .filter(|l| l.kind == LinkKind::Tracks)
        .filter_map(|l| match graph.get(&l.to).map(Item::kind) {
            Some(EntityKind::Pane) => Some(Anchor::Pane(l.to.clone())),
            Some(EntityKind::Session) => Some(Anchor::Session(l.to.clone())),
            Some(EntityKind::Worktree) => Some(Anchor::Worktree(l.to.clone())),
            _ => None,
        })
        .collect()
}

/// The source's work item for `item`: by its id, else through what it tracks, as
/// long as the source says it is this item.
fn work_of(graph: &Graph, item: &Item, source: &dyn WorkItemSource) -> Option<WorkItem> {
    source.by_item(&item.id).or_else(|| {
        anchors(graph, item)
            .iter()
            .filter_map(|a| source.lookup(a))
            .find(|w| w.item.as_ref().is_none_or(|i| i == &item.id))
    })
}

/// The first task that is not done, and done/total, over every plan.
fn plan_of(work: &WorkItem) -> (Option<String>, Option<(usize, usize)>) {
    let tasks: Vec<_> = work.plans.iter().flat_map(|p| &p.tasks).collect();
    let next = tasks
        .iter()
        .find(|t| t.state != CheckState::Done)
        .map(|t| t.text.clone());
    let done = tasks.iter().filter(|t| t.state == CheckState::Done).count();
    (next, (!tasks.is_empty()).then_some((done, tasks.len())))
}

impl DashModel {
    /// The dashboard of `data` through the lens `lens` of `lenses`, with work items
    /// from `source`. An unknown lens gives no cards.
    pub fn build(
        data: &NavData,
        lenses: &Lenses,
        lens: &str,
        source: &dyn WorkItemSource,
        quota: Option<Quota>,
    ) -> Self {
        let graph = &data.graph;
        let inputs = crate::nav::inputs(graph, data);
        let mut rows = Vec::new();
        if let Some(view) = lenses.apply(lens, graph, &inputs) {
            rows_of(&view.sections, &view.rows, &mut rows, &mut BTreeSet::new());
        }
        let local: BTreeSet<&HostId> = graph
            .items()
            .filter(|i| matches!(i.detail, Detail::Host { local: true, .. }))
            .map(|i| &i.host)
            .collect();
        let attention_of = |i: &Item| {
            inputs
                .attention
                .get(&i.id)
                .copied()
                .or_else(|| i.state.map(Attention::from_state))
        };
        let down = below(graph);
        let cached_hosts: BTreeSet<&HostId> = graph
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .filter(|i| matches!(HostStatus::of(i), HostStatus::Down | HostStatus::Loading))
            .map(|i| &i.host)
            .collect();
        let pane_of: BTreeMap<&ItemId, &ItemId> = graph
            .items()
            .flat_map(|p| {
                p.links
                    .iter()
                    .filter(|l| l.kind == LinkKind::Runs)
                    .map(move |l| (&l.to, &p.id))
            })
            .collect();
        let mut cards: Vec<DashCard> = rows
            .into_iter()
            .filter_map(|row| {
                let item = graph.get(&row.id)?;
                let starts: Vec<&ItemId> = if item.kind() == EntityKind::WorkItem {
                    item.links
                        .iter()
                        .filter(|l| l.kind == LinkKind::Tracks)
                        .map(|l| &l.to)
                        .collect()
                } else {
                    vec![&item.id]
                };
                let parts = under(graph, &down, &starts);
                let mut agents: Vec<DashAgent> = parts
                    .iter()
                    .filter(|i| i.kind() == EntityKind::Agent)
                    .map(|a| DashAgent {
                        id: a.id.clone(),
                        pane: pane_of.get(&a.id).map(|p| (*p).clone()),
                        program: match &a.detail {
                            Detail::Agent { program, .. } => program.clone(),
                            _ => a.name.clone(),
                        },
                        host: a.host.clone(),
                        local: local.contains(&a.host),
                        attention: attention_of(a).unwrap_or(Attention::Cached),
                        changed_at: a.changed_at,
                    })
                    .collect();
                agents.sort_by(|a, b| {
                    (a.attention, Reverse(a.changed_at), &a.id).cmp(&(
                        b.attention,
                        Reverse(b.changed_at),
                        &b.id,
                    ))
                });
                let sessions: Vec<(ItemId, String)> = parts
                    .iter()
                    .filter(|i| i.kind() == EntityKind::Session)
                    .map(|s| (s.id.clone(), s.name.clone()))
                    .collect();
                // The same count as the nav's and the portal's: windows with a pane of
                // the user's in them, else the panes.
                let beneath = beneath_session(
                    parts
                        .iter()
                        .filter(|i| i.kind() == EntityKind::Pane && !i.is_chrome())
                        .map(|p| {
                            p.parents
                                .iter()
                                .find(|w| {
                                    graph.get(w).is_some_and(|w| w.kind() == EntityKind::Window)
                                })
                                .cloned()
                        }),
                );
                // A work item in error needs you as much as an agent does; its working
                // or done state is not something under it.
                let own = (item.state == Some(State::Error)).then_some(Attention::Error);
                let mut needs = most_urgent(agents.iter().map(|a| a.attention).chain(own));
                // A card whose sessions all sit on hosts that are down or still loading
                // is a cache too, agents or not.
                if needs.is_none()
                    && !sessions.is_empty()
                    && sessions.iter().all(|(id, _)| {
                        graph
                            .get(id)
                            .is_some_and(|s| cached_hosts.contains(&s.host))
                    })
                {
                    needs = Some(Attention::Cached);
                }
                let attention = agents
                    .iter()
                    .map(|a| a.attention)
                    .fold(row.attention, Attention::min);
                let changed_at = agents
                    .iter()
                    .map(|a| a.changed_at)
                    .fold(row.changed_at, Option::max);
                let work = (item.kind() == EntityKind::WorkItem)
                    .then(|| work_of(graph, item, source))
                    .flatten();
                let (next, progress) = work.as_ref().map(plan_of).unwrap_or_default();
                let meta = match (&work, &item.detail) {
                    (Some(w), _) if !w.meta.is_empty() => w.meta.clone(),
                    (_, Detail::WorkItem { source, .. }) => vec![source.clone()],
                    _ => vec![item.kind().name().replace('_', " ")],
                };
                Some(DashCard {
                    id: row.id,
                    name: row.name,
                    kind: row.kind,
                    attention,
                    meta,
                    agents,
                    sessions,
                    needs,
                    beneath,
                    next,
                    progress,
                    changed_at,
                })
            })
            .collect();
        cards.sort_by(|a, b| {
            (a.attention, Reverse(a.changed_at), &a.name, &a.id).cmp(&(
                b.attention,
                Reverse(b.changed_at),
                &b.name,
                &b.id,
            ))
        });
        // The summary counts reporters, not cards: every agent at its level, and a
        // work item whose own state is an error. The same population as
        // `decisions`, so "need you" and "error" on the summary equal the column's.
        let mut counts = BTreeMap::new();
        for a in graph.items().filter_map(|i| match i.kind() {
            EntityKind::Agent => attention_of(i),
            EntityKind::WorkItem if i.state == Some(State::Error) => attention_of(i),
            _ => None,
        }) {
            *counts.entry(a).or_insert(0) += 1;
        }
        let mut hosts: Vec<HostDot> = graph
            .items()
            .filter(|i| i.kind() == EntityKind::Host)
            .map(|h| HostDot {
                host: h.host.clone(),
                status: HostStatus::of(h),
            })
            .collect();
        hosts.sort_by(|a, b| {
            (a.status != HostStatus::Local, a.host.as_str())
                .cmp(&(b.status != HostStatus::Local, b.host.as_str()))
        });
        let mut wanted: Vec<(Attention, Reverse<Option<i64>>, &ItemId)> = graph
            .items()
            .filter_map(|i| {
                let a = attention_of(i)?;
                let counts = match i.kind() {
                    EntityKind::Agent => matches!(a, Attention::NeedsYou | Attention::Error),
                    EntityKind::WorkItem => i.state == Some(State::Error),
                    _ => false,
                };
                counts.then_some((a, Reverse(i.changed_at), &i.id))
            })
            .collect();
        wanted.sort();
        let mut decision_counts = BTreeMap::new();
        for (a, _, _) in &wanted {
            *decision_counts.entry(*a).or_insert(0) += 1;
        }
        let decisions = wanted
            .into_iter()
            .filter_map(|(a, _, id)| {
                let item = graph.get(id)?;
                let pane = pane_of.get(id).map(|p| (*p).clone());
                // Named as the nav names it: its session's name, else the program.
                let (who, message) = match &item.detail {
                    Detail::Agent {
                        program,
                        message,
                        name,
                        ..
                    } => (name.as_ref().unwrap_or(program).clone(), message.clone()),
                    _ => (item.name.clone(), None),
                };
                Some(Decision {
                    id: id.clone(),
                    kind: if a == Attention::NeedsYou {
                        DecisionKind::NeedsYou
                    } else {
                        DecisionKind::Error
                    },
                    who,
                    host: item.host.clone(),
                    local: local.contains(&item.host),
                    session: session_of(graph, pane.as_ref().unwrap_or(id)),
                    pane,
                    state: item.state,
                    message,
                    changed_at: item.changed_at,
                })
            })
            .collect();
        Self {
            lens: lens.to_owned(),
            cards,
            counts: Counts(counts),
            hosts,
            quota,
            decisions,
            decision_counts: Counts(decision_counts),
            blocked_today: data.blocked_today,
        }
    }
}

/// How the cards are laid out at a width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Columns {
    /// Cards this many across, with the decision column on the right.
    Cards(usize),
    /// One line per card, below 120 columns (SurfNarrow).
    List,
}

/// The one width rule: 3 cards across from 180 columns, 2 from 120, the list below.
pub const fn columns(width: usize) -> Columns {
    match width {
        180.. => Columns::Cards(3),
        120.. => Columns::Cards(2),
        _ => Columns::List,
    }
}

/// How the Overview lays out its cards: `v` cycles them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DashView {
    /// Cards with their full anatomy, the "needs a decision" column on the right.
    /// Below 120 columns this is the list.
    #[default]
    Cards,
    /// One line per card, the entries that need a decision first (SurfNarrow).
    List,
    /// One-line cards, as many across as fit, the entries that need a decision
    /// first.
    Grid,
}

/// Which part of the Overview has focus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Side {
    /// The cards.
    #[default]
    Cards,
    /// The "needs a decision" entries.
    Decisions,
}

/// What a click or a tap lands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashHit {
    /// A card.
    Card(ItemId),
    /// An entry of the "needs a decision" column.
    Decision(ItemId),
    /// A choice on an entry: the agent and the digit.
    Choice(ItemId, char),
    /// A tab of the tab bar.
    Tab(DashTab),
}

/// A choice to send: typed into `target` once the agent is read again and still
/// asks what `guard` says ([`crate::card::Recheck`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashSend {
    /// The agent's pane.
    pub target: Target,
    /// The digit, typed with no Enter.
    pub key: char,
    /// What is sent, for the status line: `claude in api-refactor: yes`.
    pub what: String,
    /// What the agent was asked when the digit was pressed.
    pub guard: Guard,
}

/// What a key came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashOutcome {
    /// Nothing for the loop.
    Continue,
    /// Close the dashboard.
    Quit,
    /// Switch the client to this pane or session, the nav's `⏎`.
    Open(Target),
    /// Send a choice, after its fresh read.
    Send(DashSend),
}

/// Where the parts the dashboard reads on workers stand
/// ([`crate::run::DashDriver`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashLoad {
    /// The snapshot of the hosts: the cards, the decisions, the counts and the
    /// hosts' dots.
    pub hosts: Status,
    /// The quota, when a source reports one: `None` where none does.
    pub quota: Option<Status>,
}

impl Default for DashLoad {
    /// Waiting for the first snapshot, with no quota source.
    fn default() -> Self {
        Self {
            hosts: Load::loading(),
            quota: None,
        }
    }
}

impl DashLoad {
    /// Whether any part is still on its first read.
    pub fn loading(&self) -> bool {
        self.hosts.is_loading() || self.quota.as_ref().is_some_and(Load::is_loading)
    }
}

/// The dashboard's state: the model, the tab, what has focus, and the answers.
#[derive(Debug, Clone)]
pub struct Dash {
    lenses: Lenses,
    lens: String,
    model: DashModel,
    /// Every card of the snapshot: [`DashModel::cards`] is the ones the filter lets by.
    all_cards: Vec<DashCard>,
    /// What `/` filters the cards by: a part of the name, any case.
    filter: String,
    /// `/` is open: keys are typed into the filter.
    typing: bool,
    tab: DashTab,
    /// The focused card, by id so a new snapshot keeps it.
    focus: Option<ItemId>,
    /// The focused entry of the "needs a decision" column, by id.
    pick: Option<ItemId>,
    side: Side,
    view: DashView,
    /// Cards across, as last drawn: what `j` and `k` step by.
    across: usize,
    /// Whether the last frame put the decision entries above the cards (the list
    /// and the grid), rather than in a column on the right.
    stacked: bool,
    /// Whether the last frame was 120 columns or more.
    wide: bool,
    full: bool,
    now: i64,
    /// When the shown snapshot was read.
    updated: Option<i64>,
    loaded: bool,
    /// Where each part read on a worker stands.
    load: DashLoad,
    status: Option<String>,
    /// `?` is open: the page that says where work items come from.
    help: bool,
    /// The dashboard's chords (`gt`, `]a`), from the shared keymap.
    keymap: Keymap,
    /// The keys of a chord pressed so far: `]` waiting for its second key.
    pending: Vec<Key>,
    /// The choices read for each agent, the choice waiting for its second press and
    /// the quiet spell after a send: the nav's and the portal's ([`Answers`]).
    answers: Answers,
    /// The agents whose screen could not be read for what they ask now.
    unread: HashSet<ItemId>,
    reach: Reach,
    /// The answer out for its fresh read: the agent and what it sends.
    checking: Option<(ItemId, String)>,
    /// Agents answered from here, with what they were asked and what was sent:
    /// shown as sent until a snapshot says they moved on.
    sent: HashMap<ItemId, (Option<String>, Option<i64>, String)>,
    /// What the last frame drew where: `(y, x0, x1, hit)`.
    hits: Vec<(usize, usize, usize, DashHit)>,
}

impl Dash {
    /// A dashboard of `lens` (a name [`crate::nav::find_lens`] resolved) at `now`.
    pub fn new(lenses: Lenses, lens: &str, now: i64) -> Self {
        Self {
            lenses,
            lens: lens.to_owned(),
            model: DashModel::default(),
            all_cards: Vec::new(),
            filter: String::new(),
            typing: false,
            tab: DashTab::Overview,
            focus: None,
            pick: None,
            side: Side::Cards,
            view: DashView::Cards,
            across: 1,
            stacked: false,
            wide: true,
            full: false,
            now,
            updated: None,
            loaded: false,
            load: DashLoad::default(),
            status: None,
            help: false,
            keymap: Keymap::dash(),
            pending: Vec::new(),
            answers: Answers::default(),
            unread: HashSet::new(),
            reach: Reach::default(),
            checking: None,
            sent: HashMap::new(),
            hits: Vec::new(),
        }
    }

    /// Open on `tab`.
    #[must_use]
    pub const fn with_tab(mut self, tab: DashTab) -> Self {
        self.tab = tab;
        self
    }

    /// `--full`: the phone's layout (boards SurfPhone, SurfPhoneMore), full screen,
    /// two-line rows to tap.
    #[must_use]
    pub const fn with_full(mut self, full: bool) -> Self {
        self.full = full;
        self
    }

    /// Whether `--full` was asked for.
    pub const fn full(&self) -> bool {
        self.full
    }

    /// What the multiplexer can type: without keys, digits do not answer.
    pub const fn set_reach(&mut self, reach: Reach) {
        self.reach = reach;
    }

    /// Show a snapshot read at `at`.
    pub fn set_data(
        &mut self,
        data: &NavData,
        source: &dyn WorkItemSource,
        quota: Option<Quota>,
        at: i64,
    ) {
        self.model = DashModel::build(data, &self.lenses, &self.lens, source, quota);
        self.all_cards = std::mem::take(&mut self.model.cards);
        self.updated = Some(at);
        self.loaded = true;
        self.load.hosts = Load::Ready(());
        self.refilter();
        let picked = self
            .pick
            .as_ref()
            .is_some_and(|p| self.model.decisions.iter().any(|d| &d.id == p));
        if !picked {
            self.pick = self.model.decisions.first().map(|d| d.id.clone());
        }
        if self.pick.is_none() {
            self.side = Side::Cards;
        }
        // An agent answered from here shows as sent only while it still asks the
        // same thing: the send guard's own test, on the snapshot.
        let decisions = &self.model.decisions;
        self.sent.retain(|id, (message, since, _)| {
            decisions
                .iter()
                .any(|d| &d.id == id && &d.message == message && &d.changed_at == since)
        });
        let blocked: HashSet<&ItemId> = decisions.iter().map(|d| &d.id).collect();
        self.unread.retain(|id| blocked.contains(id));
    }

    /// The cards the filter lets by, with the focus kept when its card is still there.
    fn refilter(&mut self) {
        let needle = self.filter.to_lowercase();
        self.model.cards = self
            .all_cards
            .iter()
            .filter(|c| c.name.to_lowercase().contains(&needle))
            .cloned()
            .collect();
        let kept = self
            .focus
            .as_ref()
            .is_some_and(|f| self.model.cards.iter().any(|c| &c.id == f));
        if !kept {
            self.focus = self.model.cards.first().map(|c| c.id.clone());
        }
    }

    /// What the cards are filtered by: empty when they are not.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Whether keys go into the filter.
    pub const fn typing(&self) -> bool {
        self.typing
    }

    /// Whether the snapshot has cards at all, filtered out or not.
    pub const fn has_cards(&self) -> bool {
        !self.all_cards.is_empty()
    }

    /// Move the clock.
    pub const fn set_now(&mut self, now: i64) {
        self.now = now;
    }

    /// Now, in seconds since the Unix epoch.
    pub const fn now(&self) -> i64 {
        self.now
    }

    /// When the shown snapshot was read.
    pub const fn updated(&self) -> Option<i64> {
        self.updated
    }

    /// Whether a snapshot has arrived.
    pub const fn loaded(&self) -> bool {
        self.loaded
    }

    /// Where each part read on a worker stands: what is still loading draws a
    /// spinner in its place.
    pub fn set_load(&mut self, load: DashLoad) {
        self.load = load;
    }

    /// Where each part stands.
    pub const fn load(&self) -> &DashLoad {
        &self.load
    }

    /// Whether something turns: a part is on its first read, a host in the summary
    /// is still loading, or a card has an agent that works or asks (its glyph moves).
    pub fn spinning(&self) -> bool {
        self.load.loading()
            || self
                .model
                .hosts
                .iter()
                .any(|h| h.status == HostStatus::Loading)
            || self
                .model
                .cards
                .iter()
                .any(|c| matches!(c.attention, Attention::Working | Attention::NeedsYou))
    }

    /// The quota, read on its own worker: shown from the next frame.
    pub const fn set_quota(&mut self, quota: Option<Quota>) {
        self.model.quota = quota;
    }

    /// Say `status` on the footer, or clear it.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }

    /// The footer's message.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// What is shown.
    pub const fn model(&self) -> &DashModel {
        &self.model
    }

    /// The lens's name.
    pub fn lens(&self) -> &str {
        &self.lens
    }

    /// The tab shown.
    pub const fn tab(&self) -> DashTab {
        self.tab
    }

    /// The view as asked for with `v`. [`Dash::view`] is the one drawn.
    pub const fn asked_view(&self) -> DashView {
        self.view
    }

    /// The view drawn: below 120 columns the cards are the list.
    pub const fn view(&self) -> DashView {
        match self.view {
            DashView::Cards if !self.wide => DashView::List,
            v => v,
        }
    }

    /// Whether the last frame was 120 columns or more.
    pub const fn wide(&self) -> bool {
        self.wide
    }

    /// Which part has focus.
    pub const fn side(&self) -> Side {
        self.side
    }

    /// Whether `?` is open: the page that says where work items come from.
    pub const fn help(&self) -> bool {
        self.help
    }

    /// The keys of a chord waiting for its next key (`]`), for the footer.
    pub fn pending(&self) -> &[Key] {
        &self.pending
    }

    /// The chords that go on from the keys pressed so far: each one's keys and what
    /// it does, for the footer.
    pub fn continuations(&self) -> Vec<(Vec<Key>, Action)> {
        match self.keymap.lookup(Context::Dash, &self.pending) {
            Lookup::Pending(b) => b.iter().map(|b| (b.keys.clone(), b.action)).collect(),
            _ => Vec::new(),
        }
    }

    /// The focused card's place in [`DashModel::cards`].
    pub fn focused(&self) -> Option<usize> {
        let f = self.focus.as_ref()?;
        self.model.cards.iter().position(|c| &c.id == f)
    }

    /// The focused entry's place in [`DashModel::decisions`], whether or not the
    /// column has focus.
    pub fn picked(&self) -> Option<usize> {
        let p = self.pick.as_ref()?;
        self.model.decisions.iter().position(|d| &d.id == p)
    }

    /// The entry with focus, when the column has it.
    pub fn picked_entry(&self) -> Option<&Decision> {
        (self.side == Side::Decisions)
            .then(|| self.picked().map(|i| &self.model.decisions[i]))
            .flatten()
    }

    /// Tell the state how many cards the screen draws across (1 for the list), so
    /// `j`/`k` move a row.
    pub fn set_across(&mut self, across: usize) {
        self.across = across.max(1);
    }

    /// Tell the state how the last frame was laid out: cards across, whether the
    /// decision entries were above the cards, and whether it was 120 columns or more.
    pub fn set_layout(&mut self, across: usize, stacked: bool, wide: bool) {
        self.set_across(across);
        self.stacked = stacked;
        self.wide = wide;
    }

    /// Forget what the last frame drew where.
    pub fn clear_hits(&mut self) {
        self.hits.clear();
    }

    /// Say what `x0..x1` on row `y` is, for a click.
    pub fn hit(&mut self, y: usize, x0: usize, x1: usize, hit: DashHit) {
        self.hits.push((y, x0, x1, hit));
    }

    /// What the last frame drew at `(x, y)`.
    pub fn hit_at(&self, x: usize, y: usize) -> Option<&DashHit> {
        // The last one drawn there wins: a choice is drawn over its entry.
        self.hits
            .iter()
            .rev()
            .find(|(hy, x0, x1, _)| *hy == y && (*x0..*x1).contains(&x))
            .map(|(.., h)| h)
    }

    fn move_by(&mut self, by: isize) {
        let n = self.model.cards.len();
        if n == 0 {
            return;
        }
        let at = self.focused().unwrap_or(0).cast_signed();
        let to = (at + by).clamp(0, n.cast_signed() - 1).cast_unsigned();
        self.focus = Some(self.model.cards[to].id.clone());
    }

    fn pick_by(&mut self, by: isize) -> bool {
        let n = self.model.decisions.len();
        if n == 0 {
            return false;
        }
        let at = self.picked().unwrap_or(0).cast_signed() + by;
        if at < 0 || at >= n.cast_signed() {
            return false;
        }
        self.pick = Some(self.model.decisions[at.cast_unsigned()].id.clone());
        true
    }

    /// Focus the column, on its focused entry, when it has any.
    fn focus_decisions(&mut self, last: bool) {
        if self.model.decisions.is_empty() {
            return;
        }
        if last {
            self.pick = self.model.decisions.last().map(|d| d.id.clone());
        } else if self.picked().is_none() {
            self.pick = self.model.decisions.first().map(|d| d.id.clone());
        }
        self.side = Side::Decisions;
    }

    /// `]a` and `[a`: the next or the previous entry that needs a decision, across
    /// the column, wrapping round.
    fn step_decision(&mut self, by: isize) {
        let n = self.model.decisions.len();
        if n == 0 {
            self.status = Some("nothing needs a decision".to_owned());
            return;
        }
        self.tab = DashTab::Overview;
        let n = n.cast_signed();
        let next = match (self.side, self.picked()) {
            (Side::Decisions, Some(i)) => (i.cast_signed() + by).rem_euclid(n),
            _ if by > 0 => 0,
            _ => n - 1,
        };
        self.pick = Some(self.model.decisions[next.cast_unsigned()].id.clone());
        self.side = Side::Decisions;
    }

    /// Answer a key. `]`, `[` and `g` only start a chord of the shared keymap
    /// ([`Keymap::dash`]): `gt` `gT` switch the tab, `]a` `[a` step through
    /// what needs a decision. A chord's next key that binds nothing is dropped, and
    /// nothing waits on a clock.
    pub fn key(&mut self, key: Key) -> DashOutcome {
        self.status = None;
        if key == Key::Ctrl('c') {
            return DashOutcome::Quit;
        }
        // While the help page is open, it takes every key: these close it, the rest do
        // nothing, so a stray digit never answers an agent behind it.
        if self.help {
            if matches!(key, Key::Esc | Key::Enter | Key::Char('q' | '?')) {
                self.help = false;
            }
            return DashOutcome::Continue;
        }
        if self.typing {
            self.type_filter(key);
            return DashOutcome::Continue;
        }
        if !self.pending.is_empty() || matches!(key, Key::Char(']' | '[' | 'g')) {
            let mut keys = std::mem::take(&mut self.pending);
            keys.push(key);
            match self.keymap.lookup(Context::Dash, &keys) {
                Lookup::Run(action) => self.act(action),
                Lookup::Pending(_) => self.pending = keys,
                Lookup::None => {}
            }
            return DashOutcome::Continue;
        }
        if let Key::Char(d @ '1'..='9') = key
            && self.tab == DashTab::Overview
        {
            return self.digit(d, false);
        }
        if key == Key::Esc && self.answers.disarm() {
            self.status = Some("cancelled: nothing sent".to_owned());
            return DashOutcome::Continue;
        }
        self.answers.disarm();
        match key {
            Key::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.refilter();
            }
            Key::Char('q') | Key::Esc => return DashOutcome::Quit,
            Key::Char('?') => self.help = true,
            _ if self.tab != DashTab::Overview => {}
            Key::Char('/') if self.has_cards() => {
                self.typing = true;
                self.side = Side::Cards;
            }
            Key::Char('v') => self.cycle_view(),
            Key::Tab | Key::BackTab => match self.side {
                Side::Cards => self.focus_decisions(false),
                Side::Decisions => self.side = Side::Cards,
            },
            Key::Enter => return self.enter(),
            _ if self.side == Side::Decisions => self.decision_key(key),
            _ => self.card_key(key),
        }
        DashOutcome::Continue
    }

    /// A key while `/` is open: text goes into the filter and the cards follow it as
    /// it is typed; `⏎` keeps it and closes the line; Esc clears it.
    fn type_filter(&mut self, key: Key) {
        match key {
            Key::Char(c) => self.filter.push(c),
            Key::Backspace => {
                self.filter.pop();
            }
            Key::Enter => self.typing = false,
            Key::Esc => {
                self.typing = false;
                self.filter.clear();
            }
            _ => return,
        }
        self.refilter();
    }

    /// What a chord of the dashboard's keymap does.
    fn act(&mut self, action: Action) {
        self.answers.disarm();
        match action {
            Action::NextMode => self.tab = self.tab.step(1),
            Action::PrevMode => self.tab = self.tab.step(-1),
            Action::AttentionNext => self.step_decision(1),
            Action::AttentionPrev => self.step_decision(-1),
            _ => {}
        }
    }

    /// `v`: cards, list, grid at 120 columns and up; list and grid below.
    fn cycle_view(&mut self) {
        self.view = match (self.view(), self.wide) {
            (DashView::Cards, _) => DashView::List,
            (DashView::List, _) => DashView::Grid,
            (DashView::Grid, true) => DashView::Cards,
            (DashView::Grid, false) => DashView::List,
        };
    }

    fn card_key(&mut self, key: Key) {
        let across = self.across.cast_signed();
        let at = self.focused().unwrap_or(0);
        let n = self.model.cards.len();
        let last_col = n == 0 || at % self.across == self.across - 1 || at + 1 == n;
        match key {
            // Above the cards when they are stacked: k from the top row goes up.
            Key::Char('k') | Key::Up if self.stacked && at < self.across => {
                self.focus_decisions(true);
            }
            Key::Char('j') | Key::Down => self.move_by(across),
            Key::Char('k') | Key::Up => self.move_by(-across),
            // Beside the cards: l from the row's last card goes into the column.
            Key::Char('l') | Key::Right if !self.stacked && last_col => self.focus_decisions(false),
            Key::Char('l') | Key::Right if across > 1 => self.move_by(1),
            Key::Char('h') | Key::Left if across > 1 => self.move_by(-1),
            _ => {}
        }
    }

    fn decision_key(&mut self, key: Key) {
        match key {
            Key::Char('j') | Key::Down => {
                if !self.pick_by(1) && self.stacked && !self.model.cards.is_empty() {
                    self.side = Side::Cards;
                    self.focus = self.model.cards.first().map(|c| c.id.clone());
                }
            }
            Key::Char('k') | Key::Up => {
                self.pick_by(-1);
            }
            Key::Char('h') | Key::Left if !self.stacked => self.side = Side::Cards,
            _ => {}
        }
    }

    fn enter(&mut self) -> DashOutcome {
        if let Some(e) = self.picked_entry() {
            if e.pane.is_none() && e.kind == DecisionKind::NeedsYou {
                self.status = Some(format!("{}: no pane to jump to", e.name()));
                return DashOutcome::Continue;
            }
            return DashOutcome::Open(e.target());
        }
        let Some(card) = self.focused().map(|i| &self.model.cards[i]) else {
            return DashOutcome::Continue;
        };
        match card.target() {
            Some(t) => DashOutcome::Open(t),
            None => {
                self.status = Some(format!("{}: no session yet", card.name));
                DashOutcome::Continue
            }
        }
    }

    /// A digit on the focused entry answers it, the nav's way: a choice that lasts,
    /// and any choice by tap, takes a second press ([`Answers::press`]); the send
    /// waits for a fresh read of the agent ([`DashOutcome::Send`]).
    fn digit(&mut self, d: char, clicked: bool) -> DashOutcome {
        let Some(e) = self.picked_entry().cloned() else {
            if !self.model.decisions.is_empty() {
                self.status = Some("a digit answers the focused entry: Tab or ]a first".to_owned());
            }
            return DashOutcome::Continue;
        };
        let say = |s: &mut Self, why: &str| {
            s.status = Some(why.to_owned());
            DashOutcome::Continue
        };
        if !e.needs_you() || e.state != Some(State::Blocked) {
            return say(self, "nothing to answer: ⏎ jumps to it");
        }
        let kind = card(e.message.as_deref()).kind;
        if kind == CardKind::Secret {
            return say(
                self,
                "answer a password or login in the pane: ⏎ jumps there",
            );
        }
        if !self.reach.keys {
            return say(
                self,
                "answer in the pane: this multiplexer cannot type a key",
            );
        }
        let Some(pane) = e.pane.clone() else {
            return say(self, "answer in the pane: it has no pane to type in");
        };
        if self.checking.is_some() {
            return say(self, "still checking the last answer: nothing sent");
        }
        if self.unread.contains(&e.id) && !self.answers.read(&e.id, e.message.as_deref()) {
            return say(self, "its screen did not read: answer in the pane");
        }
        let choice = match self.answers.press(&e.id, e.message.as_deref(), d, clicked) {
            Press::NotACard => {
                return say(self, "a question: answer it in the pane (⏎ jumps there)");
            }
            Press::NoSuch => return say(self, &format!("no choice {d} here")),
            Press::Quiet => return say(self, "a key right after a send: not taken as an answer"),
            Press::Unknown => return say(self, "answer in the pane: its choices are not read"),
            Press::Armed(_) => return DashOutcome::Continue,
            Press::TooSoon(_) => return say(self, "too soon after the first press: still waiting"),
            Press::Send(c) => c,
        };
        let name = e.name();
        self.checking = Some((e.id.clone(), format!("{d} {}", choice.short())));
        DashOutcome::Send(DashSend {
            target: Target {
                id: pane,
                name: name.clone(),
                path: None,
            },
            key: d,
            what: format!("{name}: {}", choice.said()),
            guard: Guard {
                agent: e.id,
                message: e.message,
                since: e.changed_at,
            },
        })
    }

    /// A click or a tap at `(x, y)` of the last frame: on a card or an entry it
    /// focuses it, and on the focused one opens it; on a choice it presses its
    /// digit, which a tap always takes twice; on a tab it shows it.
    pub fn click(&mut self, x: u16, y: u16) -> DashOutcome {
        self.status = None;
        let Some(hit) = self.hit_at(usize::from(x), usize::from(y)).cloned() else {
            return DashOutcome::Continue;
        };
        match hit {
            DashHit::Tab(t) => self.tab = t,
            DashHit::Card(id) => {
                let again = self.side == Side::Cards && self.focus.as_ref() == Some(&id);
                self.focus = Some(id);
                self.side = Side::Cards;
                if again {
                    return self.enter();
                }
            }
            DashHit::Decision(id) => {
                let again = self.side == Side::Decisions && self.pick.as_ref() == Some(&id);
                self.pick = Some(id);
                self.side = Side::Decisions;
                if again {
                    return self.enter();
                }
            }
            DashHit::Choice(id, d) => {
                self.pick = Some(id);
                self.side = Side::Decisions;
                return self.digit(d, true);
            }
        }
        DashOutcome::Continue
    }

    /// Say how an open went.
    pub fn opened(&mut self, target: &Target, result: Result<(), String>) {
        self.status = Some(match result {
            Ok(()) => format!("opened {}", target.name),
            Err(e) => e,
        });
    }

    /// How a send's fresh read and send went: sent, or why nothing was (the agent
    /// moved on, stopped being blocked, did not read in time), naming it.
    pub fn checked(&mut self, send: &DashSend, result: Result<(), String>) {
        self.checking = None;
        match result {
            Ok(()) => {
                let agent = &send.guard.agent;
                self.answers.sent(agent);
                let said = send.what.rsplit(": ").next().unwrap_or("").to_owned();
                self.sent.insert(
                    agent.clone(),
                    (send.guard.message.clone(), send.guard.since, said),
                );
                self.status = Some(format!("sent {}", send.what));
            }
            Err(e) => {
                self.answers.disarm();
                self.status = Some(e);
            }
        }
    }

    /// The agents waiting on a numbered answer, with their panes: the loop reads
    /// their screens for the choices. A password or login is never read for one.
    pub fn wants_choices(&self) -> Vec<(ItemId, ItemId)> {
        self.model
            .decisions
            .iter()
            .filter(|d| d.needs_you() && d.state == Some(State::Blocked))
            .filter(|d| card(d.message.as_deref()).kind != CardKind::Secret)
            .filter(|d| !self.answers.read(&d.id, d.message.as_deref()))
            .filter_map(|d| Some((d.id.clone(), d.pane.clone()?)))
            .collect()
    }

    /// The numbered choices read off `agent`'s pane, for what it asks now.
    pub fn set_choices(&mut self, agent: &ItemId, choices: Vec<Choice>) {
        if let Some(d) = self.model.decisions.iter().find(|d| &d.id == agent) {
            self.unread.remove(agent);
            self.answers.set_choices(agent, d.message.clone(), choices);
        }
    }

    /// `agent`'s screen could not be read: it takes no digit until it is.
    pub fn set_unread(&mut self, agent: &ItemId) {
        self.unread.insert(agent.clone());
    }

    /// The card of an entry: its question, and the choices read for it, none where
    /// the multiplexer cannot type a key.
    pub fn card_of(&self, d: &Decision) -> Card {
        let mut c = self.answers.card_of(&d.id, d.message.as_deref());
        if !self.reach.keys {
            c.choices.clear();
        }
        c
    }

    /// The digit armed on an entry, waiting for its second press.
    pub fn armed_on(&self, d: &Decision) -> Option<char> {
        self.answers.armed_on(&d.id, d.message.as_deref())
    }

    /// What an entry can do now, for its hint.
    pub fn phase(&self, d: &Decision) -> Phase {
        if let Some((id, what)) = &self.checking
            && id == &d.id
        {
            return Phase::Checking(what.clone());
        }
        if let Some((_, _, said)) = self.sent.get(&d.id) {
            return Phase::Answered(said.clone());
        }
        let read = self.answers.read(&d.id, d.message.as_deref());
        if !read && self.unread.contains(&d.id) {
            return Phase::Unread;
        }
        let asks = d.state == Some(State::Blocked)
            && card(d.message.as_deref()).kind != CardKind::Secret
            && d.pane.is_some()
            && self.reach.keys;
        if asks && !read {
            Phase::Reading
        } else {
            Phase::Open
        }
    }
}

#[cfg(test)]
mod tests;
