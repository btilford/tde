//! The lens engine over the fake adapter's mockup data: every built-in lens, custom
//! `groups:`, filters, attention order and the empty result.

use std::collections::BTreeSet;

use tde_adapters::fake::FAKE_NOW;
use tde_adapters::{Adapter, Fake};
use tde_core::lens::{Filter, GroupDef, Layout, Lens, Level, Row, Section, SectionKey};
use tde_core::{
    Attention, Detail, EntityKind, Graph, HostId, Inputs, Item, ItemId, Lenses, LinkKind, Profile,
    ProfileFilter,
};

fn graph_of(fake: Fake) -> Graph {
    Graph::build(fake.snapshot().expect("snapshot")).expect("valid model")
}

/// The personal view of the mockup, which is what a surface shows by default.
fn personal() -> Graph {
    graph_of(Fake::mockup()).view(ProfileFilter::only(Profile::Personal))
}

fn labels(sections: &[Section]) -> Vec<&str> {
    sections.iter().map(|s| s.label.as_str()).collect()
}

fn names(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

fn section<'a>(sections: &'a [Section], label: &str) -> &'a Section {
    sections
        .iter()
        .find(|s| s.label == label)
        .unwrap_or_else(|| panic!("no section {label:?} in {:?}", labels(sections)))
}

fn apply(name: &str, graph: &Graph) -> tde_core::View {
    Lenses::default()
        .apply(name, graph, &Inputs::default())
        .unwrap_or_else(|| panic!("no lens {name}"))
}

fn session_id(host: &str, key: &str) -> ItemId {
    ItemId::on_host(EntityKind::Session, &HostId::new(host), key)
}

#[test]
fn host_project_groups_projects_under_hosts_local_first() {
    let v = apply("host-project", &personal());
    assert_eq!(
        labels(&v.sections),
        ["host-a", "host-b", "host-c", "host-d"]
    );
    // One project, four hosts: the same row under each, with that host's state.
    for (host, att) in [
        ("host-a", Attention::DoneUnseen),
        ("host-b", Attention::NeedsYou),
        ("host-c", Attention::Working),
        ("host-d", Attention::Cached),
    ] {
        let s = section(&v.sections, host);
        let api = s.rows.iter().find(|r| r.name == "api").expect("api row");
        assert_eq!(api.attention, att, "{host}");
        assert_eq!(api.host, HostId::new(host));
        assert_eq!(
            api.id,
            ItemId::project("git@example.com:team/api.git").expect("id")
        );
    }
    // host-a also has infra, notes and reviews (a second session on the notes
    // directory): attention, then name; the quiet ones last.
    let a = section(&v.sections, "host-a");
    assert_eq!(names(&a.rows), ["api", "infra", "notes", "reviews"]);
    assert_eq!(a.attention, Attention::DoneUnseen);
    // The work item "api v2 routes" is blocked but lives with host-a's project; it
    // does not make host-a's api row need you.
    assert!(a.rows[0].attention != Attention::NeedsYou);
    assert_eq!(v.layout, Layout::List);
}

#[test]
fn status_agent_orders_sections_by_attention_and_rows_by_age() {
    let v = apply("status-agent", &personal());
    assert_eq!(
        labels(&v.sections),
        ["needs you", "done, unseen", "working"]
    );
    assert_eq!(v.row_count(), 3);
    let needs = section(&v.sections, "needs you");
    assert_eq!(needs.rows[0].host, HostId::new("host-b"));
    assert_eq!(needs.rows[0].kind, EntityKind::Agent);
}

#[test]
fn rows_in_a_section_sort_newest_activity_first() {
    let graph = graph_of(Fake::with_extra_agents(4));
    let v = apply("status-agent", &graph);
    let idle = section(&v.sections, "idle");
    assert_eq!(idle.rows.len(), 4);
    let times: Vec<_> = idle.rows.iter().map(|r| r.changed_at).collect();
    assert_eq!(times[0], Some(FAKE_NOW));
    assert!(times.windows(2).all(|w| w[0] >= w[1]), "{times:?}");
}

#[test]
fn silent_and_done_unseen_come_in_as_inputs() {
    let graph = personal();
    let agent =
        |host: &str, pane: &str| ItemId::on_host(EntityKind::Agent, &HostId::new(host), pane);
    let mut inputs = Inputs::default();
    // The working agent has been silent too long; the done one the user has seen
    // (the store decides that and says it is idle now).
    inputs
        .attention
        .insert(agent("host-c", "%1"), Attention::Silent);
    inputs
        .attention
        .insert(agent("host-a", "%3"), Attention::Idle);
    let v = Lenses::default()
        .apply("status-agent", &graph, &inputs)
        .expect("lens");
    assert_eq!(labels(&v.sections), ["needs you", "silent", "idle"]);
    // The override reaches the session that holds the agent.
    let v = Lenses::default()
        .apply("work-item-session", &graph, &inputs)
        .expect("lens");
    let none = section(&v.sections, "no work item");
    // The session's own state is working, which outranks a silent agent under it:
    // silent is working tde cannot see, below working, so the session reads working.
    let row = none
        .rows
        .iter()
        .find(|r| r.name == "api-gateway-tests")
        .expect("the session holding the silent agent");
    assert_eq!(row.attention, Attention::Working);
    // An override that is more urgent than the session's own state does reach it.
    let mut inputs = Inputs::default();
    inputs
        .attention
        .insert(agent("host-c", "%1"), Attention::DoneUnseen);
    let v = Lenses::default()
        .apply("work-item-session", &graph, &inputs)
        .expect("lens");
    let row = section(&v.sections, "no work item")
        .rows
        .iter()
        .find(|r| r.name == "api-gateway-tests")
        .expect("the session");
    assert_eq!(row.attention, Attention::DoneUnseen);
}

#[test]
fn work_item_session_puts_untracked_sessions_last() {
    let v = apply("work-item-session", &personal());
    assert_eq!(labels(&v.sections), ["api v2 routes", "no work item"]);
    assert_eq!(names(&v.sections[0].rows), ["api-refactor"]);
    assert_eq!(v.sections[1].key, SectionKey::Ungrouped);
    // Attention, then age: done-unseen, working, idle, cached.
    assert_eq!(
        names(&v.sections[1].rows),
        [
            "api-docs-sync",
            "api-gateway-tests",
            "infra",
            "api-ios-build"
        ]
    );
}

#[test]
fn repo_worktree_lists_each_checkout_under_its_repo() {
    let v = apply("repo-worktree", &personal());
    // notes and reviews are two sessions on one directory: a section each, with the
    // same checkout.
    assert_eq!(labels(&v.sections), ["api", "infra", "notes", "reviews"]);
    for name in ["notes", "reviews"] {
        assert_eq!(section(&v.sections, name).rows.len(), 1, "{name}");
    }
    let api = section(&v.sections, "api");
    assert_eq!(api.rows.len(), 4, "one worktree per host");
    assert!(api.rows.iter().all(|r| r.kind == EntityKind::Worktree));
    let hosts: Vec<_> = api.rows.iter().map(|r| r.host.as_str()).collect();
    assert_eq!(hosts, ["host-b", "host-a", "host-c", "host-d"]);
    assert_eq!(api.attention, Attention::NeedsYou);
}

#[test]
fn group_session_with_no_groups_is_all_ungrouped() {
    let v = apply("group-session", &personal());
    assert_eq!(labels(&v.sections), ["ungrouped"]);
    assert_eq!(v.sections[0].rows.len(), 5);
}

fn group(name: &str) -> GroupDef {
    GroupDef {
        name: name.to_owned(),
        path: Vec::new(),
        repo: Vec::new(),
        tag: Vec::new(),
        pin: false,
        order: None,
    }
}

#[test]
fn custom_groups_match_by_path_repo_and_tag_pin_order_and_ungrouped_last() {
    let graph = personal();
    let groups = [
        GroupDef {
            // A different spelling of the remote than the fake's: still the same repo.
            repo: vec!["https://example.com/team/infra".into()],
            ..group("Infra")
        },
        GroupDef {
            path: vec!["/path/to/worktrees".into()],
            pin: true,
            order: Some(2),
            ..group("Remote")
        },
        GroupDef {
            tag: vec!["gw".into()],
            order: Some(1),
            ..group("Gateway")
        },
        GroupDef {
            repo: vec!["no-such-repo".into()],
            ..group("Empty")
        },
    ];
    let mut inputs = Inputs::default();
    inputs.tags.insert(
        session_id("host-c", "tmux/api-gateway-tests"),
        BTreeSet::from(["gw".to_owned()]),
    );
    let set = Lenses::resolve(&[], &groups).expect("valid");
    let v = set.apply("group-session", &graph, &inputs).expect("lens");

    // Pinned first, then by order, then config order; a group with no members shows
    // nothing; ungrouped last.
    assert_eq!(
        labels(&v.sections),
        ["Remote", "Gateway", "Infra", "ungrouped"]
    );
    assert_eq!(
        names(&section(&v.sections, "Remote").rows),
        ["api-refactor"]
    );
    assert_eq!(
        names(&section(&v.sections, "Gateway").rows),
        ["api-gateway-tests"]
    );
    assert_eq!(names(&section(&v.sections, "Infra").rows), ["infra"]);
    let rest = section(&v.sections, "ungrouped");
    assert_eq!(rest.key, SectionKey::Ungrouped);
    assert_eq!(names(&rest.rows), ["api-docs-sync", "api-ios-build"]);
}

#[test]
fn a_session_in_two_groups_shows_under_both() {
    let groups = [
        GroupDef {
            path: vec!["/path/to/worktrees/api-v2".into()],
            ..group("A")
        },
        GroupDef {
            repo: vec!["team/api".into(), "api".into()],
            ..group("B")
        },
    ];
    let set = Lenses::resolve(&[], &groups).expect("valid");
    let v = set
        .apply("group-session", &personal(), &Inputs::default())
        .expect("lens");
    assert!(names(&section(&v.sections, "A").rows).contains(&"api-refactor"));
    assert!(names(&section(&v.sections, "B").rows).contains(&"api-refactor"));
    // "team/api" is not a remote spelling with a host, so only the name `api` matches.
    assert_eq!(section(&v.sections, "B").rows.len(), 4);
}

/// The mockup plus a linked worktree of `api` on host-a, outside `/path/to/src`,
/// with a session in it.
fn graph_with_linked_worktree() -> Graph {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    let host = HostId::new("host-a");
    let api = ItemId::project("git@example.com:team/api.git").expect("id");
    let path = "/path/to/linked/api-fix";
    let wt = ItemId::on_host(EntityKind::Worktree, &host, path);
    items.push(
        Item::new(
            wt.clone(),
            "api",
            host.clone(),
            Profile::Personal,
            Detail::Worktree {
                path: path.into(),
                branch: Some("fix/api".into()),
                ahead: 1,
                behind: 0,
                changed: 0,
            },
        )
        .child_of(&api),
    );
    items.push(
        Item::new(
            session_id("host-a", "tmux/api-fix"),
            "api-fix",
            host,
            Profile::Personal,
            Detail::Session {
                mux: "tmux".into(),
                attached: false,
                key: None,
                server_started: None,
            },
        )
        .child_of(&wt),
    );
    Graph::build(items)
        .expect("valid model")
        .view(ProfileFilter::only(Profile::Personal))
}

#[test]
fn a_path_group_takes_in_the_other_checkouts_of_its_repo_on_that_host() {
    let groups = [GroupDef {
        path: vec!["/path/to/src/api".into()],
        ..group("Src")
    }];
    let set = Lenses::resolve(&[], &groups).expect("valid");
    let v = set
        .apply(
            "group-session",
            &graph_with_linked_worktree(),
            &Inputs::default(),
        )
        .expect("lens");
    // The group names the main checkout, not the root it was found under. api-fix
    // runs in a worktree elsewhere, but its repo's checkout on that host is inside
    // the group, so it sits with the repo.
    let src = names(&section(&v.sections, "Src").rows);
    assert!(src.contains(&"api-fix"), "{src:?}");
    assert!(src.contains(&"api-docs-sync"), "{src:?}");
    // host-b has no checkout under /path/to/src/api: host-a's does not pull it in.
    let rest = names(&section(&v.sections, "ungrouped").rows);
    assert!(rest.contains(&"api-refactor"), "{rest:?}");
    assert!(!src.contains(&"api-refactor"), "{src:?}");
}

#[test]
fn a_custom_lens_filters_and_can_skip_headers() {
    let by_host = Lens {
        name: "needs-attention".into(),
        key: Some('9'),
        group_by: vec![Level::Session],
        filter: Filter {
            attention: vec![Attention::NeedsYou, Attention::DoneUnseen],
            ..Filter::default()
        },
        layout: Layout::Cards,
    };
    let set = Lenses::resolve(&[by_host], &[]).expect("valid");
    assert_eq!(set.all().len(), 8, "seven built-ins and one more");
    let v = set
        .apply("needs-attention", &personal(), &Inputs::default())
        .expect("lens");
    assert!(v.sections.is_empty());
    assert_eq!(v.layout, Layout::Cards);
    assert_eq!(names(&v.rows), ["api-refactor", "api-docs-sync"]);
}

#[test]
fn filters_narrow_by_host_project_and_profile() {
    let graph = personal();
    let with = |group_by: &[Level], filter: Filter| Lens {
        name: "t".into(),
        key: None,
        group_by: group_by.to_vec(),
        filter,
        layout: Layout::List,
    };
    let run = |lens: &Lens, g: &Graph| lens.apply(g, &[], &Inputs::default());

    let hosts = with(
        &[Level::Host, Level::Project],
        Filter {
            hosts: vec!["host-b".into()],
            ..Filter::default()
        },
    );
    let v = run(&hosts, &graph);
    assert_eq!(labels(&v.sections), ["host-b"]);

    let project = with(
        &[Level::Project, Level::Session],
        Filter {
            projects: vec!["git@example.com:team/api.git".into()],
            ..Filter::default()
        },
    );
    let v = run(&project, &graph);
    assert_eq!(labels(&v.sections), ["api"]);
    assert_eq!(v.row_count(), 4);

    // The work profile is in the unfiltered graph only; the filter picks it out, and
    // the personal view never had it.
    let all = graph_of(Fake::mockup());
    let work = with(
        &[Level::Session],
        Filter {
            profile: Some(Profile::Work),
            ..Filter::default()
        },
    );
    assert_eq!(names(&run(&work, &all).rows), ["billing-fix"]);
    assert!(run(&work, &graph).is_empty());
}

#[test]
fn an_empty_graph_and_a_filter_that_matches_nothing_give_empty_views() {
    let set = Lenses::default();
    for lens in set.all() {
        let v = lens.apply(&Graph::default(), set.groups(), &Inputs::default());
        assert!(v.is_empty(), "{}", lens.name);
        assert_eq!(v.row_count(), 0);
        assert_eq!(v.lens, lens.name);
    }
    let none = Lens {
        filter: Filter {
            hosts: vec!["no-such-host".into()],
            ..Filter::default()
        },
        ..Lens::builtins().remove(0)
    };
    assert!(none.apply(&personal(), &[], &Inputs::default()).is_empty());
}

#[test]
fn every_builtin_lens_is_non_empty_on_the_mockup_and_counts_rows() {
    let g = personal();
    let set = Lenses::default();
    for lens in set.all() {
        let v = lens.apply(&g, set.groups(), &Inputs::default());
        assert!(!v.is_empty(), "{}", lens.name);
        assert!(v.row_count() > 0, "{}", lens.name);
    }
}

#[test]
fn applying_is_deterministic() {
    let g = personal();
    let set = Lenses::default();
    for lens in set.all() {
        let a = lens.apply(&g, set.groups(), &Inputs::default());
        let b = lens.apply(&g, set.groups(), &Inputs::default());
        assert_eq!(a, b, "{}", lens.name);
    }
}

/// The fake's data plus a work item "docs" that tracks the `api` worktree on host-a.
fn graph_with_docs_item(tracks: ItemId) -> Result<Graph, tde_core::ModelError> {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    let host = HostId::new("host-a");
    items.push(
        Item::new(
            ItemId::on_host(EntityKind::WorkItem, &host, "vault/docs"),
            "docs",
            host,
            Profile::Personal,
            Detail::WorkItem {
                source: "vault".into(),
                reference: "docs".into(),
            },
        )
        .link(LinkKind::Tracks, &tracks),
    );
    Graph::build(items)
}

#[test]
fn a_work_item_header_holds_the_sessions_under_what_it_tracks() {
    let wt_a = ItemId::on_host(
        EntityKind::Worktree,
        &HostId::new("host-a"),
        "/path/to/src/api",
    );
    let graph = graph_with_docs_item(wt_a).expect("valid");
    let v = apply(
        "work-item-session",
        &graph.view(ProfileFilter::only(Profile::Personal)),
    );
    assert_eq!(
        labels(&v.sections),
        ["api v2 routes", "docs", "no work item"]
    );
    // The item tracks a worktree, so the sessions under that worktree sit under it.
    assert_eq!(names(&section(&v.sections, "docs").rows), ["api-docs-sync"]);
    // By design that is one host's checkout: the same project's sessions on other
    // hosts live in other worktrees, which the item does not track, so they are not
    // under it. Tracking is per worktree, session or pane, never per project.
    let rest = names(&section(&v.sections, "no work item").rows);
    assert!(
        rest.contains(&"api-gateway-tests") && rest.contains(&"api-ios-build"),
        "{rest:?}"
    );
    assert!(!rest.contains(&"api-docs-sync"), "{rest:?}");
}

#[test]
fn the_model_refuses_a_work_item_that_tracks_a_whole_project() {
    // A project spans hosts, so a work item cannot track one: `tracks` joins a work
    // item to a session, worktree or pane only. That is what keeps the work item
    // lens per checkout; this pins it so a change to the model shows up here.
    let api = ItemId::project("git@example.com:team/api.git").expect("id");
    let err = graph_with_docs_item(api).expect_err("invalid edge");
    assert!(
        matches!(err, tde_core::ModelError::InvalidEdge { .. }),
        "{err}"
    );
}
