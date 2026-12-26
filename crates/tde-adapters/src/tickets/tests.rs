//! Ticket sources against the fixture commands in `tests/fixtures/tickets/`: POSIX
//! shell scripts, so these tests are Unix-only.
#![cfg(unix)]

use std::path::PathBuf;

use tde_core::ticket::{FieldValue, Span};

use super::*;

fn fixture(name: &str) -> String {
    format!(
        "{}/tests/fixtures/tickets/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn source(name: &str, script: &str, args: &[&str]) -> SourceConfig {
    SourceConfig {
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        ..SourceConfig::new(name, fixture(script))
    }
}

fn id(s: &str) -> TicketId {
    TicketId::new(s).expect("valid")
}

fn run(src: &SourceConfig) -> Result<Ticket, FetchError> {
    run_source(src, Path::new("/path/to/config.yaml"), &id("DEMO-7"))
}

fn scratch() -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "tde-tickets-{}-{:?}",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("scratch dir");
    base
}

#[test]
fn a_source_prints_a_ticket_with_every_section() {
    let t = run(&source("s", "ticket.sh", &[])).expect("ticket");
    assert_eq!(t.id.as_str(), "DEMO-7");
    assert_eq!(t.title.as_deref(), Some("Paint the bikeshed"));
    assert_eq!(t.acceptance.len(), 2);
    assert_eq!(t.relationships.blocked_by.len(), 1);
    assert_eq!(t.links.len(), 1);
    assert_eq!(t.comments.len(), 1);
    assert_eq!(t.activity.len(), 1);
    let names: Vec<_> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        ["owner", "colour", "points", "due", "tags", "notes", "spec"]
    );
    assert_eq!(t.fields[1].value, FieldValue::Text("green".into()));
    assert_eq!(t.fields[1].options, ["green", "blue"]);
}

#[test]
fn bad_json_a_bad_enum_and_a_failure_are_reported() {
    let e = run(&source("s", "bad-json.sh", &[])).expect_err("bad json");
    assert!(matches!(e, FetchError::Invalid { .. }), "{e}");
    assert!(e.to_string().contains("not a valid ticket"), "{e}");
    let e = run(&source("s", "bad-enum.sh", &[])).expect_err("bad enum");
    assert!(e.to_string().contains("not one of its options"), "{e}");
    let e = run(&source("s", "fail.sh", &[])).expect_err("exit 3");
    assert!(
        matches!(&e, FetchError::Failed { code: Some(3), stderr, .. } if stderr == "no ticket DEMO-7"),
        "{e}"
    );
    let mut missing = source("s", "nope.sh", &[]);
    missing.command = fixture("does-not-exist");
    assert!(matches!(run(&missing), Err(FetchError::Spawn { .. })));
}

#[test]
fn a_cwd_that_is_missing_or_not_a_directory_is_the_error_and_names_the_cwd() {
    let s = source("s", "argv.sh", &["--id", "{id}"]);
    let cfg = Path::new("/path/to/config.yaml");
    let dir = scratch();
    let missing = dir.join("gone");
    let file = dir.join("a-file");
    std::fs::write(&file, "x").expect("write");
    for (cwd, why) in [(&missing, "no such directory"), (&file, "not a directory")] {
        let e = run_source_in(&s, cfg, &id("DEMO-7"), Some(cwd)).expect_err("refused");
        assert!(matches!(e, FetchError::Cwd { .. }), "{e}");
        let text = e.to_string();
        assert!(text.contains(&cwd.display().to_string()), "{text}");
        assert!(text.contains(why), "{text}");
        assert!(
            !text.contains("argv.sh"),
            "names the cwd, not the program: {text}"
        );
    }
    // Any other failure shows the io error, not "no such directory": a path through
    // a file is not NotFound.
    let under_file = file.join("sub");
    let e = run_source_in(&s, cfg, &id("DEMO-7"), Some(&under_file)).expect_err("refused");
    let text = e.to_string();
    assert!(text.contains(&under_file.display().to_string()), "{text}");
    assert!(!text.contains("no such directory"), "{text}");
    // An existing directory runs the source.
    run_source_in(&s, cfg, &id("DEMO-7"), Some(&dir)).expect("ran");
}

#[test]
fn a_slow_source_is_killed_at_its_timeout() {
    let mut s = source("s", "slow.sh", &[]);
    s.timeout = Span(Duration::from_millis(200));
    let start = Instant::now();
    let e = run(&s).expect_err("timed out");
    assert!(matches!(e, FetchError::Timeout { .. }), "{e}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn the_id_is_one_argument_after_the_args_or_in_place_of_id() {
    let t = run(&source("s", "argv.sh", &["--id", "{id}", "--json"])).expect("ok");
    assert_eq!(t.title.as_deref(), Some("3:--id|DEMO-7|--json"));
    let t = run(&source("s", "counter.sh", &["/dev/null"])).expect("appended");
    assert_eq!(t.id.as_str(), "DEMO-7");
}

fn setup(sources: Vec<SourceConfig>) -> TicketSetup {
    TicketSetup {
        tickets: TicketsConfig {
            sources,
            id_patterns: vec![
                tde_core::ticket::IdPattern::new(r"(?P<id>[A-Z]+-\d+)").expect("pattern"),
            ],
        },
        config_path: PathBuf::from("/path/to/config.yaml"),
        path: "~/wt/{ticket}/{repo}".parse().expect("path"),
        branch: Some("feat/{ticket}".parse().expect("branch")),
        home: PathBuf::from("/home/user"),
        links: HashMap::new(),
        only: None,
    }
}

fn at(branch: &str) -> Locus {
    Locus {
        worktree: None,
        branch: Some(branch.to_owned()),
    }
}

fn runs(file: &Path) -> usize {
    std::fs::read_to_string(file).map_or(0, |s| s.lines().count())
}

#[test]
fn a_ticket_is_fetched_once_then_cached_until_refresh() {
    let dir = scratch();
    let count = dir.join("count");
    let c = count.to_str().expect("utf8");
    let work = TicketWork::new(setup(vec![source("s", "counter.sh", &[c])])).blocking();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "Counted");
    assert_eq!(w.id.as_deref(), Some("ABC-1"));
    assert_eq!(w.origin.as_deref(), Some("from branch"));
    assert_eq!(w.stale, None);
    for _ in 0..3 {
        work.locate(&[], &at("feat/ABC-1")).expect("cached");
    }
    assert_eq!(runs(&count), 1, "cached for the TTL");
    work.refresh();
    assert!(work.changed(), "a refresh asks the sidebar to look again");
    work.locate(&[], &at("feat/ABC-1")).expect("refetched");
    assert_eq!(runs(&count), 2);
    // Another id is its own entry.
    work.locate(&[], &at("feat/ABC-2")).expect("other");
    assert_eq!(runs(&count), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cached_reads_through_the_same_cache() {
    let dir = scratch();
    let count = dir.join("count");
    let c = count.to_str().expect("utf8");
    let work = TicketWork::new(setup(vec![source("s", "counter.sh", &[c])])).blocking();
    let t = work.cached(&id("ABC-1")).expect("fetched");
    assert_eq!(t.title.as_deref(), Some("Counted"));
    for _ in 0..3 {
        work.cached(&id("ABC-1")).expect("cached");
    }
    assert_eq!(runs(&count), 1, "cached for the TTL");
    assert!(
        TicketWork::new(setup(vec![source("s", "fail.sh", &[])]))
            .blocking()
            .cached(&id("ABC-1"))
            .is_none(),
        "no ticket, no placeholder"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_expired_entry_runs_again() {
    let dir = scratch();
    let count = dir.join("count");
    let mut s = source("s", "counter.sh", &[count.to_str().expect("utf8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let work = TicketWork::new(setup(vec![s])).blocking();
    work.locate(&[], &at("feat/ABC-1"));
    work.locate(&[], &at("feat/ABC-1"));
    assert_eq!(runs(&count), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_refetch_keeps_the_last_copy_marked_stale() {
    let dir = scratch();
    let flag = dir.join("down");
    let work = TicketWork::new(setup(vec![source(
        "s",
        "flaky.sh",
        &[flag.to_str().expect("utf8")],
    )]))
    .blocking();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!((w.title.as_str(), w.stale.as_deref()), ("Was fine", None));
    std::fs::write(&flag, "").expect("flag");
    work.refresh();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("stale copy");
    assert_eq!(w.title, "Was fine");
    let stale = w.stale.expect("marked stale");
    assert!(stale.contains("tracker unreachable"), "{stale}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn with_no_copy_an_error_shows_on_a_placeholder() {
    let work = TicketWork::new(setup(vec![source("s", "fail.sh", &[])])).blocking();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!(w.title, "ABC-1");
    assert!(
        w.stale
            .as_deref()
            .is_some_and(|s| s.contains("exited with 3"))
    );
    let mut slow = source("s", "slow.sh", &[]);
    slow.timeout = Span(Duration::from_millis(100));
    let work = TicketWork::new(setup(vec![slow])).blocking();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert!(
        w.stale.as_deref().is_some_and(|s| s.contains("killed")),
        "{:?}",
        w.stale
    );
}

#[test]
fn sources_are_tried_in_order_until_one_answers() {
    let work = TicketWork::new(setup(vec![
        source("broken", "bad-json.sh", &[]),
        source("good", "ticket.sh", &[]),
    ]))
    .blocking();
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "Paint the bikeshed");
    assert_eq!(w.stale, None);
    let (t, from) = work.setup().fetch(&id("ABC-1")).expect("fetched");
    assert_eq!((t.id.as_str(), from.as_str()), ("ABC-1", "good"));
    let mut only = setup(vec![
        source("broken", "bad-json.sh", &[]),
        source("good", "ticket.sh", &[]),
    ]);
    only.only = Some("broken".to_owned());
    let errors = only.fetch(&id("ABC-1")).expect_err("only the broken one");
    assert_eq!(errors.len(), 1);
}

#[test]
fn a_background_fetch_lands_and_says_so() {
    let work = TicketWork::new(setup(vec![source("s", "ticket.sh", &[])]));
    let first = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    // Either still running (a placeholder) or already done.
    if first.title == "ABC-1" {
        assert_eq!(first.meta, ["loading"]);
    }
    let start = Instant::now();
    while !work.changed() {
        assert!(start.elapsed() < Duration::from_secs(10), "never landed");
        thread::sleep(Duration::from_millis(10));
    }
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "Paint the bikeshed");
}

#[test]
fn inference_uses_links_branches_and_worktrees_and_pins() {
    let mut s = setup(vec![source("s", "ticket.sh", &[])]);
    let linked = PathBuf::from("/srv/linked");
    s.links.insert(linked.clone(), "LINK-9".to_owned());
    let work = TicketWork::new(s).blocking();
    let wt = |p: &str, b: Option<&str>| Locus {
        worktree: Some(PathBuf::from(p)),
        branch: b.map(str::to_owned),
    };
    let origin = |l: &Locus| {
        work.locate(&[], l)
            .map(|w| (w.id.unwrap_or_default(), w.origin.unwrap_or_default()))
    };
    assert_eq!(
        origin(&wt("/srv/linked", Some("feat/BR-1"))),
        Some(("LINK-9".into(), "from link".into()))
    );
    assert_eq!(
        origin(&wt("/home/user/wt/WT-2/api", Some("main"))),
        Some(("WT-2".into(), "from worktree".into()))
    );
    assert_eq!(
        origin(&wt("/home/user/wt/WT-2/api", Some("fix/PAT-3-x"))),
        Some(("PAT-3".into(), "from branch".into()))
    );
    assert_eq!(
        origin(&wt("/srv/linked/crates/api", None)),
        Some(("LINK-9".into(), "from link".into())),
        "a pane in a subdirectory of the linked checkout"
    );
    assert_eq!(origin(&wt("/srv/linked-other", None)), None, "not a parent");
    assert_eq!(origin(&wt("/elsewhere", Some("main"))), None, "no match");
    let pinned = work.clone().pinned(Some(Pin::Ticket(id("ARG-4"))));
    let w = pinned.locate(&[], &at("feat/BR-1")).expect("pinned");
    assert_eq!(
        (w.id.as_deref(), w.origin.as_deref()),
        (Some("ARG-4"), Some("given"))
    );
    let pinned = work.pinned(Some(Pin::At(at("feat/BR-5"))));
    let w = pinned.locate(&[], &at("feat/BR-1")).expect("pinned");
    assert_eq!(w.id.as_deref(), Some("BR-5"));
}

#[test]
fn programs_resolve_like_config_paths() {
    let s = |c: &str| SourceConfig {
        command: c.to_owned(),
        ..source("s", "x", &[])
    };
    let cfg = Path::new("/path/to/tde/config.yaml");
    assert_eq!(
        program(&s("show-ticket"), cfg),
        PathBuf::from("show-ticket")
    );
    assert_eq!(
        program(&s("bin/show"), cfg),
        PathBuf::from("/path/to/tde/bin/show")
    );
    assert_eq!(program(&s("/opt/x"), cfg), PathBuf::from("/opt/x"));
}

/// Whether `pid` is gone, waiting up to five seconds for it (and its reaping).
fn gone(pid: i32) -> bool {
    use nix::sys::signal::kill;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
            s.rsplit(')')
                .next()
                .is_some_and(|r| r.trim_start().starts_with('Z'))
        });
        if zombie || kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn read_pid(file: &Path) -> i32 {
    let start = Instant::now();
    loop {
        if let Some(p) = std::fs::read_to_string(file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return p;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "no pid file");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_timeout_kills_what_the_source_started_too() {
    let dir = scratch();
    let pidfile = dir.join("pid");
    let mut s = source("s", "spawns.sh", &[pidfile.to_str().expect("utf8")]);
    // Long enough for `sh` to start and write its child's pid on a loaded machine
    // (at 500 ms the timeout could kill it first, leaving nothing to check).
    s.timeout = Span(Duration::from_secs(2));
    let start = Instant::now();
    let e = run(&s).expect_err("timed out");
    assert!(matches!(e, FetchError::Timeout { .. }), "{e}");
    assert!(start.elapsed() < Duration::from_secs(8));
    let pid = read_pid(&pidfile);
    assert!(gone(pid), "grandchild {pid} survived the timeout");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_leftover_holding_the_output_is_killed_after_the_answer() {
    let dir = scratch();
    let pidfile = dir.join("pid");
    let s = source("s", "leaves.sh", &[pidfile.to_str().expect("utf8")]);
    let start = Instant::now();
    let t = run(&s).expect("answered");
    assert_eq!(t.title.as_deref(), Some("Left one behind"));
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert!(gone(read_pid(&pidfile)), "leftover survived");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn too_much_output_is_too_large_not_a_failure() {
    let e = run(&source("s", "huge.sh", &[])).expect_err("too large");
    assert!(matches!(e, FetchError::TooLarge { .. }), "{e}");
}

#[test]
fn a_process_outside_the_group_holding_the_output_ends_in_a_timeout() {
    let dir = scratch();
    let pidfile = dir.join("pid");
    let mut s = source("s", "escapes.sh", &[pidfile.to_str().expect("utf8")]);
    s.timeout = Span(Duration::from_secs(1));
    let start = Instant::now();
    let got = run(&s);
    let took = start.elapsed();
    if let Err(FetchError::Failed { code: Some(99), .. }) = got {
        eprintln!("skipped: no setsid");
        return;
    }
    let pid = read_pid(&pidfile);
    // Not ours to keep: it left the group on purpose, so the test cleans it up.
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    );
    assert!(
        matches!(got, Err(FetchError::Timeout { .. })),
        "{:?}",
        got.map(|t| t.title)
    );
    assert!(took < Duration::from_millis(1800), "waited {took:?}");
    let _ = std::fs::remove_dir_all(dir);
}

// ── A remote (the daemon, for a surface) ─────────────────────────────────────

/// A remote that answers from a list, counting its asks; `None` once the list
/// is spent, as a daemon that went away.
#[derive(Debug, Default)]
struct Scripted {
    answers: Mutex<Vec<Option<Held>>>,
    asked: Mutex<usize>,
}

impl Scripted {
    fn new(mut answers: Vec<Option<Held>>) -> Arc<Self> {
        answers.reverse();
        Arc::new(Self {
            answers: Mutex::new(answers),
            asked: Mutex::new(0),
        })
    }

    fn asked(&self) -> usize {
        *self.asked.lock().expect("lock")
    }
}

impl Remote for Scripted {
    fn ask(&self, _: &TicketId) -> Option<Held> {
        *self.asked.lock().expect("lock") += 1;
        self.answers.lock().expect("lock").pop().flatten()
    }
}

fn ticket(title: &str) -> Ticket {
    serde_json::from_value(serde_json::json!({"id": "ABC-1", "title": title})).expect("ticket")
}

#[test]
fn a_remote_that_answers_runs_nothing_here() {
    let dir = scratch();
    let count = dir.join("count");
    let c = count.to_str().expect("utf8");
    let remote = Scripted::new(vec![
        Some(Held {
            ticket: Some(ticket("From the daemon")),
            ..Held::default()
        }),
        Some(Held {
            stale: Some("s: no answer after 1s, killed".to_owned()),
            ..Held::default()
        }),
        Some(Held {
            running: true,
            ..Held::default()
        }),
    ]);
    let work = TicketWork::new(setup(vec![source("s", "counter.sh", &[c])])).remote(remote.clone());
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "From the daemon");
    assert_eq!(w.id.as_deref(), Some("ABC-1"));
    assert_eq!(w.origin.as_deref(), Some("from branch"));
    // The daemon's errors and its runs in flight show as a local run's would.
    let w = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!(w.title, "ABC-1");
    assert_eq!(w.stale.as_deref(), Some("s: no answer after 1s, killed"));
    let w = work.locate(&[], &at("feat/ABC-1")).expect("loading");
    assert_eq!(w.meta, ["loading"]);
    assert_eq!(remote.asked(), 3);
    assert_eq!(runs(&count), 0, "never both: the daemon runs the source");
    // Gone: the next ask runs the source here, as without a daemon.
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    let start = Instant::now();
    while runs(&count) == 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "never ran here");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(w.id.as_deref(), Some("ABC-1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_one_shot_surface_waits_for_the_remotes_run() {
    let running = || {
        Some(Held {
            running: true,
            ..Held::default()
        })
    };
    let remote = Scripted::new(vec![
        running(),
        running(),
        Some(Held {
            ticket: Some(ticket("Landed")),
            ..Held::default()
        }),
    ]);
    let work = TicketWork::new(setup(vec![source("s", "fail.sh", &[])]))
        .blocking()
        .remote(remote.clone());
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "Landed");
    assert_eq!(remote.asked(), 3);
    // A daemon that goes quiet mid-wait: what it said last stands, nothing runs here.
    let remote = Scripted::new(vec![running()]);
    let work = TicketWork::new(setup(vec![source("s", "fail.sh", &[])]))
        .blocking()
        .remote(remote.clone());
    let w = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!((w.title.as_str(), w.stale.as_deref()), ("ABC-1", None));
    assert_eq!(w.meta, ["loading"]);
}

#[test]
fn a_run_that_changes_what_shows_says_so_and_one_that_does_not_is_quiet() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = scratch();
    let flag = dir.join("down");
    let mut s = source("s", "flaky.sh", &[flag.to_str().expect("utf8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let told = Arc::new(AtomicUsize::new(0));
    let work = {
        let told = Arc::clone(&told);
        // No floor: this is about what is announced, not how often a failure runs
        // (a_failing_source_does_not_run_again_before_the_floor).
        TicketWork::new(setup(vec![s]))
            .blocking()
            .failure_floor(Duration::ZERO)
            .on_change(move || {
                told.fetch_add(1, Ordering::SeqCst);
            })
    };
    let id = id("ABC-1");
    let (h, ran) = work.held_at(&id);
    assert_eq!(h.ticket.and_then(|t| t.title).as_deref(), Some("Was fine"));
    assert!(ran.is_some());
    assert_eq!(told.load(Ordering::SeqCst), 1, "the first ticket");
    work.held_at(&id);
    assert_eq!(told.load(Ordering::SeqCst), 1, "the same ticket again");
    std::fs::write(&flag, "").expect("flag");
    let (h, _) = work.held_at(&id);
    assert!(h.stale.is_some_and(|s| s.contains("tracker unreachable")));
    assert_eq!(told.load(Ordering::SeqCst), 2, "now stale");
    work.held_at(&id);
    assert_eq!(told.load(Ordering::SeqCst), 2, "the same error again");
    std::fs::remove_file(&flag).expect("flag");
    work.held_at(&id);
    assert_eq!(told.load(Ordering::SeqCst), 3, "fresh again");
    let _ = std::fs::remove_dir_all(dir);
}

/// Waits until `told` reaches `n`, up to ten seconds.
fn heard(told: &std::sync::atomic::AtomicUsize, n: usize) {
    let start = Instant::now();
    while told.load(std::sync::atomic::Ordering::SeqCst) < n {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "change {n} unheard"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_repeated_failure_is_announced_only_when_it_replaces_loading() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const FLOOR: Duration = Duration::from_millis(300);
    let dir = scratch();
    let count = dir.join("count");
    let mut s = source("s", "fail-count.sh", &[count.to_str().expect("utf8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let told = Arc::new(AtomicUsize::new(0));
    let work = {
        let told = Arc::clone(&told);
        TicketWork::new(setup(vec![s.clone()]))
            .failure_floor(FLOOR)
            .on_change(move || {
                told.fetch_add(1, Ordering::SeqCst);
            })
    };
    // In the background, as in the daemon: the first failure is news.
    let (h, _) = work.held_at(&id("ABC-1"));
    assert!(h.running && h.ticket.is_none(), "a loading placeholder");
    heard(&told, 1);
    // Asked again at once: within the floor nothing runs, nothing is announced.
    let (h, _) = work.held_at(&id("ABC-1"));
    assert!(!h.running);
    assert!(h.stale.is_some_and(|e| e.contains("exited with 3")));
    // After the floor the same failure again, but this ask was shown `loading`:
    // announced, so the placeholder does not stay.
    thread::sleep(FLOOR + Duration::from_millis(50));
    let (h, _) = work.held_at(&id("ABC-1"));
    assert!(h.running, "due again after the floor");
    heard(&told, 2);
    assert_eq!(runs(&count), 2);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(told.load(Ordering::SeqCst), 2);

    // Run where nobody was shown `loading` (here and now): a repeat is quiet.
    let told = Arc::new(AtomicUsize::new(0));
    let work = {
        let told = Arc::clone(&told);
        TicketWork::new(setup(vec![s]))
            .blocking()
            .failure_floor(FLOOR)
            .on_change(move || {
                told.fetch_add(1, Ordering::SeqCst);
            })
    };
    work.held_at(&id("ABC-2"));
    assert_eq!(told.load(Ordering::SeqCst), 1, "the first failure");
    thread::sleep(FLOOR + Duration::from_millis(50));
    work.held_at(&id("ABC-2"));
    assert_eq!(runs(&count), 4);
    assert_eq!(
        told.load(Ordering::SeqCst),
        1,
        "the same failure, unannounced"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failing_source_does_not_run_again_before_the_floor() {
    const FLOOR: Duration = Duration::from_millis(400);
    let dir = scratch();
    let count = dir.join("count");
    let mut s = source("s", "fail-count.sh", &[count.to_str().expect("utf8")]);
    s.cache_ttl = Span(Duration::ZERO);
    let work = TicketWork::new(setup(vec![s]))
        .blocking()
        .failure_floor(FLOOR);
    let start = Instant::now();
    while start.elapsed() < FLOOR - Duration::from_millis(100) {
        work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        runs(&count),
        1,
        "a cache_ttl of 0 does not run a failure back to back"
    );
    thread::sleep(Duration::from_millis(150));
    work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!(runs(&count), 2, "due again after the floor");
    // `r` still runs it at once.
    work.refresh();
    work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!(runs(&count), 3);
    // The floor is the default outside tests.
    assert_eq!(FAILURE_FLOOR, Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sources_run_in_the_directory_asked_for_and_are_kept_per_directory() {
    let dir = scratch();
    let a = dir.join("a");
    let b = dir.join("b");
    std::fs::create_dir_all(&a).expect("a");
    std::fs::create_dir_all(&b).expect("b");
    let work = TicketWork::new(setup(vec![source("s", "pwd.sh", &[])])).blocking();
    let title = |cwd: Option<&Path>| {
        work.held_in(&id("ABC-1"), cwd)
            .0
            .ticket
            .and_then(|t| t.title)
    };
    let canon = |p: &Path| p.canonicalize().expect("canonical").display().to_string();
    assert_eq!(
        title(Some(&a)).map(|t| canon(Path::new(&t))),
        Some(canon(&a))
    );
    assert_eq!(
        title(Some(&b)).map(|t| canon(Path::new(&t))),
        Some(canon(&b))
    );
    // Without one, where this process runs, as before.
    let here = std::env::current_dir().expect("cwd");
    assert_eq!(
        title(None).map(|t| canon(Path::new(&t))),
        Some(canon(&here))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_remote_with_no_source_is_passed_over_when_this_setup_has_some() {
    let dir = scratch();
    let count = dir.join("count");
    let c = count.to_str().expect("utf8");
    let empty = || {
        Some(Held {
            stale: Some(NO_SOURCE.to_owned()),
            ..Held::default()
        })
    };
    // A daemon started with another config: the sources run here.
    let work = TicketWork::new(setup(vec![source("s", "counter.sh", &[c])]))
        .blocking()
        .remote(Scripted::new(vec![empty()]));
    let w = work.locate(&[], &at("feat/ABC-1")).expect("found");
    assert_eq!(w.title, "Counted");
    assert_eq!(runs(&count), 1);
    // With no sources here either, the daemon's answer stands.
    let work = TicketWork::new(setup(vec![])).remote(Scripted::new(vec![empty()]));
    let w = work.locate(&[], &at("feat/ABC-1")).expect("placeholder");
    assert_eq!(w.stale.as_deref(), Some(NO_SOURCE));
    // A pushed ticket held there with no source configured still shows.
    let work =
        TicketWork::new(setup(vec![source("s", "counter.sh", &[c])])).remote(Scripted::new(vec![
            Some(Held {
                ticket: Some(ticket("Pushed")),
                ..Held::default()
            }),
        ]));
    assert_eq!(
        work.locate(&[], &at("feat/ABC-1")).expect("found").title,
        "Pushed"
    );
    assert_eq!(runs(&count), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_pinned_sidebar_asks_the_remote_for_its_pin() {
    let remote = Scripted::new(vec![Some(Held {
        ticket: Some(ticket("Pinned")),
        ..Held::default()
    })]);
    let work = TicketWork::new(setup(vec![source("s", "fail.sh", &[])]))
        .remote(remote.clone())
        .pinned(Some(Pin::Ticket(id("ABC-1"))));
    // Focus is elsewhere; the pin is what shows, from the remote.
    let w = work.locate(&[], &at("feat/OTHER-2")).expect("pinned");
    assert_eq!(w.title, "Pinned");
    assert_eq!(w.origin.as_deref(), Some(IdOrigin::Argument.label()));
    assert_eq!(remote.asked(), 1);
}

fn with_settings(s: SourceConfig) -> SourceConfig {
    use tde_core::ticket::Setting;
    SourceConfig {
        settings: [
            ("team".to_owned(), Setting::Text("core".to_owned())),
            ("project".to_owned(), Setting::Int(12345)),
            ("on".to_owned(), Setting::Bool(true)),
        ]
        .into(),
        ..s
    }
}

/// A source's settings reach its command as `TDE_SETTING_<KEY>` and as one JSON map.
#[test]
fn settings_reach_the_command_as_environment() {
    let t = run(&with_settings(source("s", "settings.sh", &[]))).expect("a ticket");
    assert_eq!(t.title.as_deref(), Some("core|12345|true"));
    assert_eq!(
        t.description.as_deref(),
        Some(r#"{"on":true,"project":12345,"team":"core"}"#)
    );
    // No settings: nothing is set.
    let t = run(&source("s", "settings.sh", &[])).expect("a ticket");
    assert_eq!(t.title.as_deref(), Some("||"));
    assert_eq!(t.description.as_deref(), Some(""));
}

/// The list command gets the same environment.
#[test]
fn settings_reach_the_list_command_as_environment() {
    let s = SourceConfig {
        list: vec![fixture("settings-list.sh")],
        ..with_settings(source("s", "settings.sh", &[]))
    };
    let (items, warnings) = run_list(&s, Path::new("/path/to/config.yaml")).expect("list");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(items[0].ticket.title.as_deref(), Some("core"));
}

fn writable(script: &str) -> SourceConfig {
    SourceConfig {
        write: vec![fixture(script)],
        ..source("s", "settings.sh", &[])
    }
}

fn write_to(s: &SourceConfig, r: &WriteRequest) -> Result<Ticket, FetchError> {
    run_write(s, Path::new("/path/to/config.yaml"), r)
}

/// The write command reads the request as JSON on its standard input, and what it
/// prints is the updated ticket.
#[test]
fn a_write_command_reads_the_request_on_standard_input() {
    let state = WriteRequest::State {
        id: "ABC-1".to_owned(),
        state: "In Review".to_owned(),
    };
    let t = write_to(&writable("write.sh"), &state).expect("a ticket");
    assert_eq!(t.id.as_str(), "ABC-1");
    assert_eq!(
        t.description.as_deref(),
        Some(r#"{"op":"state","id":"ABC-1","state":"In Review"}"#)
    );
    let comment = WriteRequest::Comment {
        id: "ABC-1".to_owned(),
        body: "done, see the PR".to_owned(),
    };
    let t = write_to(&writable("write.sh"), &comment).expect("a ticket");
    assert_eq!(
        t.description.as_deref(),
        Some(r#"{"op":"comment","id":"ABC-1","body":"done, see the PR"}"#)
    );
}

/// A write command that fails is an error with its reason, never a ticket.
#[test]
fn a_failed_write_reports_the_commands_reason() {
    let r = WriteRequest::State {
        id: "ABC-1".to_owned(),
        state: "Nope".to_owned(),
    };
    match write_to(&writable("write-fail.sh"), &r) {
        Err(FetchError::Failed { code, stderr, .. }) => {
            assert_eq!(code, Some(3));
            assert_eq!(stderr, "state Nope is not a workflow state");
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// A source with no `write` command is read-only.
#[test]
fn a_source_without_a_write_command_is_read_only() {
    let r = WriteRequest::Comment {
        id: "ABC-1".to_owned(),
        body: "x".to_owned(),
    };
    assert!(matches!(
        write_to(&source("s", "settings.sh", &[]), &r),
        Err(FetchError::ReadOnly { .. })
    ));
}

/// A write command that answers with another ticket than the one asked about is
/// refused, not taken as the update.
#[test]
fn a_write_that_returns_another_ticket_is_refused() {
    let r = WriteRequest::State {
        id: "ABC-1".to_owned(),
        state: "Done".to_owned(),
    };
    assert!(matches!(
        write_to(&writable("write-wrong.sh"), &r),
        Err(FetchError::Invalid { .. })
    ));
}
