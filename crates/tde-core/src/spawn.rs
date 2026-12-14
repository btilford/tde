//! Spawn lineage: what a session, pane or agent was spawned from.
//!
//! When tde creates a session or a pane it puts [`SPAWN_PARENT_ENV`] in its
//! environment: a [`SpawnParent`] naming the session and pane the spawn came from
//! and, when an agent ran there, that agent's session id. Anything started in the
//! child inherits it, so an agent's hooks read it and say which agent spawned
//! theirs. Each spawn is kept as one [`Spawn`] row (one parent per child) in the
//! store, and [`resolve`] places the rows on the live graph for the `lineage` lens
//! ([`crate::lens::Level::Parent`]).
//!
//! # Server pids
//!
//! tmux numbers sessions `$0`, `$1`... and panes `%0`, `%1`... from zero again
//! after its server restarts, so a row also keeps the pid of the tmux server it
//! was made on. A row whose server pid is not the live server's is never matched to
//! a live `$N` or `%N`: that id now names something else. Rex and zellij ids are
//! not reused that way; their rows keep no pid.
//!
//! # Outside launchers
//!
//! A tool that starts sessions itself (`tmux new-session`, `rex new`, a worktree
//! launcher) places them by setting the variable in the new session:
//!
//! ```text
//! tmux new-session -d -s child \
//!   -e TDE_SPAWN_PARENT='{"session":"$3","pane":"%7","agent":"<agent session id>"}'
//! ```
//!
//! The daemon reads it the first time it sees the session, and keeps the row as
//! `inferred`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::kind::EntityKind;
use crate::model::{Detail, Graph, HostId, Item, ItemId, LinkKind};
use crate::mux::MuxKind;

/// The environment variable that names a spawn's parent, as JSON
/// ([`SpawnParent`]).
pub const SPAWN_PARENT_ENV: &str = "TDE_SPAWN_PARENT";

/// Where a spawn came from: the session and pane it was made from, as the
/// multiplexer names them (tmux's `$3` and `%7`, a Rex session and block id, a
/// zellij session name and pane number), and the agent session that ran there.
/// Each part is optional: a spawn from outside any multiplexer has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpawnParent {
    /// The parent session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The parent pane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    /// The agent session running in the parent pane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The parent session's name when it was spawned, so a parent that has since
    /// ended is still named by more than its id. Names no place on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl SpawnParent {
    /// Whether it names nothing.
    pub fn is_empty(&self) -> bool {
        self.session.is_none() && self.pane.is_none() && self.agent.is_none()
    }

    /// The value of [`SPAWN_PARENT_ENV`].
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A value of [`SPAWN_PARENT_ENV`]. `None` when it is not a JSON object of
    /// strings or names nothing; empty strings count as unset.
    pub fn parse(text: &str) -> Option<Self> {
        let p: Self = serde_json::from_str(text.trim()).ok()?;
        let keep = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
        let p = Self {
            session: keep(p.session),
            pane: keep(p.pane),
            agent: keep(p.agent),
            name: keep(p.name),
        };
        (!p.is_empty()).then_some(p)
    }
}

/// What a [`Spawn`] row's child is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKind {
    /// A multiplexer session, by its id (`$3`, a Rex session id, a zellij name).
    Session,
    /// A pane, by its id (`%7`, a Rex block id, a zellij pane number).
    Pane,
    /// An agent, by its agent session id.
    Agent,
}

impl NodeKind {
    /// The name the store keeps.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Pane => "pane",
            Self::Agent => "agent",
        }
    }

    /// The kind a stored name names.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "session" => Some(Self::Session),
            "pane" => Some(Self::Pane),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// One spawn: a child, and the parent it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawn {
    /// The host the child is on.
    pub host: String,
    /// The child's multiplexer. For an agent, tmux when its parent is in tmux, else
    /// none: its parent may be in any multiplexer.
    pub mux: Option<MuxKind>,
    /// The pid of the tmux server the child (or an agent's parent) is on. `None`
    /// for other multiplexers.
    pub server_pid: Option<u32>,
    /// What the child is.
    pub child: NodeKind,
    /// The child's id, by its kind.
    pub child_id: String,
    /// Its parent. Empty: spawned from outside any multiplexer, a top-level spawn.
    pub parent: SpawnParent,
    /// When it was recorded, seconds since the Unix epoch.
    pub created_at: i64,
    /// Placed by the daemon from the session's environment rather than recorded
    /// by tde when it made the child.
    pub inferred: bool,
}

/// Where a live item's parent is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Parent {
    /// A live item: a session, or for an agent the agent that spawned it.
    Item(ItemId),
    /// A parent that has ended, as its row named it (`$3`, `%7`, an agent id).
    Gone(String),
}

/// A live item's place in the lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedBy {
    /// Its parent.
    pub parent: Parent,
    /// Whether the row was inferred.
    pub inferred: bool,
}

/// Place `spawns` on `graph`: the parent of each live session and agent with a
/// row. A session's parent is the session it was spawned from (the one holding the
/// parent pane, else the parent session); an agent's is the agent that spawned it,
/// else that session. A parent that is not live is [`Parent::Gone`]; an item with
/// no row, or a row with no parent, has no entry and shows at the top level.
///
/// Only rows of `host` count. A row counts only when its server pid is
/// `live_pids` of its multiplexer: the pid of the server `graph` was read from
/// (tmux's; none for the others); `agents` maps each live agent item to its agent
/// session id.
pub fn resolve(
    graph: &Graph,
    host: &HostId,
    spawns: &[Spawn],
    live_pids: &BTreeMap<MuxKind, u32>,
    agents: &BTreeMap<ItemId, String>,
) -> BTreeMap<ItemId, SpawnedBy> {
    let ix = Live::new(graph, host, agents);
    let mut out: BTreeMap<ItemId, SpawnedBy> = BTreeMap::new();
    // Pane rows give the agents running in that pane a parent, after the rows of
    // the agents themselves, which say more.
    let mut by_pane: Vec<(ItemId, SpawnedBy)> = Vec::new();
    for s in spawns.iter().filter(|s| s.host == host.as_str()) {
        // A row of another server names ids that may now be someone else's. An
        // agent row still names its parent agent, whose id is never reused.
        let pid_ok = s.server_pid == s.mux.and_then(|m| live_pids.get(&m).copied());
        if (!pid_ok && s.child != NodeKind::Agent) || s.parent.is_empty() {
            continue;
        }
        let Some(child) = ix.find(s.child, s.mux, &s.child_id) else {
            continue;
        };
        let parent = ix.parent_of(s, pid_ok);
        let placed = SpawnedBy {
            parent,
            inferred: s.inferred,
        };
        match s.child {
            NodeKind::Pane => by_pane.push((child.id.clone(), placed)),
            NodeKind::Session | NodeKind::Agent => {
                out.insert(child.id.clone(), placed);
            }
        }
    }
    for (pane, placed) in by_pane {
        for agent in ix.run_by(&pane) {
            out.entry(agent.clone()).or_insert_with(|| placed.clone());
        }
    }
    // Never a parent of itself.
    out.retain(|child, by| by.parent != Parent::Item(child.clone()));
    out
}

/// The live items of one host, by the ids rows use.
struct Live<'a> {
    graph: &'a Graph,
    host: &'a HostId,
    agents: BTreeMap<&'a str, &'a ItemId>,
}

impl<'a> Live<'a> {
    fn new(graph: &'a Graph, host: &'a HostId, agents: &'a BTreeMap<ItemId, String>) -> Self {
        Self {
            graph,
            host,
            agents: agents.iter().map(|(id, s)| (s.as_str(), id)).collect(),
        }
    }

    /// The live item a row's id names. A session or pane needs its multiplexer.
    fn find(&self, kind: NodeKind, mux: Option<MuxKind>, id: &str) -> Option<&'a Item> {
        match kind {
            NodeKind::Agent => self.agents.get(id).and_then(|a| self.graph.get(a)),
            NodeKind::Session => self.session(mux?, id),
            NodeKind::Pane => self.pane(mux?, id),
        }
    }

    fn session(&self, mux: MuxKind, id: &str) -> Option<&'a Item> {
        let by_key = format!("{mux}/{id}");
        self.graph.on_host(self.host).find(|i| match &i.detail {
            Detail::Session { mux: m, key, .. } if m == mux.name() => {
                key.as_deref() == Some(id) || i.id.as_str().ends_with(&format!(":{by_key}"))
            }
            _ => false,
        })
    }

    fn pane(&self, mux: MuxKind, id: &str) -> Option<&'a Item> {
        let wanted = ItemId::on_host(EntityKind::Pane, self.host, &format!("{mux}/{id}"));
        // Or keyed by the pane alone, as the sample data keys its panes.
        let bare = ItemId::on_host(EntityKind::Pane, self.host, id);
        self.graph
            .on_host(self.host)
            .find(|i| i.kind() == EntityKind::Pane && (i.id.is_pane(&wanted) || i.id == bare))
    }

    /// The session holding `item`: itself, or up its containers.
    fn session_of(&self, item: &'a Item) -> Option<&'a Item> {
        let mut at = item;
        for _ in 0..8 {
            if at.kind() == EntityKind::Session {
                return Some(at);
            }
            at = at.parents.iter().find_map(|p| self.graph.get(p))?;
        }
        None
    }

    /// The agents a pane runs.
    fn run_by(&self, pane: &ItemId) -> Vec<&'a ItemId> {
        self.graph
            .get(pane)
            .map(|p| {
                p.links
                    .iter()
                    .filter(|l| l.kind == LinkKind::Runs)
                    .map(|l| &l.to)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Where a row's parent is now. The parent's multiplexer is the child's; an
    /// agent's row names `tmux` when its parent was in tmux, else no multiplexer,
    /// and then its session and pane are looked for in every one.
    ///
    /// `same_server` is false for an agent row from another tmux server: only its
    /// parent agent can be found, never a session or pane by its reused id.
    fn parent_of(&self, s: &Spawn, same_server: bool) -> Parent {
        let p = &s.parent;
        if s.child == NodeKind::Agent
            && let Some(agent) = p.agent.as_deref()
            && let Some(item) = self.find(NodeKind::Agent, None, agent)
        {
            return Parent::Item(item.id.clone());
        }
        if !same_server {
            return Parent::Gone(label(p));
        }
        let muxes: Vec<MuxKind> = s.mux.map_or_else(
            || vec![MuxKind::Tmux, MuxKind::Rex, MuxKind::Zellij],
            |m| vec![m],
        );
        for mux in muxes {
            let from_pane = p
                .pane
                .as_deref()
                .and_then(|id| self.pane(mux, id))
                .and_then(|pane| self.session_of(pane));
            let found =
                from_pane.or_else(|| p.session.as_deref().and_then(|id| self.session(mux, id)));
            if let Some(session) = found {
                return Parent::Item(session.id.clone());
            }
        }
        Parent::Gone(label(p))
    }
}

/// How a parent that has ended is named: the session name it had, when its row
/// kept one; else `ended` and its session id, pane id or agent (`ended $98`).
fn label(p: &SpawnParent) -> String {
    if let Some(name) = &p.name {
        return name.clone();
    }
    p.session
        .clone()
        .or_else(|| p.pane.clone())
        .or_else(|| p.agent.as_deref().map(|a| format!("agent {}", short(a))))
        .map(|id| format!("ended {id}"))
        .unwrap_or_default()
}

/// The first eight characters of an agent session id, as a label.
fn short(id: &str) -> &str {
    id.char_indices().nth(8).map_or(id, |(i, _)| &id[..i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_round_trips_and_rejects_nothing_named() {
        let p = SpawnParent {
            session: Some("$3".to_owned()),
            pane: Some("%7".to_owned()),
            agent: None,
            name: None,
        };
        assert_eq!(p.to_json(), r#"{"session":"$3","pane":"%7"}"#);
        assert_eq!(SpawnParent::parse(&p.to_json()), Some(p));
        assert_eq!(SpawnParent::parse("{}"), None);
        assert_eq!(SpawnParent::parse(r#"{"session":" "}"#), None);
        assert_eq!(SpawnParent::parse("not json"), None);
        assert_eq!(SpawnParent::parse(r#"{"session":3}"#), None, "not a string");
        // Keys tde does not know yet are ignored, so a newer launcher still places.
        assert!(SpawnParent::parse(r#"{"pane":"%1","by":"x"}"#).is_some());
    }

    #[test]
    fn node_kinds_round_trip() {
        for k in [NodeKind::Session, NodeKind::Pane, NodeKind::Agent] {
            assert_eq!(NodeKind::parse(k.name()), Some(k));
        }
        assert_eq!(NodeKind::parse("window"), None);
    }

    #[test]
    fn a_short_label_keeps_whole_characters() {
        assert_eq!(short("0123456789"), "01234567");
        assert_eq!(short("abc"), "abc");
        assert_eq!(short("ééééééééé"), "éééééééé");
    }
}
