//! The nav, the portal and the dash roll a collapsed session up the same way
//! (story tde-rollup-needs-input-only): one fixture, three surfaces, one answer.

use std::collections::{BTreeMap, HashSet};

use tde_adapters::fake::FakeWork;
use tde_adapters::{Adapter, Fake};
use tde_core::rollup::{Beneath, Rollup};
use tde_core::{Attention, Detail, EntityKind, Graph, HostId, Item, ItemId, Profile, State};

use crate::dash::DashModel;
use crate::entry::{Entries, RowKind};
use crate::nav::{self, NavData};

const CLI: &str = "session:host-a:tmux/cli";

fn data_of(items: Vec<Item>, viewed: HashSet<ItemId>) -> NavData {
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed,
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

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
    data_of(items, HashSet::new())
}

/// cli's panes spread over `windows` (one entry per pane: its window's index), plus
/// a window holding only tde's own chrome pane, which no surface counts.
fn cli_in_windows(windows: &[u32]) -> NavData {
    let mut items = Fake::sample().snapshot().expect("snapshot");
    let session = ItemId::new(CLI);
    let host = HostId::new("host-a");
    let mut made = HashSet::new();
    let mut extra = Vec::new();
    let mut n = 0;
    for i in &mut items {
        let is_pane = i.kind() == EntityKind::Pane && i.parents.contains(&session);
        if !is_pane {
            continue;
        }
        let index = windows[n];
        n += 1;
        let id = ItemId::on_host(EntityKind::Window, &host, &format!("cli-w{index}"));
        if made.insert(index) {
            extra.push(
                Item::new(
                    id.clone(),
                    format!("w{index}"),
                    host.clone(),
                    Profile::Personal,
                    Detail::Window { index },
                )
                .child_of(&session),
            );
        }
        i.parents = vec![id];
    }
    assert_eq!(n, windows.len(), "cli has {n} panes");
    // The chrome-only window.
    let chrome_w = ItemId::on_host(EntityKind::Window, &host, "cli-chrome");
    extra.push(
        Item::new(
            chrome_w.clone(),
            "chrome",
            host.clone(),
            Profile::Personal,
            Detail::Window { index: 99 },
        )
        .child_of(&session),
    );
    let mut chrome = Item::new(
        ItemId::on_host(EntityKind::Pane, &host, "%cli-chrome"),
        "%cli-chrome",
        host,
        Profile::Personal,
        Detail::pane(Some("/path/to/src/cli"), Some("tde")),
    )
    .child_of(&chrome_w);
    if let Detail::Pane { chrome: c, .. } = &mut chrome.detail {
        *c = Some("dev/nav".to_owned());
    }
    extra.push(chrome);
    items.extend(extra);
    data_of(items, HashSet::new())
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
        out.push((
            session.clone(),
            block.rollup(),
            entry.rollup(&data.viewed),
            card.rollup(),
        ));
    }
    out
}

fn agree(found: &[(ItemId, Rollup, Rollup, Rollup)], what: &str) {
    assert!(
        !found.is_empty(),
        "{what}: the fixture has cards to compare"
    );
    for (id, nav, portal, dash) in found {
        assert_eq!(nav, portal, "{what} {id}: nav vs portal");
        assert_eq!(nav, dash, "{what} {id}: nav vs dash");
    }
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
    let mut kinds = HashSet::new();
    for s in uniform {
        let found = rollups(&data_with(|_| s));
        agree(&found, &format!("{s:?}"));
        for (id, nav, ..) in found {
            // A host that is down or still loading shows its cache, whatever it last said.
            if nav == Rollup::Cached {
                continue;
            }
            kinds.insert(std::mem::discriminant(&nav));
            let needs = matches!(s, State::Blocked | State::Error | State::Done);
            assert_eq!(
                matches!(nav, Rollup::Needs(_)),
                needs,
                "{s:?} {id}: {nav:?}"
            );
        }
    }
    assert_eq!(kinds.len(), 2, "both a roll-up and a count were compared");
    let mixed = [
        State::Working,
        State::Silent,
        State::Done,
        State::Error,
        State::Idle,
    ];
    for shift in 0..mixed.len() {
        let found = rollups(&data_with(|i| mixed[(i + shift) % mixed.len()]));
        agree(&found, &format!("mixed {shift}"));
    }
}

/// The sample with every agent blocked and no work item in error, so that the card
/// of a session on a down host has nothing of its own to roll up.
fn blocked_without_work_errors() -> NavData {
    let mut items = Fake::sample().snapshot().expect("snapshot");
    for i in &mut items {
        match i.detail {
            Detail::Agent { .. } => i.state = Some(State::Blocked),
            Detail::WorkItem { .. } if i.state == Some(State::Error) => i.state = None,
            _ => {}
        }
    }
    data_of(items, HashSet::new())
}

#[test]
fn a_down_or_loading_host_is_cached_on_every_surface() {
    // Stale data never claims "needs you": blocked agents everywhere, and the sessions
    // on host-c (loading) and host-d (down) still say cached on all three.
    let found = rollups(&blocked_without_work_errors());
    agree(&found, "blocked");
    for host in ["host-c", "host-d"] {
        assert!(
            found.iter().any(|(id, ..)| id.as_str().contains(host)),
            "{host} is in the fixture: {found:#?}"
        );
    }
    for (id, nav, portal, dash) in &found {
        let live = !id.as_str().contains("host-c") && !id.as_str().contains("host-d");
        assert_eq!(*nav == Rollup::Cached, !live, "{id}: {nav:?}");
        assert_eq!(*portal == Rollup::Cached, !live, "{id}: {portal:?}");
        assert_eq!(*dash == Rollup::Cached, !live, "{id}: {dash:?}");
    }
}

/// The agent that leads each session on the nav and the portal.
fn leads(data: &NavData) -> Vec<(ItemId, Option<ItemId>, Option<ItemId>)> {
    let lenses = tde_core::Lenses::default();
    let lens = lenses.get("host-project").expect("lens").clone();
    let model = nav::build(data, &lenses, &lens);
    let mut blocks = Vec::new();
    nav::visit(&model.groups, &mut |b| blocks.push(b.clone()));
    let mut entries = Entries::build(&data.graph);
    entries.relead(&data.viewed);
    blocks
        .iter()
        .filter(|b| b.session && !b.agents.is_empty())
        .map(|b| {
            let e = entries
                .rows
                .iter()
                .find(|e| e.row == RowKind::Session && e.id == b.id)
                .expect("entry");
            (
                b.id.clone(),
                b.lead().map(|a| a.id.clone()),
                e.agent.clone(),
            )
        })
        .collect()
}

#[test]
fn the_portal_and_the_nav_lead_a_session_with_the_same_agent() {
    // Two done agents in cli, the nav's lead seen or not: both surfaces lead with the
    // one that is not seen, and with the same one in every mix of states.
    let mut items = Fake::sample().snapshot().expect("snapshot");
    let mut cli_agents = Vec::new();
    for i in &items {
        if matches!(i.detail, Detail::Agent { .. })
            && items.iter().any(|p| {
                p.links.iter().any(|l| l.to == i.id) && p.parents.contains(&ItemId::new(CLI))
            })
        {
            cli_agents.push(i.id.clone());
        }
    }
    assert_eq!(cli_agents.len(), 2);
    for i in &mut items {
        if cli_agents.contains(&i.id) {
            i.state = Some(State::Done);
        }
    }
    for seen in [0, 1] {
        let data = data_of(items.clone(), HashSet::from([cli_agents[seen].clone()]));
        let all = leads(&data);
        let cli = all.iter().find(|(id, ..)| id.as_str() == CLI).expect("cli");
        assert_eq!(cli.1, cli.2, "seen {seen}: nav vs portal lead");
        assert_eq!(
            cli.2.as_ref(),
            Some(&cli_agents[1 - seen]),
            "the unseen one"
        );
        for (id, nav, portal) in &all {
            assert_eq!(nav, portal, "seen {seen} {id}");
        }
    }
    let mixed = [
        State::Working,
        State::Silent,
        State::Done,
        State::Error,
        State::Idle,
    ];
    for shift in 0..mixed.len() {
        for (id, nav, portal) in leads(&data_with(|i| mixed[(i + shift) % mixed.len()])) {
            assert_eq!(nav, portal, "mixed {shift} {id}");
        }
    }
}

#[test]
fn a_session_that_needs_nothing_counts_the_level_beneath_it_on_every_surface() {
    let found = rollups(&data_with(|_| State::Working));
    agree(&found, "working");
    for (id, nav, ..) in &found {
        if *nav == Rollup::Cached {
            continue;
        }
        let Rollup::Count(unit, n) = nav else {
            panic!("{id}: working does not roll up: {nav:?}");
        };
        assert!(matches!(unit, Beneath::Windows | Beneath::Panes), "{id}");
        assert!(*n > 0, "{id}: a session with agents has panes");
    }
}

#[test]
fn windows_are_counted_the_same_on_every_surface() {
    // cli: two panes in two windows, and a third window holding only tde's chrome.
    let found = rollups(&cli_in_windows(&[1, 2]));
    agree(&found, "two windows");
    let cli = found
        .iter()
        .find(|(id, ..)| id.as_str() == CLI)
        .expect("cli");
    assert_eq!(cli.1, Rollup::Count(Beneath::Windows, 2), "{cli:?}");
    assert_eq!(cli.1.count_text().as_deref(), Some("2 windows"));
    // Both panes in one window: one window, and the chrome window still not counted.
    let found = rollups(&cli_in_windows(&[1, 1]));
    agree(&found, "one window");
    let cli = found
        .iter()
        .find(|(id, ..)| id.as_str() == CLI)
        .expect("cli");
    assert_eq!(cli.1, Rollup::Count(Beneath::Windows, 1), "{cli:?}");
    assert_eq!(cli.1.count_text().as_deref(), Some("1 window"));
}

#[test]
fn a_seen_done_result_does_not_roll_up_on_any_surface() {
    // Two done agents in cli: one seen, one not: still done. Both seen: a count.
    let mut items = Fake::sample().snapshot().expect("snapshot");
    let mut agents = Vec::new();
    for i in &mut items {
        if matches!(i.detail, Detail::Agent { .. }) && i.host.as_str() == "host-a" {
            i.state = Some(State::Done);
        }
    }
    for i in &items {
        if matches!(i.detail, Detail::Agent { .. })
            && i.host.as_str() == "host-a"
            && items.iter().any(|p| {
                p.links.iter().any(|l| l.to == i.id) && p.parents.contains(&ItemId::new(CLI))
            })
        {
            agents.push(i.id.clone());
        }
    }
    assert_eq!(agents.len(), 2, "cli runs two agents");
    let one_seen = data_of(items.clone(), HashSet::from([agents[0].clone()]));
    let found = rollups(&one_seen);
    agree(&found, "one seen");
    let cli = found
        .iter()
        .find(|(id, ..)| id.as_str() == CLI)
        .expect("cli");
    assert_eq!(cli.1, Rollup::Needs(Attention::DoneUnseen));
    let both_seen = data_of(items, agents.into_iter().collect());
    let found = rollups(&both_seen);
    agree(&found, "both seen");
    let cli = found
        .iter()
        .find(|(id, ..)| id.as_str() == CLI)
        .expect("cli");
    assert!(matches!(cli.1, Rollup::Count(..)), "{cli:?}");
}

#[test]
fn the_most_urgent_of_the_agents_leads_on_every_surface() {
    // Blocked beats error beats done, whichever agent has it.
    let data = data_with(|i| [State::Done, State::Error, State::Blocked][i % 3]);
    let found = rollups(&data);
    agree(&found, "mixed urgency");
    for (id, nav, ..) in found {
        if let Rollup::Needs(a) = nav {
            assert!(
                [Attention::NeedsYou, Attention::Error, Attention::DoneUnseen].contains(&a),
                "{id}: {a:?}"
            );
        }
    }
}

/// cli's host made remote and down or loading, its blocked agent older than its idle
/// one: every agent there is a cache, so the latest change leads on both surfaces.
#[test]
fn the_leads_agree_on_a_multi_agent_session_on_a_down_or_loading_host() {
    for host_state in [State::Error, State::Working] {
        let mut items = Fake::sample().snapshot().expect("snapshot");
        let mut cli_agents = Vec::new();
        for i in &items {
            if matches!(i.detail, Detail::Agent { .. })
                && items.iter().any(|p| {
                    p.links.iter().any(|l| l.to == i.id) && p.parents.contains(&ItemId::new(CLI))
                })
            {
                cli_agents.push(i.id.clone());
            }
        }
        assert_eq!(cli_agents.len(), 2);
        for i in &mut items {
            if i.host.as_str() == "host-a"
                && let Detail::Host { local, .. } = &mut i.detail
            {
                *local = false;
                i.state = Some(host_state);
            }
            if i.id == cli_agents[0] {
                i.state = Some(State::Blocked);
                i.changed_at = Some(1_000);
            }
            if i.id == cli_agents[1] {
                i.state = Some(State::Idle);
                i.changed_at = Some(2_000);
            }
        }
        let data = data_of(items, HashSet::new());
        let all = leads(&data);
        let cli = all.iter().find(|(id, ..)| id.as_str() == CLI).expect("cli");
        assert_eq!(cli.1, cli.2, "{host_state:?}: nav vs portal lead");
        assert_eq!(
            cli.2.as_ref(),
            Some(&cli_agents[1]),
            "the newer, not the blocked"
        );
    }
}
