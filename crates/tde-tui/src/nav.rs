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
//! agents and the inline card of a blocked agent. What an agent last said and its
//! live screen show in the preview float, beside the nav ([`crate::peek`]). Condensed (`--dense`, `z`) keeps the 34 columns but shows one
//! row per session. `--full` is the phone's (decision 37): two-line tap targets.
//!
//! Nothing here talks to a multiplexer or reads a file: the loop
//! ([`crate::run::run_nav`]) hands in snapshots, focus and screens from its workers.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use tde_core::history_state::HistoryMarks;
use tde_core::lens::{Layout, Level, Row, Section, SectionKey, View};
use tde_core::nav_share::{NavShared, Row as SharedRow};
use tde_core::rollup::{Beneath, Rollup, beneath_session, lead_order, most_urgent, rollup};
use tde_core::{
    Attention, EntityKind, Glyphs, Graph, HostId, Inputs, Item, ItemId, KeysConfig, Lens, Lenses,
    LinkKind, State, Target,
};
use unicode_width::UnicodeWidthStr;

use crate::card::{Answers, Press};
pub use crate::card::{Card, CardKind, Choice, Guard, Reach, card, parse_choices};
use crate::cycle::{Cycle, Dir};
use crate::entry::{Entries, Entry, HostStatus, PaneInfo, RowKind};
use crate::keys::{Key, KeyError, KeyTable};
pub use tde_core::custom_actions::suggest::Suggestion;

/// What the nav's source reads on its worker: one snapshot of everything shown.
#[derive(Debug, Clone, Default)]
pub struct NavData {
    /// The entity graph, already narrowed to the profiles shown.
    pub graph: Graph,
    /// The agents whose result the user has seen (the status machine's `viewed`).
    pub viewed: HashSet<ItemId>,
    /// Attention the graph cannot express, for example a silent agent.
    pub attention: BTreeMap<ItemId, Attention>,
    /// What the snapshot could not read, for the status line.
    pub problem: Option<String>,
    /// The running agents, by agent item: what their conversations are found by
    /// ([`crate::talk`]).
    pub runs: BTreeMap<ItemId, crate::talk::Run>,
    /// The saved conversations of the agents that may need one: what a done or
    /// silent agent last said.
    pub talks: Vec<crate::talk::Talk>,
    /// Every `(program, session id)` in the status log, in any phase, with or
    /// without a pane: conversations that are those agents' own, never guessed for
    /// another ([`crate::talk::links`]).
    pub sessions: BTreeSet<(String, String)>,
    /// The agents whose conversations `talks` was read for. An agent in `runs` but
    /// not here has not been looked up yet: its row waits (`│ ⋯`) rather than show
    /// a pane scrape it may not need.
    pub talked: BTreeSet<ItemId>,
    /// What History set on saved conversations (`history.yaml`). A conversation's
    /// tags are the lens's tags of the agent running it and of that agent's
    /// session, so a `tag:` group holds a conversation wherever it is resumed.
    pub marks: HistoryMarks,
    /// What each pane's shell hooks said, by pane item: the shell, and the program
    /// it last started. A pane row reads `fish mise` from it.
    pub shells: BTreeMap<ItemId, PaneShell>,
    /// What spawned each session and agent, placed on the graph
    /// ([`tde_core::spawn::resolve`]), for the `lineage` lens.
    pub spawned_by: BTreeMap<ItemId, tde_core::spawn::SpawnedBy>,
    /// The actions suggested on events (`on:`), newest first: the footer offers
    /// the first on `!` ([`NavAction::Suggested`]).
    pub suggestions: Vec<Suggestion>,
    /// The seconds today (the local day so far) that at least one agent waited on
    /// you: the wall time, overlapping waits counted once. `None` where the event log
    /// was not read (no host, or the read failed), `Some(0)` for a quiet day.
    pub blocked_today: Option<i64>,
}

/// A pane's shell, from its hooks ([`tde_store`]'s `ShellCommand`): the shell's
/// name and the program it last started, both names only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneShell {
    /// `fish`, `zsh`, `bash`.
    pub shell: String,
    /// The program its last command line ran (`mise` for `mise run build`).
    pub program: Option<String>,
}

/// Whether `program` is a shell (a login shell's `-zsh` too), or the `login` that
/// starts one on macOS.
pub fn is_shell(program: &str) -> bool {
    matches!(
        program.trim_start_matches('-'),
        "fish"
            | "zsh"
            | "bash"
            | "sh"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "nu"
            | "pwsh"
            | "powershell"
            | "login"
    )
}

/// What a plain pane's row says: with its shell's hooks, the shell and what it
/// runs, else last ran (`fish mise`); without them, its foreground program.
pub fn pane_words(p: &PaneInfo, shell: Option<&PaneShell>) -> String {
    let fg = p.command.as_deref().filter(|c| !c.is_empty());
    match shell {
        Some(sh) => {
            let what = fg.filter(|c| !is_shell(c)).or(sh.program.as_deref());
            match what {
                Some(w) => format!("{} {w}", sh.shell),
                None => sh.shell.clone(),
            }
        }
        None => fg.unwrap_or("pane").to_owned(),
    }
}

/// A pane's name worth a row's room: one that says more than what it runs
/// (`words`, [`pane_words`]). A tmux window follows its program's name until
/// someone names it, so `nvim` beside `nvim` is left out.
pub fn pane_name<'a>(p: &'a PaneInfo, words: &str) -> Option<&'a str> {
    let name = p.name.as_deref()?.trim();
    let said = |w: &str| w.eq_ignore_ascii_case(name);
    let repeats = p.command.as_deref().is_some_and(said) || words.split_whitespace().any(said);
    (!name.is_empty() && !repeats).then_some(name)
}

/// A plain pane's glyph: its shell's, where the set has one, else a pane's.
pub fn pane_glyph(g: Glyphs, p: &PaneInfo, shell: Option<&PaneShell>) -> &'static str {
    shell
        .map(|s| s.shell.as_str())
        .or_else(|| p.command.as_deref().filter(|c| is_shell(c)))
        .and_then(|name| g.shell(name))
        .unwrap_or_else(|| g.kind(EntityKind::Pane))
}

/// A plain pane's glyph and tone: the config's for the program it runs
/// (`icons.programs.nvim`), else [`pane_glyph`] in its shell's color or a pane's.
pub fn pane_mark(g: Glyphs, p: &PaneInfo, shell: Option<&PaneShell>) -> (&'static str, Tone) {
    let program = shell
        .and_then(|s| s.program.as_deref())
        .or(p.command.as_deref());
    if let Some(glyph) = program.and_then(|c| g.program(c)) {
        let color = program.and_then(|c| g.program_color(c));
        return (
            glyph,
            mark_tone(color.or_else(|| g.kind_color(EntityKind::Pane))),
        );
    }
    let shell_name = shell
        .map(|s| s.shell.as_str())
        .or_else(|| p.command.as_deref().filter(|c| is_shell(c)));
    let color = program
        .and_then(|c| g.program_color(c))
        .or_else(|| shell_name.and_then(|s| g.program_color(s)))
        .or_else(|| g.kind_color(EntityKind::Pane));
    (pane_glyph(g, p, shell), mark_tone(color))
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
    /// What `agent` is blocked on now, read fresh, past any cache: `Ok(Some(block))`
    /// while it is blocked, `Ok(None)` when it is not. A choice is sent only when
    /// this still matches the card, message and start time. `Err` when it cannot
    /// say: nothing is sent.
    fn blocked_on(&self, agent: &ItemId) -> crate::card::Read {
        let _ = agent;
        Err("cannot read the agent's state again".to_owned())
    }
    /// `agent`'s state now, read fresh, past any cache: `Ok(None)` when it is gone.
    /// A rename is typed into an agent only while this says it is idle at its
    /// prompt. `Err` when it cannot say: nothing is typed.
    fn state_of(&self, agent: &ItemId) -> Result<Option<State>, String> {
        let _ = agent;
        Err("cannot read the agent's state again".to_owned())
    }
    /// Now, in seconds since the Unix epoch.
    fn now(&self) -> i64;
    /// The status line for the nav's footer ([`crate::status_bar::Bar`]), read now
    /// for the pane focused in the nav's window. `Ok(None)`: none to show.
    fn bar(&self) -> Result<Option<crate::status_bar::Bar>, String> {
        Ok(None)
    }
    /// The agent under the cursor, whose last lines show: the next snapshot reads
    /// its conversation too, whatever its state. Called from the UI thread; a
    /// source that reads no conversation ignores it.
    fn set_cursor(&self, agent: Option<ItemId>) {
        let _ = agent;
    }
    /// `:run <name>`: open one of the user's actions on `target`, a row's item.
    /// What to say, or why not. None here by default.
    fn run_action(&self, name: &str, target: &ItemId) -> Result<String, String> {
        let _ = target;
        Err(format!(":run {name}: actions do not run from here"))
    }
    /// `!`: open the suggested action on its row, and remember it as acted on so
    /// no surface offers it again. By default, [`NavSource::run_action`] alone.
    fn run_suggested(&self, s: &Suggestion) -> Result<String, String> {
        self.run_action(&s.action, &s.target)
    }
}

/// What a snapshot says of an agent: its state, message and `changed_at`.
type Seen = (Option<State>, Option<String>, Option<i64>);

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
    /// What it works on, as its pane's title says, when the pane has one.
    pub title: Option<String>,
    /// The name the user gave its session in the agent (Claude Code's `/rename`,
    /// pi's `/name`), as the source read it on this refresh: the row shows it in
    /// place of the program. `None` when it has none.
    pub name: Option<String>,
    /// Whether its pane's directory is gone (a removed worktree): a leftover to
    /// close, drawn dim with `worktree gone`.
    pub gone: bool,
}

impl Agent {
    /// Whether it waits on the user now ([`Attention::needs_you`]).
    pub const fn needs_you(&self) -> bool {
        self.attention.needs_you()
    }

    /// What its row calls it: the name the user gave its session, else the program.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.program)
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
    /// What a collapsed row counts when nothing in it needs you
    /// ([`Block::rollup`]): its windows, else its panes.
    pub beneath: (Beneath, usize),
    /// Its own state, when it reports one.
    pub state: Option<State>,
    /// The most urgent attention in it.
    pub attention: Attention,
    /// Its last activity.
    pub changed_at: Option<i64>,
    /// Its directory, for a row the jump opens a session in.
    pub path: Option<String>,
    /// Where it sits under its project, under the project lens.
    pub nest: Nest,
    /// Whether every pane in it is in a directory that is gone: the whole session
    /// is a leftover of a removed worktree.
    pub gone: bool,
    /// How far down its spawn chain it is under the lineage lens
    /// ([`tde_core::lens::Row::depth`]): each step is two columns in.
    pub depth: usize,
    /// Whether rows of its spawn chain follow it, deeper ([`Block::depth`]): it
    /// opens by default so they show, and folding it hides them.
    pub spawned: bool,
    /// Whether its place under the lineage lens is inferred (the daemon read it from
    /// the session's environment, tde did not record it): a dim `~` after its name.
    pub inferred: bool,
}

/// Where a session block sits under the project lens (story tde-nav-density).
///
/// A project's heading line (`▣ api`) is not a block: it is drawn over the blocks
/// that are [`Nest::Under`] it, so code that walks the blocks ([`visit`]) only
/// ever meets items, and a heading has no id, no attention and no cursor stop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Nest {
    /// A row of its own: not under the project lens, or a project's only session,
    /// named like it.
    #[default]
    Top,
    /// One of a project's sessions, two columns in under the project's heading.
    /// `worktree`: not the session named like the project, so it shows the
    /// worktree glyph.
    Under {
        /// The project's name, which its heading shows.
        project: String,
        /// Whether it is a worktree's session.
        worktree: bool,
    },
    /// A project's single session, a worktree's: one row, `api ⑂ api-docs-sync`,
    /// with no heading over it.
    Joined {
        /// The project's name, before the worktree glyph.
        project: String,
    },
}

impl Nest {
    /// The project it is under or joined to.
    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Top => None,
            Self::Under { project, .. } | Self::Joined { project } => Some(project),
        }
    }

    /// The project heading drawn over it: [`Nest::Under`]'s project.
    pub fn heading(&self) -> Option<&str> {
        match self {
            Self::Under { project, .. } => Some(project),
            _ => None,
        }
    }
}

impl Block {
    /// Whether it is drawn two columns in, under its project's heading.
    pub const fn child(&self) -> bool {
        matches!(self.nest, Nest::Under { .. })
    }

    /// Whether the rows are the cache of a host that is down or still loading: they
    /// show `·` and their age, never a live state.
    pub fn cached(&self) -> bool {
        matches!(self.host_status, HostStatus::Down | HostStatus::Loading)
    }

    /// The agent that leads the block: the first, the most urgent.
    pub fn lead(&self) -> Option<&Agent> {
        self.agents.first()
    }

    /// What a collapsed row shows ([`tde_core::rollup`]): the most urgent of what
    /// needs you, else a count of the level beneath: its windows, or its panes
    /// where its multiplexer has no windows.
    pub fn rollup(&self) -> Rollup {
        rollup(Some(self.attention), self.beneath.0, self.beneath.1)
    }

    /// The lead agent, when it is what the row rolls up: it needs you, and the
    /// block is not a cache.
    pub fn rolled_lead(&self) -> Option<&Agent> {
        self.lead()
            .filter(|_| !self.cached() && matches!(self.rollup(), Rollup::Needs(_)))
    }

    /// The state a collapsed row wears: `·` for a cache, the rolled-up state, else
    /// none (the row shows a count instead).
    pub fn rolled_state(&self) -> Option<State> {
        self.rollup().state()
    }

    /// Whether the row rolls up something that needs you (blocked or in error), and
    /// is not a cache: it is drawn on the `bg.attention` wash.
    pub fn needs_you(&self) -> bool {
        !self.cached() && matches!(self.rollup(), Rollup::Needs(a) if a.needs_you())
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

    /// Whether `text` (lowercase) is in its name, its project's (under the project
    /// lens), an agent's program or its host.
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.name.to_lowercase().contains(needle)
            || self
                .nest
                .project()
                .is_some_and(|p| p.to_lowercase().contains(needle))
            || self.host.as_str().to_lowercase().contains(needle)
            || self.agents.iter().any(|a| {
                a.program.to_lowercase().contains(needle)
                    || a.name
                        .as_ref()
                        .is_some_and(|n| n.to_lowercase().contains(needle))
            })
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
    /// A project's heading line is not a block ([`Nest`]): it counts nothing.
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

/// The lens `--lens` or `:lens` names: its name (with `_` or `-`), or the first word
/// of one (`status` for `status-agent`) when only one lens starts with it.
pub fn find_lens<'a>(lenses: &'a Lenses, name: &str) -> Result<&'a Lens, String> {
    let want = name.replace('_', "-");
    if let Some(l) = lenses.get(name).or_else(|| lenses.get(&want)) {
        return Ok(l);
    }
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
pub(crate) fn inputs(graph: &Graph, data: &NavData) -> Inputs {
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
        tags: conversation_tags(graph, data),
        spawned_by: data.spawned_by.clone(),
    }
}

/// History's tags, on the running agents whose conversation carries them and on
/// those agents' sessions. An agent's conversation is the one its hooks named
/// (`runs`), never a guess.
fn conversation_tags(graph: &Graph, data: &NavData) -> BTreeMap<ItemId, BTreeSet<String>> {
    let mut out: BTreeMap<ItemId, BTreeSet<String>> = BTreeMap::new();
    if data.runs.is_empty() || data.marks == HistoryMarks::default() {
        return out;
    }
    let session_of = agent_sessions(graph);
    for (agent, run) in &data.runs {
        let (Some(session), Some(item)) = (run.session.as_deref(), graph.get(agent)) else {
            continue;
        };
        let conversation = ItemId::on_host(
            EntityKind::Conversation,
            &item.host,
            &format!("{}/{session}", run.program),
        );
        let Some(mark) = data.marks.get(conversation.as_str()) else {
            continue;
        };
        if mark.tags.is_empty() {
            continue;
        }
        for target in std::iter::once(agent).chain(session_of.get(agent)) {
            out.entry(target.clone())
                .or_default()
                .extend(mark.tags.iter().cloned());
        }
    }
    out
}

/// Each agent's session: the session above the pane that runs it.
fn agent_sessions(graph: &Graph) -> HashMap<ItemId, ItemId> {
    let mut out = HashMap::new();
    for pane in graph.items().filter(|i| i.kind() == EntityKind::Pane) {
        let mut runs = pane
            .links
            .iter()
            .filter(|l| l.kind == LinkKind::Runs)
            .peekable();
        if runs.peek().is_none() {
            continue;
        }
        let Some(session) = session_above(graph, pane) else {
            continue;
        };
        for l in runs {
            out.insert(l.to.clone(), session.clone());
        }
    }
    out
}

/// The nearest session containing `item` (a pane's window's session).
fn session_above(graph: &Graph, item: &Item) -> Option<ItemId> {
    let mut seen: HashSet<&ItemId> = HashSet::new();
    let mut at: Vec<&ItemId> = item.parents.iter().collect();
    while let Some(id) = at.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(up) = graph.get(id) else { continue };
        if up.kind() == EntityKind::Session {
            return Some(up.id.clone());
        }
        at.extend(up.parents.iter());
    }
    None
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
        // A status of the shell hooks' own (a command running, or one that failed)
        // names its shell and the program, as the pane's row does: `fish mise`.
        let program = e.program.clone().unwrap_or_default();
        let shell = e.pane.as_ref().and_then(|p| self.data.shells.get(p));
        let program = match (program.as_str(), shell) {
            ("shell", Some(sh)) => match &sh.program {
                Some(p) => format!("{} {p}", sh.shell),
                None => sh.shell.clone(),
            },
            _ => program,
        };
        Agent {
            id: e.id.clone(),
            pane: e.pane.clone(),
            program,
            state: e.state,
            attention,
            message: e.message.clone(),
            changed_at: e.changed_at,
            viewed,
            title: e.title.clone(),
            name: e.agent_name.clone(),
            gone: e.gone,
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
        let beneath = beneath_session(panes.iter().map(|p| p.window.as_ref().map(|w| w.0)));
        let gone = !panes.is_empty() && panes.iter().all(|p| p.gone);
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
            beneath,
            state: item.state,
            attention,
            changed_at,
            path: row.and_then(|r| r.path.clone()),
            nest: Nest::Top,
            gone,
            depth: 0,
            spawned: false,
            inferred: false,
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
                if row.kind == EntityKind::Project {
                    Self::nested(row, out)
                } else {
                    out
                }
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
            beneath: (Beneath::Windows, 0),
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
            nest: Nest::Top,
            gone: false,
            depth: 0,
            spawned: false,
            inferred: false,
        }
    }

    /// A project row's session blocks as the project lens draws them (story
    /// tde-nav-density). A lone session named like the project is a row of its
    /// own; a lone worktree's session joins the project's name on one row
    /// (`api ⑂ api-docs-sync`); two or more sit under the project's heading, the
    /// one named like it first, then the others (its worktrees, and the work in
    /// them) in their own order. A worktree never reads as a project of its own,
    /// and never hangs under a session's row.
    fn nested(row: &Row, blocks: Vec<Block>) -> Vec<Block> {
        let (mut out, mut rest): (Vec<Block>, Vec<Block>) =
            blocks.into_iter().partition(|b| b.name == row.name);
        if rest.is_empty() {
            return out;
        }
        if out.is_empty() && rest.len() == 1 {
            rest[0].nest = Nest::Joined {
                project: row.name.clone(),
            };
            return rest;
        }
        let under = |worktree| Nest::Under {
            project: row.name.clone(),
            worktree,
        };
        for b in &mut out {
            b.nest = under(false);
        }
        for b in &mut rest {
            b.nest = under(true);
        }
        out.extend(rest);
        out
    }

    fn group(&self, s: &Section) -> Group {
        let mut blocks: Vec<Block> = Vec::new();
        for row in &s.rows {
            for mut b in self.blocks_of(row) {
                if row.depth > 0 || matches!(s.key, SectionKey::Gone(_)) {
                    b.depth = row.depth;
                    b.inferred = self
                        .data
                        .spawned_by
                        .get(&row.id)
                        .is_some_and(|by| by.inferred);
                }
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
        for i in 0..blocks.len() {
            let next = blocks.get(i + 1).map_or(0, |n| n.depth);
            blocks[i].spawned = next > blocks[i].depth;
        }
        let host_status = match &s.key {
            SectionKey::Host(h) => Some(self.status(h)),
            _ => None,
        };
        let label = match &s.key {
            SectionKey::Host(h) => h.as_str().to_uppercase(),
            SectionKey::Status(a) => a.label().to_uppercase(),
            // Said in the state column, dim, as a gone session is.
            SectionKey::Gone(name) => name.clone(),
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
        (
            lead_order(a.attention),
            std::cmp::Reverse(a.changed_at),
            &a.id,
        )
            .cmp(&(
                lead_order(b.attention),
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
    // One predicate for the footer, the status line and the portal's header
    // ([`Attention::needs_you`]): blocked or error, on a host that answers.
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
                .needs_you()
        })
        .count();
    Model { groups, need_you }
}

/// The vim modes an editor-style input box names on its status line.
const VIM_MODES: [&str; 6] = [
    "INSERT",
    "NORMAL",
    "VISUAL",
    "VISUAL LINE",
    "VISUAL BLOCK",
    "REPLACE",
];

/// Whether a screen line is drawn by an agent's own UI around its input box, never
/// what the agent said: Claude Code's footer and the like. A small list of known
/// forms, each tested; anything else is kept.
///
/// - a vim mode marker ([`VIM_MODES`]: `-- INSERT --`, `-- NORMAL --`...), and
///   whatever follows it on the line (Claude Code puts its permission mode there);
/// - Claude Code's permission mode (`⏵⏵ auto mode on`, `⏸ plan mode on`), its
///   `? for shortcuts` hint and its `auto-compact` meter;
/// - a status line that starts with `user@host` and names a path (`/…`, `~…`, or
///   one shortened to `…/…`) after it, which also puts the user and host names on
///   screen. By design an agent's own line of that shape (`user@host … ~/path`) is
///   dropped too: it reads the same as the footer, and it would show the names just
///   the same;
/// - a context gauge (`▬▬ 22% context ▬▬`) and Claude Code's `/clear to save` hint;
/// - a plugin's status line, `[>] name · …`;
/// - a dialog's option row, `1: Learn more  2: Knew this already`;
/// - the input box's prompt with what the user typed in it, `❯ check the tests`.
fn harness_chrome(t: &str) -> bool {
    let mode = t
        .strip_prefix("-- ")
        .and_then(|r| r.split_once(" --"))
        .is_some_and(|(w, _)| VIM_MODES.contains(&w));
    // `user@host … /path`: the address alone could be the agent's text
    // (`react@18.2.0 is installed`, `alice@example.com bounced`); a path after it
    // makes it a status line.
    let mut words = t.split_whitespace();
    let user_at_host = words.next().is_some_and(|w| {
        w.split_once('@').is_some_and(|(user, host)| {
            let part = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            part(user) && part(host)
        })
    }) && words.any(|w| {
        w.starts_with('/') || w.starts_with('~') || (w.starts_with('…') && w.contains('/'))
    });
    mode || user_at_host
        || context_gauge(t)
        || t.contains("/clear to save")
        || plugin_line(t)
        || option_row(t)
        || t.starts_with("❯ ")
        || t.contains("⏵⏵")
        || t.starts_with("⏸ plan mode")
        || t.starts_with("? for shortcuts")
        || t.contains("until auto-compact")
}

/// A word of digits and `%` followed by `context`: `22% context`.
fn context_gauge(t: &str) -> bool {
    let words: Vec<&str> = t.split_whitespace().collect();
    words.windows(2).any(|w| {
        w[1] == "context"
            && w[0]
                .strip_suffix('%')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    })
}

/// A plugin's status line: `[>] name · …`, its name one word.
fn plugin_line(t: &str) -> bool {
    t.strip_prefix("[>] ").is_some_and(|rest| {
        let mut words = rest.split_whitespace();
        words.next().is_some_and(|name| name != "·") && words.next() == Some("·")
    })
}

/// A dialog's option row: `1: Learn more  2: Knew this already  0: …`, a digit and
/// `:` first and again later on the line.
fn option_row(t: &str) -> bool {
    let opt = |w: &str| {
        let b = w.as_bytes();
        b.len() == 2 && b[0].is_ascii_digit() && b[1] == b':'
    };
    let mut words = t.split_whitespace();
    words.next().is_some_and(opt) && words.any(opt)
}

/// The last `n` lines worth showing of a pane's screen: blank lines, rules and box
/// edges, an empty prompt and the agent's own footer ([`harness_chrome`]) are
/// dropped, so a finished agent shows what it said.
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
        !matches!(bare, ">" | "❯" | "$" | "%" | "#") && !harness_chrome(bare)
    };
    let kept: Vec<&String> = screen.iter().filter(worth).collect();
    kept[kept.len().saturating_sub(n)..]
        .iter()
        .map(|l| l.trim_end().to_owned())
        .collect()
}

/// Where the `n`th copy of `key` is in `keys`, from 0, else its last: a row shows
/// once per group its session is in, with the same key each time.
pub fn nth(keys: &[LineKey], key: &LineKey, n: usize) -> Option<usize> {
    keys.iter()
        .enumerate()
        .filter(|(_, k)| *k == key)
        .map(|(i, _)| i)
        .take(n + 1)
        .last()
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
    /// A root group's header, by its fold id ([`Nav::group_id`]).
    Group(ItemId),
}

impl LineKey {
    /// The block the row is in; a group header's own fold id.
    fn block(&self) -> &ItemId {
        match self {
            Self::Block(b) | Self::Agent(b, _) | Self::Pane(b, _) | Self::Group(b) => b,
        }
    }
}

/// What a click lands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// A row the cursor can rest on.
    Line(LineKey),
    /// A row by its key and which time that key shows, from 0: a session whose
    /// panes are in two groups shows under both, with the same keys. The view
    /// turns [`Hit::Line`] into this as it draws.
    Row(LineKey, usize),
    /// A block's fold glyph, or a root group's (by its fold id).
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
    /// Fold or unfold the block or root group under the cursor.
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
    /// Open or close the preview float beside the nav ([`crate::peek`]).
    Peek,
    /// Go to the pane, remembering where you were: `tde nav --back` returns.
    Go,
    /// Reply to the agent.
    Reply,
    /// Rename the row where its name lives: the session, the pane's window or
    /// block, or the agent's session in the agent.
    Rename,
    /// Close the pane or session under the cursor, after asking.
    Kill,
    /// Close it without asking (still asks for a session holding tde's own panes).
    KillNow,
    /// The next agent that needs you (`]a`): blocked, error, done-unseen.
    AttentionNext,
    /// The one before (`[a`).
    AttentionPrev,
    /// Run the suggested action (`!`): the newest action whose `on` event happened,
    /// on its row. The cursor and focus stay where they are.
    Suggested,
    /// The keys.
    Help,
    /// Close the nav.
    Quit,
}

impl NavAction {
    /// Every action, in `tde keys` order.
    pub const ALL: [Self; 25] = [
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
        Self::Peek,
        Self::Go,
        Self::Reply,
        Self::Rename,
        Self::Kill,
        Self::KillNow,
        Self::AttentionNext,
        Self::AttentionPrev,
        Self::Suggested,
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
            Self::Peek => "nav:peek",
            Self::Go => "nav:go",
            Self::Reply => "nav:reply",
            Self::Rename => "nav:rename",
            Self::Kill => "nav:close",
            Self::KillNow => "nav:close-now",
            Self::AttentionNext => "nav:attention-next",
            Self::AttentionPrev => "nav:attention-prev",
            Self::Suggested => "nav:suggested",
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
            Self::Peek => "preview beside the nav",
            Self::Go => "go to the pane (back: tde nav --back)",
            Self::Reply => "reply to the agent",
            Self::Rename => "rename the session, window, block or agent",
            Self::Kill => "close the pane or session, after asking",
            Self::KillNow => "close it now (asks for tde's own panes)",
            Self::AttentionNext => "next agent that needs you",
            Self::AttentionPrev => "previous agent that needs you",
            Self::Suggested => "run the suggested action (on:)",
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
    map: KeyTable<NavAction>,
    /// Two keys in a row (`]` then `a`), for the attention cycle: the first key is
    /// held until the second says what it was. A key bound alone (`keys.nav`)
    /// shadows a chord that starts with it.
    chords: Vec<(Key, Key, NavAction)>,
    /// Keys that run one of your actions on the row (`keys.nav: {G: lazygit}`, a
    /// `bind:` with scope nav), before the nav's own.
    action_keys: Vec<(Key, String)>,
}

impl Default for NavKeys {
    fn default() -> Self {
        use NavAction as A;
        let c = Key::Char;
        Self {
            map: KeyTable::new(vec![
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
                (c('p'), A::Peek),
                (c('o'), A::Go),
                (c('r'), A::Reply),
                (c('R'), A::Rename),
                (c('x'), A::Kill),
                (c('X'), A::KillNow),
                (c('!'), A::Suggested),
                (c('?'), A::Help),
                (c('q'), A::Quit),
                (Key::Ctrl('c'), A::Quit),
            ]),
            chords: vec![
                (c(']'), c('a'), A::AttentionNext),
                (c('['), c('a'), A::AttentionPrev),
            ],
            action_keys: Vec::new(),
        }
    }
}

impl NavKeys {
    /// The defaults with `keys.nav` over them. A sequence, an unknown action or the
    /// multiplexer prefix is refused, like the portal's keys.
    pub fn from_config(config: &KeysConfig) -> Result<Self, KeyError> {
        let mut keys = Self::default();
        // One of your actions (`G: lazygit`) takes its key from the nav's own; the
        // nav runs it ([`NavKeys::with_actions`]).
        let (yours, builtin): (BTreeMap<_, _>, BTreeMap<_, _>) = config
            .nav
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .partition(|(_, v)| tde_core::custom_actions::binds::names_action(v));
        keys.map
            .configure(&builtin, &config.prefix, NavAction::from_name)?;
        let none: BTreeMap<String, String> =
            yours.into_keys().map(|k| (k, "none".to_owned())).collect();
        keys.map
            .configure(&none, &config.prefix, NavAction::from_name)?;
        Ok(keys)
    }

    /// The action on `key`.
    pub fn action(&self, key: Key) -> Option<NavAction> {
        self.map.action(key)
    }

    /// These keys run your actions ([`crate::custom::bindings`], scope nav). They
    /// come before the nav's own keys and chords.
    #[must_use]
    pub fn with_actions(mut self, action_keys: Vec<(Key, String)>) -> Self {
        self.action_keys = action_keys;
        self
    }

    /// The action of yours `key` runs, if any.
    pub fn action_key(&self, key: Key) -> Option<&str> {
        self.action_keys
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, n)| n.as_str())
    }

    /// The keys that run your actions, in order.
    pub fn action_keys(&self) -> &[(Key, String)] {
        &self.action_keys
    }

    /// What the nav does on `key` by itself, said for an error: its action, or the
    /// chord it starts. `None` when the key is free.
    pub fn taken(&self, key: Key) -> Option<String> {
        if let Some(a) = self.action(key) {
            return Some(format!("the nav's {}", a.name()));
        }
        self.chords
            .iter()
            .find(|(f, _, _)| *f == key)
            .map(|(f, s, a)| format!("the start of the nav's {f}{s} ({})", a.name()))
    }

    /// The action a key starts when a second key follows, if `key` is not bound
    /// alone: the keys held back for a chord.
    fn starts_chord(&self, key: Key) -> bool {
        self.action(key).is_none() && self.chords.iter().any(|(first, _, _)| *first == key)
    }

    /// The action of `first` then `second`.
    fn chord(&self, first: Key, second: Key) -> Option<NavAction> {
        self.chords
            .iter()
            .find(|(f, s, _)| *f == first && *s == second)
            .map(|(_, _, a)| *a)
    }

    /// The keys of `action`, as `tde keys` writes them: a chord is its two keys with
    /// a space, `] a`.
    pub fn keys_for(&self, action: NavAction) -> Vec<String> {
        let single = self.map.keys_for(action);
        let chords = self
            .chords
            .iter()
            .filter(|(f, _, a)| *a == action && self.action(*f).is_none())
            .map(|(f, s, _)| format!("{f} {s}"));
        single.into_iter().chain(chords).collect()
    }

    /// The first key of `action`, for a hint: a chord is written close, `]a`.
    pub fn hint(&self, action: NavAction) -> Option<String> {
        self.map.hint(action).or_else(|| {
            self.chords
                .iter()
                .find(|(f, _, a)| *a == action && self.action(*f).is_none())
                .map(|(f, s, _)| format!("{f}{s}"))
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
        /// What it answers, when the agent was blocked as `r` was pressed: the reply
        /// goes out only while a fresh read still says the same.
        guard: Option<Box<Guard>>,
        /// The agent.
        agent: ItemId,
        /// Its program, for the prompt.
        program: String,
        /// Its session's name, for the prompt: `reply web/claude ›`.
        session: String,
        /// Where it goes.
        target: Target,
        /// What has been typed.
        text: String,
    },
    /// `R`: a new name for the row, put where the name lives on `⏎`.
    Rename {
        /// What is renamed, and where to.
        target: Target,
        /// What kind of thing it is.
        of: Renaming,
        /// What has been typed: the name it has now, to begin with.
        text: String,
    },
}

/// What a rename renames: where the row's name lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Renaming {
    /// A multiplexer session (`rename-session`, `rex session rename`).
    Session,
    /// A pane's own name: a Rex block's label; on tmux, its window's name.
    Pane {
        /// Where the name lives: [`PaneName::Window`] on tmux, which names no
        /// pane, so every pane in the window shares it.
        lives: PaneName,
    },
    /// An agent's session, in the agent itself: Claude Code's `/rename`, typed
    /// into its pane only while it is idle at its prompt.
    Agent {
        /// The agent.
        agent: ItemId,
        /// Its program, for the prompt.
        program: String,
        /// Its session's name, for the prompt: `rename claude in web › `.
        session: String,
    },
}

/// Where a pane row's name lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneName {
    /// A tmux window, shared by this many panes.
    Window(usize),
    /// A Rex block's label.
    Block,
    /// A multiplexer tde knows no more of: called a pane.
    Pane,
}

impl Renaming {
    /// What the prompt and the status line call it.
    pub fn noun(&self) -> &str {
        match self {
            Self::Session => "session",
            Self::Pane {
                lives: PaneName::Window(_),
            } => "window",
            Self::Pane {
                lives: PaneName::Block,
            } => "block",
            Self::Pane {
                lives: PaneName::Pane,
            } => "pane",
            Self::Agent { program, .. } => program,
        }
    }
}

/// Why `name` cannot be typed as `/rename <name>` into Claude Code's prompt, or
/// `None`. A control character would be a key (Enter, Escape); a trailing `\`
/// makes the Enter after it a new line; `@` opens the prompt's file picker.
pub fn agent_name_refused(name: &str) -> Option<&'static str> {
    if name.chars().any(char::is_control) {
        Some("a name is one line, with no control characters")
    } else if name.ends_with('\\') {
        Some("a name cannot end in \\: the agent reads it as a new line")
    } else if name.contains('@') {
        Some("no @ in an agent's name: it opens the file picker")
    } else {
        None
    }
}

/// What the loop carries out for the nav.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavRequest {
    /// Close these panes and sessions, in order. The nav has asked already.
    Close(Vec<Closing>),
    /// Switch the client to a pane or session, through the portal's jump path.
    Jump(Target),
    /// Switch to a pane like [`NavRequest::Jump`], after remembering where the user
    /// was, for `tde nav --back`. The float closes first.
    Go(Target),
    /// Open the preview float, or close it.
    Peek,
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
    /// `:run <name>`: one of the user's actions on the cursor's row
    /// ([`NavSource::run_action`]).
    Run {
        /// The action.
        name: String,
        /// The row it runs on.
        target: Target,
    },
    /// `!`: the suggested action, on its own row ([`NavSource::run_suggested`]).
    Suggested(Suggestion),
    /// Rename `target` to `name`, where its name lives. An agent's is sent as
    /// `/rename <name>` only once a fresh read finds it idle at its prompt
    /// ([`NavSource::state_of`]). The row shows the new name when the next
    /// snapshot reads it back: tde keeps no name of its own.
    Rename {
        /// The session, pane or agent's pane.
        target: Target,
        /// What it is.
        of: Renaming,
        /// The new name.
        name: String,
    },
}

/// A pane or a session to close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    /// The pane or session.
    pub target: Target,
    /// A whole session (`kill-session`), else one pane.
    pub session: bool,
    /// A session that holds tde's own panes (this nav, a layout's sidebar), which
    /// close with it: always asked about. Judged from the row when the close is
    /// made, not from `target`, which may name the session by the multiplexer's id.
    pub ours: bool,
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

/// The preview float as the nav knows it.
#[derive(Debug, Clone, Default)]
struct PeekState {
    /// Open: the loop opened it.
    open: bool,
    /// Drawn by the nav itself, beside or over its rows; else by the multiplexer.
    inline: bool,
    /// The row it shows, when the nav draws it itself.
    shown: Option<crate::peek::Spot>,
    /// That row's pane's screen, as read.
    screen: Option<Vec<crate::renderer::Styled>>,
    /// A note instead of the screen.
    note: Option<String>,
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
    /// Which time the cursor's key shows that the cursor is on, from 0: a row
    /// shows more than once when its session is in two groups ([`nth`]).
    cursor_nth: usize,
    scroll: usize,
    input: Option<Input>,
    filter: String,
    overlay: Option<Overlay>,
    /// A close waiting for `y`: the question, and what it closes. Drawn from here,
    /// not the status line, so nothing the loop says hides it.
    confirm: Option<(String, NavRequest)>,
    status: Option<String>,
    /// Whether [`Nav::status`] is a refusal (a rename that did not happen), drawn
    /// in the attention tone rather than dim. Cleared with the status by a key.
    warned: bool,
    /// Where an open rename line's name goes (`tmux window · shared by 2 panes`),
    /// drawn over the line for as long as it is open.
    goes: String,
    keys: NavKeys,
    /// The preview float: whether it is open, and what the nav draws of it itself.
    peek: PeekState,
    /// What each agent linked to its conversation last said ([`crate::talk`]): the
    /// float's header shows it in place of the pane's last lines.
    said: HashMap<ItemId, crate::talk::Said>,
    /// The choices read for each (agent, message), the one waiting for its second
    /// press, and the quiet spell after a send ([`crate::card`]).
    answers: Answers,
    /// The agents whose screen could not be read for what they ask now: unknown,
    /// never "no menu", so neither a digit nor a reply.
    unread: HashSet<ItemId>,
    reach: Reach,
    loading: bool,
    /// Why the first snapshot could not be read: no rows ever arrived. The next
    /// read that answers clears it.
    failed: Option<String>,
    /// The spinner's frame for what is loading: the first snapshot, a host still
    /// loading. Turned by the loop ([`Nav::set_spin`]).
    spin: &'static str,
    /// The rows on screen and what a click on each hits: `(y, x0, x1, hit)`.
    hits: Vec<(usize, usize, usize, Hit)>,
    /// How many body rows the last frame had, for paging and scrolling.
    rows: usize,
    /// The attention cycle's walk ([`crate::cycle`]).
    cycle: Cycle,
    /// In the condensed nav, the agent `]a` last landed on and its block: the row
    /// is the block's, and its lead may be another agent, so the next step starts
    /// from this one while the cursor is still on that block.
    landed: Option<(ItemId, ItemId)>,
    /// The first key of a chord, held until the next key.
    held: Option<Key>,
    /// The agents answered from here, and what they were blocked on: not waiting on
    /// you again until they ask something else.
    answered: HashMap<ItemId, (Option<String>, Option<i64>)>,
    /// The `:` line being typed, with its place in the history and completion.
    cmd: crate::cmdline::LineEdit,
    /// The command line's history, shared with the portal and `tde cmd`.
    cmd_history: crate::cmdline::History,
    /// Your actions, for `:run`'s completion.
    action_names: Vec<(String, String)>,
    /// The status line drawn above the footer (`nav.status_line`), once read.
    bar: Option<crate::status_bar::Bar>,
}

impl Nav {
    /// The glyph of host `h`'s operating system, as its host item reports it.
    fn host_os_glyph(&self, g: Glyphs, h: &HostId) -> Option<&'static str> {
        match &self.data.graph.get(&ItemId::host(h))?.detail {
            tde_core::Detail::Host {
                os: Some(os),
                distro,
                ..
            } => g.os(os, distro.as_deref()),
            _ => None,
        }
    }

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
            confirm: None,
            model: Model::default(),
            now,
            focus: None,
            dense: false,
            phone: false,
            folds: HashMap::new(),
            cursor: None,
            cursor_nth: 0,
            scroll: 0,
            input: None,
            filter: String::new(),
            overlay: None,
            status: None,
            warned: false,
            goes: String::new(),
            keys: NavKeys::default(),
            peek: PeekState::default(),
            said: HashMap::new(),
            answers: Answers::default(),
            unread: HashSet::new(),
            reach: Reach::default(),
            loading: true,
            failed: None,
            spin: "⋯",
            hits: Vec::new(),
            rows: 0,
            cycle: Cycle::default(),
            landed: None,
            held: None,
            answered: HashMap::new(),
            cmd: crate::cmdline::LineEdit::new(),
            cmd_history: crate::cmdline::History::default(),
            action_names: Vec::new(),
            bar: None,
        }
    }

    /// The status line to draw above the footer, or none.
    pub fn set_bar(&mut self, bar: Option<crate::status_bar::Bar>) {
        self.bar = bar;
    }

    /// The status line drawn above the footer, if any.
    pub const fn bar(&self) -> Option<&crate::status_bar::Bar> {
        self.bar.as_ref()
    }

    /// Your actions' names and commands, for `:run`'s completion.
    #[must_use]
    pub fn with_actions(mut self, actions: Vec<(String, String)>) -> Self {
        self.action_names = actions;
        self
    }

    /// Keep the command line's history in this file, shared with the portal and
    /// `tde cmd`.
    #[must_use]
    pub fn with_cmd_history(mut self, history: crate::cmdline::History) -> Self {
        self.cmd_history = history;
        self
    }

    /// What `:` completes against: the nav's verbs and lenses.
    pub fn cmd_ctx(&self) -> crate::cmdline::Ctx {
        let mut ctx = crate::cmdline::Ctx::new(crate::cmdline::Surface::Nav, self.now);
        ctx.lenses = self
            .lenses
            .all()
            .iter()
            .map(|l| (l.name.clone(), format!("by {}", lens_label(l))))
            .collect();
        ctx.actions = self.action_names.clone();
        ctx
    }

    /// The `:` line, while it is open.
    pub fn cmd_line(&self) -> Option<&crate::cmdline::LineEdit> {
        matches!(self.input, Some(Input::Command(_))).then_some(&self.cmd)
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

    /// What the multiplexer can type: without keys, digits say "answer in the pane";
    /// without a reply, `r` says it is not supported.
    #[must_use]
    pub const fn with_reach(mut self, reach: Reach) -> Self {
        self.reach = reach;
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
        self.said = crate::talk::said(&data.runs, &data.talks, &data.sessions);
        self.data = data;
        self.loading = false;
        self.failed = None;
        self.rebuild();
        self.forget_answered();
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

    /// The lenses the picker lists: every lens but those laid out as cards. A cards
    /// lens (the built-in `work-item`) is the dashboard's; in the nav's rows it reads
    /// like a copy of the lens it groups like. `--lens` and `:lens` still name it.
    pub fn lenses(&self) -> Vec<&Lens> {
        self.lenses
            .all()
            .iter()
            .filter(|l| l.layout != Layout::Cards)
            .collect()
    }

    /// Whether the picker's lens at `i` came from the config, not the built-ins.
    pub fn from_config(&self, i: usize) -> bool {
        let builtins = Lens::builtins();
        self.lenses()
            .get(i)
            .is_some_and(|l| !builtins.iter().any(|b| b == *l))
    }

    /// Show `name`.
    pub fn set_lens(&mut self, name: &str) -> Result<(), String> {
        let lens = find_lens(&self.lenses, name)?.name.clone();
        self.lens = lens;
        self.rebuild();
        self.scroll = 0;
        Ok(())
    }

    /// What this nav shares with the navs in other sessions (`nav.share`): its
    /// lens, folds, applied filter and the row the cursor is on.
    pub fn shared(&self) -> NavShared {
        NavShared {
            lens: self.lens.clone(),
            folds: self.folds.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            filter: self.filter.clone(),
            cursor: self.cursor.clone().map(|c| match c {
                LineKey::Block(block) => SharedRow::Block { block },
                LineKey::Agent(block, agent) => SharedRow::Agent { block, agent },
                LineKey::Pane(block, pane) => SharedRow::Pane { block, pane },
                LineKey::Group(group) => SharedRow::Group { group },
            }),
        }
    }

    /// Show what another nav shares. A lens this nav does not have is ignored, a
    /// filter being typed here is kept, and a cursor on a row this nav does not
    /// show goes to the nearest one, as when a row goes away.
    pub fn apply_shared(&mut self, s: &NavShared) {
        if s.lens != self.lens && self.lenses.get(&s.lens).is_some() {
            self.lens.clone_from(&s.lens);
            self.rebuild();
            self.scroll = 0;
        }
        self.folds = s.folds.iter().map(|(k, v)| (k.clone(), *v)).collect();
        if !matches!(self.input, Some(Input::Filter(_))) {
            self.filter.clone_from(&s.filter);
        }
        self.cursor = s.cursor.clone().map(|c| match c {
            SharedRow::Block { block } => LineKey::Block(block),
            SharedRow::Agent { block, agent } => LineKey::Agent(block, agent),
            SharedRow::Pane { block, pane } => LineKey::Pane(block, pane),
            SharedRow::Group { group } => LineKey::Group(group),
        });
        // Before the first snapshot there are no rows to settle on: that one keeps
        // the cursor if its row is there.
        if !self.loading {
            self.settle();
        }
    }

    /// Whether the nav is condensed.
    pub const fn dense(&self) -> bool {
        self.dense
    }

    /// Whether the phone's layout is on.
    pub const fn phone(&self) -> bool {
        self.phone
    }

    /// Whether the first snapshot is still being read: no snapshot has arrived
    /// and none has failed.
    pub const fn loading(&self) -> bool {
        self.loading
    }

    /// A snapshot read failed. Before any arrived, the nav stops loading and says
    /// why in its body until one does; after, the rows it has stay.
    pub fn set_failed(&mut self, why: String) {
        if self.loading || self.failed.is_some() {
            self.loading = false;
            self.failed = Some(why);
        }
    }

    /// Why the nav has no rows: its first snapshot failed, and none has come since.
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Whether something turns: the first snapshot is read, a host's header says it
    /// is still loading, or an agent works or asks ([`Nav::animating`]).
    pub fn spinning(&self) -> bool {
        self.loading
            || self
                .data
                .graph
                .items()
                .any(|i| i.kind() == EntityKind::Host && HostStatus::of(i) == HostStatus::Loading)
            || self.animating()
    }

    /// Whether a state glyph moves: a working agent's spinner, or the pulse of one
    /// that asks (alone or rolled up under a collapsed row). A cache and a leftover
    /// draw still. When none does, the nav needs no timer.
    fn animating(&self) -> bool {
        self.blocks().into_iter().any(|b| {
            !b.cached()
                && (b.rolled_state() == Some(State::Blocked)
                    || b.agents.iter().any(|a| {
                        !a.gone && matches!(a.state, Some(State::Working | State::Blocked))
                    }))
        })
    }

    /// The spinner's frame to draw what is loading with
    /// ([`crate::section::spinner`]).
    pub const fn set_spin(&mut self, frame: &'static str) {
        self.spin = frame;
    }

    /// The spinner's frame drawn now.
    pub const fn spin(&self) -> &'static str {
        self.spin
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

    /// Whether the status line is a refusal: nothing was done, and why.
    pub const fn warned(&self) -> bool {
        self.warned && self.status.is_some()
    }

    /// Where the open rename line's name goes, or `None` with no rename line open.
    pub fn renaming_to(&self) -> Option<&str> {
        matches!(self.input, Some(Input::Rename { .. })).then_some(self.goes.as_str())
    }

    /// Say `why` nothing was done, in the attention tone.
    fn refuse(&mut self, why: String) {
        self.status = Some(why);
        self.warned = true;
    }

    /// The keys.
    pub const fn keys(&self) -> &NavKeys {
        &self.keys
    }

    /// The cursor's place among every row it can rest on, from 0, by the copy it
    /// is on: for tests of stepping.
    #[cfg(test)]
    pub(crate) fn cursor_place_any(&self) -> usize {
        let keys = self.keys_in_order();
        self.cursor
            .as_ref()
            .and_then(|c| nth(&keys, c, self.cursor_nth))
            .unwrap_or(0)
    }

    /// Which copy of its row the cursor is on, from 0 ([`nth`]).
    pub const fn cursor_nth(&self) -> usize {
        self.cursor_nth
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
    pub fn armed(&self) -> Option<(&ItemId, char)> {
        self.answers.armed()
    }

    /// The pane that has focus.
    pub const fn focus(&self) -> Option<&ItemId> {
        self.focus.as_ref()
    }

    /// Whether `agent`'s conversation has not been looked up yet: it runs, and the
    /// last snapshot read no store for it. Its row waits; its pane is not read.
    pub fn talk_pending(&self, agent: &ItemId) -> bool {
        self.data.runs.contains_key(agent)
            && !self.data.talked.contains(agent)
            && !self.said.contains_key(agent)
    }

    /// The agent under the cursor, whose conversation the float's header reads: an
    /// agent row, or a block's lead in condensed form or on a folded block.
    pub fn last_agent(&self) -> Option<ItemId> {
        self.agent_at_cursor().map(|(_, a)| a.id.clone())
    }

    /// What `agent` last said in its conversation, when it is linked to one: then
    /// the float's header shows it, not the pane's last lines.
    pub fn said(&self, agent: &ItemId) -> Option<&crate::talk::Said> {
        self.said.get(agent)
    }

    /// What the float shows for the cursor's row: an agent's pane, a pane, or a
    /// session's active pane, with its header. `None` on a root header, on a row
    /// with no pane, and on a host that is down or still loading (no live screen).
    pub fn peek_spot(&self) -> Option<crate::peek::Spot> {
        use crate::peek::{Answer, Head, Spot};
        let c = self.cursor.as_ref()?;
        let block = self.block(c.block())?;
        if block.cached() {
            return None;
        }
        if let LineKey::Pane(_, p) = c {
            let info = block.panes.iter().find(|x| &x.id == p)?;
            let command = pane_words(info, self.data.shells.get(p));
            return Some(Spot {
                pane: p.clone(),
                head: Head {
                    kind: EntityKind::Pane,
                    name: format!("{}/{command}", block.name),
                    program: None,
                    state: None,
                    age: String::new(),
                    answer: Answer::Screen,
                },
            });
        }
        if let Some((_, a)) = self.agent_at_cursor() {
            let answer = match self.said(&a.id) {
                // Blocked: the question it waits on, as its card asks it, on one line;
                // the pane's last line when its message names none.
                _ if a.state == Some(State::Blocked) => Answer::Asks(
                    crate::card::says_what(a.message.as_deref()).then(|| self.card_of(a).question),
                ),
                Some(crate::talk::Said::Text(t)) => Answer::Said(t.clone()),
                Some(crate::talk::Said::Nothing) => Answer::Nothing,
                // Its conversation is still to be read: wait for it, never a scrape.
                None if self.talk_pending(&a.id) => Answer::Pending,
                None => Answer::Screen,
            };
            return Some(Spot {
                pane: a.pane.clone()?,
                head: Head {
                    kind: EntityKind::Agent,
                    name: format!("{}/{}", block.name, a.label()),
                    program: Some(a.program.clone()),
                    state: a.state,
                    age: age_of(self.now, a.changed_at),
                    answer,
                },
            });
        }
        // A session's row: its active pane, which is what a session's capture reads.
        block.session.then(|| Spot {
            pane: block.id.clone(),
            head: Head {
                kind: EntityKind::Session,
                name: block.name.clone(),
                program: None,
                state: block.shown_state(),
                age: age_of(self.now, block.changed_at),
                answer: Answer::Screen,
            },
        })
    }

    /// Whether `id` (a pane, or a session for its active pane) is still a live row
    /// of the model: the float keeps reading it only while it is.
    pub fn shows(&self, id: &ItemId) -> bool {
        let mut found = false;
        visit(&self.model.groups, &mut |b| {
            if !b.cached()
                && (b.id == *id
                    || b.all_panes.contains(id)
                    || b.agents.iter().any(|a| a.pane.as_ref() == Some(id)))
            {
                found = true;
            }
        });
        found
    }

    /// Whether the preview float is open.
    pub const fn peek_open(&self) -> bool {
        self.peek.open
    }

    /// The float opened or closed: the loop says, once it has opened or closed it.
    pub fn set_peek_open(&mut self, open: bool) {
        self.peek.open = open;
        if !open {
            self.peek.shown = None;
            self.peek.screen = None;
            self.peek.note = None;
        }
    }

    /// What the nav draws of the float itself ([`crate::peek::PeekMode::Inline`]):
    /// the row told last, the pane's screen as read, and a note instead of it.
    pub fn set_peek_view(
        &mut self,
        shown: Option<crate::peek::Spot>,
        screen: Option<Vec<crate::renderer::Styled>>,
        note: Option<String>,
    ) {
        self.peek.shown = shown;
        self.peek.screen = screen;
        self.peek.note = note;
    }

    /// The nav draws the float itself ([`crate::peek::PeekMode::Inline`]).
    pub const fn set_peek_inline(&mut self, inline: bool) {
        self.peek.inline = inline;
    }

    /// The float the nav draws itself, while it is open.
    pub fn peek_view(&self) -> Option<crate::nav_view::PeekView<'_>> {
        (self.peek.open && self.peek.inline).then_some(crate::nav_view::PeekView {
            spot: self.peek.shown.as_ref(),
            screen: self.peek.screen.as_deref(),
            note: self.peek.note.as_deref(),
            // On the phone only, where the rows it counts are hidden.
            place: self.phone.then(|| self.cursor_place()).flatten(),
            footer: None,
        })
    }

    /// Where the cursor is among the rows the float can show (an agent, a pane, a
    /// session, a block standing for its one agent): `(3, 12)` for the third of
    /// twelve. Host and project headers are not counted. `None` off such a row.
    pub fn cursor_place(&self) -> Option<(usize, usize)> {
        let keys: Vec<LineKey> = self
            .keys_in_order()
            .into_iter()
            .filter(|k| self.previewable(k))
            .collect();
        let at = nth(&keys, self.cursor.as_ref()?, self.cursor_nth)?;
        Some((at + 1, keys.len()))
    }

    /// Whether the float has something to show for `k`, as [`Self::peek_spot`]
    /// would find it there.
    fn previewable(&self, k: &LineKey) -> bool {
        match k {
            LineKey::Agent(..) | LineKey::Pane(..) => true,
            LineKey::Block(b) => self.block(b).is_some_and(|b| {
                b.session
                    || ((self.dense || !self.open(b) || b.agents.len() == 1) && b.lead().is_some())
            }),
            LineKey::Group(_) => false,
        }
    }

    /// The fold id of a root group: its header under this lens, so each lens keeps
    /// its own folds. A group with no header (no label) has none: it cannot fold.
    pub fn group_id(&self, group: &Group) -> Option<ItemId> {
        if group.label.is_empty() {
            return None;
        }
        let key = match &group.key {
            SectionKey::Item(id) => id.as_str().to_owned(),
            SectionKey::Host(h) => format!("host/{h}"),
            SectionKey::Status(a) => format!("status/{}", a.label()),
            SectionKey::Group(name) => format!("group/{name}"),
            SectionKey::Gone(label) => format!("gone/{label}"),
            SectionKey::Ungrouped => format!("none/{}", group.label),
        };
        Some(ItemId::new(format!("group:{}/{key}", self.lens)))
    }

    /// Whether a root group is unfolded: unless the user folded it. While a filter
    /// is typed every group is open, so a match is never hidden in a folded one.
    pub fn group_open(&self, group: &Group) -> bool {
        !self.filter().is_empty()
            || self
                .group_id(group)
                .is_none_or(|id| self.folds.get(&id).copied().unwrap_or(true))
    }

    /// The root group a block is in.
    fn root_of(&self, block: &ItemId) -> Option<&Group> {
        fn has(g: &Group, id: &ItemId) -> bool {
            g.blocks.iter().any(|b| &b.id == id) || g.groups.iter().any(|c| has(c, id))
        }
        self.model.groups.iter().find(|g| has(g, block))
    }

    /// Every block in the root groups that are unfolded.
    fn visit_open<'a>(&'a self, f: &mut impl FnMut(&'a Block)) {
        for g in self.model.groups.iter().filter(|g| self.group_open(g)) {
            visit(std::slice::from_ref(g), f);
        }
    }

    /// Whether `block` is unfolded: by the user, else when it has live agents.
    pub fn open(&self, block: &Block) -> bool {
        self.folds
            .get(&block.id)
            .copied()
            .unwrap_or((!block.agents.is_empty() || block.spawned) && !block.cached())
    }

    /// `blocks` without those a folded block of their spawn chain hides: what
    /// follows a folded block, deeper than it. While a filter is typed nothing is
    /// hidden, as no group is.
    fn unfolded<'b>(&self, blocks: impl IntoIterator<Item = &'b Block>) -> Vec<&'b Block> {
        let filtering = !self.filter().is_empty();
        let mut under: Option<usize> = None;
        let mut out = Vec::new();
        for b in blocks {
            if under.is_some_and(|d| b.depth > d) {
                continue;
            }
            under = (!filtering && b.spawned && !self.open(b)).then_some(b.depth);
            out.push(b);
        }
        out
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

    /// The rows the cursor can rest on, in order: each root group's header, and the
    /// rows under it unless it is folded.
    fn keys_in_order(&self) -> Vec<LineKey> {
        let needle = self.filter().to_lowercase();
        let mut shown: Vec<&Block> = Vec::new();
        let mut out = Vec::new();
        for g in &self.model.groups {
            // The header shows as `layout` draws it.
            let header = has_match(g, &needle) || (needle.is_empty() && g.host_status.is_some());
            if let Some(gid) = self.group_id(g).filter(|_| header) {
                out.push(LineKey::Group(gid));
            }
            if !self.group_open(g) {
                continue;
            }
            visit(std::slice::from_ref(g), &mut |b| {
                if b.matches(&needle) {
                    shown.push(b);
                }
            });
            let shown = self.unfolded(std::mem::take(&mut shown));
            self.block_keys(shown, &mut out);
        }
        out
    }

    fn block_keys(&self, blocks: Vec<&Block>, out: &mut Vec<LineKey>) {
        for b in blocks {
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
    }

    /// The cursor's row, kept on its key when it still shows, else the first row
    /// that is not a group's header.
    fn settle(&mut self) {
        let keys = self.keys_in_order();
        let ok = self.cursor.as_ref().is_some_and(|c| keys.contains(c));
        if !ok {
            self.cursor_nth = 0;
            // A row that went away: its block's head, else the first row.
            let block = self
                .cursor
                .as_ref()
                .map(|c| LineKey::Block(c.block().clone()));
            self.cursor = block.filter(|b| keys.contains(b)).or_else(|| {
                keys.iter()
                    .find(|k| !matches!(k, LineKey::Group(_)))
                    .or_else(|| keys.first())
                    .cloned()
            });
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
            .and_then(|c| nth(&keys, c, self.cursor_nth))
            .unwrap_or(0);
        let last = keys.len() - 1;
        let to = at.saturating_add_signed(by).min(last);
        self.cursor = Some(keys[to].clone());
        // By position, never by key alone: from the second copy of a row, the
        // next row is the one after that copy.
        self.cursor_nth = keys[..to].iter().filter(|k| **k == keys[to]).count();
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
                    Some((b, self.row_agent(b)?))
                } else {
                    None
                }
            }
            LineKey::Pane(..) | LineKey::Group(_) => None,
        }
    }

    /// The agent a block's own row stands for: the one `]a` last landed on there
    /// (the condensed nav puts the cursor on the block), else the block's lead. An
    /// answer and the next `]a` both go from it, so they agree with what the status
    /// line said.
    fn row_agent<'b>(&self, block: &'b Block) -> Option<&'b Agent> {
        self.landed
            .as_ref()
            .filter(|(lb, _)| *lb == block.id)
            .and_then(|(_, a)| block.agents.iter().find(|x| x.id == *a))
            .or_else(|| block.lead())
    }

    /// What `x` closes: the pane of the agent or pane row under the cursor, or the
    /// session of a session's head. An agent's pane that is its session's only one
    /// closes the session with it, so that is what it says. Nothing on a host that
    /// is down or not this one, and nothing for a group header.
    fn close_target(&self) -> Result<Vec<Closing>, String> {
        let c = self.cursor.as_ref().ok_or("nothing under the cursor")?;
        if let LineKey::Group(_) = c {
            return Err("x closes a session or a pane, not a group".to_owned());
        }
        let block = self.block(c.block()).ok_or("nothing under the cursor")?;
        if block.cached() {
            return Err(format!("{} is not reachable: nothing closed", block.host));
        }
        if block.host_status != crate::entry::HostStatus::Local {
            return Err(format!(
                "{} is another host: x closes only here",
                block.host
            ));
        }
        let session = || self.session_closing(block);
        let pane = |id: &ItemId, name: String| Closing {
            target: Target {
                id: id.clone(),
                name,
                path: block.path.clone(),
            },
            session: false,
            ours: false,
        };
        // tmux closes a session with its last pane, tde's own counted: the nav in
        // it keeps it open, so a pane next to the nav is closed alone.
        let only = |id: &ItemId| {
            block.session
                && block.all_panes.as_slice() == std::slice::from_ref(id)
                && self.panes_in(&block.id) == 1
        };
        match c {
            LineKey::Agent(_, a) => {
                let agent = block
                    .agents
                    .iter()
                    .find(|x| &x.id == a)
                    .ok_or("no such agent")?;
                let p = agent.pane.as_ref().ok_or("its pane is not known")?;
                if only(p) {
                    return Ok(vec![session()]);
                }
                Ok(vec![pane(
                    p,
                    format!("{} in {}", agent.label(), block.name),
                )])
            }
            LineKey::Pane(_, p) => {
                if only(p) {
                    return Ok(vec![session()]);
                }
                let what = block
                    .panes
                    .iter()
                    .find(|x| &x.id == p)
                    .and_then(|x| x.agent.clone().or_else(|| x.command.clone()))
                    .unwrap_or_else(|| "a pane".to_owned());
                Ok(vec![pane(p, format!("{what} in {}", block.name))])
            }
            LineKey::Block(_) if block.session => Ok(vec![session()]),
            _ => Err(format!("{} is not a session or a pane", block.name)),
        }
    }

    /// What `:prune` closes: every leftover of a removed worktree. A session whose
    /// every pane is gone goes whole; in any other, its gone panes. A host that is
    /// down shows only its cache: nothing there is closed.
    fn prune_targets(&self) -> Result<Vec<Closing>, String> {
        let mut out: Vec<Closing> = Vec::new();
        visit(&self.model.groups, &mut |b| {
            if b.cached() || b.host_status != crate::entry::HostStatus::Local {
                return;
            }
            if b.gone && b.session {
                out.push(self.session_closing(b));
                return;
            }
            let gone = b
                .agents
                .iter()
                .filter(|a| a.gone)
                .filter_map(|a| {
                    a.pane
                        .clone()
                        .map(|p| (p, format!("{} in {}", a.label(), b.name)))
                })
                .chain(b.panes.iter().filter(|p| p.gone).map(|p| {
                    let what = p
                        .agent
                        .clone()
                        .or_else(|| p.command.clone())
                        .unwrap_or_else(|| "a pane".to_owned());
                    (p.id.clone(), format!("{what} in {}", b.name))
                }));
            for (id, name) in gone {
                out.push(Closing {
                    target: Target {
                        id,
                        name,
                        path: b.path.clone(),
                    },
                    session: false,
                    ours: false,
                });
            }
        });
        let mut seen = HashSet::new();
        out.retain(|c| seen.insert(c.target.id.clone()));
        if out.is_empty() {
            return Err("nothing to prune: no worktree gone".to_owned());
        }
        Ok(out)
    }

    /// Close `what`: asked first when `ask`, and always for a session that holds
    /// tde's own panes (this nav, a layout's sidebar), which close with it.
    fn close(&mut self, what: Result<Vec<Closing>, String>, ask: bool) -> NavOutcome {
        let what = match what {
            Ok(w) => w,
            Err(why) => {
                self.status = Some(why);
                return NavOutcome::Continue;
            }
        };
        let ours = what.iter().any(|c| c.ours);
        if !ask && !ours {
            return NavOutcome::Run(NavRequest::Close(what));
        }
        let with = if ours { " + tde's panes" } else { "" };
        let question = format!("close {}{with}?", what_closes(&what));
        self.confirm = Some((question, NavRequest::Close(what)));
        NavOutcome::Continue
    }

    /// The question of a close waiting for `y`, without its `y/n`.
    pub fn confirm(&self) -> Option<&str> {
        self.confirm.as_ref().map(|(q, _)| q.as_str())
    }

    /// Closing the session of `b`, by the multiplexer's own id for it when it has
    /// one (tmux's `$N`), taken now: the session the question names is the one that
    /// closes, even if another takes its name before `y`.
    fn session_closing(&self, b: &Block) -> Closing {
        let id = match self.data.graph.get(&b.id).map(|i| &i.detail) {
            Some(tde_core::Detail::Session {
                key: Some(key),
                mux,
                ..
            }) => ItemId::on_host(
                tde_core::EntityKind::Session,
                &b.host,
                &format!("{mux}/{key}"),
            ),
            _ => b.id.clone(),
        };
        Closing {
            target: Target {
                id,
                name: b.name.clone(),
                path: b.path.clone(),
            },
            session: true,
            ours: self.holds_chrome(&b.id),
        }
    }

    /// How many panes the session `id` has, tde's own included.
    fn panes_in(&self, id: &ItemId) -> usize {
        let g = &self.data.graph;
        g.children(id)
            .into_iter()
            .map(|c| match c.kind() {
                tde_core::EntityKind::Pane => 1,
                tde_core::EntityKind::Window => g
                    .children(&c.id)
                    .into_iter()
                    .filter(|p| p.kind() == tde_core::EntityKind::Pane)
                    .count(),
                _ => 0,
            })
            .sum()
    }

    /// Whether the session `id` holds one of tde's own panes.
    fn holds_chrome(&self, id: &ItemId) -> bool {
        let g = &self.data.graph;
        g.children(id)
            .into_iter()
            .any(|c| c.is_chrome() || g.children(&c.id).into_iter().any(Item::is_chrome))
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
                    format!("{} in {}", a.label(), block.name),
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
        self.warned = false;
        let held = self.held.take();
        // C-c closes from anywhere: a line being typed is dropped, nothing is sent.
        if key == Key::Ctrl('c') {
            return NavOutcome::Quit;
        }
        // A close waits for its answer: `y` closes, any other key keeps.
        if let Some((_, req)) = self.confirm.take() {
            if matches!(key, Key::Char('y' | 'Y')) {
                return NavOutcome::Run(req);
            }
            self.status = Some("nothing closed".to_owned());
            return NavOutcome::Continue;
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
            if self.answers.disarm() {
                self.status = Some("cancelled: nothing sent".to_owned());
                return NavOutcome::Continue;
            }
            if self.peek.open {
                return NavOutcome::Run(NavRequest::Peek);
            }
            if !self.filter.is_empty() {
                self.filter.clear();
                self.settle();
            }
            return NavOutcome::Continue;
        }
        self.answers.disarm();
        if let Some(first) = held
            && let Some(action) = self.keys.chord(first, key)
        {
            return self.act(action);
        }
        if let Some(name) = self.keys.action_key(key).map(str::to_owned) {
            return self.run_named(&name);
        }
        if self.keys.starts_chord(key) {
            self.held = Some(key);
            return NavOutcome::Continue;
        }
        let Some(action) = self.keys.action(key) else {
            return NavOutcome::Continue;
        };
        self.act(action)
    }

    /// Run your action `name` on the cursor's row (`:run <name>`, or a key of
    /// yours), or say there is no row.
    fn run_named(&mut self, name: &str) -> NavOutcome {
        let target = self.jump_target().or_else(|| {
            self.focus.clone().map(|id| Target {
                name: id.to_string(),
                id,
                path: None,
            })
        });
        match target {
            Some(target) => NavOutcome::Run(NavRequest::Run {
                name: name.to_owned(),
                target,
            }),
            None => {
                self.status = Some(format!(":run {name}: no row to run it on"));
                NavOutcome::Continue
            }
        }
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
            NavAction::Fold | NavAction::Open | NavAction::Close
                if let Some(LineKey::Group(gid)) = self.cursor.clone() =>
            {
                let open = self.folds.get(&gid).copied().unwrap_or(true);
                let want = match action {
                    NavAction::Open => true,
                    NavAction::Close => false,
                    _ => !open,
                };
                self.folds.insert(gid, want);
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
                    .lenses()
                    .iter()
                    .position(|l| l.name == self.lens)
                    .unwrap_or(0);
                self.overlay = Some(Overlay::Lenses(at));
            }
            NavAction::Command => {
                self.cmd = crate::cmdline::LineEdit::new();
                self.input = Some(Input::Command(String::new()));
            }
            NavAction::Filter => self.input = Some(Input::Filter(self.filter.clone())),
            NavAction::Jump => {
                return match self.jump_target() {
                    Some(t) => NavOutcome::Run(NavRequest::Jump(t)),
                    None => NavOutcome::Continue,
                };
            }
            NavAction::Peek => return NavOutcome::Run(NavRequest::Peek),
            NavAction::Go => {
                return match self.jump_target() {
                    Some(t) => NavOutcome::Run(NavRequest::Go(t)),
                    None => NavOutcome::Continue,
                };
            }
            NavAction::Reply => self.reply(),
            NavAction::Rename => self.rename(),
            NavAction::Kill => return self.close(self.close_target(), true),
            NavAction::KillNow => return self.close(self.close_target(), false),
            NavAction::AttentionNext => {
                self.attention(Dir::Next);
            }
            NavAction::AttentionPrev => {
                self.attention(Dir::Prev);
            }
            NavAction::Suggested => match self.data.suggestions.first() {
                Some(s) => return NavOutcome::Run(NavRequest::Suggested(s.clone())),
                None => self.status = Some("nothing suggested".to_owned()),
            },
            NavAction::Help => self.overlay = Some(Overlay::Help),
            NavAction::Quit => return NavOutcome::Quit,
        }
        NavOutcome::Continue
    }

    /// The agents that need you, most urgent first, as (agent, block): blocked, error,
    /// then done and not seen; within a level by host, session and id, never
    /// by age, so the list does not reorder as time passes. A host that does not
    /// answer shows only its cache, which needs no one. An agent answered from here
    /// is not waiting until it asks something else.
    fn attention_walk(&self) -> Vec<(Attention, ItemId, ItemId)> {
        let mut found: Vec<(Attention, &HostId, &str, &ItemId, &ItemId)> = Vec::new();
        // Everything in the lens, whatever the filter hides: what needs you is not a
        // matter of what is typed in the filter (landing clears it).
        visit(&self.model.groups, &mut |b| {
            if b.cached() {
                return;
            }
            for a in &b.agents {
                let again = a.state == Some(State::Blocked)
                    && self
                        .answered
                        .get(&a.id)
                        .is_some_and(|(m, at)| m == &a.message && at == &a.changed_at);
                let walked = a.attention.needs_you() || a.attention.wants_a_look();
                if walked && !again && !found.iter().any(|f| f.3 == &a.id) {
                    found.push((a.attention, &b.host, &b.name, &a.id, &b.id));
                }
            }
        });
        found.sort();
        found
            .into_iter()
            .map(|f| (f.0, f.3.clone(), f.4.clone()))
            .collect()
    }

    /// The `]a` walk as (agent, block): what needs you, then what wants a look.
    fn attention_list(&self) -> Vec<(ItemId, ItemId)> {
        self.attention_walk()
            .into_iter()
            .map(|(_, a, b)| (a, b))
            .collect()
    }

    /// How many agents finished and were not seen: counted beside need you, never in
    /// it. A silent agent is not counted: tde has no evidence of a problem.
    pub fn wants_a_look(&self) -> usize {
        self.attention_walk()
            .iter()
            .filter(|(a, ..)| *a == Attention::DoneUnseen)
            .count()
    }

    /// An answered agent is skipped by the cycle only while it is still blocked on the
    /// same ask: the same message since the same time. Claude never leaves Blocked
    /// within a turn, so a repeated approval (`approval: Bash`) is told apart by its
    /// `since`, which every new block moves and no heartbeat does. Once a snapshot
    /// sees anything else (working again, another ask, gone), it is forgotten.
    fn forget_answered(&mut self) {
        let mut now: HashMap<ItemId, Seen> = HashMap::new();
        visit(&self.model.groups, &mut |b| {
            for a in &b.agents {
                now.entry(a.id.clone())
                    .or_insert_with(|| (a.state, a.message.clone(), a.changed_at));
            }
        });
        // The send guard's own test ([`crate::card::verdict`]), on the snapshot.
        self.answered.retain(|id, (message, since)| {
            let read = match now.get(id) {
                Some((Some(State::Blocked), m, at)) => Ok(Some(crate::card::Blocked {
                    message: m.clone(),
                    since: *at,
                })),
                _ => Ok(None),
            };
            let asked = Guard {
                agent: id.clone(),
                message: message.clone(),
                since: *since,
            };
            crate::card::verdict(&asked, read) == crate::card::Verdict::Same
        });
    }

    /// Whether `]a` has anywhere to go: something needs you or wants a look.
    pub fn can_cycle(&self) -> bool {
        !self.attention_list().is_empty()
    }

    /// The suggested action `!` runs: the newest ([`NavData::suggestions`]).
    pub fn suggestion(&self) -> Option<&Suggestion> {
        self.data.suggestions.first()
    }

    /// How many agents need you now (`? N need you`): waiting on you or in error.
    /// An agent answered from here stops counting at once.
    pub fn need_you(&self) -> usize {
        self.attention_walk()
            .iter()
            .filter(|(a, ..)| a.needs_you())
            .count()
    }

    /// How many of those the filter hides: the count is of everything, so the
    /// footer says how much of it is not in the rows shown.
    pub fn need_you_hidden(&self) -> usize {
        if self.filter().is_empty() {
            return 0;
        }
        let shown: Vec<&ItemId> = self.blocks().into_iter().map(|b| &b.id).collect();
        self.attention_walk()
            .iter()
            .filter(|(a, _, block)| a.needs_you() && !shown.contains(&block))
            .count()
    }

    /// The agent the cursor is on, for the cycle: an agent row; on a block's row, the
    /// agent `]a` landed on there (condensed), else the block's lead.
    fn cursor_agent(&self) -> Option<ItemId> {
        match self.cursor.as_ref()? {
            LineKey::Agent(_, a) => Some(a.clone()),
            LineKey::Block(b) => self.row_agent(self.block(b)?).map(|a| a.id.clone()),
            LineKey::Pane(..) | LineKey::Group(_) => None,
        }
    }

    /// `]a` and `[a`: put the cursor on the next agent that needs you, its block
    /// unfolded so its card shows (the answer is the card's, [`Nav::digit`]).
    /// Returns where it landed, as the status line says it.
    fn attention(&mut self, dir: Dir) -> Option<String> {
        let walk = self.attention_walk();
        let group = |f: fn(Attention) -> bool| -> Vec<ItemId> {
            walk.iter()
                .filter(|(l, ..)| f(*l))
                .map(|(_, a, _)| a.clone())
                .collect()
        };
        let (need, look) = (group(Attention::needs_you), group(Attention::wants_a_look));
        let list: Vec<(ItemId, ItemId)> = walk.into_iter().map(|(_, a, b)| (a, b)).collect();
        let now: Vec<ItemId> = list.iter().map(|(a, _)| a.clone()).collect();
        let here = self.cursor_agent();
        let Some(landed) = self.cycle.step(&now, here.as_ref(), dir) else {
            self.status = Some("nothing needs you".to_owned());
            return None;
        };
        let block = list
            .iter()
            .find(|(a, _)| *a == landed.id)
            .map(|(_, b)| b.clone())?;
        // A filter that hides the block is cleared, as the portal clears its query.
        if self.block(&block).is_none() {
            self.filter.clear();
        }
        // A folded root group opens, as a folded block does.
        if let Some(gid) = self.root_of(&block).and_then(|g| self.group_id(g)) {
            self.folds.insert(gid, true);
        }
        let name = self
            .block(&block)
            .map(|b| b.name.clone())
            .unwrap_or_default();
        let said = landed.said(&need, &look, &name);
        if self.dense {
            self.landed = Some((block.clone(), landed.id.clone()));
            self.cursor = Some(LineKey::Block(block));
        } else {
            self.landed = None;
            self.folds.insert(block.clone(), true);
            self.cursor = Some(LineKey::Agent(block, landed.id));
        }
        self.status = Some(said.clone());
        Some(said)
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
            self.status = Some(format!("{} has no pane to type into", agent.label()));
            return;
        };
        if !self.reach.reply {
            self.status = Some("reply not supported yet here: answer in the pane".to_owned());
            return;
        }
        // A line and Enter into a numbered menu would pick an answer: a blocked
        // agent takes a reply only on a question whose screen shows no menu.
        if let Some(why) = self.reply_refused(agent) {
            self.status = Some(why);
            return;
        }
        // A reply to a blocked agent answers what it asks now: it goes out only
        // while a fresh read still says so.
        let guard = (agent.state == Some(State::Blocked)).then(|| {
            Box::new(Guard {
                agent: agent.id.clone(),
                message: agent.message.clone(),
                since: agent.changed_at,
            })
        });
        self.input = Some(Input::Reply {
            guard,
            agent: agent.id.clone(),
            program: agent.program.clone(),
            session: block.name.clone(),
            target: Target {
                id: pane,
                name: format!("{} in {}", agent.label(), block.name),
                path: block.path.clone(),
            },
            text: String::new(),
        });
    }

    /// A digit on a blocked card answers it. An answer that lasts ("always"), and
    /// any answer by click, needs the same choice again to send ([`Answers::press`]).
    fn digit(&mut self, d: char, clicked: bool) -> Option<NavOutcome> {
        if self.dense {
            return None;
        }
        let (block, agent) = self.agent_at_cursor()?;
        if agent.state != Some(State::Blocked) || block.cached() {
            return None;
        }
        if card(agent.message.as_deref()).kind == CardKind::Approval && !self.reach.keys {
            self.status = Some("answer in the pane: this multiplexer cannot type a key".to_owned());
            return Some(NavOutcome::Continue);
        }
        let pane = agent.pane.clone()?;
        let message = agent.message.clone();
        let since = agent.changed_at;
        let aid = agent.id.clone();
        let what = format!("{} in {}", agent.label(), block.name);
        let path = block.path.clone();
        let choice = match self.answers.press(&aid, message.as_deref(), d, clicked) {
            Press::NotACard | Press::NoSuch => return None,
            Press::Quiet => {
                // A digit that comes right after a send is part of a paste or a burst
                // the terminal did not bracket: never an answer.
                self.status = Some("a key right after a send: not taken as an answer".to_owned());
                return Some(NavOutcome::Continue);
            }
            Press::Unknown => {
                self.status = Some("answer in the pane: its choices are not read".to_owned());
                return Some(NavOutcome::Continue);
            }
            Press::Armed(_) => return Some(NavOutcome::Continue),
            Press::TooSoon(_) => {
                self.status = Some("too soon after the first press: still waiting".to_owned());
                return Some(NavOutcome::Continue);
            }
            Press::Send(c) => c,
        };
        Some(NavOutcome::Run(NavRequest::Send {
            target: Target {
                id: pane,
                name: what.clone(),
                path,
            },
            text: d.to_string(),
            what: format!("{what}: {}", choice.said()),
            enter: false,
            guard: Some(Guard {
                agent: aid,
                message,
                since,
            }),
        }))
    }

    /// A paste: into the line being typed, on one line with control characters
    /// taken out, so a pasted Enter never sends and nothing after it becomes a key.
    /// With no line open a paste is dropped: it is never read as keys.
    pub fn paste(&mut self, text: &str) {
        let (clean, lines) = crate::card::clean_paste(text);
        match &mut self.input {
            Some(Input::Command(t)) => {
                self.cmd.paste(&clean);
                t.clone_from(&self.cmd.text().to_owned());
                if lines {
                    self.status = Some("pasted as one line: ⏎ runs it".to_owned());
                }
            }
            Some(
                Input::Filter(t) | Input::Reply { text: t, .. } | Input::Rename { text: t, .. },
            ) => {
                t.push_str(&clean);
                if lines {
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
    /// asks now. Choices read for another message are not its: the card has none,
    /// and none where the multiplexer cannot type a key.
    pub fn card_of(&self, agent: &Agent) -> Card {
        let mut c = self.answers.card_of(&agent.id, agent.message.as_deref());
        if !self.reach.keys {
            c.choices.clear();
        }
        c
    }

    /// Whether choices were read for `agent`'s current message (none found counts).
    fn choices_read(&self, agent: &Agent) -> bool {
        self.answers.read(&agent.id, agent.message.as_deref())
    }

    /// What the multiplexer can type for a card: the loop asks it.
    pub const fn set_reach(&mut self, reach: Reach) {
        self.reach = reach;
    }

    /// What the multiplexer can type for a card.
    pub const fn reach(&self) -> Reach {
        self.reach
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
            self.unread.remove(agent);
            self.answers.set_choices(agent, m, choices);
        }
    }

    /// `agent`'s screen could not be read (it failed or timed out). Unless it was
    /// read for this message already, whether it shows a menu stays unknown: the
    /// card says to answer in the pane, and takes neither a digit nor a reply.
    pub fn set_unread(&mut self, agent: &ItemId) {
        if let Some(a) = self.agent_by_id(agent)
            && !self.choices_read(&a)
        {
            self.unread.insert(agent.clone());
        }
    }

    /// Whether `agent`'s screen could not be read for what it asks now.
    pub fn unread(&self, agent: &Agent) -> bool {
        !self.choices_read(agent) && self.unread.contains(&agent.id)
    }

    fn agent_by_id(&self, id: &ItemId) -> Option<Agent> {
        let mut found = None;
        visit(&self.model.groups, &mut |b| {
            if found.is_none() {
                found = b.agents.iter().find(|a| &a.id == id).cloned();
            }
        });
        found
    }

    /// Whether `r` would open a reply on the cursor's row now: never on a permission
    /// card or a screen not read, so no hint offers it there.
    pub fn cursor_replies(&self) -> bool {
        self.reach.reply
            && self.agent_at_cursor().is_some_and(|(b, a)| {
                !b.cached() && a.pane.is_some() && self.reply_refused(a).is_none()
            })
    }

    /// Why a blocked agent takes no reply now, if it does not: a menu, a secret, a
    /// screen not read yet or not readable.
    fn reply_refused(&self, agent: &Agent) -> Option<String> {
        if agent.state != Some(State::Blocked) {
            return None;
        }
        if self.unread(agent) {
            return Some("its screen did not read: answer in the pane".to_owned());
        }
        crate::card::no_reply(&self.card_of(agent), self.choices_read(agent)).map(str::to_owned)
    }

    /// An answer went out to `agent`: its choices are read again before the next.
    pub fn sent(&mut self, agent: &ItemId) {
        self.answers.sent(agent);
        if let Some(a) = self.agent_by_id(agent) {
            self.answered
                .insert(agent.clone(), (a.message, a.changed_at));
        }
    }

    /// The blocked agents waiting on an approval, with their panes: what the loop
    /// reads screens for, to find the choices.
    pub fn wants_choices(&self) -> Vec<(ItemId, ItemId)> {
        if self.dense {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.visit_open(&mut |b| {
            if b.cached() || !self.open(b) {
                return;
            }
            for a in &b.agents {
                // A question's screen too: it may be a numbered menu, which takes a
                // digit and never a reply.
                if a.state == Some(State::Blocked)
                    && card(a.message.as_deref()).kind != CardKind::Secret
                    && let Some(p) = &a.pane
                {
                    out.push((a.id.clone(), p.clone()));
                }
            }
        });
        out
    }

    fn typed(&mut self, input: Input, key: Key) -> NavOutcome {
        let edit = |text: &mut String| crate::card::edit(text, key);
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
            Input::Command(_) => {
                let ctx = self.cmd_ctx();
                match self.cmd.key(key, &self.cmd_history, &ctx) {
                    crate::cmdline::Edit::Cancel => {}
                    crate::cmdline::Edit::Submit(line) => {
                        self.cmd = crate::cmdline::LineEdit::new();
                        if !matches!(
                            crate::cmdline::parse(crate::cmdline::Surface::Nav, &line),
                            Err(crate::cmdline::ParseError::Unknown(_))
                        ) && let Err(e) = self.cmd_history.push(&line)
                        {
                            self.status = Some(format!("command history not saved: {e}"));
                        }
                        return self.command(&line);
                    }
                    crate::cmdline::Edit::Continue => {
                        self.input = Some(Input::Command(self.cmd.text().to_owned()));
                    }
                }
            }
            Input::Reply {
                guard,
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
                // The screen was read again as the line was typed: a menu that
                // showed up meanwhile takes no reply. Nothing is sent; the line stays.
                Key::Enter
                    if guard.is_some()
                        && let Some(why) = self
                            .agent_by_id(&agent)
                            .map_or(Some("it is gone".to_owned()), |a| self.reply_refused(&a)) =>
                {
                    self.status = Some(format!("nothing sent · {why}"));
                    self.input = Some(Input::Reply {
                        guard,
                        agent,
                        program,
                        session,
                        target,
                        text,
                    });
                }
                Key::Enter => {
                    let what = target.name.clone();
                    self.answers.quiet();
                    return NavOutcome::Run(NavRequest::Send {
                        target,
                        text,
                        what,
                        enter: true,
                        guard: guard.map(|g| *g),
                    });
                }
                _ => {
                    edit(&mut text);
                    self.input = Some(Input::Reply {
                        guard,
                        agent,
                        program,
                        session,
                        target,
                        text,
                    });
                }
            },
            Input::Rename {
                target,
                of,
                mut text,
            } => match key {
                Key::Esc => self.status = Some("rename cancelled: nothing renamed".to_owned()),
                Key::Enter => return self.renamed(target, of, text),
                _ => {
                    edit(&mut text);
                    self.input = Some(Input::Rename { target, of, text });
                }
            },
        }
        NavOutcome::Continue
    }

    /// `⏎` on a rename: the name goes where it lives, unless it is empty or the
    /// agent is busy now. An empty name keeps the line open to type one.
    fn renamed(&mut self, target: Target, of: Renaming, text: String) -> NavOutcome {
        let name = text.trim().to_owned();
        if name.is_empty() {
            self.refuse("a name cannot be empty: type one, or esc".to_owned());
            self.input = Some(Input::Rename { target, of, text });
            return NavOutcome::Continue;
        }
        if let Renaming::Agent { agent, .. } = &of {
            if let Some(why) = agent_name_refused(&name) {
                self.refuse(why.to_owned());
                self.input = Some(Input::Rename { target, of, text });
                return NavOutcome::Continue;
            }
            // What the latest snapshot says; the loop reads it again before typing.
            if let Some(why) = self
                .agent_by_id(agent)
                .map_or(Some("it is gone".to_owned()), |a| busy(&a))
            {
                self.refuse(format!("nothing renamed · {why}"));
                return NavOutcome::Continue;
            }
        }
        NavOutcome::Run(NavRequest::Rename { target, of, name })
    }

    /// `R`: open the rename line on the cursor's row, filled with the name it has,
    /// or say why the row cannot be renamed.
    fn rename(&mut self) {
        let Some(c) = self.cursor.clone() else {
            self.status = Some("R renames a session, pane or agent row".to_owned());
            return;
        };
        match self.rename_line(&c) {
            Ok((input, goes)) => {
                // Where the name goes: drawn over the line while it is open.
                self.goes = goes;
                self.input = Some(input);
            }
            Err(why) => self.refuse(why),
        }
    }

    /// The multiplexer a block's session is on (`tmux`, `rex`), when it says.
    fn mux_of(&self, block: &Block) -> Option<&str> {
        match self.data.graph.get(&block.id).map(|i| &i.detail) {
            Some(tde_core::Detail::Session { mux, .. }) => Some(mux.as_str()),
            _ => None,
        }
    }

    /// How many panes share the tmux window `pane` is in: 1 when it is in none.
    fn window_panes(&self, pane: &ItemId) -> usize {
        let g = &self.data.graph;
        g.get(pane)
            .and_then(|p| {
                p.parents.iter().find(|w| {
                    g.get(w)
                        .is_some_and(|w| w.kind() == tde_core::EntityKind::Window)
                })
            })
            .map_or(1, |w| {
                g.children(w)
                    .into_iter()
                    .filter(|c| c.kind() == tde_core::EntityKind::Pane)
                    .count()
                    .max(1)
            })
    }

    /// The rename line for row `c`, and where the name goes, for the status line.
    fn rename_line(&self, c: &LineKey) -> Result<(Input, String), String> {
        let block = match c {
            LineKey::Group(_) => {
                return Err("a heading is not renamed: R on a session, pane or agent".to_owned());
            }
            _ => self.block(c.block()).ok_or("the row is gone")?,
        };
        if block.cached() {
            return Err(format!("{} is not reachable: nothing renamed", block.host));
        }
        let path = block.path.clone();
        match c {
            LineKey::Agent(_, a) => {
                let agent = block
                    .agents
                    .iter()
                    .find(|x| &x.id == a)
                    .ok_or("the agent is gone")?;
                if agent.program != "claude" {
                    let p = &agent.program;
                    return Err(format!("{p}: rename it in {p} itself"));
                }
                let pane = agent
                    .pane
                    .clone()
                    .ok_or_else(|| format!("{} has no pane to type into", agent.label()))?;
                if !self.reach.reply {
                    return Err(
                        "this multiplexer cannot type into the agent: rename it there".to_owned(),
                    );
                }
                if let Some(why) = busy(agent) {
                    return Err(why);
                }
                let who = format!("{} in {}", agent.label(), block.name);
                let goes = format!("types /rename into {who}");
                let input = Input::Rename {
                    target: Target {
                        id: pane,
                        name: who,
                        path,
                    },
                    of: Renaming::Agent {
                        agent: agent.id.clone(),
                        program: agent.program.clone(),
                        session: block.name.clone(),
                    },
                    // A name the source cut short (`…`) is not the name: `⏎` on it
                    // would rename the session to its cut form.
                    text: agent
                        .name
                        .clone()
                        .filter(|n| !n.ends_with('…'))
                        .unwrap_or_default(),
                };
                Ok((input, goes))
            }
            LineKey::Pane(_, p) => {
                let pane = block
                    .panes
                    .iter()
                    .find(|x| &x.id == p)
                    .ok_or("the pane is gone")?;
                let name = pane.name.clone().unwrap_or_default();
                let lives = match self.mux_of(block) {
                    Some("tmux") => PaneName::Window(self.window_panes(&pane.id)),
                    Some("rex") => PaneName::Block,
                    _ => PaneName::Pane,
                };
                let goes = match lives {
                    PaneName::Window(n) if n > 1 => format!("tmux window · shared by {n} panes"),
                    PaneName::Window(_) => "tmux window".to_owned(),
                    PaneName::Block => "rex block label".to_owned(),
                    PaneName::Pane => "the pane's name".to_owned(),
                };
                let input = Input::Rename {
                    target: Target {
                        id: pane.id.clone(),
                        name: if name.is_empty() {
                            format!("a pane in {}", block.name)
                        } else {
                            name.clone()
                        },
                        path,
                    },
                    of: Renaming::Pane { lives },
                    text: name,
                };
                Ok((input, goes))
            }
            _ if !block.session => Err(format!(
                "{} is not a session: nothing to rename",
                block.name
            )),
            _ => Ok((
                Input::Rename {
                    target: self.session_closing(block).target,
                    of: Renaming::Session,
                    text: block.name.clone(),
                },
                format!("{} session", self.mux_of(block).unwrap_or("the")),
            )),
        }
    }

    /// Run a `:` line: the nav's verbs of the one table
    /// ([`tde_core::cmdline::VERBS`]), read by its parser.
    fn command(&mut self, line: &str) -> NavOutcome {
        use crate::cmdline::{Surface, parse};
        // vim's `!`: `:prune!` closes without asking.
        let line = line.trim_start();
        let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let (line, bang) = match verb.strip_suffix('!') {
            Some(v) if v == "prune" => (format!("{v} {rest}"), true),
            Some(v) => {
                self.status = Some(format!(":{v}! is not a nav command: only :prune takes !"));
                return NavOutcome::Continue;
            }
            None => (line.to_owned(), false),
        };
        let line = line.as_str();
        let parsed = match parse(Surface::Nav, line) {
            Ok(Some(l)) => l,
            Ok(None) => return NavOutcome::Continue,
            Err(e) => {
                self.status = Some(e.to_string());
                return NavOutcome::Continue;
            }
        };
        match (parsed.verb.name, parsed.words.first()) {
            ("prune", _) => return self.close(self.prune_targets(), !bang),
            ("lens", None) => self.act_lens_picker(),
            ("lens", Some(name)) => {
                if let Err(e) = self.set_lens(name) {
                    self.status = Some(e);
                }
            }
            ("keys", _) => self.overlay = Some(Overlay::Help),
            ("run", None) => {
                self.status = Some("which action? :run <name> (tde run lists them)".to_owned());
            }
            ("run", Some(name)) => return self.run_named(&name.clone()),
            ("q", _) => return NavOutcome::Quit,
            (other, _) => self.status = Some(format!(":{other} is not a nav command")),
        }
        NavOutcome::Continue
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
                let n = self.lenses().len();
                let pick = |nav: &mut Self, i: usize| {
                    if let Some(name) = nav.lenses().get(i).map(|l| l.name.clone()) {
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
                        if let Some(i) = self.lenses().iter().position(|l| l.key == Some(c)) {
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
        // Which copy of a row was clicked: the first, unless the view said.
        let hit_row = match &hit {
            Some(Hit::Row(_, n)) => Some(*n),
            _ => None,
        };
        if self.input.is_some() {
            return NavOutcome::Continue;
        }
        // A click while a close waits keeps it: the question goes, nothing acts.
        if self.confirm.take().is_some() {
            self.status = Some("nothing closed".to_owned());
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
            Some(Hit::Line(k) | Hit::Row(k, _)) => {
                let n = hit_row.unwrap_or(0);
                let again = self.cursor.as_ref() == Some(&k) && self.cursor_nth == n;
                self.cursor = Some(k);
                self.cursor_nth = n;
                if again || double {
                    return self.act(NavAction::Jump);
                }
            }
            Some(Hit::Fold(b)) => {
                let group = self
                    .model
                    .groups
                    .iter()
                    .any(|g| self.group_id(g).as_ref() == Some(&b));
                self.cursor = Some(if group {
                    LineKey::Group(b)
                } else {
                    LineKey::Block(b)
                });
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
        let sent = matches!(
            (req, &result),
            (NavRequest::Send { guard: Some(_), .. }, Ok(()))
        );
        // A rename that did not happen is a refusal: the attention tone.
        self.warned = matches!((req, &result), (NavRequest::Rename { .. }, Err(_)));
        self.status = Some(match (req, result) {
            (NavRequest::Jump(t), Ok(())) => format!("jumped to {}", t.name),
            (NavRequest::Go(t), Ok(())) => format!("went to {}: tde nav --back returns", t.name),
            (NavRequest::Peek, Ok(())) => {
                if self.peek.open {
                    "preview open: it follows the cursor".to_owned()
                } else {
                    "preview closed".to_owned()
                }
            }
            (NavRequest::Send { what, .. }, Ok(())) => format!("sent to {what}"),
            (NavRequest::Close(c), Ok(())) => format!("closed {}", what_closes(c)),
            (NavRequest::Run { name, target }, Ok(())) => {
                format!("opening {name} on {}", target.name)
            }
            (NavRequest::Rename { target, of, name }, Ok(())) => match of {
                Renaming::Agent { .. } => format!("sent /rename {name} to {}", target.name),
                _ => format!("renamed {} to {name}", target.name),
            },
            (NavRequest::Suggested(s), Ok(())) => {
                // Acted on: gone here at once, not at the next snapshot.
                let id = s.id();
                self.data.suggestions.retain(|x| x.id() != id);
                format!("opening {} on {}", s.action, s.shown)
            }
            (_, Err(e)) => e,
        });
        // In the middle of a cycle, an answer to the agent the cursor is on moves to
        // the next one that needs you.
        if sent
            && self.cycle.active()
            && let NavRequest::Send { guard: Some(g), .. } = req
            && self.cursor_agent().as_ref() == Some(&g.agent)
        {
            let done = self.status.take().unwrap_or_default();
            let next = self.attention(Dir::Next);
            self.status = Some(match next {
                Some(n) => format!("{done} · {n}"),
                None => format!("{done} · nothing else needs you"),
            });
        }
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

    /// Scroll `lines` into a body of `rows` rows, the cursor being on line `at`
    /// and `tall` lines high, and say what the body shows: the breadcrumb of the
    /// first line's parents when they are scrolled off ([`crumb`]), and how many
    /// lines show under it. The breadcrumb takes the body's first row and nothing
    /// more: the cursor's row is kept on screen under it, and the scroll is
    /// clamped to what the rows left hold.
    pub(crate) fn window(
        &mut self,
        lines: &[NavLine],
        at: Option<usize>,
        tall: usize,
        rows: usize,
    ) -> (Option<Vec<String>>, usize) {
        self.follow(at, tall, rows);
        self.clamp_scroll(lines.len(), rows);
        // Too short to give a row away, or nothing scrolled off.
        if rows < 2 || crumb(lines, self.scroll).is_none() {
            return (None, rows);
        }
        let under = rows - 1;
        self.follow(at, tall, under);
        self.clamp_scroll(lines.len(), under);
        if let Some(c) = crumb(lines, self.scroll) {
            return (Some(c.to_vec()), under);
        }
        // The top line moved onto one with nothing to pin (a root's header): every
        // row shows lines again, so the scroll is clamped to them, and the list's
        // last line stays on the last row.
        self.clamp_scroll(lines.len(), rows);
        (None, rows)
    }
}

/// The parents of the first line a body scrolled to `skip` shows, when they are
/// scrolled off: its host, project, session and, in a card, agent
/// (`HOST-B › api › api-refactor › claude`).
/// Nothing at the top of the list, and nothing over a line that is a root's own
/// header or a blank between groups: those have no parents.
pub fn crumb(lines: &[NavLine], skip: usize) -> Option<&[String]> {
    if skip == 0 {
        return None;
    }
    lines
        .get(skip)
        .map(|l| l.parents.as_slice())
        .filter(|p| !p.is_empty())
}

/// The breadcrumb's line in `w` columns: `↑` (it says what is above), then its
/// parents joined by `›`, dim, cut from the left so the nearest parent stays whole.
/// The arrow sets it apart from the lens line over it. A label: no cursor stop, no
/// click.
pub fn crumb_line(parents: &[String], w: usize) -> NavLine {
    NavLine {
        left: vec![
            seg(CRUMB, Tone::Muted),
            seg(
                cut_left(&parents.join(" › "), w.saturating_sub(CRUMB.width())),
                Tone::Muted,
            ),
        ],
        ..NavLine::default()
    }
}

/// What leads the breadcrumb's line.
const CRUMB: &str = "↑ ";

/// `s` in `w` columns, cut from the left with `…`.
fn cut_left(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    if w == 0 {
        return String::new();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 1;
    for c in s.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        kept.push(c);
    }
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

/// What a close names: one by its name (`session web`, `claude in web`), up to two
/// by name with how many more (`old-flags, docs-x +3`), so the question and the
/// result say what goes.
fn what_closes(c: &[Closing]) -> String {
    let name = |c: &Closing| {
        if c.session {
            format!("session {}", c.target.name)
        } else {
            c.target.name.clone()
        }
    };
    match c {
        [one] => name(one),
        [a, b] => format!("{}, {}", name(a), name(b)),
        [a, b, rest @ ..] => format!("{}, {} +{}", name(a), name(b), rest.len()),
        [] => "nothing".to_owned(),
    }
}

pub(crate) fn visit<'a>(groups: &'a [Group], f: &mut impl FnMut(&'a Block)) {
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
    /// Decoration only (`text.faint`): a rule, a guide.
    Faint,
    /// A state's color.
    State(State),
    /// A state's glyph, drawn live: `Look::live` swaps in the spinner's frame for a
    /// working agent and pulses a blocked one. The text holds the still glyph, the
    /// same width, so a line cuts and pads alike with motion on or off.
    Live(State),
    /// The warning tone (`status.warn`): a refusal. Not a state.
    Warn,
    /// The accent.
    Accent,
    /// A header.
    Header,
    /// The cursor's bar.
    Bar,
    /// A mode badge (`NOR`, `INS`, `CLOSE?`), in the colour of its mode.
    Mode(crate::view::ModeBadge),
    /// A padded button on the phone.
    Button,
    /// A glyph's color from the config (`icons.kinds`, `icons.programs`).
    Color(tde_core::Color),
    /// A syntax class's color from the theme's `syntax.*` tokens: inline code and
    /// strong text in the peek header's answer.
    Syntax(crate::highlight::Class),
}

/// A glyph's tone: its color from the config, else muted.
pub fn mark_tone(color: Option<tde_core::Color>) -> Tone {
    color.map_or(Tone::Muted, Tone::Color)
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
    /// A row's own line (not a card's or a preview's): which piece of `left` is its
    /// label, and how deep the row is (a root header 0, each level under it one
    /// more). The indent rule puts that label at column `3 + 2 × depth`.
    pub label: Option<(usize, usize)>,
    /// The rows it is under, outermost first: its host or group headers, its
    /// project's heading, its session. The breadcrumb shows them when they are
    /// scrolled off ([`crumb`]).
    pub parents: Vec<String>,
    /// Whether the row needs you (blocked or in error): it is drawn on the
    /// `bg.attention` wash, under the cursor's fill.
    pub wash: bool,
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

/// What a row in a removed worktree says instead of its state.
pub(crate) const GONE: &str = "worktree gone";

/// What a gone session's head says: [`GONE`] when its name (`name_w` columns, with
/// what comes before it) stays whole beside it and the `rest_w` columns after it,
/// else `gone`, the children's rows saying the rest.
fn gone_word(name_w: usize, rest_w: usize, w: usize) -> &'static str {
    // The cursor's bar and the gap between the two sides.
    if 1 + name_w + 1 + GONE.width() + rest_w <= w {
        GONE
    } else {
        "gone"
    }
}

/// The most lines a cut name takes under its row: past them it ends in `…`.
const NAME_LINES: usize = 3;

/// The fewest columns of a title worth showing, its `…` included: less reads as
/// noise.
const TITLE_MIN: usize = 8;

/// ` · <title>` in the room a row of `w` columns leaves after `left` and `right`:
/// see [`cut_title`].
fn title_in(title: &str, left: &[Seg], right: &[Seg], w: usize) -> Option<String> {
    let room = row_room(left, right, w).saturating_sub(" · ".width());
    cut_title(title, room).map(|t| format!(" · {t}"))
}

/// The columns a row of `w` has left after `left` and `right`: the cursor's bar
/// takes one, and a space keeps the two sides apart.
fn row_room(left: &[Seg], right: &[Seg], w: usize) -> usize {
    let used = |segs: &[Seg]| segs.iter().map(|s| s.text.width()).sum::<usize>();
    let gap = usize::from(!right.is_empty());
    w.saturating_sub(1 + used(left) + gap + used(right))
}

/// An agent's name in `room` columns that cannot hold it whole: cut after a word,
/// as a title is ([`cut_title`]), else after as many characters as fit.
fn cut_name(name: &str, room: usize) -> String {
    // No room is no name: `…` alone would overflow the row by its one column.
    if room == 0 {
        return String::new();
    }
    if let Some(t) = cut_title(name, room) {
        return t;
    }
    let mut out = String::new();
    for c in name.chars() {
        if out.width() + unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) + 1 > room {
            break;
        }
        out.push(c);
    }
    format!("{out}…")
}

/// Whether pane title `title` only says agent name `name` again, so a row showing
/// the name leaves it out. Both are put on one line and compared without case,
/// past any leading characters that are not letters or digits (Claude Code's
/// `✳ `); a name cut short (`…`) repeats any title it begins.
pub(crate) fn repeats_name(title: &str, name: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase()
    };
    let title = norm(title);
    match name.strip_suffix('…') {
        Some(cut) => {
            let cut = norm(cut);
            !cut.is_empty() && title.starts_with(&cut)
        }
        None => title == norm(name),
    }
}

/// A pane title in `room` columns: whole, else its first words and `…`. `None`
/// when its first word does not fit whole, or fewer than [`TITLE_MIN`] columns of
/// it would show: `Stagi…` says nothing. The nav, the preview and the context
/// sidebar cut titles the same way.
pub(crate) fn cut_title(title: &str, room: usize) -> Option<String> {
    if title.width() <= room {
        return Some(title.to_owned());
    }
    let mut t = String::new();
    for word in title.split_whitespace() {
        let next = if t.is_empty() {
            word.to_owned()
        } else {
            format!("{t} {word}")
        };
        // The `…` takes a column.
        if next.width() + 1 > room {
            break;
        }
        t = next;
    }
    (!t.is_empty() && t.width() + 1 >= TITLE_MIN).then(|| format!("{t}…"))
}

/// Why `/rename` cannot be typed into agent `a` now, or `None` when it is idle at
/// its prompt (idle, or done with its turn). A working agent would take the line
/// as its next message, and a blocked one as its answer: never typed into.
pub(crate) fn busy(a: &Agent) -> Option<String> {
    rename_refused(a.label(), a.state)
}

/// [`busy`] from a state: the rename's own words for each.
pub fn rename_refused(who: &str, state: Option<State>) -> Option<String> {
    match state {
        Some(State::Idle | State::Done) => None,
        Some(State::Blocked) => Some(format!("{who} is asking something: answer first")),
        Some(_) => Some(format!("{who} is busy: try later")),
        None => Some(format!("{who} reports no state: try later")),
    }
}

/// The word an agent row shows: its state's name, `silent` among them, so color is
/// never the only cue; [`GONE`] in a removed worktree, whatever it last reported.
fn agent_word(a: &Agent) -> String {
    if a.gone {
        return GONE.to_owned();
    }
    a.state.map(|s| s.name().to_owned()).unwrap_or_default()
}

/// Wrap `text` into lines of at most `w` columns, at most `max` of them, the last
/// cut with `…`.
pub(crate) fn wrap(text: &str, w: usize, max: usize) -> Vec<String> {
    let mut lines = greedy_lines(text, w);
    if lines.len() > max {
        let rest = lines[max - 1..].join(" ");
        lines.truncate(max - 1);
        lines.push(rest);
    }
    lines.into_iter().map(|l| cut(&l, w)).collect()
}

/// [`wrap`] with no line limit, each line with whether it was cut: only a word
/// longer than `w` is.
pub(crate) fn wrap_cut(text: &str, w: usize) -> Vec<(String, bool)> {
    greedy_lines(text, w)
        .into_iter()
        .map(|l| {
            let was_cut = l.width() > w;
            (cut(&l, w), was_cut)
        })
        .collect()
}

/// `text`'s words joined by one space into lines of `w` columns, before any cut: a
/// word longer than `w` has a line of its own.
fn greedy_lines(text: &str, w: usize) -> Vec<String> {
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
    lines
}

/// The most rows a permission card's question takes before it says to read the rest
/// in the pane.
const QUESTION_ROWS: usize = 6;

/// A card's question in rows of `w`. A question takes two rows, cut after. A
/// permission's command is never cut silently: it wraps, a word longer than a row is
/// broken, and past [`QUESTION_ROWS`] the last row says `… ⏎ jump to read`.
pub(crate) fn question_rows(q: &str, w: usize, approval: bool) -> Vec<String> {
    if !approval {
        return wrap(q, w, 2);
    }
    let w = w.max(8);
    let mut words: Vec<String> = Vec::new();
    for word in q.split_whitespace() {
        let mut rest = word;
        while rest.width() > w {
            let mut cut_at = 0;
            let mut used = 0;
            for (i, c) in rest.char_indices() {
                let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                if used + cw > w {
                    break;
                }
                used += cw;
                cut_at = i + c.len_utf8();
            }
            words.push(rest[..cut_at].to_owned());
            rest = &rest[cut_at..];
        }
        if !rest.is_empty() {
            words.push(rest.to_owned());
        }
    }
    let mut lines = wrap(&words.join(" "), w, usize::MAX);
    if lines.len() > QUESTION_ROWS {
        lines.truncate(QUESTION_ROWS - 1);
        lines.push("… ⏎ jump to read".to_owned());
    }
    lines
}

/// The body lines of `nav` at `w` columns: headers, blocks, cards, last lines.
/// Pure: what shows, folds and how each line is cut, for the view and the tests.
pub fn layout(nav: &Nav, g: impl Into<Glyphs>, w: usize) -> Vec<NavLine> {
    let g: Glyphs = g.into();
    let mut out: Vec<NavLine> = Vec::new();
    let needle = nav.filter().to_lowercase();
    for group in &nav.model.groups {
        group_lines(nav, g, group, 0, &needle, w, &mut out);
    }
    if out.is_empty() {
        let (msg, tone) = if nav.loading() {
            (format!("{} reading the hosts…", nav.spin), Tone::Muted)
        } else if let Some(why) = nav.failed() {
            (
                format!("{} the hosts: {why}", g.state(State::Error)),
                Tone::State(State::Error),
            )
        } else if !needle.is_empty() {
            ("no session matches".to_owned(), Tone::Muted)
        } else {
            ("nothing to show".to_owned(), Tone::Muted)
        };
        out.push(NavLine {
            left: vec![seg(msg, tone)],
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
    g: Glyphs,
    group: &Group,
    depth: usize,
    needle: &str,
    w: usize,
    out: &mut Vec<NavLine>,
) {
    let blocks: Vec<&Block> = nav.unfolded(group.blocks.iter().filter(|b| b.matches(needle)));
    let shown_below = group.groups.iter().any(|c| has_match(c, needle));
    if blocks.is_empty() && !shown_below && !(needle.is_empty() && group.host_status.is_some()) {
        return;
    }
    // A root group folds like a block: its glyph, a cursor stop, a click. Only a
    // root's: a nested header never folds, whatever its key.
    let fold = (depth == 0).then(|| nav.group_id(group)).flatten();
    let open = fold.is_none() || nav.group_open(group);
    if !group.label.is_empty() {
        // A blank line between groups, in the full form only.
        if !nav.dense && !out.is_empty() && depth == 0 {
            blank(out);
        }
        // One indent rule for every row (story tde-nav-last-from-conversation): the
        // first column is the cursor's bar, on every row; a header's glyph is in
        // the next and its label two after; each level under a header sits two
        // columns further in ([`indented`]). A nested header, which never folds,
        // keeps the bar's and the glyph's columns blank.
        let mut left = Vec::new();
        if fold.is_none() {
            left.push(seg(" ", Tone::Plain));
        }
        let mut right = match (&group.key, group.host_status) {
            (_, Some(HostStatus::Loading)) => {
                vec![seg(format!("{} loading", nav.spin), Tone::Muted)]
            }
            (_, Some(HostStatus::Down)) => vec![seg(
                format!("{} down", g.state(State::Error)),
                Tone::State(State::Error),
            )],
            (SectionKey::Status(_), _) => vec![seg(group.count().to_string(), Tone::Muted)],
            (SectionKey::Host(_), _) => Vec::new(),
            // A parent that has ended: dim, `gone` where a session's state goes.
            (SectionKey::Gone(_), _) => vec![seg("gone", Tone::Muted)],
            _ => vec![seg(group.count().to_string(), Tone::Muted)],
        };
        // Folded, the header says what it hides in words, as a folded block does
        // (`infra · 1 pane`); the count column is left to the host's state.
        if !open
            && !matches!(
                group.host_status,
                Some(HostStatus::Loading | HostStatus::Down)
            )
        {
            right.clear();
        }
        // The glyph after the cursor's column, which every root row keeps, so the
        // header never moves when the cursor lands on it.
        // A status header's state glyph is its glyph: it takes the fold glyph's
        // column, and the header says it is folded in words (`· 3 agents`).
        if let SectionKey::Status(a) = group.key {
            let st = attention_state(a);
            left.push(seg(format!("{} ", g.state(st)), Tone::State(st)));
        } else if fold.is_some() {
            left.push(seg(if open { "▾ " } else { "▸ " }, Tone::Muted));
        } else {
            left.push(seg("  ", Tone::Plain));
        }
        // A host header leads with its OS's glyph, where the set has one.
        if let SectionKey::Host(h) = &group.key
            && let Some(glyph) = nav.host_os_glyph(g, h)
        {
            left.push(seg(
                format!("{glyph} "),
                mark_tone(g.kind_color(EntityKind::Host)),
            ));
        }
        let tone = if matches!(group.key, SectionKey::Gone(_)) {
            Tone::Muted
        } else {
            Tone::Header
        };
        left.push(seg(group.label.clone(), tone));
        if !open {
            match group_rollup(group) {
                Rollup::Needs(a) => {
                    let st = attention_state(a);
                    left.push(seg(" · ", Tone::Muted));
                    left.push(seg(
                        format!("{} {}", g.state(st), st.name()),
                        Tone::State(st),
                    ));
                }
                n => left.push(seg(
                    format!(
                        " · {}",
                        n.count_text().unwrap_or_else(|| "empty".to_owned())
                    ),
                    Tone::Muted,
                )),
            }
        }
        let key = fold.clone().map(LineKey::Group);
        let label = left
            .iter()
            .rposition(|s| s.text == group.label)
            .map(|at| (at, 0));
        out.push(NavLine {
            label,
            left,
            right,
            hit: key.clone().map(Hit::Line),
            key,
            spots: fold
                .iter()
                .map(|id| (0, 2, Hit::Fold(id.clone())))
                .collect(),
            parents: Vec::new(),
            wash: !open && matches!(group_rollup(group), Rollup::Needs(a) if a.needs_you()),
        });
        if !open {
            return;
        }
    }
    // Under a header, every row sits one level (two columns) further in.
    let step = if group.label.is_empty() { 0 } else { 2 };
    let mut kids = Vec::new();
    // A project's heading goes over the first of its sessions that shows, so a
    // filter that matches only a worktree still says whose it is.
    let mut heading: Option<&str> = None;
    for b in blocks {
        let project = b.nest.heading();
        if let Some(p) = project.filter(|p| heading != Some(*p)) {
            kids.push(heading_line(g, p, b.cached()));
        }
        heading = project;
        block_lines(nav, g, b, w.saturating_sub(step), &mut kids);
    }
    for c in &group.groups {
        group_lines(
            nav,
            g,
            c,
            depth + 1,
            needle,
            w.saturating_sub(step),
            &mut kids,
        );
    }
    // The header is every line's parent under it, for the breadcrumb, as the
    // header writes it (`HOST-A`).
    let crumb = group.label.clone();
    if !crumb.is_empty() {
        for l in &mut kids {
            if !(l.left.is_empty() && l.right.is_empty()) {
                l.parents.insert(0, crumb.clone());
            }
        }
    }
    out.extend(indented(kids, step));
}

/// `lines` moved `by` columns right, their click targets with them; blank lines
/// stay blank.
fn indented(lines: Vec<NavLine>, by: usize) -> Vec<NavLine> {
    if by == 0 {
        return lines;
    }
    lines
        .into_iter()
        .map(|mut l| {
            if !(l.left.is_empty() && l.right.is_empty()) {
                l.left.insert(0, seg(" ".repeat(by), Tone::Plain));
                for spot in &mut l.spots {
                    spot.0 += by;
                    spot.1 += by;
                }
                // One piece more before the label, and one level deeper.
                if let Some((at, depth)) = &mut l.label {
                    *at += 1;
                    *depth += 1;
                }
            }
            l
        })
        .collect()
}

/// What a folded header shows ([`tde_core::rollup`]): the most urgent of what needs
/// you under it, else how many sessions it holds. A project's heading is not a
/// block: it counts nothing.
fn group_rollup(group: &Group) -> Rollup {
    let mut attentions = Vec::new();
    visit(std::slice::from_ref(group), &mut |b| {
        attentions.push(b.attention);
    });
    // A header of caches counts them: a down host says so itself.
    match rollup(
        most_urgent(attentions.iter().copied()),
        Beneath::Sessions,
        attentions.len(),
    ) {
        Rollup::Cached => Rollup::Count(Beneath::Sessions, attentions.len()),
        r => r,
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
        Attention::Silent => State::Silent,
        Attention::Working => State::Working,
        Attention::DoneUnseen => State::Done,
        Attention::Idle => State::Idle,
        Attention::Cached => State::Quiet,
    }
}

/// A block's lines. A block under its project's heading ([`Nest::Under`]) is
/// drawn two columns in, its click targets moved with it. Every line but the
/// block's own head names the block among its parents, for the breadcrumb, and a
/// nested block's lines name its project before it.
fn block_lines(nav: &Nav, g: Glyphs, b: &Block, w: usize, out: &mut Vec<NavLine>) {
    let mut lines = Vec::new();
    let by = if b.child() { 2 } else { 0 } + 2 * b.depth;
    block_body(nav, g, b, w.saturating_sub(by), &mut lines);
    let head = LineKey::Block(b.id.clone());
    for l in &mut lines {
        if l.left.is_empty() && l.right.is_empty() {
            continue;
        }
        if l.key.as_ref() != Some(&head) {
            l.parents.push(b.name.clone());
        }
        // A card's line (not its agent's own row) is under that agent too.
        if let Some(LineKey::Agent(_, a)) = &l.key
            && l.label.is_none()
            && let Some(agent) = b.agents.iter().find(|x| &x.id == a)
        {
            l.parents.push(agent.label().to_owned());
        }
        if let Some(p) = b.nest.project() {
            l.parents.insert(0, p.to_owned());
        }
    }
    out.extend(indented(lines, by));
}

/// The name a block's head shows: `⑂ name` under its project's heading when it is
/// a worktree's, `project ⑂ name` joined to its project.
fn head_name(g: Glyphs, b: &Block) -> String {
    let wt = g.kind(EntityKind::Worktree);
    match &b.nest {
        Nest::Top
        | Nest::Under {
            worktree: false, ..
        } => b.name.clone(),
        Nest::Under { worktree: true, .. } => format!("{wt} {}", b.name),
        Nest::Joined { project } => format!("{project} {wt} {}", b.name),
    }
}

/// After the name of a block whose lineage is inferred ([`Block::inferred`]), dim.
/// Added where the name is drawn ([`name_segs`]); never part of the name.
const INFERRED: &str = " ~";

/// The columns the inferred mark takes after `b`'s name.
fn mark_width(b: &Block) -> usize {
    if b.inferred { INFERRED.width() } else { 0 }
}

/// The columns `b`'s whole head name takes, its inferred mark included.
fn head_width(g: Glyphs, b: &Block) -> usize {
    head_name(g, b).width() + mark_width(b)
}

/// The head's name in `room` columns: a joined block's project gives way first
/// (`⑂ api-docs-sync` for `api ⑂ api-docs-sync`), so the session's own name stays
/// whole where it can. The breadcrumb and the header above still say whose it is.
fn head_name_in(g: Glyphs, b: &Block, room: usize) -> String {
    // The inferred mark keeps its cells: the name gives way before it does.
    let room = room.saturating_sub(mark_width(b));
    let full = head_name(g, b);
    let name = match &b.nest {
        Nest::Joined { .. } if full.width() > room => {
            format!("{} {}", g.kind(EntityKind::Worktree), b.name)
        }
        _ => full,
    };
    if b.inferred && name.width() > room {
        cut(&name, room)
    } else {
        name
    }
}

/// A head's `name` ([`head_name_in`]) as pieces: a joined block's `project ⑂` is
/// parent context, muted like a header's; the session's own name keeps `tone`.
fn name_segs(g: Glyphs, b: &Block, name: String, tone: Tone) -> Vec<Seg> {
    let mut out = vec![seg(name.clone(), tone)];
    if let Nest::Joined { project } = &b.nest {
        let parent = format!("{project} {} ", g.kind(EntityKind::Worktree));
        if let Some(own) = name.strip_prefix(&parent) {
            out = vec![seg(parent.clone(), Tone::Muted), seg(own.to_owned(), tone)];
        }
    }
    if b.inferred {
        out.push(seg(INFERRED, Tone::Muted));
    }
    out
}

/// The columns a row's left part has in a body `w` wide with `right` on it: the
/// cursor's bar and the gap before the right part taken out.
fn room_of(w: usize, right: &[Seg]) -> usize {
    let rw: usize = right.iter().map(|s| s.text.width()).sum();
    w.saturating_sub(1 + rw + usize::from(rw > 0))
}

/// A project's heading line, over its sessions ([`Nest::Under`]): the project's
/// glyph where a session's fold glyph goes, after the cursor bar's column, so its
/// name starts in the column its sibling sessions' names do. A label: no cursor
/// stop, no click target, no fold glyph (it never folds).
fn heading_line(g: Glyphs, project: &str, cached: bool) -> NavLine {
    NavLine {
        left: vec![
            seg(" ", Tone::Plain),
            seg(
                format!("{} ", g.kind(EntityKind::Project)),
                mark_tone(g.kind_color(EntityKind::Project)),
            ),
            seg(
                project.to_owned(),
                if cached { Tone::Muted } else { Tone::Plain },
            ),
        ],
        label: Some((2, 0)),
        ..NavLine::default()
    }
}

fn block_body(nav: &Nav, g: Glyphs, b: &Block, w: usize, out: &mut Vec<NavLine>) {
    let now = nav.now();
    let key = LineKey::Block(b.id.clone());
    let state = b.rolled_state();
    let glyph = |s: Option<State>| s.map_or(" ", |s| g.state(s));
    let tone = |s: Option<State>| s.map_or(Tone::Muted, Tone::Live);
    if nav.dense() {
        // One row: glyph, name, agent (+N), age.
        let mut right = Vec::new();
        // What the row rolls up: the agent that needs you (blocked, error, done not
        // seen), its state and its age; else a count of its windows. Silent, working
        // and idle never roll up ([`tde_core::rollup`]).
        let lead = b.rolled_lead();
        if b.gone {
            // A leftover: what to do with it, not who ran in it. Never `claude gone`.
            let age = age_of(now, b.changed_at);
            let word = gone_word(2 + head_width(g, b), age.width() + 1, w);
            let mut left = vec![seg("  ", Tone::Muted), seg(head_name(g, b), Tone::Muted)];
            if b.inferred {
                left.push(seg(INFERRED, Tone::Muted));
            }
            out.push(NavLine {
                left,
                right: vec![seg(format!("{word} {age:>3}"), Tone::Muted)],
                key: Some(key.clone()),
                hit: Some(Hit::Line(key)),
                spots: Vec::new(),
                label: Some((1, 0)),
                parents: Vec::new(),
                wash: false,
            });
            return;
        }
        let count = (!b.cached() && lead.is_none())
            .then(|| b.rollup().count_text())
            .flatten()
            .filter(|_| b.session);
        // The agent stays on the row, after the count: `1 pane · claude`, so a session
        // with an agent never reads as a bare shell.
        let (what, program_only) = match (lead, count) {
            (Some(a), _) => (Some(a.program.clone()), None),
            (None, Some(c)) => match b.lead() {
                Some(a) => (
                    Some(format!("{c} · {}", a.program)),
                    Some(a.program.clone()),
                ),
                None => (Some(c), None),
            },
            (None, None) => (None, None),
        };
        let has_what = what.is_some();
        if let Some(w) = what {
            right.push(seg(w, Tone::Muted));
        }
        let mark = host_mark(nav, g, b);
        let at_mark = right.len();
        if let Some(m) = &mark {
            right.push(seg(format!(" {m}"), Tone::Muted));
        }
        let age = age_of(now, lead.map_or(b.changed_at, |a| a.changed_at));
        if !age.is_empty() {
            right.push(seg(format!(" {age:>3}"), Tone::Plain));
        }
        // Too narrow for all of it: the session's name first (story
        // tde-nav-density). The count goes first, then the agent's program, then
        // the host's name shortens to its end after its sign (`⋯ …t-c`, which host
        // still told apart), then a joined project's name before the worktree's,
        // then the host's sign; the state, its word and the age stay.
        let full = head_name(g, b);
        let fits = |name: &str, r: &[Seg]| 2 + name.width() + mark_width(b) <= room_of(w, r);
        let mut at_mark = mark.is_some().then_some(at_mark);
        // Too narrow: the count goes first and the agent stays (it is the more useful
        // signal), then the agent too.
        if let (true, Some(p)) = (has_what && !fits(&full, &right), program_only) {
            right[0].text = p;
        }
        if has_what && !fits(&full, &right) {
            right.remove(0);
            at_mark = at_mark.map(|m| m - 1);
        }
        if let (Some(m), Some(sign)) = (at_mark, mark.as_deref().and_then(|m| m.split(' ').next()))
            && !fits(&full, &right)
        {
            right[m].text = format!(" {sign}");
            // The columns left beside the whole name and ` ⋯`. The hint's ladder:
            // `⋯ …st-c`, `⋯ …t-c`, `⋯ …c` after a space (which may take the space
            // before the sign too; the line's own gap is still between them), then,
            // as a last resort, the host's last character against the sign, `⋯c`.
            // The sign goes alone only where not even that fits.
            let spare = room_of(w, &right).saturating_sub(2 + full.width() + mark_width(b));
            let host = b.host.to_string();
            let end = host_end(&host);
            if let Some(hint) = spare.checked_sub(1).and_then(|r| host_hint(&host, r)) {
                right[m].text = format!(" {sign} {hint}");
            } else if let Some(hint) = host_hint(&host, spare) {
                right[m].text = format!("{sign} {hint}");
            } else if let Some(end) = end.as_ref().filter(|e| e.width() <= spare) {
                right[m].text = format!(" {sign}{end}");
            } else if let Some(end) = end.as_ref().filter(|e| e.width() <= spare + 1) {
                right[m].text = format!("{sign}{end}");
            }
        }
        let name = head_name_in(g, b, room_of(w, &right).saturating_sub(2));
        if let Some(m) = at_mark
            && !fits(&name, &right)
        {
            right.remove(m);
        }
        let name_tone = if b.cached() { Tone::Muted } else { Tone::Plain };
        out.push(NavLine {
            left: std::iter::once(seg(format!("{} ", glyph(state)), tone(state)))
                .chain(name_segs(g, b, name, name_tone))
                .collect(),
            right,
            key: Some(key.clone()),
            hit: Some(Hit::Line(key)),
            spots: Vec::new(),
            label: Some((1, 0)),
            parents: Vec::new(),
            wash: b.needs_you(),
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
        let right = vec![seg(
            format!(
                "{word}{}{}",
                age_of(now, b.changed_at),
                mark.map(|m| format!(" · {m}")).unwrap_or_default()
            ),
            Tone::Muted,
        )];
        let name = head_name_in(g, b, room_of(w, &right).saturating_sub(2));
        let name_tone = if b.cached() { Tone::Muted } else { Tone::Plain };
        out.push(NavLine {
            left: std::iter::once(seg(format!("{} ", glyph(state)), tone(state)))
                .chain(name_segs(g, b, name, name_tone))
                .collect(),
            right,
            key: Some(key.clone()),
            hit: Some(Hit::Line(key.clone())),
            spots: Vec::new(),
            label: Some((1, 0)),
            parents: Vec::new(),
            wash: b.needs_you(),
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
    let mut left = vec![seg(format!("{fold} "), Tone::Muted)];
    let mut right = Vec::new();
    if nav.here(b) {
        right.push(seg("◀ here", Tone::Accent));
    } else if b.gone {
        // Every pane in it is in a removed worktree: a leftover to close, whatever
        // its agents last said. The name says which, so it stays whole.
        let age = age_of(now, b.changed_at);
        let word = gone_word(2 + head_width(g, b), age.width() + 1, w);
        right.push(seg(format!("{word} {age}"), Tone::Muted));
    } else if phone {
        // Under a host header the host is said once, by the header.
        if !nav.lens().group_by.contains(&Level::Host) {
            right.push(seg(format!("{} ", b.host), Tone::Muted));
        }
        // The age of the agent that most needs you, as condensed rows show it.
        let at = b.rolled_lead().map_or(b.changed_at, |a| a.changed_at);
        right.push(seg(age_of(now, at), Tone::Plain));
    } else if !open {
        if b.rolled_lead().is_some() {
            right.push(seg(format!("{} ", glyph(state)), tone(state)));
            right.push(seg(age_of(now, b.changed_at), Tone::Plain));
        } else {
            right.push(seg(age_of(now, b.changed_at), Tone::Muted));
        }
    }
    // Nothing in it rolls up: what it holds, as a count of the level beneath.
    let panes = (!open && b.rolled_lead().is_none())
        .then(|| b.rollup().count_text())
        .flatten()
        .map(|c| format!(" · {c}"));
    let room = room_of(w, &right).saturating_sub(2 + panes.as_ref().map_or(0, |p| p.width()));
    left.extend(name_segs(
        g,
        b,
        head_name_in(g, b, room),
        if b.gone { Tone::Muted } else { Tone::Plain },
    ));
    if let Some(p) = panes {
        left.push(seg(p, Tone::Muted));
    }
    out.push(NavLine {
        left,
        right,
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        spots: vec![(0, 2, Hit::Fold(b.id.clone()))],
        label: Some((1, 0)),
        parents: Vec::new(),
        wash: !open && b.needs_you(),
    });
    if phone {
        // The second line of the tap target: who is in it and how it is.
        let what = match b.rolled_lead() {
            Some(a) => format!("{} · {}", a.program, agent_word(a)),
            // A count of what it holds, as the head says it.
            None if !b.agents.is_empty() => b
                .rollup()
                .count_text()
                .unwrap_or_else(|| "no pane".to_owned()),
            // What its panes run, since the head already counts them.
            None => {
                let cmds: Vec<String> = b
                    .panes
                    .iter()
                    .filter(|p| p.command.is_some() || nav.data.shells.contains_key(&p.id))
                    .map(|p| pane_words(p, nav.data.shells.get(&p.id)))
                    .collect();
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
        let shell = nav.data.shells.get(&p.id);
        let (glyph, tone) = pane_mark(g, p, shell);
        let words = pane_words(p, shell);
        let mut left = vec![
            seg("  ".to_owned(), Tone::Muted),
            seg(format!("{glyph} "), tone),
        ];
        // Its name first when it has one of its own (a Rex block's label, a tmux
        // window someone named): what `R` renames, read from the multiplexer.
        match pane_name(p, &words) {
            Some(name) => {
                left.push(seg(name.to_owned(), Tone::Plain));
                left.push(seg(format!(" · {words}"), Tone::Muted));
            }
            None => left.push(seg(words, Tone::Muted)),
        }
        // Padded by an agent row's age slot, so the words line up with theirs.
        let right = if p.gone {
            vec![seg(format!("{GONE}    "), Tone::Muted)]
        } else {
            Vec::new()
        };
        out.push(NavLine {
            left,
            right,
            key: Some(key.clone()),
            hit: Some(Hit::Line(key.clone())),
            spots: Vec::new(),
            label: Some((2, 1)),
            parents: Vec::new(),
            wash: false,
        });
    }
    if phone {
        blank(out);
    }
}

/// A host's name in `w` columns, for a row too narrow for all of it: its end, which
/// tells hosts of one fleet apart (`host-c` from `host-d`, `web-01` from `web-02`).
/// Its first label (`my-host` of `my-host.example`), else that label cut from the
/// left, always led by `…` (`…t-c`). `None` under two columns: `…` and one more.
fn host_hint(host: &str, w: usize) -> Option<String> {
    let label = host.split('.').next().unwrap_or(host);
    if label.width() <= w {
        return Some(label.to_owned());
    }
    // One form when cut, always led by `…`: a bare end (`c`) reads as a key.
    (w >= 2).then(|| cut_left(label, w))
}

/// A host's last character (`c` of `host-c`): the last resort of a host's hint,
/// set against its sign (`⋯c`) where not even `…c` fits.
fn host_end(host: &str) -> Option<String> {
    let label = host.split('.').next().unwrap_or(host);
    label.chars().last().map(String::from)
}

/// Where a cached row's host stands, for a lens with no host header to say it:
/// `⋯ host-c` (loading) or `✗ host-d` (down).
fn host_mark(nav: &Nav, g: Glyphs, b: &Block) -> Option<String> {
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

fn agent_lines(nav: &Nav, g: Glyphs, b: &Block, a: &Agent, w: usize, out: &mut Vec<NavLine>) {
    // The agent that needs you (blocked or in error) is on the wash, its card too.
    let needs = a.needs_you() && !b.cached() && !a.gone;
    let now = nav.now();
    let key = LineKey::Agent(b.id.clone(), a.id.clone());
    let st = a.state;
    // An agent in a removed worktree is a leftover: dim, and said in words.
    let word = agent_word(a);
    let tone = if a.gone {
        Tone::Muted
    } else {
        st.map_or(Tone::Muted, Tone::State)
    };
    let mut right = Vec::new();
    if !word.is_empty() {
        right.push(seg(format!("{word} "), tone));
    }
    right.push(seg(
        format!("{:>3}", age_of(now, a.changed_at)),
        if a.gone { Tone::Muted } else { Tone::Plain },
    ));
    let mut left = vec![
        // No state glyph: its last state is not what it is now.
        seg(
            format!("  {} ", st.filter(|_| !a.gone).map_or(" ", |s| g.state(s))),
            if a.gone {
                tone
            } else {
                st.map_or(Tone::Muted, Tone::Live)
            },
        ),
        {
            let (glyph, color) = g.named_agent_mark(&a.program);
            seg(format!("{glyph} "), mark_tone(color))
        },
    ];
    // The name, whole when the row has room for it, else cut after a word: then
    // the line under the row says it all (story tde-agent-session-name). The
    // program, short, stays whole.
    let label = a.label();
    let room = row_room(&left, &right, w);
    let whole = a.name.is_none() || label.width() <= room;
    left.push(seg(
        if whole {
            label.to_owned()
        } else {
            cut_name(label, room)
        },
        if a.gone { Tone::Muted } else { Tone::Plain },
    ));
    // What it works on, after the name. Cut to the room the row has, and left
    // out when too little of it would show: `claude…` would read as a cut program.
    // A title that only repeats a whole name is left out; under a cut name, the
    // title, or the name itself, goes whole on the line under the row.
    let repeats = |t: &&str| a.name.as_deref().is_some_and(|n| repeats_name(t, n));
    let title = a.title.as_deref().filter(|t| !repeats(t));
    let inline = title
        .filter(|_| whole)
        .and_then(|t| title_in(t, &left, &right, w));
    let titled = inline.is_some();
    if let Some(t) = inline {
        left.push(seg(t, Tone::Muted));
    }
    out.push(NavLine {
        left,
        right,
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        spots: Vec::new(),
        label: Some((1, 1)),
        parents: Vec::new(),
        wash: needs,
    });
    // The card is indented four columns past the cursor's bar.
    let inner = w.saturating_sub(5);
    let sub = |text: String, tone: Tone| NavLine {
        left: vec![seg("    ", Tone::Plain), seg(text, tone)],
        key: Some(key.clone()),
        hit: Some(Hit::Line(key.clone())),
        wash: needs,
        ..NavLine::default()
    };
    // In the default 34-column nav the icon, the state word and the age leave a
    // title no room on the row: it gets a line of its own, so agents of one
    // program stay told apart.
    // A name cut on the row is said whole under it, wrapped (a name the user set
    // with `/rename` included, whatever the pane's title says); the title, when it
    // says something else, on the line after.
    if !whole && let Some(name) = a.name.as_deref() {
        for l in wrap(name, inner, NAME_LINES) {
            out.push(sub(l, Tone::Plain));
        }
    }
    if !titled && let Some(t) = title.and_then(|t| cut_title(t, inner)) {
        out.push(sub(t, Tone::Muted));
    }
    if st == Some(State::Blocked) {
        if nav.answering(a) {
            // The arrow goes first when the row is narrow: the words stay whole.
            let text = if "answering in the pane →".width() <= inner {
                "answering in the pane →"
            } else {
                "answering in the pane"
            };
            out.push(sub(text.to_owned(), Tone::Accent));
            return;
        }
        let c = nav.card_of(a);
        let phase = if c.kind != CardKind::Secret && nav.unread(a) {
            crate::card::Phase::Unread
        } else if c.kind != CardKind::Secret && !nav.choices_read(a) {
            crate::card::Phase::Reading
        } else {
            crate::card::Phase::Open
        };
        let jump = nav.keys().hint(NavAction::Jump).unwrap_or_default();
        let reply = nav.keys().hint(NavAction::Reply).unwrap_or_default();
        let replying = matches!(nav.input(), Some(Input::Reply { agent, .. }) if agent == &a.id);
        let mut parts = crate::card::hint(&crate::card::HintFor {
            card: &c,
            phase: &phase,
            reach: nav.reach(),
            armed: nav.armed().is_some_and(|(id, _)| id == &a.id),
            insert: false,
            replying,
            keys: (&jump, &reply),
        });
        // The parts that fit, the last ones going first.
        while parts.len() > 1 && parts.join(" · ").width() > inner {
            parts.pop();
        }
        let hint = parts.join(" · ");
        let q = c.question.clone();
        // The question, with the hint on its line when it fits (SurfWorkspace).
        if c.choices.is_empty() && q.width() + 2 + hint.width() <= inner {
            out.push(NavLine {
                left: vec![seg("    ", Tone::Plain), seg(q, Tone::Plain)],
                right: vec![seg(hint.clone(), Tone::Muted)],
                key: Some(key.clone()),
                hit: Some(Hit::Line(key.clone())),
                wash: needs,
                ..NavLine::default()
            });
        } else {
            for l in question_rows(&q, inner, c.kind == CardKind::Approval) {
                out.push(sub(l, Tone::Plain));
            }
            if c.choices.is_empty() {
                out.push(sub(hint.clone(), Tone::Muted));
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
            out.push(sub(hint, Tone::Muted));
        }
        return;
    } else if nav.cursor() == Some(&key) && !b.cached() && st == Some(State::Silent) {
        // Nothing to answer: what to act on, in one line (the portal's silent
        // card). The row above says the glyph, the program, `silent` and the age;
        // what it last said is in the preview float. When that ends in a question
        // the card says so, never the question itself: answer text stays out of
        // the rows.
        let jump = nav.keys().hint(NavAction::Jump).unwrap_or_default();
        let peek = nav.keys().hint(NavAction::Peek).unwrap_or_default();
        let room = w.saturating_sub(4);
        let asked = matches!(
            nav.said(&a.id),
            Some(crate::talk::Said::Text(t)) if crate::peek::asks(t)
        );
        // Asked: a reply answers it, and the float is the only place its question
        // shows, so `peek` outlasts the long word.
        let reply = nav.keys().hint(NavAction::Reply).unwrap_or_default();
        let (long, short, act) = if asked {
            ("asked a question", "asked", format!(" · {reply} reply"))
        } else {
            ("no output", "no output", String::new())
        };
        let mut tries = Vec::new();
        if !nav.peek_open() {
            for word in [long, short] {
                tries.push(format!("{word}{act} · {jump} jump · {peek} peek"));
            }
            for word in [long, short] {
                tries.push(format!("{word} · {jump} jump · {peek} peek"));
            }
        }
        for word in [long, short] {
            tries.push(format!("{word}{act} · {jump} jump"));
        }
        tries.push(format!("{short} · {jump} jump"));
        let text = tries
            .into_iter()
            .find(|t| t.width() <= room)
            .unwrap_or_else(|| format!("{short} · {jump}"));
        out.push(sub(text, Tone::Muted));
    }
    if nav.phone()
        && nav.cursor() == Some(&key)
        && !matches!(st, Some(State::Blocked | State::Silent))
    {
        // The cursor's row only: its hints. Other rows reserve no line for them.
        out.push(sub(
            format!(
                "{} jump · {} reply · {} peek",
                nav.keys().hint(NavAction::Jump).unwrap_or_default(),
                nav.keys().hint(NavAction::Reply).unwrap_or_default(),
                nav.keys().hint(NavAction::Peek).unwrap_or_default()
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
        let armed = nav.armed() == Some((&a.id, ch.key));
        let t = if armed {
            crate::card::press_again(ch)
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
