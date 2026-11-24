//! History in the portal: keys, filters, the date picker and drawing, over the
//! mockup plus invented conversations (`history_sample`). Nothing reads a store.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tde_adapters::conversations::history_sample;
use tde_adapters::fake::FAKE_NOW;
use tde_adapters::{Adapter, Fake};
use tde_core::daterange::{Date, FixedZone, WeekStart};
use tde_core::{Graph, HistoryConfig, HostId, IconSet, Profile, ProfileFilter, Theme};

use crate::keys::Key;
use crate::mode::Mode;
use crate::portal::{InputMode, Outcome, Portal, Request};
use crate::view::{Look, render};
use crate::{Entries, RowKind};

fn entries(n: usize) -> Entries {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    let host = HostId::new("host-a");
    items.extend(
        history_sample(n)
            .iter()
            .map(|c| c.to_item(&host, Profile::Personal)),
    );
    let g = Graph::build(items).expect("graph");
    Entries::build(&g.view(ProfileFilter::only(Profile::Personal)))
}

fn portal_with(n: usize, config: &HistoryConfig) -> Portal {
    Portal::new(entries(n), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, config)
        .with_mode(Mode::History)
        .with_normal_start()
}

fn portal() -> Portal {
    portal_with(48, &HistoryConfig::default())
}

fn keys(p: &mut Portal, s: &str) {
    for c in s.chars() {
        p.handle(Key::Char(c));
    }
}

fn command(p: &mut Portal, line: &str) -> Outcome {
    p.handle(Key::Char(':'));
    for c in line.chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter)
}

/// Friday 15 January 2027, the demo data's today.
fn today() -> Date {
    Date::new(2027, 1, 15).expect("date")
}

fn day_of(p: &Portal, i: usize) -> Date {
    let e = p.row_at(i).expect("row");
    p.history().local(e.changed_at.expect("time")).date
}

fn draw(p: &mut Portal, w: u16, h: u16) -> String {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal");
    t.draw(|f| {
        let area = f.area();
        render(p, &look, area, f.buffer_mut());
    })
    .expect("draw");
    let buf = t.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn h_reaches_history_from_normal_mode_and_it_lists_every_conversation() {
    let mut p = Portal::new(entries(48), FAKE_NOW).with_normal_start();
    assert_eq!(p.mode(), Mode::All);
    keys(&mut p, "H");
    assert_eq!(p.mode(), Mode::History);
    // The mockup's three saved conversations (one is work, out of view) and the 48.
    assert_eq!(p.count(Mode::History), 50);
    assert_eq!(p.shown(), 50);
    assert!(p.visible().all(|e| e.row == RowKind::Conversation));
    // The old ones stay out of the default Agents list.
    let agents_before = Portal::new(
        {
            let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
            Entries::build(&g.view(ProfileFilter::only(Profile::Personal)))
        },
        FAKE_NOW,
    )
    .count(Mode::Agents);
    assert_eq!(p.count(Mode::Agents), agents_before);
}

#[test]
fn the_week_strip_moves_by_day_and_week_and_filters_the_list() {
    let mut p = portal();
    assert_eq!(p.history().day(), None);
    assert_eq!(p.history().week(), Date::new(2027, 1, 11).expect("date"));
    keys(&mut p, "h");
    assert_eq!(p.history().day(), Some(today()), "h starts on today");
    keys(&mut p, "h");
    let thu = Date::new(2027, 1, 14).expect("date");
    assert_eq!(p.history().day(), Some(thu));
    assert!(p.shown() > 0);
    assert!((0..p.shown()).all(|i| day_of(&p, i) == thu));
    keys(&mut p, "l");
    keys(&mut p, "l");
    assert_eq!(p.history().day(), Some(today()), "never after today");
    keys(&mut p, "H");
    assert_eq!(
        p.history().day(),
        Some(Date::new(2027, 1, 8).expect("date"))
    );
    assert_eq!(p.history().week(), Date::new(2027, 1, 4).expect("date"));
    keys(&mut p, "L");
    keys(&mut p, "L");
    assert_eq!(p.history().week(), Date::new(2027, 1, 11).expect("date"));
    keys(&mut p, "0");
    assert_eq!(p.history().day(), None);
    assert_eq!(p.shown(), 50);
    let counted: usize = p.history().strip().iter().map(|d| d.count).sum();
    assert!(
        counted > 0 && counted < 50,
        "the strip counts this week only"
    );
}

#[test]
fn g_and_s_cycle_grouping_and_sort() {
    let mut p = portal();
    let labels =
        |p: &Portal| -> Vec<String> { p.history().groups().into_iter().map(|g| g.label).collect() };
    assert_eq!(labels(&p)[0], "Today");
    keys(&mut p, "g");
    assert_eq!(p.history().group().label(), "project");
    assert_eq!(labels(&p).last().map(String::as_str), Some("no project"));
    keys(&mut p, "g");
    assert!(
        labels(&p)
            .iter()
            .all(|l| ["claude", "hermes", "opencode", "pi"].contains(&l.as_str()))
    );
    keys(&mut p, "g");
    assert!(labels(&p).contains(&"telegram".to_owned()));
    keys(&mut p, "g");
    assert_eq!(p.history().group().label(), "day");
    let counts: usize = p.history().groups().iter().map(|g| g.count).sum();
    assert_eq!(counts, p.shown(), "group counts add up");
    keys(&mut p, "s");
    assert_eq!(p.history().sort().label(), "started");
    keys(&mut p, "ss");
    assert_eq!(p.history().sort().label(), "recent");
}

#[test]
fn filters_from_keys_the_bar_and_the_command_line_show_as_chips() {
    let mut p = portal();
    let agent = p.row_at(0).and_then(|e| e.program.clone()).expect("agent");
    keys(&mut p, "A");
    assert!(
        p.visible()
            .all(|e| e.program.as_deref() == Some(agent.as_str()))
    );
    assert_eq!(p.history().chips().len(), 1);
    keys(&mut p, "A");
    assert!(p.history().chips().is_empty(), "A again drops it");

    command(&mut p, "filter messages>=50");
    assert!(p.shown() > 0);
    assert!((0..p.shown()).all(|i| {
        let e = p.row_at(i).expect("row");
        p.conversation(e).and_then(|m| m.messages).unwrap_or(0) >= 50
    }));
    command(&mut p, "filter colour=red");
    assert!(p.flash().is_some_and(|f| f.contains("unknown filter")));

    keys(&mut p, "F");
    // The bar opens with the filters as text; add one and apply.
    for c in " channel=telegram".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    let chips: Vec<String> = p.history().chips().into_iter().map(|c| c.text).collect();
    assert_eq!(chips, ["via:telegram", "msgs:50+"]);
    keys(&mut p, "X");
    assert!(p.history().chips().is_empty());
    assert_eq!(p.shown(), 50);
}

#[test]
fn d_opens_the_date_picker_and_its_range_filters() {
    let mut p = portal();
    keys(&mut p, "d");
    assert!(p.picker().is_some());
    p.handle(Key::Esc);
    assert!(p.picker().is_none(), "Esc cancels");
    assert!(p.history().chips().is_empty());
    keys(&mut p, "dj");
    p.handle(Key::Enter);
    assert!(p.picker().is_none());
    let yesterday = Date::new(2027, 1, 14).expect("date");
    assert_eq!(p.history().chips()[0].text, "date:Thu 14 Jan");
    assert!((0..p.shown()).all(|i| day_of(&p, i) == yesterday));
    // `X` clears the date too; all time is no filter.
    keys(&mut p, "X");
    assert_eq!(p.shown(), 50);
}

#[test]
fn the_config_sets_the_defaults() {
    let config: HistoryConfig = history_config("group: agent\nsort: name\nwindow: 3d\n");
    let p = portal_with(48, &config);
    assert_eq!(p.history().group().label(), "agent");
    assert_eq!(p.history().sort().label(), "name");
    let chips = p.history().chips();
    assert_eq!(chips[0].text, "date:Wed 13 – Fri 15 Jan");
    let first = Date::new(2027, 1, 13).expect("date");
    assert!((0..p.shown()).all(|i| day_of(&p, i) >= first));
}

/// Parse `history:` config text through the real loader.
fn history_config(yaml: &str) -> HistoryConfig {
    let text = format!(
        "history:\n{}",
        yaml.lines().map(|l| format!("  {l}\n")).collect::<String>()
    );
    tde_core::Config::parse(&text, std::path::Path::new("test.yaml"))
        .expect("parses")
        .history
}

#[test]
fn enter_resumes_the_conversation_under_the_cursor() {
    let mut p = portal();
    keys(&mut p, "j");
    let id = p.row_at(1).expect("row").id.clone();
    match p.handle(Key::Enter) {
        Outcome::Run(Request::Switch(t)) => assert_eq!(t.id, id),
        other => panic!("{other:?}"),
    }
}

#[test]
fn search_text_narrows_history() {
    let mut p = portal();
    keys(&mut p, "/");
    assert_eq!(p.input(), InputMode::Insert);
    keys(&mut p, "grocery");
    assert!(p.shown() >= 1);
    assert!(p.visible().all(|e| e.name.contains("grocery")));
}

#[test]
fn draws_the_strip_groups_chips_and_preview() {
    let mut p = portal();
    command(&mut p, "filter agent=cl");
    // The first row is the mockup's own conversation, which has no metadata.
    keys(&mut p, "j");
    let wide = draw(&mut p, 120, 32);
    for needle in [
        "History",
        "week 2",
        "group: day",
        "sort: recent",
        "agent:cl",
        "X clear",
        " Mo ",
        "─ Today",
        "claude ·",
        "started",
        "via terminal",
    ] {
        assert!(wide.contains(needle), "no {needle:?} in\n{wide}");
    }
    let narrow = draw(&mut p, 80, 24);
    assert!(narrow.contains("─ Today"), "{narrow}");
    assert!(
        !narrow.contains("via terminal"),
        "no preview under 100 columns\n{narrow}"
    );
    let phone = draw(&mut p, 50, 24);
    assert!(phone.contains(" Mo ") && phone.contains("─ "), "{phone}");
    keys(&mut p, "d");
    let picker = draw(&mut p, 80, 24);
    assert!(
        picker.contains("Yesterday") && picker.contains("DATE"),
        "{picker}"
    );
}

#[test]
fn a_large_history_is_served_from_memory_and_stays_quick() {
    // 1,200 invented conversations: every key re-arranges what the portal holds;
    // nothing is read from a store (there is none here).
    let mut p = portal_with(1200, &HistoryConfig::default());
    assert_eq!(p.count(Mode::History), 1202);
    let start = std::time::Instant::now();
    for _ in 0..10 {
        keys(&mut p, "ghhjjsl0");
        command(&mut p, "filter messages=20..80");
        keys(&mut p, "X");
        let _ = draw(&mut p, 120, 40);
    }
    let took = start.elapsed();
    assert!(
        took < std::time::Duration::from_secs(20),
        "100 keys and 10 frames over 1,200 rows took {took:?}"
    );
    assert_eq!(p.shown(), 1202);
    let total: usize = p.history().groups().iter().map(|g| g.count).sum();
    assert_eq!(total, 1202);
}

#[test]
fn clicks_and_the_wheel_never_reach_past_the_open_date_picker() {
    let mut p = portal();
    let _ = draw(&mut p, 120, 32);
    let cursor = p.cursor();
    keys(&mut p, "d");
    let _ = draw(&mut p, 120, 32);
    // Inside the picker, on the tab bar and on a row: nothing acts behind it.
    for (x, y) in [(60, 20), (10, 1), (5, 12), (100, 25)] {
        assert_eq!(p.click(x, y, true), Outcome::Continue, "({x},{y})");
        assert_eq!(p.click(x, y, false), Outcome::Continue, "({x},{y})");
    }
    p.wheel(true);
    assert!(p.picker().is_some(), "the picker is still open");
    assert_eq!((p.mode(), p.cursor()), (Mode::History, cursor));
    p.handle(Key::Esc);
    let screen = draw(&mut p, 120, 32);
    // Closed, rows take clicks again: a double click on the first row resumes it.
    let name = p.row_at(0).expect("row").name.clone();
    let y = screen
        .lines()
        .position(|l| l.contains(&name))
        .expect("first row drawn");
    assert!(matches!(
        p.click(10, u16::try_from(y).expect("small"), true),
        Outcome::Run(Request::Switch(_))
    ));
}

#[test]
fn filter_command_takes_several_pairs_and_refuses_bad_ones() {
    let mut p = portal();
    command(&mut p, "filter agent=cl,op messages=20+");
    let chips: Vec<String> = p.history().chips().into_iter().map(|c| c.text).collect();
    assert_eq!(chips, ["agent:cl,op", "msgs:20+"]);
    assert!(
        p.visible()
            .any(|e| e.program.as_deref() == Some("opencode"))
    );
    assert!((0..p.shown()).all(|i| {
        let e = p.row_at(i).expect("row");
        matches!(e.program.as_deref(), Some("claude" | "opencode"))
            && p.conversation(e).and_then(|m| m.messages).unwrap_or(0) >= 20
    }));
    command(&mut p, "filter agent=codex");
    assert!(
        p.flash().is_some_and(|f| f.contains("unknown")),
        "{:?}",
        p.flash()
    );
    assert_eq!(p.history().chips().len(), 2, "unchanged after an error");
}

#[test]
fn hermes_telegram_conversations_filter_by_channel() {
    let mut p = portal();
    command(&mut p, "filter channel=telegram");
    assert!(p.shown() > 0, "the demo data has Telegram sessions");
    assert!(p.visible().all(|e| e.program.as_deref() == Some("hermes")));
}

#[test]
fn sorted_by_start_rows_show_their_start_time() {
    let mut p = portal();
    keys(&mut p, "s");
    let screen = draw(&mut p, 120, 32);
    let e = p.row_at(p.cursor()).expect("row").clone();
    let started = p
        .conversation(&e)
        .and_then(|m| m.started_at)
        .expect("start");
    let clock = p.history().local(started).clock();
    let line = screen
        .lines()
        .find(|l| l.contains(&e.name))
        .unwrap_or_else(|| panic!("no row {}\n{screen}", e.name));
    assert!(line.contains(&clock), "{line} should show {clock}");
}

#[test]
fn the_window_follows_the_day_until_another_range_is_picked() {
    use std::cell::Cell;
    use std::rc::Rc;
    let config = history_config("window: 1d\n");
    let clock = Rc::new(Cell::new(FAKE_NOW));
    let read = Rc::clone(&clock);
    let mut p = portal_with(48, &config).with_clock(move || read.get());
    assert_eq!(p.history().chips()[0].text, "date:Fri 15 Jan");
    clock.set(FAKE_NOW + 86_400);
    assert!(p.tick());
    assert_eq!(p.history().chips()[0].text, "date:Sat 16 Jan");
    keys(&mut p, "dj");
    p.handle(Key::Enter);
    clock.set(FAKE_NOW + 2 * 86_400);
    assert!(p.tick());
    assert_eq!(
        p.history().chips()[0].text,
        "date:Fri 15 Jan",
        "a picked range stays"
    );
}

#[test]
fn clicks_and_the_wheel_never_retarget_the_open_actions_menu_or_kill_card() {
    let mut p = portal();
    let screen = draw(&mut p, 120, 32);
    let day_y = screen
        .lines()
        .position(|l| l.contains(" Mo ") && l.contains(" Tu "))
        .expect("strip")
        + 1;
    let day_y = u16::try_from(day_y).expect("small");
    let row_name = p.row_at(3).expect("row").name.clone();
    let row_y = screen
        .lines()
        .position(|l| l.contains(&row_name))
        .expect("row drawn");
    let row_y = u16::try_from(row_y).expect("small");
    let target = p.row_at(p.cursor()).expect("row").id.clone();
    let shown = p.shown();
    for opener in ["a"] {
        keys(&mut p, opener);
        let open = p.overlay().cloned();
        assert!(open.is_some(), "{opener} opens a card");
        let _ = draw(&mut p, 120, 32);
        // A day of the strip, a row, a tab.
        for (x, y) in [(3, day_y), (7, day_y), (10, row_y), (10, 1)] {
            assert_eq!(p.click(x, y, false), Outcome::Continue, "({x},{y})");
            assert_eq!(p.click(x, y, true), Outcome::Continue, "({x},{y})");
        }
        p.wheel(true);
        assert_eq!(p.overlay().cloned(), open, "still open, unchanged");
        assert_eq!(p.history().day(), None);
        assert_eq!((p.mode(), p.shown()), (Mode::History, shown));
        assert_eq!(p.row_at(p.cursor()).expect("row").id, target);
        p.handle(Key::Esc);
    }
    // The kill card, on a session row of All: a tab click does not switch away.
    let mut p = Portal::new(entries(48), FAKE_NOW).with_normal_start();
    let _ = draw(&mut p, 120, 32);
    keys(&mut p, "x");
    assert!(matches!(
        p.overlay(),
        Some(crate::portal::Overlay::Confirm(_))
    ));
    let _ = draw(&mut p, 120, 32);
    assert_eq!(p.click(60, 1, false), Outcome::Continue);
    p.wheel(true);
    assert_eq!(p.mode(), Mode::All);
    assert!(matches!(
        p.overlay(),
        Some(crate::portal::Overlay::Confirm(_))
    ));
}

#[test]
fn chips_stay_visible_at_narrow_widths_and_clear_is_never_alone() {
    let status = |p: &mut Portal, w: u16| {
        let screen = draw(p, w, 24);
        screen
            .lines()
            .find(|l| l.contains("wk ") || l.contains("week "))
            .expect("status line")
            .to_owned()
    };
    let mut p = portal();
    command(&mut p, "filter agent=cl,op messages=20+");
    let wide = status(&mut p, 120);
    assert!(
        wide.contains("agent:cl,op") && wide.contains("msgs:20+"),
        "{wide}"
    );
    let narrow = status(&mut p, 50);
    assert!(
        narrow.contains("msgs:20+") || narrow.contains("2 filters"),
        "{narrow}"
    );
    assert!(narrow.contains("X clear"), "{narrow}");
    assert!(!narrow.contains("…X"), "a space before X: {narrow}");
    keys(&mut p, "d");
    keys(&mut p, "jjj");
    p.handle(Key::Enter);
    let eighty = status(&mut p, 80);
    assert!(
        eighty.contains("date:"),
        "the date chip wins over labels: {eighty}"
    );
    // A selected day alone is a chip, not an orphan `X clear`.
    let mut p = portal();
    keys(&mut p, "h");
    let phone = status(&mut p, 50);
    assert!(
        phone.contains("day:Fri 15 Jan") && phone.contains("X clear"),
        "{phone}"
    );
}

#[test]
fn the_preview_labels_both_times_and_names_the_telegram_chat_once() {
    let mut p = portal();
    command(&mut p, "filter channel=telegram");
    let screen = draw(&mut p, 120, 32);
    assert!(screen.contains("via telegram · Phone"), "{screen}");
    assert!(!screen.contains("(telegram"), "{screen}");
    assert!(
        screen.contains("started ") && screen.contains("· last "),
        "{screen}"
    );
}
