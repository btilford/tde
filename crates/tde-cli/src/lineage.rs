//! Spawn lineage for this machine ([`tde_core::spawn`]): keeping rows in `tde.db`
//! and placing them on the graph the nav and the dashboard draw.
//!
//! Rows come from three places:
//!
//! - tde itself, when it creates a session or pane: every bridge tde makes keeps
//!   them ([`bridge`]), and `tde new` through [`record_created`];
//! - an agent's hooks, which inherit `TDE_SPAWN_PARENT` from the session the agent
//!   runs in and so name the agent that spawned theirs ([`record_agent`]);
//! - the daemon, the first time it sees a session tde did not make ([`Infer`]).
//!
//! Recording never fails a spawn or a hook: the child exists either way, and a row
//! that cannot be written leaves it at the top level.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tde_adapters::mux::{Env, Mux as _, MuxBridge, Tmux};
use tde_adapters::{BoundedRunner, LocalHost, SystemRunner};
use tde_core::spawn::{NodeKind, Spawn, SpawnParent, SpawnedBy};
use tde_core::{Graph, HostId, Item, ItemId, MuxKind, Profile};
use tde_proto::ipc::MuxSession;
use tde_store::{Phase, Statuses, WorktreeStore};

use crate::unix_now;

/// How long a tmux call made for lineage may take: it never holds up a spawn, a
/// read or a frame for longer.
const TMUX_WITHIN: Duration = Duration::from_secs(2);

/// How long a server pid read with `tmux display-message` is reused. A server that
/// restarts in that window is placed by its new pid a few seconds late.
const PID_TTL: Duration = Duration::from_secs(10);

/// Keep one row. Errors are dropped: see the module docs.
pub(crate) fn record(spawn: &Spawn) {
    if let Ok(store) = WorktreeStore::open_default() {
        let _ = store.record_spawn(spawn);
    }
}

/// A bridge over `mux` that keeps the lineage row of every session and pane it
/// creates ([`MuxBridge::on_spawn`]). Every bridge tde makes goes through here.
pub(crate) fn bridge(
    mux: Box<dyn tde_adapters::mux::Mux>,
    items: &[Item],
    cwd: impl Into<String>,
) -> MuxBridge {
    MuxBridge::new(mux, items, cwd)
        .on_spawn(record)
        .with_rex_remote(Box::new(tde_adapters::mux::RexServers(SystemRunner)))
}

/// Keep the row of `child`, a session or pane `mux` just created outside a bridge
/// (`tde new`).
pub(crate) fn record_created(mux: &dyn tde_adapters::mux::Mux, child: &ItemId) {
    if let Some(row) = tde_adapters::mux::spawn_record(mux, child, unix_now()) {
        record(&row);
    }
}

/// This machine's host id, asked once per process.
pub(crate) fn local_host() -> Option<HostId> {
    static HOST: OnceLock<Option<HostId>> = OnceLock::new();
    HOST.get_or_init(|| {
        LocalHost::new(SystemRunner, Profile::Personal)
            .host_id()
            .ok()
    })
    .clone()
}

/// The agent session running in `pane` of `kind`, from the status log. What
/// `TDE_SPAWN_PARENT`'s `agent` names.
pub(crate) fn agent_of_pane(kind: MuxKind, pane: &str) -> Option<String> {
    agent_in(&crate::nav::statuses().ok()?, kind, pane)
}

/// The agent session `statuses` say runs in `pane` of `kind` now: the newest
/// status reported from that pane whose agent has not ended. An agent that has
/// ended names no parent, even when it was the last to report from the pane.
fn agent_in(statuses: &Statuses, kind: MuxKind, pane: &str) -> Option<String> {
    statuses
        .iter()
        .filter(|(_, s)| s.pane.get(kind) == Some(pane) && s.phase != Phase::Ended)
        .filter_map(|(_, s)| Some((s.last, s.session.clone()?)))
        .max()
        .map(|(_, session)| session)
}

/// From a hook: the agent session `session` runs where `TDE_SPAWN_PARENT` (the
/// hook's environment, `raw`) says it was spawned. The parent is the agent that
/// spawned it, else the session and pane. Nothing when the variable is unset or
/// names nothing, or when it names this very agent.
///
/// `tmux` is the hook's `$TMUX`. When the parent's ids are tmux ids (`$N`, `%N`)
/// the row is a tmux row with that server's pid, so a session or pane id reused by
/// a later server is never taken for the parent.
pub(crate) fn agent_spawn(
    host: &str,
    session: &str,
    raw: Option<&str>,
    tmux: Option<&str>,
    now: i64,
) -> Option<Spawn> {
    let parent = SpawnParent::parse(raw?)?;
    if parent.agent.as_deref() == Some(session) {
        return None;
    }
    let tmux_ids = parent
        .session
        .as_deref()
        .is_some_and(|s| s.starts_with('$'))
        || parent.pane.as_deref().is_some_and(|p| p.starts_with('%'));
    let pid = tmux
        .filter(|_| tmux_ids)
        .and_then(tde_adapters::mux::tmux_var_pid);
    Some(Spawn {
        host: host.to_owned(),
        mux: pid.map(|_| MuxKind::Tmux),
        server_pid: pid,
        child: NodeKind::Agent,
        child_id: session.to_owned(),
        parent,
        created_at: now,
        inferred: false,
    })
}

/// [`agent_spawn`] kept, for `tde hook`: `raw` is the hook's `TDE_SPAWN_PARENT`,
/// `tmux` its `$TMUX`.
pub(crate) fn record_agent(session: &str, raw: Option<&str>, tmux: Option<&str>) {
    let Some(raw) = raw.filter(|r| !r.trim().is_empty()) else {
        return;
    };
    let Some(host) = local_host() else {
        return;
    };
    if let Some(spawn) = agent_spawn(host.as_str(), session, Some(raw), tmux, unix_now()) {
        record(&spawn);
    }
}

/// The daemon's inference: for each session of a multiplexer it has just seen for
/// the first time, where the session's environment says it was spawned from
/// ([`tde_adapters::mux::Mux::spawned_from`]), kept as an inferred row. Only tmux
/// keeps that environment where tde can read it.
///
/// Made once per daemon: the host id is asked once, and the store is opened the
/// first time there is a new session and kept.
pub(crate) struct Infer {
    host: Option<HostId>,
    env: Env,
    store: Mutex<Option<WorktreeStore>>,
}

impl Infer {
    /// For the daemon on `host`, whose own environment is `env`.
    pub(crate) fn new(host: Option<HostId>, env: Env) -> Self {
        Self {
            host,
            env,
            store: Mutex::new(None),
        }
    }

    /// The sessions `new` of `kind` on `server` (`None`: the daemon's own) were not
    /// in the read before.
    pub(crate) fn sessions(&self, kind: MuxKind, server: Option<&str>, new: &[MuxSession]) {
        if kind != MuxKind::Tmux || new.is_empty() {
            return;
        }
        let Some(host) = &self.host else {
            return;
        };
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        if store.is_none() {
            *store = WorktreeStore::open_default().ok();
        }
        let Some(store) = store.as_ref() else {
            return;
        };
        let runner = BoundedRunner::within(TMUX_WITHIN);
        let tmux = Tmux::new(runner, host.clone(), Profile::Personal, self.env.clone());
        let tmux = match server {
            Some(path) => tmux.on_socket_path(path),
            None => tmux,
        };
        let pid = tmux.server_pid();
        for s in new {
            let found =
                store.has_spawn(host.as_str(), MuxKind::Tmux, pid, NodeKind::Session, &s.id);
            if found.unwrap_or(true) {
                continue;
            }
            if let Some(parent) = tmux.spawned_from(&s.id) {
                let _ = store.record_spawn(&Spawn {
                    host: host.to_string(),
                    mux: Some(MuxKind::Tmux),
                    server_pid: pid,
                    child: NodeKind::Session,
                    child_id: s.id.clone(),
                    parent,
                    created_at: unix_now(),
                    inferred: true,
                });
            }
        }
    }
}

/// A multiplexer server, as [`crate::panes::server_of`] names it.
type Server = (MuxKind, Option<String>);

/// The live pid of the server of each multiplexer whose ids are numbered per
/// server (tmux) that a surface in `env` reads: the one `$TMUX` names, else the
/// default socket. A row matches a live session or pane only when its pid is the
/// pid of the very server the surface read it from.
fn live_pids(env: &Env) -> BTreeMap<Server, u32> {
    let server = crate::panes::server_of(MuxKind::Tmux, env);
    pids_of(env, server, cached_pid)
}

/// [`live_pids`] with `ask` reading the pid of a server by its socket path: `$TMUX`
/// names the server it is in and its pid, so a surface in tmux asks nothing.
fn pids_of(
    env: &Env,
    server: Option<String>,
    ask: impl FnOnce(&str) -> Option<u32>,
) -> BTreeMap<Server, u32> {
    let pid = match (env.tmux.is_some(), server.as_deref()) {
        (true, _) => env.tmux_server_pid(),
        (false, Some(path)) => ask(path),
        (false, None) => None,
    };
    pid.map(|p| ((MuxKind::Tmux, server), p))
        .into_iter()
        .collect()
}

/// The pid of the tmux server on socket `path`, read with a bounded
/// `display-message` and reused for [`PID_TTL`]: the nav asks on every refresh.
fn cached_pid(path: &str) -> Option<u32> {
    type Cache = Mutex<Option<(Instant, String, Option<u32>)>>;
    static CACHE: Cache = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, p, pid)) = cache.as_ref()
        && p == path
        && at.elapsed() < PID_TTL
    {
        return *pid;
    }
    let runner = BoundedRunner::within(TMUX_WITHIN);
    let pid = Tmux::new(
        runner,
        HostId::new("local"),
        Profile::Personal,
        Env::default(),
    )
    .on_socket_path(path)
    .server_pid();
    *cache = Some((Instant::now(), path.to_owned(), pid));
    pid
}

/// The pids of the servers a surface in `env` reads its graph from, by
/// multiplexer: what [`tde_core::spawn::resolve`] matches rows against.
fn graph_pids(env: &Env, pids: &BTreeMap<Server, u32>) -> BTreeMap<MuxKind, u32> {
    pids.iter()
        .filter(|((kind, server), _)| *server == crate::panes::server_of(*kind, env))
        .map(|((kind, _), pid)| (*kind, *pid))
        .collect()
}

/// Each agent item's agent session id, from the runs the nav knows.
pub(crate) fn agent_sessions(
    runs: &BTreeMap<ItemId, tde_tui::talk::Run>,
) -> BTreeMap<ItemId, String> {
    runs.iter()
        .filter_map(|(agent, run)| Some((agent.clone(), run.session.clone()?)))
        .collect()
}

/// What spawned each live session and agent of `host` in `graph`. `agents` maps an
/// agent item to its agent session id. Empty when nothing is recorded or the
/// store cannot be read.
pub(crate) fn spawned_by(
    graph: &Graph,
    host: &HostId,
    agents: &BTreeMap<ItemId, String>,
) -> BTreeMap<ItemId, SpawnedBy> {
    let spawns = WorktreeStore::open_default()
        .and_then(|s| s.spawns(host.as_str()))
        .unwrap_or_default();
    if spawns.is_empty() {
        return BTreeMap::new();
    }
    let env = Env::from_process();
    let pids = graph_pids(&env, &live_pids(&env));
    tde_core::spawn::resolve(graph, host, &spawns, &pids, agents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_names_the_agent_that_spawned_it() {
        let raw = r#"{"session":"$1","pane":"%2","agent":"parent-agent"}"#;
        let s = agent_spawn("my-host", "child-agent", Some(raw), None, 10).expect("row");
        assert_eq!(s.child, NodeKind::Agent);
        assert_eq!(s.child_id, "child-agent");
        assert_eq!(s.parent.agent.as_deref(), Some("parent-agent"));
        assert_eq!(s.parent.pane.as_deref(), Some("%2"));
        assert!(!s.inferred);
        assert_eq!(s.server_pid, None);
    }

    #[test]
    fn a_hook_in_tmux_keeps_the_server_pid_for_tmux_parents_only() {
        let tmux = Some("/path/to/a,b/socket,4242,1");
        let raw = r#"{"session":"$1","pane":"%2","agent":"parent-agent"}"#;
        let s = agent_spawn("my-host", "child", Some(raw), tmux, 10).expect("row");
        assert_eq!((s.mux, s.server_pid), (Some(MuxKind::Tmux), Some(4242)));
        // Ids from another multiplexer: no tmux pid guards them.
        let raw = r#"{"session":"work","pane":"7","agent":"parent-agent"}"#;
        let s = agent_spawn("my-host", "child", Some(raw), tmux, 10).expect("row");
        assert_eq!((s.mux, s.server_pid), (None, None));
    }

    /// One hook event from `pane` (tmux) by agent session `session`.
    fn event(at: i64, session: &str, pane: &str, signal: tde_store::Signal) -> tde_store::Event {
        tde_store::Event {
            at,
            agent: "claude".to_owned(),
            event: "x".to_owned(),
            session: Some(session.to_owned()),
            pane: tde_store::Panes {
                tmux: Some(pane.to_owned()),
                ..tde_store::Panes::default()
            },
            cwd: None,
            signal,
            source: tde_store::Source::Hook,
        }
    }

    /// The agent a spawn names is the one running in the pane now: one that has
    /// ended there names no parent, though it was the last to report.
    #[test]
    fn only_a_live_agent_in_the_pane_is_named() {
        use tde_store::Signal;
        let live = Statuses::fold(&[
            event(1, "first", "%3", Signal::SessionStart),
            event(2, "first", "%3", Signal::Working),
        ]);
        assert_eq!(
            agent_in(&live, MuxKind::Tmux, "%3").as_deref(),
            Some("first")
        );
        assert_eq!(agent_in(&live, MuxKind::Tmux, "%4"), None, "another pane");
        assert_eq!(
            agent_in(&live, MuxKind::Rex, "%3"),
            None,
            "another multiplexer"
        );
        let ended = Statuses::fold(&[
            event(1, "first", "%3", Signal::SessionStart),
            event(2, "first", "%3", Signal::SessionEnd),
        ]);
        assert_eq!(agent_in(&ended, MuxKind::Tmux, "%3"), None);
        // A new agent in the same pane after it: named.
        let next = Statuses::fold(&[
            event(1, "first", "%3", Signal::SessionStart),
            event(2, "first", "%3", Signal::SessionEnd),
            event(3, "second", "%3", Signal::SessionStart),
        ]);
        assert_eq!(
            agent_in(&next, MuxKind::Tmux, "%3").as_deref(),
            Some("second")
        );
    }

    /// A surface on a private tmux server (`tmux -L`/`-S`): `$TMUX` names that
    /// server, so its rows (which the daemon keeps with that server's pid) are
    /// matched against that server's pid, never the default server's.
    #[test]
    fn a_private_server_s_rows_match_that_server_s_pid() {
        let private = Env {
            tmux: Some("/path/to/private,4242,0".to_owned()),
            ..Env::default()
        };
        let server = crate::panes::server_of(MuxKind::Tmux, &private);
        let pids = pids_of(&private, server.clone(), |_| panic!("$TMUX names it"));
        assert_eq!(pids, BTreeMap::from([((MuxKind::Tmux, server), 4242)]));
        assert_eq!(
            graph_pids(&private, &pids),
            BTreeMap::from([(MuxKind::Tmux, 4242)])
        );
        // Outside tmux the surface reads the default server, whose pid is asked
        // by its socket.
        let outside = Env::default();
        let server = crate::panes::server_of(MuxKind::Tmux, &outside);
        let mut asked = None;
        let pids = pids_of(&outside, server.clone(), |path| {
            asked = Some(path.to_owned());
            Some(7)
        });
        assert_eq!(asked, server);
        assert_eq!(
            graph_pids(&outside, &pids),
            BTreeMap::from([(MuxKind::Tmux, 7)])
        );
        // A server the surface does not read is never matched against.
        let other = BTreeMap::from([((MuxKind::Tmux, Some("/path/to/other".to_owned())), 9)]);
        assert!(graph_pids(&private, &other).is_empty());
    }

    #[test]
    fn a_hook_with_no_parent_or_its_own_id_records_nothing() {
        assert_eq!(agent_spawn("my-host", "a", None, None, 1), None);
        assert_eq!(agent_spawn("my-host", "a", Some("{}"), None, 1), None);
        assert_eq!(agent_spawn("my-host", "a", Some("junk"), None, 1), None);
        // The agent's own session started another session, and runs in it.
        assert_eq!(
            agent_spawn("my-host", "a", Some(r#"{"agent":"a"}"#), None, 1),
            None
        );
    }
}
