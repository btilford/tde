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
use std::collections::{BTreeMap, BTreeSet};

use tde_core::lens::{Row, Section};
use tde_core::{
    Anchor, Attention, CheckState, Detail, EntityKind, Graph, HostId, Item, ItemId, Lenses,
    LinkKind, State, Target, WorkItem, WorkItemSource,
};

use crate::entry::HostStatus;
use crate::keys::Key;
use crate::nav::NavData;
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
    /// The first plan task that is not done. `None` when there is none: the card
    /// never makes a step up.
    pub next: Option<String>,
    /// Plan tasks done and in all, when it has any.
    pub progress: Option<(usize, usize)>,
    /// The latest change of the row and its agents.
    pub changed_at: Option<i64>,
}

impl DashCard {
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
    /// What needs a decision, for the "needs a decision" column (lane B): agents
    /// waiting on you, then whatever is in error (agents, or a work item's own
    /// state), each most recent first. Review items join when a source has them.
    pub decisions: Vec<ItemId>,
    /// [`DashModel::decisions`] per attention level: the column's section counts.
    pub decision_counts: Counts,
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
                let sessions = parts
                    .iter()
                    .filter(|i| i.kind() == EntityKind::Session)
                    .map(|s| (s.id.clone(), s.name.clone()))
                    .collect();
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
        Self {
            lens: lens.to_owned(),
            cards,
            counts: Counts(counts),
            hosts,
            quota,
            decisions: wanted.into_iter().map(|(_, _, id)| id.clone()).collect(),
            decision_counts: Counts(decision_counts),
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

/// What a key came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashOutcome {
    /// Nothing for the loop.
    Continue,
    /// Close the dashboard.
    Quit,
    /// Switch the client to this pane or session, the nav's `⏎`.
    Open(Target),
}

/// The dashboard's state: the model, the tab, the focused card.
#[derive(Debug, Clone)]
pub struct Dash {
    lenses: Lenses,
    lens: String,
    model: DashModel,
    tab: DashTab,
    /// The focused card, by id so a new snapshot keeps it.
    focus: Option<ItemId>,
    /// Cards across, as last drawn: what `j` and `k` step by.
    across: usize,
    full: bool,
    now: i64,
    /// When the shown snapshot was read.
    updated: Option<i64>,
    loaded: bool,
    status: Option<String>,
}

impl Dash {
    /// A dashboard of `lens` (a name [`crate::nav::find_lens`] resolved) at `now`.
    pub fn new(lenses: Lenses, lens: &str, now: i64) -> Self {
        Self {
            lenses,
            lens: lens.to_owned(),
            model: DashModel::default(),
            tab: DashTab::Overview,
            focus: None,
            across: 1,
            full: false,
            now,
            updated: None,
            loaded: false,
            status: None,
        }
    }

    /// Open on `tab`.
    #[must_use]
    pub const fn with_tab(mut self, tab: DashTab) -> Self {
        self.tab = tab;
        self
    }

    /// `--full`: accepted and kept for the phone layout (lane B); drawn the same
    /// for now.
    #[must_use]
    pub const fn with_full(mut self, full: bool) -> Self {
        self.full = full;
        self
    }

    /// Whether `--full` was asked for.
    pub const fn full(&self) -> bool {
        self.full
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
        self.updated = Some(at);
        self.loaded = true;
        let kept = self
            .focus
            .as_ref()
            .is_some_and(|f| self.model.cards.iter().any(|c| &c.id == f));
        if !kept {
            self.focus = self.model.cards.first().map(|c| c.id.clone());
        }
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

    /// The focused card's place in [`DashModel::cards`].
    pub fn focused(&self) -> Option<usize> {
        let f = self.focus.as_ref()?;
        self.model.cards.iter().position(|c| &c.id == f)
    }

    /// Tell the state how many cards the screen draws across (1 for the list), so
    /// `j`/`k` move a row.
    pub fn set_across(&mut self, across: usize) {
        self.across = across.max(1);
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

    /// Answer a key.
    pub fn key(&mut self, key: Key) -> DashOutcome {
        self.status = None;
        let across = self.across.cast_signed();
        match key {
            Key::Char('q') | Key::Esc | Key::Ctrl('c') => return DashOutcome::Quit,
            Key::Char(']') => self.tab = self.tab.step(1),
            Key::Char('[') => self.tab = self.tab.step(-1),
            _ if self.tab != DashTab::Overview => {}
            Key::Char('j') | Key::Down => self.move_by(across),
            Key::Char('k') | Key::Up => self.move_by(-across),
            Key::Char('l') | Key::Right if across > 1 => self.move_by(1),
            Key::Char('h') | Key::Left if across > 1 => self.move_by(-1),
            Key::Enter => {
                let Some(card) = self.focused().map(|i| &self.model.cards[i]) else {
                    return DashOutcome::Continue;
                };
                return match card.target() {
                    Some(t) => DashOutcome::Open(t),
                    None => {
                        self.status = Some(format!("{}: no session yet", card.name));
                        DashOutcome::Continue
                    }
                };
            }
            _ => {}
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
}

#[cfg(test)]
mod tests;
