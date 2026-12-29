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
    Config, EntityKind, Graph, HostId, Item, ItemId, Marks, MuxActions, MuxError, MuxKey, MuxKind,
    Profile, ProfileFilter, Switched, Target, custom_actions::Prepared,
};
use tde_store::{Statuses, Timeouts};
use tde_tui::portal_feed::{Part, PortalFeed, Source, Unanswered};
use tde_tui::section::{Load, Section};
use tde_tui::worker::Fetch;
use tde_tui::{Entries, NoMux, Portal, RecordingMux};

use crate::portal_hosts::{self, Remote};
use crate::portal_open::{LiveRex, Opener};
use crate::project::{self, MuxSlot, PersistedFrecency, Problems};
use crate::stagger::Stagger;
use crate::{FAKE_HISTORY, LocalRead, conversation, nav, read_local, unix_now};

/// How long a source may read before it is shown as not answering: its chip and
/// its tab take the stalled glyph and the list says it is still waited for. Nothing
/// is cancelled; an answer that comes after the deadline still lands.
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
    /// The hosts of the config, each asked on its own worker. None for the sample
    /// and for a config without hosts.
    hosts: Vec<Remote>,
    /// What Enter on a row of one of those hosts does.
    opener: Opener,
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
    unanswered: Unanswered,
    no_mux: NoMux,
    env: Env,
    cwd: String,
    startups: Startups,
    /// The frecency file, read again with zoxide's scores once the projects are in.
    frecency_path: Option<PathBuf>,
    /// What went wrong writing visits: one list for the frecency the portal opened
    /// with and the one that replaces it once zoxide's scores are in.
    problems: Option<Problems>,
    /// The frecency file's warning was said already (when the portal opened).
    frecency_warned: bool,
    /// Where the previews' pane captures learn the multiplexer, once the sessions
    /// say which one runs (installed); they show loading until then.
    previews: Option<MuxSlot>,
    stores: Option<tde_adapters::conversations::Stores>,
    warnings: Vec<String>,
    /// Hosts were asked again since the last pump: their rows change (loading again)
    /// though no answer has come, so the rows are built again.
    retried: bool,
    /// Whether the parts have been handed to the portal once (the first frame).
    parts_shown: bool,
    /// The sources shown as past their deadline.
    stalled: Vec<Source>,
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
                Source::Sessions.what(),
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
                Source::History.what(),
                move || {
                    Ok(conversation::Found {
                        items: history(),
                        ..conversation::Found::default()
                    })
                },
                DEADLINE,
            ),
            Section::new(
                Source::Projects.what(),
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
            Source::Sessions.what(),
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
            Source::History.what(),
            move || Ok(conversation::read(&h, timeouts)),
            DEADLINE,
        );
        let c = Arc::clone(config);
        let projects = Section::new(
            Source::Projects.what(),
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
        feed.hosts = portal_hosts::start(&config.hosts, tde_store::state_dir().ok(), &feed.host);
        feed.opener = Opener::new(config.hosts.clone(), Box::new(LiveRex));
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
            hosts: Vec::new(),
            opener: Opener::new(tde_core::hosts::Hosts::new(), Box::new(LiveRex)),
            sample_marks: Vec::new(),
            keys: None,
            host,
            filter,
            timeouts: Timeouts::default(),
            fake: false,
            has_marks: false,
            bridge: None,
            fake_mux: None,
            unanswered: Unanswered,
            no_mux: NoMux,
            env: Env::from_process(),
            cwd: std::env::current_dir()
                .map_or_else(|_| String::from("."), |d| d.display().to_string()),
            startups: Startups::new(),
            frecency_path: None,
            problems: None,
            frecency_warned: false,
            previews: None,
            stores: None,
            warnings: Vec::new(),
            retried: false,
            parts_shown: false,
            stalled: Vec::new(),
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

    /// The frecency the portal opened with writes its problems to `problems`, and
    /// its file's warning was said already when `warned`: the one made once the
    /// projects are in writes to the same list and does not say it again.
    pub(crate) fn with_frecency(mut self, problems: Problems, warned: bool) -> Self {
        self.problems = Some(problems);
        self.frecency_warned = warned;
        self
    }

    /// The previews' multiplexer, set once the sessions say which one runs.
    pub(crate) fn with_previews(mut self, slot: MuxSlot) -> Self {
        self.previews = Some(slot);
        self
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

    /// The sources of items that failed, by name: the bookmarks are not resolved
    /// against what is left.
    fn items_failed(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if matches!(self.sessions.load(), Load::Failed(_)) {
            out.push(Source::Sessions.name());
        }
        if matches!(self.agents.load(), Load::Failed(_)) {
            out.push("agents");
        }
        if matches!(self.history.load(), Load::Failed(_)) {
            out.push(Source::History.name());
        }
        if matches!(self.projects.load(), Load::Failed(_)) {
            out.push(Source::Projects.name());
        }
        out
    }

    /// The sources past their deadline, the agents with the sessions.
    fn stalled_now(&self) -> Vec<Source> {
        let mut out = Vec::new();
        if self.sessions.stalled() || (!self.sessions.is_loading() && self.agents.stalled()) {
            out.push(Source::Sessions);
        }
        if self.history.stalled() {
            out.push(Source::History);
        }
        if self.projects.stalled() {
            out.push(Source::Projects);
        }
        if portal_hosts::stalled(&self.hosts) {
            out.push(Source::Hosts);
        }
        out
    }

    /// Where each source stands, for the chips. The agents count with the
    /// sessions: their statuses go on its panes.
    fn parts(&self) -> Vec<Part> {
        let sessions = match (self.sessions.status(), self.agents.status()) {
            (Load::Ready(()) | Load::Stale((), _), a @ Load::Loading { .. }) => a,
            (s, _) => s,
        };
        let mut parts = vec![
            Part::new(Source::Sessions, sessions),
            Part::new(Source::History, self.history.status()),
            Part::new(Source::Projects, self.projects.status()),
        ];
        if !self.hosts.is_empty() {
            parts.push(Part::new(Source::Hosts, portal_hosts::status(&self.hosts)));
        }
        if self.has_marks {
            let failed = self.items_failed();
            let marks = if !self.items_in() {
                Load::loading()
            } else if failed.is_empty() {
                Load::Ready(())
            } else {
                Load::Failed(format!("not resolved: {} did not load", failed.join(", ")))
            };
            parts.push(Part::new(Source::Bookmarks, marks));
        }
        for p in &mut parts {
            p.stalled = self.stalled.contains(&p.source);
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
                let s = nav::resumed(&items, &self.host, s);
                nav::add_agents(&mut items, &self.host, &s, unix_now(), self.timeouts);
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

    /// The items of the hosts of the config, as they stand, beside `local`'s.
    fn remote_items(&self, local: &[Item]) -> Vec<Item> {
        let taken: HashSet<ItemId> = local.iter().map(|i| i.id.clone()).collect();
        portal_hosts::items(&self.hosts, &taken, &self.host)
    }

    /// Take in an answer that just came: what it sets beside the rows.
    fn arrived_sessions(&mut self, portal: &mut Portal) {
        let Some(s) = self.sessions.value().cloned() else {
            if let Some(why) = self.sessions.load().problem() {
                self.warnings.push(format!("sessions: {why}"));
            }
            if let Some(slot) = &self.previews {
                slot.set(None, self.host.clone());
            }
            return;
        };
        self.warnings.extend(s.warnings);
        portal.set_current(s.current.clone());
        // The previews capture panes through the multiplexer the sessions were read
        // from, an installed one, or none.
        if let Some(slot) = &self.previews {
            slot.set(s.kind, self.host.clone());
        }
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
        // Its visit problems go to the same list as the first one's, and the file's
        // warning is said once.
        if let Some(path) = &self.frecency_path {
            let problems = self.problems.get_or_insert_with(Problems::default).clone();
            let (frecency, warning) = PersistedFrecency::load_into(path, p.found.scores, problems);
            if !self.frecency_warned {
                self.frecency_warned = warning.is_some();
                self.warnings.extend(warning);
            }
            portal.set_frecency(frecency);
        }
    }
}

impl PortalFeed for Feed {
    fn pump(&mut self, portal: &mut Portal) -> bool {
        // What changes the drawing without changing the rows: the `?` menu's keys,
        // a source going past its deadline, the first frame's parts.
        let mut redraw = false;
        if let Some(keys) = self.keys.as_mut().and_then(Fetch::poll)
            && let Some(b) = self.bridge.as_mut()
        {
            portal.set_mux_keys(b.keys_from(keys));
            redraw = true;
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
        if portal_hosts::poll(&mut self.hosts, &mut self.warnings) {
            changed = true;
        }
        if std::mem::take(&mut self.retried) {
            changed = true;
        }
        let stalled = self.stalled_now();
        if stalled != self.stalled {
            self.stalled = stalled;
            redraw = true;
        }
        if !self.parts_shown {
            // The first frame: every source shown loading.
            self.parts_shown = true;
            redraw = true;
        }
        if !changed {
            if redraw {
                portal.set_parts(self.parts());
            }
            // Otherwise the spinners still turn: the parts' times are the same.
            return redraw;
        }
        let mut items = self.items();
        // Bookmarks resolve against every item: a bookmark whose target moved would
        // land on the wrong row against only some of them. With a source failed,
        // they stay as they are (pointing where they were stored), and the portal's
        // own marks are not replaced, so nothing derived from part of the items is
        // ever written back.
        if self.items_in() {
            if self.fake {
                items.extend(self.sample_marks.iter().cloned());
            } else if self.items_failed().is_empty() {
                let mut m: Marks = portal.marks().clone();
                m.resolve(&items);
                let made = m.items(&items, &self.host);
                items.extend(made);
                portal.set_marks(m);
            } else {
                let made = portal.marks().items(&items, &self.host);
                items.extend(made);
            }
        }
        prune(&mut items);
        if let Some(b) = self.bridge.as_mut() {
            b.refresh(&items);
        }
        // The multiplexer's bridge was given this machine's items alone: a host's
        // never enter its pane and session maps. The hosts' go in the graph after.
        let remote = self.remote_items(&items);
        let built = if remote.is_empty() {
            Graph::build(items)
        } else {
            let mut all = items.clone();
            all.extend(remote);
            // A host that breaks the graph never takes this machine's rows with it.
            Graph::build(all).or_else(|e| {
                self.warnings.push(format!(
                    "hosts: {}",
                    tde_core::text::clean_line(&e.to_string())
                ));
                Graph::build(items)
            })
        };
        match built {
            Ok(g) => portal.set_entries(Entries::build(&g.view(self.filter))),
            Err(e) => self.warnings.push(format!("{e}")),
        }
        portal.set_parts(self.parts());
        true
    }

    fn mux(&mut self) -> &mut dyn MuxActions {
        self
    }

    fn loading(&self) -> bool {
        !self.items_in()
            || portal_hosts::loading(&self.hosts)
            || self.keys.as_ref().is_some_and(Fetch::busy)
    }

    fn retry_hosts(&mut self, hosts: &[HostId]) -> String {
        let names = hosts
            .iter()
            .map(HostId::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if portal_hosts::retry(&mut self.hosts, hosts) == 0 {
            return format!("{names}: already being asked");
        }
        self.retried = true;
        format!("asking {names} again")
    }
}

impl Feed {
    /// The multiplexer actions go to: the recorder of the sample, the bridge once
    /// the multiplexer answered, or a stand-in that says why there is none.
    fn inner(&mut self) -> &mut dyn MuxActions {
        if let Some(m) = self.fake_mux.as_mut() {
            return m;
        }
        // Until the multiplexer answers, its actions say so; once it has, with none
        // installed (or the read failed), they say there is none.
        match self.bridge.as_mut() {
            Some(b) => b,
            None if self.sessions.is_loading() => &mut self.unanswered,
            None => &mut self.no_mux,
        }
    }
}

/// The feed is what the portal's actions go to: a row of another host opens through
/// ssh ([`crate::portal_open`]), anything else is the multiplexer's.
impl MuxActions for Feed {
    fn switch(&mut self, target: &Target) -> Result<Switched, MuxError> {
        let hosts = &self.hosts;
        if let Some(done) = self.opener.open(
            target,
            |name| portal_hosts::reach(hosts, name),
            &self.env,
            &self.host,
            &SystemRunner,
            &mut self.warnings,
        ) {
            return done;
        }
        self.inner().switch(target)
    }
    fn new_session(&mut self, target: &Target, name: &str) -> Result<Switched, MuxError> {
        self.inner().new_session(target, name)
    }
    fn rename(&mut self, target: &Target, name: &str) -> Result<(), MuxError> {
        self.inner().rename(target, name)
    }
    fn kill(&mut self, target: &Target) -> Result<(), MuxError> {
        self.inner().kill(target)
    }
    fn refresh(&mut self, items: &[Item]) {
        self.inner().refresh(items);
    }
    fn close_pane(&mut self, target: &Target) -> Result<(), MuxError> {
        self.inner().close_pane(target)
    }
    fn send(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        self.inner().send(target, text)
    }
    fn type_keys(&mut self, target: &Target, text: &str) -> Result<(), MuxError> {
        self.inner().type_keys(target, text)
    }
    /// As [`Feed::inner`] is chosen: the recorder of the sample, else the bridge. With
    /// neither, what a stand-in says (it types nothing).
    fn types_keys(&self) -> bool {
        match (&self.fake_mux, &self.bridge) {
            (Some(m), _) => m.types_keys(),
            (None, Some(b)) => b.types_keys(),
            (None, None) => false,
        }
    }
    fn sends(&self) -> bool {
        match (&self.fake_mux, &self.bridge) {
            (Some(m), _) => m.sends(),
            (None, Some(b)) => b.sends(),
            (None, None) => true,
        }
    }
    fn open(&mut self, action: &Prepared) -> Result<Switched, MuxError> {
        self.inner().open(action)
    }
    fn keys(&mut self) -> Vec<MuxKey> {
        self.inner().keys()
    }
    fn run_key(&mut self, key: &MuxKey) -> Result<(), MuxError> {
        self.inner().run_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// A source the test lets answer.
    fn gated<T: Send + 'static>(what: &str) -> (Section<T>, Sender<Result<T, String>>) {
        gated_within(what, DEADLINE)
    }

    /// [`gated`], shown as not answering after `deadline`.
    fn gated_within<T: Send + 'static>(
        what: &str,
        deadline: Duration,
    ) -> (Section<T>, Sender<Result<T, String>>) {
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
            deadline,
        );
        (s, tx)
    }

    /// Four gated sources on host-a, not fake: the sources answer what the test
    /// sends.
    struct Gates {
        s: Sender<Result<Sessions, String>>,
        a: Sender<Result<Agents, String>>,
        h: Sender<Result<conversation::Found, String>>,
        p: Sender<Result<Projects, String>>,
    }

    fn gated_feed(deadline: Duration) -> (Feed, Gates) {
        let (s, s_tx) = gated_within::<Sessions>("the sessions", deadline);
        let (a, a_tx) = gated_within::<Agents>("the agents", deadline);
        let (h, h_tx) = gated_within::<conversation::Found>("History", deadline);
        let (p, p_tx) = gated_within::<Projects>("the projects", deadline);
        let feed = Feed::with(s, a, h, p, HostId::new("host-a"), ProfileFilter::ALL);
        let gates = Gates {
            s: s_tx,
            a: a_tx,
            h: h_tx,
            p: p_tx,
        };
        (feed, gates)
    }

    /// The sample's sessions answer; the projects answer `projects`; the rest
    /// answer nothing found.
    fn answer(g: &Gates, projects: Result<Projects, String>) {
        let all = sample();
        g.s.send(Ok(Sessions {
            items: of_kinds(&all, &SESSION_KINDS),
            ..Sessions::default()
        }))
        .expect("send");
        g.a.send(Ok(Agents::default())).expect("send");
        g.h.send(Ok(conversation::Found::default())).expect("send");
        g.p.send(projects).expect("send");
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

    /// A host's snapshot with one session, as a host with `tde` says it.
    fn host_snapshot() -> tde_proto::Snapshot {
        let id = HostId::new("vps");
        let host = Item::new(
            ItemId::host(&id),
            "vps",
            id.clone(),
            Profile::Personal,
            tde_core::Detail::host(true),
        );
        let session = Item::new(
            ItemId::on_host(EntityKind::Session, &id, "deploys"),
            "deploys",
            id,
            Profile::Personal,
            tde_core::Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        );
        tde_proto::Snapshot::new(vec![host, session])
    }

    /// A host's kept rows show at once as loading, under the local ones, and when
    /// the host does not answer they turn to a cache with its age; the cursor the
    /// user moved stays on its row through both.
    #[test]
    fn a_host_s_rows_stream_in_and_the_cursor_stays_on_its_row() {
        use crate::portal_hosts::{Answer, Remote};
        let (mut feed, g) = gated_feed(DEADLINE);
        let (section, host_tx) = gated::<Answer>("the host vps");
        feed.hosts = vec![Remote::new(
            "vps",
            Some((host_snapshot(), tde_adapters::fake::FAKE_NOW - 7_300)),
            section,
        )];
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        answer(&g, Ok(Projects::default()));
        pump_until(&mut feed, &mut portal, |p| {
            p.entries().rows.iter().any(|r| r.name == "deploys")
        });
        assert!(portal.loading(), "the host is still out");
        assert!(feed.loading(), "the loop keeps pumping for it");
        let deploys = portal
            .entries()
            .rows
            .iter()
            .find(|r| r.name == "deploys")
            .expect("the kept row");
        assert_eq!(deploys.host_status, tde_tui::HostStatus::Loading);
        assert!(deploys.cached(), "a kept row is quiet");
        assert!(
            portal
                .parts()
                .iter()
                .any(|p| p.source == Source::Hosts && p.status.is_loading())
        );
        // The user moves to a local row; the host's answer must not move it.
        portal.handle(tde_tui::Key::Down);
        portal.handle(tde_tui::Key::Down);
        let on = portal.row_at(portal.cursor()).map(|e| e.id.clone());
        assert_ne!(
            on,
            Some(ItemId::on_host(
                EntityKind::Session,
                &HostId::new("vps"),
                "deploys"
            ))
        );
        host_tx
            .send(Ok(Answer::Down {
                why: "no answer in 2 s".to_owned(),
                cache: Some((host_snapshot(), tde_adapters::fake::FAKE_NOW - 7_300)),
            }))
            .expect("send");
        pump_until(&mut feed, &mut portal, |p| !p.loading());
        assert!(!feed.loading());
        assert_eq!(portal.row_at(portal.cursor()).map(|e| e.id.clone()), on);
        let vps = portal
            .entries()
            .hosts_with(tde_tui::HostStatus::Down)
            .find(|h| h.id == HostId::new("vps"))
            .expect("vps is down");
        assert_eq!(vps.cached_at, Some(tde_adapters::fake::FAKE_NOW - 7_300));
        assert_eq!(
            feed.warnings(),
            ["host vps: no answer in 2 s (showing what was kept)"]
        );
    }

    /// `C-r` asks a host again: one that was down shows its kept rows as loading
    /// while it is asked, then what it says; why it failed is said again when it
    /// fails again; one whose read is out is left to it.
    #[test]
    fn a_host_asked_again_loads_from_its_cache_and_says_why_again_if_it_fails_again() {
        use crate::portal_hosts::{Answer, Remote};
        let (mut feed, g) = gated_feed(DEADLINE);
        let (section, host_tx) = gated::<Answer>("the host vps");
        let at = tde_adapters::fake::FAKE_NOW - 7_300;
        feed.hosts = vec![Remote::new("vps", Some((host_snapshot(), at)), section)];
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        answer(&g, Ok(Projects::default()));
        let is = |p: &Portal, status| {
            p.entries()
                .hosts_with(status)
                .any(|h| h.id == HostId::new("vps"))
        };
        let down = || Answer::Down {
            why: "no answer in 2 s".to_owned(),
            cache: Some((host_snapshot(), at)),
        };
        host_tx.send(Ok(down())).expect("send");
        pump_until(&mut feed, &mut portal, |p| is(p, tde_tui::HostStatus::Down));
        let vps = [HostId::new("vps")];
        // While its first read is out it cannot be asked again.
        assert_eq!(feed.retry_hosts(&vps), "asking vps again");
        assert_eq!(feed.retry_hosts(&vps), "vps: already being asked");
        assert!(feed.loading(), "the loop keeps pumping for it");
        feed.pump(&mut portal);
        assert!(
            !is(&portal, tde_tui::HostStatus::Down),
            "no longer shown down while it is asked"
        );
        let row = portal
            .entries()
            .rows
            .iter()
            .find(|r| r.name == "deploys")
            .expect("the kept row stays");
        assert_eq!(row.host_status, tde_tui::HostStatus::Loading);
        // It fails again: down again, and said again.
        host_tx.send(Ok(down())).expect("send");
        pump_until(&mut feed, &mut portal, |p| is(p, tde_tui::HostStatus::Down));
        assert_eq!(
            feed.warnings(),
            [
                "host vps: no answer in 2 s (showing what was kept)",
                "host vps: no answer in 2 s (showing what was kept)"
            ]
        );
        // And once more, it answers.
        assert_eq!(feed.retry_hosts(&vps), "asking vps again");
        host_tx.send(Ok(Answer::Up(host_snapshot()))).expect("send");
        pump_until(&mut feed, &mut portal, |p| is(p, tde_tui::HostStatus::Up));
        assert!(feed.warnings().is_empty(), "an answer says nothing");
        assert!(!feed.loading());
    }

    /// Enter on a row of a host that did not answer says it is down, with no ssh and
    /// no waiting; one that answered opens through ssh; a local row still goes to the
    /// multiplexer.
    #[test]
    fn enter_on_a_remote_row_is_the_hosts_and_a_local_row_the_multiplexers() {
        use crate::portal_hosts::{Answer, Remote};
        let (mut feed, g) = gated_feed(DEADLINE);
        let (section, host_tx) = gated::<Answer>("the host vps");
        feed.hosts = vec![Remote::new("vps", None, section)];
        let mut hosts = tde_core::hosts::Hosts::new();
        hosts.insert("vps".to_owned(), tde_core::hosts::HostDef::default());
        feed.opener = Opener::new(hosts, Box::new(LiveRex));
        feed.env = Env::default();
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        answer(&g, Ok(Projects::default()));
        let remote = Target {
            id: ItemId::on_host(EntityKind::Session, &HostId::new("vps"), "tmux/deploys"),
            name: "deploys".to_owned(),
            path: None,
        };
        let local = Target {
            id: ItemId::on_host(EntityKind::Session, &feed.host.clone(), "tmux/api"),
            name: "api".to_owned(),
            path: None,
        };
        // Not answered yet: said so, and the local row is the multiplexer's (still
        // loading too, as nothing has answered).
        let e = feed.mux().switch(&remote).expect_err("loading");
        assert!(e.to_string().contains("has not answered yet"), "{e}");
        assert!(matches!(
            feed.mux().switch(&local),
            Err(MuxError::StillLoading)
        ));
        host_tx
            .send(Ok(Answer::Down {
                why: "no answer in 2 s".to_owned(),
                cache: None,
            }))
            .expect("send");
        for _ in 0..400 {
            feed.pump(&mut portal);
            if !portal_hosts::loading(&feed.hosts) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let e = feed.mux().switch(&remote).expect_err("down");
        assert_eq!(e.to_string(), "host vps is down: no answer in 2 s");
    }

    /// Whichever source answers first, a cursor no one moved ends on the first
    /// row: the projects first put `api` there, then the sessions rank a blocked
    /// agent above it.
    #[test]
    fn an_unmoved_cursor_stays_on_the_first_row_whatever_arrives_first() {
        let all = sample();
        let (s, s_tx) = gated::<Sessions>("the sessions");
        let (a, a_tx) = gated::<Agents>("the agents");
        let (h, h_tx) = gated::<conversation::Found>("History");
        let (p, p_tx) = gated::<Projects>("the projects");
        let mut feed = Feed::with(s, a, h, p, HostId::new("host-a"), ProfileFilter::ALL);
        feed.fake = true;
        feed.fake_mux = Some(RecordingMux::sample());
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        p_tx.send(Ok(Projects {
            items: of_kinds(&all, &PROJECT_KINDS),
            ..Projects::default()
        }))
        .expect("send");
        pump_until(&mut feed, &mut portal, |p| !p.entries().rows.is_empty());
        let before = portal.row_at(0).map(|e| e.id.clone());
        s_tx.send(Ok(Sessions {
            items: of_kinds(&all, &SESSION_KINDS),
            ..Sessions::default()
        }))
        .expect("send");
        a_tx.send(Ok(Agents {
            items: of_kinds(&all, &[EntityKind::Agent]),
            ..Agents::default()
        }))
        .expect("send");
        h_tx.send(Ok(conversation::Found::default())).expect("send");
        pump_until(&mut feed, &mut portal, |p| !p.loading());
        let first = portal.row_at(0).map(|e| e.id.clone());
        assert_ne!(first, before, "a row ranked above the first projects row");
        assert_eq!(portal.cursor(), 0);
        assert_eq!(portal.row_at(portal.cursor()).map(|e| e.id.clone()), first);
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
        let e = feed.mux().switch(&t).expect_err("still loading");
        assert_eq!(e, MuxError::StillLoading);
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

    #[test]
    fn the_sample_fed_whole_counts_what_the_sample_built_at_once_counts() {
        // The tab counts once every source is in, with no query: what `tde portal
        // --fake` counted when it built its rows at once.
        let mut feed = Feed::fake(Stagger::default(), ProfileFilter::ALL);
        let marks = Marks::from_items(&sample());
        let mut fed = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW).with_marks(
            marks.clone(),
            None,
            &[],
        );
        pump_until(&mut feed, &mut fed, |p| {
            !p.parts().is_empty() && !p.loading()
        });
        let whole = Graph::build(sample()).expect("sample");
        let built = Portal::new(
            Entries::build(&whole.view(ProfileFilter::ALL)),
            tde_adapters::fake::FAKE_NOW,
        )
        .with_marks(marks, None, &[]);
        for mode in tde_tui::Mode::ALL {
            assert_eq!(fed.count(mode), built.count(mode), "{mode:?}");
        }
    }

    #[test]
    fn the_multiplexers_keys_arriving_redraw_the_open_key_menu() {
        let (mut feed, _gates) = gated_feed(DEADLINE);
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        assert!(feed.pump(&mut portal), "the first frame");
        assert!(!feed.pump(&mut portal), "nothing came");
        let m = mux::local(
            MuxKind::Tmux,
            SystemRunner,
            HostId::new("host-a"),
            Profile::Personal,
            Env::default(),
        );
        feed.bridge = Some(MuxBridge::new(m, &[], "/path/to/here"));
        let mut keys = Fetch::new(
            || {
                vec![Binding {
                    table: mux::KeyTable::Prefix,
                    keys: "C-b c".into(),
                    command: "new-window".into(),
                    args: Vec::new(),
                    note: String::new(),
                    repeat: false,
                }]
            },
            DEADLINE,
        );
        keys.start();
        feed.keys = Some(keys);
        let mut drew = false;
        for _ in 0..400 {
            if feed.pump(&mut portal) {
                drew = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            drew,
            "the keys arriving are a change: the `?` menu shows them"
        );
        assert!(!feed.pump(&mut portal), "and only once");
    }

    #[test]
    fn a_source_past_its_deadline_is_shown_as_not_answering_and_still_lands() {
        let (mut feed, gates) = gated_feed(Duration::from_millis(30));
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW);
        assert!(feed.pump(&mut portal));
        std::thread::sleep(Duration::from_millis(60));
        assert!(feed.pump(&mut portal), "going stalled is a change to draw");
        let stalled: Vec<Source> = portal
            .parts()
            .iter()
            .filter(|p| p.stalled)
            .map(|p| p.source)
            .collect();
        assert_eq!(
            stalled,
            [Source::Sessions, Source::History, Source::Projects]
        );
        assert!(!feed.pump(&mut portal), "said once");
        assert!(portal.loading(), "still waited for");
        // A late answer still lands.
        answer(&gates, Ok(Projects::default()));
        pump_until(&mut feed, &mut portal, |p| !p.loading());
        assert!(portal.parts().iter().all(|p| !p.stalled));
        assert!(!portal.entries().rows.is_empty());
    }

    /// A bookmark stored on a session id that is gone, named as a session that is
    /// there: resolving moves it to that session.
    fn moved_mark(items: &[Item]) -> (Marks, String) {
        let session = items
            .iter()
            .find(|i| i.kind() == EntityKind::Session)
            .expect("a session");
        let marks = Marks::new(
            &[],
            vec![tde_core::StateMark {
                name: session.name.clone(),
                target: "session:host-a/gone".to_owned(),
                key: Some('z'),
                auto: false,
            }],
        )
        .0;
        (marks, session.id.to_string())
    }

    fn marks_after(projects: Result<Projects, String>) -> (Portal, String) {
        let (mut feed, gates) = gated_feed(DEADLINE);
        feed = feed.with_marks(true);
        let (marks, now_at) = moved_mark(&sample());
        let mut portal = Portal::new(Entries::default(), tde_adapters::fake::FAKE_NOW).with_marks(
            marks,
            None,
            &[],
        );
        answer(&gates, projects);
        pump_until(&mut feed, &mut portal, |p| {
            !p.parts().is_empty() && !p.loading()
        });
        (portal, now_at)
    }

    #[test]
    fn bookmarks_resolve_once_every_source_is_in() {
        let (portal, now_at) = marks_after(Ok(Projects::default()));
        let m = &portal.marks().all()[0];
        assert_eq!(portal.marks().target(m), now_at);
        assert!(
            tde_tui::portal_feed::failures(portal.parts()).is_empty(),
            "{:?}",
            portal.parts()
        );
    }

    #[test]
    fn bookmarks_are_not_resolved_against_part_of_the_items() {
        // The projects failed: the bookmarks stay as stored, and the portal (which
        // writes them back) never holds a target found among what is left.
        let (portal, _) = marks_after(Err("no roots".into()));
        let m = &portal.marks().all()[0];
        assert_eq!(portal.marks().target(m), "session:host-a/gone");
        assert_eq!(
            tde_tui::portal_feed::failures(portal.parts()),
            [
                "projects: no roots",
                "bookmarks: not resolved: projects did not load"
            ]
        );
    }
}
