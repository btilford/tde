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

fn sample() -> NavData {
    let items = Fake::sample().snapshot().expect("snapshot");
    NavData {
        graph: Graph::build(items).expect("graph"),
        viewed: HashSet::new(),
        attention: BTreeMap::new(),
        problem: None,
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
            "cli: UI parity",
            "api: docs sync",
            "invoice rounding",
            "api: gateway tests",
            "api rate limits",
        ]
    );
    // cli's own state is working; its pi agent is stalled, and the card says so.
    let cli = card(&m, "cli: UI parity");
    assert_eq!(cli.attention, Attention::Stalled);
    assert_eq!(cli.agents.len(), 2);
    assert_eq!(cli.agents[0].program, "pi", "the stalled agent leads");
    // The refactor agent is blocked: the story needs you through it.
    let api = card(&m, "api v2 routes");
    assert_eq!(api.attention, Attention::NeedsYou);
    assert_eq!(api.agents[0].host.as_str(), "host-b");
    assert!(!api.agents[0].local);
}

#[test]
fn the_status_machine_reaches_a_card_through_its_agents() {
    let mut data = sample();
    // The docs agent went silent: the store says stalled, whatever it reported.
    data.attention.insert(
        ItemId::on_host(EntityKind::Agent, &HostId::new("host-a"), "%3"),
        Attention::Stalled,
    );
    let m = model_of(&data, None);
    assert_eq!(card(&m, "api: docs sync").attention, Attention::Stalled);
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
    assert_eq!(m.counts.get(Attention::Stalled), 1);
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
    let ids: Vec<&str> = m.decisions.iter().map(ItemId::as_str).collect();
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
    d.set_across(1);
    d.key(Key::Char('l'));
    assert_eq!(d.focused(), Some(2));
    d.key(Key::Char('j'));
    assert_eq!(d.focused(), Some(3));
    d.key(Key::Char(']'));
    assert_eq!(d.tab(), DashTab::Review);
    d.key(Key::Char('['));
    d.key(Key::Char('['));
    assert_eq!(d.tab(), DashTab::Metrics, "wraps round");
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
        first.contains("api: iOS build") && first.contains("cli: UI parity"),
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
    assert!(
        text.contains("NEEDS YOU") && text.contains("REVIEW"),
        "{text}"
    );
    assert!(
        lines[47].contains("⏎ open  hjkl move  ] [ tab  q quit"),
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
    assert!(lines[4].starts_with("│▌? api v2 routes"), "{text}");
    assert!(
        lines[4].contains("claude · host-b") && lines[4].ends_with("2m │"),
        "{text}"
    );
    assert!(
        text.contains("○ api rate limits") && text.contains("no session"),
        "{text}"
    );
    assert!(!text.contains("NEEDS A DECISION"), "{text}");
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
        assert!(text.contains("] [ tab"), "{text}");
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
    for (w, h) in [(180_u16, 48_u16), (120, 40), (80, 24), (50, 40)] {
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
