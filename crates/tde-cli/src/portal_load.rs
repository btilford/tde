//! The portal's sources, read on workers while it is on screen
//! ([`tde_tui::portal_feed`]): the multiplexer's sessions, the agents' statuses,
//! the saved conversations (History), the projects, then the bookmarks resolved
//! against all of them. Each answer is merged into the rows in the order the portal
//! always built them, so the rows once all are in are the ones it built before it
//! drew anything.
//!
//! Nothing here prints: the portal owns the screen. What a source could not read
//! is kept and said once the terminal is back ([`Feed::warnings`]).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tde_adapters::fake::sample_startups;
use tde_adapters::mux::{self, Binding, Env, MuxBridge, Startups};
use tde_adapters::{Adapter as _, BoundedRunner, Fake, SystemRunner};
use tde_core::{
    Config, EntityKind, Graph, HostId, Item, ItemId, Marks, MuxActions, MuxKind, Profile,
    ProfileFilter,
};
use tde_store::{Statuses, Timeouts};
use tde_tui::portal_feed::{Part, Pending, PortalFeed};
use tde_tui::section::{Load, Section};
use tde_tui::worker::Fetch;
use tde_tui::{Entries, NoMux, Portal, RecordingMux};

use crate::project::{self, PersistedFrecency, Problems};
use crate::stagger::Stagger;
use crate::{FAKE_HISTORY, LocalRead, conversation, nav, read_local, unix_now};

/// How long a source may read before it is shown as stalled. It keeps its spinner
/// and its answer still lands; the deadline only frees nothing up.
const DEADLINE: Duration = Duration::from_secs(30);

/// The multiplexer's part: its items, the session tde runs in, and which one it is.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sessions {
    items: Vec<Item>,
    current: Option<ItemId>,
    kind: Option<MuxKind>,
    warnings: Vec<String>,
}

/// The agents' part: the status log (the sample's agents are items of their own),
/// and which agents' results have been seen.
#[derive(Debug, Clone, Default)]
pub(crate) struct Agents {
    statuses: Option<Statuses>,
    items: Vec<Item>,
    viewed: HashSet<ItemId>,
}

/// The projects' part: their items, and what ranks and starts them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Projects {
    items: Vec<Item>,
    found: project::Found,
    warnings: Vec<String>,
}

/// The portal's sources and what has arrived of them. See the module docs.
pub(crate) struct Feed {
    sessions: Section<Sessions>,
    agents: Section<Agents>,
    history: Section<conversation::Found>,
    projects: Section<Projects>,
    /// The sample's bookmark items, added once every source is in.
    sample_marks: Vec<Item>,
    /// The multiplexer's keys for the `?` menu, read once it answered.
    keys: Option<Fetch<Vec<Binding>>>,
    host: HostId,
    filter: ProfileFilter,
    timeouts: Timeouts,
    fake: bool,
    /// Whether there are bookmarks to resolve: their chip shows only then.
    has_marks: bool,
    bridge: Option<MuxBridge>,
    fake_mux: Option<RecordingMux>,
    pending: Pending,
    no_mux: NoMux,
    env: Env,
    cwd: String,
    startups: Startups,
    /// The frecency file, read again with zoxide's scores once the projects are in.
    frecency_path: Option<PathBuf>,
    problems: Option<Problems>,
    stores: Option<tde_adapters::conversations::Stores>,
    warnings: Vec<String>,
    /// Whether the parts have been shown once.
    primed: bool,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feed")
            .field("fake", &self.fake)
            .field("warnings", &self.warnings)
            .finish_non_exhaustive()
    }
}

/// `items` of the kinds `keep` names.
fn of_kinds(items: &[Item], keep: &[EntityKind]) -> Vec<Item> {
    items
        .iter()
        .filter(|i| keep.contains(&i.kind()))
        .cloned()
        .collect()
}

/// The sample, as `tde portal --fake` shows it: its items and an older History.
pub(crate) fn sample() -> Vec<Item> {
    let mut items = Fake::sample().snapshot().unwrap_or_default();
    let host = HostId::new("host-a");
    items.extend(
        tde_adapters::conversations::history_sample(FAKE_HISTORY)
            .iter()
            .map(|c| c.to_item(&host, Profile::Personal)),
    );
    items
}

const SESSION_KINDS: [EntityKind; 4] = [
    EntityKind::Host,
    EntityKind::Session,
    EntityKind::Window,
    EntityKind::Pane,
];
const PROJECT_KINDS: [EntityKind; 4] = [
    EntityKind::Root,
    EntityKind::Project,
    EntityKind::Worktree,
    EntityKind::WorkItem,
];

/// Links and parents to items not (yet) there dropped, so the rows of the sources
/// that have arrived build a graph before the rest do.
fn prune(items: &mut [Item]) {
    let ids: HashSet<ItemId> = items.iter().map(|i| i.id.clone()).collect();
    for i in items {
        i.parents.retain(|p| ids.contains(p));
        i.links.retain(|l| ids.contains(&l.to));
    }
}

impl Feed {
    /// The sample's sources, `stagger` apart (`--fake-delay`).
    pub(crate) fn fake(stagger: Stagger, filter: ProfileFilter) -> Self {
        let delayed = move |n: u32, keep: &'static [EntityKind]| {
            move || {
                stagger.wait(n);
                of_kinds(&sample(), keep)
            }
        };
        let sessions = delayed(0, &SESSION_KINDS);
        let agents = delayed(1, &[EntityKind::Agent]);
        let history = delayed(2, &[EntityKind::Conversation]);
        let projects = delayed(3, &PROJECT_KINDS);
        let mut feed = Self::with(
            Section::new(
                "the sessions",
                move || {
                    Ok(Sessions {
                        items: sessions(),
                        ..Sessions::default()
                    })
                },
                DEADLINE,
            ),
            Section::new(
                "the agents",
                move || {
                    Ok(Agents {
                        items: agents(),
                        ..Agents::default()
                    })
                },
                DEADLINE,
            ),
            Section::new(
                "History",
                move || {
                    Ok(conversation::Found {
                        items: history(),
                        ..conversation::Found::default()
                    })
                },
                DEADLINE,
            ),
            Section::new(
                "the projects",
                move || {
                    Ok(Projects {
                        items: projects(),
                        found: project::Found {
                            scores: Vec::new(),
                            startups: sample_startups(),
                        },
                        warnings: Vec::new(),
                    })
                },
                DEADLINE,
            ),
            HostId::new("host-a"),
            filter,
        );
        feed.fake = true;
        feed.fake_mux = Some(RecordingMux::sample());
        feed.sample_marks = of_kinds(&sample(), &[EntityKind::Bookmark]);
        feed.has_marks = !feed.sample_marks.is_empty();
        feed
    }

    /// This machine's sources. `host` is read up front (a file), the rest on
    /// workers.
    pub(crate) fn live(
        config: &Arc<Config>,
        config_path: PathBuf,
        host: HostId,
        filter: ProfileFilter,
    ) -> Self {
        let timeouts = nav::timeouts(config);
        let c = Arc::clone(config);
        let sessions = Section::new(
            "the sessions",
            move || {
                let mut warnings = Vec::new();
                let LocalRead {
                    items,
                    current,
                    mux,
                    ..
                } = read_local(&c, Env::from_process(), true, &mut |w| warnings.push(w))
                    .map_err(|e| format!("{e:#}"))?;
                Ok(Sessions {
                    items,
                    current,
                    kind: mux,
                    warnings,
                })
            },
            DEADLINE,
        );
        let h = host.clone();
        let agents = Section::new(
            "the agents",
            move || {
                let statuses = nav::statuses().map_err(|e| format!("{e:#}"))?;
                let viewed = crate::viewed_agents(&h).map_err(|e| format!("{e:#}"))?;
                Ok(Agents {
                    statuses: Some(statuses),
                    items: Vec::new(),
                    viewed,
                })
            },
            DEADLINE,
        );
        let h = host.clone();
        let history = Section::new(
            "History",
            move || Ok(conversation::read(&h, timeouts)),
            DEADLINE,
        );
        let c = Arc::clone(config);
        let projects = Section::new(
            "the projects",
            move || {
                let mut warnings = Vec::new();
                let (found, items) = project::discover(&c, &config_path, &mut |w| warnings.push(w))
                    .map_err(|e| format!("{e:#}"))?;
                Ok(Projects {
                    items,
                    found,
                    warnings,
                })
            },
            DEADLINE,
        );
        let mut feed = Self::with(sessions, agents, history, projects, host, filter);
        feed.timeouts = timeouts;
        feed.stores = conversation::stores();
        feed.frecency_path = project::frecency_path().ok();
        feed
    }

    fn with(
        mut sessions: Section<Sessions>,
        mut agents: Section<Agents>,
        mut history: Section<conversation::Found>,
        mut projects: Section<Projects>,
        host: HostId,
        filter: ProfileFilter,
    ) -> Self {
        sessions.start();
        agents.start();
        history.start();
        projects.start();
        Self {
            sessions,
            agents,
            history,
            projects,
            sample_marks: Vec::new(),
            keys: None,
            host,
            filter,
            timeouts: Timeouts::default(),
            fake: false,
            has_marks: false,
            bridge: None,
            fake_mux: None,
            pending: Pending,
            no_mux: NoMux,
            env: Env::from_process(),
            cwd: std::env::current_dir()
                .map_or_else(|_| String::from("."), |d| d.display().to_string()),
            startups: Startups::new(),
            frecency_path: None,
            problems: None,
            stores: None,
            warnings: Vec::new(),
            primed: false,
        }
    }

    /// With bookmarks to resolve once every source is in: their chip shows.
    pub(crate) const fn with_marks(mut self, any: bool) -> Self {
        self.has_marks |= any;
        self
    }

    /// What the sources could not read, and why a source failed: said once the
    /// terminal is back.
    pub(crate) fn warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// What went wrong writing visits.
    pub(crate) const fn problems(&self) -> Option<&Problems> {
        self.problems.as_ref()
    }

    /// Whether every source of items has answered, or failed.
    fn items_in(&self) -> bool {
        !(self.sessions.is_loading()
            || self.agents.is_loading()
            || self.history.is_loading()
            || self.projects.is_loading())
    }

    /// Where each source stands, for the chips. The agents count with the
    /// sessions: their statuses go on its panes.
    fn parts(&self) -> Vec<Part> {
        let sessions = match (self.sessions.status(), self.agents.status()) {
            (Load::Ready(()) | Load::Stale((), _), a @ Load::Loading { .. }) => a,
            (s, _) => s,
        };
        let mut parts = vec![
            Part::new("sessions", sessions),
            Part::new("history", self.history.status()),
            Part::new("projects", self.projects.status()),
        ];
        if self.has_marks {
            let marks = if self.items_in() {
                Load::Ready(())
            } else {
                Load::loading()
            };
            parts.push(Part::new("bookmarks", marks));
        }
        parts
    }

    /// The items of every source that has answered, merged in the order the
    /// portal always built them.
    fn items(&self) -> Vec<Item> {
        let mut items = self
            .sessions
            .value()
            .map(|s| s.items.clone())
            .unwrap_or_default();
        if let Some(a) = self.agents.value() {
            items.extend(a.items.iter().cloned());
            if let Some(s) = &a.statuses {
                nav::add_agents(&mut items, &self.host, s, unix_now(), self.timeouts);
            }
        }
        if let Some(h) = self.history.value() {
            conversation::merge(&mut items, h);
        }
        if let Some(p) = self.projects.value() {
            tde_adapters::projects::link::yield_to(&mut items, &p.items);
            items.extend(p.items.iter().cloned());
        }
        items
    }

    /// Take in an answer that just came: what it sets beside the rows.
    fn arrived_sessions(&mut self, portal: &mut Portal) {
        let Some(s) = self.sessions.value().cloned() else {
            if let Some(why) = self.sessions.load().problem() {
                self.warnings.push(format!("sessions: {why}"));
            }
            return;
        };
        self.warnings.extend(s.warnings);
        portal.set_current(s.current.clone());
        let Some(kind) = s.kind else {
            return;
        };
        let m = mux::local(
            kind,
            SystemRunner,
            self.host.clone(),
            Profile::Personal,
            self.env.clone(),
        );
        self.bridge = Some(
            crate::lineage::bridge(m, &s.items, self.cwd.clone())
                .with_home(conversation::home())
                .with_current(s.current)
                .with_startups(self.startups.clone())
                .on_launch(conversation::record_launch),
        );
        // The `?` menu's keys: `tmux list-keys` or `rex keymap`, on a worker.
        let (host, env) = (self.host.clone(), self.env.clone());
        let mut keys = Fetch::new(
            move || {
                let read = BoundedRunner::within(Duration::from_secs(4));
                mux::local_shared(kind, read, host.clone(), Profile::Personal, env.clone())
                    .bindings()
                    .unwrap_or_default()
            },
            DEADLINE,
        );
        keys.start();
        self.keys = Some(keys);
    }

    fn arrived_projects(&mut self, portal: &mut Portal) {
        let Some(p) = self.projects.value().cloned() else {
            if let Some(why) = self.projects.load().problem() {
                self.warnings.push(format!("projects: {why}"));
            }
            return;
        };
        self.warnings.extend(p.warnings);
        self.startups = p.found.startups;
        portal.set_startups(self.startups.clone());
        if let Some(b) = self.bridge.as_mut() {
            b.set_startups(self.startups.clone());
        }
        // Frecency is the file plus zoxide's scores, which came with the projects.
        if let Some(path) = &self.frecency_path {
            let (frecency, problems, warning) = PersistedFrecency::load(path, p.found.scores);
            self.warnings.extend(warning);
            self.problems = Some(problems);
            portal.set_frecency(frecency);
        }
    }
}

impl PortalFeed for Feed {
    fn pump(&mut self, portal: &mut Portal) -> bool {
        if let Some(keys) = self.keys.as_mut().and_then(Fetch::poll)
            && let Some(b) = self.bridge.as_mut()
        {
            portal.set_mux_keys(b.keys_from(keys));
        }
        let mut changed = false;
        if self.sessions.poll() {
            self.arrived_sessions(portal);
            changed = true;
        }
        if self.agents.poll() {
            match self.agents.value() {
                Some(a) => portal.set_viewed(a.viewed.clone()),
                None => {
                    if let Some(why) = self.agents.load().problem() {
                        self.warnings.push(format!("agents: {why}"));
                    }
                }
            }
            changed = true;
        }
        if self.history.poll() {
            if let Some(h) = self.history.value() {
                self.warnings.extend(h.warnings.iter().cloned());
                portal.set_exporter(conversation::Exporter::of(
                    &h.items,
                    self.stores.clone(),
                    !self.fake,
                ));
            }
            changed = true;
        }
        if self.projects.poll() {
            self.arrived_projects(portal);
            changed = true;
        }
        if !self.primed {
            // The first frame: every source shown loading.
            self.primed = true;
            portal.set_parts(self.parts());
            if !changed {
                return true;
            }
        }
        if !changed {
            // The spinners still turn: the parts' times are the same.
            return false;
        }
        let mut items = self.items();
        let all_in = self.items_in();
        // Bookmarks resolve against every item: a bookmark whose target moved would
        // land on the wrong row against only some of them.
        let marks = all_in.then(|| {
            if self.fake {
                items.extend(self.sample_marks.iter().cloned());
                None
            } else {
                let mut m: Marks = portal.marks().clone();
                m.resolve(&items);
                let made = m.items(&items, &self.host);
                items.extend(made);
                Some(m)
            }
        });
        prune(&mut items);
        if let Some(b) = self.bridge.as_mut() {
            b.refresh(&items);
        }
        match Graph::build(items) {
            Ok(g) => portal.set_entries(Entries::build(&g.view(self.filter))),
            Err(e) => self.warnings.push(format!("{e}")),
        }
        if let Some(Some(m)) = marks {
            portal.set_marks(m);
        }
        portal.set_parts(self.parts());
        true
    }

    fn mux(&mut self) -> &mut dyn MuxActions {
        if let Some(m) = self.fake_mux.as_mut() {
            return m;
        }
        // Until the multiplexer answers, its actions say so; once it has, with none
        // installed (or the read failed), they say there is none.
        match self.bridge.as_mut() {
            Some(b) => b,
            None if self.sessions.is_loading() => &mut self.pending,
            None => &mut self.no_mux,
        }
    }

    fn loading(&self) -> bool {
        !self.items_in() || self.keys.as_ref().is_some_and(Fetch::busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// A source the test lets answer.
    fn gated<T: Send + 'static>(what: &str) -> (Section<T>, Sender<Result<T, String>>) {
        let (tx, rx): (_, Receiver<Result<T, String>>) = channel();
        let rx = Mutex::new(rx);
        let s = Section::new(
            what,
            move || {
                rx.lock()
                    .map_err(|e| e.to_string())?
                    .recv()
                    .map_err(|e| e.to_string())?
            },
            DEADLINE,
        );
        (s, tx)
    }

    fn pump_until(feed: &mut Feed, portal: &mut Portal, done: impl Fn(&Portal) -> bool) {
        for _ in 0..400 {
            feed.pump(portal);
            if done(portal) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never arrived");
    }

    fn names(portal: &Portal) -> Vec<String> {
        portal
            .entries()
            .rows
            .iter()
            .map(|r| r.name.clone())
            .collect()
    }

    #[test]
    fn rows_arrive_by_source_and_the_cursor_and_query_stay() {
        let all = sample();
        let (s, s_tx) = gated::<Sessions>("the sessions");
        let (a, a_tx) = gated::<Agents>("the agents");
        let (h, h_tx) = gated::<conversation::Found>("History");
        let (p, p_tx) = gated::<Projects>("the projects");
        let mut feed = Feed::with(s, a, h, p, HostId::new("host-a"), ProfileFilter::ALL);
        feed.fake = true;
        feed.fake_mux = Some(RecordingMux::sample());
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        // The first frame: nothing in, every source loading, no row.
        assert!(feed.pump(&mut portal), "the parts are shown");
        assert!(!feed.pump(&mut portal), "nothing more came");
        assert!(portal.loading());
        assert!(portal.entries().rows.is_empty());

        s_tx.send(Ok(Sessions {
            items: of_kinds(&all, &SESSION_KINDS),
            ..Sessions::default()
        }))
        .expect("send");
        pump_until(&mut feed, &mut portal, |p| !p.entries().rows.is_empty());
        assert!(portal.loading(), "the rest is still out");
        let first = names(&portal);
        assert!(!first.is_empty());
        // Type a query and move to a row: both stay as the rest arrives.
        for c in "a".chars() {
            portal.handle(tde_tui::Key::Char(c));
        }
        portal.handle(tde_tui::Key::Down);
        let on = portal.row_at(portal.cursor()).map(|e| e.id.clone());
        let query = portal.query().to_owned();

        a_tx.send(Ok(Agents {
            items: of_kinds(&all, &[EntityKind::Agent]),
            ..Agents::default()
        }))
        .expect("send");
        h_tx.send(Ok(conversation::Found {
            items: of_kinds(&all, &[EntityKind::Conversation]),
            ..conversation::Found::default()
        }))
        .expect("send");
        p_tx.send(Err("no roots".into())).expect("send");
        pump_until(&mut feed, &mut portal, |p| !p.loading());
        assert_eq!(portal.query(), query);
        assert_eq!(
            portal.row_at(portal.cursor()).map(|e| e.id.clone()),
            on,
            "the cursor stays on its row"
        );
        assert!(portal.entries().rows.len() > first.len());
        assert_eq!(
            tde_tui::portal_feed::failures(portal.parts()),
            ["projects: no roots"]
        );
        assert_eq!(feed.warnings(), ["projects: no roots"]);
    }

    #[test]
    fn actions_before_the_sessions_say_they_are_still_loading() {
        let (s, _s_tx) = gated::<Sessions>("the sessions");
        let (a, _a) = gated::<Agents>("the agents");
        let (h, _h) = gated::<conversation::Found>("History");
        let (p, _p) = gated::<Projects>("the projects");
        let mut feed = Feed::with(s, a, h, p, HostId::new("host-a"), ProfileFilter::ALL);
        let t = tde_core::Target {
            id: ItemId::new("session:host-a/main"),
            name: "main".into(),
            path: None,
        };
        let e = feed.mux().switch(&t).expect_err("pending");
        assert_eq!(e.to_string(), tde_tui::portal_feed::STILL_LOADING);
        assert!(feed.loading());
    }

    #[test]
    fn the_sample_fed_whole_is_the_sample_built_at_once() {
        let mut feed = Feed::fake(Stagger::default(), ProfileFilter::ALL);
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW).with_marks(
            Marks::from_items(&sample()),
            None,
            &[],
        );
        pump_until(&mut feed, &mut portal, |p| {
            !p.parts().is_empty() && !p.loading()
        });
        let whole = Graph::build(sample()).expect("sample");
        let mut want: Vec<String> = Entries::build(&whole.view(ProfileFilter::ALL))
            .rows
            .iter()
            .map(|r| r.id.to_string())
            .collect();
        let mut got: Vec<String> = portal
            .entries()
            .rows
            .iter()
            .map(|r| r.id.to_string())
            .collect();
        want.sort();
        got.sort();
        assert_eq!(got, want);
    }
}
