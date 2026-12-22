//! The nav, the portal and the dash roll a collapsed session up the same way
//! (story tde-rollup-needs-input-only): one fixture, three surfaces, one answer.

use std::collections::{BTreeMap, HashSet};

use tde_adapters::fake::FakeWork;
use tde_adapters::{Adapter, Fake};
use tde_core::rollup::{Beneath, Rollup};
use tde_core::{Attention, Detail, Graph, ItemId, State};

use crate::dash::DashModel;
use crate::entry::{Entries, RowKind};
use crate::nav::{self, NavData};

/// The sample graph with every agent's state chosen by `pick(index)`.
fn data_with(pick: impl Fn(usize) -> State) -> NavData {
    let mut items = Fake::sample().snapshot().expect("snapshot");
    let mut n = 0;
    for i in &mut items {
        if matches!(i.detail, Detail::Agent { .. }) {
            i.state = Some(pick(n));
            n += 1;
        }
    }
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

/// What each surface says of every session a work item tracks alone, by session id:
/// `(nav, portal, dash)`.
fn rollups(data: &NavData) -> Vec<(ItemId, Rollup, Rollup, Rollup)> {
    let lenses = tde_core::Lenses::default();
    let lens = lenses.get("host-project").expect("lens").clone();
    let model = nav::build(data, &lenses, &lens);
    let mut blocks = Vec::new();
    nav::visit(&model.groups, &mut |b| blocks.push(b.clone()));
    let entries = Entries::build(&data.graph);
    let dash = DashModel::build(
        data,
        &lenses,
        "work-item",
        &FakeWork::new(&data.graph),
        None,
    );
    let mut out = Vec::new();
    for card in &dash.cards {
        // One session on the card: the card and the session's row are one thing.
        let [(session, _)] = card.sessions.as_slice() else {
            continue;
        };
        // A work item in error rolls up on its card, and on no session row.
        let item = data.graph.get(&card.id).expect("item");
        if item.state == Some(State::Error) {
            continue;
        }
        let block = blocks.iter().find(|b| &b.id == session).expect("block");
        let entry = entries
            .rows
            .iter()
            .find(|e| e.row == RowKind::Session && &e.id == session)
            .expect("entry");
        // A host that is down or still loading shows its cache, never a roll-up (the
        // nav and the portal differ on which hosts that is; story tde-nav-density).
        if block.cached()
            || entry.host_status != crate::entry::HostStatus::Local
                && entry.host_status != crate::entry::HostStatus::Up
        {
            continue;
        }
        out.push((
            session.clone(),
            block.rollup(),
            entry.rollup(false),
            card.rollup(),
        ));
    }
    out
}

#[test]
fn the_nav_the_portal_and_the_dash_roll_the_same_fixture_up_the_same_way() {
    // Every agent in one state, then the states mixed across agents.
    let uniform = [
        State::Blocked,
        State::Error,
        State::Done,
        State::Working,
        State::Silent,
        State::Idle,
    ];
    let mut seen = HashSet::new();
    for s in uniform {
        let found = rollups(&data_with(|_| s));
        assert!(!found.is_empty(), "{s:?}: the fixture has cards to compare");
        for (id, nav, portal, dash) in found {
            assert_eq!(nav, portal, "{s:?} {id}: nav vs portal");
            assert_eq!(nav, dash, "{s:?} {id}: nav vs dash");
            seen.insert(std::mem::discriminant(&nav));
            let needs = matches!(s, State::Blocked | State::Error | State::Done);
            assert_eq!(
                matches!(nav, Rollup::Needs(_)),
                needs,
                "{s:?} {id}: {nav:?}"
            );
        }
    }
    assert_eq!(seen.len(), 2, "both a roll-up and a count were compared");
    let mixed = [
        State::Working,
        State::Silent,
        State::Done,
        State::Error,
        State::Idle,
    ];
    for shift in 0..mixed.len() {
        for (id, nav, portal, dash) in rollups(&data_with(|i| mixed[(i + shift) % mixed.len()])) {
            assert_eq!(nav, portal, "mixed {shift} {id}: nav vs portal");
            assert_eq!(nav, dash, "mixed {shift} {id}: nav vs dash");
        }
    }
}

#[test]
fn a_session_that_needs_nothing_counts_the_level_beneath_it_on_every_surface() {
    let found = rollups(&data_with(|_| State::Working));
    assert!(found.len() >= 4, "{found:?}");
    for (id, nav, portal, dash) in found {
        for r in [nav, portal, dash] {
            let Rollup::Count(unit, n) = r else {
                panic!("{id}: working does not roll up: {r:?}");
            };
            assert!(matches!(unit, Beneath::Windows | Beneath::Panes), "{id}");
            assert!(n > 0, "{id}: a session with agents has panes");
        }
    }
}

#[test]
fn the_most_urgent_of_the_agents_leads_on_every_surface() {
    // Blocked beats error beats done, whichever agent has it.
    let order = [Attention::NeedsYou, Attention::Error, Attention::DoneUnseen];
    let data = data_with(|i| [State::Done, State::Error, State::Blocked][i % 3]);
    let found = rollups(&data);
    assert!(!found.is_empty());
    for (id, nav, portal, dash) in found {
        assert_eq!(nav, portal, "{id}");
        assert_eq!(nav, dash, "{id}");
        if let Rollup::Needs(a) = nav {
            assert!(order.contains(&a), "{id}: {a:?}");
        }
    }
}
