//! `tde nav`: the nav sidebar (surface P1, decisions 37, 38, 42).
//!
//! The nav reads this machine on a worker thread every few seconds: the
//! multiplexer's sessions and panes, and the agents in them from the status log
//! (their state, what they are blocked on, and whether the user has seen a result).
//! Focus comes from the multiplexer through a handle of its own. Jumps and replies go
//! through the live bridge, the portal's path, and type into a pane as argv
//! (`tmux send-keys -l`, `rex send`), never through a shell.
//!
//! `--toggle` is what `prefix a n` runs (`tde keys export`): it closes the nav in
//! the client's tmux window, or opens one beside the panes (in a layout's nav slot,
//! when a layout with one is applied there).

use std::collections::{BTreeMap, HashSet};
use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::conversations::SessionName;
use tde_adapters::fake::{FAKE_MOVED_ON_AGENT, FAKE_MOVED_ON_MESSAGE, FAKE_NOW, FAKE_SLOW_AGENT};
use tde_adapters::mux::{self, Env, MuxBridge};
use tde_adapters::{Adapter, Fake, LocalHost, Runner, SystemRunner};
use tde_core::history_state::HistoryMarks;
use tde_core::{
    Config, Detail, EntityKind, Graph, HostId, Item, ItemId, LinkKind, MuxActions, MuxKind,
    Profile, ProfileFilter,
};
use tde_store::{EventLog, Statuses, Timeouts};
use tde_tui::attach::ProcessAttacher;
use tde_tui::card::Blocked;
use tde_tui::nav::{Nav, NavData, NavKeys, NavSource, find_lens};
use tde_tui::peek::PeekMode;
use tde_tui::preview::PreviewState;
use tde_tui::{Look, NavDriver, Options, RecordingMux};

use crate::project::PreviewSource;
use crate::split;
use crate::stagger::{FakeDelay, Stagger};
use crate::{ProfileArg, local_with, unix_now};

/// Which side of the window `--toggle` opens the nav on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Side {
    /// The left edge (the default).
    #[default]
    Left,
    /// The right edge.
    Right,
}

#[derive(Debug, Args)]
pub struct NavArgs {
    /// The lens: its name, or its first word (`host`, `status`, `repo`, `group`).
    /// `work-item` is the dashboard's lens of its own; `work-item-session` is named
    /// in full. `L` or `:lens` switches. Defaults to `repo-worktree`: projects, then
    /// their worktrees.
    #[arg(long, value_name = "NAME")]
    lens: Option<String>,
    /// Start condensed: one row per session, grouped by the lens. `z` switches.
    /// Without it, `nav.start` in the config decides (default `full`).
    #[arg(long, conflicts_with_all = ["full", "no_dense"])]
    dense: bool,
    /// Start full (session blocks, cards, last output) even when `nav.start` in the
    /// config says `condensed`. `z` switches.
    #[arg(long)]
    no_dense: bool,
    /// The phone's layout (decision 37): the whole screen, two-line rows to tap.
    /// Never condensed, whatever `nav.start` says.
    #[arg(long)]
    full: bool,
    /// The side of the window `--toggle` opens the nav on.
    #[arg(long, value_enum, default_value = "left")]
    side: Side,
    /// Close the nav in this tmux window, or open it if there is none. What the
    /// `prefix a n` bind from `tde keys export` runs.
    #[arg(long, conflicts_with_all = ["fake", "full", "dense", "no_dense"])]
    toggle: bool,
    /// The client that pressed the key: tmux `#{client_name}`, Rex
    /// `ctx.client_id`. The nav follows and acts for it; with --toggle or --back,
    /// the window it opens in or the pane it goes back to is that client's.
    #[arg(long, value_name = "NAME")]
    client: Option<String>,
    /// With `nav.every_window`: open a nav in each window of this multiplexer
    /// (`tmux` or `rex`) that has never had one. Internal: the daemon runs it when
    /// a window appears, and again later while it exits 3 (a window left without
    /// a nav). With `--fake` (the demo), a nav it opens in a pane of its own shows
    /// the sample data; one it opens in a layout's slot runs as that layout says.
    #[arg(
        long,
        hide = true,
        value_name = "MUX",
        conflicts_with_all = ["toggle", "back", "follow", "full", "dense", "no_dense", "client"]
    )]
    fill: Option<String>,
    /// Go back to the nav the last go (`o`) left: switch the client to its pane.
    #[arg(long, conflicts_with_all = ["toggle", "fake", "full", "dense", "no_dense", "follow"])]
    back: bool,
    /// Run the preview float's follower, driven through this order file by the nav
    /// that opened it. Internal: the nav starts it.
    #[arg(
        long,
        hide = true,
        value_name = "PATH",
        conflicts_with_all = ["toggle", "fake", "client"]
    )]
    follow: Option<std::path::PathBuf>,
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    #[command(flatten)]
    delay: FakeDelay,
    /// How many colors the terminal draws: 256 (the minimum) or truecolor. At 256 a
    /// `#rrggbb` theme color is sent as the nearest palette slot; at truecolor as it
    /// is. Default: asked of tmux inside tmux, else guessed from COLORTERM.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
}

/// One [`PreviewSource`] behind every pane's preview state.
#[derive(Debug, Clone)]
pub(crate) struct Shared(pub(crate) Arc<PreviewSource>);

impl tde_tui::Previews for Shared {
    fn project(&self, path: &str) -> tde_core::ProjectPreview {
        self.0.project(path)
    }

    fn screen(&self, target: &ItemId) -> Result<String, String> {
        self.0.screen(target)
    }

    fn command(&self, argv: &[String]) -> Result<String, String> {
        self.0.command(argv)
    }
}

/// The tmux pane option that marks a pane as running the nav, for `--toggle`.
pub(crate) const MARK: &str = tde_core::marks::NAV;

/// The sample data: the nav boards' hosts, sessions and agents, at the sample clock.
pub(crate) struct FakeSource {
    pub(crate) filter: ProfileFilter,
    /// The config's actions, for the sample's suggestions (`on:`).
    pub(crate) actions: Vec<tde_core::custom_actions::ActionDef>,
    /// When the first snapshot arrives (`--fake-delay`).
    pub(crate) stagger: Stagger,
}

impl NavSource for FakeSource {
    fn run_action(&self, name: &str, target: &ItemId) -> Result<String, String> {
        Ok(format!(
            "would run tde run {name} --target {target} (sample data)"
        ))
    }

    fn snapshot(&self) -> Result<NavData, String> {
        self.stagger.wait(0);
        let mut data = fake_data(self.filter)?;
        data.suggestions = crate::suggest::sample(&self.actions);
        Ok(data)
    }

    fn blocked_on(&self, agent: &ItemId) -> tde_tui::card::Read {
        fake_blocked_on(Fake::sample(), agent, false)
    }

    fn state_of(&self, agent: &ItemId) -> Result<Option<tde_core::State>, String> {
        let items = Fake::sample().snapshot().map_err(|e| e.to_string())?;
        Ok(items
            .into_iter()
            .find(|i| &i.id == agent)
            .and_then(|i| i.state))
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }
}

/// The sample nav data: what `tde nav --fake` shows, and what `tde status --fake`
/// counts `? N need you` from, so the two agree.
pub(crate) fn fake_data(filter: ProfileFilter) -> Result<NavData, String> {
    let items = Fake::sample().snapshot().map_err(|e| e.to_string())?;
    let graph = Graph::build(items).map_err(|e| e.to_string())?.view(filter);
    // The sample's conversations, their answers cut as a store's read cuts them.
    let (runs, talks) = tde_tui::talk::sample(FAKE_NOW);
    let agents = crate::lineage::agent_sessions(&runs);
    let spawned_by = tde_core::spawn::resolve(
        &graph,
        &HostId::new("host-a"),
        &tde_adapters::fake::sample_spawns(),
        &BTreeMap::new(),
        &agents,
    );
    let talks = talks
        .into_iter()
        .map(crate::conversation::as_stored)
        .collect();
    Ok(NavData {
        graph,
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        talked: runs.keys().cloned().collect(),
        runs,
        talks,
        spawned_by,
        // The mockup's `blocked on you today 1h 10m`.
        blocked_today: Some(70 * 60),
        ..NavData::default()
    })
}

/// The unix time the local day began at, `now` being within it. The zone is read
/// once: the snapshot asks on every refresh, and a bad zone file warns on a terminal
/// the dashboard owns.
pub(crate) fn local_day_start(now: i64) -> i64 {
    static ZONE: std::sync::OnceLock<tde_core::tz::TzZone> = std::sync::OnceLock::new();
    let zone = ZONE.get_or_init(|| tde_core::tz::local().0);
    let today = tde_core::daterange::from_epoch(zone, now).date;
    tde_core::daterange::to_epoch(zone, tde_core::daterange::LocalDateTime::midnight(today))
}

/// This machine.
pub(crate) struct LiveSource {
    pub(crate) config: Config,
    pub(crate) filter: ProfileFilter,
    pub(crate) host: Option<HostId>,
    /// A multiplexer handle of the worker's own, for focus.
    pub(crate) focus: Option<Arc<dyn mux::Mux + Send + Sync>>,
    /// The conversations last read, the programs whose stores they came from and
    /// when ([`TalkCache`]). None where nothing shows what an agent last said (the
    /// dashboard): no store is read.
    pub(crate) talks: Option<TalkCache>,
    /// The agent under the nav's cursor ([`NavSource::set_cursor`]).
    pub(crate) cursor: std::sync::Mutex<Option<ItemId>>,
    /// For the status line in the nav's footer (`nav.status_line`): the config
    /// file, which ticket commands resolve against, and the pane last focused
    /// outside the nav, which the line keeps while focus is on the nav. None where
    /// no line is drawn.
    pub(crate) status: Option<(std::path::PathBuf, std::sync::Mutex<Option<ItemId>>)>,
    /// What each snapshot says of the multiplexer, for the keys' bridge
    /// ([`SnappedBridge`]).
    pub(crate) seen: Option<SeenMux>,
    /// The config file `:run` hands to `tde run` ([`crate::run_action::launch`]).
    /// None where no line runs actions.
    pub(crate) run_from: Option<std::path::PathBuf>,
    /// The ticket sources' lists, added to each snapshot as work items (the
    /// dashboard). None where no work item is added.
    pub(crate) work: Option<crate::dash::LiveWork>,
}

/// An agent whose conversation is read: its status key, its program, and its turn
/// (`since`) and start, which a kept read must come after to stand for it.
type Want = (String, String, i64, i64);

/// How long a kept read stands before the stores are read again: a done event can
/// land before its program writes the final answer, and the previous turn's text
/// must not stay pinned.
pub(crate) const TALK_TTL: i64 = 30;

/// How long a read that reported warnings stands: a store that failed is tried
/// again soon, but not on every tick.
pub(crate) const WARNED_TTL: i64 = 5;

/// What [`TalkCache::get`] reads: the conversations, and what it could not read.
pub(crate) type TalkRead = (Vec<tde_tui::talk::Talk>, Vec<String>);

/// The conversations the nav read last, the programs whose stores it read and when.
/// The stores are read again only when a wanted agent's program was not read, when
/// a wanted agent's turn or start is not older than the read, or after [`TALK_TTL`]
/// ([`WARNED_TTL`] when the read warned): never on every tick, and never because
/// the cursor moved to another agent of a program already read.
#[derive(Debug, Default)]
pub(crate) struct TalkCache(std::sync::Mutex<Option<Kept>>);

/// A kept read: the programs whose stores it read, when, the conversations and the
/// warnings.
#[derive(Debug)]
struct Kept {
    programs: std::collections::BTreeSet<String>,
    at: i64,
    read: TalkRead,
}

impl TalkCache {
    /// The conversations for `wants` at `now`, and the warnings to show. The last
    /// read stands when it read every wanted program's store, is younger than its
    /// time to live, and came after each wanted agent's turn and start: then a
    /// cursor moving between agents, or off them, reads nothing, unless it brings a
    /// program not read yet or an agent with a newer turn. Else `read` of the wanted
    /// programs. Nothing wanted reads nothing and keeps the last read. A kept read's
    /// warnings are said again on every hit, so they last as long as the read.
    pub(crate) fn get(
        &self,
        wants: Vec<Want>,
        now: i64,
        read: impl FnOnce(&std::collections::BTreeSet<String>) -> TalkRead,
    ) -> TalkRead {
        let mut last = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if wants.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let programs: std::collections::BTreeSet<String> =
            wants.iter().map(|w| w.1.clone()).collect();
        if let Some(k) = last.as_ref() {
            let ttl = if k.read.1.is_empty() {
                TALK_TTL
            } else {
                WARNED_TTL
            };
            let covers = programs.is_subset(&k.programs)
                && now - k.at < ttl
                // Strictly after: in whole seconds, a read in the second of the done
                // event may have come before the final answer was written.
                && wants.iter().all(|w| k.at > w.2 && k.at > w.3);
            if covers {
                return k.read.clone();
            }
        }
        let got = read(&programs);
        *last = Some(Kept {
            programs,
            at: now,
            read: got.clone(),
        });
        got
    }
}

/// The agents whose conversations are read: those done and not seen (which `]a` lands
/// on) or silent (whose card says what they last said), and the agent under the cursor, `cursor`
/// on `host`, whatever its state, since the preview float shows what it last
/// said. Any other agent asks for no read. With no cursor (the float is closed)
/// [`live_data`] reads no store at all.
pub(crate) fn talk_wants(
    statuses: &Statuses,
    now: i64,
    t: Timeouts,
    cursor: Option<(&HostId, &ItemId)>,
) -> Vec<Want> {
    statuses
        .iter()
        .filter(|(_, s)| s.phase != tde_store::Phase::Ended)
        .filter(|(key, s)| {
            matches!(
                s.attention(now, t),
                tde_core::Attention::DoneUnseen | tde_core::Attention::Silent
            ) || cursor.is_some_and(|(h, a)| &Statuses::agent_id(h, key, s) == a)
        })
        .map(|(key, s)| (key.to_owned(), s.agent.clone(), s.since, s.started))
        .collect()
}

impl NavSource for LiveSource {
    fn run_action(&self, name: &str, target: &ItemId) -> Result<String, String> {
        let Some(path) = &self.run_from else {
            return Err(format!(":run {name}: actions do not run from here"));
        };
        crate::run_action::launch(path, name, target.as_str(), false)
    }

    fn run_suggested(&self, s: &tde_tui::nav::Suggestion) -> Result<String, String> {
        let Some(path) = &self.run_from else {
            return Err(format!("{}: actions do not run from here", s.action));
        };
        let launched = crate::run_action::launch(path, &s.action, s.target.as_str(), false)?;
        crate::suggest::mark_seen(s);
        Ok(launched)
    }

    fn snapshot(&self) -> Result<NavData, String> {
        let mut problems = Vec::new();
        let found =
            local_with(&self.config, &mut |w| problems.push(w)).map_err(|e| format!("{e:#}"));
        if let Some(seen) = &self.seen {
            note_mux(
                seen,
                found
                    .as_ref()
                    .map(|f| f.mux.is_some())
                    .map_err(String::as_str),
            );
        }
        let found = found?;
        // A daemon answers but does not serve this nav's server: say so on every
        // snapshot, after any other problem (the status line shows the first),
        // rather than poll the multiplexer unseen.
        if let Some(line) = found
            .mux
            .as_ref()
            .and_then(|m| crate::panes::polling(m.kind()))
        {
            problems.push(line);
        }
        let mut items = found.items;
        if let Some(work) = &self.work {
            work.add(&mut items, &mut problems);
        }
        // The nav's own pane is where you are reading this: not a row. It stays in
        // the snapshot as tde's own (chrome), which no row shows, so a close knows
        // that its session holds this nav and that tmux keeps the session for it.
        if let Some(own) = self.focus.as_ref().and_then(|m| m.own_pane()) {
            for i in items.iter_mut().filter(|i| i.id == own) {
                if let Detail::Pane { chrome, .. } = &mut i.detail
                    && chrome.is_none()
                {
                    *chrome = Some("nav".to_owned());
                }
            }
        }
        let names = crate::conversation::SessionNames::shared();
        let name_of = |p: &str, id: &str| names.get(p, id);
        let mut data = live_data(
            &self.config,
            self.filter,
            self.host.as_ref(),
            items,
            problems,
            Reads {
                talks: self.talks.as_ref(),
                cursor: self
                    .cursor
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
                names: Some(&name_of),
            },
        )?;
        if let Some(path) = &self.run_from {
            crate::suggest::open_auto(path, &mut data.suggestions, unix_now());
        }
        Ok(data)
    }

    fn focus(&self) -> Result<Option<ItemId>, String> {
        let Some(m) = &self.focus else {
            return Ok(None);
        };
        // Focus on the nav's own pane is focus too: you are reading the cards, so
        // none of them is folded to "answering in the pane".
        // From the daemon's tree when it serves this server: no read of the mux.
        crate::panes::focused(
            m.kind(),
            &tde_adapters::mux::Env::from_process(),
            m.own_pane(),
            || m.focused(),
        )
        .map_err(|e| format!("{}: {e}", m.kind()))
    }

    fn blocked_on(&self, agent: &ItemId) -> tde_tui::card::Read {
        blocked_now(agent)
    }

    fn state_of(&self, agent: &ItemId) -> Result<Option<tde_core::State>, String> {
        state_now(agent, timeouts(&self.config))
    }

    fn now(&self) -> i64 {
        unix_now()
    }

    fn bar(&self) -> Result<Option<tde_tui::status_bar::Bar>, String> {
        let Some((config_path, last)) = &self.status else {
            return Ok(None);
        };
        let mut last = last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::status::live_bar(&self.config, config_path, self.filter, Some(&mut last))
            .map(|(mut bar, _)| {
                // The footer offers the suggestion already: the line does not repeat it.
                bar.suggestion = None;
                Some(bar)
            })
            .map_err(|e| format!("{e:#}"))
    }

    fn set_cursor(&self, agent: Option<ItemId>) {
        *self
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = agent;
    }
}

/// A session's name by program and session id ([`name_agents`]).
pub(crate) type NameOf<'a> = dyn Fn(&str, &str) -> Option<SessionName> + 'a;

/// What a snapshot reads from the agents' own stores, beyond the multiplexer and
/// the status log. The nav and the context sidebar read; the status bar, which
/// runs on every `tde status --line`, reads nothing ([`Reads::bar`]).
#[derive(Default)]
pub(crate) struct Reads<'a> {
    /// The conversations of the agents whose rows show what they last said, read
    /// through this ([`TalkCache`]) while `cursor` is on an agent.
    pub(crate) talks: Option<&'a TalkCache>,
    /// The agent under the nav's cursor.
    pub(crate) cursor: Option<ItemId>,
    /// Each agent's session name ([`name_agents`]).
    pub(crate) names: Option<&'a NameOf<'a>>,
}

impl Reads<'_> {
    /// The status bar's: no store is read.
    pub(crate) fn bar() -> Self {
        Self::default()
    }
}

/// This machine's nav data from the items the multiplexer and host reported: the
/// agents of the status log added in their panes, with the status machine's
/// attention and what the user has seen. What the nav shows, and what the status
/// bar counts `? N need you` from, so the two never disagree. What it reads from
/// the agents' stores is what `reads` asks for.
pub(crate) fn live_data(
    config: &Config,
    filter: ProfileFilter,
    host: Option<&HostId>,
    items: Vec<Item>,
    problems: Vec<String>,
    reads: Reads<'_>,
) -> Result<NavData, String> {
    let log = host.map(|h| (h, read_log().map_err(|e| format!("{e:#}"))));
    data_with_log(config, filter, items, problems, &reads, log, history_marks)
}

/// The status log of one host, as [`read_log`] read it.
type HostLog<'a> = (
    &'a HostId,
    Result<(Statuses, Vec<tde_store::Event>), String>,
);

/// [`live_data`] with the host's status log already read (`None` with no host),
/// and History's marks read by `marks` when an agent's run needs them.
fn data_with_log(
    config: &Config,
    filter: ProfileFilter,
    mut items: Vec<Item>,
    mut problems: Vec<String>,
    reads: &Reads<'_>,
    log: Option<HostLog<'_>>,
    marks: fn(&mut Vec<String>) -> HistoryMarks,
) -> Result<NavData, String> {
    let host = log.as_ref().map(|(h, _)| *h);
    let (talk_cache, cursor) = (reads.talks, reads.cursor.clone());
    let mut viewed = HashSet::new();
    let mut attention = BTreeMap::new();
    let mut runs = BTreeMap::new();
    let mut talks = Vec::new();
    let mut sessions = std::collections::BTreeSet::new();
    let mut talked = std::collections::BTreeSet::new();
    let mut shells = BTreeMap::new();
    let mut suggestions = Vec::new();
    let mut blocked_today = None;
    if let Some((host, log)) = log {
        match log {
            Ok((s, events)) => {
                let (now, t) = (unix_now(), timeouts(config));
                let s = resumed(&items, host, &s);
                runs = runs_of(&items, host, &s);
                // Every session the log knows is its own agent's: never guessed for
                // an agent with no id ([`tde_tui::talk::links`]).
                sessions = s
                    .iter()
                    .filter_map(|(_, st)| Some((st.agent.clone(), st.session.clone()?)))
                    .collect();
                // Only the preview float shows what an agent said, and the nav tells
                // the cursor's agent only while it is open: closed, no store is read.
                if let Some(cache) = talk_cache.filter(|_| cursor.is_some()) {
                    let wants = talk_wants(&s, now, t, cursor.as_ref().map(|a| (host, a)));
                    talked = wants
                        .iter()
                        .filter_map(|w| Some(Statuses::agent_id(host, &w.0, s.get(&w.0)?)))
                        .collect();
                    let warnings;
                    (talks, warnings) = cache.get(wants, now, |programs| {
                        let mut warned = Vec::new();
                        let talks =
                            crate::conversation::talks(host, programs, &mut |w| warned.push(w));
                        (talks, warned)
                    });
                    problems.extend(warnings);
                }
                shells = shells_of(&items, host, &s);
                add_agents(&mut items, host, &s, now, t);
                if let Some(name_of) = reads.names {
                    name_agents(&mut items, host, &s, name_of);
                }
                // Recomputed on every snapshot, so on the same wake as the agents.
                suggestions = crate::suggest::live(config, &items, host, &events, now);
                blocked_today = Some(tde_store::blocked::needs_you_seconds(
                    &events,
                    local_day_start(now),
                    now,
                ));
                // The status machine's verdict, silent and done-unseen, for
                // every row; the lens engine takes it as it is.
                attention = s.attention(host, now, t);
                viewed = s.viewed(host);
            }
            Err(e) => problems.push(e),
        }
    }
    let graph = Graph::build(items).map_err(|e| e.to_string())?.view(filter);
    let spawned_by = host.map_or_else(BTreeMap::new, |host| {
        crate::lineage::spawned_by(&graph, host, &crate::lineage::agent_sessions(&runs))
    });
    let marks = if runs.is_empty() {
        HistoryMarks::default()
    } else {
        marks(&mut problems)
    };
    Ok(NavData {
        graph,
        viewed,
        attention,
        problem: problems.into_iter().next(),
        runs,
        talks,
        sessions,
        talked,
        marks,
        shells,
        spawned_by,
        suggestions,
        blocked_today,
    })
}

/// History's marks, for the tags of the conversations running now. A state file
/// that does not read is a problem on the status line, and no tags.
fn history_marks(problems: &mut Vec<String>) -> HistoryMarks {
    let read = tde_store::state_dir()
        .map_err(|e| e.to_string())
        .and_then(|dir| {
            HistoryMarks::load(&dir.join(tde_core::history_state::FILE)).map_err(|e| e.to_string())
        });
    read.unwrap_or_else(|e| {
        problems.push(format!("{e}: History tags not loaded"));
        HistoryMarks::default()
    })
}

/// Each pane's shell, as its hooks last reported it: keyed by the pane item, found
/// the way [`add_agents`] finds an agent's pane.
pub(crate) fn shells_of(
    items: &[Item],
    host: &HostId,
    statuses: &Statuses,
) -> BTreeMap<ItemId, tde_tui::nav::PaneShell> {
    let mut out = BTreeMap::new();
    for (_, s) in statuses.iter() {
        let (Some(shell), Some(key)) = (s.shell.as_ref(), s.pane.key()) else {
            continue;
        };
        let pane = ItemId::on_host(EntityKind::Pane, host, &key.replacen(':', "/", 1));
        if let Some(p) = items.iter().find(|i| i.id.is_pane(&pane)) {
            out.insert(
                p.id.clone(),
                tde_tui::nav::PaneShell {
                    shell: shell.clone(),
                    program: s.program.clone(),
                },
            );
        }
    }
    out
}

/// The running agents of `statuses` whose pane the multiplexer reported, with what
/// their conversation is found by: the session id from their hooks, the pane's
/// directory (else the one the hooks reported) and when they started.
pub(crate) fn runs_of(
    items: &[Item],
    host: &HostId,
    statuses: &Statuses,
) -> BTreeMap<ItemId, tde_tui::talk::Run> {
    statuses
        .iter()
        .filter(|(_, s)| s.phase != tde_store::Phase::Ended)
        .filter_map(|(key, s)| {
            let pane_key = s.pane.key()?;
            let pane = ItemId::on_host(EntityKind::Pane, host, &pane_key.replacen(':', "/", 1));
            // An agent the multiplexer shows no pane for is not in the nav, nor one
            // whose pane is no longer running it.
            let pane = items.iter().find(|i| i.id.is_pane(&pane))?;
            if pane.is_chrome() || outlived(items, pane, s) {
                return None;
            }
            let pane_cwd = match &pane.detail {
                Detail::Pane { cwd, .. } => cwd.clone(),
                _ => None,
            };
            let run = tde_tui::talk::Run {
                program: s.agent.clone(),
                session: s.session.clone(),
                cwd: pane_cwd.or_else(|| s.cwd.clone()),
                started: Some(s.started),
            };
            Some((Statuses::agent_id(host, key, s), run))
        })
        .collect()
}

/// Whether status `s` cannot be of what runs in `pane` now, though it names that
/// pane. A killed agent or pane sends no `SessionEnd`, so its status stays open:
///
/// - its last event is from before the tmux server started, so it is of an earlier
///   pane with the same id (tmux numbers panes from `%0` again after a restart);
/// - or the pane is idle ([`Detail::Pane`]'s `idle`): only its own shell runs in
///   it, so the agent typed into it has exited. A pane started with a command of
///   its own (`sh -c 'claude; zsh'`) can show its shell while the agent runs, and a
///   wrapper script is a job of its own, so neither is idle;
/// - or what holds the pane's terminal started after the agent's last event
///   ([`Detail::Pane`]'s `foreground_started`, on tmux and on Rex): a
///   TUI, `sudo` at its prompt or `ssh` run after the agent was killed. The agent
///   ran before it reported anything, so that program is not the agent, whatever
///   it is called (pi and opencode run as `node`). A wrapper or the `sh` of
///   `sh -c 'claude; zsh'` started before the agent did, so neither ends it. Not
///   for a blocked agent: one waiting on the user may have handed the terminal to
///   a program it started (`$EDITOR`, a shell), and its question must stay on
///   screen.
fn outlived(items: &[Item], pane: &Item, s: &tde_store::Status) -> bool {
    let started = session_of(items, pane).and_then(|x| match &x.detail {
        Detail::Session { server_started, .. } => *server_started,
        _ => None,
    });
    if started.is_some_and(|t| s.last < t) {
        return true;
    }
    if let Detail::Pane {
        foreground_started: Some(t),
        ..
    } = &pane.detail
        && *t > s.last + FOREGROUND_SLACK
        && !matches!(s.phase, tde_store::Phase::Blocked { .. })
    {
        return true;
    }
    let tmux = s.pane.key().is_some_and(|k| k.starts_with("tmux:"));
    tmux && matches!(&pane.detail, Detail::Pane { idle: true, .. })
}

/// `statuses` with each status that a resumed agent has taken over replaced by a
/// fresh one: `claude --resume` in a pane whose old agent was killed. The pane's
/// foreground is that agent's own program (the pane's command names it) and
/// started after the old status last spoke, so the status is of the old process
/// and [`outlived`] would drop it, leaving no row until the new one reports. The
/// new process has reported nothing, so the row claims only what tde knows: idle
/// since the program started, quiet after a while, never silent on elapsed time
/// alone, with no session, question or name of the old run. Its first event
/// replaces this, and one that carries the old session id picks that session's
/// name and history up again (they are read by the id).
///
/// Not for a blocked status (a program the agent started may hold the terminal
/// and its question must stay) unless it is of an earlier pane with the same id
/// (its last event is from before the tmux server started), and not where the command is not the status's own
/// agent: `aerc` run in the pane of a killed agent is still no agent.
pub(crate) fn resumed<'a>(
    items: &[Item],
    host: &HostId,
    statuses: &'a Statuses,
) -> std::borrow::Cow<'a, Statuses> {
    let took_over = |s: &tde_store::Status| -> Option<i64> {
        tde_adapters::conversations::AgentKind::from_name(&s.agent)?;
        let key = s.pane.key()?;
        let id = ItemId::on_host(EntityKind::Pane, host, &key.replacen(':', "/", 1));
        let pane = items.iter().find(|i| i.id.is_pane(&id))?;
        let Detail::Pane {
            command: Some(command),
            foreground_started: Some(t),
            ..
        } = &pane.detail
        else {
            return None;
        };
        // A blocked agent may have handed the terminal to a program it started, so
        // it is replaced only when it is of an earlier pane with this id: its last
        // event is from before the tmux server started.
        let earlier_pane = session_of(items, pane)
            .and_then(|x| match &x.detail {
                Detail::Session { server_started, .. } => *server_started,
                _ => None,
            })
            .is_some_and(|started| s.last < started);
        let blocked = matches!(s.phase, tde_store::Phase::Blocked { .. });
        (!pane.is_chrome()
            && (!blocked || earlier_pane)
            && tde_store::signal::agent_name(command) == s.agent
            && *t > s.last + FOREGROUND_SLACK)
            .then_some(*t)
    };
    if !statuses.iter().any(|(_, s)| took_over(s).is_some()) {
        return std::borrow::Cow::Borrowed(statuses);
    }
    let mut owned = statuses.clone();
    for (_, s) in owned.iter_mut() {
        if let Some(t) = took_over(s) {
            *s = tde_store::Status {
                agent: s.agent.clone(),
                phase: tde_store::Phase::Idle,
                last: t,
                since: t,
                viewed: false,
                session: None,
                pane: s.pane.clone(),
                // The new run's directory is not known until it reports.
                cwd: None,
                from_rex: s.from_rex,
                started: t,
                shell: None,
                program: None,
            };
        }
    }
    std::borrow::Cow::Owned(owned)
}

/// How late a process's start may read and still be before an event of the same
/// moment, in seconds: `/proc` counts from a boot time in whole seconds, and `ps`
/// gives elapsed time in whole seconds.
const FOREGROUND_SLACK: i64 = 2;

/// The session `item` is in, through its window.
fn session_of<'a>(items: &'a [Item], item: &Item) -> Option<&'a Item> {
    let mut up = item.parents.first()?;
    for _ in 0..4 {
        let it = items.iter().find(|i| &i.id == up)?;
        if it.kind() == EntityKind::Session {
            return Some(it);
        }
        up = it.parents.first()?;
    }
    None
}

/// What `agent` is blocked on now, from the event log itself, never a snapshot: the
/// send guard of the nav's and the portal's cards. `Ok(None)` when it is not blocked.
pub(crate) fn blocked_now(agent: &ItemId) -> tde_tui::card::Read {
    status_now(agent, |st, now| {
        (st.state(now, Timeouts::default()) == tde_core::State::Blocked).then(|| block_of(st))
    })
}

/// `agent`'s state in the status log now, past every cache, for a rename's check
/// right before `/rename` is typed: `Ok(None)` when the log has no such agent.
pub(crate) fn state_now(agent: &ItemId, t: Timeouts) -> Result<Option<tde_core::State>, String> {
    status_now(agent, |st, now| Some(st.state(now, t)))
}

/// What `read` makes of `agent`'s status in the event log itself, never a
/// snapshot, as of now: `Ok(None)` when the log has no such agent.
fn status_now<T>(
    agent: &ItemId,
    read: impl FnOnce(&tde_store::Status, i64) -> Option<T>,
) -> Result<Option<T>, String> {
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map_err(|e| format!("{e:#}"))?;
    let s = statuses().map_err(|e| format!("{e:#}"))?;
    let now = unix_now();
    Ok(s.iter()
        .find(|(key, st)| &Statuses::agent_id(&host, key, st) == agent)
        .and_then(|(_, st)| read(st, now)))
}

/// A blocked status as the card's send guard knows it: the message and the time the
/// block began. Heartbeats (every tool call) move `last`, never `since`, so a busy
/// agent's answer is not refused as "moved on".
fn block_of(st: &tde_store::Status) -> Blocked {
    Blocked {
        message: st.message(),
        since: Some(st.since),
    }
}

/// What `agent` of the sample data is blocked on, read again. With `later`, the
/// sample world has moved on a little: [`FAKE_MOVED_ON_AGENT`] asks something else,
/// so the portal's screenshots can show the send guard refusing.
pub(crate) fn fake_blocked_on(data: Fake, agent: &ItemId, later: bool) -> tde_tui::card::Read {
    if later && agent.as_str() == FAKE_MOVED_ON_AGENT {
        return Ok(Some(Blocked {
            message: Some(FAKE_MOVED_ON_MESSAGE.to_owned()),
            since: Some(FAKE_NOW),
        }));
    }
    // A host that answers slowly: the card shows `checking…` meanwhile.
    if later && agent.as_str() == FAKE_SLOW_AGENT {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    let items = data.snapshot().map_err(|e| e.to_string())?;
    Ok(items
        .into_iter()
        .find(|i| &i.id == agent && i.state == Some(tde_core::State::Blocked))
        .map(|i| Blocked {
            message: match i.detail {
                Detail::Agent { message, .. } => message,
                _ => None,
            },
            since: i.changed_at,
        }))
}

/// The silences the status machine goes by: the config's `status.silent_after`.
pub(crate) fn timeouts(config: &Config) -> Timeouts {
    Timeouts::with_silent(config.status.silent_after)
}

/// The status log of the last two days, folded.
pub(crate) fn statuses() -> Result<Statuses> {
    read_log().map(|(s, _)| s)
}

/// The status log of the last two days, folded, and the events it was folded from
/// (what suggestions read, [`crate::suggest`]).
pub(crate) fn read_log() -> Result<(Statuses, Vec<tde_store::Event>)> {
    let dir = tde_store::state_dir()?;
    let events = EventLog::new(&dir)
        .read_recent(2)
        .context("reading the event log")?;
    let mut s = Statuses::fold(&events);
    let launches = tde_store::hermes::Launches::new(&dir)
        .read()
        .context("reading the launch record")?;
    tde_store::hermes::attach_panes(&mut s, &launches, &[]);
    Ok((s, events))
}

/// An agent item for each live status whose pane the multiplexer reported, with
/// its state and message, and a `runs` link from the pane: the shape the nav and
/// the portal's entries read. A status with no pane here is left out.
pub(crate) fn add_agents(
    items: &mut Vec<Item>,
    host: &HostId,
    statuses: &Statuses,
    now: i64,
    t: Timeouts,
) {
    let mut have: HashSet<ItemId> = items.iter().map(|i| i.id.clone()).collect();
    for (key, s) in statuses.iter() {
        if s.phase == tde_store::Phase::Ended {
            continue;
        }
        let Some(pane_key) = s.pane.key() else {
            continue;
        };
        let pane = ItemId::on_host(EntityKind::Pane, host, &pane_key.replacen(':', "/", 1));
        let agent = Statuses::agent_id(host, key, s);
        let state = s.state(now, t);
        if have.contains(&agent) {
            continue;
        }
        if items
            .iter()
            .find(|i| i.id.is_pane(&pane))
            .is_none_or(|p| p.is_chrome() || outlived(items, p, s))
        {
            continue;
        }
        let Some(p) = items.iter_mut().find(|i| i.id.is_pane(&pane)) else {
            continue;
        };
        p.links.push(tde_core::Link {
            kind: LinkKind::Runs,
            to: agent.clone(),
        });
        let profile = p.profile;
        // In a removed worktree it is a leftover: whatever it last reported, it
        // waits on no one, and no surface counts it or offers its card.
        let gone = p.cwd_gone();
        let item = Item::new(
            agent.clone(),
            &s.agent,
            host.clone(),
            profile,
            Detail::Agent {
                program: s.agent.clone(),
                message: s.message().filter(|_| !gone),
                name: None,
                name_set: false,
            },
        )
        .changed_at(match state {
            // A silent agent's age is its silence; any other, the phase's age (the
            // block's own time is what the card's send guard compares).
            tde_core::State::Silent => s.last,
            _ => s.since,
        });
        items.push(if gone { item } else { item.with_state(state) });
        have.insert(agent);
    }
}

/// Give each agent item [`add_agents`] made its session's name in the agent, as
/// `name_of(program, session)` reads it from the agent's store. Asked on every
/// snapshot and never kept, so a rename shows on the next refresh, and an agent
/// whose name is gone shows its program again.
pub(crate) fn name_agents(
    items: &mut [Item],
    host: &HostId,
    statuses: &Statuses,
    name_of: &NameOf<'_>,
) {
    for (key, s) in statuses.iter() {
        let Some(session) = s.session.as_deref() else {
            continue;
        };
        let id = Statuses::agent_id(host, key, s);
        let Some(item) = items.iter_mut().find(|i| i.id == id) else {
            continue;
        };
        if let Detail::Agent {
            program,
            name,
            name_set,
            ..
        } = &mut item.detail
        {
            let n = name_of(program, session);
            *name_set = n.as_ref().is_some_and(|n| n.set);
            *name = n.map(|n| n.name);
        }
    }
}

pub fn run(config_path: &Path, args: &NavArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let lenses = config
        .resolved_lenses()
        .with_context(|| format!("{}: lenses", config_path.display()))?;
    // A bad lens or key is an error before anything else, terminal or not.
    let lens = match &args.lens {
        Some(name) => match find_lens(&lenses, name) {
            Ok(l) => l.name.clone(),
            Err(e) => {
                eprintln!("tde nav: {e}");
                return Ok(ExitCode::FAILURE);
            }
        },
        None => lenses.default_lens().name.clone(),
    };
    let keys = NavKeys::from_config(&config.keys)
        .with_context(|| format!("{}: keys.nav", config_path.display()))?
        .with_actions(crate::run_action::keys_in(
            config_path,
            &config,
            tde_core::custom_actions::binds::Scope::Nav,
        )?);
    if let Some(order) = &args.follow {
        return follow(&config, args, order);
    }
    if args.back {
        return back(&config, args);
    }
    if let Some(c) = &args.client {
        tde_adapters::mux::capture_client(c);
    }
    if args.toggle {
        return toggle(args, &config, config_path);
    }
    if let Some(mux) = &args.fill {
        return fill(mux, args, &config, config_path);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde nav: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let depth = crate::depth::init(args.colors);
    let look = Look::new(
        crate::terminal_theme(&config, depth),
        crate::terminal_glyphs(&config, depth),
    )
    .with_logos_later(crate::logos::plan_later(&config, config_path, args.fake))
    .with_motion(config.ui.motion);
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let now = if args.fake { FAKE_NOW } else { unix_now() };
    let nav = Nav::new(lenses, &lens, now)
        .with_keys(keys)
        .with_dense(opens_dense(args, &config))
        .with_phone(args.full)
        .with_cmd_history(crate::cmd::shared_history(args.fake))
        .with_actions(crate::run_action::names(
            &config,
            tde_core::custom_actions::binds::Surface::Nav,
        ));
    let opts = Options {
        mouse: config.mouse.on(),
        fake: args.fake,
    };
    if args.fake {
        let source = Arc::new(FakeSource {
            filter,
            actions: config.actions.clone(),
            stagger: args.delay.stagger(),
        });
        let screens = || PreviewState::with(PreviewSource::Sample);
        // The sample has no panes to split: the nav draws the float itself.
        let driver = NavDriver::new(nav, source, screens, true).with_peek(PeekMode::Inline);
        let mut mux = RecordingMux::sample();
        tde_tui::run_nav(driver, &look, &mut mux, opts, &mut ProcessAttacher).context("nav")?;
        return Ok(ExitCode::SUCCESS);
    }
    // Wake on the daemon's `changed` lines, instead of the timers alone.
    crate::feed::start(config_path);
    // Read before the first frame, but cheap: the hostname, and the environment
    // (a tmux `display-message` only when both TMUX and ZELLIJ are set).
    let host_read = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map_err(|e| format!("{e:#}"));
    let host = host_read.as_ref().ok().cloned();
    let env = Env::from_process();
    let kind = mux::detect(&env, config.default_mux.kind(), &SystemRunner);
    // `--toggle` marks the pane it opens; on the way out the mark goes with the nav,
    // so the pane, if it outlives it, is never taken for one.
    let own_tmux_pane = (kind == Some(MuxKind::Tmux))
        .then(|| env.tmux_pane.clone())
        .flatten();
    // The bridge acts for the keys (jump, reply), the way the portal's does. Not
    // read here: the first snapshot, on a worker, says whether the multiplexer is
    // there, and hands it its sessions.
    let (mut bridge, seen) = unread_bridge(kind, host_read.as_ref().map_err(String::as_str), &env);
    let focus = match (kind, &host) {
        (Some(k), Some(h)) => Some(mux::local_shared(
            k,
            SystemRunner,
            h.clone(),
            Profile::Personal,
            env,
        )),
        _ => None,
    };
    // The navs in every session act as one: they share lens, folds, filter and
    // cursor through the state dir (`nav.share`).
    let share = (config.nav.share == tde_core::nav_share::NavShare::All)
        .then(|| tde_store::state_dir().ok())
        .flatten()
        .map(|d| d.join(tde_core::nav_share::FILE));
    // The status line above the footer: in Rex, whose blocks are too tall for the
    // status bar's own 1-row pane, unless the config says otherwise.
    let status_line = {
        use tde_core::nav_share::StatusLine;
        match config.nav.status_line {
            StatusLine::Auto => kind == Some(MuxKind::Rex),
            StatusLine::Always => true,
            StatusLine::Never => false,
        }
    };
    let source = Arc::new(LiveSource {
        config,
        filter,
        host: host.clone(),
        focus: focus.clone(),
        talks: Some(TalkCache::default()),
        cursor: std::sync::Mutex::new(None),
        status: status_line.then(|| (config_path.to_owned(), std::sync::Mutex::new(None))),
        seen: Some(seen),
        run_from: Some(config_path.to_owned()),
        work: None,
    });
    // One capture source for every pane's preview state.
    let shared = Shared(Arc::new(PreviewSource::of(
        false,
        kind,
        host.unwrap_or_else(|| HostId::new("local")),
    )));
    let screens =
        move || PreviewState::with(shared.clone()).with_ttl(std::time::Duration::from_secs(10));
    let own = focus.as_ref().and_then(|m| m.own_pane());
    let peek = peek_mode(kind, args, config_path);
    let mut driver = NavDriver::new(nav, source, screens, false)
        .with_peek(peek)
        .with_own_pane(own.clone());
    if status_line {
        driver = driver.with_status_line();
    }
    if let Some(path) = share {
        driver = driver.with_share(path);
        // `--lens` names the lens to show: it wins over the shared one, and the
        // other navs follow it.
        if args.lens.is_some() {
            driver
                .nav_mut()
                .set_lens(&lens)
                .map_err(|e| anyhow::anyhow!(e))?;
            driver.write_shared();
        }
    }
    if let Some(own) = own {
        driver = driver.with_origin(move || keep_origin(&own).map_err(|e| format!("{e:#}")));
    }
    let ran =
        tde_tui::run_nav(driver, &look, &mut bridge, opts, &mut ProcessAttacher).context("nav");
    if let Some(pane) = own_tmux_pane {
        let _ = SystemRunner.stdout("tmux", &["set-option", "-p", "-u", "-t", &pane, MARK]);
    }
    ran?;
    Ok(ExitCode::SUCCESS)
}

/// What a surface's snapshots have said of this machine's multiplexer: what its
/// keys may act on. Written by the snapshot worker ([`LiveSource::snapshot`]),
/// read by the bridge ([`SnappedBridge`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum MuxSeen {
    /// No snapshot has answered yet.
    #[default]
    Unread,
    /// The last snapshot read the multiplexer: it is installed.
    Installed,
    /// The last snapshot found none to read: not installed, or none configured.
    Missing,
    /// The surface cannot reach the multiplexer at all, and why.
    Failed(String),
}

/// Shared between the snapshot worker and the bridge.
pub(crate) type SeenMux = Arc<std::sync::Mutex<MuxSeen>>;

/// Note what a snapshot said of the multiplexer: installed or not when it read
/// one, and, for a first snapshot that failed, why the keys cannot act yet.
pub(crate) fn note_mux(seen: &SeenMux, read: Result<bool, &str>) {
    let mut s = seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match read {
        Ok(true) => *s = MuxSeen::Installed,
        Ok(false) => *s = MuxSeen::Missing,
        // A read that fails after one answered says nothing new of the multiplexer.
        Err(why) if *s == MuxSeen::Unread => {
            *s = MuxSeen::Failed(format!("the hosts could not be read: {why}"));
        }
        Err(_) => {}
    }
}

/// The bridge to this machine's multiplexer for a surface's keys, made without
/// reading it: the terminal starts before any multiplexer answers. Its keys act only
/// once a snapshot, read on a worker, has found the multiplexer installed; until
/// then they say "still reading the hosts", and "no multiplexer available" once one
/// found none. Each snapshot is handed on ([`MuxActions::refresh`]), the first
/// included.
pub(crate) struct SnappedBridge {
    seen: SeenMux,
    /// `None` with no multiplexer here, or this host's name unread.
    bridge: Option<MuxBridge>,
    /// Why the keys can never act here, whatever a snapshot says: this host's name
    /// could not be read, so no id of its multiplexer can be made.
    never: Option<String>,
}

impl SnappedBridge {
    /// The bridge, if a snapshot found the multiplexer: else why not.
    fn ready(&mut self) -> Result<&mut MuxBridge, tde_core::MuxError> {
        use tde_core::MuxError;
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(why) = &self.never {
            return Err(MuxError::Unsupported(why.clone()));
        }
        match (seen, self.bridge.as_mut()) {
            (MuxSeen::Failed(why), _) => Err(MuxError::Unsupported(why)),
            (MuxSeen::Unread, _) => Err(MuxError::Unsupported(
                "still reading the hosts: try again in a moment".to_owned(),
            )),
            (MuxSeen::Missing, _) | (MuxSeen::Installed, None) => Err(MuxError::NoMux),
            (MuxSeen::Installed, Some(b)) => Ok(b),
        }
    }
}

impl MuxActions for SnappedBridge {
    fn switch(
        &mut self,
        target: &tde_core::Target,
    ) -> Result<tde_core::Switched, tde_core::MuxError> {
        self.ready()?.switch(target)
    }

    fn new_session(
        &mut self,
        target: &tde_core::Target,
        name: &str,
    ) -> Result<tde_core::Switched, tde_core::MuxError> {
        self.ready()?.new_session(target, name)
    }

    fn rename(&mut self, target: &tde_core::Target, name: &str) -> Result<(), tde_core::MuxError> {
        self.ready()?.rename(target, name)
    }

    fn kill(&mut self, target: &tde_core::Target) -> Result<(), tde_core::MuxError> {
        self.ready()?.kill(target)
    }

    fn refresh(&mut self, items: &[Item]) {
        if let Ok(b) = self.ready() {
            b.refresh(items);
        }
    }

    fn close_pane(&mut self, target: &tde_core::Target) -> Result<(), tde_core::MuxError> {
        self.ready()?.close_pane(target)
    }

    fn send(&mut self, target: &tde_core::Target, text: &str) -> Result<(), tde_core::MuxError> {
        self.ready()?.send(target, text)
    }

    fn type_keys(
        &mut self,
        target: &tde_core::Target,
        text: &str,
    ) -> Result<(), tde_core::MuxError> {
        self.ready()?.type_keys(target, text)
    }

    /// What this kind of multiplexer can do, known before it is read: a key it
    /// cannot type then says why when pressed.
    fn types_keys(&self) -> bool {
        self.bridge.as_ref().is_some_and(MuxActions::types_keys)
    }

    fn sends(&self) -> bool {
        self.bridge.as_ref().is_none_or(MuxActions::sends)
    }

    fn keys(&mut self) -> Vec<tde_core::MuxKey> {
        self.ready().map(MuxActions::keys).unwrap_or_default()
    }

    fn run_key(&mut self, key: &tde_core::MuxKey) -> Result<(), tde_core::MuxError> {
        self.ready()?.run_key(key)
    }
}

/// [`SnappedBridge`] for this machine: `kind` from [`mux::detect`] (`None`: no
/// multiplexer here), `host` this host's name or why it could not be read, which the
/// keys then say. Returns the bridge and what the snapshot worker writes to.
pub(crate) fn unread_bridge(
    kind: Option<MuxKind>,
    host: Result<&HostId, &str>,
    env: &Env,
) -> (SnappedBridge, SeenMux) {
    let seen: SeenMux = Arc::default();
    let mut never = None;
    let bridge = match (kind, host) {
        (None, _) => {
            note_mux(&seen, Ok(false));
            None
        }
        (Some(_), Err(why)) => {
            never = Some(format!("this host's name could not be read: {why}"));
            None
        }
        (Some(kind), Ok(host)) => {
            let cwd = std::env::current_dir()
                .map_or_else(|_| String::from("."), |d| d.display().to_string());
            let mux = mux::local(
                kind,
                SystemRunner,
                host.clone(),
                Profile::Personal,
                env.clone(),
            );
            Some(crate::lineage::bridge(mux, &[], cwd))
        }
    };
    (
        SnappedBridge {
            seen: Arc::clone(&seen),
            bridge,
            never,
        },
        seen,
    )
}

/// Whether the nav opens condensed: `--dense`, or `nav.start: condensed` unless
/// `--no-dense` or `--full` (the phone's layout, never condensed) says otherwise.
fn opens_dense(args: &NavArgs, config: &Config) -> bool {
    args.dense || (!args.no_dense && !args.full && config.nav.start.condensed())
}

/// How the nav's preview float is drawn here: the phone layout draws it over the
/// rows; tmux splits a pane off beside the nav, Rex opens a floating layer, both with
/// no focus change, running the follower ([`crate::peek`]). zellij and no
/// multiplexer at all say why there is none.
fn peek_mode(kind: Option<MuxKind>, args: &NavArgs, config_path: &Path) -> PeekMode {
    if args.full {
        return PeekMode::Inline;
    }
    let env = Env::from_process();
    let made = || -> Result<(std::path::PathBuf, Vec<String>)> {
        let file = crate::peek::order_path(std::process::id())?;
        let order = file.display().to_string();
        Ok((file, follower_argv(config_path, &order, args.colors)?))
    };
    let host = |m: Box<dyn tde_tui::peek::PeekHost>| PeekMode::Host(m);
    match (kind, made()) {
        (Some(MuxKind::Zellij), _) => PeekMode::Unavailable(crate::peek::ZELLIJ_WHY.to_owned()),
        (Some(_), Err(e)) => PeekMode::Unavailable(format!("{e:#}")),
        (Some(MuxKind::Tmux), Ok((file, argv))) => match env.tmux_pane {
            Some(pane) => host(Box::new(crate::peek::TmuxPeek::new(
                split::Tmux::current(),
                pane,
                argv,
                file,
            ))),
            None => {
                PeekMode::Unavailable("tmux did not say the nav's pane ($TMUX_PANE)".to_owned())
            }
        },
        (Some(MuxKind::Rex), Ok((file, argv))) => match env.rex_session {
            Some(session) => host(Box::new(crate::peek::RexPeek::new(session, argv, file))),
            None => PeekMode::Unavailable(
                "a Rex floating layer needs the nav inside a Rex session ($REX_SESSION)".to_owned(),
            ),
        },
        (None, _) => PeekMode::Unavailable(crate::peek::NO_MUX_WHY.to_owned()),
    }
}

/// The follower's command: this binary on the nav's config, its order file, and
/// the nav's `--colors`, so it draws the same theme at the same depth.
fn follower_argv(
    config_path: &Path,
    order: &str,
    colors: Option<crate::ColorsArg>,
) -> Result<Vec<String>> {
    let mut argv = split::tde_argv(config_path, &["nav", "--follow", order])?;
    if let Some(c) = colors {
        argv.extend(["--colors".to_owned(), c.name().to_owned()]);
    }
    Ok(argv)
}

/// Before a go: remember the nav's own pane, for `tde nav --back`.
fn keep_origin(own: &ItemId) -> Result<()> {
    crate::peek::write_whole(&crate::peek::back_path()?, own.as_str())
}

/// `--follow`: the preview float's follower, until its nav is gone.
fn follow(config: &Config, args: &NavArgs, order: &Path) -> Result<ExitCode> {
    let depth = crate::depth::init_quiet(args.colors);
    let look = Look::new(
        crate::terminal_theme(config, depth),
        crate::terminal_glyphs(config, depth),
    );
    let env = Env::from_process();
    let kind = mux::detect(&env, config.default_mux.kind(), &SystemRunner);
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .unwrap_or_else(|_| HostId::new("local"));
    let shared = Shared(Arc::new(PreviewSource::of(false, kind, host)));
    let screens = PreviewState::with(shared).with_ttl(tde_tui::peek::REFRESH);
    let mut orders = crate::peek::Orders::new(order.to_path_buf());
    tde_tui::run_follow(&look, || orders.next(), screens).context("nav --follow")?;
    Ok(ExitCode::SUCCESS)
}

/// Whether `origin` is still a nav to go back to: a pane in `items` marked as a
/// nav (`--toggle`'s or a layout's), or one that runs tde. A pane since closed, or
/// reused for something else, is not.
pub(crate) fn still_a_nav(items: &[Item], origin: &ItemId) -> bool {
    items.iter().any(|i| {
        i.id == *origin
            && matches!(&i.detail, Detail::Pane { command, chrome, .. }
                if chrome.as_deref().is_some_and(|c| c == "nav" || c.ends_with("/nav"))
                    || command.as_deref() == Some("tde"))
    })
}

/// How a `--back` went.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Back {
    /// Switched to the nav.
    Done,
    /// No go was recorded.
    Nothing,
    /// The recorded pane is no longer a nav: the record is removed, nothing switched.
    Stale,
}

/// `--back` on a recorded `path`: switch to its pane with `switch` only while it is
/// still a nav in `items` ([`still_a_nav`]); a stale record is removed.
pub(crate) fn back_to(
    path: &Path,
    items: impl FnOnce() -> Result<Vec<Item>>,
    switch: impl FnOnce(&ItemId) -> Result<()>,
) -> Result<Back> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(Back::Nothing);
    };
    let origin = ItemId::new(text.trim());
    if !still_a_nav(&items()?, &origin) {
        let _ = std::fs::remove_file(path);
        return Ok(Back::Stale);
    }
    switch(&origin)?;
    Ok(Back::Done)
}

/// `--back`: switch the client to the nav the last go left, through the same
/// multiplexer adapter a jump uses, and only while that pane is still a nav.
fn back(config: &Config, args: &NavArgs) -> Result<ExitCode> {
    const WHAT: &str = "tde nav --back";
    let path = crate::peek::back_path()?;
    let mut env = Env::from_process();
    env.tmux_client.clone_from(&args.client);
    let Some(kind) = mux::detect(&env, config.default_mux.kind(), &SystemRunner) else {
        eprintln!("{WHAT}: not inside tmux, Rex or zellij");
        return Ok(ExitCode::FAILURE);
    };
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .unwrap_or_else(|_| HostId::new("local"));
    let m = mux::local_shared(kind, SystemRunner, host, Profile::Personal, env);
    let went = back_to(
        &path,
        || m.snapshot().map_err(anyhow::Error::from),
        |origin| match m.switch(origin)? {
            tde_core::Switched::Done => Ok(()),
            tde_core::Switched::Attach(_) => {
                anyhow::bail!("no client to switch: run it from a key bind or a pane")
            }
        },
    );
    let why = match went {
        Ok(Back::Done) => return Ok(ExitCode::SUCCESS),
        Ok(Back::Nothing) => "no go to come back from (press o in the nav to go)".to_owned(),
        Ok(Back::Stale) => "the nav the last go left is gone: nothing to go back to".to_owned(),
        Err(e) => format!("{e:#}"),
    };
    eprintln!("{WHAT}: {why}");
    Ok(ExitCode::FAILURE)
}

/// `--toggle`: close the nav in the user's tmux window, or open one. The window is
/// the one of `--client` (a key bind's), else of the pane this runs in
/// (`$TMUX_PANE`, so a `run-shell` against another window acts there), else tmux's
/// current one.
///
/// With `nav.share: all` (the default) the navs of every session act as one, so
/// the toggle does too: what this window has decides (a nav here: close; none:
/// open), and every session's active window gets the same. A window that already
/// has what was asked is left alone, and a session that fails is said and passed
/// over. `nav.share: none` toggles this window alone.
///
/// A nav pane is one this command opened (marked with `@tde-nav`), or a layout's
/// nav (`@tde-layout` = `<layout>/nav`), that still runs tde: a pane where tde nav
/// once ran by hand, or that now runs something else, is never closed.
///
/// With no nav open, a layout applied in the window has the say: one with a nav
/// opens it in its own slot, as `tde layout apply` would (its other panes kept at
/// their sizes, the bar still under everything), unless the window is now too small
/// for that layout. Otherwise the nav opens as a
/// full-height pane on `--side`, 34 columns wide, and a layout without a nav gets its
/// panes' sizes back after that split. tmux and Rex; zellij binds the nav through
/// its own layouts.
fn toggle(args: &NavArgs, config: &Config, config_path: &Path) -> Result<ExitCode> {
    use crate::split::Panes as _;
    let env = Env::from_process();
    let (tmux, window) = match split::here(TOGGLE, &env, args.client.as_deref())? {
        Ok(h) => h,
        Err(code) => return Ok(code),
    };
    // With a nav in every window, a nav from an older build is the one to close,
    // as `--fill` counts it, never a reason to open a second.
    let any_build = config.nav.every_window;
    let close = !navs_found(&tmux, &window, any_build)?.is_empty();
    // This window first: what it gets is what was asked. Then each other
    // session's active window; never another window of this one's session.
    let mut windows = vec![window.clone()];
    // With a nav in every window the toggle is this window's alone.
    if !config.nav.every_window && config.nav.share == tde_core::nav_share::NavShare::All {
        match tmux.other_sessions_windows(&window) {
            Ok(others) => windows.extend(others),
            Err(e) => eprintln!("{TOGGLE}: the other sessions' windows: {e:#}"),
        }
    }
    for (i, w) in windows.iter().enumerate() {
        let navs = navs_found(&tmux, w, any_build)?;
        let done = match (close, navs.is_empty()) {
            (true, false) => close_navs(&tmux, w, navs, config),
            (false, true) => open_nav(&tmux, w, args, config, config_path, true),
            // Has what was asked already.
            _ => Ok(()),
        };
        match done {
            // With a nav in every window, the window is seen once the toggle did
            // what was asked there: `--fill` leaves what the user chose as it is.
            // One that failed is not, so a fill may still give it its nav.
            Ok(()) if i == 0 && config.nav.every_window => {
                if let Err(e) = tmux.set_seen(w) {
                    eprintln!("{TOGGLE}: {w}: {e:#}");
                }
            }
            Ok(()) => {}
            // This window's own failure is the command's.
            Err(e) if i == 0 => return Err(e),
            Err(e) => eprintln!("{TOGGLE}: {w}: {e:#}"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What `--toggle` calls itself in what it says.
const TOGGLE: &str = "tde nav --toggle";

/// What `--fill` calls itself in what it says.
const FILL: &str = "tde nav --fill";

/// `--fill`'s exit code when it left a window without a nav, to be tried again:
/// one the multiplexer does not show yet, or one whose nav failed to open (said
/// on stderr). The daemon runs a fill again after a while only on this code.
pub(crate) const FILL_LEFT: u8 = 3;

/// `--fill`: with `nav.every_window`, open a nav in each window not seen before
/// ([`split::Panes::seen`]), where `--toggle` would open it, and mark it seen; a
/// window with a nav already is only marked. Seen windows are left alone, so a nav
/// the user closed stays closed. The daemon runs this when a window appears; with
/// the option off it does nothing.
fn fill(mux: &str, args: &NavArgs, config: &Config, config_path: &Path) -> Result<ExitCode> {
    if !config.nav.every_window {
        return Ok(ExitCode::SUCCESS);
    }
    let env = Env::from_process();
    let Some(here) = split::mux_here(mux, &env) else {
        eprintln!("{FILL}: {mux}: tmux and rex only");
        return Ok(ExitCode::FAILURE);
    };
    let failed = fill_windows(
        &here,
        // A nav from any tde build counts: one still running from before an
        // upgrade is a nav, not a reason to open a second.
        |w| Ok(!navs_found(&here, w, true)?.is_empty()),
        // Never the focus: the user may be typing in that window.
        |w| open_nav(&here, w, args, config, config_path, false),
    )?;
    for (w, e) in &failed {
        // A window the multiplexer is not showing has no size to split (Rex):
        // left unseen, quietly.
        if e.downcast_ref::<split::NotShown>().is_none() {
            eprintln!("{FILL}: {w}: {e:#}");
        }
    }
    // Any window left unseen: the daemon runs this again in a while, so a window
    // since shown, or grown, gets its nav.
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(FILL_LEFT)
    })
}

/// [`fill`]'s work on `panes`: each window not seen gets a nav unless `has_nav`
/// says it has one, and is marked seen. A window whose nav fails to open stays
/// unseen, to be tried again, and is returned with why.
fn fill_windows<P: split::Panes>(
    panes: &P,
    has_nav: impl Fn(&str) -> Result<bool>,
    mut open: impl FnMut(&str) -> Result<()>,
) -> Result<Vec<(String, anyhow::Error)>> {
    let windows = panes.windows_seen()?;
    let live: Vec<String> = windows.iter().map(|(w, _)| w.clone()).collect();
    panes.prune_seen(&live)?;
    let mut failed = Vec::new();
    // Marked seen together, once the windows are done: one write, not one each.
    let mut handled = Vec::new();
    let walked = windows
        .into_iter()
        .filter(|(_, seen)| !seen)
        .try_for_each(|(w, _)| {
            let done = if has_nav(&w)? { Ok(()) } else { open(&w) };
            match done {
                Ok(()) => handled.push(w),
                Err(e) => failed.push((w, e)),
            }
            anyhow::Ok(())
        });
    // A look that failed part way still marks the windows handled before it.
    panes.set_seen_many(&handled)?;
    walked?;
    Ok(failed)
}

/// The navs in `window`, `--toggle`'s and a layout's, each once: run by this tde
/// binary, or by any when `any_build`.
fn navs_found(tmux: &split::Here, window: &str, any_build: bool) -> Result<Vec<split::Marked>> {
    use crate::split::Panes as _;
    // A layout's nav is a nav too: toggling closes it rather than opening a second.
    let (mut navs, layout) = if any_build {
        // Both marks from one look at the window.
        let mut both = tmux
            .marked_many_by_any(window, &[MARK, crate::layout::MARK], "nav")?
            .into_iter();
        (
            both.next().unwrap_or_default(),
            both.next().unwrap_or_default(),
        )
    } else {
        (
            tmux.marked(window, MARK, "nav")?,
            tmux.marked(window, crate::layout::MARK, "nav")?,
        )
    };
    navs.extend(layout.into_iter().filter(|m| m.value.ends_with("/nav")));
    // A pane carrying both marks is closed once.
    let mut seen = HashSet::new();
    navs.retain(|m| seen.insert(m.id.clone()));
    Ok(navs)
}

/// Close `navs` in `window`, the rest of its panes kept at their sizes (Rex).
fn close_navs(
    tmux: &split::Here,
    window: &str,
    navs: Vec<split::Marked>,
    config: &Config,
) -> Result<()> {
    use crate::split::Panes as _;
    // Rex: note what every pane has before the close, so the rest keep it.
    if matches!(tmux, split::Here::Rex(_)) {
        tmux.window_size(window)?;
    }
    for m in navs {
        tmux.kill(&m.id)?;
    }
    // Rex: what is left grew into the closed share; set it back.
    let here = crate::layout::layouts_here(tmux, window)?;
    for w in crate::layout::rex_settle_sizes(tmux, window, &here, &config.layouts)? {
        eprintln!("{TOGGLE}: {w}");
    }
    Ok(())
}

/// Open a nav in `window`: in its layout's slot when a layout applied there has
/// one, else a pane of its own on `--side`, given the focus when `focus` (a toggle
/// the user pressed), never for `--fill`.
fn open_nav(
    tmux: &split::Here,
    window: &str,
    args: &NavArgs,
    config: &Config,
    config_path: &Path,
    focus: bool,
) -> Result<()> {
    use crate::split::Panes as _;
    let here = crate::layout::layouts_here(tmux, window)?;
    // A window since shrunk below the layout's minimum gets a nav of its own
    // instead, rather than an error and no nav.
    if let Some((name, layout)) = crate::layout::with_nav(&here, &config.layouts)
        && crate::layout::try_apply(
            TOGGLE,
            tmux,
            window,
            &name,
            &layout,
            config_path,
            config.ui.undim_sidebars,
        )?
        .is_ok()
    {
        for w in crate::layout::rex_settle_sizes(tmux, window, &[name], &config.layouts)? {
            eprintln!("{TOGGLE}: {w}");
        }
        return Ok(());
    }
    // The same config and profile as this command, the config by path.
    let mut argv = split::tde_argv(config_path, &["nav"])?;
    if let Some(l) = &args.lens {
        argv.extend(["--lens".to_owned(), l.clone()]);
    }
    if let Some(p) = args.profile {
        argv.extend(["--profile".to_owned(), p.name().to_owned()]);
    }
    // `--fill --fake` (the demo): the sample data, condensed so every session fits.
    // A layout's slot above runs the layout's own argv, never this.
    if args.fake {
        argv.extend(["--fake", "--dense"].map(str::to_owned));
    }
    let side = match args.side {
        Side::Left => tde_core::layout::Side::Left,
        Side::Right => tde_core::layout::Side::Right,
    };
    let at = split::Split {
        side,
        size: tde_core::layout::Surface::Nav.default_size(),
        detached: !focus,
    };
    tmux.open(window, at, &argv, MARK, "1")?;
    for w in crate::layout::restore_sizes(tmux, window, &here, &config.layouts)? {
        eprintln!("{TOGGLE}: {w}");
    }
    // Rex keeps ratios: the panes beside this one gave up their share to it.
    for w in crate::layout::rex_settle_sizes(tmux, window, &here, &config.layouts)? {
        eprintln!("{TOGGLE}: {w}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows and their seen marks, for [`fill_windows`].
    #[derive(Default)]
    struct Windows {
        all: Vec<String>,
        seen: std::cell::RefCell<Vec<String>>,
    }

    impl split::Panes for Windows {
        fn marked(&self, _: &str, _: &str, _: &str) -> Result<Vec<split::Marked>> {
            unreachable!()
        }
        fn window_size(&self, _: &str) -> Result<(u16, u16)> {
            unreachable!()
        }
        fn open(&self, _: &str, _: split::Split, _: &[String], _: &str, _: &str) -> Result<String> {
            unreachable!()
        }
        fn resize(&self, _: &str, _: split::Split) -> Result<()> {
            unreachable!()
        }
        fn undim(&self, _: &str) -> Result<()> {
            unreachable!()
        }
        fn open_undimmed(
            &self,
            _: &str,
            _: split::Split,
            _: &[String],
            _: &str,
            _: &str,
        ) -> Result<String> {
            unreachable!()
        }
        fn kill(&self, _: &str) -> Result<()> {
            unreachable!()
        }
        fn set_mark(&self, _: &str, _: &str, _: Option<&str>) -> Result<()> {
            unreachable!()
        }
        fn spans(&self, _: &str, _: tde_core::layout::Side) -> Result<bool> {
            unreachable!()
        }
        fn windows_seen(&self) -> Result<Vec<(String, bool)>> {
            let seen = self.seen.borrow();
            Ok(self
                .all
                .iter()
                .map(|w| (w.clone(), seen.contains(w)))
                .collect())
        }
        fn set_seen(&self, window: &str) -> Result<()> {
            self.seen.borrow_mut().push(window.to_owned());
            Ok(())
        }
        fn prune_seen(&self, live: &[String]) -> Result<()> {
            self.seen.borrow_mut().retain(|w| live.contains(w));
            Ok(())
        }
    }

    /// `--fill` opens a nav only in a window it has not seen and that has none,
    /// marks every window it handled seen, leaves a failed one unseen to try again,
    /// and forgets windows that are gone.
    #[test]
    fn fill_opens_a_nav_once_per_window() {
        let w = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let panes = Windows {
            all: w(&["@1", "@2", "@3", "@4"]),
            seen: std::cell::RefCell::new(w(&["@2", "@9"])),
        };
        let mut opened = Vec::new();
        let failed = fill_windows(
            &panes,
            |id| Ok(id == "@3"),
            |id| {
                opened.push(id.to_owned());
                if id == "@4" {
                    anyhow::bail!("too small")
                }
                Ok(())
            },
        )
        .expect("fill");
        assert_eq!(opened, ["@1", "@4"]);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "@4");
        assert_eq!(*panes.seen.borrow(), ["@2", "@1", "@3"]);
        // Once more: only the failed window is tried again.
        let mut again = Vec::new();
        fill_windows(
            &panes,
            |_| Ok(false),
            |id| {
                again.push(id.to_owned());
                Ok(())
            },
        )
        .expect("fill");
        assert_eq!(again, ["@4"]);
    }

    /// A look at a window that fails stops the fill, but the windows handled
    /// before it are still marked seen.
    #[test]
    fn a_fill_that_stops_keeps_the_windows_it_handled() {
        let w = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let panes = Windows {
            all: w(&["@1", "@2", "@3"]),
            seen: std::cell::RefCell::new(Vec::new()),
        };
        let stopped = fill_windows(
            &panes,
            |id| {
                if id == "@2" {
                    anyhow::bail!("no answer")
                }
                Ok(false)
            },
            |_| Ok(()),
        );
        assert!(stopped.is_err());
        assert_eq!(*panes.seen.borrow(), ["@1"]);
    }
    use tde_store::{Event, Panes, Source, signal::Signal};

    fn target() -> tde_core::Target {
        tde_core::Target {
            id: ItemId::new("session:my-host:tmux/api"),
            name: "api".to_owned(),
            path: None,
        }
    }

    /// What a key says through `bridge` now.
    fn said(bridge: &mut SnappedBridge) -> String {
        match bridge.switch(&target()) {
            Ok(_) => "switched".to_owned(),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn the_bridge_acts_only_once_a_snapshot_found_the_multiplexer() {
        let host = HostId::new("my-host");
        let (mut b, seen) = unread_bridge(Some(MuxKind::Tmux), Ok(&host), &Env::default());
        assert_eq!(
            said(&mut b),
            "still reading the hosts: try again in a moment"
        );
        assert!(
            b.types_keys(),
            "what tmux can do is known before it is read"
        );
        // The first snapshot found no tmux: never a spawn of it.
        note_mux(&seen, Ok(false));
        assert_eq!(said(&mut b), "no multiplexer available");
        assert!(b.keys().is_empty());
        note_mux(&seen, Ok(true));
        assert!(b.ready().is_ok(), "installed: the keys act");
        // A later snapshot that fails says nothing new of the multiplexer.
        note_mux(&seen, Err("timed out"));
        assert!(b.ready().is_ok());
    }

    #[test]
    fn a_first_snapshot_that_fails_says_why_the_keys_cannot_act() {
        let host = HostId::new("my-host");
        let (mut b, seen) = unread_bridge(Some(MuxKind::Tmux), Ok(&host), &Env::default());
        note_mux(&seen, Err("tmux: timed out"));
        assert_eq!(said(&mut b), "the hosts could not be read: tmux: timed out");
        note_mux(&seen, Ok(true));
        assert!(b.ready().is_ok());
    }

    #[test]
    fn no_multiplexer_or_no_host_name_is_said_never_a_silent_tmux() {
        let (mut none, _) = unread_bridge(None, Ok(&HostId::new("my-host")), &Env::default());
        assert_eq!(said(&mut none), "no multiplexer available");
        let (mut nameless, seen) = unread_bridge(
            Some(MuxKind::Tmux),
            Err("hostname: not found"),
            &Env::default(),
        );
        assert_eq!(
            said(&mut nameless),
            "this host's name could not be read: hostname: not found"
        );
        // A snapshot cannot give it a name: it keeps saying why.
        note_mux(&seen, Ok(true));
        assert_eq!(
            said(&mut nameless),
            "this host's name could not be read: hostname: not found"
        );
    }

    fn nav_args(argv: &[&str]) -> Result<NavArgs, clap::Error> {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            nav: NavArgs,
        }
        Cli::try_parse_from(std::iter::once("nav").chain(argv.iter().copied())).map(|c| c.nav)
    }

    /// The lineage lens on `--fake`: a chain reads as a tree under its root, the
    /// root's own row first and indented a step per generation; an inferred
    /// placement carries a dim `~`; a parent that has ended is a dim header with
    /// `gone` where a state goes; and nothing placed shows again at the top level.
    #[test]
    fn the_lineage_lens_on_the_sample_reads_as_a_tree() {
        let lenses = Config::default().resolved_lenses().expect("lenses");
        let mut nav = Nav::new(lenses, "lineage", 0);
        nav.set_data(fake_data(ProfileFilter::ALL).expect("sample"));
        let lines = tde_tui::nav::layout(&nav, tde_core::IconSet::Unicode, 60);
        let text: Vec<String> = lines.iter().map(|l| l.text(60)).collect();
        let all = text.join("\n");
        let at = |name: &str| {
            text.iter()
                .position(|l| l.split_whitespace().any(|w| w == name))
                .unwrap_or_else(|| panic!("{name} missing:\n{all}"))
        };
        let indent = |i: usize| text[i].len() - text[i].trim_start().len();
        // The root's header, then its own row, then the chain, each further in.
        let (root, own, infra, bill) = (
            text.iter()
                .position(|l| l.trim_start().starts_with("▾ api-docs-sync")),
            text.iter().rposition(|l| l.contains("api-docs-sync")),
            at("infra"),
            at("billing-fix"),
        );
        let (root, own) = (root.expect("a header"), own.expect("its row"));
        assert!(root < own && own < infra && infra < bill, "{all}");
        assert!(
            indent(own) < indent(infra) && indent(infra) < indent(bill),
            "{all}"
        );
        assert_eq!(
            text.iter().filter(|l| l.contains("infra")).count(),
            1,
            "a parent mid-chain is not a header of its own:\n{all}"
        );
        // cli's place is inferred.
        assert!(text[at("cli")].contains("cli ~"), "{all}");
        assert!(!text[infra].contains('~'), "{all}");
        // The ended parent: dim, `gone` on the right.
        let gone = text
            .iter()
            .position(|l| l.contains("$98"))
            .unwrap_or_else(|| panic!("no gone header:\n{all}"));
        assert!(text[gone].trim_end().ends_with("gone"), "{all}");
        let seg = lines[gone]
            .left
            .iter()
            .find(|s| s.text.contains("$98"))
            .expect("label");
        assert_eq!(seg.tone, tde_tui::nav::Tone::Muted);
        // Nothing placed is drawn again under the top level.
        let top = text
            .iter()
            .position(|l| l.contains("top level"))
            .unwrap_or_else(|| panic!("no top level:\n{all}"));
        for name in [
            "api-docs-sync",
            "infra",
            "billing-fix",
            "web",
            "cli",
            "site-deploy",
        ] {
            assert!(
                !text[top..]
                    .iter()
                    .any(|l| l.split_whitespace().any(|w| w == name)),
                "{name} again at the top level:\n{all}"
            );
        }
    }

    /// `nav.start: condensed` opens condensed; `--no-dense` and the phone's `--full`
    /// open it full; `--dense` is condensed whatever the config says.
    #[test]
    fn nav_start_flags_and_the_phone_never_open_dense_and_phone_together() {
        let condensed = Config::parse("nav:\n  start: condensed\n", Path::new("x")).expect("loads");
        let full = Config::default();
        let dense = |argv: &[&str], c: &Config| opens_dense(&nav_args(argv).expect("parses"), c);
        assert!(dense(&[], &condensed));
        assert!(!dense(&[], &full));
        assert!(!dense(&["--no-dense"], &condensed));
        assert!(!dense(&["--full"], &condensed));
        assert!(dense(&["--dense"], &full));
        assert!(nav_args(&["--dense", "--no-dense"]).is_err());
        assert!(nav_args(&["--dense", "--full"]).is_err());
        // And the nav itself: the phone clears dense, whichever came first.
        let args = nav_args(&["--full"]).expect("parses");
        let lenses = condensed.resolved_lenses().expect("lenses");
        let nav = Nav::new(lenses, "repo-worktree", 0)
            .with_dense(true)
            .with_phone(args.full);
        assert!(nav.phone() && !nav.dense());
    }

    fn ev(at: i64, pane: &str, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: String::new(),
            session: Some("s".into()),
            pane: Panes {
                tmux: Some(pane.into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        }
    }

    fn pane(id: &str, command: Option<&str>, chrome: Option<&str>) -> Item {
        let h = HostId::new("host-a");
        Item::new(
            ItemId::new(id),
            id,
            h,
            Profile::Personal,
            Detail::pane(None, command).with_chrome(chrome.map(str::to_owned)),
        )
    }

    #[test]
    fn the_follower_draws_at_the_navs_colors() {
        let p = Path::new("/path/to/config.yaml");
        let a = follower_argv(p, "/path/to/order.json", Some(crate::ColorsArg::TrueColor))
            .expect("argv");
        assert!(
            a.ends_with(&[
                "nav".to_owned(),
                "--follow".to_owned(),
                "/path/to/order.json".to_owned(),
                "--colors".to_owned(),
                "truecolor".to_owned(),
            ]),
            "{a:?}"
        );
        let a = follower_argv(p, "/path/to/order.json", None).expect("argv");
        assert!(!a.contains(&"--colors".to_owned()), "{a:?}");
    }

    #[test]
    fn back_goes_only_to_a_pane_that_is_still_a_nav() {
        let items = vec![
            pane("pane:host-a:tmux/%1", Some("tde"), None),
            pane("pane:host-a:tmux/%2", Some("tde"), Some("nav")),
            pane("pane:host-a:tmux/%3", Some("tde"), Some("dev/nav")),
            pane("pane:host-a:tmux/%4", Some("zsh"), None),
            pane("pane:host-a:tmux/%5", Some("vim"), Some("dev/context")),
        ];
        let at = |p: &str| still_a_nav(&items, &ItemId::new(format!("pane:host-a:tmux/{p}")));
        assert!(at("%1") && at("%2") && at("%3"));
        assert!(!at("%4"), "a shell now: never switched to");
        assert!(!at("%5"));
        assert!(!at("%9"), "closed");
    }

    #[test]
    fn back_switches_to_a_live_nav_and_drops_a_stale_record() {
        let dir = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/nav-back-test"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("nav-back");
        let items = || {
            Ok(vec![
                pane("pane:host-a:tmux/%1", Some("tde"), Some("nav")),
                pane("pane:host-a:tmux/%4", Some("zsh"), None),
            ])
        };
        let never = |_: &ItemId| -> Result<()> { panic!("switched") };
        assert_eq!(back_to(&path, items, never).expect("back"), Back::Nothing);
        std::fs::write(&path, "pane:host-a:tmux/%1").expect("write");
        let mut to = None;
        let went = back_to(&path, items, |o| {
            to = Some(o.clone());
            Ok(())
        });
        assert_eq!(went.expect("back"), Back::Done);
        assert_eq!(to, Some(ItemId::new("pane:host-a:tmux/%1")));
        assert!(path.exists(), "kept for the next go back");
        std::fs::write(&path, "pane:host-a:tmux/%4").expect("write");
        assert_eq!(back_to(&path, items, never).expect("back"), Back::Stale);
        assert!(!path.exists(), "a stale record is removed");
    }

    #[test]
    fn live_statuses_become_agents_in_the_panes_the_multiplexer_reported() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::pane(None, Some("claude")),
        );
        let mut items = vec![pane];
        let s = Statuses::fold(&[
            ev(
                10,
                "%3",
                Signal::Blocked {
                    kind: tde_store::signal::BlockKind::Clarify,
                    message: Some("Which one?".into()),
                },
            ),
            // A pane the multiplexer did not report: left out.
            ev(10, "%9", Signal::Working),
        ]);
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(items.len(), 2, "{items:#?}");
        let agent = &items[1];
        assert_eq!(agent.id.as_str(), "agent:host-a:tmux:%3");
        assert_eq!(agent.state, Some(tde_core::State::Blocked));
        assert!(matches!(
            &agent.detail,
            Detail::Agent { message: Some(m), .. } if m == "clarify: Which one?"
        ));
        assert!(
            items[0]
                .links
                .iter()
                .any(|l| l.kind == LinkKind::Runs && l.to == agent.id)
        );
        // Idempotent.
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(items.len(), 2);
    }

    /// Story tde-agent-session-name: an agent item carries the name its session has
    /// in the agent's store now, asked again on every snapshot, so a rename shows on
    /// the next refresh and a session with no name falls back to the program.
    #[test]
    fn agents_take_their_sessions_names_on_every_snapshot() {
        let h = HostId::new("host-a");
        let snapshot = |store: &[(&str, &str, bool)]| {
            let mut items = vec![Item::new(
                ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
                "%3",
                h.clone(),
                Profile::Personal,
                Detail::pane(None, Some("claude")),
            )];
            let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
            add_agents(&mut items, &h, &s, 20, Timeouts::default());
            let asked = std::cell::RefCell::new(Vec::new());
            name_agents(&mut items, &h, &s, &|program, session| {
                asked
                    .borrow_mut()
                    .push((program.to_owned(), session.to_owned()));
                store
                    .iter()
                    .find(|(id, _, _)| *id == session)
                    .and_then(|(_, n, set)| SessionName::new(n, *set))
            });
            assert_eq!(*asked.borrow(), [("claude".to_owned(), "s".to_owned())]);
            match &items[1].detail {
                Detail::Agent {
                    program,
                    name,
                    name_set,
                    ..
                } => {
                    assert_eq!(program, "claude");
                    name.clone().map(|n| (n, *name_set))
                }
                d => panic!("not an agent: {d:?}"),
            }
        };
        let named = |n: &str, set| Some((n.to_owned(), set));
        assert_eq!(snapshot(&[]), None, "no name: the program shows");
        assert_eq!(
            snapshot(&[("s", "Auth checks", false)]),
            named("Auth checks", false)
        );
        assert_eq!(
            snapshot(&[("s", "auth review", true)]),
            named("auth review", true)
        );
        assert_eq!(snapshot(&[("other", "not this one", true)]), None);
    }

    /// The status bar runs on every `tde status --line`: it names no agent and reads
    /// no agent's store, while the nav's snapshot asks for each agent's name.
    #[test]
    fn the_status_bar_never_asks_for_session_names() {
        let h = HostId::new("host-a");
        let items = || {
            vec![Item::new(
                ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
                "%3",
                h.clone(),
                Profile::Personal,
                Detail::pane(None, Some("claude")),
            )]
        };
        let log = || {
            Some((
                &h,
                Ok((Statuses::fold(&[ev(10, "%3", Signal::Working)]), Vec::new())),
            ))
        };
        let marks = |_: &mut Vec<String>| HistoryMarks::default();
        let config = Config::default();
        let bar = Reads::bar();
        assert!(bar.names.is_none() && bar.talks.is_none());
        let names = |d: &NavData| -> Vec<Option<String>> {
            d.graph
                .items()
                .filter_map(|i| match &i.detail {
                    Detail::Agent { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect()
        };
        let data = data_with_log(
            &config,
            ProfileFilter::ALL,
            items(),
            Vec::new(),
            &bar,
            log(),
            marks,
        )
        .expect("bar data");
        assert_eq!(names(&data), [None]);

        let asked = std::cell::Cell::new(0);
        let name_of = |_: &str, _: &str| {
            asked.set(asked.get() + 1);
            SessionName::new("auth review", true)
        };
        let nav = Reads {
            names: Some(&name_of),
            ..Reads::default()
        };
        let data = data_with_log(
            &config,
            ProfileFilter::ALL,
            items(),
            Vec::new(),
            &nav,
            log(),
            marks,
        )
        .expect("nav data");
        assert_eq!(asked.get(), 1);
        assert_eq!(names(&data), [Some("auth review".to_owned())]);
    }

    /// An agent left in a removed worktree waits on no one: it keeps its row, with
    /// no state and no message, so no card is offered and nothing counts it.
    #[test]
    fn an_agent_in_a_removed_worktree_has_no_state() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::pane(Some("/path/to/wt (deleted)"), Some("claude")),
        );
        let mut items = vec![pane];
        let s = Statuses::fold(&[ev(
            10,
            "%3",
            Signal::Blocked {
                kind: tde_store::signal::BlockKind::Clarify,
                message: Some("Which one?".into()),
            },
        )]);
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        let agent = &items[1];
        assert_eq!(agent.state, None);
        assert!(matches!(&agent.detail, Detail::Agent { message: None, .. }));
        assert!(
            items[0].links.iter().any(|l| l.to == agent.id),
            "still a row"
        );
    }

    /// A session, window and pane on tmux: the server started at `started`, the
    /// pane `%3` running `command`, `idle` when only its own shell runs in it.
    fn tmux_pane(started: Option<i64>, idle: bool, command: &str) -> Vec<Item> {
        let h = HostId::new("host-a");
        let session = Item::new(
            ItemId::on_host(EntityKind::Session, &h, "tmux/api"),
            "api",
            h.clone(),
            Profile::Personal,
            Detail::Session {
                mux: "tmux".into(),
                attached: true,
                key: Some("$1".into()),
                server_started: started,
            },
        );
        let window = Item::new(
            ItemId::on_host(EntityKind::Window, &h, "tmux/@1"),
            "@1",
            h.clone(),
            Profile::Personal,
            Detail::Window { index: 0 },
        )
        .child_of(&session.id);
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h,
            Profile::Personal,
            Detail::Pane {
                cwd: Some("/path/to/api".into()),
                command: Some(command.into()),
                chrome: None,
                title: None,
                idle,
                foreground_started: None,
            },
        )
        .child_of(&window.id);
        vec![session, window, pane]
    }

    fn agents_in(items: &[Item]) -> usize {
        items
            .iter()
            .filter(|i| i.kind() == EntityKind::Agent)
            .count()
    }

    /// tmux numbers panes from `%0` again after its server restarts: a status from
    /// before the server started is of an earlier pane with that id. A silent agent
    /// (blocked, waiting) from after it stays, however old its last event.
    #[test]
    fn a_status_from_before_the_tmux_server_started_is_of_an_earlier_pane() {
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let mut items = tmux_pane(Some(15), false, "claude");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 0, "the server is newer than the status");
        assert!(runs_of(&items, &h, &s).is_empty());
        let mut items = tmux_pane(Some(5), false, "claude");
        add_agents(&mut items, &h, &s, 2_000, Timeouts::default());
        assert_eq!(agents_in(&items), 1, "silent since, but this server's");
        // No start time read: the status stands.
        let mut items = tmux_pane(None, false, "claude");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 1);
    }

    /// An agent typed into a shell pane that exited without `SessionEnd` (killed,
    /// crashed) leaves the pane idle: no agent. One that is not idle keeps it.
    #[test]
    fn an_idle_pane_ends_its_agent() {
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let mut items = tmux_pane(Some(5), true, "zsh");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 0);
        assert!(runs_of(&items, &h, &s).is_empty());
        let mut items = tmux_pane(Some(5), false, "zsh");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 1, "a shell in front, but not idle");
    }

    /// The pane's foreground started at `at`, as the multiplexer read it.
    fn started_at(items: &mut [Item], at: i64) {
        if let Detail::Pane {
            foreground_started, ..
        } = &mut items[2].detail
        {
            *foreground_started = Some(at);
        }
    }

    /// An agent killed without `SessionEnd`, then a TUI (`aerc`) or anything else
    /// that sits silent (`sudo` at its prompt, `ssh`, a REPL) run in its pane: the
    /// pane is not idle, but what holds it started after the agent last spoke, so
    /// it is not the agent. No agent, rather than one silent forever.
    #[test]
    fn a_program_started_after_the_agents_last_event_ends_it() {
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let t = Timeouts::default();
        let later = 10 + t.silent_after + 60;
        for program in ["aerc", "slk", "sudo", "ssh", "python3"] {
            let mut items = tmux_pane(Some(5), false, program);
            started_at(&mut items, 600);
            add_agents(&mut items, &h, &s, later, t);
            assert_eq!(agents_in(&items), 0, "{program}");
            assert!(runs_of(&items, &h, &s).is_empty(), "{program}");
        }
        // The same in a Rex block, which is never judged idle.
        let mut e = ev(10, "%3", Signal::Working);
        e.pane = Panes {
            rex: Some("%3".into()),
            ..Panes::default()
        };
        let s = Statuses::fold(&[e]);
        let mut items = tmux_pane(None, false, "aerc");
        items[2].id = ItemId::on_host(EntityKind::Pane, &h, "rex/%3");
        started_at(&mut items, 600);
        add_agents(&mut items, &h, &s, later, t);
        assert_eq!(agents_in(&items), 0);
        assert!(runs_of(&items, &h, &s).is_empty());
    }

    /// A blocked agent that handed the terminal to a program it started after
    /// (`$EDITOR`, an interactive shell) keeps its row and its question; a working
    /// one in the same pane is ended by that program as before.
    #[test]
    fn a_blocked_agent_keeps_its_row_under_a_later_program() {
        let h = HostId::new("host-a");
        let t = Timeouts::default();
        let blocked = Signal::Blocked {
            kind: tde_store::signal::BlockKind::Approval,
            message: Some("may I?".into()),
        };
        let s = Statuses::fold(&[ev(10, "%3", blocked)]);
        let mut items = tmux_pane(Some(5), false, "nvim");
        started_at(&mut items, 600);
        add_agents(&mut items, &h, &s, 700, t);
        assert_eq!(agents_in(&items), 1);
        assert_eq!(items[3].state, Some(tde_core::State::Blocked));
        assert_eq!(runs_of(&items, &h, &s).len(), 1);

        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let mut items = tmux_pane(Some(5), false, "nvim");
        started_at(&mut items, 600);
        add_agents(&mut items, &h, &s, 700, t);
        assert_eq!(agents_in(&items), 0);
        assert!(runs_of(&items, &h, &s).is_empty());
    }

    /// A live agent started before it reported anything: run as `node` (pi,
    /// opencode), by a wrapper script, or by `sh -c 'claude; zsh'` (whose group
    /// leader is the `sh`), it keeps its row, working or silent as before. A start
    /// read a second or two late (clock ticks, `ps` rounding) is not "after".
    #[test]
    fn a_foreground_from_before_the_agents_events_keeps_it() {
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let t = Timeouts::default();
        for (program, at) in [("node", 4), ("my-wrapper", 9), ("sh", 2), ("claude", 12)] {
            let mut items = tmux_pane(Some(1), false, program);
            started_at(&mut items, at);
            add_agents(&mut items, &h, &s, 20, t);
            assert_eq!(agents_in(&items), 1, "{program}");
            assert_eq!(items[3].state, Some(tde_core::State::Working), "{program}");
            let mut items = tmux_pane(Some(1), false, program);
            started_at(&mut items, at);
            add_agents(&mut items, &h, &s, 10 + t.silent_after, t);
            assert_eq!(items[3].state, Some(tde_core::State::Silent), "{program}");
        }
    }

    /// `claude --resume` in a pane whose old agent was killed: the program that
    /// holds the terminal is the agent's own and started after its last event. The
    /// pane gets an agent row at once, idle and claiming nothing of the old run
    /// (no session, no question), and never stalled on elapsed time alone. A
    /// program that is not the agent's (`aerc`, `node`) or a blocked old agent
    /// changes nothing.
    #[test]
    fn a_resumed_agent_has_a_row_at_once() {
        let h = HostId::new("host-a");
        let t = Timeouts::default();
        let rows = |s: &Statuses, program: &str, now: i64| {
            let mut items = tmux_pane(Some(1), false, program);
            started_at(&mut items, 600);
            let s = resumed(&items, &h, s);
            add_agents(&mut items, &h, &s, now, t);
            (
                agents_in(&items),
                items.get(3).and_then(|i| i.state),
                s.len(),
            )
        };
        for old in [Signal::Working, Signal::Done, Signal::SessionEnd] {
            let s = Statuses::fold(&[ev(10, "%3", old)]);
            let (n, state, _) = rows(&s, "claude", 601);
            assert_eq!((n, state), (1, Some(tde_core::State::Idle)));
            // Silent for hours after: quiet, never silent.
            let (_, state, _) = rows(&s, "claude", 600 + t.silent_after + 60);
            assert_ne!(state, Some(tde_core::State::Silent));
            let (_, state, _) = rows(&s, "claude", 600 + 24 * 3600);
            assert_eq!(state, Some(tde_core::State::Quiet));
        }
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        for program in ["aerc", "node", "zsh"] {
            assert_eq!(rows(&s, program, 601).0, 0, "{program}");
        }
        let blocked = Statuses::fold(&[ev(
            10,
            "%3",
            Signal::Blocked {
                kind: tde_store::BlockKind::Approval,
                message: Some("Bash".into()),
            },
        )]);
        let (n, state, _) = rows(&blocked, "claude", 601);
        assert_eq!((n, state), (1, Some(tde_core::State::Blocked)));
        // The old session is not claimed: no run is linked to it.
        let mut items = tmux_pane(Some(1), false, "claude");
        started_at(&mut items, 600);
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let s = resumed(&items, &h, &s);
        assert_eq!(s.get("tmux:%3").and_then(|x| x.session.clone()), None);
        assert!(
            runs_of(&items, &h, &s)
                .values()
                .all(|r| r.session.is_none())
        );
    }

    /// A blocked status from before the tmux server started is of an earlier pane
    /// with the same id, so the agent now in it has its row; one from after keeps
    /// its question.
    #[test]
    fn a_blocked_status_of_an_earlier_pane_gives_way_to_the_agent_now_in_it() {
        let h = HostId::new("host-a");
        let t = Timeouts::default();
        let blocked = |at| {
            Statuses::fold(&[ev(
                at,
                "%3",
                Signal::Blocked {
                    kind: tde_store::BlockKind::Approval,
                    message: Some("Bash".into()),
                },
            )])
        };
        for (at, want) in [(10, tde_core::State::Idle), (550, tde_core::State::Blocked)] {
            let mut items = tmux_pane(Some(500), false, "claude");
            started_at(&mut items, 600);
            let s = blocked(at);
            let s = resumed(&items, &h, &s);
            add_agents(&mut items, &h, &s, 610, t);
            assert_eq!(items[3].state, Some(want), "blocked at {at}");
            if let Detail::Agent { .. } = items[3].detail {
                assert_eq!(s.get("tmux:%3").and_then(|x| x.cwd.clone()), None);
            }
        }
    }

    /// The resumed agent's first event (`SessionStart`, source `resume`) carries the
    /// old session id: the row goes on with that session's name, and what the old
    /// process left (a block, a turn) is gone. With a new id it is that session's.
    #[test]
    fn a_resumed_agents_first_event_continues_its_old_session() {
        let h = HostId::new("host-a");
        let t = Timeouts::default();
        let old = [ev(
            10,
            "%3",
            Signal::Blocked {
                kind: tde_store::BlockKind::Approval,
                message: Some("Bash".into()),
            },
        )];
        let store = |program: &str, session: &str| {
            (program == "claude" && session == "s")
                .then(|| SessionName::new("Auth checks", true))
                .flatten()
        };
        let row = |events: &[Event]| {
            let mut items = tmux_pane(Some(1), false, "claude");
            started_at(&mut items, 600);
            let s = Statuses::fold(events);
            let s = resumed(&items, &h, &s);
            add_agents(&mut items, &h, &s, 610, t);
            name_agents(&mut items, &h, &s, &store);
            assert_eq!(agents_in(&items), 1);
            match &items[3].detail {
                Detail::Agent { name, name_set, .. } => (items[3].state, name.clone(), *name_set),
                d => panic!("not an agent: {d:?}"),
            }
        };
        let mut same: Vec<Event> = old.to_vec();
        same.push(ev(605, "%3", Signal::SessionStart));
        assert_eq!(
            row(&same),
            (
                Some(tde_core::State::Idle),
                Some("Auth checks".to_owned()),
                true
            ),
            "the old session's name, and no old block"
        );
        let mut other: Vec<Event> = old.to_vec();
        let mut start = ev(605, "%3", Signal::SessionStart);
        start.session = Some("new".into());
        other.push(start);
        assert_eq!(row(&other), (Some(tde_core::State::Idle), None, false));
        // Before it reports, the row has no session to name.
        let killed = [ev(10, "%3", Signal::Working)];
        assert_eq!(row(&killed), (Some(tde_core::State::Idle), None, false));
    }

    /// A full-screen program the shell hook reported (`aerc` from fish) starts in
    /// the second its `shell start` is stamped: the status is that program's own, so
    /// the start-time rule keeps it, and a shell command never stalls (#51). One
    /// row, working, however long it runs.
    #[test]
    fn a_tui_the_shell_hook_reported_stays_one_working_row() {
        let h = HostId::new("host-a");
        let mut e = ev(
            10,
            "%3",
            Signal::ShellCommand {
                shell: "fish".into(),
                program: Some("aerc".into()),
            },
        );
        e.agent = tde_store::signal::SHELL_AGENT.into();
        let s = Statuses::fold(&[e]);
        let t = Timeouts::default();
        for now in [10 + t.silent_after, 10 + 24 * 3600] {
            let mut items = tmux_pane(Some(1), false, "aerc");
            started_at(&mut items, 10);
            add_agents(&mut items, &h, &s, now, t);
            assert_eq!(agents_in(&items), 1, "at {now}");
            assert_eq!(items[3].state, Some(tde_core::State::Working), "at {now}");
        }
    }

    /// tde's own pane (the nav, a sidebar) runs no agent, whatever an old status
    /// left open under its id says.
    #[test]
    fn no_agent_is_put_in_tdes_own_pane() {
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working)]);
        let mut items = tmux_pane(Some(5), false, "tde");
        if let Detail::Pane { chrome, .. } = &mut items[2].detail {
            *chrome = Some("nav".into());
        }
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 0);
        assert!(runs_of(&items, &h, &s).is_empty());
    }

    /// Rex and zellij panes are never judged idle: the rule needs tmux's answer.
    #[test]
    fn only_a_tmux_pane_is_judged_idle() {
        let h = HostId::new("host-a");
        let mut e = ev(10, "%3", Signal::Working);
        e.pane = Panes {
            rex: Some("%3".into()),
            ..Panes::default()
        };
        let s = Statuses::fold(&[e]);
        let mut items = tmux_pane(None, true, "zsh");
        items[2].id = ItemId::on_host(EntityKind::Pane, &h, "rex/%3");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 1);
    }

    /// A Rex status names its block alone (`$REX_BLOCK`); the Rex adapter keys the
    /// pane by session and block. The agent still lands on that pane.
    #[test]
    fn a_rex_agent_finds_its_pane_under_its_session() {
        let h = HostId::new("host-a");
        let mut e = ev(10, "%3", Signal::Working);
        e.pane = Panes {
            rex: Some("block:b1".into()),
            ..Panes::default()
        };
        let s = Statuses::fold(&[e]);
        let mut items = tmux_pane(None, false, "claude");
        let pane = ItemId::on_host(EntityKind::Pane, &h, "rex/session:s1/block:b1");
        items[2].id = pane.clone();
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 1);
        let agent = ItemId::on_host(EntityKind::Agent, &h, "rex:block:b1");
        assert!(
            items[2].links.iter().any(|l| l.to == agent),
            "the pane runs the agent"
        );
        assert_eq!(runs_of(&items, &h, &s).len(), 1);
        // Another block in the same session is not it.
        items.retain(|i| i.kind() != EntityKind::Agent);
        items[2].links.clear();
        items[2].id = ItemId::on_host(EntityKind::Pane, &h, "rex/session:s1/block:b2");
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(agents_in(&items), 0);
    }

    /// What a running agent's conversation is found by: its session id, its pane's
    /// directory before the one its hooks reported, and its first event.
    #[test]
    fn runs_carry_the_session_the_panes_directory_and_the_start() {
        let h = HostId::new("host-a");
        let pane = |key: &str, cwd: Option<&str>| {
            Item::new(
                ItemId::on_host(EntityKind::Pane, &h, &format!("tmux/{key}")),
                key,
                h.clone(),
                Profile::Personal,
                Detail::pane(cwd, Some("claude")),
            )
        };
        let items = vec![pane("%3", Some("/path/to/project")), pane("%4", None)];
        let mut hooked = ev(12, "%4", Signal::Done);
        hooked.cwd = Some("/path/to/other".into());
        let s = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(15, "%3", Signal::Done),
            ev(11, "%4", Signal::Working),
            hooked,
            // A pane the multiplexer did not report: no run.
            ev(10, "%9", Signal::Done),
        ]);
        let runs = runs_of(&items, &h, &s);
        assert_eq!(runs.len(), 2, "{runs:#?}");
        let r3 = &runs[&ItemId::new("agent:host-a:tmux:%3")];
        assert_eq!(r3.session.as_deref(), Some("s"));
        assert_eq!(r3.cwd.as_deref(), Some("/path/to/project"));
        assert_eq!(r3.started, Some(10));
        let r4 = &runs[&ItemId::new("agent:host-a:tmux:%4")];
        assert_eq!(
            r4.cwd.as_deref(),
            Some("/path/to/other"),
            "the hooks' directory"
        );
    }

    /// The store is read only for agents whose rows show what they said: a done agent
    /// the user has seen asks for no read, and the same agents are read once.
    #[test]
    fn a_viewed_done_agent_reads_no_conversation_store() {
        let t = Timeouts::default();
        let done = Statuses::fold(&[ev(10, "%3", Signal::Working), ev(20, "%3", Signal::Done)]);
        let seen = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", Signal::Done),
            ev(25, "%3", Signal::Viewed),
        ]);
        assert!(talk_wants(&seen, 30, t, None).is_empty());
        let cache = TalkCache::default();
        let reads = std::cell::Cell::new(0);
        let read = |p: &std::collections::BTreeSet<String>| {
            reads.set(reads.get() + 1);
            assert!(p.contains("claude"), "{p:?}");
            (Vec::new(), Vec::new())
        };
        assert!(
            cache
                .get(talk_wants(&seen, 30, t, None), 30, read)
                .0
                .is_empty()
        );
        assert_eq!(reads.get(), 0, "a seen agent reads nothing");
        cache.get(talk_wants(&done, 30, t, None), 30, read);
        cache.get(talk_wants(&done, 35, t, None), 35, read);
        assert_eq!(reads.get(), 1, "the same unseen agent is read once");
        let again = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", Signal::Done),
            ev(40, "%3", Signal::Working),
            ev(50, "%3", Signal::Done),
        ]);
        cache.get(talk_wants(&again, 55, t, None), 55, read);
        assert_eq!(reads.get(), 2, "a new turn is read again");
    }

    /// The same agents are read again after [`TALK_TTL`], so a final answer written
    /// after the done event shows; a read with warnings is kept for [`WARNED_TTL`]
    /// with its warnings said on each hit.
    #[test]
    fn a_talk_read_expires_and_a_warned_read_keeps_its_warnings_briefly() {
        let t = Timeouts::default();
        let done = Statuses::fold(&[ev(10, "%3", Signal::Working), ev(20, "%3", Signal::Done)]);
        let wants = |now| talk_wants(&done, now, t, None);
        let talk = |said: &str| tde_tui::talk::Talk {
            program: "claude".into(),
            session: "s".into(),
            said: Some(said.into()),
            ..tde_tui::talk::Talk::default()
        };
        let cache = TalkCache::default();
        let (got, _) = cache.get(wants(30), 30, |_| (vec![talk("last turn")], Vec::new()));
        assert_eq!(got[0].said.as_deref(), Some("last turn"));
        let (got, _) = cache.get(wants(59), 59, |_| panic!("within the TTL: no read"));
        assert_eq!(got[0].said.as_deref(), Some("last turn"));
        let (got, _) = cache.get(wants(60), 60, |_| (vec![talk("final")], Vec::new()));
        assert_eq!(
            got[0].said.as_deref(),
            Some("final"),
            "read again after 30s"
        );
        // A store that fails: its read is kept for a few seconds, its warnings said
        // on every tick of them, then it is tried again.
        let warned = TalkCache::default();
        let reads = std::cell::Cell::new(0);
        let fail = |_: &std::collections::BTreeSet<String>| {
            reads.set(reads.get() + 1);
            (vec![talk("partial")], vec!["store: locked".to_owned()])
        };
        for now in [30, 31, 34] {
            let (got, w) = warned.get(wants(now), now, fail);
            assert_eq!(w, ["store: locked"], "tick {now}");
            assert_eq!(got[0].said.as_deref(), Some("partial"));
        }
        assert_eq!(reads.get(), 1, "not read again within {WARNED_TTL}s");
        let (_, w) = warned.get(wants(35), 35, fail);
        assert_eq!(w, ["store: locked"]);
        assert_eq!(reads.get(), 2, "tried again after {WARNED_TTL}s");
        let (_, w) = warned.get(wants(40), 40, |_| (vec![talk("whole")], Vec::new()));
        assert!(w.is_empty(), "a clean read clears them");
    }

    /// The agent under the cursor shows what it last said whatever its state, so
    /// its conversation is read too: a seen done agent, and a working one.
    #[test]
    fn the_cursors_agent_is_read_whatever_its_state() {
        let t = Timeouts::default();
        let h = HostId::new("host-a");
        let seen = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", Signal::Done),
            ev(25, "%3", Signal::Viewed),
            ev(10, "%4", Signal::Working),
        ]);
        assert!(talk_wants(&seen, 30, t, None).is_empty());
        let on = |key: &str| ItemId::new(format!("agent:host-a:tmux:{key}"));
        let w = talk_wants(&seen, 30, t, Some((&h, &on("%3"))));
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(w[0].0, "tmux:%3");
        let w = talk_wants(&seen, 30, t, Some((&h, &on("%4"))));
        assert_eq!(w[0].0, "tmux:%4", "a working agent under the cursor too");
        let idle = Statuses::fold(&[ev(10, "%5", Signal::Working), ev(12, "%5", Signal::Idle)]);
        assert!(talk_wants(&idle, 30, t, None).is_empty());
        let w = talk_wants(&idle, 30, t, Some((&h, &on("%5"))));
        assert_eq!(w.len(), 1, "an idle agent under the cursor too");
    }

    /// A read in the very second of an agent's done event does not stand for it: the
    /// final answer may have been written after. A read a second later does.
    #[test]
    fn a_read_in_the_second_of_a_done_event_does_not_stand_for_it() {
        let t = Timeouts::default();
        let s = Statuses::fold(&[ev(10, "%3", Signal::Working), ev(20, "%3", Signal::Done)]);
        let cache = TalkCache::default();
        let reads = std::cell::Cell::new(0);
        let read = |_: &std::collections::BTreeSet<String>| {
            reads.set(reads.get() + 1);
            (Vec::new(), Vec::new())
        };
        cache.get(talk_wants(&s, 20, t, None), 20, read);
        cache.get(talk_wants(&s, 21, t, None), 21, read);
        assert_eq!(
            reads.get(),
            2,
            "the read at 20 did not stand for the done at 20"
        );
        cache.get(talk_wants(&s, 22, t, None), 22, read);
        assert_eq!(reads.get(), 2, "the read at 21 stands");
    }

    /// A wanted program the kept read did not read is read; one it did is not.
    #[test]
    fn a_new_program_is_read_and_a_read_one_is_not() {
        let want = |program: &str, key: &str| (key.to_owned(), program.to_owned(), 10, 5);
        let cache = TalkCache::default();
        let asked = std::cell::RefCell::new(Vec::new());
        let read = |p: &std::collections::BTreeSet<String>| {
            asked
                .borrow_mut()
                .push(p.iter().cloned().collect::<Vec<_>>());
            (Vec::new(), Vec::new())
        };
        cache.get(vec![want("claude", "a")], 20, read);
        cache.get(vec![want("claude", "a"), want("pi", "b")], 21, read);
        cache.get(vec![want("pi", "b")], 22, read);
        assert_eq!(
            *asked.borrow(),
            [
                vec!["claude".to_owned()],
                vec!["claude".to_owned(), "pi".to_owned()]
            ],
            "pi alone is a hit"
        );
    }

    /// The cursor settling on A, on B, on a header (no agent), and on A again, with
    /// the same programs and no newer turn, reads the stores once.
    #[test]
    fn cursor_moves_between_agents_read_the_stores_once() {
        let t = Timeouts::default();
        let h = HostId::new("host-a");
        let s = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", Signal::Done),
            ev(21, "%3", Signal::Viewed),
            ev(10, "%4", Signal::Working),
            ev(15, "%4", Signal::Idle),
        ]);
        let on = |key: &str| ItemId::new(format!("agent:host-a:tmux:{key}"));
        let (a, b) = (on("%3"), on("%4"));
        let cache = TalkCache::default();
        let reads = std::cell::Cell::new(0);
        let read = |_: &std::collections::BTreeSet<String>| {
            reads.set(reads.get() + 1);
            (Vec::new(), Vec::new())
        };
        for (now, cursor) in [(30, Some(&a)), (31, Some(&b)), (32, None), (33, Some(&a))] {
            let wants = talk_wants(&s, now, t, cursor.map(|c| (&h, c)));
            cache.get(wants, now, read);
        }
        assert_eq!(reads.get(), 1, "one read covers them all");
        // A newer turn of the cursor's agent is read again.
        let newer = Statuses::fold(&[ev(10, "%4", Signal::Working), ev(40, "%4", Signal::Done)]);
        cache.get(talk_wants(&newer, 41, t, Some((&h, &b))), 41, read);
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn heartbeats_from_a_blocked_agents_session_do_not_move_what_the_guard_compares() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::pane(None, Some("claude")),
        );
        let ask = Signal::Blocked {
            kind: tde_store::signal::BlockKind::Approval,
            message: Some("Bash".into()),
        };
        let at_ask = Statuses::fold(&[ev(10, "%3", Signal::Working), ev(20, "%3", ask.clone())]);
        let busy = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", ask),
            // Parallel subagents: tool calls keep coming while the ask waits.
            ev(25, "%3", Signal::Tool),
            ev(31, "%3", Signal::Tool),
        ]);
        let guard = |s: &Statuses| block_of(s.iter().next().expect("a status").1);
        // What the card was drawn from, and what the send guard reads again, agree.
        assert_eq!(guard(&at_ask), guard(&busy), "the send is not refused");
        let mut items = vec![pane];
        add_agents(&mut items, &h, &busy, 40, Timeouts::default());
        assert_eq!(items[1].changed_at, guard(&busy).since);
        assert_eq!(items[1].changed_at, Some(20));
    }

    #[test]
    fn a_silent_agents_age_is_its_silence_not_its_turn() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::pane(None, Some("claude")),
        );
        let s = Statuses::fold(&[ev(0, "%3", Signal::Working), ev(600, "%3", Signal::Tool)]);
        let mut items = vec![pane];
        add_agents(&mut items, &h, &s, 600 + 1300, Timeouts::default());
        assert_eq!(items[1].state, Some(tde_core::State::Silent));
        assert_eq!(items[1].changed_at, Some(600), "since its last output");
    }

    /// The local day starts at or before now, less than a day and an hour back (a
    /// day with a clock change is 23 or 25 hours long), and at a local midnight.
    #[test]
    fn the_local_day_starts_within_a_day_of_now() {
        for now in [0, 86_399, 86_400, 1_800_000_000, 1_800_043_200] {
            let start = local_day_start(now);
            assert!(start <= now, "{now}: {start}");
            assert!(now - start < 25 * 3600, "{now}: {start}");
        }
    }
}
