//! Spawn lineage over the fake adapter's mockup: rows placed on the live graph
//! ([`tde_core::spawn::resolve`]) and the `lineage` lens drawn from them. Nested
//! spawns, a dead parent, spawns with no parent, the tmux server pid guard and
//! another host's rows.

use std::collections::BTreeMap;

use tde_adapters::{Adapter, Fake};
use tde_core::lens::{Level, Section, SectionKey};
use tde_core::spawn::{NodeKind, Parent, Spawn, SpawnParent, SpawnedBy, resolve};
use tde_core::{EntityKind, Graph, HostId, Inputs, ItemId, Lenses, MuxKind};

const LIVE_PID: u32 = 4242;

/// Both profiles: host-a's work session billing-fix and its agent take part.
fn graph() -> Graph {
    Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("valid model")
}

fn host() -> HostId {
    HostId::new("host-a")
}

fn session(name: &str) -> ItemId {
    ItemId::on_host(EntityKind::Session, &host(), &format!("tmux/{name}"))
}

fn agent(pane: &str) -> ItemId {
    ItemId::on_host(EntityKind::Agent, &host(), pane)
}

fn row(child: NodeKind, id: &str, parent: SpawnParent) -> Spawn {
    Spawn {
        host: "host-a".to_owned(),
        mux: (child != NodeKind::Agent).then_some(MuxKind::Tmux),
        server_pid: (child != NodeKind::Agent).then_some(LIVE_PID),
        child,
        child_id: id.to_owned(),
        parent,
        created_at: 1_700_000_000,
        inferred: false,
    }
}

fn from(session: Option<&str>, pane: Option<&str>, agent: Option<&str>) -> SpawnParent {
    SpawnParent {
        session: session.map(str::to_owned),
        pane: pane.map(str::to_owned),
        agent: agent.map(str::to_owned),
        name: None,
    }
}

fn live_pids() -> BTreeMap<MuxKind, u32> {
    BTreeMap::from([(MuxKind::Tmux, LIVE_PID)])
}

/// The agents' own session ids, as the status log names them.
fn agents() -> BTreeMap<ItemId, String> {
    BTreeMap::from([
        (agent("%3"), "docs-agent".to_owned()),
        (agent("%7"), "billing-agent".to_owned()),
    ])
}

fn placed(spawns: &[Spawn]) -> BTreeMap<ItemId, SpawnedBy> {
    resolve(&graph(), &host(), spawns, &live_pids(), &agents())
}

fn parent_of(map: &BTreeMap<ItemId, SpawnedBy>, child: &ItemId) -> Option<Parent> {
    map.get(child).map(|s| s.parent.clone())
}

#[test]
fn nested_spawns_place_each_child_under_its_parent() {
    let spawns = [
        // infra was spawned from the pane of api-docs-sync's agent...
        row(
            NodeKind::Session,
            "infra",
            from(Some("$0"), Some("%3"), Some("docs-agent")),
        ),
        // ...and billing-fix from infra, named by session only.
        row(
            NodeKind::Session,
            "billing-fix",
            from(Some("infra"), None, None),
        ),
        // billing-fix's agent was started by api-docs-sync's agent.
        row(
            NodeKind::Agent,
            "billing-agent",
            from(None, Some("%3"), Some("docs-agent")),
        ),
    ];
    let map = placed(&spawns);
    assert_eq!(
        parent_of(&map, &session("infra")),
        Some(Parent::Item(session("api-docs-sync"))),
        "the pane's session wins over a session id that names nothing live"
    );
    assert_eq!(
        parent_of(&map, &session("billing-fix")),
        Some(Parent::Item(session("infra")))
    );
    assert_eq!(
        parent_of(&map, &agent("%7")),
        Some(Parent::Item(agent("%3"))),
        "an agent's parent is the agent that spawned it"
    );
    assert_eq!(
        map.get(&session("api-docs-sync")),
        None,
        "a root has no parent"
    );

    // The lens: the chain's root heads it, and the chain reads as a tree under
    // it, the root's own row first. Neither the root nor infra shows anywhere else.
    let inputs = Inputs {
        spawned_by: map,
        ..Inputs::default()
    };
    let view = Lenses::default()
        .apply("lineage", &graph(), &inputs)
        .expect("lineage lens");
    let docs = section(&view.sections, "api-docs-sync");
    assert_eq!(docs.key, SectionKey::Item(session("api-docs-sync")));
    assert_eq!(rows(docs), ["api-docs-sync", "infra", "billing-fix"]);
    let depths: Vec<usize> = docs.rows.iter().map(|r| r.depth).collect();
    assert_eq!(depths, [0, 1, 2]);
    assert!(
        !view.sections.iter().any(|s| s.label == "infra"),
        "a parent mid-chain heads nothing of its own"
    );
    let top = view.sections.last().expect("top level");
    assert_eq!(top.key, SectionKey::Ungrouped);
    assert_eq!(top.label, Level::Parent.none_label());
    for placed in ["api-docs-sync", "infra", "billing-fix"] {
        assert!(!rows(top).contains(&placed), "{placed} is in its tree only");
    }
    assert!(top.rows.iter().all(|r| r.depth == 0));
}

#[test]
fn a_dead_parent_still_heads_its_children_marked_gone() {
    let spawns = [
        row(
            NodeKind::Session,
            "infra",
            from(Some("$9"), Some("%99"), None),
        ),
        row(
            NodeKind::Agent,
            "docs-agent",
            from(None, None, Some("0123456789abcdef")),
        ),
    ];
    let map = placed(&spawns);
    assert_eq!(
        parent_of(&map, &session("infra")),
        Some(Parent::Gone("ended $9".to_owned()))
    );
    assert_eq!(
        parent_of(&map, &agent("%3")),
        Some(Parent::Gone("ended agent 01234567".to_owned()))
    );
    let view = Lenses::default()
        .apply(
            "lineage",
            &graph(),
            &Inputs {
                spawned_by: map,
                ..Inputs::default()
            },
        )
        .expect("lineage lens");
    let gone = section(&view.sections, "ended $9 (gone)");
    assert_eq!(gone.key, SectionKey::Gone("ended $9".to_owned()));
    assert_eq!(rows(gone), ["infra"]);
    // Gone parents sort after live ones and before the top level.
    assert_eq!(
        view.sections.last().map(|s| &s.key),
        Some(&SectionKey::Ungrouped)
    );
    let with_live = Lenses::default()
        .apply(
            "lineage",
            &graph(),
            &Inputs {
                spawned_by: placed(&[
                    spawns[0].clone(),
                    row(
                        NodeKind::Session,
                        "billing-fix",
                        from(Some("api-docs-sync"), None, None),
                    ),
                ]),
                ..Inputs::default()
            },
        )
        .expect("lineage lens");
    let keys: Vec<&SectionKey> = with_live.sections.iter().map(|s| &s.key).collect();
    assert_eq!(
        keys,
        [
            &SectionKey::Item(session("api-docs-sync")),
            &SectionKey::Gone("ended $9".to_owned()),
            &SectionKey::Ungrouped,
        ]
    );
}

/// A parent whose row kept its session name is named by it once it has ended.
#[test]
fn a_dead_parent_with_a_kept_name_is_named_by_it() {
    let mut parent = from(Some("$9"), Some("%99"), None);
    parent.name = Some("old-web".to_owned());
    let map = placed(&[row(NodeKind::Session, "infra", parent)]);
    assert_eq!(
        parent_of(&map, &session("infra")),
        Some(Parent::Gone("old-web".to_owned()))
    );
}

#[test]
fn spawns_with_no_parent_and_unplaced_sessions_show_at_the_top_level() {
    let spawns = [
        // Started from outside any multiplexer: a row, with no parent.
        row(NodeKind::Session, "infra", SpawnParent::default()),
        // A child that is not live: nothing to place.
        row(
            NodeKind::Session,
            "long-gone",
            from(Some("api-docs-sync"), None, None),
        ),
    ];
    let map = placed(&spawns);
    assert!(map.is_empty(), "{map:?}");
    let view = Lenses::default()
        .apply("lineage", &graph(), &Inputs::default())
        .expect("lineage lens");
    assert_eq!(view.sections.len(), 1, "everything at the top level");
    let top = &view.sections[0];
    assert_eq!(top.label, "top level");
    for name in ["infra", "api-docs-sync", "billing-fix"] {
        assert!(rows(top).contains(&name), "{name} in {:?}", rows(top));
    }
}

#[test]
fn a_row_from_another_tmux_server_never_matches_a_reused_id() {
    // tmux restarted: its pid changed, and `$0` / `%3` now name other things.
    let stale = Spawn {
        server_pid: Some(LIVE_PID - 1),
        ..row(
            NodeKind::Session,
            "infra",
            from(Some("$0"), Some("%3"), None),
        )
    };
    assert!(placed(std::slice::from_ref(&stale)).is_empty());
    // A row with no pid recorded is not trusted on a server that has one either.
    let unknown = Spawn {
        server_pid: None,
        ..stale.clone()
    };
    assert!(placed(&[unknown]).is_empty());
    // With the live server's pid it places.
    let live = Spawn {
        server_pid: Some(LIVE_PID),
        ..stale
    };
    assert_eq!(placed(&[live]).len(), 1);
    // And with no live tmux pid known, no tmux row is placed at all.
    let none = resolve(
        &graph(),
        &host(),
        &[row(
            NodeKind::Session,
            "infra",
            from(None, Some("%3"), None),
        )],
        &BTreeMap::new(),
        &agents(),
    );
    assert!(none.is_empty());
}

/// An agent's row from another tmux server names its parent session and pane by
/// ids that may now be other ones: only its parent agent, whose id is never
/// reused, still places it.
#[test]
fn an_agent_row_from_another_tmux_server_never_takes_a_reused_pane() {
    let stale = Spawn {
        mux: Some(MuxKind::Tmux),
        server_pid: Some(LIVE_PID - 1),
        ..row(
            NodeKind::Agent,
            "billing-agent",
            from(None, Some("%3"), None),
        )
    };
    // %3 is now api-docs-sync's pane: billing's agent must not land under it.
    assert_eq!(
        parent_of(&placed(std::slice::from_ref(&stale)), &agent("%7")),
        Some(Parent::Gone("ended %3".to_owned()))
    );
    // The same row on the live server does.
    let live = Spawn {
        server_pid: Some(LIVE_PID),
        ..stale.clone()
    };
    assert_eq!(
        parent_of(&placed(&[live]), &agent("%7")),
        Some(Parent::Item(session("api-docs-sync")))
    );
    // A parent agent still places it across servers.
    let by_agent = Spawn {
        parent: from(Some("$0"), Some("%3"), Some("docs-agent")),
        ..stale
    };
    assert_eq!(
        parent_of(&placed(&[by_agent]), &agent("%7")),
        Some(Parent::Item(agent("%3")))
    );
}

/// A session only an agent was placed under (tde opened a pane there) spawned no
/// session: under the session lens it stays at the top level, heading nothing.
#[test]
fn a_session_that_only_an_agent_came_from_stays_at_the_top_level() {
    let map = placed(&[row(NodeKind::Pane, "%7", from(None, Some("%3"), None))]);
    assert_eq!(
        parent_of(&map, &agent("%7")),
        Some(Parent::Item(session("api-docs-sync")))
    );
    let view = Lenses::default()
        .apply(
            "lineage",
            &graph(),
            &Inputs {
                spawned_by: map,
                ..Inputs::default()
            },
        )
        .expect("lineage lens");
    assert_eq!(view.sections.len(), 1, "only the top level");
    assert!(rows(&view.sections[0]).contains(&"api-docs-sync"));
}

#[test]
fn another_host_s_rows_are_left_alone() {
    let mut other = row(NodeKind::Session, "infra", from(None, Some("%3"), None));
    other.host = "host-b".to_owned();
    assert!(placed(&[other]).is_empty());
}

#[test]
fn a_pane_row_gives_its_agent_a_parent() {
    // tde opened pane %7 (a resumed conversation) from api-docs-sync's agent pane.
    let pane = row(NodeKind::Pane, "%7", from(None, Some("%3"), None));
    let map = placed(&[pane]);
    assert_eq!(
        parent_of(&map, &agent("%7")),
        Some(Parent::Item(session("api-docs-sync")))
    );
    // The agent's own row says more, and wins.
    let own = row(
        NodeKind::Agent,
        "billing-agent",
        from(None, None, Some("docs-agent")),
    );
    let map = placed(&[row(NodeKind::Pane, "%7", from(None, Some("%3"), None)), own]);
    assert_eq!(
        parent_of(&map, &agent("%7")),
        Some(Parent::Item(agent("%3")))
    );
}

/// The built-in lens's rows are sessions. A lens of `[parent, agent]`, as
/// docs/lineage.md shows, heads each agent with the agent that spawned it, that
/// agent's own row first.
#[test]
fn an_agent_lens_groups_agents_by_the_agent_that_spawned_them() {
    let spawns = [row(
        NodeKind::Agent,
        "billing-agent",
        from(None, Some("%3"), Some("docs-agent")),
    )];
    let inputs = Inputs {
        spawned_by: placed(&spawns),
        ..Inputs::default()
    };
    let lens = tde_core::lens::Lens {
        name: "agent-lineage".into(),
        key: None,
        group_by: vec![Level::Parent, Level::Agent],
        filter: tde_core::lens::Filter::default(),
        layout: tde_core::lens::Layout::List,
    };
    let view = lens.apply(&graph(), &[], &inputs);
    let head = view
        .sections
        .iter()
        .find(|s| s.key == SectionKey::Item(agent("%3")))
        .expect("the spawning agent heads its chain");
    let ids: Vec<&ItemId> = head.rows.iter().map(|r| &r.id).collect();
    assert_eq!(ids, [&agent("%3"), &agent("%7")]);
    assert_eq!(
        head.rows.iter().map(|r| r.depth).collect::<Vec<_>>(),
        [0, 1]
    );
}

fn section<'a>(sections: &'a [Section], label: &str) -> &'a Section {
    sections
        .iter()
        .find(|s| s.label == label)
        .unwrap_or_else(|| {
            let have: Vec<&str> = sections.iter().map(|s| s.label.as_str()).collect();
            panic!("no section {label:?} in {have:?}")
        })
}

fn rows(s: &Section) -> Vec<&str> {
    s.rows.iter().map(|r| r.name.as_str()).collect()
}
