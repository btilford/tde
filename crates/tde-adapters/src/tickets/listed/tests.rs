//! List commands, the listing cache and the work items they add to the graph. The
//! list commands are POSIX shell scripts each test writes to a scratch directory,
//! so these tests are Unix-only.
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tde_core::ticket::{IdPattern, LayoutConfig, SourceConfig, Span, TicketsConfig};
use tde_core::{
    Detail, EntityKind, Graph, HostId, Item, ItemId, LinkKind, Profile, WorkItemSource,
};

use super::super::{FetchError, Listing, NO_LIST, Remote, TicketSetup, TicketWork, run_list};
use super::{ListedWork, add_work_items, work_item_id};

/// A scratch directory of its own for each test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-listed-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// A list command in `dir`: it counts its runs in `dir/runs`, fails with exit 3
/// while `dir/fail` exists, and else prints `dir/list.json`.
fn lister(dir: &Path, list: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(dir.join("list.json"), list).expect("list");
    let script = dir.join("list-tickets");
    let d = dir.display();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho x >> '{d}/runs'\n\
             if [ -e '{d}/fail' ]; then echo 'no list today' >&2; exit 3; fi\n\
             cat '{d}/list.json'\n"
        ),
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs")).map_or(0, |s| s.lines().count())
}

fn source(name: &str, list: &[&str]) -> SourceConfig {
    SourceConfig {
        name: name.to_owned(),
        command: "show-ticket".to_owned(),
        args: Vec::new(),
        list: list.iter().map(|a| (*a).to_owned()).collect(),
        cache_ttl: Span(Duration::from_secs(300)),
        timeout: Span(Duration::from_secs(10)),
        map: BTreeMap::new(),
        hide: Vec::new(),
        layout: LayoutConfig::default(),
    }
}

fn setup(sources: Vec<SourceConfig>, home: &Path) -> TicketSetup {
    TicketSetup {
        tickets: TicketsConfig {
            sources,
            id_patterns: vec![IdPattern::new(r"(?P<id>[A-Z]+-\d+)").expect("pattern")],
        },
        config_path: PathBuf::from("/path/to/config.yaml"),
        path: "~/wt/{ticket}/{repo}".parse().expect("path"),
        branch: Some("feat/{ticket}".parse().expect("branch")),
        home: home.to_owned(),
        links: HashMap::new(),
        only: None,
    }
}

const LIST: &str = r#"[
  {"id": "DEMO-7", "title": "Paint the bikeshed", "type": "story", "status": "in-progress",
   "size": "M",
   "plans": [{"name": "Plans/paint.md",
              "tasks": [{"text": "primer", "done": true}, "two coats", "sign it"]}]},
  {"id": "DEMO-8", "title": "Fix the gate", "anchors": {"branches": ["gate-fix"]}},
  {"id": "DEMO-9", "title": "Not started", "type": "story", "status": "todo"},
  {"title": "no id"}
]"#;

#[test]
fn a_list_command_runs_with_its_arguments_and_skips_bad_entries() {
    let dir = scratch("run");
    let prog = lister(&dir, LIST);
    let s = source("notes", &[prog.to_str().expect("utf-8"), "--open"]);
    let (items, warnings) = run_list(&s, Path::new("/path/to/config.yaml")).expect("list");
    let ids: Vec<_> = items.iter().map(|t| t.ticket.id.as_str()).collect();
    assert_eq!(ids, ["DEMO-7", "DEMO-8", "DEMO-9"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    // A failure is the source's error; no list command lists nothing.
    std::fs::write(dir.join("fail"), "").expect("fail");
    let e = run_list(&s, Path::new("/path/to/config.yaml")).expect_err("failed");
    assert!(
        matches!(&e, FetchError::Failed { code: Some(3), stderr, .. } if stderr == "no list today"),
        "{e}"
    );
    let none = run_list(&source("plain", &[]), Path::new("/x")).expect("nothing");
    assert!(none.0.is_empty() && none.1.is_empty());
}

#[test]
fn a_slow_list_is_killed_at_the_timeout() {
    let mut s = source("notes", &["sleep", "30"]);
    s.timeout = Span(Duration::from_millis(200));
    let start = std::time::Instant::now();
    let e = run_list(&s, Path::new("/x")).expect_err("timed out");
    assert!(matches!(e, FetchError::Timeout { .. }), "{e}");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_listing_is_cached_and_its_last_good_copy_kept_stale_on_failure() {
    let dir = scratch("cache");
    let prog = lister(&dir, LIST);
    let mut s = source("notes", &[prog.to_str().expect("utf-8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let work = TicketWork::new(setup(vec![s], &dir))
        .blocking()
        .failure_floor(Duration::ZERO);
    let l = work.listing();
    assert_eq!(l.items.len(), 3);
    assert_eq!(l.stale, None);
    assert_eq!(l.warnings.len(), 1);
    assert!(
        l.warnings[0].starts_with("notes: entry 3"),
        "{:?}",
        l.warnings
    );
    std::fs::write(dir.join("fail"), "").expect("fail");
    let l = work.listing();
    assert_eq!(l.items.len(), 3, "the last good copy stays");
    assert!(
        l.stale
            .as_deref()
            .is_some_and(|s| s.starts_with("notes:") && s.contains("no list today")),
        "{:?}",
        l.stale
    );
    std::fs::remove_file(dir.join("fail")).expect("unfail");
    assert_eq!(work.listing().stale, None);
    assert_eq!(runs(&dir), 3);
}

#[test]
fn a_listing_is_not_run_again_before_its_ttl() {
    let dir = scratch("ttl");
    let prog = lister(&dir, LIST);
    let work = TicketWork::new(setup(
        vec![source("notes", &[prog.to_str().expect("utf-8")])],
        &dir,
    ))
    .blocking();
    work.listing();
    work.listing();
    assert_eq!(runs(&dir), 1);
}

#[test]
fn the_first_source_to_list_an_id_wins() {
    let (a, b) = (scratch("first-a"), scratch("first-b"));
    let pa = lister(&a, r#"[{"id": "DEMO-7", "title": "from a"}]"#);
    let pb = lister(
        &b,
        r#"[{"id": "DEMO-7", "title": "from b"}, {"id": "DEMO-8"}]"#,
    );
    let work = TicketWork::new(setup(
        vec![
            source("a", &[pa.to_str().expect("utf-8")]),
            source("plain", &[]),
            source("b", &[pb.to_str().expect("utf-8")]),
        ],
        &a,
    ))
    .blocking();
    let l = work.listing();
    let got: Vec<_> = l
        .items
        .iter()
        .map(|(s, t)| (s.as_str(), t.ticket.id.as_str()))
        .collect();
    assert_eq!(got, [("a", "DEMO-7"), ("b", "DEMO-8")]);
    assert!(
        l.warnings.iter().any(|w| w.contains("earlier source")),
        "{:?}",
        l.warnings
    );
}

#[test]
fn a_refresh_that_lists_the_same_items_announces_nothing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = scratch("quiet");
    let prog = lister(&dir, LIST);
    let mut s = source("notes", &[prog.to_str().expect("utf-8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let told = Arc::new(AtomicUsize::new(0));
    let t = Arc::clone(&told);
    let work = TicketWork::new(setup(vec![s], &dir))
        .blocking()
        .on_change(move || {
            t.fetch_add(1, Ordering::SeqCst);
        });
    work.listing();
    assert_eq!(told.load(Ordering::SeqCst), 1, "the first list arrived");
    work.listing();
    work.listing();
    assert_eq!(runs(&dir), 3);
    assert_eq!(
        told.load(Ordering::SeqCst),
        1,
        "the same list again is quiet"
    );
    std::fs::write(dir.join("list.json"), "[]").expect("list");
    work.listing();
    assert_eq!(
        told.load(Ordering::SeqCst),
        2,
        "a changed list is announced"
    );
}

#[test]
fn only_the_items_of_a_failing_source_are_stale() {
    let (a, b) = (scratch("stale-a"), scratch("stale-b"));
    let pa = lister(&a, r#"[{"id": "DEMO-7"}]"#);
    let pb = lister(&b, r#"[{"id": "DEMO-8"}]"#);
    let mut sa = source("a", &[pa.to_str().expect("utf-8")]);
    let mut sb = source("b", &[pb.to_str().expect("utf-8")]);
    sa.cache_ttl = Span(Duration::ZERO);
    sb.cache_ttl = Span(Duration::ZERO);
    let work = TicketWork::new(setup(vec![sa, sb], &a))
        .blocking()
        .failure_floor(Duration::ZERO);
    work.listing();
    std::fs::write(b.join("fail"), "").expect("fail");
    let l = work.listing();
    assert_eq!(l.items.len(), 2, "b's last good list stays");
    assert_eq!(l.failed.keys().collect::<Vec<_>>(), ["b"]);
    let w = ListedWork::new(&l, &host());
    let of = |t: &str| {
        w.by_item(&work_item_id(
            &host(),
            if t == "DEMO-7" { "a" } else { "b" },
            &tde_core::TicketId::new(t).expect("id"),
        ))
        .expect("item")
    };
    assert_eq!(of("DEMO-7").stale, None);
    assert!(
        of("DEMO-8")
            .stale
            .is_some_and(|s| s.contains("no list today"))
    );
}

#[test]
fn no_list_source_says_so_and_runs_nothing() {
    let dir = scratch("none");
    let work = TicketWork::new(setup(vec![source("plain", &[])], &dir)).blocking();
    let l = work.listing();
    assert!(l.items.is_empty());
    assert_eq!(l.stale.as_deref(), Some(NO_LIST));
}

#[derive(Debug)]
struct Lists(Listing);

impl Remote for Lists {
    fn ask(&self, _: &tde_core::TicketId) -> Option<super::super::Held> {
        None
    }

    fn list(&self) -> Option<Listing> {
        Some(self.0.clone())
    }
}

#[test]
fn a_remote_listing_is_used_unless_it_has_no_list_while_this_setup_has_one() {
    let dir = scratch("remote");
    let prog = lister(&dir, LIST);
    let s = source("notes", &[prog.to_str().expect("utf-8")]);
    let theirs = Listing {
        running: true,
        ..Listing::default()
    };
    let work = TicketWork::new(setup(vec![s.clone()], &dir))
        .blocking()
        .remote(Arc::new(Lists(theirs.clone())));
    assert_eq!(work.listing(), theirs);
    assert_eq!(runs(&dir), 0, "nothing ran here");
    let empty = Listing {
        stale: Some(NO_LIST.to_owned()),
        ..Listing::default()
    };
    let work = TicketWork::new(setup(vec![s], &dir))
        .blocking()
        .remote(Arc::new(Lists(empty)));
    assert_eq!(work.listing().items.len(), 3, "ran here");
}

// ── The graph ──────────────────────────────────────────────────────────────────

fn host() -> HostId {
    HostId::new("my-host")
}

fn worktree(path: &str, branch: Option<&str>, profile: Profile, project: &ItemId) -> Item {
    Item::new(
        ItemId::on_host(EntityKind::Worktree, &host(), path),
        path.rsplit('/').next().unwrap_or(path),
        host(),
        profile,
        Detail::Worktree {
            path: path.to_owned(),
            branch: branch.map(str::to_owned),
            ahead: 0,
            behind: 0,
            changed: 0,
        },
    )
    .child_of(project)
}

fn project(key: &str, profile: Profile) -> Item {
    Item::new(
        ItemId::local_project(&host(), key),
        key,
        host(),
        profile,
        Detail::Project { remote: None },
    )
}

fn listing(dir: &Path) -> Listing {
    let prog = lister(dir, LIST);
    TicketWork::new(setup(
        vec![source("notes", &[prog.to_str().expect("utf-8")])],
        dir,
    ))
    .blocking()
    .listing()
}

fn tracked(graph: &Graph, id: &ItemId) -> Vec<String> {
    let mut to: Vec<String> = graph
        .get(id)
        .expect("work item")
        .links
        .iter()
        .filter(|l| l.kind == LinkKind::Tracks)
        .map(|l| l.to.to_string())
        .collect();
    to.sort();
    to
}

#[test]
fn work_items_track_the_worktrees_their_id_is_inferred_for_or_anchored_to() {
    let home = scratch("graph");
    let l = listing(&home);
    let api = project("/path/to/api", Profile::Personal);
    let wt = |p: &str| home.join(p).display().to_string();
    let mut items = vec![
        api.clone(),
        // The branch template gives DEMO-7.
        worktree(
            &wt("src/api"),
            Some("feat/DEMO-7"),
            Profile::Personal,
            &api.id,
        ),
        // The path template gives DEMO-7.
        worktree(
            &wt("wt/DEMO-7/api"),
            Some("other"),
            Profile::Personal,
            &api.id,
        ),
        // An anchor names this branch for DEMO-8.
        worktree(
            &wt("src/gate"),
            Some("gate-fix"),
            Profile::Personal,
            &api.id,
        ),
        // Nothing to do with any.
        worktree(&wt("src/misc"), Some("main"), Profile::Personal, &api.id),
    ];
    add_work_items(&l, &setup(Vec::new(), &home), &host(), &mut items);
    let graph = Graph::build(items).expect("a valid graph");
    let id = |t: &str| work_item_id(&host(), "notes", &tde_core::TicketId::new(t).expect("id"));
    let worktree_id = |p: &str| ItemId::on_host(EntityKind::Worktree, &host(), &wt(p)).to_string();
    assert_eq!(tracked(&graph, &id("DEMO-7")), {
        let mut v = vec![worktree_id("src/api"), worktree_id("wt/DEMO-7/api")];
        v.sort();
        v
    });
    assert_eq!(tracked(&graph, &id("DEMO-8")), [worktree_id("src/gate")]);
    // DEMO-9 has no session yet: in the graph, tracking nothing.
    assert!(tracked(&graph, &id("DEMO-9")).is_empty());
    let w = graph.get(&id("DEMO-7")).expect("item");
    assert_eq!(w.name, "Paint the bikeshed");
    assert_eq!(w.parents, std::slice::from_ref(&api.id));
    assert!(
        matches!(&w.detail, Detail::WorkItem { source, reference } if source == "notes" && reference == "DEMO-7")
    );
}

#[test]
fn a_work_item_takes_its_first_worktrees_profile_and_never_crosses_one() {
    let home = scratch("profile");
    let l = listing(&home);
    let work = project("/path/to/work", Profile::Work);
    let mine = project("/path/to/mine", Profile::Personal);
    let wt = |p: &str| home.join(p).display().to_string();
    let mut items = vec![
        work.clone(),
        mine.clone(),
        worktree(&wt("a"), Some("feat/DEMO-7"), Profile::Work, &work.id),
        worktree(&wt("b"), Some("DEMO-7-more"), Profile::Personal, &mine.id),
    ];
    add_work_items(&l, &setup(Vec::new(), &home), &host(), &mut items);
    let graph = Graph::build(items).expect("no cross-profile link");
    let id = work_item_id(
        &host(),
        "notes",
        &tde_core::TicketId::new("DEMO-7").expect("id"),
    );
    let w = graph.get(&id).expect("item");
    assert_eq!(w.profile, Profile::Work);
    assert_eq!(w.links.len(), 1);
}

#[test]
fn listed_work_answers_by_item_with_kind_status_size_and_plan() {
    let home = scratch("by-item");
    let mut l = listing(&home);
    l.failed
        .insert("notes".to_owned(), "no list today".to_owned());
    let work = ListedWork::new(&l, &host());
    let id = work_item_id(
        &host(),
        "notes",
        &tde_core::TicketId::new("DEMO-7").expect("id"),
    );
    let w = work.by_item(&id).expect("by item");
    assert_eq!(w.item.as_ref(), Some(&id));
    assert_eq!(w.meta, ["story", "in-progress", "size M"]);
    assert_eq!(w.plans[0].tasks.len(), 3);
    assert_eq!(w.stale.as_deref(), Some("no list today"));
    assert!(
        work.by_item(&ItemId::new("work_item:my-host:notes/NOPE-1"))
            .is_none()
    );
}
