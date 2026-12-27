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
fn gn_gn_back_and_s_cycle_grouping_and_sort() {
    let mut p = portal();
    let labels =
        |p: &Portal| -> Vec<String> { p.history().groups().into_iter().map(|g| g.label).collect() };
    assert_eq!(labels(&p)[0], "Today");
    keys(&mut p, "gn");
    assert_eq!(p.history().group().label(), "project");
    assert_eq!(labels(&p).last().map(String::as_str), Some("no project"));
    keys(&mut p, "gn");
    assert!(
        labels(&p)
            .iter()
            .all(|l| ["claude", "hermes", "opencode", "pi"].contains(&l.as_str()))
    );
    keys(&mut p, "gn");
    assert!(labels(&p).contains(&"telegram".to_owned()));
    keys(&mut p, "gn");
    assert_eq!(p.history().group().label(), "day");
    // `gN` goes the other way round.
    keys(&mut p, "gN");
    assert_eq!(p.history().group().label(), "channel");
    keys(&mut p, "gn");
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

// ---- row actions (tde-history-actions) ----

use std::path::PathBuf;

use tde_core::history_state::{FILE, HistoryMarks};
use tde_core::{ItemId, Target};

use crate::portal::{Exporter, Overlay, PromptKind};

/// An exporter that says what it was asked for, so no store is read.
#[derive(Debug)]
struct SaysIt;

impl Exporter for SaysIt {
    fn markdown(&self, id: &ItemId, tags: &[String]) -> Result<String, String> {
        Ok(format!("# {id}\n\ntags: {}\n", tags.join(",")))
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tde-hactions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A History portal that saves its marks to `dir` and exports under `dir`.
fn acting(dir: &std::path::Path) -> Portal {
    let path = dir.join("state").join(FILE);
    let marks = HistoryMarks::load(&path).expect("marks");
    Portal::new(entries(48), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, &HistoryConfig::default())
        .with_history_marks(marks, Some(path))
        .with_exporter(SaysIt, dir.join("exports"))
        .with_mode(Mode::History)
        .with_normal_start()
}

fn cursor_id(p: &Portal) -> ItemId {
    p.row_at(p.cursor()).expect("row").id.clone()
}

fn menu_labels(p: &Portal) -> Vec<String> {
    p.menu().into_iter().map(|(_, _, l)| l).collect()
}

#[test]
fn a_history_row_has_its_own_actions_menu() {
    let dir = scratch("menu");
    let mut p = acting(&dir);
    keys(&mut p, "a");
    let labels = menu_labels(&p);
    assert_eq!(
        labels,
        [
            "resume in pane",
            "open project",
            "hide",
            "pin",
            "tag",
            "copy id",
            "copy resume command",
            "export markdown",
            "bookmark",
            "command line"
        ]
    );
    let screen = draw(&mut p, 120, 32);
    assert!(screen.contains("open project") && screen.contains("export markdown"));
    // The session actions of the other modes are not offered for a saved row.
    assert!(!screen.contains("send to agent") && !screen.contains("kill"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pin_moves_a_row_to_the_top_of_its_group_survives_a_restart_and_unpins() {
    let dir = scratch("pin");
    let mut p = acting(&dir);
    // Pin the second row of the first group.
    keys(&mut p, "j");
    let id = cursor_id(&p);
    let first_group = p.history().groups()[0].clone();
    assert!(first_group.count >= 2);
    keys(&mut p, "p");
    assert!(p.flash().is_some_and(|f| f.starts_with("pinned")));
    assert_eq!(p.row_at(0).expect("row").id, id, "led its group");
    assert_eq!(cursor_id(&p), id, "the cursor stays on the row");
    let screen = draw(&mut p, 120, 32);
    assert!(screen.contains('▲'), "the pin shows on the row\n{screen}");
    assert!(screen.contains("pinned"), "and in the preview\n{screen}");
    // A new portal reads the file the first one wrote.
    let again = acting(&dir);
    assert_eq!(again.row_at(0).expect("row").id, id);
    // The menu offers to undo it; the key toggles.
    let mut p = again;
    keys(&mut p, "a");
    assert!(menu_labels(&p).contains(&"unpin".to_owned()));
    p.handle(Key::Esc);
    keys(&mut p, "p");
    assert!(p.flash().is_some_and(|f| f.starts_with("unpinned")));
    assert!(
        !HistoryMarks::load(&dir.join("state").join(FILE))
            .expect("file")
            .pinned(id.as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hide_removes_a_row_and_the_hidden_filter_shows_it_to_unhide() {
    let dir = scratch("hide");
    let mut p = acting(&dir);
    let before = p.shown();
    keys(&mut p, "jj");
    let id = cursor_id(&p);
    keys(&mut p, "D");
    assert_eq!(p.shown(), before - 1);
    assert!(p.visible().all(|e| e.id != id));
    assert_eq!(p.cursor(), 2, "the cursor keeps its place");
    // Nothing of the agent's is touched: the state file holds the only record.
    let text = std::fs::read_to_string(dir.join("state").join(FILE)).expect("file");
    assert!(
        text.contains(id.as_str()) && text.contains("hidden: true"),
        "{text}"
    );
    // The filter shows only the hidden ones, with a chip.
    command(&mut p, "filter hidden=yes");
    assert_eq!(p.shown(), 1);
    assert_eq!(cursor_id(&p), id);
    let screen = draw(&mut p, 120, 32);
    assert!(screen.contains(" hidden "), "chip\n{screen}");
    keys(&mut p, "a");
    assert!(menu_labels(&p).contains(&"unhide".to_owned()));
    p.handle(Key::Esc);
    keys(&mut p, "D");
    assert!(p.flash().is_some_and(|f| f.starts_with("unhid")));
    assert_eq!(p.shown(), 0, "not hidden any more, so not in this list");
    command(&mut p, "filter hidden=no");
    assert_eq!(p.shown(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hide_and_pin_apply_to_the_whole_selection() {
    let dir = scratch("many");
    let mut p = acting(&dir);
    let before = p.shown();
    keys(&mut p, " j ");
    keys(&mut p, "D");
    assert_eq!(p.shown(), before - 2);
    assert!(p.flash().is_some_and(|f| f.contains("2 conversations")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tags_are_typed_completed_removed_and_filterable() {
    let dir = scratch("tags");
    let mut p = acting(&dir);
    let first = cursor_id(&p);
    keys(&mut p, "t");
    assert!(matches!(
        p.overlay(),
        Some(Overlay::Prompt {
            kind: PromptKind::Tag,
            ..
        })
    ));
    for c in "Review, later".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    assert!(p.overlay().is_none());
    let tags = |p: &Portal, id: &ItemId| -> Vec<String> {
        p.history()
            .marks()
            .get(id.as_str())
            .map(|m| m.tags.iter().cloned().collect())
            .unwrap_or_default()
    };
    assert_eq!(tags(&p, &first), ["later", "review"]);
    // On another row, Tab completes from the tags in use; `-` removes one.
    keys(&mut p, "j");
    let second = cursor_id(&p);
    keys(&mut p, "t");
    for c in "rev".chars() {
        p.handle(Key::Char(c));
    }
    assert_eq!(p.tag_matches("rev"), ["review"]);
    p.handle(Key::Tab);
    for c in "new".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    assert_eq!(tags(&p, &second), ["new", "review"]);
    keys(&mut p, "t");
    for c in "-new".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    assert_eq!(tags(&p, &second), ["review"]);
    // Shown on the row and in the preview, found by search and by the filter.
    let screen = draw(&mut p, 140, 32);
    assert!(screen.contains("#review"), "{screen}");
    command(&mut p, "filter tag=later");
    assert_eq!(p.shown(), 1);
    assert_eq!(cursor_id(&p), first);
    let screen = draw(&mut p, 140, 32);
    assert!(screen.contains("tag:later"), "{screen}");
    assert!(screen.contains("tags #later #review"), "preview\n{screen}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pins_and_tags_outlast_the_date_range_and_the_new_chips_stay_at_narrow_widths() {
    let dir = scratch("window");
    let mut p = acting(&dir);
    // The oldest conversation: pinned and tagged, then a 7 day window.
    keys(&mut p, "G");
    let old = cursor_id(&p);
    keys(&mut p, "p");
    keys(&mut p, "t");
    for c in "keep".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    command(&mut p, "filter date=7d");
    assert!(
        p.visible().any(|e| e.id == old),
        "the pin outlasts the range"
    );
    let others = p.shown();
    keys(&mut p, "pa");
    p.handle(Key::Esc);
    assert!(others > 1, "the window still lists the recent ones");
    command(&mut p, "filter pinned=yes tag=keep");
    assert_eq!(p.shown(), 1);
    let status = |p: &mut Portal, w: u16| {
        draw(p, w, 24)
            .lines()
            .find(|l| l.contains("wk ") || l.contains("week "))
            .expect("status line")
            .to_owned()
    };
    let wide = status(&mut p, 120);
    assert!(
        wide.contains("pinned") && wide.contains("tag:keep"),
        "{wide}"
    );
    let narrow = status(&mut p, 50);
    assert!(
        narrow.contains("tag:keep") || narrow.contains("filters") || narrow.contains("pinned"),
        "{narrow}"
    );
    assert!(narrow.contains("X clear"), "{narrow}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn copied(o: Outcome) -> (String, String) {
    match o {
        Outcome::Run(Request::Copy { text, what }) => (text, what),
        other => panic!("not a copy: {other:?}"),
    }
}

#[test]
fn copy_gives_the_conversation_id_or_the_resume_command() {
    let dir = scratch("copy");
    let mut p = acting(&dir);
    // A row that carries its agent's id (the mockup's own have none).
    let at = (0..p.shown())
        .find(|&i| {
            let e = p.row_at(i).expect("row");
            p.conversation(e)
                .is_some_and(|m| m.session.is_some() && !m.resume.is_empty())
        })
        .expect("a conversation with an id");
    for _ in 0..at {
        keys(&mut p, "j");
    }
    let e = p.row_at(p.cursor()).expect("row").clone();
    let meta = p.conversation(&e).expect("meta").clone();
    let id = meta.session.clone().expect("session id");
    keys(&mut p, "a");
    let (text, what) = copied(p.handle(Key::Char('i')));
    assert_eq!((text.as_str(), what.as_str()), (id.as_str(), "id"));
    keys(&mut p, "a");
    let (text, what) = copied(p.handle(Key::Char('c')));
    assert_eq!(what, "resume command");
    assert!(text.contains(&id) && text.contains("--"), "{text}");
    assert!(text.starts_with(meta.resume.first().expect("program").as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_project_switches_to_the_directory_without_resuming() {
    let dir = scratch("open");
    let mut p = acting(&dir);
    // A row with a directory.
    let at = p
        .visible()
        .position(|e| e.path.is_some())
        .expect("a conversation with a directory");
    for _ in 0..at {
        keys(&mut p, "j");
    }
    let e = p.row_at(p.cursor()).expect("row").clone();
    keys(&mut p, "a");
    let Outcome::Run(Request::OpenProject(t)) = p.handle(Key::Char('o')) else {
        panic!("open project is a request");
    };
    assert_eq!(t.path, e.path);
    assert_ne!(t.id, e.id, "not the conversation, which would resume it");
    assert!(t.id.as_str().starts_with("project:"), "{}", t.id);
    // Without a directory there is nothing to open.
    let none = p
        .visible()
        .position(|e| e.path.is_none())
        .expect("a conversation with no directory");
    keys(&mut p, "gg");
    for _ in 0..none {
        keys(&mut p, "j");
    }
    assert_eq!(p.handle(Key::Char('o')), Outcome::Continue);
    assert!(p.flash().is_some_and(|f| f.contains("no directory")));
    let _ = std::fs::remove_dir_all(&dir);
}

fn type_path(p: &mut Portal, path: &str) {
    p.handle(Key::Ctrl('u'));
    for c in path.chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
}

#[test]
fn export_writes_markdown_and_never_overwrites_without_asking() {
    let dir = scratch("export");
    let mut p = acting(&dir);
    let id = cursor_id(&p);
    keys(&mut p, "t");
    for c in "keep".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    keys(&mut p, "E");
    // The prompt holds the default path under the export directory.
    let Some(Overlay::Prompt {
        kind: PromptKind::Export,
        text,
        ..
    }) = p.overlay().cloned()
    else {
        panic!("the export prompt");
    };
    assert!(
        text.starts_with(&dir.join("exports").to_string_lossy().into_owned()),
        "{text}"
    );
    assert!(text.ends_with(".md"), "{text}");
    p.handle(Key::Enter);
    assert!(p.overlay().is_none());
    let written = std::fs::read_to_string(&text).expect("exported");
    assert_eq!(written, format!("# {id}\n\ntags: keep\n"));
    // The same path again: the card asks, and the file stays as it was.
    std::fs::write(&text, "mine").expect("edit");
    keys(&mut p, "E");
    p.handle(Key::Enter);
    assert!(matches!(p.overlay(), Some(Overlay::Overwrite { .. })));
    let screen = draw(&mut p, 120, 32);
    assert!(
        screen.contains("Overwrite ") && screen.contains(".md?"),
        "{screen}"
    );
    p.handle(Key::Char('n'));
    assert!(p.overlay().is_none());
    assert_eq!(std::fs::read_to_string(&text).expect("file"), "mine");
    // Asked and confirmed, it is replaced.
    keys(&mut p, "E");
    p.handle(Key::Enter);
    p.handle(Key::Char('y'));
    assert_eq!(std::fs::read_to_string(&text).expect("file"), written);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_adds_md_so_an_agents_own_file_is_never_the_target() {
    let dir = scratch("exportmd");
    let mut p = acting(&dir);
    keys(&mut p, "E");
    let target = dir.join("out").join("session.jsonl");
    type_path(&mut p, &target.to_string_lossy());
    assert!(!target.exists());
    assert!(dir.join("out").join("session.jsonl.md").exists());
    // A directory gets the default file name.
    keys(&mut p, "E");
    type_path(&mut p, &dir.join("out").to_string_lossy());
    let names: Vec<String> = std::fs::read_dir(dir.join("out"))
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    // Nothing was hidden, pinned or exported into any other place.
    assert!(!dir.join("state").join(FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_new_prompts_and_the_overwrite_card_swallow_clicks_and_the_wheel() {
    let dir = scratch("swallow");
    let mut p = acting(&dir);
    let screen = draw(&mut p, 120, 32);
    let day_y = u16::try_from(
        screen
            .lines()
            .position(|l| l.contains(" Mo ") && l.contains(" Tu "))
            .expect("strip")
            + 1,
    )
    .expect("small");
    let row_name = p.row_at(3).expect("row").name.clone();
    let row_y = u16::try_from(
        screen
            .lines()
            .position(|l| l.contains(&row_name))
            .expect("row drawn"),
    )
    .expect("small");
    let target = cursor_id(&p);
    let shown = p.shown();
    // Each opener, its overlay, and the keys that leave it.
    let mut export_exists = None;
    for (open, leave) in [("t", Key::Esc), ("E", Key::Esc), ("EE", Key::Char('n'))] {
        if open == "EE" {
            // An existing file makes the second Enter ask.
            keys(&mut p, "E");
            let Some(Overlay::Prompt { text, .. }) = p.overlay().cloned() else {
                panic!("prompt");
            };
            p.handle(Key::Enter);
            export_exists = Some(text);
            keys(&mut p, "E");
            p.handle(Key::Enter);
        } else {
            keys(&mut p, open);
        }
        let open_state = p.overlay().cloned();
        assert!(open_state.is_some(), "{open} opens something");
        let _ = draw(&mut p, 120, 32);
        for (x, y) in [(3, day_y), (7, day_y), (10, row_y), (10, 1), (60, 1)] {
            assert_eq!(p.click(x, y, false), Outcome::Continue, "{open} ({x},{y})");
            assert_eq!(p.click(x, y, true), Outcome::Continue, "{open} ({x},{y})");
        }
        p.wheel(true);
        p.wheel(false);
        assert_eq!(p.overlay().cloned(), open_state, "{open}: still open");
        assert_eq!(p.history().day(), None);
        assert_eq!((p.mode(), p.shown()), (Mode::History, shown));
        assert_eq!(cursor_id(&p), target, "{open}: the cursor did not move");
        p.handle(leave);
        assert!(p.overlay().is_none(), "{open}: left");
    }
    assert!(export_exists.is_some());
    // The overwrite card's own buttons still answer.
    keys(&mut p, "E");
    p.handle(Key::Enter);
    assert!(matches!(p.overlay(), Some(Overlay::Overwrite { .. })));
    let _ = draw(&mut p, 120, 32);
    let y = u16::try_from(
        draw(&mut p, 120, 32)
            .lines()
            .position(|l| l.contains(" n  cancel"))
            .expect("cancel button"),
    )
    .expect("small");
    let x = u16::try_from(
        draw(&mut p, 120, 32)
            .lines()
            .nth(usize::from(y))
            .and_then(|l| l.find(" n  cancel"))
            .expect("x"),
    )
    .expect("small");
    // The button sits in the right-hand card: click its middle.
    let _ = p.click(x + 2, y, false);
    assert!(p.overlay().is_none(), "the cancel button answers");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_portals_open_at_once_keep_each_others_pins_and_tags() {
    let dir = scratch("twoportals");
    let mut a = acting(&dir);
    let mut b = acting(&dir);
    // `a` pins the first row; `b`, which started before that, hides the last and
    // tags another. Neither write is lost.
    let pinned = cursor_id(&a);
    keys(&mut a, "p");
    keys(&mut b, "G");
    let hidden = cursor_id(&b);
    keys(&mut b, "D");
    keys(&mut b, "t");
    for c in "x".chars() {
        b.handle(Key::Char(c));
    }
    b.handle(Key::Enter);
    let on_disk = HistoryMarks::load(&dir.join("state").join(FILE)).expect("file");
    assert!(
        on_disk.pinned(pinned.as_str()),
        "a's pin survived b's writes"
    );
    assert!(on_disk.hidden(hidden.as_str()));
    assert_eq!(on_disk.all_tags().len(), 1);
    // And `b` now knows about `a`'s pin.
    assert!(b.history().marks().pinned(pinned.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn row_actions_on_a_portal_with_no_state_path_stay_in_memory() {
    let mut p = Portal::new(entries(48), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, &HistoryConfig::default())
        .with_mode(Mode::History)
        .with_normal_start();
    keys(&mut p, "p");
    assert!(p.flash().is_some_and(|f| f.starts_with("pinned")));
    // No exporter: it says so instead of failing.
    keys(&mut p, "E");
    assert!(p.overlay().is_none());
    assert!(p.flash().is_some_and(|f| f.contains("not available")));
}

#[test]
fn a_long_export_path_shows_its_end_at_narrow_widths() {
    let dir = scratch("narrowpath");
    let mut p = acting(&dir);
    keys(&mut p, "E");
    let screen = draw(&mut p, 50, 24);
    let line = screen
        .lines()
        .find(|l| l.contains("EXPORT"))
        .expect("mode line");
    assert!(line.contains(".md"), "the file name stays in sight: {line}");
    assert!(line.contains('…'), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- review round 1 ----

/// An exporter that has an agent store at `root`.
#[derive(Debug)]
struct Guarded(PathBuf);

impl Exporter for Guarded {
    fn markdown(&self, _: &ItemId, _: &[String]) -> Result<String, String> {
        Ok("# x\n".to_owned())
    }

    fn store_of(&self, path: &std::path::Path) -> Option<String> {
        path.starts_with(&self.0).then(|| "claude".to_owned())
    }
}

fn exported(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn a_trailing_slash_is_a_directory_to_make_and_a_relative_path_is_under_the_export_dir() {
    let dir = scratch("slash");
    let mut p = acting(&dir);
    keys(&mut p, "E");
    let out = dir.join("out");
    type_path(&mut p, &format!("{}/newdir/", out.display()));
    let names = exported(&out.join("newdir"));
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].ends_with(".md") && names[0] != ".md", "{names:?}");
    // Relative to the export directory, not to where the portal was started.
    keys(&mut p, "E");
    type_path(&mut p, "notes/mine");
    assert!(dir.join("exports").join("notes").join("mine.md").exists());
    assert!(
        p.flash().is_some_and(|f| f.contains("exports")),
        "absolute in the flash"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn an_export_never_goes_into_an_agents_store_by_dots_or_links() {
    let dir = scratch("store").canonicalize().expect("real");
    let store = dir.join("claude-store");
    std::fs::create_dir_all(store.join("proj")).expect("store");
    let theirs = store.join("session.md");
    std::fs::write(&theirs, "theirs").expect("file");
    let link = |name: &str, to: &std::path::Path| {
        std::os::unix::fs::symlink(to, dir.join(name)).expect("link");
        dir.join(name).display().to_string()
    };
    let to_theirs = link("link.md", &theirs);
    let dangling = link("dangle.md", &store.join("planted.md"));
    let via = link("via", &store);
    let path = dir.join("state").join(FILE);
    let marks = HistoryMarks::load(&path).expect("marks");
    let mut p = Portal::new(entries(48), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, &HistoryConfig::default())
        .with_history_marks(marks, Some(path))
        .with_exporter(Guarded(store.clone()), dir.join("exports"))
        .with_mode(Mode::History)
        .with_normal_start();
    let d = dir.display();
    const OWN: &str = "that is in claude's own files: pick another place";
    const LINK: &str = "it is a symlink: give the file it points at";
    for (target, why) in [
        // An existing store file, and a new one.
        (theirs.display().to_string(), OWN),
        (store.join("new.md").display().to_string(), OWN),
        // `..` after a part that does not exist, absolute and relative (the
        // relative one is under the export dir).
        (format!("{d}/nope/../claude-store/proj/new.md"), OWN),
        ("nope2/../../claude-store/proj/rel.md".to_owned(), OWN),
        // Links: to a store file, dangling into the store, a linked parent.
        (to_theirs, LINK),
        (dangling.clone(), LINK),
        (format!("{via}/proj/x.md"), OWN),
    ] {
        keys(&mut p, "E");
        type_path(&mut p, &target);
        assert!(p.overlay().is_none(), "{target}: refused, no card");
        let flash = p.flash().unwrap_or_default();
        assert!(
            flash.starts_with("export: ") && flash.ends_with(why),
            "{target}: {flash}"
        );
    }
    assert_eq!(std::fs::read_to_string(&theirs).expect("file"), "theirs");
    let made: Vec<String> = exported(&store.join("proj"));
    assert!(made.is_empty(), "{made:?}");
    assert!(!store.join("new.md").exists());
    assert!(!store.join("planted.md").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_project_with_no_row_is_not_a_frecency_visit() {
    #[derive(Debug, Default)]
    struct Seen(std::rc::Rc<std::cell::RefCell<Vec<String>>>);
    impl crate::rank::Frecency for Seen {
        fn score(&self, _: &ItemId, _: i64) -> f64 {
            0.0
        }
        fn visit(&mut self, id: &ItemId, _: i64) {
            self.0.borrow_mut().push(id.to_string());
        }
    }
    let seen = Seen::default();
    let log = seen.0.clone();
    let mut p = Portal::new(entries(48), FAKE_NOW)
        .with_frecency(seen)
        .with_mode(Mode::History)
        .with_normal_start();
    let made_up = Target {
        id: ItemId::new("project:local/path/to/api"),
        name: "api".to_owned(),
        path: Some("/path/to/api".to_owned()),
    };
    p.record_visits(&Request::OpenProject(made_up), 1);
    assert!(log.borrow().is_empty());
    let row = p.row_at(0).expect("row");
    let real = Target {
        id: row.id.clone(),
        name: row.name.clone(),
        path: None,
    };
    p.record_visits(&Request::Switch(real), 1);
    assert_eq!(log.borrow().len(), 1);
}

#[test]
fn a_toggle_reads_the_file_as_another_portal_left_it() {
    let dir = scratch("stale");
    let mut a = acting(&dir);
    let mut b = acting(&dir);
    let id = cursor_id(&a);
    keys(&mut a, "p");
    // `b` has not seen that pin: its `p` must unpin, not pin again.
    keys(&mut b, "p");
    assert!(
        b.flash().is_some_and(|f| f.starts_with("unpinned")),
        "{:?}",
        b.flash()
    );
    assert!(
        !HistoryMarks::load(&dir.join("state").join(FILE))
            .expect("file")
            .pinned(id.as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_notice_shows_on_the_first_screen_after_the_others() {
    let p = Portal::new(entries(8), FAKE_NOW).with_notice(Some("history.yaml: broken".to_owned()));
    assert_eq!(p.flash(), Some("history.yaml: broken"));
    let p = p.with_notice(None);
    assert_eq!(p.flash(), Some("history.yaml: broken"));
}

#[test]
fn a_pinned_bookmark_shows_both_marks_and_a_hidden_row_its_marker_and_the_way_back() {
    let dir = scratch("glyphs");
    let mut p = acting(&dir);
    keys(&mut p, "b");
    let letter = p.row_at(0).expect("row").mark.expect("letter");
    keys(&mut p, "p");
    let screen = draw(&mut p, 120, 32);
    let line = screen
        .lines()
        .find(|l| l.contains('▲'))
        .expect("pinned row");
    assert!(
        line.contains(&format!("middleware {letter}")) && !line.contains("'"),
        "both marks, the letter bare: {line}"
    );
    keys(&mut p, "D");
    command(&mut p, "filter hidden=yes");
    let screen = draw(&mut p, 120, 32);
    assert!(screen.contains('⊘'), "hidden marker\n{screen}");
    let foot = screen
        .lines()
        .find(|l| l.contains("NORMAL"))
        .expect("mode line");
    assert!(foot.contains("D unhide"), "{foot}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompts_keep_esc_cancel_and_name_the_row_at_narrow_widths() {
    let dir = scratch("hints");
    let mut p = acting(&dir);
    let name = p.row_at(0).expect("row").name.clone();
    let head: String = name.chars().take(6).collect();
    for (open, w) in [("t", 50), ("t", 80), ("E", 50), ("E", 80)] {
        keys(&mut p, open);
        let screen = draw(&mut p, w, 24);
        let line = screen
            .lines()
            .find(|l| l.contains("TAG") || l.contains("EXPORT"))
            .expect("mode line")
            .to_owned();
        assert!(line.contains("esc cancel"), "{open}@{w}: {line}");
        if open == "t" {
            assert!(line.contains(&head), "{open}@{w} names the row: {line}");
        } else {
            // The path has priority over the name: its end is always there.
            assert!(line.contains(".md"), "{open}@{w}: {line}");
        }
        p.handle(Key::Esc);
    }
    // A long tag field at 50 scrolls: its end stays, with a gap before the hints.
    keys(&mut p, "t");
    for c in "one two three four five six seven-end".chars() {
        p.handle(Key::Char(c));
    }
    let line = draw(&mut p, 50, 24)
        .lines()
        .find(|l| l.contains("TAG"))
        .expect("mode line")
        .to_owned();
    assert!(line.contains("-end  ") && line.contains("…"), "{line}");
    assert!(line.contains("esc cancel"), "{line}");
    p.handle(Key::Esc);
    // Tags: one separator rule, said when nothing is typed; Tab completes.
    keys(&mut p, "t");
    let line = draw(&mut p, 120, 24)
        .lines()
        .find(|l| l.contains("TAG"))
        .expect("mode line")
        .to_owned();
    assert!(
        line.contains("space or comma") && line.contains("tab complete"),
        "{line}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_overwrite_card_names_the_file_at_every_width_and_keeps_its_ending() {
    let dir = scratch("card");
    let mut p = acting(&dir);
    for w in [120, 80, 50] {
        keys(&mut p, "E");
        p.handle(Key::Enter);
        if !matches!(p.overlay(), Some(Overlay::Overwrite { .. })) {
            keys(&mut p, "E");
            p.handle(Key::Enter);
        }
        let screen = draw(&mut p, w, 32);
        assert!(
            screen.contains("overwrite ") || screen.contains("Overwrite "),
            "{w}\n{screen}"
        );
        assert!(screen.contains(".md"), "{w}: the ending is kept\n{screen}");
        p.handle(Key::Char('n'));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_tag_flash_names_the_title_and_the_tags() {
    let dir = scratch("flash");
    let mut p = acting(&dir);
    let name = p.row_at(0).expect("row").name.clone();
    keys(&mut p, "t");
    for c in "review later".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    assert_eq!(
        p.flash(),
        Some(format!("tagged {name} #later #review").as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- review round 2 ----

#[test]
fn hiding_a_pinned_row_keeps_its_pin() {
    let dir = scratch("hidepin");
    let mut p = acting(&dir);
    let id = cursor_id(&p);
    keys(&mut p, "p");
    keys(&mut p, "D");
    assert!(
        p.flash().is_some_and(|f| f.contains("hidden=yes")),
        "{:?}",
        p.flash()
    );
    let m = HistoryMarks::load(&dir.join("state").join(FILE)).expect("file");
    assert!(m.hidden(id.as_str()) && m.pinned(id.as_str()));
    command(&mut p, "filter hidden=yes");
    keys(&mut p, "a");
    assert!(menu_labels(&p).contains(&"unpin".to_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_menu_reads_the_marks_when_it_opens() {
    let dir = scratch("menureload");
    let mut a = acting(&dir);
    let mut b = acting(&dir);
    keys(&mut a, "p");
    // `b` never saw the pin; its menu offers to undo it all the same.
    keys(&mut b, "a");
    assert!(menu_labels(&b).contains(&"unpin".to_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_actions_sheet_fits_its_buttons_at_50_columns() {
    let dir = scratch("sheet");
    let mut p = acting(&dir);
    keys(&mut p, "a");
    let screen = draw(&mut p, 50, 32);
    assert!(screen.contains("copy resume") && !screen.contains("copy resume command"));
    for l in screen.lines() {
        // Every line ends at the border: no button runs past it.
        let n = l.chars().count();
        assert!(n <= 50, "{n}: {l}");
        if l.contains(" c  ") || l.contains(" E  ") {
            assert!(l.ends_with('│'), "{l}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tag_suggestion_shows_at_50_columns() {
    let dir = scratch("suggest");
    let mut p = acting(&dir);
    keys(&mut p, "t");
    for c in "review".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Enter);
    keys(&mut p, "jt");
    for c in "re".chars() {
        p.handle(Key::Char(c));
    }
    let line = draw(&mut p, 50, 24)
        .lines()
        .find(|l| l.contains("TAG"))
        .expect("mode line")
        .to_owned();
    assert!(line.contains("re  tab: review"), "{line}");
    assert!(line.contains("esc cancel"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- review round 3 ----

/// Guards folders as the CLI does: each as written and as resolved.
#[derive(Debug)]
struct Homes(Vec<PathBuf>);

impl Exporter for Homes {
    fn markdown(&self, _: &ItemId, _: &[String]) -> Result<String, String> {
        Ok("# x\n".to_owned())
    }

    fn store_of(&self, path: &std::path::Path) -> Option<String> {
        self.0
            .iter()
            .any(|d| {
                path.starts_with(d)
                    || tde_core::paths::resolve(d).is_ok_and(|r| path.starts_with(r))
            })
            .then(|| "claude".to_owned())
    }
}

#[cfg(unix)]
#[test]
fn a_linked_folder_inside_a_guarded_home_and_dots_through_one_are_refused() {
    let dir = scratch("homes").canonicalize().expect("real");
    let home = dir.join(".claude");
    // A stowed `agents` folder: the link lives in the home, its files elsewhere.
    let dotfiles = dir.join("dotfiles").join("agents");
    std::fs::create_dir_all(&dotfiles).expect("dir");
    std::fs::create_dir_all(&home).expect("home");
    std::os::unix::fs::symlink(&dotfiles, home.join("agents")).expect("link");
    // The conversation store on another disk, guarded on its own as well.
    let other = dir.join("other-disk").join("projects");
    std::fs::create_dir_all(other.join("p")).expect("dir");
    std::os::unix::fs::symlink(&other, home.join("projects")).expect("link");
    let path = dir.join("state").join(FILE);
    let marks = HistoryMarks::load(&path).expect("marks");
    let mut p = Portal::new(entries(48), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, &HistoryConfig::default())
        .with_history_marks(marks, Some(path))
        .with_exporter(
            Homes(vec![home.clone(), home.join("projects")]),
            dir.join("exports"),
        )
        .with_mode(Mode::History)
        .with_normal_start();
    let h = home.display();
    for target in [
        format!("{h}/agents/evil.md"),
        format!("{h}/projects/p/evil.md"),
        format!("{h}/nope/../agents/evil2.md"),
        // The store's real folder, written directly: caught by the store's own
        // guard, resolved on its own.
        other.join("p").join("direct.md").display().to_string(),
    ] {
        keys(&mut p, "E");
        type_path(&mut p, &target);
        assert!(p.overlay().is_none(), "{target}: refused, no card");
        let flash = p.flash().unwrap_or_default();
        assert!(
            flash.ends_with("that is in claude's own files: pick another place"),
            "{target}: {flash}"
        );
    }
    assert!(
        exported(&dotfiles).is_empty(),
        "nothing in the stowed folder"
    );
    assert!(
        exported(&other.join("p")).is_empty(),
        "nothing in the store"
    );
    // Refused before any folder is made: no `nope` left in the home.
    assert!(!home.join("nope").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_export_prompt_at_50_columns_names_the_folder() {
    let dir = scratch("folder50");
    let mut p = acting(&dir);
    keys(&mut p, "E");
    let line = draw(&mut p, 50, 24)
        .lines()
        .find(|l| l.contains("EXPORT"))
        .expect("mode line")
        .to_owned();
    assert!(line.contains("…/exports/"), "{line}");
    assert!(line.contains(".md"), "{line}");
    assert!(line.contains("esc cancel"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn dots_leave_a_home_as_written_but_a_link_then_dots_lands_where_the_kernel_does() {
    let dir = scratch("dotdot").canonicalize().expect("real");
    let home = dir.join(".claude");
    std::fs::create_dir_all(home.join("agents")).expect("dir");
    std::fs::create_dir_all(dir.join("x")).expect("dir");
    // `x/in` leads into the home: `x/in/../evil.md` is `.claude/evil.md`.
    std::os::unix::fs::symlink(home.join("agents"), dir.join("x").join("in")).expect("link");
    let path = dir.join("state").join(FILE);
    let marks = HistoryMarks::load(&path).expect("marks");
    let mut p = Portal::new(entries(48), FAKE_NOW)
        .with_history(FixedZone(0), WeekStart::Monday, &HistoryConfig::default())
        .with_history_marks(marks, Some(path))
        .with_exporter(Homes(vec![home.clone()]), dir.join("exports"))
        .with_mode(Mode::History)
        .with_normal_start();
    keys(&mut p, "E");
    type_path(&mut p, &format!("{}/x/in/../evil.md", dir.display()));
    let flash = p.flash().unwrap_or_default().to_owned();
    assert!(flash.ends_with("own files: pick another place"), "{flash}");
    assert!(!home.join("evil.md").exists());
    keys(&mut p, "E");
    type_path(&mut p, &format!("{}/.claude/../notes.md", dir.display()));
    let flash = p.flash().unwrap_or_default().to_owned();
    assert!(flash.starts_with("exported to"), "{flash}");
    assert!(dir.join("notes.md").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A conversation's agent is spelled out (`claude`) in a row 64 columns wide or more,
/// the list beside the preview at 120 included, and keeps the two-letter slot in a
/// narrow one, where the title needs the room.
#[test]
fn a_history_row_spells_the_agent_when_it_is_wide_enough() {
    let mut p = portal();
    let agent_cells = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| l.contains("claude") || l.contains(" cl "))
            .map(str::to_owned)
            .collect()
    };
    let wide = draw(&mut p, 120, 30);
    assert!(!agent_cells(&wide).is_empty(), "{wide}");
    assert!(
        agent_cells(&wide).iter().all(|l| l.contains("claude")),
        "{wide}"
    );
    let narrow = draw(&mut p, 50, 30);
    assert!(!narrow.contains("claude"), "{narrow}");
    assert!(narrow.contains(" cl "), "{narrow}");
}
