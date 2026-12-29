//! Portal speed targets (story tde-portal-benchmark, decision 29).
//!
//! The portal has to stay instant as sessions and conversations pile up. This builds
//! the fake adapter's data at the size the targets name (1,000 sessions, each with an
//! agent, and 5,000 conversations) and times what the user waits for:
//!
//! - the first frame, from rows already in hand (the cache): under 50 ms;
//! - the local load, turning the sources' items into rows: under 150 ms;
//! - one keystroke in the search, its filtering and the frame after it, with 10,000
//!   items (1,000 sessions and 9,000 conversations): under 16 ms.
//!
//! A target is missed when it is over by more than 20%, and a miss fails the test, so
//! CI fails the build. The measures are best-of-several runs, so one busy moment on a
//! shared runner does not fail a build that is fast.
//!
//! Timing needs optimised code: a debug build is ten times slower and says nothing
//! about the portal. Run `cargo test --release -p tde-tui --test portal_speed`; a
//! debug run only checks that the benchmark itself works.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::FAKE_NOW;
use tde_adapters::{Adapter, Fake};
use tde_core::{
    Detail, EntityKind, Graph, HostId, IconSet, Item, ItemId, Profile, ProfileFilter, Theme,
};
use tde_tui::{Entries, Key, Look, Portal, render};

const SESSIONS: usize = 1_000;
const CONVERSATIONS: usize = 5_000;
/// The size the keystroke target is for: 10,000 items (a search reaches every saved
/// conversation, so they are the bulk of it).
const CONVERSATIONS_AT_MOST: usize = 9_000;

const FIRST_FRAME: Duration = Duration::from_millis(50);
const LOCAL_LOAD: Duration = Duration::from_millis(150);
const KEYSTROKE: Duration = Duration::from_millis(16);

/// A miss is more than this far over: a fifth.
fn limit(target: Duration) -> Duration {
    target + target / 5
}

/// The fake data at the size of the targets.
fn items(conversations: usize) -> Vec<Item> {
    let mut items = Fake::with_extra_agents(SESSIONS)
        .snapshot()
        .expect("fake snapshot");
    let host = HostId::new("host-a");
    for i in 0..conversations {
        let title = format!("conversation {i:05} on the api auth middleware");
        let ago = i64::try_from(i).unwrap_or(i64::MAX) * 60;
        items.push(
            Item::new(
                ItemId::on_host(EntityKind::Conversation, &host, &title),
                title,
                host.clone(),
                Profile::Personal,
                Detail::Conversation {
                    program: "claude".to_owned(),
                    session: None,
                    cwd: None,
                    project: Some(format!("project-{}", i % 50)),
                    model: Some("claude-sonnet".to_owned()),
                    channel: None,
                    messages: Some(12),
                    started_at: Some(FAKE_NOW - ago - 2_400),
                    last: Vec::new(),
                    resume: Vec::new(),
                    pane: None,
                },
            )
            .changed_at(FAKE_NOW - ago),
        );
    }
    items
}

fn entries(items: Vec<Item>) -> Entries {
    let graph = Graph::build(items).expect("graph");
    Entries::build(&graph.view(ProfileFilter::only(Profile::Personal)))
}

/// The fastest of `runs` runs of `f`: a run slowed by another process is not the
/// portal's.
fn best_of(runs: usize, mut f: impl FnMut() -> Duration) -> Duration {
    // A debug run asserts nothing, so one run shows that the benchmark works.
    let runs = if cfg!(debug_assertions) { 1 } else { runs };
    (0..runs).map(|_| f()).min().expect("at least one run")
}

fn frame(portal: &mut Portal) {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let area = Rect::new(0, 0, 140, 45);
    let mut buf = Buffer::empty(area);
    render(portal, &look, area, &mut buf);
}

fn within(what: &str, got: Duration, target: Duration) {
    println!(
        "{what}: {got:?} (target {target:?}, fails over {:?})",
        limit(target)
    );
    if cfg!(debug_assertions) {
        return;
    }
    assert!(
        got <= limit(target),
        "{what} took {got:?}: the target is {target:?}, and over {:?} fails",
        limit(target)
    );
}

#[test]
fn the_portal_stays_instant_with_a_thousand_sessions_and_five_thousand_conversations() {
    let started = Instant::now();
    let rows = entries(items(CONVERSATIONS));
    let load_once = started.elapsed();
    assert!(
        rows.rows.len() >= SESSIONS + CONVERSATIONS,
        "the fake data is the size the targets name: {} rows",
        rows.rows.len()
    );

    let load = best_of(5, || {
        let items = items(CONVERSATIONS);
        let t = Instant::now();
        let _ = entries(items);
        t.elapsed()
    })
    .min(load_once);
    within("local load", load, LOCAL_LOAD);

    let first = best_of(5, || {
        let rows = rows.clone();
        let t = Instant::now();
        let mut portal = Portal::new(rows, FAKE_NOW);
        frame(&mut portal);
        t.elapsed()
    });
    within("first frame", first, FIRST_FRAME);

    let rows = entries(items(CONVERSATIONS_AT_MOST));
    assert!(rows.rows.len() >= 10_000, "{} rows", rows.rows.len());
    let query = "api auth 0042";
    let key = best_of(5, || {
        let mut portal = Portal::new(rows.clone(), FAKE_NOW);
        frame(&mut portal);
        let t = Instant::now();
        for c in query.chars() {
            portal.handle(Key::Char(c));
            frame(&mut portal);
        }
        t.elapsed() / u32::try_from(query.chars().count()).expect("short query")
    });
    within("one keystroke", key, KEYSTROKE);
}
