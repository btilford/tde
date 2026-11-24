use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::{FAKE_NOW, FakeWork};
use tde_adapters::{Adapter, Fake};
use tde_core::{CheckSource, HostId, IconSet, NoWork, Profile, ProfileFilter, Theme, Tick};

use unicode_width::UnicodeWidthStr;

use super::*;
use crate::context_view::render_context;
use crate::view::Look;

fn graph() -> Graph {
    Graph::build(Fake::mockup().snapshot().expect("snapshot"))
        .expect("graph")
        .view(ProfileFilter::only(Profile::Personal))
}

fn refactor_pane() -> ItemId {
    ItemId::on_host(EntityKind::Pane, &HostId::new("host-b"), "1")
}

fn dotfiles() -> ItemId {
    ItemId::on_host(EntityKind::Session, &HostId::new("host-a"), "tmux/dotfiles")
}

/// The agent's todo list in the refactor pane, as the store folds it.
fn todos(key: &PaneKey) -> Vec<Check> {
    if key.host.as_str() != "host-b" || key.key != "rex:1" {
        return Vec::new();
    }
    let mut done =
        Check::new("tests moved, 14 pass", CheckSource::Agent).ticked("claude", FAKE_NOW - 20 * 60);
    done.added = Some(Tick {
        at: FAKE_NOW - 30 * 60,
        by: "claude".into(),
    });
    let mut added = Check::new("rerun bundle after cleanup", CheckSource::Agent);
    added.added = Some(Tick {
        at: FAKE_NOW - 2 * 60,
        by: "claude".into(),
    });
    vec![done, added]
}

fn sidebar_on(id: &ItemId) -> Sidebar {
    let g = graph();
    let work = FakeWork::new(&g);
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(id), &work, &todos);
    s
}

fn draw(s: &Sidebar, w: u16, h: u16) -> String {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    let look = Look::new(Theme::default(), IconSet::Unicode);
    render_context(s, &look, area, &mut buf);
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_pane_finds_its_work_item_through_its_session() {
    let g = graph();
    let a = anchors(&g, &refactor_pane());
    assert!(matches!(a[0], Anchor::Pane(_)));
    assert!(matches!(a[1], Anchor::Session(_)));
    assert!(matches!(a[2], Anchor::Worktree(_)));
    let s = sidebar_on(&refactor_pane());
    assert_eq!(
        s.work().map(|w| w.title.as_str()),
        Some("Move v1 handlers to v2 routes")
    );
    assert_eq!(s.repo(), Some("api"));
}

#[test]
fn tabs_show_only_when_they_have_data() {
    let s = sidebar_on(&refactor_pane());
    assert_eq!(s.tabs(), Tab::ALL);
    // A ticket with only a title: Ticket alone, plus the agents on it.
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let billing = ItemId::on_host(
        EntityKind::Session,
        &HostId::new("host-a"),
        "tmux/billing-fix",
    );
    let work = FakeWork::new(&g);
    let mut b = Sidebar::new(g, FAKE_NOW);
    b.show(Some(&billing), &work, &|_| Vec::new());
    assert_eq!(b.tabs(), [Tab::Ticket, Tab::Agents]);
    let out = draw(&b, 42, 20);
    assert!(out.contains("invoice rounding"), "{out}");
    assert!(!out.contains("Checks"), "no checks, no Checks: {out}");
    // No work item: no tabs, and the empty state.
    let e = sidebar_on(&dotfiles());
    assert!(e.tabs().is_empty());
    assert_eq!(e.tab(), None);
}

#[test]
fn checks_grow_from_agent_todos_and_say_who_ticked_them() {
    let s = sidebar_on(&refactor_pane());
    let all = s.all_checks();
    let moved = all
        .iter()
        .find(|c| c.text == "tests moved, 14 pass")
        .expect("ticket check");
    assert_eq!(
        moved.source,
        CheckSource::Ticket,
        "ticked in place, not added"
    );
    assert_eq!(moved.state, CheckState::Done);
    assert_eq!(moved.ticked.as_ref().map(|t| t.by.as_str()), Some("claude"));
    let added = all.last().expect("agent item");
    assert_eq!(added.text, "rerun bundle after cleanup");
    assert_eq!(added.source, CheckSource::Agent);
    // Without the todos the list is the ticket's and the plans'.
    let g = graph();
    let work = FakeWork::new(&g);
    let mut bare = Sidebar::new(g, FAKE_NOW);
    bare.show(Some(&refactor_pane()), &work, &|_| Vec::new());
    assert_eq!(bare.all_checks().len() + 1, all.len());
}

#[test]
fn checks_shrink_to_this_worktree_and_a_shows_all() {
    let mut s = sidebar_on(&refactor_pane());
    let (shown, hidden) = s.checks();
    assert_eq!(hidden, ["docs", "gateway"]);
    assert!(
        shown
            .iter()
            .all(|c| c.repo.is_none() || c.repo.as_deref() == Some("api"))
    );
    assert_eq!(s.hidden_count(), 3);
    s.key(Key::Char('A'));
    let (all, none) = s.checks();
    assert!(none.is_empty());
    assert_eq!(all.len(), s.all_checks().len());
}

#[test]
fn brackets_cycle_the_tabs_with_data() {
    let mut s = sidebar_on(&refactor_pane()).with_tab(Tab::Links);
    assert_eq!(s.tab(), Some(Tab::Links));
    s.key(Key::Char(']'));
    assert_eq!(s.tab(), Some(Tab::Agents));
    s.key(Key::Char(']'));
    assert_eq!(s.tab(), Some(Tab::Ticket), "wraps");
    s.key(Key::Char('['));
    assert_eq!(s.tab(), Some(Tab::Agents));
    s.key(Key::Char('q'));
    assert!(s.closed());
}

#[test]
fn an_asked_for_tab_without_data_falls_back_to_the_first() {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let billing = ItemId::on_host(
        EntityKind::Session,
        &HostId::new("host-a"),
        "tmux/billing-fix",
    );
    let work = FakeWork::new(&g);
    let mut b = Sidebar::new(g, FAKE_NOW).with_tab(Tab::Plan);
    b.show(Some(&billing), &work, &|_| Vec::new());
    assert_eq!(b.tab(), Some(Tab::Ticket));
}

#[test]
fn every_tab_draws_in_42_columns_and_full_in_50() {
    let mut s = sidebar_on(&refactor_pane());
    for t in Tab::ALL {
        let out = draw(&s, 42, 30);
        for line in out.lines() {
            assert!(line.width() <= 42, "{t:?} overflows: {line}");
        }
        assert!(out.contains("follows focus"), "{out}");
        assert!(out.contains(&format!("[{}]", t.label())), "{t:?}: {out}");
        s.key(Key::Char(']'));
    }
    let checks = draw(&s.clone().with_tab(Tab::Checks), 42, 40);
    assert!(checks.contains("this worktree: api"), "{checks}");
    assert!(checks.contains("by claude"), "{checks}");
    assert!(checks.contains("+ 3 more in docs, gateway"), "{checks}");
    assert!(checks.contains("DEFINITION OF DONE"), "{checks}");
    let full = draw(&sidebar_on(&refactor_pane()).with_full(true), 50, 30);
    for line in full.lines() {
        assert!(line.width() <= 50, "--full overflows: {line}");
    }
    assert!(full.contains("ACCEPTANCE"), "{full}");
    assert!(
        full.contains("story · in-progress · size M · API v2"),
        "{full}"
    );
    assert!(full.contains("AGENTS"), "{full}");
}

#[test]
fn the_empty_state_names_the_pane_and_the_way_out() {
    let s = sidebar_on(&dotfiles());
    let out = draw(&s, 50, 16);
    assert!(out.contains("No work item for this pane"), "{out}");
    assert!(out.contains("/path/to/src/dotfiles"), "{out}");
    assert!(
        out.contains(":link") && out.contains(":new --story"),
        "{out}"
    );
    // Nothing found anywhere: same empty state.
    let g = graph();
    let mut n = Sidebar::new(g, FAKE_NOW);
    n.show(Some(&refactor_pane()), &NoWork, &todos);
    assert!(n.tabs().is_empty());
    assert!(n.all_checks().is_empty(), "no work item, no agent checks");
}

#[test]
fn targets_resolve_by_id_or_name_and_panes_key_by_host_and_event_log_key() {
    let g = graph();
    assert_eq!(resolve_target(&g, "dotfiles"), Some(dotfiles()));
    assert_eq!(resolve_target(&g, dotfiles().as_str()), Some(dotfiles()));
    assert_eq!(resolve_target(&g, "nope"), None);
    let pane = |id: &str, host: &str| {
        tde_core::Item::new(
            ItemId::new(id),
            "p",
            HostId::new(host),
            Profile::Personal,
            tde_core::Detail::Pane {
                cwd: None,
                command: None,
            },
        )
    };
    let a = pane_key(&pane("pane:host-a:tmux/%3", "host-a"), "tmux").expect("key");
    assert_eq!((a.host.as_str(), a.key.as_str()), ("host-a", "tmux:%3"));
    // The same tmux pane id on another host is another key.
    let b = pane_key(&pane("pane:host-c:tmux/%3", "host-c"), "tmux").expect("key");
    assert_ne!(a, b);
    let r = pane_key(&pane("pane:host-a:rex/session:1/block:2", "host-a"), "rex").expect("key");
    assert_eq!(r.key, "rex:block:2");
    assert_eq!(Tab::parse("checks"), Some(Tab::Checks));
    assert_eq!(Follow::parse("focus"), Follow::Focus);
}

#[test]
fn a_problem_shows_above_the_hints_and_clears() {
    let mut s = sidebar_on(&refactor_pane());
    let long = "tmux: no server running on the socket it was started with, again";
    s.set_status(Some(long.to_owned()));
    let out = draw(&s, 42, 20);
    let lines: Vec<&str> = out.lines().collect();
    let mode = lines[lines.len() - 2];
    let above = lines[lines.len() - 3];
    assert!(above.contains("tmux: no server running"), "{out}");
    assert!(above.width() <= 42, "cut to fit: {above}");
    assert!(
        mode.contains("] [ tab") && mode.contains("c hide"),
        "the hints stay: {out}"
    );
    s.set_status(None);
    let out = draw(&s, 42, 20);
    assert!(!out.contains("no server running"), "{out}");
    assert!(
        out.lines()
            .rev()
            .nth(1)
            .expect("mode line")
            .contains("c hide")
    );
    s.key(Key::Char('c'));
    assert!(s.closed(), "c hides");
}

/// A feed whose focus read fails until it recovers.
struct Flaky {
    graph: Graph,
    work: FakeWork,
    failing: bool,
}

impl crate::run::Feed for Flaky {
    fn focus(&mut self) -> Option<ItemId> {
        None
    }
    fn snapshot(&mut self) -> Option<Graph> {
        Some(self.graph.clone())
    }
    fn reload(&mut self) {}
    fn source(&self) -> &dyn WorkItemSource {
        &self.work
    }
    fn todos(&self, _: &PaneKey) -> Vec<Check> {
        Vec::new()
    }
    fn now(&self) -> i64 {
        FAKE_NOW
    }
    fn status(&self) -> Option<String> {
        self.failing.then(|| "tmux: lost the client".to_owned())
    }
}

#[test]
fn a_fresh_show_takes_the_feeds_status_and_clears_it() {
    let g = graph();
    let mut feed = Flaky {
        work: FakeWork::new(&g),
        graph: g.clone(),
        failing: true,
    };
    let mut s = Sidebar::new(g, FAKE_NOW);
    crate::run::show(&mut s, &mut feed, Some(&refactor_pane()), true);
    assert_eq!(s.status(), Some("tmux: lost the client"));
    feed.failing = false;
    crate::run::show(&mut s, &mut feed, Some(&refactor_pane()), true);
    assert_eq!(s.status(), None);
}

#[test]
fn a_plain_shell_says_so_in_the_empty_state() {
    let g = Graph::build(vec![
        tde_core::Item::new(
            ItemId::new("session:h:tmux/scratch"),
            "scratch",
            HostId::new("h"),
            Profile::Personal,
            tde_core::Detail::Session {
                mux: "tmux".into(),
                attached: true,
                key: None,
            },
        ),
        tde_core::Item::new(
            ItemId::new("pane:h:tmux/%1"),
            "%1",
            HostId::new("h"),
            Profile::Personal,
            tde_core::Detail::Pane {
                cwd: Some("/path/to/src/scratch".into()),
                command: Some("zsh".into()),
            },
        )
        .child_of(&ItemId::new("session:h:tmux/scratch")),
    ])
    .expect("graph");
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(&ItemId::new("pane:h:tmux/%1")), &NoWork, &|_| {
        Vec::new()
    });
    let out = draw(&s, 50, 16);
    assert!(out.contains("This pane is a plain shell in"), "{out}");
    assert!(out.contains("c hide"), "{out}");
}

/// A source that remembers the locus it was asked with and answers with a ticket.
struct TicketAt {
    seen: std::cell::RefCell<Option<Locus>>,
    stale: Option<String>,
}

const TICKET: &str = r#"{
  "id": "DEMO-7",
  "title": "Paint the bikeshed",
  "status": "in-progress",
  "fields": [
    {"name": "points", "type": "int", "position": 1, "label": "Points", "value": 3},
    {"name": "colour", "type": "enum", "position": 0, "label": "Colour", "value": "green", "options": ["green", "blue"]}
  ],
  "relationships": {"blocked_by": [{"id": "DEMO-3", "title": "Buy paint", "status": "done"}]},
  "comments": [{"author": "lee", "time": "2026-01-02T09:30:00Z", "body": "Green?"}],
  "activity": [{"time": "2026-01-01", "actor": "sam", "text": "started"}]
}"#;

impl WorkItemSource for TicketAt {
    fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
        None
    }

    fn locate(&self, _: &[Anchor], locus: &Locus) -> Option<WorkItem> {
        *self.seen.borrow_mut() = Some(locus.clone());
        let mut t: tde_core::ticket::Ticket = serde_json::from_str(TICKET).expect("ticket");
        t.fields.sort_by_key(|f| f.position);
        let mut w = t.to_work_item();
        w.origin = Some("from branch".into());
        w.stale.clone_from(&self.stale);
        Some(w)
    }
}

#[test]
fn a_ticket_source_gets_the_worktrees_branch_and_path() {
    let g = graph();
    let src = TicketAt {
        seen: std::cell::RefCell::new(None),
        stale: None,
    };
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(&refactor_pane()), &src, &todos);
    let seen = src.seen.borrow().clone().expect("asked");
    assert!(seen.worktree.is_some(), "{seen:?}");
    assert!(seen.branch.is_some(), "{seen:?}");
    let text = draw(&s, 42, 40);
    for want in [
        "DEMO-7 · from branch",
        "Colour",
        "green",
        "Points",
        "blocked by DEMO-3 Buy paint",
        "COMMENTS",
        "lee · 2026-01-02",
        "ACTIVITY",
        "r refresh",
    ] {
        assert!(text.contains(want), "{want:?} missing:\n{text}");
    }
    let colour = text.find("Colour").expect("colour");
    assert!(
        colour < text.find("Points").expect("points"),
        "position order"
    );
    assert!(!text.contains("stale"));
}

#[test]
fn a_stale_copy_is_marked_and_r_asks_for_a_refresh() {
    let src = TicketAt {
        seen: std::cell::RefCell::new(None),
        stale: Some("notes: no answer after 10s, killed".into()),
    };
    let mut s = Sidebar::new(graph(), FAKE_NOW);
    s.show(Some(&refactor_pane()), &src, &todos);
    let text = draw(&s, 42, 40);
    assert!(text.contains("stale notes: no answer"), "{text}");
    assert!(!s.take_refresh());
    s.key(Key::Char('r'));
    assert!(s.take_refresh());
    assert!(!s.take_refresh(), "taken once");
}

#[test]
fn the_agents_tab_draws_each_agent_in_the_two_cell_slot() {
    use crate::graphics::{Slots, placeholder_cells};
    let s = sidebar_on(&refactor_pane()).with_tab(Tab::Agents);
    let text = draw(&s, 42, 20);
    assert!(
        text.lines()
            .any(|l| l.contains(" cl") && l.contains("blocked")),
        "{text}"
    );
    assert!(
        !text.contains("claude"),
        "the slot replaces the name: {text}"
    );

    let id = 0x0100_0005;
    let area = Rect::new(0, 0, 42, 20);
    let mut buf = Buffer::empty(area);
    let look = Look::new(Theme::default(), IconSet::Unicode)
        .with_slots(Slots::new(vec![("claude".to_owned(), id)]));
    render_context(&s, &look, area, &mut buf);
    let [a, b] = placeholder_cells(id);
    let found = (0..20)
        .any(|y| (0..41).any(|x| buf[(x, y)].symbol() == a && buf[(x + 1, y)].symbol() == b));
    assert!(found, "no logo slot drawn:\n{text}");
}
