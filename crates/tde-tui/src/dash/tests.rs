use std::collections::{BTreeMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tde_adapters::fake::{FAKE_NOW, FakeWork};
use tde_adapters::{Adapter, Fake};
use tde_core::{
    Check, CheckSource, IconSet, NoWork, Plan, Profile, ProfileFilter, Theme, WorkItem,
};
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::dash_view::render_dash;
use crate::view::Look;
use std::time::Duration;

fn sample() -> NavData {
    let items = Fake::sample().snapshot().expect("snapshot");
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

fn model_of(data: &NavData, quota: Option<Quota>) -> DashModel {
    DashModel::build(
        data,
        &Lenses::default(),
        "work-item",
        &FakeWork::new(&data.graph),
        quota,
    )
}

fn dash_of(data: &NavData) -> Dash {
    let mut d = Dash::new(Lenses::default(), "work-item", FAKE_NOW);
    let quota = Some(Quota {
        percent: 62,
        resets_in: Some(4 * 3600 + 12 * 60),
    });
    d.set_data(data, &FakeWork::new(&data.graph), quota, FAKE_NOW);
    d
}

fn draw(d: &mut Dash, w: u16, h: u16) -> String {
    draw_in(d, IconSet::Unicode, w, h)
}

fn draw_in(d: &mut Dash, icons: IconSet, w: u16, h: u16) -> String {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    let look = Look::new(Theme::default(), icons);
    render_dash(d, &look, area, &mut buf);
    (0..h)
        .map(|y| {
            // A wide character's second cell is part of it, not a column of its own.
            let mut row = String::new();
            let mut x = 0;
            while x < w {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                x += u16::try_from(sym.width().max(1)).unwrap_or(1);
            }
            row.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn names(m: &DashModel) -> Vec<&str> {
    m.cards.iter().map(|c| c.name.as_str()).collect()
}

fn card<'a>(m: &'a DashModel, name: &str) -> &'a DashCard {
    m.cards
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no card {name}: {:?}", names(m)))
}

#[test]
fn cards_sort_by_the_worst_of_their_own_state_and_their_agents() {
    let m = model_of(&sample(), None);
    assert_eq!(
        names(&m),
        [
            "api v2 routes",
            "api: iOS build",
            "api: docs sync",
            "cli: UI parity",
            "invoice rounding",
            "api: gateway tests",
            "api rate limits",
        ]
    );
    // cli's own state is working; its pi agent is silent. Silent is working tde
    // cannot see, so the card is working, below the done one above it.
    let cli = card(&m, "cli: UI parity");
    assert_eq!(cli.attention, Attention::Working);
    assert_eq!(cli.agents.len(), 2);
    let pi = cli.agents.iter().find(|a| a.program == "pi").expect("pi");
    assert_eq!(
        pi.attention,
        Attention::Silent,
        "the agent itself is silent"
    );
    // The refactor agent is blocked: the story needs you through it.
    let api = card(&m, "api v2 routes");
    assert_eq!(api.attention, Attention::NeedsYou);
    assert_eq!(api.agents[0].host.as_str(), "host-b");
    assert!(!api.agents[0].local);
}

#[test]
fn the_status_machine_reaches_a_card_through_its_agents() {
    let mut data = sample();
    // The docs agent went silent: the store says silent, whatever it reported. The
    // agent is silent; its card keeps the story's own state, done and not seen, which
    // outranks a silent agent.
    data.attention.insert(
        ItemId::on_host(EntityKind::Agent, &HostId::new("host-a"), "%3"),
        Attention::Silent,
    );
    let m = model_of(&data, None);
    let docs = card(&m, "api: docs sync");
    assert_eq!(docs.agents[0].attention, Attention::Silent);
    assert_eq!(docs.attention, Attention::DoneUnseen);
    // An agent on a host still loading is the cache: its card goes by its own state.
    let gateway = card(&m, "api: gateway tests");
    assert_eq!(gateway.agents[0].attention, Attention::Cached);
    assert_eq!(gateway.attention, Attention::Working);
}

#[test]
fn counts_are_per_level_over_the_reporters_not_the_cards() {
    let m = model_of(&sample(), None);
    // Every agent at its level, wherever it is: three wait on you, though only one
    // card does.
    assert_eq!(m.counts.get(Attention::NeedsYou), 3);
    assert_eq!(card(&m, "api v2 routes").attention, Attention::NeedsYou);
    // The work item in error reports it itself; it has no agent.
    assert_eq!(m.counts.get(Attention::Error), 1);
    assert_eq!(m.counts.get(Attention::Silent), 1);
    assert_eq!(m.counts.get(Attention::DoneUnseen), 1);
    assert_eq!(m.counts.get(Attention::Working), 2);
    // A work item reports only an error; an idle one is a card, not a count.
    assert_eq!(m.counts.get(Attention::Idle), 0);
}

#[test]
fn the_summary_need_you_and_error_equal_the_decision_column() {
    let m = model_of(&sample(), None);
    for a in [Attention::NeedsYou, Attention::Error] {
        assert_eq!(m.counts.get(a), m.decision_counts.get(a), "{a:?}");
    }
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 180, 48);
    let summary = text.lines().nth(2).unwrap_or_default();
    assert!(
        summary.contains("? 3 need you") && summary.contains("✗ 1 error"),
        "{text}"
    );
    let row = |title: &str| {
        text.lines()
            .find(|l| l.contains(title))
            .and_then(|l| l.rsplit('│').nth(1))
            .map(str::trim)
            .and_then(|l| l.rsplit(' ').next())
            .map(str::to_owned)
    };
    assert_eq!(row("NEEDS YOU").as_deref(), Some("3"), "{text}");
    assert_eq!(row("ERRORS").as_deref(), Some("1"), "{text}");
}

#[test]
fn a_card_with_no_plan_tasks_has_no_progress_and_no_next_step() {
    let m = model_of(&sample(), None);
    let ready = card(&m, "api rate limits");
    assert_eq!(ready.progress, None);
    assert_eq!(ready.next, None);
    assert!(ready.agents.is_empty() && ready.sessions.is_empty());
    assert_eq!(ready.meta, ["story", "ready", "size S"]);
    // With tasks: the first that is not done, active or open, and done/total.
    let api = card(&m, "api v2 routes");
    assert_eq!(api.progress, Some((3, 5)));
    assert_eq!(api.next.as_deref(), Some("update the docs site"));
    let cli = card(&m, "cli: UI parity");
    assert_eq!(cli.next.as_deref(), Some("check on the pi review pane"));
    // All done: progress, and still no step made up.
    let docs = card(&m, "api: docs sync");
    assert_eq!(docs.progress, Some((2, 2)));
    assert_eq!(docs.next, None);
}

#[test]
fn a_source_with_no_work_items_still_gives_a_card_per_row() {
    let data = sample();
    let m = DashModel::build(&data, &Lenses::default(), "work-item", &NoWork, None);
    assert_eq!(m.cards.len(), 7);
    let api = card(&m, "api v2 routes");
    assert_eq!(api.meta, ["vault"], "the source's name, nothing invented");
    assert_eq!((api.next.as_ref(), api.progress), (None, None));
}

#[test]
fn no_quota_hides_the_quota_segment() {
    let data = sample();
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let mut d = Dash::new(Lenses::default(), "work-item", FAKE_NOW);
    d.set_data(&data, &FakeWork::new(&data.graph), None, FAKE_NOW);
    let text: String = crate::dash_view::summary(&d, &look, 400)
        .iter()
        .map(|s| s.content.to_string())
        .collect();
    assert!(!text.contains("quota"), "{text}");
    assert!(text.contains("hosts"), "{text}");
    let with = dash_of(&data);
    let text: String = crate::dash_view::summary(&with, &look, 400)
        .iter()
        .map(|s| s.content.to_string())
        .collect();
    assert!(text.contains("quota") && text.contains("62%"), "{text}");
    assert!(text.contains("↻4h12m"), "{text}");
}

#[test]
fn hosts_are_one_dot_each_the_local_one_first() {
    let m = model_of(&sample(), None);
    let got: Vec<_> = m
        .hosts
        .iter()
        .map(|h| (h.host.as_str(), h.status))
        .collect();
    assert_eq!(
        got,
        [
            ("host-a", HostStatus::Local),
            ("host-b", HostStatus::Up),
            ("host-c", HostStatus::Loading),
            ("host-d", HostStatus::Down),
        ]
    );
}

#[test]
fn decisions_are_what_waits_on_you_then_errors() {
    let m = model_of(&sample(), None);
    let ids: Vec<&str> = m.decisions.iter().map(|d| d.id.as_str()).collect();
    // Blocked agents, most recent first, then the failed build.
    assert_eq!(
        ids,
        [
            "agent:host-b:1",
            "agent:host-a:%10",
            "agent:host-a:%14",
            "work_item:host-a:vault/Roadmap/Stories/api-ios-build",
        ]
    );
    assert_eq!(m.decision_counts.get(Attention::NeedsYou), 3);
    assert_eq!(m.decision_counts.get(Attention::Error), 1);
}

/// Story tde-agent-session-name: a decision card names an agent as the nav does:
/// its session's name, else its program.
#[test]
fn a_decision_names_its_agent_by_its_sessions_name() {
    let data = sample_with(|i| {
        if i.id.as_str() == "agent:host-a:%10"
            && let tde_core::Detail::Agent { name, .. } = &mut i.detail
        {
            *name = Some("routing review".to_owned());
        }
    });
    let m = model_of(&data, None);
    let who = |id: &str| {
        m.decisions
            .iter()
            .find(|d| d.id.as_str() == id)
            .map(|d| d.who.clone())
    };
    assert_eq!(who("agent:host-a:%10").as_deref(), Some("routing review"));
    assert_eq!(who("agent:host-a:%14").as_deref(), Some("claude"));
}

#[test]
fn the_width_rule_switches_at_180_and_120() {
    assert_eq!(columns(180), Columns::Cards(3));
    assert_eq!(columns(179), Columns::Cards(2));
    assert_eq!(columns(120), Columns::Cards(2));
    assert_eq!(columns(119), Columns::List);
    assert_eq!(columns(50), Columns::List);
}

#[test]
fn keys_move_by_card_and_by_row_and_switch_tabs() {
    let mut d = dash_of(&sample());
    d.set_across(3);
    assert_eq!(d.focused(), Some(0));
    d.key(Key::Char('l'));
    assert_eq!(d.focused(), Some(1));
    d.key(Key::Char('j'));
    assert_eq!(d.focused(), Some(4), "a row down is three cards on");
    d.key(Key::Down);
    assert_eq!(d.focused(), Some(6), "the last card, not past it");
    d.key(Key::Char('k'));
    assert_eq!(d.focused(), Some(3));
    d.key(Key::Left);
    assert_eq!(d.focused(), Some(2));
    // In the list, h and l do nothing and j is the next card.
    d.set_layout(1, true, false);
    d.key(Key::Char('l'));
    assert_eq!(d.focused(), Some(2));
    d.key(Key::Char('j'));
    assert_eq!(d.focused(), Some(3));
    // `gt` and `gT` switch the tab; `]t` and `[t` do not.
    d.key(Key::Char(']'));
    d.key(Key::Char('t'));
    assert_eq!(d.tab(), DashTab::Overview);
    d.key(Key::Char('g'));
    d.key(Key::Char('t'));
    assert_eq!(d.tab(), DashTab::Review);
    for k in ['g', 'T', 'g', 'T'] {
        d.key(Key::Char(k));
    }
    assert_eq!(d.tab(), DashTab::Metrics, "wraps round");
    d.key(Key::Char('g'));
    d.key(Key::Char('t'));
    assert_eq!(d.tab(), DashTab::Overview);
    d.key(Key::Char('g'));
    d.key(Key::Char('T'));
    assert_eq!(d.tab(), DashTab::Metrics);
    assert_eq!(d.key(Key::Char('q')), DashOutcome::Quit);
    assert_eq!(d.key(Key::Esc), DashOutcome::Quit);
}

#[test]
fn enter_opens_the_most_urgent_agents_pane_or_says_there_is_no_session() {
    let mut d = dash_of(&sample());
    match d.key(Key::Enter) {
        DashOutcome::Open(t) => assert_eq!(t.id.as_str(), "pane:host-b:1"),
        other => panic!("{other:?}"),
    }
    let last = d.model().cards.len() - 1;
    d.set_across(1);
    for _ in 0..last {
        d.key(Key::Char('j'));
    }
    assert_eq!(d.key(Key::Enter), DashOutcome::Continue);
    assert_eq!(d.status(), Some("api rate limits: no session yet"));
}

#[test]
fn a_new_snapshot_keeps_the_focused_card() {
    let data = sample();
    let mut d = dash_of(&data);
    d.set_across(1);
    d.key(Key::Char('j'));
    let focused = d.model().cards[1].id.clone();
    d.set_data(&data, &FakeWork::new(&data.graph), None, FAKE_NOW + 60);
    assert_eq!(d.focused().map(|i| &d.model().cards[i].id), Some(&focused));
}

fn assert_fits(text: &str, w: usize) {
    for (y, row) in text.lines().enumerate() {
        assert!(row.width() <= w, "row {y} is {} wide:\n{text}", row.width());
    }
}

#[test]
fn three_cards_across_at_180_with_the_decision_column() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 180, 48);
    assert_fits(&text, 180);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].contains("lens work-item · sorted by attention"),
        "{text}"
    );
    assert!(lines[1].contains("[Overview]  Review  Dispatch"), "{text}");
    assert!(lines[2].contains("? 3 need you"), "{text}");
    assert!(lines[2].contains("updated now"), "{text}");
    let first = lines[4];
    assert!(
        first.contains("api v2 routes") && first.contains("? needs you"),
        "{text}"
    );
    assert!(
        first.contains("api: iOS build") && first.contains("api: docs sync"),
        "{text}"
    );
    assert!(first.contains("NEEDS A DECISION"), "{text}");
    assert!(
        lines[5].starts_with("│▌story · in-progress · size M"),
        "{text}"
    );
    assert!(lines[6].contains("? λ claude host-b"), "{text}");
    assert!(lines[7].contains("next: update the docs site"), "{text}");
    assert!(lines[8].contains("2m  ████░░░░ 3/5 │"), "{text}");
    // Only the focused card has the marker.
    assert_eq!(text.matches('▌').count(), 4, "{text}");
    // No review source yet: the column has no REVIEW section.
    assert!(
        text.contains("NEEDS YOU") && text.contains("ERRORS") && !text.contains("REVIEW"),
        "{text}"
    );
    assert!(
        lines[47].contains(
            "⏎ open  hjkl move  Tab decisions  ]a [a next/prev needs you  gt gT tab  v list  / filter  ? help  q quit"
        ),
        "{text}"
    );
}

#[test]
fn two_cards_across_at_120() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 120, 40);
    assert_fits(&text, 120);
    let first = text.lines().nth(4).unwrap_or_default();
    assert!(
        first.contains("api v2 routes") && first.contains("api: iOS build"),
        "{text}"
    );
    assert!(!first.contains("cli: UI parity"), "{text}");
    assert!(first.contains("NEEDS A DECISION"), "{text}");
}

#[test]
fn the_list_at_50_columns() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 50, 40);
    assert_fits(&text, 50);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("╭─ tde · dashboard ─"), "{text}");
    assert!(lines[1].contains("[Overview] Review Dispatch"), "{text}");
    assert!(lines[2].contains("? 3 need you"), "{text}");
    // What needs a decision comes first, then the cards, each under its heading.
    assert!(lines[3].starts_with("│ NEEDS A DECISION"), "{text}");
    assert!(lines[4].starts_with("│ ? λ claude host-b"), "{text}");
    let card = lines
        .iter()
        .position(|l| l.starts_with("│▌? api v2 routes"))
        .unwrap_or_else(|| panic!("no card:\n{text}"));
    assert!(card > 4, "{text}");
    assert!(
        lines[card].contains("claude · host-b") && lines[card].ends_with("2m │"),
        "{text}"
    );
    assert!(
        // Premise changed (tde-rollup-needs-input-only): a card that needs nothing
        // wears no state glyph; an idle one with no session says only that.
        text.contains("  api rate limits") && text.contains("no session"),
        "{text}"
    );
    assert!(lines[card - 1].starts_with("│▌WORK ITEMS"), "{text}");
    // No decision column: the heading is not a frame.
    assert!(!text.contains("─ NEEDS A DECISION"), "{text}");
    assert!(lines[38].contains("⏎ open  jk move"), "{text}");
    assert!(lines[39].starts_with('╰'), "{text}");
}

#[test]
fn the_empty_state_matches_surf_empty() {
    let mut data = sample();
    let items = data
        .graph
        .clone()
        .into_items()
        .into_iter()
        .filter(|i| i.kind() != EntityKind::WorkItem);
    data.graph = Graph::build(items).expect("graph");
    let mut d = dash_of(&data);
    for (w, h) in [(50_u16, 20_u16), (180, 30)] {
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        assert!(text.contains("No work items yet"), "{text}");
        assert!(
            text.contains("5 agents are running outside any work item."),
            "{text}"
        );
        assert!(!text.contains("⏎ open"), "no card to open:\n{text}");
        assert!(text.contains("gt") && text.contains(" tab"), "{text}");
        // The descriptions start in one column.
        let at = |k: &str, what: &str| {
            let l = text.lines().find(|l| l.contains(k)).unwrap_or_default();
            assert!(l.contains(what), "{what} cut at {w}:\n{text}");
            l.find(what)
        };
        let portal = at("tde portal", "open the portal");
        assert!(portal.is_some(), "{text}");
        assert_eq!(
            portal,
            at("tde new --story", "start from a story"),
            "{text}"
        );
        // `?` is the third hint, in the same column.
        let q = at("where work items come from", "where work items come from");
        assert_eq!(portal, q, "{text}");
        let line = text
            .lines()
            .find(|l| l.contains("where work items come from"))
            .unwrap_or_default();
        assert!(line.contains('?'), "{text}");
    }
    // At 50 the list's frame has a column of air before its right edge.
    let text = draw(&mut d, 50, 20);
    for l in text.lines().filter(|l| l.starts_with('│')) {
        let inner: Vec<char> = l.chars().collect();
        assert_eq!(inner.last(), Some(&'│'), "{l}");
        assert_eq!(
            inner.get(inner.len() - 2),
            Some(&' '),
            "touches the edge: {l}"
        );
    }
}

#[test]
fn the_empty_state_says_nothing_is_running_only_when_nothing_is() {
    let without = |kinds: &[EntityKind]| {
        let mut data = sample();
        let all = data.graph.clone().into_items();
        let gone: HashSet<ItemId> = all
            .iter()
            .filter(|i| kinds.contains(&i.kind()))
            .map(|i| i.id.clone())
            .collect();
        // What is left keeps no link to what was taken out.
        let items = all
            .into_iter()
            .filter(|i| !gone.contains(&i.id))
            .map(|mut i| {
                i.links.retain(|l| !gone.contains(&l.to));
                i
            });
        data.graph = Graph::build(items).expect("graph");
        data
    };
    // No work item and no agent: nothing runs, and the summary says 0.
    let mut d = dash_of(&without(&[EntityKind::WorkItem, EntityKind::Agent]));
    for (w, h) in [(50_u16, 20_u16), (180, 30)] {
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        assert!(text.contains("No work items yet"), "{text}");
        assert!(text.contains("   Nothing is running."), "{text}");
        assert!(!text.contains("outside any work item"), "{text}");
        assert!(text.contains("? 0"), "{text}");
    }
    // Agents but no work item: the count is the summary's working and need you.
    let mut d = dash_of(&without(&[EntityKind::WorkItem]));
    let m = d.model();
    let n = m.counts.get(Attention::Working) + m.counts.get(Attention::NeedsYou);
    assert_eq!(n, 5);
    for (w, h) in [(50_u16, 20_u16), (180, 30)] {
        let text = draw(&mut d, w, h);
        assert!(
            text.contains(&format!("{n} agents are running outside any work item.")),
            "{text}"
        );
        assert!(!text.contains("Nothing is running"), "{text}");
    }
}

#[test]
fn another_tab_names_the_story_that_adds_it() {
    let mut d = dash_of(&sample()).with_tab(DashTab::Dispatch);
    let text = draw(&mut d, 120, 30);
    assert!(text.contains("[Dispatch]"), "{text}");
    assert!(
        text.contains("Dispatch is not built yet: story tde-dashboard-dispatch adds it."),
        "{text}"
    );
    assert!(!text.contains("api v2 routes"), "{text}");
}

#[test]
fn wide_and_odd_names_are_cut_by_width_never_by_bytes() {
    let mut data = sample();
    let wide = "日本語\u{a0}の\u{a0}作業項目の名前はとても長いのでカードに入りきらない";
    let id = ItemId::new("work_item:host-a:vault/Roadmap/Stories/api-rate-limits");
    let items = data.graph.clone().into_items().into_iter().map(|mut i| {
        if i.id == id {
            i.name = wide.to_owned();
        }
        i
    });
    data.graph = Graph::build(items).expect("graph");
    let mut d = dash_of(&data);
    for (w, h) in [(180_u16, 48_u16), (120, 40), (80, 40), (50, 40)] {
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        assert!(text.contains("日本語\u{a0}の"), "{w}:\n{text}");
    }
}

#[test]
fn a_profile_view_keeps_the_other_profiles_work_items_out() {
    let mut data = sample();
    data.graph = data.graph.view(ProfileFilter::only(Profile::Personal));
    let m = model_of(&data, None);
    assert!(!names(&m).contains(&"invoice rounding"), "{:?}", names(&m));
}

#[test]
fn a_work_item_found_through_its_session_must_be_this_one() {
    struct Other;
    impl WorkItemSource for Other {
        fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
            Some(WorkItem {
                item: Some(ItemId::new("work_item:elsewhere")),
                title: "someone else's".into(),
                meta: vec!["wrong".into()],
                plans: vec![Plan {
                    name: "p".into(),
                    kind: "plan".into(),
                    tasks: vec![Check::new("not this", CheckSource::Plan)],
                }],
                ..WorkItem::default()
            })
        }
    }
    let data = sample();
    let m = DashModel::build(&data, &Lenses::default(), "work-item", &Other, None);
    let cli = card(&m, "cli: UI parity");
    assert_eq!(cli.meta, ["vault"]);
    assert_eq!(cli.next, None);
}

/// The row of the decision column's bottom corner, the last `╯` at the right edge.
fn decision_bottom(text: &str) -> Option<usize> {
    text.lines()
        .collect::<Vec<_>>()
        .iter()
        .rposition(|l| l.trim_end().ends_with('╯'))
}

#[test]
fn the_decision_column_is_as_tall_as_the_card_grid_wherever_the_focus_is() {
    // Tall: every row fits, three rows of cards, so the column is 3 cards high.
    let mut d = dash_of(&sample());
    let rest = decision_bottom(&draw(&mut d, 180, 48));
    assert_eq!(rest, Some(4 + 3 * crate::dash_view::CARD_HEIGHT - 1));
    for k in ['l', 'j', 'j', 'l'] {
        d.key(Key::Char(k));
        assert_eq!(decision_bottom(&draw(&mut d, 180, 48)), rest, "after {k}");
    }
    // Short: two rows fit, and moving down scrolls the grid, not the column.
    let mut d = dash_of(&sample());
    let short = decision_bottom(&draw(&mut d, 120, 22));
    assert_eq!(short, Some(4 + 2 * crate::dash_view::CARD_HEIGHT - 1));
    for _ in 0..3 {
        d.key(Key::Char('j'));
        assert_eq!(decision_bottom(&draw(&mut d, 120, 22)), short);
    }
    assert_eq!(crate::dash_view::decision_height(0, 3, 40), 7);
    assert_eq!(crate::dash_view::decision_height(7, 3, 5), 5);
    assert_eq!(crate::dash_view::decision_height(7, 3, 10), 7);
}

/// A Nerd Font glyph: the private use areas Nerd Fonts put them in.
fn nerd(c: char) -> bool {
    matches!(u32::from(c), 0xe000..=0xf8ff | 0xf0000..=0x10_ffff)
}

#[test]
fn the_dash_follows_the_configured_icon_set() {
    // The plain set: `?` needs you and `λ` an agent, as the mockup draws them, and no
    // Nerd glyph anywhere, at every width.
    for (w, h) in [(180, 48), (120, 40), (80, 30), (50, 30)] {
        let mut d = dash_of(&sample());
        let text = draw(&mut d, w, h);
        assert!(!text.chars().any(nerd), "a Nerd glyph at {w}:\n{text}");
        assert!(text.contains("? 3"), "{text}");
    }
    let mut d = dash_of(&sample());
    assert!(draw(&mut d, 180, 48).contains("? λ claude host-b"));
    // Nerd: the configured set's own glyphs, through the same lookup.
    let mut d = dash_of(&sample());
    let text = draw_in(&mut d, IconSet::Nerd, 180, 48);
    let want = format!(
        "{} {} claude host-b",
        IconSet::Nerd.state(State::Blocked),
        IconSet::Nerd.agent()
    );
    assert!(text.contains(&want), "{text}");
    // ASCII stays ASCII.
    let mut d = dash_of(&sample());
    let ascii = draw_in(&mut d, IconSet::Ascii, 180, 48);
    assert!(ascii.contains("? A claude host-b"), "{ascii}");
}

/// The sample with `edit` applied to its items first.
fn sample_with(edit: impl Fn(&mut tde_core::Item)) -> NavData {
    let mut items = Fake::sample().snapshot().expect("snapshot");
    for i in &mut items {
        edit(i);
    }
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

/// The agent blocked on `approval: Bash: rm -rf dist/`.
fn approver() -> ItemId {
    ItemId::new("agent:host-b:1")
}

/// Set an agent's status message.
fn say(id: &'static str, message: &'static str) -> impl Fn(&mut tde_core::Item) {
    move |i| {
        if i.id.as_str() == id
            && let Detail::Agent { message: m, .. } = &mut i.detail
        {
            *m = Some(message.to_owned());
        }
    }
}

/// The approver's prompt as its pane shows it: yes, always, no.
fn choices() -> Vec<crate::card::Choice> {
    crate::card::parse_choices(&[
        "Do you want to proceed?".to_owned(),
        "❯ 1. Yes".to_owned(),
        "  2. Yes, and don't ask again for this command".to_owned(),
        "  3. No, and tell Claude what to do differently".to_owned(),
    ])
}

/// The column's lines: what is right of the cards, without its frame.
fn column(text: &str, from: usize) -> Vec<String> {
    text.lines()
        .map(|l| {
            let c: String = l.chars().skip(from).collect();
            c.trim_matches(|ch| ch == '│' || ch == ' ').to_owned()
        })
        .collect()
}

#[test]
fn the_column_lists_needs_you_then_errors_with_each_ask_and_its_choices() {
    let data = sample();
    let mut d = dash_of(&data);
    d.set_choices(&approver(), choices());
    let text = draw(&mut d, 180, 48);
    assert_fits(&text, 180);
    let col = column(&text, 3 * 45);
    let at = |needle: &str| {
        col.iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no {needle}:\n{text}"))
    };
    assert!(at("NEEDS YOU") < at("host-b · api-ref"));
    assert!(at("host-b · api-ref") < at("· web") && at("· web") < at("site-deploy"));
    assert!(at("site-deploy") < at("ERRORS") && at("ERRORS") < at("api: iOS build"));
    // The ask: who, where, the kind and the message; then the choices as digits.
    let head = &col[at("host-b · api-ref")];
    assert!(
        head.contains("λ claude host-b · api-ref") && head.contains("approval 2m"),
        "{head}"
    );
    let head = at("host-b · api-ref");
    assert_eq!(col[head + 1], "Allow Bash: rm -rf dist/");
    // The line is wrapped as if the widest armed label were on it: `3 No` goes
    // under, armed or not, so arming moves nothing.
    assert_eq!(col[head + 2], "1 Yes   2 Always (2×)");
    assert_eq!(col[head + 3], "3 No");
    assert!(col[at("· web")].contains("clarify"), "{text}");
    // No review source yet: no REVIEW section, and never a made-up 0.
    assert!(!text.contains("REVIEW"), "{text}");
    // At 120, the same order in a narrower column.
    let text = draw(&mut d, 120, 48);
    assert_fits(&text, 120);
    let col = column(&text, 2 * 40);
    let pos = |n: &str| col.iter().position(|l| l.contains(n));
    assert!(pos("NEEDS YOU") < pos("ERRORS"), "{text}");
    assert!(pos("1 Yes") < pos("ERRORS"), "{text}");
}

#[test]
fn entries_that_do_not_fit_are_more_never_cut_off() {
    let mut d = dash_of(&sample());
    for (w, h, from) in [(180, 18, 3 * 45), (120, 18, 2 * 40)] {
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        let col = column(&text, from);
        let more = col
            .iter()
            .find(|l| l.starts_with('+') && l.ends_with("more"))
            .unwrap_or_else(|| panic!("no +N more at {w}:\n{text}"));
        // Every entry shown has its whole ask: a head is always followed by its
        // question.
        for (i, l) in col.iter().enumerate() {
            if l.contains("approval") || l.contains("clarify") {
                let q = col.get(i + 1).map_or("", String::as_str);
                assert!(
                    q.starts_with("Allow") || q.starts_with("Which"),
                    "cut entry at {w}:\n{text}"
                );
            }
        }
        // The errors keep their heading, and what is left out is counted.
        assert!(col.iter().any(|l| l.contains("ERRORS")), "{text}");
        let shown = col
            .iter()
            .filter(|l| l.contains(" · ") && l.contains('λ'))
            .count();
        let n: usize = more
            .trim_start_matches('+')
            .trim_end_matches(" more")
            .parse()
            .expect("a count");
        assert_eq!(shown + n, 3, "{text}");
    }
}

#[test]
fn a_long_message_with_odd_characters_is_cut_by_width() {
    let long = "approval: Bash: printf '\u{a0}日本語\u{a0}' && ./scripts/deploy.sh --env staging --tag v2.4.1 --migrate";
    let data = sample_with(say("agent:host-b:1", long));
    let mut d = dash_of(&data);
    for (w, from) in [(180, 3 * 45), (120, 2 * 40), (80, 0)] {
        let text = draw(&mut d, w, 48);
        assert_fits(&text, usize::from(w));
        let q = column(&text, from)
            .into_iter()
            .find(|l| l.starts_with("Allow Bash: printf"))
            .unwrap_or_else(|| panic!("no question at {w}:\n{text}"));
        assert!(q.ends_with('…'), "{q}");
        assert!(q.contains('日'), "{q}");
    }
}

#[test]
fn a_digit_answers_the_focused_entry_and_a_lasting_choice_takes_two() {
    let mut d = dash_of(&sample());
    d.set_choices(&approver(), choices());
    // A digit on a card answers nothing.
    assert_eq!(d.key(Key::Char('1')), DashOutcome::Continue);
    assert!(
        d.status().is_some_and(|s| s.contains("Tab")),
        "{:?}",
        d.status()
    );
    d.key(Key::Tab);
    assert_eq!(d.side(), Side::Decisions);
    match d.key(Key::Char('1')) {
        DashOutcome::Send(s) => {
            assert_eq!(s.key, '1');
            assert_eq!(s.target.id.as_str(), "pane:host-b:1");
            assert_eq!(s.guard.agent, approver());
            assert_eq!(
                s.guard.message.as_deref(),
                Some("approval: Bash: rm -rf dist/")
            );
            assert_eq!(s.what, "claude in api-refactor: yes");
            d.checked(&s, Ok(()));
        }
        other => panic!("{other:?}"),
    }
    let text = draw(&mut d, 180, 48);
    assert!(text.contains("✓ sent yes"), "{text}");
    // A choice that lasts: armed first, the second press sends.
    let mut d = dash_of(&sample());
    d.set_choices(&approver(), choices());
    d.key(Key::Tab);
    assert_eq!(d.key(Key::Char('2')), DashOutcome::Continue);
    let text = draw(&mut d, 180, 48);
    assert!(text.contains("2 Always · press again"), "{text}");
    assert!(text.contains("same digit send"), "{text}");
    assert_eq!(d.key(Key::Char('2')), DashOutcome::Continue, "too soon");
    std::thread::sleep(crate::card::REPEAT + Duration::from_millis(50));
    assert!(matches!(d.key(Key::Char('2')), DashOutcome::Send(s) if s.key == '2'));
    // Esc drops an armed choice and sends nothing.
    let mut d = dash_of(&sample());
    d.set_choices(&approver(), choices());
    d.key(Key::Tab);
    d.key(Key::Char('2'));
    assert_eq!(d.key(Key::Esc), DashOutcome::Continue);
    assert_eq!(d.status(), Some("cancelled: nothing sent"));
}

#[test]
fn sudo_and_auth_entries_say_answer_in_the_pane_and_take_no_digit() {
    for message in ["sudo: password for deploy", "auth: log in to the registry"] {
        let data = sample_with(say("agent:host-b:1", message));
        let mut d = dash_of(&data);
        d.key(Key::Tab);
        assert_eq!(d.picked_entry().map(|e| e.id.clone()), Some(approver()));
        assert!(d.wants_choices().iter().all(|(a, _)| a != &approver()));
        for k in ['1', '2'] {
            assert_eq!(d.key(Key::Char(k)), DashOutcome::Continue, "{message}");
            assert!(d.status().is_some_and(|s| s.contains("in the pane")));
        }
        let text = draw(&mut d, 180, 48);
        assert!(text.contains("answer in the pane"), "{text}");
        assert!(!text.contains("1 Yes"), "{text}");
    }
}

#[test]
fn a_question_with_no_menu_takes_no_digit() {
    let mut d = dash_of(&sample());
    let web = ItemId::new("agent:host-a:%10");
    d.set_choices(&web, Vec::new());
    d.key(Key::Tab);
    d.key(Key::Char('j'));
    assert_eq!(d.picked_entry().map(|e| e.id.clone()), Some(web));
    assert_eq!(d.key(Key::Char('1')), DashOutcome::Continue);
    assert!(d.status().is_some_and(|s| s.contains("in the pane")));
}

#[test]
fn enter_on_an_entry_jumps_to_its_pane() {
    let mut d = dash_of(&sample());
    d.key(Key::Tab);
    match d.key(Key::Enter) {
        DashOutcome::Open(t) => assert_eq!(t.id.as_str(), "pane:host-b:1"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bracket_a_steps_through_the_entries_and_wraps() {
    let mut d = dash_of(&sample());
    let ids: Vec<ItemId> = d.model().decisions.iter().map(|e| e.id.clone()).collect();
    assert_eq!(ids.len(), 4);
    let picked = |d: &Dash| d.picked_entry().map(|e| e.id.clone());
    d.key(Key::Char(']'));
    assert_eq!(d.pending(), [Key::Char(']')]);
    assert!(draw(&mut d, 180, 48).contains("]a next needs you"));
    d.key(Key::Char('a'));
    assert_eq!(picked(&d).as_ref(), Some(&ids[0]));
    assert_eq!(d.tab(), DashTab::Overview, "no tab switch");
    for want in [1, 2, 3, 0] {
        d.key(Key::Char(']'));
        d.key(Key::Char('a'));
        assert_eq!(picked(&d).as_ref(), Some(&ids[want]), "wraps round");
    }
    d.key(Key::Char('['));
    d.key(Key::Char('a'));
    assert_eq!(picked(&d).as_ref(), Some(&ids[3]), "and back");
    // From another tab, ]a comes back to the Overview.
    let mut d = dash_of(&sample()).with_tab(DashTab::Metrics);
    d.key(Key::Char('['));
    d.key(Key::Char('a'));
    assert_eq!(d.tab(), DashTab::Overview);
    assert_eq!(picked(&d).as_ref(), Some(&ids[3]));
}

#[test]
fn a_bracket_alone_does_nothing_and_an_unbound_key_after_it_is_dropped() {
    let mut d = dash_of(&sample());
    // `]` waits for its next key, with no clock: the footer says so.
    d.key(Key::Char(']'));
    assert_eq!(d.pending(), [Key::Char(']')]);
    assert_eq!(d.tab(), DashTab::Overview);
    let text = draw(&mut d, 180, 48);
    let foot = text.lines().last().unwrap_or_default();
    assert!(foot.contains("] …"), "{foot}");
    assert!(foot.contains("]a next needs you"), "{foot}");
    assert!(!foot.contains("]t"), "no tab key under ]: {foot}");
    // A key it does not bind is dropped: no tab change, and the key does nothing.
    assert_eq!(d.key(Key::Char('q')), DashOutcome::Continue);
    assert_eq!(d.tab(), DashTab::Overview);
    assert!(d.pending().is_empty());
    d.key(Key::Char('['));
    d.key(Key::Char('j'));
    assert_eq!(d.focused(), Some(0), "j after [ did not move");
    assert_eq!(d.tab(), DashTab::Overview);
    // Esc drops it too, without quitting.
    d.key(Key::Char(']'));
    assert_eq!(d.key(Key::Esc), DashOutcome::Continue);
    assert_eq!(d.tab(), DashTab::Overview);
    // C-c still closes from the middle of a chord.
    d.key(Key::Char('g'));
    assert_eq!(d.key(Key::Ctrl('c')), DashOutcome::Quit);
}

#[test]
fn focus_moves_between_the_cards_and_the_column() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 180, 48);
    assert!(text.contains("Tab decisions"), "{text}");
    // `l` from the row's last card goes into the column, `h` comes back.
    d.key(Key::Char('l'));
    d.key(Key::Char('l'));
    assert_eq!(d.side(), Side::Cards);
    d.key(Key::Char('l'));
    assert_eq!(d.side(), Side::Decisions);
    let text = draw(&mut d, 180, 48);
    let col = column(&text, 3 * 45);
    assert!(
        col.iter().any(|l| l.starts_with("▌? λ claude host-b")),
        "{text}"
    );
    // The cards lose their mark while the column has focus.
    assert!(!text.lines().any(|l| l.starts_with("│▌")), "{text}");
    d.key(Key::Char('j'));
    assert_eq!(d.picked(), Some(1));
    d.key(Key::Char('h'));
    assert_eq!(d.side(), Side::Cards);
    assert_eq!(d.focused(), Some(2), "back on the card it left");
    d.key(Key::Tab);
    assert_eq!(d.side(), Side::Decisions);
    assert_eq!(d.picked(), Some(1), "the entry it left");
    d.key(Key::BackTab);
    assert_eq!(d.side(), Side::Cards);
}

#[test]
fn below_120_the_entries_come_first_and_j_walks_into_the_cards() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 80, 40);
    assert_fits(&text, 80);
    let line = |n: &str| {
        text.lines()
            .position(|l| l.contains(n))
            .unwrap_or_else(|| panic!("no {n}:\n{text}"))
    };
    assert!(line("api-refactor") < line("api: iOS build"));
    assert!(line("· web") < line("? api v2 routes"), "{text}");
    assert_eq!(d.view(), DashView::List);
    // k from the first card goes up to the last entry; j from it comes back.
    d.key(Key::Char('k'));
    assert_eq!(d.side(), Side::Decisions);
    assert_eq!(d.picked(), Some(3));
    d.key(Key::Char('j'));
    assert_eq!(d.side(), Side::Cards);
    assert_eq!(d.focused(), Some(0));
}

#[test]
fn v_cycles_cards_list_and_grid_and_below_120_list_and_grid() {
    let mut d = dash_of(&sample());
    let mut seen = Vec::new();
    for _ in 0..4 {
        let text = draw(&mut d, 180, 48);
        assert_fits(&text, 180);
        seen.push(d.view());
        d.key(Key::Char('v'));
    }
    assert_eq!(
        seen,
        [
            DashView::Cards,
            DashView::List,
            DashView::Grid,
            DashView::Cards
        ]
    );
    // The grid: one line per card, several across, beside nothing: the entries are
    // above it.
    d.key(Key::Char('v'));
    let text = draw(&mut d, 180, 48);
    assert_eq!(d.view(), DashView::Grid);
    let row = text
        .lines()
        .find(|l| l.contains("api v2 routes"))
        .unwrap_or_default();
    assert!(
        row.contains("api: iOS build") && row.contains("cli: UI parity"),
        "{text}"
    );
    assert!(!text.contains("─ NEEDS A DECISION"), "{text}");
    // Below 120: the list and the grid only.
    let mut d = dash_of(&sample());
    let mut seen = Vec::new();
    for _ in 0..3 {
        draw(&mut d, 100, 40);
        seen.push(d.view());
        d.key(Key::Char('v'));
    }
    assert_eq!(seen, [DashView::List, DashView::Grid, DashView::List]);
}

#[test]
fn the_phone_puts_what_needs_you_first_fits_50_columns_and_a_tap_answers() {
    let mut d = dash_of(&sample()).with_full(true);
    d.set_choices(&approver(), choices());
    let text = draw(&mut d, 50, 40);
    assert_fits(&text, 50);
    assert!(text.starts_with("╭─ tde "), "{text}");
    let line = |n: &str| {
        text.lines()
            .position(|l| l.contains(n))
            .unwrap_or_else(|| panic!("no {n}:\n{text}"))
    };
    assert!(
        line("api-refactor") < line("api v2 routes"),
        "needs you first"
    );
    assert!(text.contains("tap"), "{text}");
    // Two lines a card.
    assert!(
        text.lines()
            .nth(line("api v2 routes") + 1)
            .is_some_and(|l| l.contains("claude"))
    );
    // The choices are buttons; a tap arms, a second tap sends.
    let y = line(" 1 Yes ");
    let x = text
        .lines()
        .nth(y)
        .and_then(|l| l.chars().position(|c| c == '1'));
    let (x, y) = (
        u16::try_from(x.expect("x")).expect("x"),
        u16::try_from(y).expect("y"),
    );
    assert_eq!(d.click(x, y), DashOutcome::Continue);
    assert_eq!(d.side(), Side::Decisions);
    let text = draw(&mut d, 50, 40);
    assert!(text.contains("1 Yes · press again"), "{text}");
    assert_fits(&text, 50);
    std::thread::sleep(crate::card::REPEAT + Duration::from_millis(50));
    assert!(matches!(d.click(x, y), DashOutcome::Send(s) if s.key == '1'));
    // A tap on a tab shows it.
    let text = draw(&mut d, 50, 40);
    let y = 1;
    let x = text
        .lines()
        .nth(1)
        .and_then(|l| l.find("Review"))
        .expect("Review");
    let x = text
        .lines()
        .nth(1)
        .map(|l| l[..x].chars().count())
        .expect("x");
    d.click(u16::try_from(x).expect("x"), y);
    assert_eq!(d.tab(), DashTab::Review);
}

#[test]
fn a_tap_on_a_card_focuses_it_and_a_second_opens_it() {
    let mut d = dash_of(&sample());
    draw(&mut d, 180, 48);
    // The second card's title row.
    let (x, y) = (50, 5);
    assert_eq!(d.click(x, y), DashOutcome::Continue);
    assert_eq!(d.focused(), Some(1));
    // `api: iOS build` has a session and no agent: the second tap opens the session.
    let c = &d.model().cards[1];
    assert_eq!(c.name, "api: iOS build");
    assert!(c.agents.is_empty());
    let (session, _) = c.sessions.first().cloned().expect("a session");
    match d.click(x, y) {
        DashOutcome::Open(t) => assert_eq!(t.id, session),
        other => panic!("{other:?}"),
    }
    // A card with nothing to open says so on the second tap.
    let last = d.model().cards.len() - 1;
    let mut d = dash_of(&sample());
    d.set_layout(1, true, false);
    for _ in 0..last {
        d.key(Key::Char('j'));
    }
    let text = draw(&mut d, 80, 60);
    let y = text
        .lines()
        .position(|l| l.contains("api rate limits"))
        .expect("the card's row");
    let y = u16::try_from(y).expect("y");
    assert_eq!(d.click(10, y), DashOutcome::Continue, "focused already");
    assert_eq!(d.status(), Some("api rate limits: no session yet"));
}

#[test]
fn a_digit_right_after_a_send_is_not_an_answer() {
    let mut d = dash_of(&sample());
    d.set_choices(&approver(), choices());
    d.key(Key::Tab);
    let DashOutcome::Send(s) = d.key(Key::Char('1')) else {
        panic!("no send");
    };
    d.checked(&s, Ok(()));
    // The choices come back at once (a fast screen read), and a digit follows.
    d.set_choices(&approver(), choices());
    assert_eq!(d.key(Key::Char('1')), DashOutcome::Continue);
    assert_eq!(
        d.status(),
        Some("a key right after a send: not taken as an answer")
    );
    // Past the quiet spell, the send forgot the choices: the digit needs a fresh
    // read of the screen, not the one from before the answer.
    std::thread::sleep(Duration::from_millis(600));
    let mut fresh = dash_of(&sample());
    fresh.set_choices(&approver(), choices());
    fresh.key(Key::Tab);
    let DashOutcome::Send(s) = fresh.key(Key::Char('1')) else {
        panic!("no send");
    };
    fresh.checked(&s, Ok(()));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(fresh.key(Key::Char('1')), DashOutcome::Continue);
    assert_eq!(
        fresh.status(),
        Some("answer in the pane: its choices are not read")
    );
    assert!(
        fresh.wants_choices().iter().any(|(a, _)| a == &approver()),
        "the screen is read again"
    );
    fresh.set_choices(&approver(), choices());
    assert!(matches!(fresh.key(Key::Char('1')), DashOutcome::Send(_)));
}

/// The `N` of a `+N more · jk scroll` line under the cards, if there is one.
fn cards_more(text: &str) -> Option<usize> {
    text.lines().find_map(|l| {
        let at = l.find("more · jk scroll")?;
        let head = l[..at].trim_end();
        head.rsplit('+').next()?.trim().parse().ok()
    })
}

#[test]
fn cards_that_do_not_fit_below_the_entries_are_more_and_scroll_with_focus() {
    let names: Vec<String> = model_of(&sample(), None)
        .cards
        .iter()
        .map(|c| c.name.clone())
        .collect();
    for (full, w, h) in [(false, 80_u16, 24_u16), (true, 50, 40), (false, 80, 60)] {
        let mut d = dash_of(&sample()).with_full(full);
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        let missing: Vec<&String> = names
            .iter()
            .filter(|n| !text.contains(n.as_str()))
            .collect();
        match cards_more(&text) {
            None => assert!(missing.is_empty(), "{missing:?} dropped silently:\n{text}"),
            Some(n) => assert!(n >= missing.len() && n > 0, "{n} vs {missing:?}:\n{text}"),
        }
        // Focus on the last card scrolls it on screen.
        d.set_layout(1, true, false);
        for _ in 0..names.len() {
            d.key(Key::Char('j'));
        }
        let text = draw(&mut d, w, h);
        let last = names.last().expect("cards");
        assert!(
            text.contains(last.as_str()),
            "{last} not on screen:\n{text}"
        );
    }
    // Short enough to cut: the list says how many are left out.
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 80, 24);
    assert!(cards_more(&text).is_some(), "{text}");
    // The phone with both approvals' buttons read, as its shot has them.
    let mut d = dash_of(&sample()).with_full(true);
    d.set_choices(&approver(), choices());
    d.set_choices(&ItemId::new("agent:host-a:%14"), choices());
    let text = draw(&mut d, 50, 40);
    assert_fits(&text, 50);
    assert!(cards_more(&text).is_some(), "{text}");
}

/// The sample with every work item taken out.
fn no_work_items(keep_blocked: bool) -> NavData {
    let items: Vec<tde_core::Item> = Fake::sample()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .filter(|i| i.kind() != EntityKind::WorkItem)
        .map(|mut i| {
            if !keep_blocked && matches!(i.state, Some(State::Blocked | State::Error)) {
                i.state = Some(State::Working);
            }
            i
        })
        .collect();
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
        ..NavData::default()
    }
}

#[test]
fn the_empty_state_shows_what_needs_a_decision_above_it() {
    let data = no_work_items(true);
    for (full, w, h) in [(false, 180_u16, 48_u16), (false, 80, 40), (true, 50, 40)] {
        let mut d = dash_of(&data).with_full(full);
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        let at = |n: &str| {
            text.lines()
                .position(|l| l.contains(n))
                .unwrap_or_else(|| panic!("no {n} at {w}:\n{text}"))
        };
        assert!(at("NEEDS YOU") < at("No work items yet"), "{text}");
        assert!(at("api-ref") < at("No work items yet"), "{text}");
        assert!(text.contains("]a"), "{text}");
    }
    // `]a` lands on an entry that is on screen, and Tab gets there too.
    let mut d = dash_of(&data);
    draw(&mut d, 180, 48);
    d.key(Key::Char(']'));
    d.key(Key::Char('a'));
    assert_eq!(d.side(), Side::Decisions);
    assert!(draw(&mut d, 180, 48).contains("▌? λ claude host-b"));
    // Nothing to decide: no entries, and no `]a` to offer.
    let quiet = no_work_items(false);
    let mut d = dash_of(&quiet);
    assert!(d.model().decisions.is_empty());
    for w in [180_u16, 80] {
        let text = draw(&mut d, w, 40);
        assert!(text.contains("No work items yet"), "{text}");
        assert!(!text.contains("]a"), "{text}");
        assert!(!text.contains("NEEDS YOU"), "{text}");
    }
}

#[test]
fn arming_a_choice_keeps_the_entry_the_same_height() {
    // Wide labels, so the armed one is what would wrap.
    let wide = || {
        crate::card::parse_choices(&[
            "❯ 1. Yes".to_owned(),
            "  2. Yes, and don't ask again for this command".to_owned(),
            "  3. Yes, allow all edits during this session".to_owned(),
            "  4. No, and tell Claude what to do differently".to_owned(),
        ])
    };
    for w in [120_u16, 180, 80] {
        let mut d = dash_of(&sample());
        d.set_choices(&approver(), wide());
        d.key(Key::Tab);
        let before = draw(&mut d, w, 48);
        let errors = |t: &str| {
            t.lines()
                .position(|l| l.contains("ERRORS") || l.contains("in error"))
        };
        assert_eq!(d.key(Key::Char('2')), DashOutcome::Continue);
        let after = draw(&mut d, w, 48);
        assert!(after.contains("press again"), "{after}");
        assert_eq!(
            errors(&before),
            errors(&after),
            "at {w}:\n{before}\n{after}"
        );
        let rows = |t: &str| t.lines().filter(|l| l.contains("1 Yes")).count();
        assert_eq!(rows(&before), rows(&after), "at {w}");
    }
}

/// The dash drawn at 120 by 30 in `theme`, as a buffer.
fn buffer_in(d: &mut Dash, theme: Theme) -> Buffer {
    let area = Rect::new(0, 0, 120, 30);
    let mut buf = Buffer::empty(area);
    render_dash(d, &Look::new(theme, IconSet::Unicode), area, &mut buf);
    buf
}

/// Where the top-left corner of each frame on the row of the first cards is.
fn corners(buf: &Buffer) -> Vec<u16> {
    (0..buf.area.width)
        .filter(|&x| buf[(x, 4)].symbol() == "╭")
        .collect()
}

#[test]
fn the_focused_card_or_column_is_framed_in_border_focus() {
    use ratatui::style::{Color as TuiColor, Modifier};
    let theme = Theme::default();
    let focus = crate::view::tui_color(theme.border_focus);
    let muted = crate::view::tui_color(theme.text_muted);
    let mut d = dash_of(&sample());
    let buf = buffer_in(&mut d, theme.clone());
    let xs = corners(&buf);
    assert_eq!(xs.len(), 3, "two cards and the column");
    let (card, other, column) = (xs[0], xs[1], xs[2]);
    // The focused card: its frame and its title in border.focus, the title bold.
    assert_eq!(buf[(card, 4)].fg, focus);
    assert_eq!(buf[(card, 5)].fg, focus, "its side");
    assert_eq!(buf[(card + 3, 4)].fg, focus, "its title");
    assert!(buf[(card + 3, 4)].modifier.contains(Modifier::BOLD));
    // The others muted.
    assert_eq!(buf[(other, 4)].fg, muted);
    assert_eq!(buf[(column, 4)].fg, muted);
    // No bg.focus set: nothing is filled.
    assert_eq!(buf[(card + 2, 6)].bg, TuiColor::Reset);
    // Tab takes the focus to the column: it is framed, the cards are not.
    d.key(Key::Tab);
    assert_eq!(d.side(), Side::Decisions);
    let buf = buffer_in(&mut d, theme);
    assert_eq!(buf[(column, 4)].fg, focus);
    assert_eq!(buf[(column + 3, 4)].fg, focus, "NEEDS A DECISION");
    assert_eq!(buf[(card, 4)].fg, muted);
}

#[test]
fn bg_focus_fills_inside_the_focused_frame_only() {
    use ratatui::style::Color as TuiColor;
    let theme = Theme {
        bg_focus: tde_core::Color::Indexed(236),
        ..Theme::default()
    };
    let mut d = dash_of(&sample());
    let buf = buffer_in(&mut d, theme);
    let xs = corners(&buf);
    let (card, other) = (xs[0], xs[1]);
    let fill = TuiColor::Indexed(236);
    // Inside the focused card, on text and on its blank cells.
    assert_eq!(buf[(card + 3, 6)].bg, fill);
    assert_eq!(buf[(other - 2, 6)].bg, fill);
    // Never its edges, never another card.
    assert_eq!(buf[(card, 6)].bg, TuiColor::Reset);
    assert_eq!(buf[(card, 4)].bg, TuiColor::Reset);
    assert_eq!(buf[(other + 3, 6)].bg, TuiColor::Reset);
}

/// The dash drawn `w` by `h` in `theme`, as a buffer and its text.
fn drawn_in(d: &mut Dash, theme: Theme, w: u16, h: u16) -> (Buffer, Vec<String>) {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    render_dash(d, &Look::new(theme, IconSet::Unicode), area, &mut buf);
    let text = (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    (buf, text)
}

/// The row of the first line containing `needle`.
fn row_of(text: &[String], needle: &str) -> u16 {
    let y = text
        .iter()
        .position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} in\n{}", text.join("\n")));
    u16::try_from(y).unwrap_or(0)
}

/// Below 120 (the list at 80, the phone at 50) the sections share one frame, so
/// each heading says which has the focus: `▌` and border.focus, bold, on the
/// focused one's, muted on the other's. Tab swaps them and nothing moves.
#[test]
fn below_120_the_focused_sections_heading_is_marked_and_nothing_moves() {
    use ratatui::style::{Color as TuiColor, Modifier};
    let theme = Theme::default();
    let focus = crate::view::tui_color(theme.border_focus);
    let muted = crate::view::tui_color(theme.text_muted);
    for (full, w, h, decisions) in [
        (false, 80, 30, "NEEDS A DECISION"),
        (true, 50, 40, "NEEDS YOU"),
    ] {
        let mut d = dash_of(&sample()).with_full(full);
        let (buf, before) = drawn_in(&mut d, theme.clone(), w, h);
        let at = |text: &[String], n: &str| {
            let y = row_of(text, n);
            let x = text[usize::from(y)].chars().position(|c| n.starts_with(c));
            (u16::try_from(x.unwrap_or(0)).unwrap_or(0), y)
        };
        let heads = |buf: &Buffer, text: &[String]| {
            let (dx, dy) = at(text, decisions);
            let (cx, cy) = at(text, "WORK ITEMS");
            (
                (buf[(1, dy)].symbol().to_owned(), buf[(dx, dy)].fg),
                (buf[(1, cy)].symbol().to_owned(), buf[(cx, cy)].fg),
                buf[(cx, cy)].modifier.contains(Modifier::BOLD),
            )
        };
        assert_eq!(d.side(), Side::Cards, "{full}");
        let (dec, cards, bold) = heads(&buf, &before);
        assert_eq!(dec, (" ".to_owned(), muted), "{full}");
        assert_eq!(cards, ("▌".to_owned(), focus), "{full}");
        assert!(bold, "{full}");
        // No bg.focus: no fill anywhere.
        let y = row_of(&before, "WORK ITEMS");
        assert_eq!(buf[(5, y)].bg, TuiColor::Reset);
        d.key(Key::Tab);
        assert_eq!(d.side(), Side::Decisions, "{full}");
        let (buf, after) = drawn_in(&mut d, theme.clone(), w, h);
        let (dec, cards, _) = heads(&buf, &after);
        assert_eq!(dec, ("▌".to_owned(), focus), "{full}");
        assert_eq!(cards, (" ".to_owned(), muted), "{full}");
        // The same rows: the headings took lines that were blank.
        for n in [decisions, "WORK ITEMS", "api v2 routes", "api-refactor"] {
            assert_eq!(row_of(&before, n), row_of(&after, n), "{full}: {n}");
        }
        assert_eq!(before.len(), after.len());
    }
}

#[test]
fn below_120_bg_focus_fills_the_focused_section() {
    use ratatui::style::Color as TuiColor;
    let theme = Theme {
        bg_focus: tde_core::Color::Indexed(236),
        ..Theme::default()
    };
    let fill = TuiColor::Indexed(236);
    for (full, w, h) in [(false, 80, 30), (true, 50, 40)] {
        let mut d = dash_of(&sample()).with_full(full);
        let (buf, text) = drawn_in(&mut d, theme.clone(), w, h);
        let cards = row_of(&text, "WORK ITEMS");
        let entry = row_of(&text, "api-refactor");
        // The cards have the focus: their heading and rows are filled to the edge.
        assert_eq!(buf[(1, cards)].bg, fill, "{full}");
        assert_eq!(buf[(w - 2, cards + 1)].bg, fill, "{full}");
        assert_eq!(buf[(0, cards)].bg, TuiColor::Reset, "never the frame");
        assert_eq!(buf[(w - 2, entry)].bg, TuiColor::Reset, "{full}");
        d.key(Key::Tab);
        let (buf, _) = drawn_in(&mut d, theme.clone(), w, h);
        assert_eq!(buf[(w - 2, entry)].bg, fill, "{full}");
        assert_eq!(buf[(1, cards)].bg, TuiColor::Reset, "{full}");
    }
}

/// A card whose agents sit on a host still loading is a cache: the quiet glyph and
/// `cached`. A card with no session leaves its top border whole (no blank span).
#[test]
fn a_cached_card_says_cached_and_an_empty_one_leaves_its_border_whole() {
    let mut d = dash_of(&sample());
    let text = draw(&mut d, 180, 40);
    let gw = text
        .lines()
        .find(|l| l.contains("api: gateway tests"))
        .unwrap_or_else(|| panic!("no card:\n{text}"));
    let quiet = IconSet::Unicode.state(State::Quiet);
    assert!(gw.contains(&format!("{quiet} cached")), "{gw}");
    let none = text
        .lines()
        .find(|l| l.contains("api rate limits"))
        .unwrap_or_else(|| panic!("no card:\n{text}"));
    let after = none.split("api rate limits ").nth(1).expect("title");
    let border: String = after.chars().take_while(|c| *c != '╮').collect();
    assert!(
        !border.is_empty() && border.chars().all(|c| c == '─'),
        "the border is unbroken: {none}"
    );
}

#[test]
fn on_a_tint_the_focused_card_is_on_the_selected_fill() {
    use tde_core::{Background, ColorDepth};
    let theme = tde_core::Theme::tde(Background::Dark, ColorDepth::TrueColor);
    let fill = crate::view::tui_color(theme.bg_selected);
    let look = crate::view::Look::new(theme, tde_core::IconSet::Unicode);
    let m = model_of(&sample(), None);
    let c = card(&m, "api v2 routes");
    for focused in [true, false] {
        let lines = crate::dash_view::card(c, focused, FAKE_NOW, &look, 40);
        // The four body lines and the blank under them, inside the frame.
        for (i, l) in lines.iter().enumerate().skip(1).take(5) {
            let on = l.iter().any(|s| s.style.bg == Some(fill));
            assert_eq!(on, focused, "line {i}: {l:?}");
        }
    }
}

#[test]
fn on_a_tint_the_focused_list_and_phone_rows_are_on_the_selected_fill() {
    use tde_core::{Background, ColorDepth};
    let theme = tde_core::Theme::tde(Background::Dark, ColorDepth::TrueColor);
    let fill = crate::view::tui_color(theme.bg_selected);
    // 50 columns is the phone's list: two lines a card; 90 is the narrow list.
    for w in [50u16, 90] {
        let mut d = dash_of(&sample());
        let (buf, text) = drawn_in(&mut d, theme.clone(), w, 40);
        let y = text
            .iter()
            .position(|l| l.contains("api v2 routes"))
            .expect("row");
        assert!(
            (0..w).filter(|x| buf[(*x, y as u16)].bg == fill).count() >= usize::from(w) / 2,
            "{w}: {}",
            text.join("\n")
        );
        let other = text
            .iter()
            .position(|l| l.contains("api: docs sync"))
            .expect("row");
        assert!(
            (0..w).all(|x| buf[(x, other as u16)].bg != fill),
            "{w}: only the focused row"
        );
    }
}

#[test]
fn a_card_and_rows_that_need_you_are_on_the_wash() {
    use tde_core::{Background, ColorDepth};
    for bg in [Background::Dark, Background::Light] {
        let theme = tde_core::Theme::tde(bg, ColorDepth::TrueColor);
        let (wash, fill) = (
            crate::view::tui_color(theme.bg_attention),
            crate::view::tui_color(theme.bg_selected),
        );
        let look = crate::view::Look::new(theme.clone(), tde_core::IconSet::Unicode);
        let m = model_of(&sample(), None);
        // A card: its body lines and the blank under them are on the wash when it
        // needs you, never when it does not, and the selected fill replaces the wash
        // under the cursor.
        for (name, focused, want) in [
            ("api v2 routes", false, Some(wash)),
            ("api v2 routes", true, Some(fill)),
            ("api: docs sync", false, None),
        ] {
            let lines = crate::dash_view::card(card(&m, name), focused, FAKE_NOW, &look, 40);
            for (i, l) in lines.iter().enumerate().skip(1).take(5) {
                let on = want.is_some_and(|c| l.iter().any(|s| s.style.bg == Some(c)));
                assert_eq!(
                    on,
                    want.is_some(),
                    "{bg:?} {name} focused={focused} line {i}: {l:?}"
                );
                assert!(
                    want != Some(fill) || l.iter().all(|s| s.style.bg != Some(wash)),
                    "{bg:?} the fill replaces the wash: {l:?}"
                );
            }
        }
        // The narrow list: the focused row has the selected fill, the unfocused one in
        // error is on the wash, and the done one is on neither.
        for w in [50u16, 90] {
            let mut d = dash_of(&sample());
            let (buf, text) = drawn_in(&mut d, theme.clone(), w, 40);
            let count = |needle: &str, c| {
                let y = text.iter().position(|l| l.contains(needle)).expect(needle);
                (1..w - 1).filter(|x| buf[(*x, y as u16)].bg == c).count()
            };
            let half = usize::from(w) / 2;
            assert!(
                count("no agent", wash) >= half,
                "{bg:?} {w}: {}",
                text.join("\n")
            );
            // The decision entries are on the wash too: an approval, and an error.
            assert!(count("approval 2m", wash) >= half, "{bg:?} {w}");
            assert!(count("work item 3m", wash) >= half, "{bg:?} {w}");
            assert!(count("api v2 routes", fill) >= half, "{bg:?} {w}");
            assert_eq!(count("api v2 routes", wash), 0, "{bg:?} {w}");
            assert_eq!(
                count("api: docs sync", wash) + count("api: docs sync", fill),
                0,
                "{bg:?} {w}"
            );
        }
    }
}

#[test]
fn a_card_whose_agent_works_spins_and_the_timer_runs_only_while_a_card_moves() {
    let theme = tde_core::Theme::default();
    let m = model_of(&sample(), None);
    let glyphs = |look: &crate::view::Look| -> String {
        m.cards
            .iter()
            .flat_map(|c| crate::dash_view::card(c, false, FAKE_NOW, look, 40))
            .flat_map(|l| l.into_iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("")
    };
    let live = crate::view::Look::new(theme.clone(), tde_core::IconSet::Unicode);
    let still = crate::view::Look::new(theme, tde_core::IconSet::Unicode).with_motion(false);
    assert!(crate::section::shows_spinner(&glyphs(&live)));
    assert!(!crate::section::shows_spinner(&glyphs(&still)));
    assert!(dash_of(&sample()).spinning(), "a card works or asks");
}

/// A card's progress bar fills in the accent, not the `status.done` green: it says
/// how far the plan is, not that it went well.
#[test]
fn a_cards_progress_bar_fills_in_the_accent() {
    let theme = Theme::default();
    let mut d = dash_of(&sample());
    let buf = buffer_in(&mut d, theme.clone());
    let fills: Vec<_> = (0..buf.area.height)
        .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
        .filter(|&(x, y)| buf[(x, y)].symbol() == "█")
        .collect();
    assert!(!fills.is_empty(), "the sample has a card with progress");
    let want = crate::view::tui_color(theme.accent);
    for (x, y) in fills {
        assert_eq!(buf[(x, y)].fg, want, "fill at {x},{y}");
    }
}

/// The dashboard's `NOR` is the focus border's colour, as the portal's NORMAL is.
#[test]
fn the_dashboards_normal_badge_is_the_focus_borders_colour() {
    use ratatui::style::Color as TuiColor;
    let theme = Theme {
        accent: tde_core::Color::Indexed(201),
        border_focus: tde_core::Color::Indexed(33),
        ..Theme::default()
    };
    let mut d = dash_of(&sample());
    let buf = buffer_in(&mut d, theme);
    let (x, y) = (0..buf.area.height)
        .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
        .find(|&(x, y)| {
            buf[(x, y)].symbol() == "N"
                && buf[(x + 1, y)].symbol() == "O"
                && buf[(x + 2, y)].symbol() == "R"
        })
        .expect("a NOR badge");
    assert_eq!(buf[(x, y)].fg, TuiColor::Indexed(33));
}

/// The summary line says how long you kept an agent waiting today, between the quota
/// and the hosts, and `0m` for a quiet day. It goes after the quota's bar and before
/// the quota, and the counts always stay.
#[test]
fn the_summary_says_how_long_you_have_kept_an_agent_waiting_today() {
    let mut data = sample();
    data.blocked_today = Some(70 * 60);
    let wide = draw(&mut dash_of(&data), 180, 30);
    let line = wide
        .lines()
        .find(|l| l.contains("need you") && l.contains("quota"))
        .expect("the summary line");
    assert!(line.contains("blocked on you today 1h10m"), "{line}");
    let (q, b, h) = (
        line.find("quota").unwrap_or(0),
        line.find("blocked on you").unwrap_or(0),
        line.find("hosts").unwrap_or(0),
    );
    assert!(q < b && b < h, "quota, blocked, hosts in order: {line}");
    // A quiet day reads 0m: not a gap.
    data.blocked_today = Some(0);
    let zero = draw(&mut dash_of(&data), 180, 30);
    assert!(zero.contains("blocked on you today 0m"), "{zero}");
    // Nothing read: nothing said.
    data.blocked_today = None;
    let none = draw(&mut dash_of(&data), 180, 30);
    assert!(!none.contains("blocked"), "{none}");
    // A short line drops it and keeps the counts.
    data.blocked_today = Some(70 * 60);
    let narrow = draw(&mut dash_of(&data), 60, 30);
    let line = narrow
        .lines()
        .find(|l| l.contains("need you"))
        .expect("the counts stay");
    assert!(!line.contains("blocked"), "{line}");
}

/// The open tab on the dashboard, at full width and in the phone list, is in the
/// accent, bold and underlined, as the portal's and the sidebar's are; the others are
/// plain and muted.
#[test]
fn the_open_dash_tab_is_the_accent_bold_and_underlined() {
    use ratatui::style::{Color as TuiColor, Modifier};
    let theme = Theme {
        accent: tde_core::Color::Indexed(201),
        ..Theme::default()
    };
    for (w, h) in [(120, 30), (50, 40)] {
        let mut d = dash_of(&sample());
        let (buf, rows) = drawn_in(&mut d, theme.clone(), w, h);
        let y = rows
            .iter()
            .position(|r| r.contains("[Overview]"))
            .expect("the tab row");
        let col = |needle: &str| {
            let byte = rows[y].find(needle).expect("a tab");
            u16::try_from(rows[y][..byte].chars().count()).expect("a column")
        };
        let row = u16::try_from(y).expect("a row");
        let on = &buf[(col("[Overview]") + 1, row)];
        assert_eq!(on.fg, TuiColor::Indexed(201), "at {w}");
        assert!(
            on.modifier.contains(Modifier::BOLD | Modifier::UNDERLINED),
            "at {w}"
        );
        let off = &buf[(col("Review"), row)];
        assert!(!off.modifier.contains(Modifier::UNDERLINED), "at {w}");
    }
}

/// `?` opens the page that says where work items come from, in the dashboard's own
/// frame. Esc, `q`, `?` and Enter close it, and no other key reaches what is behind.
#[test]
fn question_mark_opens_the_page_on_where_work_items_come_from() {
    let mut d = dash_of(&sample());
    let before = draw(&mut d, 120, 40);
    assert!(!before.contains("Where work items come from"), "{before}");
    assert_eq!(d.key(Key::Char('?')), DashOutcome::Continue);
    assert!(d.help());
    for (w, h) in [(120_u16, 40_u16), (50, 20)] {
        let text = draw(&mut d, w, h);
        assert_fits(&text, usize::from(w));
        assert!(text.contains("Where work items come from"), "{text}");
        assert!(text.contains("tickets.sources[].list"), "{text}");
        assert!(text.contains("esc close"), "{text}");
        assert!(
            !text.contains("NEEDS A DECISION"),
            "the page, not the cards:\n{text}"
        );
    }
    // A digit answers no agent and `j` moves no card while the page is open.
    let focus = d.focused();
    for k in [Key::Char('1'), Key::Char('j'), Key::Tab, Key::Char('v')] {
        assert_eq!(d.key(k), DashOutcome::Continue, "{k:?}");
        assert!(d.help(), "{k:?} closed the page");
    }
    assert_eq!(d.focused(), focus);
    // Each closing key closes it instead of quitting.
    for k in [Key::Esc, Key::Char('q'), Key::Enter, Key::Char('?')] {
        if !d.help() {
            d.key(Key::Char('?'));
        }
        assert!(d.help());
        assert_eq!(d.key(k), DashOutcome::Continue, "{k:?}");
        assert!(!d.help(), "{k:?} left the page open");
    }
    // With the page closed, Esc quits as it did.
    assert_eq!(d.key(Key::Esc), DashOutcome::Quit);
}

/// `/` filters the cards by name as it is typed: `⏎` keeps the filter, Esc clears it,
/// a digit typed into it answers no agent, and a new snapshot keeps it.
#[test]
fn slash_filters_the_cards_by_name_as_it_is_typed() {
    let data = sample();
    let mut d = dash_of(&data);
    let all = d.model().cards.len();
    assert!(all > 1);
    assert_eq!(d.key(Key::Char('/')), DashOutcome::Continue);
    assert!(d.typing());
    // Letters and a digit go into the filter: no answer sent.
    for k in [
        Key::Char('I'),
        Key::Char('o'),
        Key::Char('S'),
        Key::Char('1'),
    ] {
        assert_eq!(d.key(k), DashOutcome::Continue, "{k:?}");
    }
    assert_eq!(d.filter(), "IoS1");
    assert!(d.model().cards.is_empty(), "no name has IoS1");
    let none = draw(&mut d, 120, 40);
    assert!(none.contains("No work item matches /IoS1"), "{none}");
    assert!(!none.contains("No work items yet"), "{none}");
    assert!(none.contains("⏎ keep  esc clear"), "{none}");
    d.key(Key::Backspace);
    assert_eq!(names(d.model()), ["api: iOS build"], "any case");
    assert_eq!(d.focused(), Some(0), "the focus moves to the card left");
    let typed = draw(&mut d, 120, 40);
    assert_fits(&typed, 120);
    assert!(typed.contains("/IoS"), "{typed}");
    // ⏎ keeps it and closes the line; a snapshot keeps it too.
    d.key(Key::Enter);
    assert!(!d.typing());
    d.set_data(&data, &FakeWork::new(&data.graph), None, FAKE_NOW + 60);
    assert_eq!(names(d.model()), ["api: iOS build"]);
    let kept = draw(&mut d, 120, 40);
    assert!(
        kept.contains("/IoS") && kept.contains("esc clear"),
        "{kept}"
    );
    // Esc clears it first; only the next one quits.
    assert_eq!(d.key(Key::Esc), DashOutcome::Continue);
    assert_eq!(d.model().cards.len(), all);
    assert!(d.filter().is_empty());
    assert_eq!(d.key(Key::Esc), DashOutcome::Quit);
    // Esc inside the line clears it and closes it.
    d.key(Key::Char('/'));
    d.key(Key::Char('a'));
    assert_eq!(d.key(Key::Esc), DashOutcome::Continue);
    assert!(!d.typing() && d.filter().is_empty());
    assert_eq!(d.model().cards.len(), all);
}
