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

fn infra() -> ItemId {
    ItemId::on_host(EntityKind::Session, &HostId::new("host-a"), "tmux/infra")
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

/// `gt`: the next tab.
fn next_tab(s: &mut Sidebar) {
    s.key(Key::Char('g'));
    s.key(Key::Char('t'));
}

/// `gT`: the previous tab.
fn prev_tab(s: &mut Sidebar) {
    s.key(Key::Char('g'));
    s.key(Key::Char('T'));
}

/// Type `text` key by key.
fn typed(s: &mut Sidebar, text: &str) {
    for c in text.chars() {
        s.key(Key::Char(c));
    }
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
    let mut all = Tab::ALL.to_vec();
    all.push(Tab::Group("review".into()));
    assert_eq!(s.tabs(), all, "the fake ticket's own tab comes last");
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
    let e = sidebar_on(&infra());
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
fn a_count_before_gt_goes_to_that_tab_and_before_gt_back_that_many() {
    let mut s = sidebar_on(&refactor_pane());
    let tabs = s.tabs();
    assert!(tabs.len() >= 4, "{tabs:?}");
    typed(&mut s, "3gt");
    assert_eq!(
        s.tab(),
        Some(tabs[2].clone()),
        "the third tab, counted from 1"
    );
    typed(&mut s, "2gT");
    assert_eq!(s.tab(), Some(tabs[0].clone()), "back two");
    // No such tab: it says so and stays.
    typed(&mut s, "99gt");
    assert_eq!(s.tab(), Some(tabs[0].clone()));
    assert!(
        s.flash().is_some_and(|f| f.contains("no tab 99")),
        "{:?}",
        s.flash()
    );
    // A count another key does not take is dropped: `j` scrolls once, then `gt`
    // is the next tab again.
    typed(&mut s, "4j");
    assert_eq!(s.count(), None);
    typed(&mut s, "gt");
    assert_eq!(s.tab(), Some(tabs[1].clone()));
    // `0` alone is no count.
    typed(&mut s, "0");
    assert_eq!(s.count(), None);
    // `]t` and `[t` are no tab keys.
    typed(&mut s, "]t[t");
    assert_eq!(s.tab(), Some(tabs[1].clone()));
}

#[test]
fn gt_and_gt_back_cycle_the_tabs_with_data() {
    let mut s = sidebar_on(&refactor_pane()).with_tab(Tab::Links);
    assert_eq!(s.tab(), Some(Tab::Links));
    next_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Agents));
    next_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Group("review".into())));
    next_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Ticket), "wraps");
    prev_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Group("review".into())));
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
    for t in s.tabs() {
        let out = draw(&s, 42, 30);
        for line in out.lines() {
            assert!(line.width() <= 42, "{t:?} overflows: {line}");
        }
        assert!(out.contains("follows focus"), "{out}");
        assert!(out.contains(&format!("[{}]", s.label(&t))), "{t:?}: {out}");
        next_tab(&mut s);
    }
    let checks = draw(&s.clone().with_tab(Tab::Checks), 42, 40);
    assert!(checks.contains("this worktree: api"), "{checks}");
    assert!(checks.contains("by claude"), "{checks}");
    assert!(checks.contains("+ 3 more in docs, gateway"), "{checks}");
    assert!(checks.contains("DEFINITION OF DONE"), "{checks}");
    let full = draw(&sidebar_on(&refactor_pane()).with_full(true), 50, 44);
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
    let s = sidebar_on(&infra());
    let out = draw(&s, 50, 16);
    assert!(out.contains("No work item for this pane"), "{out}");
    assert!(out.contains("/path/to/src/infra"), "{out}");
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
    assert_eq!(resolve_target(&g, "infra"), Some(infra()));
    assert_eq!(resolve_target(&g, infra().as_str()), Some(infra()));
    assert_eq!(resolve_target(&g, "nope"), None);
    // workmux's name for a session tde shows without its icon.
    assert_eq!(resolve_target(&g, "\u{f418} infra"), Some(infra()));
    let pane = |id: &str, host: &str| {
        tde_core::Item::new(
            ItemId::new(id),
            "p",
            HostId::new(host),
            Profile::Personal,
            tde_core::Detail::pane(None, None),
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
        mode.contains("gt gT tab") && mode.contains("c hide"),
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
                server_started: None,
            },
        ),
        tde_core::Item::new(
            ItemId::new("pane:h:tmux/%1"),
            "%1",
            HostId::new("h"),
            Profile::Personal,
            tde_core::Detail::pane(Some("/path/to/src/scratch"), Some("zsh")),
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
fn the_agents_tab_spells_the_program_when_it_fits_and_a_logo_takes_the_slot() {
    use crate::graphics::{Slots, placeholder_cells};
    let s = sidebar_on(&refactor_pane()).with_tab(Tab::Agents);
    // At the 42-column default `claude` fits, so the label is not abbreviated.
    let text = draw(&s, 42, 20);
    assert!(
        text.lines()
            .any(|l| l.contains(" claude") && l.contains("blocked")),
        "{text}"
    );
    assert!(!text.lines().any(|l| l.contains(" cl ")), "{text}");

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

// ── Layout groups (story tde-ticket-layout) ───────────────────────────────────

/// A source that answers every pane with one fixed ticket.
struct Fixed(tde_core::ticket::Ticket);

impl WorkItemSource for Fixed {
    fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
        None
    }

    fn locate(&self, _: &[Anchor], _: &Locus) -> Option<WorkItem> {
        Some(self.0.to_work_item())
    }
}

/// Two cards, a tab with a card of its own, a field in a group nobody defined, and
/// an empty tab. Invented.
const GROUPED: &str = r#"{
  "id": "DEMO-7",
  "title": "Paint the bikeshed",
  "acceptance": ["primer on", {"text": "two coats", "done": true}],
  "comments": [{"author": "lee", "time": "2026-01-02", "body": "Green?"}],
  "groups": [
    {"name": "schedule", "label": "Schedule", "position": 2},
    {"name": "sizing", "label": "Sizing", "position": 1},
    {"name": "review", "kind": "tab", "label": "Review", "position": 1, "sections": ["comments"]},
    {"name": "gates", "tab": "review", "label": "Gates", "sections": ["acceptance"]},
    {"name": "deploy", "kind": "tab", "label": "Deploy", "position": 2}
  ],
  "fields": [
    {"name": "due", "type": "date", "position": 1, "label": "Due", "value": "2026-02-01", "group": "schedule"},
    {"name": "points", "type": "int", "position": 2, "label": "Points", "value": 3, "group": "sizing"},
    {"name": "owner", "type": "string", "position": 3, "label": "Owner", "value": "sam"},
    {"name": "risk", "type": "string", "position": 4, "label": "Risk", "value": "low", "group": "nope"},
    {"name": "reviewer", "type": "string", "position": 5, "label": "Reviewer", "value": "lee", "group": "review"}
  ]
}"#;

fn grouped_with(layout: tde_core::ticket::LayoutConfig) -> Sidebar {
    let src = tde_core::ticket::SourceConfig {
        layout,
        ..tde_core::ticket::SourceConfig::new("notes", "x")
    };
    let id = tde_core::TicketId::new("DEMO-7").expect("id");
    let t = tde_core::ticket::Ticket::from_source(GROUPED, &id, &src).expect("ticket");
    let mut s = Sidebar::new(graph(), FAKE_NOW);
    s.show(Some(&refactor_pane()), &Fixed(t), &|_| Vec::new());
    s
}

fn grouped() -> Sidebar {
    grouped_with(tde_core::ticket::LayoutConfig::default())
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} missing:\n{text}"))
}

#[test]
fn cards_are_bordered_blocks_in_position_order() {
    let s = grouped();
    let text = draw(&s, 42, 40);
    let (sizing, schedule) = (at(&text, "╭─ Sizing"), at(&text, "╭─ Schedule"));
    assert!(sizing < schedule, "position order:\n{text}");
    assert!(at(&text, "Points") > sizing && at(&text, "Points") < schedule);
    assert!(at(&text, "Due") > schedule);
    assert_eq!(
        text.matches('╰').count(),
        3,
        "two cards and the sidebar:\n{text}"
    );
    for line in text
        .lines()
        .filter(|l| l.contains("Points") || l.contains("Due"))
    {
        assert!(
            line.starts_with("│ │ ") && line.ends_with(" │ │"),
            "{line:?}"
        );
    }
    // The ungrouped field is in the default list, above the cards.
    assert!(at(&text, "Owner") < sizing, "{text}");
}

#[test]
fn a_custom_tab_joins_the_bar_and_a_tab_without_data_does_not() {
    let mut s = grouped();
    let text = draw(&s, 42, 30);
    assert!(text.contains("[Ticket] Checks Agents Review"), "{text}");
    assert!(
        !text.contains("Deploy"),
        "an empty tab is not shown:\n{text}"
    );
    for _ in 0..3 {
        next_tab(&mut s);
    }
    assert_eq!(s.tab(), Some(Tab::Group("review".into())));
    let text = draw(&s, 42, 30);
    assert!(text.contains("Ticket Checks Agents [Review]"), "{text}");
    assert!(text.contains("Reviewer") && text.contains("lee"), "{text}");
    assert!(
        text.contains("COMMENTS") && text.contains("Green?"),
        "{text}"
    );
    let gates = at(&text, "╭─ Gates");
    assert!(
        text.contains("primer on") && at(&text, "two coats") > gates,
        "{text}"
    );
    // Placed sections leave the Ticket tab.
    for _ in 0..3 {
        prev_tab(&mut s);
    }
    let ticket = draw(&s, 42, 40);
    assert!(
        !ticket.contains("COMMENTS") && !ticket.contains("Green?"),
        "{ticket}"
    );
}

#[test]
fn an_unknown_group_is_a_warning_line_and_the_field_stays_in_the_list() {
    let text = draw(&grouped(), 50, 40);
    assert!(text.contains("Risk"), "{text}");
    assert!(text.contains("no group `nope`"), "{text}");
}

#[test]
fn a_skipped_activity_entry_marks_the_ticket_and_is_listed() {
    let s = over(
        r#"{"title": "Paint the shed", "activity": [
          {"time": "2026-02-03", "actor": "note", "text": "sanded"},
          {"time": "2026-13-45", "actor": "note", "text": "x"}]}"#,
    );
    let text = draw(&s, 50, 40);
    assert!(text.contains("Paint the shed"), "{text}");
    assert!(text.contains("sanded"), "{text}");
    assert!(text.contains("1 warning listed at the end"), "{text}");
    assert!(text.contains("activity entry is skipped"), "{text}");
    assert!(text.contains("`2026-13-45`"), "{text}");
}

#[test]
fn a_hidden_group_is_gone_with_its_fields() {
    use tde_core::ticket::{GroupChange, LayoutConfig};
    let s = grouped_with(LayoutConfig {
        groups: vec![
            GroupChange::named("sizing").hidden(),
            GroupChange::named("review").hidden(),
        ],
        ..LayoutConfig::default()
    });
    let text = draw(&s, 42, 40);
    assert!(
        !text.contains("Sizing") && !text.contains("Points"),
        "{text}"
    );
    assert!(
        !text.contains("Review") && !text.contains("Reviewer"),
        "{text}"
    );
    assert!(text.contains("Schedule"), "{text}");
    assert!(
        s.tabs().iter().all(|t| !matches!(t, Tab::Group(_))),
        "{:?}",
        s.tabs()
    );
}

#[test]
fn config_renames_reorders_and_moves() {
    use tde_core::ticket::{GroupChange, LayoutConfig};
    let s = grouped_with(LayoutConfig {
        groups: vec![GroupChange {
            label: Some("When".into()),
            position: Some(0),
            ..GroupChange::named("schedule")
        }],
        fields: [("owner".to_owned(), Some("schedule".to_owned()))].into(),
    });
    let text = draw(&s, 42, 40);
    assert!(at(&text, "╭─ When") < at(&text, "╭─ Sizing"), "{text}");
    assert!(!text.contains("Schedule"), "{text}");
    assert!(
        at(&text, "Owner") > at(&text, "╭─ When"),
        "moved into the card:\n{text}"
    );
}

#[test]
fn the_phone_layout_stacks_cards_and_keeps_tabs() {
    let mut s = grouped().with_full(true);
    let text = draw(&s, 50, 44);
    assert!(text.contains("[Ticket] Checks Agents Review"), "{text}");
    let (a, b) = (at(&text, "╭─ Sizing"), at(&text, "╭─ Schedule"));
    assert!(
        a < at(&text, "╰") && at(&text, "Points") < b,
        "stacked, one above the other:\n{text}"
    );
    for line in text.lines().filter(|l| l.contains("╭─ S")) {
        assert_eq!(line.width(), 50, "{line:?}");
    }
    for _ in 0..3 {
        next_tab(&mut s);
    }
    let text = draw(&s, 50, 44);
    assert!(
        text.contains("Agents [Review]") && text.contains("╭─ Gates"),
        "{text}"
    );
}

#[test]
fn with_tab_takes_an_exact_group_name() {
    let s = grouped().with_tab(Tab::Group("review".into()));
    assert_eq!(s.tab(), Some(Tab::Group("review".into())));
    let s = grouped().with_tab(Tab::Group("REVIEW".into()));
    assert_eq!(
        s.tab(),
        Some(Tab::Ticket),
        "only typed input is loose: tab_named"
    );
    let s = grouped().with_tab(Tab::Group("nope".into()));
    assert_eq!(s.tab(), Some(Tab::Ticket));
}

#[test]
fn a_bar_wider_than_the_pane_wraps_so_every_tab_reads_whole() {
    let mut s = sidebar_on(&refactor_pane());
    for tab in [None, Some(Tab::Checks), Some(Tab::Group("review".into()))] {
        if let Some(t) = tab {
            s = s.with_tab(t);
        }
        let text = draw(&s, 42, 30);
        let rows: Vec<&str> = text.lines().skip(1).take(2).collect();
        let both = rows.join(" ");
        for label in ["Ticket", "Checks", "Plan", "Links", "Agents", "Review"] {
            assert!(both.contains(label), "{label} in {rows:?}");
        }
        assert!(!both.contains('…') && !both.contains('‹'), "{rows:?}");
        for r in &rows {
            assert!(r.width() <= 42, "{r}");
        }
    }
    let text = draw(&s, 42, 30);
    assert!(text.contains("[Review]"), "{text}");
    // Wide enough, it stays one row.
    let text = draw(&s, 60, 30);
    assert!(
        text.contains("Ticket Checks Plan Links Agents [Review]"),
        "{text}"
    );
}

#[test]
fn the_footer_drops_whole_hints_from_the_least_needed_at_42_columns() {
    let s = sidebar_on(&refactor_pane()).with_tab(Tab::Checks);
    let text = draw(&s, 42, 30);
    let footer = text.lines().nth(28).expect("footer");
    assert!(footer.contains("gt gT tab"), "{footer}");
    assert!(footer.contains("c hide"), "{footer}");
    assert!(!footer.contains('…'), "no hint is cut: {footer}");
    assert!(!footer.contains("refresh"), "refresh goes first: {footer}");
    let wide = draw(&s, 60, 30);
    let footer = wide.lines().nth(28).expect("footer");
    assert!(footer.contains("r refresh"), "{footer}");
}

/// A sidebar over a ticket given as JSON.
fn over(json: &str) -> Sidebar {
    let id = tde_core::TicketId::new("DEMO-7").expect("id");
    let src = tde_core::ticket::SourceConfig::new("notes", "x");
    let t = tde_core::ticket::Ticket::from_source(json, &id, &src).expect("ticket");
    let mut s = Sidebar::new(graph(), FAKE_NOW);
    s.show(Some(&refactor_pane()), &Fixed(t), &|_| Vec::new());
    s
}

const SHADOWED: &str = r#"{"id":"DEMO-7",
  "groups":[{"name":"a","kind":"tab","label":"b","position":0},{"name":"b","kind":"tab","position":1}],
  "fields":[{"name":"x","type":"string","position":1,"label":"First","value":"from-a","group":"a"},
            {"name":"y","type":"string","position":2,"label":"Second","value":"from-b","group":"b"}]}"#;

#[test]
fn navigation_resolves_tabs_by_exact_name_so_a_label_never_shadows_another_tab() {
    let mut s = over(SHADOWED);
    assert_eq!(
        s.tabs(),
        [
            Tab::Ticket,
            Tab::Agents,
            Tab::Group("a".into()),
            Tab::Group("b".into())
        ]
    );
    next_tab(&mut s);
    next_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Group("a".into())));
    assert!(draw(&s, 42, 20).contains("from-a"));
    next_tab(&mut s);
    assert_eq!(s.tab(), Some(Tab::Group("b".into())), "not back on a");
    assert!(draw(&s, 42, 20).contains("from-b"));
    // `with_tab` is exact too: `b` is the group named b, not the one labelled b.
    let s = over(SHADOWED).with_tab(Tab::Group("b".into()));
    assert_eq!(s.tab(), Some(Tab::Group("b".into())));
    let s = over(SHADOWED).with_tab(Tab::Group("B".into()));
    assert_eq!(s.tab(), Some(Tab::Ticket), "no such name: the first tab");
}

#[test]
fn a_card_label_wider_than_the_pane_is_cut_never_the_corner() {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    for label in [
        "Deployment and release coordination for every region",
        "デプロイとリリースの調整をすべてのリージョンで行う",
        "Short",
    ] {
        for w in [38, 46, 12, 8, 7, 6] {
            let rows = crate::context_view::card_for_tests(label, &look, w);
            for r in &rows {
                let line: String = r.iter().map(|s| s.content.as_ref()).collect();
                assert_eq!(line.width(), w, "w={w} {label}: {line}");
            }
            let top: String = rows[0].iter().map(|s| s.content.as_ref()).collect();
            assert!(top.starts_with('╭') && top.ends_with('╮'), "corner: {top}");
            assert_eq!(
                top.contains('…'),
                label.width() > w.saturating_sub(6) && w > 6,
                "w={w} {label}: {top}"
            );
        }
    }
    // Through the sidebar, in both layouts.
    let s = over(
        r#"{"id":"DEMO-7","groups":[{"name":"c","label":"Deployment and release coordination for every region"}],
            "fields":[{"name":"x","type":"int","position":1,"label":"X","value":1,"group":"c"}]}"#,
    );
    for w in [42, 50] {
        let text = draw(&s, w, 24);
        let top = text.lines().find(|l| l.starts_with("│ ╭─ ")).expect("card");
        assert!(top.ends_with("╮ │") && top.contains('…'), "{top}");
        assert_eq!(top.width(), usize::from(w), "{top}");
    }
}

#[test]
fn a_card_has_no_label_where_there_is_no_room_for_one() {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    for w in 0..8 {
        let rows = crate::context_view::card_for_tests("Label", &look, w);
        let top: String = rows[0].iter().map(|s| s.content.as_ref()).collect();
        assert!(top.width() <= w.max(2), "w={w}: {top}");
        if (2..6).contains(&w) {
            assert!(
                top.starts_with('╭') && top.ends_with('╮') && !top.contains('…'),
                "{top}"
            );
        }
    }
}

/// [`sidebar_on`] the refactor pane, with that pane changed by `f` first.
fn sidebar_with_pane(f: impl Fn(&mut tde_core::Item)) -> Sidebar {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    items
        .iter_mut()
        .filter(|i| i.id == refactor_pane())
        .for_each(f);
    let g = Graph::build(items)
        .expect("graph")
        .view(ProfileFilter::only(Profile::Personal));
    let work = FakeWork::new(&g);
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(&refactor_pane()), &work, &todos);
    s
}

fn set_pane(i: &mut tde_core::Item, new_title: Option<&str>, new_cwd: Option<&str>) {
    if let Detail::Pane { title, cwd, .. } = &mut i.detail {
        if let Some(t) = new_title {
            *title = Some(t.to_owned());
        }
        if let Some(c) = new_cwd {
            *cwd = Some(c.to_owned());
        }
    }
}

#[test]
fn an_agent_shows_its_pane_title_above_where_it_runs() {
    let s =
        sidebar_with_pane(|i| set_pane(i, Some("Fix the flag parser"), None)).with_tab(Tab::Agents);
    assert_eq!(s.agents()[0].title.as_deref(), Some("Fix the flag parser"));
    let text = draw(&s, 42, 20);
    let title = at(&text, "  Fix the flag parser");
    let place = at(&text, "host-b · ");
    assert!(title < place, "{text}");
}

/// Story tde-agent-session-name: the Agents tab names an agent by the name the
/// user gave its session, after its icon; a pane title that repeats it is left out.
#[test]
fn an_agent_shows_its_sessions_name_after_its_icon() {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    let runs: Vec<ItemId> = items
        .iter()
        .filter(|i| i.id == refactor_pane())
        .flat_map(|i| i.links.iter().filter(|l| l.kind == LinkKind::Runs))
        .map(|l| l.to.clone())
        .collect();
    assert!(!runs.is_empty(), "the refactor pane runs an agent");
    for i in items.iter_mut() {
        if runs.contains(&i.id)
            && let Detail::Agent { name, .. } = &mut i.detail
        {
            *name = Some("routes sweep".to_owned());
        }
        if i.id == refactor_pane() {
            set_pane(i, Some("routes sweep"), None);
        }
    }
    let g = Graph::build(items)
        .expect("graph")
        .view(ProfileFilter::only(Profile::Personal));
    let work = FakeWork::new(&g);
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(&refactor_pane()), &work, &todos);
    let s = s.with_tab(Tab::Agents);
    assert_eq!(s.agents()[0].name.as_deref(), Some("routes sweep"));
    let text = draw(&s, 42, 20);
    assert_eq!(text.matches("routes sweep").count(), 1, "{text}");
    assert!(at(&text, "routes sweep") < at(&text, "host-b · "), "{text}");
}

#[test]
fn an_agent_in_a_removed_worktree_has_no_state_and_says_so() {
    let gone = |i: &mut tde_core::Item| {
        set_pane(i, None, Some("/path/to/src/api-refactor (deleted)"));
    };
    let s = sidebar_with_pane(gone).with_tab(Tab::Agents);
    let a = &s.agents()[0];
    assert!(a.gone && a.state.is_none(), "{a:?}");
    let text = draw(&s, 42, 20);
    let line = text
        .lines()
        .find(|l| l.contains("worktree gone"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(!line.contains("blocked") && !line.contains('?'), "{line}");
    // The ticket's summary counts it, with no state glyph.
    let s = sidebar_with_pane(gone).with_tab(Tab::Ticket);
    let text = draw(&s, 42, 24);
    assert!(!text.contains("? 1"), "a gone agent is not blocked: {text}");
}

#[test]
fn the_empty_state_of_a_pane_in_a_removed_worktree_says_to_close_it() {
    let g = graph();
    let mut items: Vec<tde_core::Item> = g.items().cloned().collect();
    items
        .iter_mut()
        .filter(|i| i.id == refactor_pane())
        .for_each(|i| set_pane(i, None, Some("/path/to/src/api-refactor (deleted)")));
    let mut s = Sidebar::new(Graph::build(items).expect("graph"), FAKE_NOW);
    s.show(Some(&refactor_pane()), &NoWork, &todos);
    let out = draw(&s, 42, 16);
    assert!(out.contains("Worktree gone"), "{out}");
    assert!(out.contains("close it"), "{out}");
    assert!(!out.contains(":link"), "no way to start work here: {out}");
}

#[test]
fn a_session_whose_every_pane_is_gone_is_gone_and_a_live_one_is_not() {
    let g = Graph::build(Fake::sample().snapshot().expect("snapshot"))
        .expect("graph")
        .view(ProfileFilter::only(Profile::Personal));
    let old = resolve_target(&g, "old-flags").expect("the sample's gone session");
    let mut s = Sidebar::new(g.clone(), FAKE_NOW);
    s.show(Some(&old), &NoWork, &todos);
    assert!(s.place().gone);
    assert!(draw(&s, 42, 16).contains("Worktree gone"));
    let mut s = Sidebar::new(g, FAKE_NOW);
    s.show(Some(&infra()), &NoWork, &todos);
    assert!(!s.place().gone);
}

#[test]
fn a_title_that_repeats_the_work_items_is_left_out_and_a_gone_row_keeps_its_age() {
    // The mockup's ticket is "Move v1 handlers to v2 routes".
    let s = sidebar_with_pane(|i| set_pane(i, Some("move v1 handlers to v2 routes"), None))
        .with_tab(Tab::Agents);
    let text = draw(&s, 42, 20);
    assert_eq!(
        text.matches("andlers to v2 routes").count(),
        1,
        "only the heading: {text}"
    );
    let s = sidebar_with_pane(|i| set_pane(i, None, Some("/path/to/src/api-refactor (deleted)")))
        .with_tab(Tab::Agents);
    let text = draw(&s, 42, 20);
    assert!(text.contains("worktree gone 2m"), "{text}");
}

#[test]
fn a_held_key_shows_what_follows_and_esc_or_c_c_let_go_of_it() {
    let mut s = sidebar_on(&refactor_pane()).with_tab(Tab::Links);
    s.key(Key::Char('g'));
    assert_eq!(s.held(), Some('g'));
    let out = draw(&s, 42, 30);
    assert!(out.contains("g…") && out.contains("gg top"), "{out}");
    // Esc lets go, quietly: no hint, no close, the tab stays.
    s.key(Key::Esc);
    assert_eq!(s.held(), None);
    assert!(s.flash().is_none() && !s.closed());
    assert_eq!(s.tab(), Some(Tab::Links));
    // A key that starts nothing says what could follow, as a hint, not a problem.
    s.key(Key::Char('g'));
    s.key(Key::Char('z'));
    assert_eq!(s.flash(), Some("gt gT tab · {n}gt tab n · gg top"));
    assert!(s.status().is_none());
    assert!(draw(&s, 42, 30).contains("gt gT tab"));
    s.key(Key::Char('j'));
    assert!(s.flash().is_none(), "the next key clears it");
    // A count shows as it is typed, and with `g` what can follow.
    s.key(Key::Char('3'));
    assert!(draw(&s, 42, 30).contains("3…"));
    s.key(Key::Char('g'));
    assert!(draw(&s, 42, 30).contains("3g…"));
    s.key(Key::Esc);
    assert_eq!(s.count(), None);
    // C-c still quits with a key held.
    s.key(Key::Char('g'));
    s.key(Key::Ctrl('c'));
    assert!(s.closed());
}

#[test]
fn colon_opens_the_command_line_and_link_goes_to_the_loop() {
    let mut s = sidebar_on(&refactor_pane());
    assert!(draw(&s, 60, 24).contains(": command"), "the footer hint");
    s.key(Key::Char(':'));
    assert!(s.cmd_line().is_some());
    typed(&mut s, "link API-150");
    let screen = draw(&s, 42, 24);
    assert!(screen.contains(":link API-150"), "{screen}");
    s.key(Key::Enter);
    assert!(s.cmd_line().is_none(), "Enter closes the line");
    let line = s.take_command().expect("for the loop to run");
    assert_eq!(line.verb.name, "link");
    assert_eq!(line.words, ["API-150"]);
    assert!(s.take_command().is_none(), "taken once");
    s.said(Ok("~/src/api: linked to API-150".to_owned()));
    assert!(draw(&s, 42, 24).contains("linked to API-150"));
    s.key(Key::Char('j'));
    assert!(
        !draw(&s, 42, 24).contains("linked to API-150"),
        "until the next key"
    );
}

#[test]
fn the_command_line_offers_only_the_sidebars_verbs() {
    let mut s = sidebar_on(&refactor_pane());
    s.key(Key::Char(':'));
    typed(&mut s, "send x");
    s.key(Key::Enter);
    assert!(s.take_command().is_none());
    assert!(
        s.cmd_problem().is_some_and(|p| p.contains("send")),
        "{:?}",
        s.cmd_problem()
    );
    // Esc cancels, and keys are the sidebar's again.
    s.key(Key::Char(':'));
    typed(&mut s, "unl");
    s.key(Key::Esc);
    assert!(
        s.cmd_line().is_none() && !s.closed(),
        "Esc closes the line only"
    );
    s.key(Key::Char(':'));
    typed(&mut s, "q");
    s.key(Key::Enter);
    assert!(s.closed(), ":q closes the sidebar");
}

/// The branch's own MR and stack (from git-spice, gh stack and the forge) show in
/// Links: alone, with no work item, as the only tab; beside a work item's links,
/// without repeating the change the work item already links.
#[test]
fn the_branchs_mr_and_stack_show_in_links_with_or_without_a_work_item() {
    use tde_core::{RefGroup, Reference};
    let branch = |mr: &str| {
        vec![
            Reference::new(RefGroup::Code, format!("MR {mr} draft"))
                .ok(true)
                .detail("pipeline"),
            Reference::new(RefGroup::Code, "stack 2/3"),
        ]
    };
    // No work item: Links alone, the branch's rows under CODE, no title.
    let mut e = sidebar_on(&infra());
    e.set_branch(branch("!91"));
    assert_eq!(e.tabs(), [Tab::Links]);
    let out = draw(&e, 42, 12);
    assert!(out.contains("CODE"), "{out}");
    assert!(out.contains("MR !91 draft"), "{out}");
    assert!(out.contains("✓ pipeline"), "{out}");
    assert!(out.contains("stack 2/3"), "{out}");
    e.set_branch(Vec::new());
    assert!(
        e.tabs().is_empty(),
        "no branch links: the empty state again"
    );

    // A work item that links an MR and a stack (the sample does): the branch's
    // same MR and its stack are not repeated; another MR is its own row.
    let mut s = sidebar_on(&refactor_pane());
    let own = s.links();
    let mr = own
        .iter()
        .find_map(|l| {
            let mut w = l.label.split_whitespace();
            (w.next() == Some("MR"))
                .then(|| w.next().map(str::to_owned))
                .flatten()
        })
        .expect("the sample links an MR");
    assert!(own.iter().any(|l| l.label.starts_with("stack ")));
    s.set_branch(branch(&mr));
    assert_eq!(s.links(), own, "nothing repeated");
    s.set_branch(branch("!9999"));
    let with = s.links();
    assert_eq!(with.len(), own.len() + 1, "{with:?}");
    assert_eq!(
        with.last().map(|l| l.label.as_str()),
        Some("MR !9999 draft")
    );
}

#[test]
fn run_goes_to_the_loop_which_names_the_pane_shown() {
    let mut s = sidebar_on(&refactor_pane());
    s.key(Key::Char(':'));
    typed(&mut s, "run lazygit");
    s.key(Key::Enter);
    let line = s.take_command().expect("for the loop to run");
    assert_eq!(line.verb.name, "run");
    assert_eq!(line.words, ["lazygit"]);
}

#[test]
fn a_sidebar_key_of_yours_runs_the_action_on_the_pane_shown() {
    let mut s =
        sidebar_on(&refactor_pane()).with_action_keys(vec![(Key::Char('j'), "lazygit".to_owned())]);
    s.key(Key::Char('j'));
    let line = s.take_command().expect("for the loop to run");
    assert_eq!(line.verb.name, "run");
    assert_eq!(line.words, ["lazygit"]);
    assert_eq!(s.scroll(), 0, "j is the action's now, not a scroll");
    // A bind: on the sidebar's own key is refused without override, when the
    // config loads.
    let err = tde_core::Config::parse(
        "actions:\n  - name: lazygit\n    run: lazygit\n    bind: [{key: r, scope: context}]\n",
        std::path::Path::new("/path/to/config.yaml"),
    )
    .expect_err("r fetches the ticket")
    .to_string();
    assert!(
        err.contains("the sidebar's fetch the ticket again"),
        "{err}"
    );
}

/// The sidebar's dispatch table and tde-core's copy, which the config is checked
/// against when it loads, hold the same keys.
#[test]
fn the_sidebar_s_own_keys_are_the_ones_tde_core_checks_binds_against() {
    use tde_core::custom_actions::binds::defaults::CONTEXT;
    let core: Vec<Key> = CONTEXT
        .iter()
        .map(
            |(spec, _)| match tde_core::keys::parse_keys(spec).as_deref() {
                Ok([k]) => *k,
                other => panic!("{spec}: {other:?}"),
            },
        )
        .collect();
    for k in crate::keys::every_key() {
        assert_eq!(
            own_key(k).is_some(),
            core.contains(&k),
            "{k}: the sidebar and tde-core disagree"
        );
    }
}

/// `keys.context: {r: none}` unbinds the sidebar's own `r`.
#[test]
fn a_key_keys_context_unbinds_does_nothing() {
    let mut s = sidebar_on(&refactor_pane()).with_unbound_keys(vec![Key::Char('r')]);
    s.key(Key::Char('r'));
    assert!(!s.take_refresh(), "r is unbound");
    let mut s = sidebar_on(&refactor_pane());
    s.key(Key::Char('r'));
    assert!(s.take_refresh());
}

fn agent(program: &str, name: Option<&str>) -> AgentRow {
    AgentRow {
        program: program.to_owned(),
        state: Some(tde_core::State::Working),
        changed_at: None,
        place: String::new(),
        title: None,
        name: name.map(str::to_owned),
        gone: false,
    }
}

fn row_texts(agents: &[AgentRow], w: usize) -> Vec<String> {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    crate::context_view::agent_rows(agents, FAKE_NOW, &look, w)
        .iter()
        .map(|r| r.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect()
}

/// A program is spelled out while every row still fits, padded so the names after it
/// stay in one column; when one row would overflow, all go back to the two-letter slot.
#[test]
fn agents_are_spelled_while_every_row_fits_and_abbreviated_when_one_overflows() {
    let fit = row_texts(
        &[agent("claude", Some("fix")), agent("pi", Some("docs"))],
        30,
    );
    assert!(fit[0].contains("claude fix"), "{fit:?}");
    assert!(fit[1].contains("pi     docs"), "{fit:?}");
    let col = |s: &str, n: &str| s.find(n).expect("the name");
    assert_eq!(col(&fit[0], "fix"), col(&fit[1], "docs"), "{fit:?}");
    // The second row is too long spelled; the first, which would fit, goes short too.
    let tight = row_texts(
        &[
            agent("claude", Some("fix")),
            agent("opencode", Some("review-the-api")),
        ],
        30,
    );
    assert!(tight[0].contains("cl fix"), "{tight:?}");
    assert!(tight[1].contains("op review-the-api"), "{tight:?}");
    assert!(
        !tight
            .iter()
            .any(|r| r.contains("claude") || r.contains("opencode"))
    );
}

/// The open tab in the sidebar is in the accent, bold and underlined; the next one is not.
#[test]
fn the_open_sidebar_tab_is_the_accent_bold_and_underlined() {
    use ratatui::style::{Color as TuiColor, Modifier};
    let s = grouped();
    let theme = Theme {
        accent: tde_core::Color::Indexed(201),
        ..Theme::default()
    };
    let area = Rect::new(0, 0, 42, 30);
    let mut buf = Buffer::empty(area);
    render_context(&s, &Look::new(theme, IconSet::Unicode), area, &mut buf);
    let row = |y: u16| {
        (0..42)
            .map(|x| buf[(x, y)].symbol().to_owned())
            .collect::<String>()
    };
    let y = (0..30)
        .find(|&y| row(y).contains("[Ticket]"))
        .expect("the tab row");
    let col = |needle: &str| u16::try_from(row(y).find(needle).expect("a tab")).expect("a column");
    let on = &buf[(col("[Ticket]") + 1, y)];
    assert_eq!(on.fg, TuiColor::Indexed(201));
    assert!(on.modifier.contains(Modifier::BOLD | Modifier::UNDERLINED));
    assert!(
        !buf[(col("Checks"), y)]
            .modifier
            .contains(Modifier::UNDERLINED)
    );
}

/// The sidebar's `NOR` is the focus border's colour, as the portal's NORMAL is.
#[test]
fn the_sidebars_normal_badge_is_the_focus_borders_colour() {
    use ratatui::style::Color as TuiColor;
    let theme = Theme {
        accent: tde_core::Color::Indexed(201),
        border_focus: tde_core::Color::Indexed(33),
        ..Theme::default()
    };
    let s = sidebar_on(&refactor_pane());
    let area = Rect::new(0, 0, 50, 20);
    let mut buf = Buffer::empty(area);
    render_context(&s, &Look::new(theme, IconSet::Unicode), area, &mut buf);
    assert_eq!(
        crate::view::badge_fg(&buf, "NOR"),
        Some(TuiColor::Indexed(33))
    );
}
