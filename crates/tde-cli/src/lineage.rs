//! Spawn lineage for this machine ([`tde_core::spawn`]): keeping rows in `tde.db`
//! and placing them on the graph the nav and the dashboard draw.
//!
//! Rows come from three places:
//!
//! - tde itself, when it creates a session or pane ([`record`], through
//!   [`tde_adapters::mux::MuxBridge::on_spawn`] and `tde new`);
//! - an agent's hooks, which inherit `TDE_SPAWN_PARENT` from the session the agent
//!   runs in and so name the agent that spawned theirs ([`record_agent`]);
//! - the daemon, the first time it sees a session tde did not make ([`infer`]).
//!
//! Recording never fails a spawn or a hook: the child exists either way, and a row
//! that cannot be written leaves it at the top level.

use std::collections::BTreeMap;

use tde_adapters::mux::{Env, Mux as _, Tmux};
use tde_adapters::{BoundedRunner, SystemRunner};
use tde_core::spawn::{NodeKind, Spawn, SpawnParent, SpawnedBy};
use tde_core::{Graph, HostId, ItemId, MuxKind, Profile};
use tde_proto::ipc::MuxSession;
use tde_store::WorktreeStore;

use crate::unix_now;

/// Keep one row. Errors are dropped: see the module docs.
pub(crate) fn record(spawn: &Spawn) {
    if let Ok(store) = WorktreeStore::open_default() {
        let _ = store.record_spawn(spawn);
    }
}

/// The agent session running in `pane` of `kind`, from the status log: the newest
/// status reported from that pane. What `TDE_SPAWN_PARENT`'s `agent` names.
pub(crate) fn agent_of_pane(kind: MuxKind, pane: &str) -> Option<String> {
    let statuses = crate::nav::statuses().ok()?;
    statuses
        .iter()
        .filter(|(_, s)| {
            let p = &s.pane;
            match kind {
                MuxKind::Tmux => p.tmux.as_deref() == Some(pane),
                MuxKind::Rex => p.rex.as_deref() == Some(pane),
                MuxKind::Zellij => p.zellij.as_deref() == Some(pane),
            }
        })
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
        .and_then(|t| t.split(',').nth(1)?.parse::<u32>().ok());
    let mux = if pid.is_some() { "tmux" } else { "" };
    Some(Spawn {
        host: host.to_owned(),
        mux: mux.to_owned(),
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
    let Ok(host) = tde_adapters::LocalHost::new(SystemRunner, Profile::Personal).host_id() else {
        return;
    };
    if let Some(spawn) = agent_spawn(host.as_str(), session, Some(raw), tmux, unix_now()) {
        record(&spawn);
    }
}

/// The daemon's inference: for each session of `kind` on `server` (`None`: the
/// daemon's own) it has just seen for the first time, where the session's
/// environment says it was spawned from ([`tde_adapters::mux::Mux::spawned_from`]),
/// kept as an inferred row. Only tmux keeps that environment where tde can read it.
pub(crate) fn infer(kind: MuxKind, server: Option<&str>, new: &[MuxSession], env: &Env) {
    if kind != MuxKind::Tmux || new.is_empty() {
        return;
    }
    let Ok(host) = tde_adapters::LocalHost::new(SystemRunner, Profile::Personal).host_id() else {
        return;
    };
    let runner = BoundedRunner::within(std::time::Duration::from_secs(2));
    let tmux = Tmux::new(runner, host.clone(), Profile::Personal, env.clone());
    let tmux = match server {
        Some(path) => tmux.on_socket_path(path),
        None => tmux,
    };
    let Ok(store) = WorktreeStore::open_default() else {
        return;
    };
    let pid = tmux.server_pid();
    for s in new {
        let found = store.has_spawn(host.as_str(), "tmux", pid, NodeKind::Session, &s.id);
        if found.unwrap_or(true) {
            continue;
        }
        if let Some(parent) = tmux.spawned_from(&s.id) {
            let _ = store.record_spawn(&Spawn {
                host: host.to_string(),
                mux: "tmux".to_owned(),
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

/// The live server pid of each multiplexer that numbers its ids per server: tmux,
/// the server `$TMUX` names, else the default one.
fn live_pids() -> BTreeMap<String, u32> {
    let env = Env::from_process();
    let pid = env.tmux_server_pid().or_else(|| {
        let host = HostId::new("local");
        Tmux::new(SystemRunner, host, Profile::Personal, Env::default()).server_pid()
    });
    pid.map(|p| (MuxKind::Tmux.name().to_owned(), p))
        .into_iter()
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
    tde_core::spawn::resolve(graph, host, &spawns, &live_pids(), agents)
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
        let tmux = Some("/path/to/socket,4242,1");
        let raw = r#"{"session":"$1","pane":"%2","agent":"parent-agent"}"#;
        let s = agent_spawn("my-host", "child", Some(raw), tmux, 10).expect("row");
        assert_eq!((s.mux.as_str(), s.server_pid), ("tmux", Some(4242)));
        // Ids from another multiplexer: no tmux pid guards them.
        let raw = r#"{"session":"work","pane":"7","agent":"parent-agent"}"#;
        let s = agent_spawn("my-host", "child", Some(raw), tmux, 10).expect("row");
        assert_eq!((s.mux.as_str(), s.server_pid), ("", None));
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
