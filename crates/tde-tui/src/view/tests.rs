//! The portal drawn into a ratatui `TestBackend`, checked against the canvas boards:
//! Main and FinderWide (slim rows), FinderPhone (rich rows), StateHostsDown,
//! StateNoResults and StateFirstRun.

use crate::portal::MENU;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color as TuiColor;
use tde_adapters::fake::{FAKE_NOW, mockup_visits};
use tde_adapters::{Adapter, Fake};
use tde_core::{
    Detail, Graph, HostId, IconSet, Item, ItemId, LinkKind, Profile, ProfileFilter, Theme,
};

use super::*;
use crate::entry::Entries;
use crate::keys::Key;
use crate::rank::MemoryFrecency;

fn personal() -> Portal {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_frecency(MemoryFrecency::from_visits(mockup_visits()))
}

fn draw_buf(portal: &mut Portal, w: u16, h: u16) -> Buffer {
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal");
    t.draw(|f| {
        let area = f.area();
        render(portal, &look, area, f.buffer_mut());
    })
    .expect("draw");
    t.backend().buffer().clone()
}

fn lines(buf: &Buffer) -> Vec<String> {
    let a = buf.area;
    (0..a.height)
        .map(|y| (0..a.width).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

/// Whether a cell is on the selected fill: reverse video by default.
fn filled(c: &ratatui::buffer::Cell) -> bool {
    c.modifier.contains(Modifier::REVERSED)
}

fn draw(portal: &mut Portal, w: u16, h: u16) -> Vec<String> {
    lines(&draw_buf(portal, w, h))
}

fn line_with<'a>(screen: &'a [String], needle: &str) -> (usize, &'a str) {
    screen
        .iter()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .map(|(i, l)| (i, l.as_str()))
        .unwrap_or_else(|| panic!("no line with {needle:?} in\n{}", screen.join("\n")))
}

fn type_str(p: &mut Portal, s: &str) {
    for c in s.chars() {
        p.handle(Key::Char(c));
    }
}

/// The cell under the first char of `needle` on line `y`.
fn cell_at<'a>(
    buf: &'a Buffer,
    screen: &[String],
    y: usize,
    needle: &str,
) -> &'a ratatui::buffer::Cell {
    let col = screen[y]
        .chars()
        .position(|_| true)
        .and_then(|_| {
            let byte = screen[y].find(needle)?;
            Some(screen[y][..byte].chars().count())
        })
        .unwrap_or_else(|| panic!("{needle:?} not on line {y}"));
    let x = u16::try_from(col).expect("col");
    let y = u16::try_from(y).expect("row");
    &buf[(x, y)]
}

#[test]
fn tabs_show_every_mode_with_its_count() {
    let mut p = personal();
    let s = draw(&mut p, 80, 24);
    let (_, tabs) = line_with(&s, "All 10");
    for want in ["Sessions 5", "Agents 4", "Projects 4", "Bookmarks 4"] {
        assert!(tabs.contains(want), "{want} not in {tabs}");
    }
}

#[test]
fn narrow_tabs_use_glyphs_not_abbreviations() {
    // FinderPhone: "All 152  λ 118  □ 9 ...", review finding 10.
    let mut p = personal();
    let s = draw(&mut p, 50, 30);
    let (_, tabs) = line_with(&s, "All 10");
    for want in ["❯ 5", "◆ 4", "▣ 4", "★ 4"] {
        assert!(tabs.contains(want), "{want} not in {tabs}");
    }
    assert!(!tabs.contains("Sessions"));
}

#[test]
fn the_current_tab_is_underlined_and_follows_gt() {
    let mut p = personal();
    p.handle(Key::Esc);
    type_str(&mut p, "gt");
    let buf = draw_buf(&mut p, 80, 24);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "Sessions 5");
    let on = cell_at(&buf, &s, y, "Sessions");
    assert_eq!(on.fg, TuiColor::Magenta, "the accent");
    assert!(on.modifier.contains(Modifier::BOLD | Modifier::UNDERLINED));
    assert!(!filled(on), "a tab is not a selected row's fill");
    let off = cell_at(&buf, &s, y, "All");
    assert!(!off.modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn header_counts_hosts_and_only_shows_alerts_that_exist() {
    let mut p = personal();
    let s = draw(&mut p, 80, 24);
    assert!(s[0].starts_with("╭─ tde · portal "), "{}", s[0]);
    assert!(
        s[0].contains("4 hosts · 1 down · 1 loading · 1 need you ─╮"),
        "{}",
        s[0]
    );
    // The phone header drops the host count and the subtitle, keeps the alerts.
    let s = draw(&mut p, 50, 30);
    assert!(s[0].starts_with("╭─ tde ─"), "{}", s[0]);
    assert!(
        s[0].contains("1 down · 1 loading · 1 need you ─╮"),
        "{}",
        s[0]
    );
}

#[test]
fn opens_in_search_with_a_slash_prompt_and_a_mode_aware_line() {
    let mut p = personal();
    let s = draw(&mut p, 80, 24);
    let (_, search) = line_with(&s, "/ type to search…");
    assert!(search.contains("10 of 10"));
    let (_, mode) = line_with(&s, "INSERT");
    assert!(mode.contains("esc normal"));
    assert!(!mode.contains("gt gT tab"), "letters are typed in insert");

    p.handle(Key::Esc);
    let s = draw(&mut p, 80, 24);
    let (_, mode) = line_with(&s, "NORMAL");
    assert!(
        mode.contains("/ search") && mode.contains("gt gT tab"),
        "{mode}"
    );
    assert!(!mode.contains("esc normal"));
}

#[test]
fn slim_rows_are_one_line_with_word_host_and_age() {
    // Main board: `▌? λ api-refactor cl    blocked  host-b   2m`.
    let mut p = personal();
    p.preview = true;
    type_str(&mut p, "api");
    let s = draw(&mut p, 120, 24);
    let (y, row) = line_with(&s, "? ◆ api-refactor cl ");
    for want in ["blocked", "host-b", "2m"] {
        assert!(row.contains(want), "{want} not in {row}");
    }
    assert!(row.contains("r ?"), "bookmark key on the row: {row}");
    // The next line is another row, not a detail line.
    assert!(!s[y + 1].contains("cl ·"), "{}", s[y + 1]);
    let (_, done) = line_with(&s, "✓ ◆ api-docs-sync cl ");
    assert!(done.contains("done") && done.contains("host-a") && done.contains("9m"));
    // A conversation older than the live window shows once the query reaches it,
    // marked as ended.
    let (_, ended) = line_with(&s, "≡ api auth middleware");
    assert!(ended.contains("(ended 12m)"), "{ended}");
    assert!(!ended.contains("saved"), "{ended}");
}

#[test]
fn rich_rows_put_agent_host_and_state_on_a_second_line() {
    // FinderPhone: `✓ λ api-docs-sync   9m` / `cl · laptop · done` (the agent's two-cell slot).
    let mut p = personal();
    type_str(&mut p, "api");
    // The cursor's blocked agent shows its card inline: room for the rows below.
    let s = draw(&mut p, 50, 40);
    let (y, first) = line_with(&s, "✓ ◆ api-docs-sync");
    assert!(first.contains("9m"));
    assert!(!first.contains(" cl "), "agent moves to line two");
    assert!(s[y + 1].contains("cl · host-a · done"), "{}", s[y + 1]);
    let (y, _) = line_with(&s, "· ❯ api-ios-build");
    assert!(
        s[y + 1].contains("session · host-d · cached"),
        "{}",
        s[y + 1]
    );
    let (y, _) = line_with(&s, "? ◆ api-refactor");
    assert!(s[y + 1].contains("cl · host-b · blocked"));
    assert!(
        s[y + 2].contains("? Allow Bash: rm -rf dist/"),
        "{}",
        s[y + 2]
    );
}

#[test]
fn every_row_shows_its_host_label_local_or_remote() {
    for preview in [true, false] {
        let mut p = personal();
        p.preview = preview;
        let s = draw(&mut p, 120, 60);
        let rows: Vec<_> = p.visible().cloned().collect();
        assert!(
            rows.iter().any(|r| r.host.as_str() != "host-a"),
            "has remote rows"
        );
        for r in rows {
            let glyph = IconSet::Unicode.kind(r.kind);
            let (y, line) = line_with(&s, &format!("{glyph} {} ", r.name));
            let host_line = if preview { line } else { s[y + 1].as_str() };
            assert!(
                host_line.contains(r.host.as_str()),
                "{} (preview {preview}): no host in {host_line}",
                r.name
            );
        }
    }
}

/// Premise changed (was `more_agents_show_as_plus_n`): a collapsed row counts the
/// level beneath it, never its agents, so no `+N` shows whatever `more_agents` says.
#[test]
fn more_agents_do_not_show_as_plus_n() {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut entries = Entries::build(&g.view(ProfileFilter::only(Profile::Personal)));
    for r in &mut entries.rows {
        if r.name == "api-refactor" && r.row == crate::entry::RowKind::Session {
            r.more_agents = 2;
        }
    }
    let mut p = Portal::new(entries, FAKE_NOW);
    p.preview = true;
    let s = draw(&mut p, 120, 24);
    let (_, row) = line_with(&s, "api-refactor cl");
    assert!(!row.contains("+2"), "{row}");
    p.preview = false;
    let s = draw(&mut p, 80, 24);
    let (_, row) = line_with(&s, "cl · host-b · blocked");
    assert!(!row.contains("+2"), "{row}");
}

#[test]
fn state_glyphs_carry_their_theme_color_as_a_second_cue() {
    let mut p = personal();
    p.preview = true;
    // Off the first row: the selected row draws every text in `text.selected`.
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    let buf = draw_buf(&mut p, 120, 24);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "? ◆ api-refactor");
    // Decision 50: blocked is red.
    assert_eq!(cell_at(&buf, &s, y, "? ◆").fg, TuiColor::Red);
    let (y, _) = line_with(&s, "✓ ◆ api-docs-sync");
    assert_eq!(cell_at(&buf, &s, y, "✓").fg, TuiColor::Green);
}

#[test]
fn the_first_row_is_selected_with_a_bar_and_a_fill() {
    let mut p = personal();
    p.preview = true;
    let buf = draw_buf(&mut p, 120, 24);
    let s = lines(&buf);
    let (y, row) = line_with(&s, "▌");
    assert!(
        row.contains("api-refactor"),
        "blocked, pinned row first: {row}"
    );
    assert!(filled(cell_at(&buf, &s, y, "api-refactor")));
}

#[test]
fn typed_matches_are_highlighted_in_the_name() {
    let mut p = personal();
    p.preview = true;
    type_str(&mut p, "api");
    let buf = draw_buf(&mut p, 120, 24);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "fix api rate limits");
    assert_eq!(cell_at(&buf, &s, y, "api rate").fg, TuiColor::Magenta);
    assert_ne!(cell_at(&buf, &s, y, "fix").fg, TuiColor::Magenta);
}

/// The portal on the mockup with `host-d`'s cache last read `secs` before now.
fn with_cache_age(secs: Option<i64>) -> Portal {
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    for i in &mut items {
        if i.kind() == tde_core::EntityKind::Host && i.host == HostId::new("host-d") {
            i.changed_at = secs.map(|s| FAKE_NOW - s);
        }
    }
    let g = Graph::build(items).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
}

#[test]
fn the_hosts_down_banner_says_how_old_the_cache_is() {
    let s = draw(&mut with_cache_age(Some(7_300)), 100, 24);
    line_with(&s, "✗ 1 host unreachable · showing cache from 2h ago");
    // A cache with no time says nothing of its age.
    let s = draw(&mut with_cache_age(None), 100, 24);
    let (_, banner) = line_with(&s, "✗ 1 host unreachable · showing cache");
    assert!(!banner.contains(" from "), "{banner}");
}

#[test]
fn the_banner_names_each_host_with_its_age_when_several_are_down() {
    let down = [
        ("nas".to_owned(), Some(300_000 - 10_800)),
        ("vps".to_owned(), None),
        ("pi".to_owned(), Some(300_000 - 172_800)),
    ];
    assert_eq!(cache_ages(&down, 300_000), " (nas 3h ago, pi 2d ago)");
    // Nothing known of any: nothing said. One host with no time: nothing said.
    assert_eq!(
        cache_ages(&[("a".to_owned(), None), ("b".to_owned(), None)], 5),
        ""
    );
    assert_eq!(cache_ages(&[("a".to_owned(), None)], 5), "");
}

#[test]
fn hosts_down_board_shows_a_banner_and_dim_cached_rows() {
    let mut p = personal();
    p.preview = true;
    let buf = draw_buf(&mut p, 80, 24);
    let s = lines(&buf);
    line_with(&s, "✗ 1 host unreachable · showing cache");
    let (y, row) = line_with(&s, "· ❯ api-ios-build");
    assert!(row.contains("cached") && row.contains("host-d"), "{row}");
    let cell = cell_at(&buf, &s, y, "api-ios-build");
    assert_eq!(
        cell.fg,
        TuiColor::Indexed(247),
        "text.muted's grey, not ANSI 7"
    );
    let (y, _) = line_with(&s, "infra");
    assert_ne!(
        cell_at(&buf, &s, y, "infra").fg,
        TuiColor::Gray,
        "local stays normal"
    );
    line_with(&s, "◔ host-c: loading…");
}

#[test]
fn no_results_board_names_the_mode_and_offers_next_steps() {
    let mut p = personal();
    p.handle(Key::Esc);
    type_str(&mut p, "gt");
    p.handle(Key::Char('/'));
    type_str(&mut p, "xyzzy");
    let s = draw(&mut p, 80, 24);
    line_with(&s, "/ xyzzy");
    line_with(&s, "0 of 5");
    line_with(&s, "No session matches \"xyzzy\"");
    line_with(&s, "esc * search All instead (11 items)");
    line_with(&s, "C-u clear the query");
    line_with(&s, "esc P search Projects, to start a new session");
    line_with(&s, "◔ host-c is still loading. More may appear.");

    // In normal mode the capitals need no `esc`.
    p.handle(Key::Esc);
    let s = draw(&mut p, 80, 24);
    line_with(&s, "        * search All instead");
}

fn lone_host() -> Item {
    let h = HostId::new("host-a");
    Item::new(
        ItemId::host(&h),
        "host-a",
        h,
        Profile::Personal,
        Detail::host(true),
    )
}

#[test]
fn first_run_board_lists_what_is_missing() {
    let g = Graph::build([lone_host()]).expect("graph");
    let mut p = Portal::new(Entries::build(&g), FAKE_NOW);
    let s = draw(&mut p, 80, 24);
    assert!(s[0].contains(" 1 host ─╮"), "{}", s[0]);
    line_with(&s, "GETTING STARTED");
    line_with(&s, "★ No bookmarks yet.");
    line_with(
        &s,
        "⌂ Only this machine is known. Add hosts: tde host import ssh",
    );
    line_with(&s, "◫ No roots set.");
    line_with(&s, "◆ No agent hooks. Status needs them: tde setup claude");
    assert!(
        !s.iter().any(|l| l.contains("search Projects")),
        "nothing to search"
    );
}

#[test]
fn first_run_lines_hide_once_their_item_exists() {
    let h = HostId::new("host-a");
    let root = Item::new(
        ItemId::on_host(tde_core::EntityKind::Root, &h, "/path/to/src"),
        "/path/to/src",
        h.clone(),
        Profile::Personal,
        Detail::Root {
            path: "/path/to/src".to_owned(),
        },
    );
    let project = Item::new(
        ItemId::local_project(&h, "/path/to/src/notes"),
        "notes",
        h.clone(),
        Profile::Personal,
        Detail::Project { remote: None },
    )
    .child_of(&root.id);
    let bookmark = Item::new(
        ItemId::on_host(tde_core::EntityKind::Bookmark, &h, "n"),
        "notes",
        h,
        Profile::Personal,
        Detail::Bookmark { key: Some('n') },
    )
    .link(LinkKind::Bookmarked, &project.id);
    let g = Graph::build([lone_host(), root, project, bookmark]).expect("graph");
    let mut p = Portal::new(Entries::build(&g), FAKE_NOW);
    let s = draw(&mut p, 80, 24);
    line_with(&s, "GETTING STARTED");
    assert!(!s.iter().any(|l| l.contains("No bookmarks")));
    assert!(!s.iter().any(|l| l.contains("No roots")));
    line_with(&s, "Only this machine is known");
    line_with(&s, "n   ▣ notes");

    // The mockup has everything: no block at all.
    let s = draw(&mut personal(), 80, 24);
    assert!(!s.iter().any(|l| l.contains("GETTING STARTED")));
}

#[test]
fn a_tiny_window_does_not_panic() {
    let mut p = personal();
    let s = draw(&mut p, 10, 3);
    assert!(s[0].starts_with("tde: windo"));
}

/// Where `needle` starts on screen, as a cell position.
fn spot(screen: &[String], needle: &str) -> (u16, u16) {
    let (y, line) = line_with(screen, needle);
    let byte = line.find(needle).expect("found");
    let x = line[..byte].chars().count();
    (u16::try_from(x).expect("x"), u16::try_from(y).expect("y"))
}

#[test]
fn actions_menu_takes_the_preview_place_at_80_columns_and_wider() {
    let mut p = personal();
    p.handle(Key::Tab);
    for w in [80, 120, 180] {
        let s = draw(&mut p, w, 30);
        let (_, head) = line_with(&s, "ACTIONS · api-refactor");
        // The list stays on the left, in slim rows (the word sits on the row).
        assert!(head.contains("│ ACTIONS"), "{w}: {head}");
        let (_, row) = line_with(&s, "◆ api-refac");
        assert!(row.contains("blocked"), "{w}: {row}");
        for (k, _, label) in MENU {
            line_with(&s, &format!("{k}  {label}"));
        }
        let (_, mode) = line_with(&s, "j k move");
        assert!(mode.contains("esc back"), "{w}");
    }
}

#[test]
fn actions_menu_is_a_bottom_sheet_on_the_phone_with_the_row_still_visible() {
    let mut p = personal();
    p.handle(Key::Tab);
    let s = draw(&mut p, 50, 40);
    let (title, _) = line_with(&s, "actions · api-refactor");
    let (row, _) = line_with(&s, "▌r ? ◆ api-refactor");
    assert!(row < title, "the selected row stays above the sheet");
    // Two buttons a row, a blank line under each row.
    let (y, line) = line_with(&s, "s  switch");
    assert!(line.contains("n  new session"), "{line}");
    assert!(s[y + 1].trim_matches(['│', ' ']).is_empty(), "{}", s[y + 1]);
}

#[test]
fn menu_items_and_sheet_buttons_are_clickable() {
    let mut p = personal();
    p.handle(Key::Tab);
    let s = draw(&mut p, 120, 30);
    let (x, y) = spot(&s, "x  kill");
    p.click(x, y, false);
    assert!(
        matches!(p.overlay(), Some(Overlay::Confirm(_))),
        "{:?}",
        p.overlay()
    );
    // The kill card's buttons, then the sheet's two-line buttons.
    let s = draw(&mut p, 50, 30);
    let (x, y) = spot(&s, "n  cancel");
    p.click(x, y + 1, false);
    assert_eq!(p.overlay(), None, "the line under a button is part of it");
    p.handle(Key::Tab);
    let s = draw(&mut p, 50, 40);
    let (x, y) = spot(&s, "r  rename");
    p.click(x + 3, y, false);
    assert!(matches!(p.overlay(), Some(Overlay::Prompt { .. })));
}

#[test]
fn tabs_and_rows_are_clickable() {
    let mut p = personal();
    let s = draw(&mut p, 120, 30);
    let (x, y) = spot(&s, "Projects");
    p.click(x, y, false);
    assert_eq!(p.mode(), Mode::Projects);
    let s = draw(&mut p, 120, 30);
    let (x, y) = spot(&s, "notes");
    p.click(x, y, false);
    assert_eq!(
        p.visible().nth(p.cursor()).map(|e| e.name.as_str()),
        Some("notes")
    );
    let s = draw(&mut p, 120, 30);
    let (_, line) = line_with(&s, "notes");
    assert!(line.contains('▌'), "the clicked row is selected: {line}");
}

#[test]
fn which_key_lists_what_follows_a_pending_key() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char('g'));
    let s = draw(&mut p, 80, 24);
    line_with(&s, "g … ");
    line_with(&s, "g   first row");
    let (_, mode) = line_with(&s, "NORMAL");
    assert!(mode.contains("esc cancel"), "{mode}");
    p.handle(Key::Esc);
    // `'` lists the marks to jump to.
    p.handle(Key::Char('\''));
    let s = draw(&mut p, 80, 24);
    line_with(&s, "r   api-refactor");
    p.handle(Key::Esc);
    let s = draw(&mut p, 80, 24);
    assert!(
        !s.iter().any(|l| l.contains("first row")),
        "hints go with the key"
    );
}

#[test]
fn help_menu_lists_keys_by_group_and_filters() {
    let mut p = personal().with_mux_keys(vec![tde_core::MuxKey {
        mux: "tmux".to_owned(),
        keys: "C-b c".to_owned(),
        action: "new-window".to_owned(),
    }]);
    p.handle(Key::Esc);
    p.handle(Key::Char('?'));
    let s = draw(&mut p, 80, 24);
    line_with(&s, "TDE · ACTIONS");
    line_with(&s, "type to filter…");
    for c in "window".chars() {
        p.handle(Key::Char(c));
    }
    let s = draw(&mut p, 80, 24);
    line_with(&s, "TMUX");
    line_with(&s, "C-b c");
    line_with(&s, "1 of");
}

#[test]
fn visual_and_selected_rows_are_marked_and_counted() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char('v'));
    p.handle(Key::Char('j'));
    let s = draw(&mut p, 80, 24);
    line_with(&s, "2 selected");
    let (_, mode) = line_with(&s, "VISUAL");
    assert!(mode.contains("space keep"), "{mode}");
    // Both rows carry the mark on every line of the row.
    line_with(&s, "│ ●r ? ◆ api-refactor");
    // The cursor's row keeps `▌` and shows `●` beside the mark.
    line_with(&s, "│ ▌a●  ▣ api");
    assert!(!s.iter().any(|l| l.starts_with("│ ●d")), "{}", s.join("\n"));
}

#[test]
fn the_cursor_row_scrolls_into_view() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char('G'));
    let s = draw(&mut p, 50, 20);
    let last = p.visible().last().map(|e| e.name.clone()).expect("rows");
    let (_, line) = line_with(&s, &last);
    assert!(line.contains('▌'), "{}", s.join("\n"));
    p.handle(Key::Char('g'));
    p.handle(Key::Char('g'));
    let s = draw(&mut p, 50, 20);
    line_with(&s, "▌r ? ◆ api-refactor");
}

#[test]
fn prompts_edit_in_the_mode_line_with_the_cursor_there() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char(':'));
    for c in "mode".chars() {
        p.handle(Key::Char(c));
    }
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let mut t = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    let mut at = None;
    t.draw(|f| at = render(&mut p, &look, f.area(), f.buffer_mut()))
        .expect("draw");
    let s = lines(t.backend().buffer());
    let (y, line) = line_with(&s, " :  mode");
    assert_eq!(at.map(|(_, y)| usize::from(y)), Some(y), "{line}");
}

#[test]
fn selected_rows_mark_with_the_selection_token_and_a_bold_underlined_name_not_a_color() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char('v'));
    p.handle(Key::Char('j'));
    let buf = draw_buf(&mut p, 80, 30);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "│ ●r ? ◆ api-refactor");
    let dot = cell_at(&buf, &s, y, "●");
    assert_eq!(dot.fg, TuiColor::Reset, "foreground, not accent");
    assert!(dot.modifier.contains(Modifier::BOLD));
    let name = cell_at(&buf, &s, y, "api-refactor");
    assert!(
        name.modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED)
    );
    // The cursor's row shows both marks and keeps the fill; on the fill every
    // text is `text.selected`, the bar included.
    let (y, _) = line_with(&s, "│ ▌a●");
    assert_eq!(cell_at(&buf, &s, y, "▌").fg, TuiColor::Reset);
    assert_eq!(cell_at(&buf, &s, y, "●").fg, TuiColor::Reset);
    assert!(filled(cell_at(&buf, &s, y, "api")));
    // An unselected row has neither.
    let (y, _) = line_with(&s, "api-docs-sync");
    assert!(!s[y].contains('●'));
    assert!(
        !cell_at(&buf, &s, y, "api-docs-sync")
            .modifier
            .contains(Modifier::UNDERLINED)
    );
}

#[test]
fn the_cursor_row_lifts_dim_text_to_the_full_foreground() {
    let mut p = personal();
    p.preview = true;
    let buf = draw_buf(&mut p, 120, 24);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "▌");
    let cell = cell_at(&buf, &s, y, "cl ");
    assert!(!cell.modifier.contains(Modifier::DIM), "{cell:?}");
    assert_ne!(cell.fg, TuiColor::Indexed(247), "{cell:?}");
    // Off the cursor row the same kind of text is muted.
    let (y, _) = line_with(&s, "api-ios-build");
    assert_eq!(
        cell_at(&buf, &s, y, "api-ios-build").fg,
        TuiColor::Indexed(247)
    );
}

#[test]
fn the_bookmarks_pane_shows_beside_the_results_when_it_is_on_and_wide() {
    let mut p = personal().with_bookmarks_pane(BookmarksPane::Auto);
    let wide = draw(&mut p, 120, 30);
    let (_, title) = line_with(&wide, "BOOKMARKS");
    assert!(title.contains(" │ "), "beside the results: {title}");
    // The same bookmarks, each with its jump key: the bare letter, as in the rows.
    assert!(wide.iter().any(|l| l.contains("│ a ▣ api")), "{wide:?}");
    // Too narrow: the results keep the room.
    let narrow = draw(&mut p, 90, 30);
    assert!(!narrow.iter().any(|l| l.contains("BOOKMARKS")));
}

/// A bookmark's mark letter is in its row only while the bookmarks pane, which lists
/// it, is not beside the results, and it is the bare letter in both (decision 31).
#[test]
fn a_rows_mark_letter_shows_only_when_the_bookmarks_pane_is_hidden() {
    let mut hidden = personal().with_bookmarks_pane(BookmarksPane::Hide);
    let s = draw(&mut hidden, 120, 30);
    let (_, line) = line_with(&s, "▣ api");
    assert!(
        line.trim_start_matches(['│', ' ']).starts_with("a "),
        "the letter leads the row: {line}"
    );
    assert!(!s.iter().any(|l| l.contains("'a")), "no quote anywhere");

    let mut shown = personal().with_bookmarks_pane(BookmarksPane::Auto);
    let s = draw(&mut shown, 120, 30);
    // The pane's cell and the list's cell of the same screen line.
    let cells: Vec<Vec<&str>> = s
        .iter()
        .map(|l| l.split(" │ ").collect::<Vec<_>>())
        .filter(|c| c.len() >= 2 && c[1].contains("▣ api"))
        .collect();
    assert!(!cells.is_empty(), "the list has the project: {s:?}");
    for c in &cells {
        assert!(
            !c[1].trim_start_matches(['▌', ' ']).starts_with("a "),
            "the pane lists the letter, so the row does not: {c:?}"
        );
    }
}

#[test]
fn the_pane_is_off_when_hidden_and_in_the_bookmarks_mode() {
    let mut hidden = personal().with_bookmarks_pane(BookmarksPane::Hide);
    assert!(
        !draw(&mut hidden, 120, 30)
            .iter()
            .any(|l| l.contains("BOOKMARKS"))
    );
    let mut list = personal()
        .with_bookmarks_pane(BookmarksPane::Auto)
        .with_mode(Mode::Bookmarks);
    assert!(
        !draw(&mut list, 120, 30)
            .iter()
            .any(|l| l.contains("BOOKMARKS"))
    );
    // The default portal has no pane either.
    assert!(
        !draw(&mut personal(), 120, 30)
            .iter()
            .any(|l| l.contains("BOOKMARKS"))
    );
}

/// Draw until `want` shows: a preview is read on a worker thread.
fn draw_until(p: &mut Portal, want: &str) -> Vec<String> {
    let mut screen = draw(p, 120, 30);
    for _ in 0..200 {
        if screen.iter().any(|l| l.contains(want)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        screen = draw(p, 120, 30);
    }
    screen
}

#[derive(Debug)]
struct Stalled;
impl crate::preview::Previews for Stalled {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        std::thread::sleep(std::time::Duration::from_millis(600));
        tde_core::ProjectPreview::default()
    }
}

#[test]
fn a_slow_preview_draws_loading_at_once_and_never_blocks_the_draw() {
    let mut p = personal().with_previews(Stalled);
    on_project(&mut p);
    let start = std::time::Instant::now();
    let screen = draw(&mut p, 120, 30);
    assert!(
        start.elapsed() < std::time::Duration::from_millis(400),
        "the draw waited"
    );
    line_with(&screen, "Loading…");
    assert!(p.preview_busy());
    // Moving on is as quick, and the old row's answer is not shown for the new one.
    p.handle(Key::Char('j'));
    let start = std::time::Instant::now();
    let screen = draw(&mut p, 120, 30);
    assert!(start.elapsed() < std::time::Duration::from_millis(400));
    line_with(&screen, "Loading…");
}

fn on_project(p: &mut Portal) {
    p.handle(Key::Esc);
    while !matches!(
        p.visible().nth(p.cursor()).map(|e| e.row),
        Some(crate::entry::RowKind::Project)
    ) {
        p.handle(Key::Char('j'));
    }
}

#[test]
fn a_project_row_shows_its_vcs_summary_then_the_readme_head() {
    let mut p = personal().with_previews(crate::preview::SamplePreviews);
    on_project(&mut p);
    let screen = draw_until(&mut p, "main · ↑2 ↓0 · 3 changed");
    let (summary, _) = line_with(&screen, "main · ↑2 ↓0 · 3 changed");
    let (title, _) = line_with(&screen, "PROJECT");
    let (readme, _) = line_with(&screen, "A sample project for the screenshots.");
    assert!(title < summary && summary < readme, "{}", screen.join("\n"));
}

#[test]
fn the_preview_needs_a_project_row_a_source_and_room() {
    let mut p = personal().with_previews(crate::preview::SamplePreviews);
    // A session row: its own preview, not a project's.
    p.handle(Key::Esc);
    let screen = draw(&mut p, 120, 30);
    assert!(
        screen.iter().all(|l| !l.contains("PROJECT ·")),
        "{}",
        screen.join("\n")
    );
    // No source.
    let mut bare = personal();
    on_project(&mut bare);
    let screen = draw(&mut bare, 120, 30);
    assert!(screen.iter().all(|l| !l.contains("PROJECT ·")));
    // A phone: no preview at all (decision 34); 80 columns has it on top.
    on_project(&mut p);
    let screen = draw(&mut p, 50, 30);
    assert!(screen.iter().all(|l| !l.contains("PROJECT ·")));
    let screen = draw_until_at(&mut p, "PROJECT ·", 80);
    line_with(&screen, "PROJECT ·");
}

/// [`draw_until`] at another width.
fn draw_until_at(p: &mut Portal, want: &str, w: u16) -> Vec<String> {
    let mut screen = draw(p, w, 30);
    for _ in 0..200 {
        if screen.iter().any(|l| l.contains(want)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        screen = draw(p, w, 30);
    }
    screen
}

fn draw_with(portal: &mut Portal, look: &Look, w: u16, h: u16) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("terminal");
    t.draw(|f| {
        let area = f.area();
        render(portal, look, area, f.buffer_mut());
    })
    .expect("draw");
    t.backend().buffer().clone()
}

/// The row of `needle` drawn with labels and with logos: the logo's two
/// placeholder cells sit where the label was, and nothing after them moves.
#[test]
fn logos_take_the_labels_two_cells_and_columns_never_shift() {
    use crate::graphics::{Slots, id_color, placeholder_cells};
    let id = 0x0200_0011;
    let text = Look::new(Theme::default(), IconSet::Unicode);
    let logo = text
        .clone()
        .with_slots(Slots::new(vec![("claude".to_owned(), id)]));
    for (preview, w) in [(true, 120), (false, 50)] {
        let mut p = personal();
        p.preview = preview;
        type_str(&mut p, "api");
        let a = draw_with(&mut p, &text, w, 30);
        let b = draw_with(&mut p, &logo, w, 30);
        let (sa, sb) = (lines(&a), lines(&b));
        // Slim rows put the slot after the name; rich rows start line two with it.
        let (y, at) = if preview {
            let (y, l) = line_with(&sa, "api-refactor cl ");
            (
                y,
                l.find("cl ").map(|b| l[..b].chars().count()).expect("cl"),
            )
        } else {
            let (y, _) = line_with(&sa, "? ◆ api-refactor");
            let l = &sa[y + 1];
            (
                y + 1,
                l.find("cl ·").map(|b| l[..b].chars().count()).expect("cl"),
            )
        };
        let (x, yy) = (u16::try_from(at).expect("x"), u16::try_from(y).expect("y"));
        let cells = placeholder_cells(id);
        for (i, want) in cells.iter().enumerate() {
            let c = &b[(x + u16::try_from(i).expect("i"), yy)];
            assert_eq!(c.symbol(), want, "cell {i} of the slot, preview={preview}");
            assert_eq!(c.fg, id_color(id));
        }
        // Everything right of the slot is where it was.
        let rest = |buf: &Buffer| -> String {
            (x + 2..buf.area.width)
                .map(|c| buf[(c, yy)].symbol())
                .collect()
        };
        assert_eq!(rest(&a), rest(&b), "preview={preview}");
        // Agents without a logo keep their label.
        let (_, other) = line_with(&sb, "api-gateway-tests");
        if preview {
            assert!(other.contains("api-gateway-tests pi "), "{other}");
        }
    }
}

/// The Agents list is what is live: running agents, and conversations that ended
/// within the window. Older ones are found by typing (decision 58).
#[test]
fn agents_lists_the_live_and_just_ended_and_hides_old_conversations() {
    let mut p = personal().with_mode(Mode::Agents);
    // Tall enough to list every row: ended ones rank after the working ones.
    let s = draw(&mut p, 100, 40);
    let screen = s.join("\n");
    assert!(
        screen.contains("api auth middleware (ended 12m)"),
        "{screen}"
    );
    assert!(!screen.contains("billing refactor plan"), "{screen}");
    assert!(!screen.contains("fix api rate limits"), "{screen}");
    // The header counts what is running and what ended. Premise changed
    // (tde-rollup-needs-input-only): a host still loading is a cache, as in the nav,
    // so its working agent is not running.
    assert!(
        s[0].contains("1 running, 1 done, 1 ended 12m ago"),
        "{}",
        s[0]
    );
}

#[test]
fn typed_search_in_agents_reaches_old_conversations() {
    let mut p = personal().with_mode(Mode::Agents);
    type_str(&mut p, "rate limits");
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(s.contains("fix api rate limits (ended 5d)"), "{s}");
    // The count is the whole mode while a query is typed, not what the list shows.
    assert!(p.count(Mode::Agents) >= p.shown());
}

/// A search on the Agents tab reaches saved conversations, so the search line says
/// how many matches have ended, in the warning colour (tde-agents-search-scope). With
/// no query, or nothing ended among the matches, it says nothing.
#[test]
fn an_agents_search_says_how_many_matches_ended_in_the_warning_colour() {
    let mut p = personal().with_mode(Mode::Agents);
    let buf = draw_buf(&mut p, 100, 24);
    let s = lines(&buf);
    assert!(
        !s.join("\n").contains(" ended · "),
        "no hint without a query"
    );

    type_str(&mut p, "api");
    let buf = draw_buf(&mut p, 100, 24);
    let s = lines(&buf);
    let ended = p.visible().filter(|e| e.ended()).count();
    assert!(ended >= 2, "the query reaches old conversations: {ended}");
    let hint = format!("{ended} ended · ");
    let (y, _) = line_with(&s, &hint);
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let want = look.warn().fg.expect("the warning colour");
    assert_eq!(cell_at(&buf, &s, y, &hint).fg, want);
    assert_ne!(
        cell_at(&buf, &s, y, " of ").fg,
        want,
        "the count after it keeps the muted colour"
    );

    // A query that matches only a running agent has nothing to say.
    let mut q = personal().with_mode(Mode::Agents);
    type_str(&mut q, "zzzz-no-match");
    let s = lines(&draw_buf(&mut q, 100, 24));
    assert!(!s.join("\n").contains(" ended · "));
}

#[test]
fn a_zero_live_window_lists_running_agents_only() {
    let mut p = personal().with_mode(Mode::Agents).with_live_window(0);
    let s = draw(&mut p, 100, 24);
    let screen = s.join("\n");
    assert!(!screen.contains("api auth middleware"), "{screen}");
    assert!(
        s[0].contains("running") && !s[0].contains("ended"),
        "{}",
        s[0]
    );
}

#[test]
fn all_hides_old_conversations_too_until_a_query_matches() {
    let mut p = personal();
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(!s.contains("fix api rate limits"), "{s}");
    type_str(&mut p, "rate limits");
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(s.contains("fix api rate limits"), "{s}");
}

#[test]
fn an_old_bookmarked_conversation_counts_in_the_bookmarks_tab() {
    let mut g = Fake::mockup().snapshot().expect("snapshot");
    let old = g
        .iter()
        .find(|i| i.name == "fix api rate limits")
        .expect("old conversation")
        .id
        .clone();
    let h = HostId::new("host-b");
    g.push(
        Item::new(
            ItemId::on_host(tde_core::EntityKind::Bookmark, &h, "z"),
            "z",
            h,
            Profile::Personal,
            Detail::Bookmark { key: Some('z') },
        )
        .link(LinkKind::Bookmarked, &old),
    );
    let graph = Graph::build(g).expect("graph");
    let mut p = Portal::new(
        Entries::build(&graph.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_mode(Mode::Bookmarks);
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(s.contains("fix api rate limits"), "{s}");
    p.handle(Key::Esc);
    type_str(&mut p, "gTgTgTgT");
    assert_eq!(p.mode(), Mode::All);
    assert!(
        draw(&mut p, 100, 24)
            .join("\n")
            .contains("fix api rate limits")
    );
}

#[test]
fn a_ticking_portal_ages_ended_conversations_out_of_the_window() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    let clock = Arc::new(AtomicI64::new(FAKE_NOW));
    let c = Arc::clone(&clock);
    let mut p = personal()
        .with_mode(Mode::Agents)
        .with_clock(move || c.load(Ordering::Relaxed));
    assert!(p.ticking());
    assert!(!p.tick(), "no time passed");
    let s = draw(&mut p, 100, 40).join("\n");
    assert!(s.contains("api auth middleware (ended 12m)"), "{s}");
    clock.store(FAKE_NOW + 10 * 60, Ordering::Relaxed);
    assert!(p.tick());
    let s = draw(&mut p, 100, 40).join("\n");
    assert!(s.contains("api auth middleware (ended 22m)"), "{s}");
    clock.store(FAKE_NOW + 2 * 3600, Ordering::Relaxed);
    assert!(p.tick());
    let s = draw(&mut p, 100, 40).join("\n");
    assert!(!s.contains("api auth middleware"), "aged out: {s}");
}

/// A portal in Agents with a clock the test moves, the cursor on `name`.
fn agents_on(name: &str) -> (Portal, std::sync::Arc<std::sync::atomic::AtomicI64>) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    let clock = Arc::new(AtomicI64::new(FAKE_NOW));
    let c = Arc::clone(&clock);
    let mut p = personal()
        .with_mode(Mode::Agents)
        .with_clock(move || c.load(Ordering::Relaxed));
    p.handle(Key::Esc);
    let at = p
        .visible()
        .position(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
    for _ in 0..at {
        p.handle(Key::Char('j'));
    }
    (p, clock)
}

fn selected_names(p: &Portal) -> Vec<String> {
    p.visible()
        .enumerate()
        .filter(|(i, _)| p.is_selected(*i))
        .map(|(_, e)| e.name.clone())
        .collect()
}

#[test]
fn a_tick_keeps_the_visual_range_on_its_rows_when_a_row_above_ages_out() {
    let (mut p, clock) = agents_on("api auth middleware");
    // Anchor below the row that will age out. Ended rows rank after running ones, so
    // the ended row needs one still below it: a done agent already seen is in the
    // frecency tier with it.
    let seen: std::collections::HashSet<_> = p
        .visible()
        .filter(|e| e.name == "api-docs-sync")
        .map(|e| e.viewed_key().clone())
        .collect();
    p.set_viewed(seen);
    p.handle(Key::Esc);
    let at = p
        .visible()
        .position(|e| e.name == "api auth middleware")
        .expect("listed");
    assert!(at + 1 < p.visible().count(), "a row below the ended one");
    while p.cursor() < at {
        p.handle(Key::Char('j'));
    }
    p.handle(Key::Char('j'));
    let anchor = p.visible().nth(p.cursor()).expect("row").name.clone();
    p.handle(Key::Char('v'));
    assert_eq!(selected_names(&p), std::slice::from_ref(&anchor));
    clock.store(FAKE_NOW + 2 * 3600, std::sync::atomic::Ordering::Relaxed);
    assert!(p.tick());
    assert!(p.visible().all(|e| e.name != "api auth middleware"));
    assert_eq!(p.input(), InputMode::Visual);
    assert_eq!(selected_names(&p), [anchor]);
}

#[test]
fn a_tick_that_ages_out_the_visual_anchor_ends_visual_mode_and_says_so() {
    let (mut p, clock) = agents_on("api auth middleware");
    p.handle(Key::Char('v'));
    assert_eq!(p.input(), InputMode::Visual);
    clock.store(FAKE_NOW + 2 * 3600, std::sync::atomic::Ordering::Relaxed);
    assert!(p.tick());
    assert_eq!(p.input(), InputMode::Normal);
    assert!(
        p.flash().is_some_and(|f| f.contains("visual")),
        "{:?}",
        p.flash()
    );
    assert!(selected_names(&p).len() <= 1);
}

#[test]
fn an_old_bookmarked_conversation_stays_out_of_agents_and_its_header() {
    let mut g = Fake::mockup().snapshot().expect("snapshot");
    let old = g
        .iter()
        .find(|i| i.name == "fix api rate limits")
        .expect("old conversation")
        .id
        .clone();
    let h = HostId::new("host-b");
    g.push(
        Item::new(
            ItemId::on_host(tde_core::EntityKind::Bookmark, &h, "z"),
            "z",
            h,
            Profile::Personal,
            Detail::Bookmark { key: Some('z') },
        )
        .link(LinkKind::Bookmarked, &old),
    );
    let graph = Graph::build(g).expect("graph");
    let mut p = Portal::new(
        Entries::build(&graph.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_mode(Mode::Agents);
    let s = draw(&mut p, 100, 24);
    let screen = s.join("\n");
    // The results column; the bookmarks pane on the right may still name it.
    assert!(
        p.visible().all(|e| e.name != "fix api rate limits"),
        "{screen}"
    );
    assert!(s[0].contains(", 1 ended 12m ago"), "{}", s[0]);
    assert!(screen.contains("Agents 4"), "{screen}");
}

/// A portal with the sample previews and this `preview:` config.
fn previewing(config: tde_core::PreviewConfig) -> Portal {
    personal()
        .with_previews(crate::preview::SamplePreviews)
        .with_preview_config(config)
}

/// Draw at `w` x `h` until `want` shows: previews are read on a worker thread.
fn draw_until_wh(p: &mut Portal, want: &str, w: u16, h: u16) -> Vec<String> {
    let mut screen = draw(p, w, h);
    for _ in 0..200 {
        if screen.iter().any(|l| l.contains(want)) {
            return screen;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        screen = draw(p, w, h);
    }
    panic!("{want:?} never showed:\n{}", screen.join("\n"));
}

#[test]
fn rows_with_the_preview_on_top_put_the_search_line_under_it() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    let mut at = None;
    let look = Look::new(Theme::default(), IconSet::Unicode);
    let mut screen = Vec::new();
    for _ in 0..200 {
        let mut t = Terminal::new(TestBackend::new(120, 32)).expect("terminal");
        t.draw(|f| at = render(&mut p, &look, f.area(), f.buffer_mut()))
            .expect("draw");
        screen = lines(t.backend().buffer());
        if screen.iter().any(|l| l.contains("rm -rf dist/")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (title, _) = line_with(&screen, "SESSION · api-refactor");
    let (search, _) = line_with(&screen, "/ type to search…");
    let (row, line) = line_with(&screen, "▌r ? ◆ api-refactor ");
    assert!(title < search && search < row, "{}", screen.join("\n"));
    // The preview is the full width: no divider on its lines.
    assert!(!screen[title].contains(" │ "), "{}", screen[title]);
    // Slim rows while it shows.
    assert!(
        line.contains("blocked") && line.contains("host-b"),
        "{line}"
    );
    // The insert cursor follows the search line.
    assert_eq!(at.map(|(_, y)| usize::from(y)), Some(search));
}

#[test]
fn rows_with_the_preview_at_the_bottom_keep_the_search_line_on_top() {
    let mut p = previewing(tde_core::PreviewConfig {
        layout: tde_core::PreviewLayout::Rows,
        position: tde_core::PreviewPosition::Bottom,
        ..tde_core::PreviewConfig::default()
    });
    let screen = draw_until_wh(&mut p, "rm -rf dist/", 120, 32);
    let (search, _) = line_with(&screen, "/ type to search…");
    let (row, _) = line_with(&screen, "? ◆ api-refactor ");
    let (title, _) = line_with(&screen, "SESSION · api-refactor");
    assert_eq!(search, 3);
    assert!(row < title, "{}", screen.join("\n"));
}

#[test]
fn columns_at_180_put_the_preview_beside_the_results() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    let screen = draw_until_wh(&mut p, "rm -rf dist/", 180, 32);
    let (title, line) = line_with(&screen, "SESSION · api-refactor");
    assert!(line.contains(" │ "), "beside: {line}");
    let (row, _) = line_with(&screen, "api-refactor ");
    assert!(row >= title.saturating_sub(4), "{}", screen.join("\n"));
    // Wide enough for the ended note in full.
    line_with(&screen, "(ended 12m)");
    let (search, _) = line_with(&screen, "/ type to search…");
    assert_eq!(search, 3);
}

#[test]
fn c_slash_hides_the_preview_and_the_rows_turn_rich() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    draw_until_wh(&mut p, "rm -rf dist/", 120, 32);
    p.handle(Key::Ctrl('/'));
    let screen = draw(&mut p, 120, 32);
    assert!(
        screen.iter().all(|l| !l.contains("SESSION ·")),
        "{}",
        screen.join("\n")
    );
    let (y, _) = line_with(&screen, "? ◆ api-refactor");
    assert!(
        screen[y + 1].contains("cl · host-b · blocked"),
        "{}",
        screen[y + 1]
    );
    line_with(&screen, "preview hidden");
    // And back.
    p.handle(Key::Ctrl('/'));
    draw_until_wh(&mut p, "SESSION · api-refactor", 120, 32);
    // `preview.show: false` opens without it.
    let mut off = previewing(tde_core::PreviewConfig {
        show: false,
        ..tde_core::PreviewConfig::default()
    });
    assert!(
        draw(&mut off, 120, 32)
            .iter()
            .all(|l| !l.contains("SESSION ·"))
    );
}

#[test]
fn an_agent_preview_shows_its_state_message_time_in_state_and_screen() {
    let mut p = previewing(tde_core::PreviewConfig::default()).with_mode(Mode::Agents);
    let screen = draw_until_wh(&mut p, "Allow this command?", 120, 32);
    // The header adds what the slim row leaves out: the agent's full name and its
    // message. State, host and age are on the row beside it, once.
    let (_, head) = line_with(&screen, "AGENT · api-refactor · claude");
    assert!(!head.contains("host-b"), "{head}");
    // Blocked: its card, the question and the choices read off its screen.
    line_with(&screen, "? Allow Bash: rm -rf dist/");
    line_with(&screen, "1 Yes   2 Always (2×)   3 No");
    let (_, row) = line_with(&screen, "? ◆ api-refactor ");
    assert!(row.contains("blocked") && row.contains("host-b") && row.contains("2m"));
    assert!(
        !row.contains(" cl "),
        "no agent tag beside the preview: {row}"
    );
}

#[test]
fn a_session_preview_lists_its_panes_with_status_markers() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    let screen = draw_until_wh(&mut p, "Allow this command?", 120, 32);
    // The agent by its full name; no internal pane id (`%1`, `1`) when it has one.
    // The state is the glyph; its word is on the row beside the preview.
    let (_, pane) = line_with(&screen, "  ? claude");
    assert!(!pane.contains(" 1 ") && !pane.contains("blocked"), "{pane}");
}

#[test]
fn a_cached_rows_preview_reads_nothing_live() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    type_str(&mut p, "ios");
    let screen = draw(&mut p, 120, 32);
    line_with(&screen, "host-d is down: nothing live to show.");
}

/// A host still loading is a cache too, and its preview says so, not `down`.
#[test]
fn a_loading_hosts_preview_says_still_loading() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    type_str(&mut p, "gateway");
    let screen = draw(&mut p, 120, 32);
    line_with(&screen, "host-c is still loading: nothing live to show.");
}

#[test]
fn a_click_on_a_row_under_a_top_preview_lands_on_that_row() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    p.handle(Key::Esc);
    let screen = draw_until_wh(&mut p, "rm -rf dist/", 120, 32);
    let (y, _) = line_with(&screen, "api-docs-sync ");
    let want = p
        .visible()
        .position(|e| e.name == "api-docs-sync")
        .expect("row");
    p.click(40, u16::try_from(y).expect("y"), false);
    assert_eq!(p.cursor(), want);
    // A click on the preview hits nothing.
    let (ty, _) = line_with(&screen, "SESSION ·");
    p.click(40, u16::try_from(ty).expect("y"), false);
    assert_eq!(p.cursor(), want);
}

#[derive(Debug)]
struct Commands;
impl crate::preview::Previews for Commands {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        tde_core::ProjectPreview::default()
    }
    fn command(&self, argv: &[String]) -> Result<String, String> {
        Ok(format!("\u{1b}[32mran\u{1b}[0m {}", argv.join(" ")))
    }
}

#[test]
fn a_command_override_replaces_the_kinds_preview_through_the_renderer() {
    let config = tde_core::PreviewConfig {
        session: tde_core::KindPreview {
            command: Some(vec![
                "show".to_owned(),
                "{name}".to_owned(),
                "on {host}".to_owned(),
            ]),
        },
        ..tde_core::PreviewConfig::default()
    };
    let mut p = personal()
        .with_previews(Commands)
        .with_preview_config(config);
    let buf = {
        let mut screen = draw(&mut p, 120, 32);
        for _ in 0..200 {
            if screen.iter().any(|l| l.contains("ran show")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            screen = draw(&mut p, 120, 32);
        }
        draw_buf(&mut p, 120, 32)
    };
    let s = lines(&buf);
    // One argument each: `on host-b` stays one.
    let (y, _) = line_with(&s, "ran show api-refactor on host-b");
    assert_eq!(cell_at(&buf, &s, y, "ran").fg, TuiColor::Green);
}

#[test]
fn the_selected_row_draws_muted_and_status_text_in_text_selected() {
    let mut p = personal();
    let buf = draw_buf(&mut p, 50, 30);
    let s = lines(&buf);
    // The cursor's rich row: `cl · host-b · blocked`, then what it is blocked on.
    // The default fill is reverse video of the terminal's own colors: no palette
    // color on it, nothing dim.
    let (y, _) = line_with(&s, "cl · host-b · blocked");
    for needle in ["host-b", "blocked", "·"] {
        let c = cell_at(&buf, &s, y, needle);
        assert_eq!(
            (c.fg, c.bg),
            (TuiColor::Reset, TuiColor::Reset),
            "{needle}: the terminal's colors, not red or dim"
        );
        assert!(filled(c), "{needle}");
        assert!(!c.modifier.contains(Modifier::DIM), "{needle}");
    }
    // A palette fill takes `text.selected` as the text, never ANSI 7 assumed grey.
    let look = Look::new(
        Theme {
            bg_selected: tde_core::Color::Ansi(4),
            text_selected: tde_core::Color::Ansi(15),
            ..Theme::default()
        },
        IconSet::Unicode,
    );
    let buf = draw_with(&mut p, &look, 50, 30);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "cl · host-b · blocked");
    assert_eq!(cell_at(&buf, &s, y, "blocked").fg, TuiColor::White);
    // Off the selection the status keeps its color.
    let (y, _) = line_with(&s, "cl · host-a · done");
    assert_eq!(cell_at(&buf, &s, y, "done").fg, TuiColor::Green);
    // The active mode tab is not on the fill: it keeps the accent.
    let (y, _) = line_with(&s, "All 10");
    assert_eq!(cell_at(&buf, &s, y, "All").fg, TuiColor::Magenta);
}

#[test]
fn a_tint_fill_keeps_the_state_colors_on_the_selected_row() {
    use tde_core::{Background, ColorDepth};
    let theme = Theme::tde(Background::Dark, ColorDepth::TrueColor);
    let (fill, blocked, muted, accent) = (
        tui_color(theme.bg_selected),
        tui_color(theme.status_blocked),
        tui_color(theme.text_muted),
        tui_color(theme.accent),
    );
    let look = Look::new(theme, IconSet::Unicode);
    let mut p = personal();
    let buf = draw_with(&mut p, &look, 50, 30);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "cl · host-b · blocked");
    // The row is on the tint, the state word keeps its color (bold, not reduced to
    // the body text), the muted text keeps its own, and the cursor's `▌` its accent.
    let word = cell_at(&buf, &s, y, "blocked");
    assert_eq!((word.fg, word.bg), (blocked, fill));
    assert!(word.modifier.contains(Modifier::BOLD));
    let host = cell_at(&buf, &s, y, "host-b");
    assert_eq!((host.fg, host.bg), (muted, fill));
    assert!(!host.modifier.contains(Modifier::DIM));
    let (y, _) = line_with(&s, "api-refactor");
    let bar = cell_at(&buf, &s, y, "▌");
    assert_eq!((bar.fg, bar.bg), (accent, fill));
    // No reverse video anywhere on the row: the fill is the tint.
    assert!(
        (0..buf.area.width).all(|x| !buf[(x, y as u16)].modifier.contains(Modifier::REVERSED)),
        "{}",
        s.join("\n")
    );
    // Off the cursor's row nothing is filled.
    let (y, _) = line_with(&s, "cl · host-a · done");
    assert_ne!(cell_at(&buf, &s, y, "done").bg, fill);
}

#[test]
fn a_row_that_needs_you_is_on_the_wash_and_the_cursors_fill_wins() {
    use tde_core::{Background, ColorDepth};
    for bg in [Background::Dark, Background::Light] {
        let theme = Theme::tde(bg, ColorDepth::TrueColor);
        let (wash, sel) = (tui_color(theme.bg_attention), tui_color(theme.bg_selected));
        let blocked = tui_color(theme.status_blocked);
        let look = Look::new(theme, IconSet::Unicode);
        let mut p = personal();
        // The cursor is on the blocked row: the selected fill is under it, not the wash.
        let buf = draw_with(&mut p, &look, 50, 30);
        let s = lines(&buf);
        let (y, _) = line_with(&s, "cl · host-b · blocked");
        assert_eq!(cell_at(&buf, &s, y, "blocked").bg, sel, "{bg:?}");
        // Off the cursor it is on the wash: the whole line, the state word keeping its
        // color, and what does not need you stays unfilled.
        p.handle(Key::Down);
        let buf = draw_with(&mut p, &look, 50, 30);
        let s = lines(&buf);
        let (y, line) = line_with(&s, "cl · host-b · blocked");
        let word = cell_at(&buf, &s, y, "blocked");
        assert_eq!(
            (word.fg, word.bg),
            (blocked, wash),
            "{bg:?}\n{}",
            s.join("\n")
        );
        // The row's width on the wash: from its first cell to the frame's.
        let first = line.chars().position(|c| c == '▌').map_or(2, |c| c + 1);
        for x in first..first + 40 {
            let x = u16::try_from(x).expect("col");
            assert_eq!(
                buf[(x, u16::try_from(y).expect("row"))].bg,
                wash,
                "{bg:?} x={x}"
            );
        }
        let (y, _) = line_with(&s, "cl · host-a · done");
        assert_ne!(cell_at(&buf, &s, y, "done").bg, wash, "{bg:?}");
    }
}

#[test]
fn no_wash_at_256_colors_or_when_bg_attention_is_default() {
    use tde_core::{Background, ColorDepth};
    for theme in [
        Theme::tde(Background::Dark, ColorDepth::Indexed256),
        Theme {
            bg_attention: Color::Default,
            ..Theme::tde(Background::Dark, ColorDepth::TrueColor)
        },
    ] {
        assert!(!theme.has_attention_fill());
        let look = Look::new(theme, IconSet::Unicode);
        let mut p = personal();
        p.handle(Key::Down);
        let buf = draw_with(&mut p, &look, 50, 30);
        let s = lines(&buf);
        let (y, _) = line_with(&s, "cl · host-b · blocked");
        let bg = cell_at(&buf, &s, y, "blocked").bg;
        assert!(
            !matches!(bg, ratatui::style::Color::Rgb(0x3b, 0x22, 0x33)),
            "{bg:?}"
        );
        let (y2, _) = line_with(&s, "cl · host-a · done");
        assert_eq!(bg, cell_at(&buf, &s, y2, "done").bg);
    }
}

#[test]
fn a_tint_gives_one_button_the_fill_and_the_bar() {
    use tde_core::{Background, ColorDepth};
    let theme = Theme::tde(Background::Dark, ColorDepth::TrueColor);
    let (sel, panel) = (tui_color(theme.bg_selected), tui_color(theme.bg_focus));
    let look = Look::new(theme, IconSet::Unicode);
    let mut p = personal();
    p.handle(Key::Tab);
    let buf = draw_with(&mut p, &look, 50, 40);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "switch");
    let cursor = cell_at(&buf, &s, y, "switch");
    assert_eq!(cursor.bg, sel);
    assert!(cursor.modifier.contains(Modifier::BOLD));
    assert_eq!(cell_at(&buf, &s, y, "▌").fg, tui_color(look.theme.accent));
    // Every other button is the faint panel, never the selected fill, and has no bar.
    let others: Vec<_> = ["rename", "$EDITOR", "bookmark", "command line"]
        .iter()
        .map(|n| {
            let (y, _) = line_with(&s, n);
            cell_at(&buf, &s, y, n)
        })
        .collect();
    assert!(others.iter().all(|c| c.bg == panel), "{others:?}");
    // One `▌` on the sheet's first line of buttons, none on the next: the other
    // buttons of that line have no bar either.
    let (_, line) = line_with(&s, "▌s  switch");
    assert_eq!(line.matches('▌').count(), 1, "{line}");
    let (_, line) = line_with(&s, "r  rename");
    assert!(!line.contains('▌'), "{line}");
}

#[test]
fn the_kill_confirm_marks_the_destructive_choice_and_says_how_to_cancel() {
    use tde_core::{Background, ColorDepth};
    for (depth, bg) in [
        (ColorDepth::TrueColor, Background::Dark),
        (ColorDepth::TrueColor, Background::Light),
        (ColorDepth::Indexed256, Background::Dark),
    ] {
        let theme = Theme::tde(bg, depth);
        let (err, panel) = (tui_color(theme.status_error), tui_color(theme.bg_focus));
        let sel = tui_color(theme.bg_selected);
        let look = Look::new(theme, IconSet::Unicode);
        for w in [120_u16, 50] {
            let mut p = personal();
            p.handle(Key::Tab);
            p.handle(Key::Char('x'));
            assert!(matches!(p.overlay(), Some(Overlay::Confirm(_))));
            let buf = draw_with(&mut p, &look, w, 40);
            let s = lines(&buf);
            let tag = format!("{depth:?} {bg:?} {w}");
            // The glyph names the destructive button, so colour is not the only cue.
            let (y, line) = line_with(&s, "y  ✗ kill");
            assert!(line.contains("n  cancel"), "{tag}: {line}");
            let kill = cell_at(&buf, &s, y, "✗ kill");
            assert_eq!(kill.fg, err, "{tag}");
            assert!(kill.modifier.contains(Modifier::BOLD), "{tag}");
            // Enter does nothing on a confirm, so no button wears the selected look.
            let cancel = cell_at(&buf, &s, y, "n  cancel");
            if look.keeps_state_on_selected() {
                assert_ne!(kill.bg, sel, "{tag}");
                assert_ne!(cancel.bg, sel, "{tag}");
            } else {
                // No tint: the selected look is reverse video, which neither shows.
                assert!(!kill.modifier.contains(Modifier::REVERSED), "{tag}");
                assert!(!cancel.modifier.contains(Modifier::REVERSED), "{tag}");
            }
            assert!(!line.contains('▌'), "{tag}: {line}");
            if look.theme.has_focus_fill() {
                assert_eq!(cancel.bg, panel, "{tag}");
            }
            // The destructive button is on the wash when there is one.
            if look.theme.has_attention_fill() {
                assert_eq!(kill.bg, tui_color(look.theme.bg_attention), "{tag}");
            }
            // The footer names every way out.
            let (_, foot) = line_with(&s, "esc cancel");
            assert!(foot.contains("y kill"), "{tag}: {foot}");
            // Enter leaves the card up.
            p.handle(Key::Enter);
            assert!(matches!(p.overlay(), Some(Overlay::Confirm(_))), "{tag}");
        }
    }
}

#[test]
fn chips_and_esc_survive_with_a_preview_at_80_and_50() {
    for w in [80, 50] {
        let mut p = previewing(tde_core::PreviewConfig::default());
        p.handle(Key::Esc);
        p.handle(Key::Char(':'));
        let screen = draw(&mut p, w, 30);
        let (_, mode) = line_with(&screen, "esc cancel");
        assert!(mode.contains("esc cancel"), "{w}: {mode}");
    }
}

#[test]
fn the_list_keeps_its_more_line_above_the_command_lines_completion() {
    // The completion stands on rows the list gives up: the list's own `… N more`
    // line is not drawn over.
    for (w, h) in [(50, 24), (80, 24)] {
        let mut p = personal();
        let before = draw(&mut p, w, h);
        let (_, more) = line_with(&before, " more");
        assert!(more.contains("   … "), "{w}: {more}");
        p.handle(Key::Esc);
        p.handle(Key::Char(':'));
        type_str(&mut p, "se");
        let screen = draw(&mut p, w, h);
        let (at, verbs) = line_with(&screen, ":send");
        assert!(verbs.contains(":send"), "{w}: {}", screen.join("\n"));
        let (more_at, more) = line_with(&screen, "   … ");
        assert!(more.contains(" more"), "{w}: {}", screen.join("\n"));
        assert!(more_at < at, "{w}: the list ends above the completion");
        // The status row under it, a host still loading, stays too.
        let (load_at, _) = line_with(&screen, ": loading…");
        assert!(load_at < at, "{w}: {}", screen.join("\n"));
    }
}

#[test]
fn cut_rows_say_how_many_more_and_a_short_preview_gives_the_list_its_lines() {
    // No preview: the rich list at 50x24 cuts rows and says how many.
    let mut p = personal();
    let screen = draw(&mut p, 50, 24);
    let (_, more) = line_with(&screen, " more");
    assert!(more.contains("   … "), "{more}");
    // A one-line screen: the top preview gives its empty lines to the list that
    // ran out of room, down to its floor. At 120x26 it would get 8.
    let mut p = personal().with_previews(OneLine);
    let screen = draw_until_wh(&mut p, "just one line", 120, 26);
    let (search, _) = line_with(&screen, "/ type to search…");
    let floor = tde_core::preview::ROWS_MIN_PREVIEW;
    assert_eq!(search, 3 + floor + 1, "{}", screen.join("\n"));
}

#[derive(Debug)]
struct OneLine;
impl crate::preview::Previews for OneLine {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        tde_core::ProjectPreview::default()
    }
    fn screen(&self, _: &ItemId) -> Result<String, String> {
        Ok("just one line".to_owned())
    }
}

#[test]
fn the_selected_rows_state_is_bold_and_the_active_tab_bracketed() {
    let mut p = personal();
    let buf = draw_buf(&mut p, 50, 30);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "? ◆ api-refactor");
    assert!(cell_at(&buf, &s, y, "?").modifier.contains(Modifier::BOLD));
    let (y, _) = line_with(&s, "cl · host-b · blocked");
    assert!(
        cell_at(&buf, &s, y, "blocked")
            .modifier
            .contains(Modifier::BOLD)
    );
    // The active tab is in brackets and the tab style, so it never reads as a selected row.
    let (y, _) = line_with(&s, "[All 10]");
    assert!(
        cell_at(&buf, &s, y, "All")
            .modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED)
    );
    // The selected row's state glyph is a chip of its own color.
    let (y, _) = line_with(&s, "? ◆ api-refactor");
    let glyph = cell_at(&buf, &s, y, "?");
    assert_eq!(glyph.fg, TuiColor::Red);
    assert!(glyph.modifier.contains(Modifier::REVERSED));
}

#[test]
fn the_preview_hidden_note_is_muted_not_an_alert() {
    let mut p = previewing(tde_core::PreviewConfig::default());
    p.handle(Key::Ctrl('/'));
    let buf = draw_buf(&mut p, 120, 32);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "preview hidden");
    let c = cell_at(&buf, &s, y, "preview hidden");
    assert_ne!(c.fg, TuiColor::Magenta);
    assert_eq!(c.fg, TuiColor::Indexed(247), "text.muted");
    // Any other key's note is news again.
    p.handle(Key::Char('x'));
    assert!(!p.flash_quiet());
}

/// Each screen reads once, then is gone. Per screen: a blocked agent's card reads
/// its pane beside the session preview.
#[derive(Default)]
struct GoneLater(std::sync::Mutex<std::collections::HashSet<ItemId>>);
impl std::fmt::Debug for GoneLater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GoneLater")
    }
}
impl crate::preview::Previews for GoneLater {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        tde_core::ProjectPreview::default()
    }
    fn screen(&self, id: &ItemId) -> Result<String, String> {
        if self.0.lock().expect("lock").insert(id.clone()) {
            Ok("last good line".to_owned())
        } else {
            Err("pane gone".to_owned())
        }
    }
}

#[test]
fn a_failed_refresh_keeps_the_screen_and_marks_it_stale() {
    let mut p = personal()
        .with_previews(GoneLater::default())
        .with_clock(|| FAKE_NOW + 60);
    draw_until_wh(&mut p, "last good line", 120, 32);
    assert!(p.tick(), "the clock tick marks it stale");
    let screen = draw_until_wh(&mut p, "· stale", 120, 32);
    line_with(&screen, "last good line");
    assert!(screen.iter().all(|l| !l.contains("pane gone")));
}

#[derive(Debug)]
struct SlowScreen;
impl crate::preview::Previews for SlowScreen {
    fn project(&self, _: &str) -> tde_core::ProjectPreview {
        tde_core::ProjectPreview::default()
    }
    fn screen(&self, _: &ItemId) -> Result<String, String> {
        std::thread::sleep(std::time::Duration::from_millis(600));
        Ok("late".to_owned())
    }
}

#[test]
fn a_loading_preview_keeps_its_band_so_the_search_line_does_not_jump() {
    // `Loading…` is one line; the list would take the rest, then give it back.
    let mut p = personal().with_previews(SlowScreen);
    let screen = draw(&mut p, 120, 26);
    line_with(&screen, "Loading…");
    let (search, _) = line_with(&screen, "/ type to search…");
    assert_eq!(search, 3 + 8 + 1, "{}", screen.join("\n"));
}

/// The card sample: blocked agents on three hosts, a silent `pi` and an unseen done.
fn card_portal() -> Portal {
    let g = Graph::build(Fake::card().snapshot().expect("snapshot")).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_previews(crate::preview::SamplePreviews);
    p.handle(Key::Esc);
    p
}

/// The card sample with one agent that was working now in error.
fn error_portal() -> Portal {
    let mut flipped = false;
    let items: Vec<_> = Fake::card()
        .snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|mut i| {
            // The cli session's working agent. Not host-c's, which is still loading: its
            // rows are a cache, and a cache never needs you (tde-rollup-needs-input-only).
            if !flipped && i.id.as_str() == "agent:host-a:%11" {
                i.state = Some(State::Error);
                flipped = true;
            }
            i
        })
        .collect();
    assert!(flipped, "the sample has a working agent to fail");
    let g = Graph::build(items).expect("graph");
    let mut p = Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_previews(crate::preview::SamplePreviews);
    p.handle(Key::Esc);
    p
}

#[test]
fn an_agent_in_error_counts_in_the_header_and_the_cycle() {
    let base = card_portal().need_you();
    let mut p = error_portal();
    assert_eq!(p.need_you(), base + 1, "error needs you (P10)");
    let screen = draw(&mut p, 120, 40).join("\n");
    assert!(
        screen.contains(&format!("{} need you", base + 1)),
        "{screen}"
    );
    let mut seen = Vec::new();
    for _ in 0..=base {
        step(&mut p, "]a");
        seen.push(p.row_at(p.cursor()).and_then(|e| e.state));
    }
    assert!(seen.contains(&Some(State::Error)), "{seen:?}");
}

fn step(p: &mut Portal, keys: &str) {
    for c in keys.chars() {
        p.handle(Key::Char(c));
    }
}

/// The cursor on the session holding the silent agent. The `]a` walk never stops
/// there (silent is not attention), so a search takes it.
fn to_silent(p: &mut Portal) {
    step(p, "/cli");
    p.handle(Key::Esc);
    step(p, "j");
    assert!(
        p.silent_shown().is_some(),
        "the cursor is on the silent agent"
    );
}

/// Premise changed (was `a_silent_row_shows_the_age_of_the_silent_agent_not_the_
/// sessions`, tde-rollup-needs-input-only): a silent agent does not roll up into its
/// session's row. The row counts what is beneath it and carries the session's age.
#[test]
fn a_silent_agent_does_not_roll_up_into_its_session_row() {
    let mut p = card_portal();
    to_silent(&mut p);
    let screen = draw(&mut p, 120, 40);
    let (_, row) = line_with(&screen, "2 panes");
    assert!(row.contains("cli"), "{row}");
    assert!(!row.contains("silent") && !row.contains("+1"), "{row}");
    assert!(!row.contains("25m"), "not the silent agent's age: {row}");
}

#[test]
fn a_silent_agent_has_a_one_line_card_at_every_width_and_the_preview_is_its_own() {
    for w in [180_u16, 120, 80, 50] {
        let mut p = card_portal();
        to_silent(&mut p);
        let mut screen = draw(&mut p, w, 40).join("\n");
        for _ in 0..200 {
            if !screen.contains("Loading…") {
                break;
            }
            p.preview_tick();
            std::thread::sleep(std::time::Duration::from_millis(5));
            screen = draw(&mut p, w, 40).join("\n");
        }
        assert!(screen.contains("pi · no output 25m"), "{w}:\n{screen}");
        assert!(screen.contains("⏎"), "{w}:\n{screen}");
        // Not an unrelated pane's screen.
        assert!(!screen.contains("~/src/infra"), "{w}:\n{screen}");
    }
    let mut p = card_portal();
    to_silent(&mut p);
    let mut screen = draw(&mut p, 120, 40).join("\n");
    for _ in 0..200 {
        if screen.contains("running the layout tests") {
            break;
        }
        p.preview_tick();
        std::thread::sleep(std::time::Duration::from_millis(5));
        screen = draw(&mut p, 120, 40).join("\n");
    }
    assert!(screen.contains("running the layout tests"), "{screen}");
}

#[test]
fn an_answer_shows_checking_then_sent_and_leaves_the_count_at_once() {
    let mut p = card_portal();
    let all = p.need_you();
    step(&mut p, "]a");
    let agent = p
        .row_at(p.cursor())
        .and_then(|e| e.agent.clone())
        .expect("agent");
    // Nothing is sent from a test: the notes are what the portal sets around a send.
    p.note_agent(&agent, Some("checking"));
    assert_eq!(p.need_you(), all - 1);
    let list_row = |screen: &[String]| -> String {
        screen
            .iter()
            .find(|l| l.contains("site-deploy") && l.contains("host-a"))
            .cloned()
            .expect("the list row")
    };
    let screen = draw(&mut p, 120, 40);
    let row = list_row(&screen);
    assert!(
        row.contains("checking") && !row.contains("blocked"),
        "{row}"
    );
    p.note_agent(&agent, Some("sent"));
    let screen = draw(&mut p, 120, 40);
    assert!(list_row(&screen).contains("sent"));
    assert!(screen.join("\n").contains(&format!("{} need you", all - 1)));
}

#[test]
fn the_mode_line_names_the_next_stop_and_keeps_the_cycle_key_pinned() {
    let mut p = card_portal();
    step(&mut p, "]a");
    let next = p.next_stop().expect("a next stop");
    let wide = draw(&mut p, 180, 40);
    let (_, foot) = line_with(&wide, "NORMAL");
    assert!(foot.contains(&format!("]a → {next}")), "{foot}");
    // At 80 columns and under: the short form, and `a actions` stays.
    let narrow = draw(&mut p, 80, 40);
    let (_, foot) = line_with(&narrow, "NORMAL");
    assert!(foot.contains("]a next"), "{foot}");
    // Even with a long message on the right, the cycle key stays.
    p.handle(Key::Char('?'));
    p.handle(Key::Esc);
    for w in [120_u16, 80, 60] {
        let screen = draw(&mut p, w, 40);
        let (_, foot) = line_with(&screen, "NORMAL");
        assert!(foot.contains("]a"), "{w}: {foot}");
    }
}

#[test]
fn the_cycle_says_when_it_wraps() {
    let mut p = card_portal();
    // Once round the whole walk (what needs you, then what wants a look), then
    // the step that wraps.
    let mut steps = 0;
    loop {
        step(&mut p, "]a");
        steps += 1;
        if p.flash().unwrap_or("").starts_with("wrapped") || steps > 20 {
            break;
        }
    }
    // Four stops (three that need you, one to look at), then the wrap.
    assert_eq!(steps, 5, "{:?}", p.flash());
    assert!(
        p.flash().unwrap_or("").starts_with("wrapped to 1 of"),
        "{:?}",
        p.flash()
    );
}

#[test]
fn the_mode_line_says_how_to_jump_while_a_marked_row_shows() {
    let mut p = personal();
    p.handle(Key::Esc);
    assert!(
        p.visible().any(|e| e.mark.is_some()),
        "the mockup marks rows"
    );
    let screen = draw(&mut p, 180, 40);
    let (_, foot) = line_with(&screen, "NORMAL");
    assert!(foot.contains("'+mark jump"), "{foot}");
    // A search that leaves no marked row on screen leaves the hint out.
    p.handle(Key::Char('/'));
    for c in "api-docs".chars() {
        p.handle(Key::Char(c));
    }
    p.handle(Key::Esc);
    assert!(
        p.visible().all(|e| e.mark.is_none()),
        "only unmarked rows match"
    );
    let screen = draw(&mut p, 180, 40);
    let (_, foot) = line_with(&screen, "NORMAL");
    assert!(!foot.contains("jump"), "{foot}");
}

/// The sample portal in Projects mode, the cursor on `reviews` by search, with the
/// sample's startup commands.
fn on_reviews() -> Portal {
    let mut p = previewing(tde_core::PreviewConfig::default())
        .with_startups(tde_adapters::fake::sample_startups())
        .with_mode(crate::Mode::Projects);
    type_str(&mut p, "reviews");
    p
}

#[test]
fn a_project_preview_shows_its_startup_command_and_who_shares_its_directory() {
    let mut p = on_reviews();
    let screen = draw_until_wh(&mut p, "A sample project", 120, 32).join("\n");
    assert!(screen.contains("PROJECT · reviews"), "{screen}");
    assert!(screen.contains("/path/to/src/notes"), "{screen}");
    assert!(screen.contains("runs gh dash"), "{screen}");
    assert!(screen.contains("also: notes"), "{screen}");
}

#[test]
fn at_80_columns_the_project_preview_keeps_its_path_in_the_header() {
    let mut p = on_reviews();
    let s = draw_until_wh(&mut p, "A sample project", 80, 24);
    let (_, head) = line_with(&s, "PROJECT · reviews");
    assert!(head.contains("/path/to/src/notes"), "{head}");
    line_with(&s, "runs gh dash · also: notes");
}

#[test]
fn a_project_alone_on_its_directory_names_no_one_else() {
    let mut p = previewing(tde_core::PreviewConfig::default())
        .with_startups(tde_adapters::fake::sample_startups())
        .with_mode(crate::Mode::Projects);
    type_str(&mut p, "infra");
    let screen = draw_until_wh(&mut p, "A sample project", 120, 32).join("\n");
    assert!(screen.contains("PROJECT · infra"), "{screen}");
    assert!(
        !screen.contains("also:") && !screen.contains("runs "),
        "{screen}"
    );
}

#[test]
fn a_host_still_loading_keeps_its_line_when_the_list_fills_the_room() {
    let mut p = personal();
    p.preview = true;
    p.handle(Key::Esc);
    p.handle(Key::Tab);
    for h in [24, 20, 16] {
        let s = draw(&mut p, 80, h);
        line_with(&s, "host-c: loading…");
    }
}

#[test]
fn the_bookmark_message_leads_with_its_letter_and_fits_at_50() {
    let mut p = personal();
    type_str(&mut p, "api-ios-build");
    p.handle(Key::Esc);
    p.handle(Key::Char('b'));
    let s = draw(&mut p, 50, 40);
    // The mockup's next free letter is b.
    let (_, bar) = line_with(&s, "'b bookmarked api-ios-build");
    assert!(bar.contains("NORMAL"), "{bar}");
}

/// [`previewing`] on the mockup with the refactor pane (`host-b`, pane `1`, where
/// claude runs) changed by `f`.
fn previewing_pane(f: impl Fn(&mut Item)) -> Portal {
    let pane = ItemId::on_host(
        tde_core::EntityKind::Pane,
        &tde_core::HostId::new("host-b"),
        "1",
    );
    let mut items = Fake::mockup().snapshot().expect("snapshot");
    items.iter_mut().filter(|i| i.id == pane).for_each(f);
    let g = Graph::build(items).expect("graph");
    Portal::new(
        Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
        FAKE_NOW,
    )
    .with_frecency(MemoryFrecency::from_visits(mockup_visits()))
    .with_previews(crate::preview::SamplePreviews)
    .with_preview_config(tde_core::PreviewConfig::default())
}

fn set_pane(i: &mut Item, new_title: Option<&str>, new_cwd: Option<&str>) {
    if let tde_core::Detail::Pane { title, cwd, .. } = &mut i.detail {
        if let Some(t) = new_title {
            *title = Some(t.to_owned());
        }
        if let Some(c) = new_cwd {
            *cwd = Some(c.to_owned());
        }
    }
}

#[test]
fn an_agent_preview_names_its_pane_title() {
    let mut p =
        previewing_pane(|i| set_pane(i, Some("Fix the flag parser"), None)).with_mode(Mode::Agents);
    let screen = draw_until_wh(&mut p, "Allow this command?", 120, 32);
    let (_, head) = line_with(&screen, "AGENT · api-refactor · claude");
    assert!(head.contains("claude · Fix the flag parser"), "{head}");
    assert!(!head.contains("worktree gone"), "{head}");
}

#[test]
fn a_preview_in_a_removed_worktree_says_so_on_the_head_and_the_pane() {
    let gone = |i: &mut Item| set_pane(i, None, Some("/path/to/src/api-refactor (deleted)"));
    let mut p = previewing_pane(gone).with_mode(Mode::Agents);
    let screen = draw_until_wh(&mut p, "AGENT · api-refactor", 120, 32);
    let (_, head) = line_with(&screen, "AGENT · api-refactor · claude");
    assert!(head.contains("· worktree gone"), "{head}");
    // What it last asked is not a question to answer: no card.
    assert!(
        screen.iter().all(|l| !l.contains("Allow Bash")),
        "{}",
        screen.join("\n")
    );
    assert!(p.card_shown().is_none());

    // The session's pane list: the gone pane has no glyph and the same words.
    let mut p = previewing_pane(gone);
    let screen = draw_until_wh(&mut p, "SESSION · api-refactor", 120, 32);
    let (_, pane) = line_with(&screen, "claude · worktree gone");
    assert!(!pane.contains('?'), "no state glyph: {pane}");
    // Its only pane is gone, so the session is too.
    let (_, head) = line_with(&screen, "SESSION · api-refactor");
    assert!(head.contains("· worktree gone"), "{head}");
}

#[test]
fn a_long_title_is_cut_after_a_word_and_never_pushes_out_the_gone_mark() {
    let long =
        "Replace the hand-written flag parser with clap derive and keep every old alias working";
    let mut p = previewing_pane(|i| {
        set_pane(i, Some(long), Some("/path/to/src/api-refactor (deleted)"));
    })
    .with_mode(Mode::Agents);
    let screen = draw_until_wh(&mut p, "AGENT · api-refactor", 120, 32);
    let (_, head) = line_with(&screen, "AGENT · api-refactor · claude");
    assert!(head.contains("claude · worktree gone · Replace"), "{head}");
    assert!(head.contains("…") && !head.contains("alias"), "{head}");
    // Cut after a whole word.
    let cut = head.split('…').next().unwrap_or_default();
    assert!(
        long.contains(cut.rsplit(" · ").next().unwrap_or_default()),
        "{head}"
    );
}

#[test]
fn the_first_frame_draws_before_any_row_with_a_chip_for_each_source() {
    use crate::portal_feed::{Part, Source};
    use crate::section::Load;
    let mut p = Portal::new(Entries::default(), FAKE_NOW);
    p.set_parts(vec![
        Part::new(Source::Sessions, Load::Ready(())),
        Part::new(Source::History, Load::loading()),
        Part::new(Source::Projects, Load::Failed("no roots".into())),
    ]);
    let screen = draw(&mut p, 100, 24);
    let (_, head) = line_with(&screen, "╭─ tde");
    assert!(head.contains("sessions ✓"), "{head}");
    assert!(
        head.contains("history ⠋") || head.contains("history ⠙"),
        "{head}"
    );
    assert!(head.contains("projects ✗"), "{head}");
    line_with(&screen, "██░ 2/3 · 0 of 0");
    // What is being read leads; whether anything is there is said after.
    let (lead, _) = line_with(&screen, "loading history…");
    let (then, _) = line_with(&screen, "Nothing here yet.");
    assert!(lead < then);
    let (_, tabs) = line_with(&screen, "Sessions 0");
    assert!(
        tabs.contains("History ⠋") || tabs.contains("History ⠙"),
        "the tab waits for its source: {tabs}"
    );
    assert!(
        !screen.iter().any(|l| l.contains("GETTING STARTED")),
        "what is missing is not known yet"
    );
    // Once every source is in, the chips go.
    p.set_parts(vec![Part::new(Source::History, Load::Ready(()))]);
    let screen = draw(&mut p, 100, 24);
    let (_, head) = line_with(&screen, "╭─ tde");
    assert!(!head.contains("history"), "{head}");
}

#[test]
fn while_sources_load_the_empty_list_says_so_and_never_that_nothing_matches() {
    use crate::portal_feed::{Part, Source};
    use crate::section::Load;
    let mut p = personal().with_bookmarks_pane(BookmarksPane::Auto);
    p.set_parts(vec![
        Part::new(Source::Sessions, Load::Ready(())),
        Part::new(Source::History, Load::loading()),
        Part::new(Source::Projects, Load::loading()),
        Part::new(Source::Bookmarks, Load::loading()),
    ]);
    for c in "zzqx".chars() {
        p.handle(Key::Char(c));
    }
    let screen = draw(&mut p, 120, 30);
    assert!(
        !screen
            .iter()
            .any(|l| l.contains("Nothing matches \"zzqx\"\u{20}") && !l.contains("yet")),
        "{}",
        screen.join("\n")
    );
    let (lead, l) = line_with(&screen, "loading history, projects and bookmarks…");
    assert!(crate::section::shows_spinner(l), "{l}");
    let (then, _) = line_with(&screen, "Nothing matches \"zzqx\" yet.");
    assert!(lead < then);
    // The bookmarks pane waits with their chip and their tab: a spinner, not
    // "None yet" and not the rows pinned so far.
    let (_, side) = line_with(&screen, "reading the bookmarks…");
    assert!(!side.contains("None yet"), "{side}");
    assert!(
        !screen.iter().any(|l| l.contains("│ a ▣ api")),
        "{}",
        screen.join("\n")
    );
    let (_, head) = line_with(&screen, "╭─ tde");
    assert!(head.contains("bookmarks "), "{head}");
    // In, they agree: the chips go and the pane lists them.
    p.set_parts(vec![Part::new(Source::Bookmarks, Load::Ready(()))]);
    let screen = draw(&mut p, 120, 30);
    let (_, head) = line_with(&screen, "╭─ tde");
    assert!(!head.contains("bookmarks"), "{head}");
    assert!(
        screen.iter().any(|l| l.contains("│ a ▣ api")),
        "{}",
        screen.join("\n")
    );
}

#[test]
fn a_source_past_its_deadline_says_it_is_still_waited_for() {
    use crate::portal_feed::{Part, Source};
    use crate::section::Load;
    let mut p = Portal::new(Entries::default(), FAKE_NOW);
    p.set_parts(vec![
        Part::new(Source::Sessions, Load::Ready(())),
        Part::new(Source::History, Load::loading()).stalled(true),
    ]);
    let screen = draw(&mut p, 100, 24);
    line_with(&screen, "history has not answered yet; still waiting");
    let (_, tabs) = line_with(&screen, "Sessions 0");
    let g = Look::new(Theme::default(), IconSet::Unicode)
        .icons
        .state(State::Silent);
    assert!(tabs.contains(&format!("History {g}")), "{tabs}");
}

#[test]
fn at_50_columns_the_sources_still_out_are_counted_in_the_header() {
    use crate::portal_feed::{Part, Source};
    use crate::section::Load;
    let mut p = Portal::new(Entries::default(), FAKE_NOW);
    p.set_parts(vec![
        Part::new(Source::Sessions, Load::Ready(())),
        Part::new(Source::History, Load::loading()),
        Part::new(Source::Projects, Load::loading()),
        Part::new(Source::Bookmarks, Load::loading()),
    ]);
    for c in "api".chars() {
        p.handle(Key::Char(c));
    }
    let screen = draw(&mut p, 50, 24);
    let (_, head) = line_with(&screen, "╭─ tde");
    assert!(
        head.contains(" 1/4"),
        "a compact count, never chips cut short: {head}"
    );
    assert!(!head.contains('…'), "{head}");
}

/// On a known background no glyph of the portal is left in the terminal's default
/// foreground (which tmux's inactive `window-style` remaps): body text takes the
/// ground's `text.body`, and a `dim` token is that color with the dim attribute,
/// never the default dimmed by tde and greyed again by tmux.
#[test]
fn with_an_explicit_text_body_no_glyph_is_in_the_default_foreground() {
    let theme = Theme::on(Some(tde_core::Background::Dark));
    let body = tui_color(theme.text);
    assert_ne!(body, TuiColor::Reset);
    let look = Look::new(theme, IconSet::Unicode);
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char('v'));
    p.handle(Key::Char('j'));
    let mut t = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
    t.draw(|f| {
        let area = f.area();
        paint_ground(&look, area, f.buffer_mut());
        render(&mut p, &look, area, f.buffer_mut());
    })
    .expect("draw");
    let buf = t.backend().buffer().clone();
    let mut default = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            if !c.symbol().trim().is_empty() && c.fg == TuiColor::Reset {
                default.push(format!("{x},{y} {:?}", c.symbol()));
            }
        }
    }
    assert!(default.is_empty(), "in the default foreground: {default:?}");
    // The selected row's fill is `text.body` (reverse video), explicit too.
    let s = lines(&buf);
    let (y, _) = line_with(&s, "│ ▌a●");
    let bar = cell_at(&buf, &s, y, "▌");
    assert!(filled(bar));
    assert_eq!(bar.fg, body);
}

#[test]
fn default_and_dim_set_no_foreground_so_the_ground_shows_through() {
    assert_eq!(Look::fg(Color::Default), Style::new());
    assert_eq!(
        Look::fg(Color::Dim),
        Style::new().add_modifier(Modifier::DIM)
    );
    assert_eq!(
        Look::fg(Color::Indexed(247)),
        Style::new().fg(TuiColor::Indexed(247))
    );
    let look = Look::new(
        Theme::on(Some(tde_core::Background::Light)),
        IconSet::Unicode,
    );
    assert_eq!(look.ground(), Style::new().fg(TuiColor::Indexed(235)));
    // `text.body: default` keeps the terminal's own foreground, as before.
    assert_eq!(
        Look::new(Theme::default(), IconSet::Unicode).ground(),
        Style::new().fg(TuiColor::Reset)
    );
}

/// The portal's state column is nine wide with a space before the host: a count that
/// does not fit is cut to eight, and the host and age columns stay where they are.
#[test]
fn a_long_count_is_cut_to_the_state_column() {
    let g = Graph::build(Fake::mockup().snapshot().expect("snapshot")).expect("graph");
    let mut entries = Entries::build(&g.view(ProfileFilter::only(Profile::Personal)));
    for r in &mut entries.rows {
        if r.row == crate::entry::RowKind::Session {
            r.beneath = Some((tde_core::rollup::Beneath::Windows, 12));
        }
    }
    let mut p = Portal::new(entries, FAKE_NOW);
    p.preview = true;
    let s = draw(&mut p, 120, 24);
    let rows: Vec<&String> = s.iter().filter(|l| l.contains("12 wind")).collect();
    assert!(!rows.is_empty(), "{}", s.join("\n"));
    for l in &rows {
        assert!(l.contains("12 wind… host-"), "{l}");
        assert!(!l.contains("12 windows"), "{l}");
    }
    // The host column starts at the same place on a row that says `blocked`.
    let col = |l: &str, w: &str| l.find(w).map(|i| l[..i].chars().count());
    let blocked = s
        .iter()
        .find(|l| l.contains("blocked"))
        .expect("a blocked row");
    assert_eq!(
        col(rows[0], "host-"),
        col(blocked, "host-"),
        "{}",
        s.join("\n")
    );
}

#[test]
fn a_working_glyph_spins_and_a_blocked_one_pulses_with_motion_on_and_sits_still_off() {
    use std::time::Duration;
    use tde_core::{Background, ColorDepth};
    let ms = Duration::from_millis;
    for set in [IconSet::Unicode, IconSet::Nerd, IconSet::Ascii] {
        let still = Look::new(Theme::default(), set).with_motion(false);
        let live = Look::new(Theme::default(), set);
        // Working: the spinner's frame, one cell wide as the still glyph is, so
        // nothing shifts; with motion off the set's own glyph.
        let width = |g: &str| unicode_width::UnicodeWidthStr::width(g);
        let first = live.live_at(State::Working, ms(0)).0;
        let next = live.live_at(State::Working, ms(100)).0;
        assert_ne!(first, next, "{set:?} turns every frame");
        for t in (0..1000).step_by(100) {
            let (g, st) = live.live_at(State::Working, ms(t));
            assert_eq!(
                width(g),
                width(still.icons.state(State::Working)),
                "{set:?} {t}"
            );
            assert_eq!(st, live.state(State::Working), "{set:?}: the color holds");
            assert_eq!(
                still.live_at(State::Working, ms(t)).0,
                still.icons.state(State::Working),
                "{set:?} motion off"
            );
        }
        // Every other state, and error above all, draws still at every time.
        for st in [
            State::Done,
            State::Error,
            State::Silent,
            State::Idle,
            State::Quiet,
        ] {
            for t in [0, 300, 500, 900] {
                assert_eq!(
                    live.live_at(st, ms(t)),
                    (live.icons.state(st), live.state(st)),
                    "{set:?} {st:?} {t}"
                );
            }
        }
        // Blocked keeps its glyph; only its style moves.
        for t in [0, 500] {
            assert_eq!(
                live.live_at(State::Blocked, ms(t)).0,
                still.icons.state(State::Blocked)
            );
        }
        for t in [0, 500] {
            assert_eq!(
                still.live_at(State::Blocked, ms(t)).1,
                still.state(State::Blocked),
                "{set:?} motion off"
            );
        }
    }
    // At truecolor the blocked glyph eases from its color toward the wash and back,
    // and at the peak is still readable on the wash it fades into.
    for bg in [Background::Dark, Background::Light] {
        let theme = Theme::tde(bg, ColorDepth::TrueColor);
        let look = Look::new(theme.clone(), IconSet::Unicode);
        let rgb = |c: tde_core::Color| match c {
            tde_core::Color::Rgb(rgb) => rgb,
            other => panic!("{other:?}"),
        };
        let (blocked, wash) = (rgb(theme.status_blocked), rgb(theme.bg_attention));
        let fg_at = |t| match look.live_at(State::Blocked, ms(t)).1.fg {
            Some(ratatui::style::Color::Rgb(r, g, b)) => tde_core::theme::Rgb(r, g, b),
            other => panic!("{other:?}"),
        };
        assert_eq!(fg_at(0), blocked, "{bg:?} at rest it is its own color");
        let peak = fg_at(500);
        assert_ne!(peak, blocked, "{bg:?} it eases");
        assert_ne!(peak, wash, "{bg:?} but never into the wash");
        assert_eq!(fg_at(1000), blocked, "{bg:?} and back");
        assert!(
            peak.contrast(wash) >= tde_core::theme::MIN_DIM_CONTRAST,
            "{bg:?}: {peak} on {wash} is {:.2}",
            peak.contrast(wash)
        );
        // No modifier flips at truecolor: the color does the work.
        assert!(
            !look
                .live_at(State::Blocked, ms(500))
                .1
                .add_modifier
                .contains(Modifier::REVERSED)
        );
    }
    // At 256 colors there is no wash to fade into: the glyph flips to reverse video for
    // the second half of the beat.
    for bg in [Background::Dark, Background::Light] {
        let look = Look::new(Theme::tde(bg, ColorDepth::Indexed256), IconSet::Unicode);
        let at = |t| look.live_at(State::Blocked, ms(t)).1;
        assert!(!at(0).add_modifier.contains(Modifier::REVERSED), "{bg:?}");
        assert!(at(500).add_modifier.contains(Modifier::REVERSED), "{bg:?}");
        assert!(
            !at(1000).add_modifier.contains(Modifier::REVERSED),
            "{bg:?}"
        );
    }
}

#[test]
fn tde_motion_turns_motion_off_whatever_the_config_says() {
    let env = |v: &'static str| move |k: &str| (k == "TDE_MOTION").then(|| v.to_owned());
    for off in ["0", "false", "OFF", " no "] {
        assert!(super::motion_off_by_env(env(off)), "{off:?}");
    }
    for on in ["1", "true", "", "sometimes"] {
        assert!(!super::motion_off_by_env(env(on)), "{on:?}");
    }
    assert!(
        !super::motion_off_by_env(|_| None),
        "unset leaves the config's word"
    );
}

#[test]
fn a_portal_row_spins_while_its_agent_works_and_the_loop_runs_only_then() {
    // The mockup's blocked agent, working instead; or every live agent idle.
    let portal_with = |from: &[State], to: State| {
        let items: Vec<_> = Fake::mockup()
            .snapshot()
            .expect("snapshot")
            .into_iter()
            .map(|mut i| {
                if i.state.is_some_and(|s| from.contains(&s)) {
                    i.state = Some(to);
                }
                i
            })
            .collect();
        let g = Graph::build(items).expect("graph");
        Portal::new(
            Entries::build(&g.view(ProfileFilter::only(Profile::Personal))),
            FAKE_NOW,
        )
    };
    let live = Look::new(Theme::default(), IconSet::Unicode);
    let still = Look::new(Theme::default(), IconSet::Unicode).with_motion(false);
    let text = |look: &Look| {
        let mut p = portal_with(&[State::Blocked], State::Working).with_mode(Mode::Agents);
        lines(&draw_with(&mut p, look, 80, 30)).join("\n")
    };
    let (moving, resting) = (text(&live), text(&still));
    let row = |s: &str| {
        s.lines()
            .find(|l| l.contains("api-refactor"))
            .map(str::to_owned)
            .expect("the row")
    };
    // Motion off draws the set's working glyph, as before, and never a spinner frame.
    assert!(row(&resting).contains('◔'), "{resting}");
    assert!(!crate::section::shows_spinner(&row(&resting)), "{resting}");
    // Motion on draws a frame of the spinner in its place, on whichever frame.
    assert!(crate::section::shows_spinner(&row(&moving)), "{moving}");
    assert!(!row(&moving).contains('◔'), "{moving}");
    // A working or blocked row keeps the timer running; with neither it stops.
    assert!(personal().animating(), "the mockup has an agent that asks");
    assert!(portal_with(&[State::Blocked], State::Working).animating());
    assert!(
        !portal_with(&[State::Blocked, State::Working], State::Idle).animating(),
        "nothing works or asks: no timer"
    );
}

/// Claude's clay colors its glyph, never the text that names it: `cl` in clay beside
/// a warm state reads as one.
#[test]
fn the_brand_color_draws_the_glyph_and_not_the_label() {
    let look = Look::new(tde_core::Theme::default(), IconSet::Unicode);
    let clay = tde_core::theme::Color::Rgb(tde_core::theme::Rgb(0xd9, 0x77, 0x57));
    // The glyph the dashboard and the nav draw wears it.
    assert_eq!(look.icons.agent_mark("claude").1, Some(clay));
    // A row's two-cell slot, with no glyph configured, is the label: muted.
    let slot = look.agent("claude");
    assert_eq!(slot.len(), 1, "{slot:?}");
    assert_eq!(slot[0].style, look.muted(), "{slot:?}");
    assert_ne!(slot[0].style.fg, Look::fg(clay).fg);
    // A color the config gave the program still draws its label.
    assert_eq!(look.icons.configured_program_color("claude"), None);
}

/// A theme whose accent, focus border, error and done colours are four different
/// indexed colours, so a badge's colour says which token it was drawn from.
fn badge_theme() -> Theme {
    Theme {
        accent: tde_core::Color::Indexed(201),
        border_focus: tde_core::Color::Indexed(33),
        status_error: tde_core::Color::Indexed(196),
        status_done: tde_core::Color::Indexed(40),
        ..Theme::default()
    }
}

/// The colour of the cell where `word` starts, on the line that has it.
fn word_fg(buf: &Buffer, word: &str) -> TuiColor {
    let rows = lines(buf);
    let (y, line) = rows
        .iter()
        .enumerate()
        .find(|(_, l)| l.contains(word))
        .unwrap_or_else(|| panic!("no {word:?} in\n{}", rows.join("\n")));
    let x = line.find(word).map_or(0, |at| line[..at].chars().count());
    buf[(u16::try_from(x).expect("x"), u16::try_from(y).expect("y"))].fg
}

/// The portal's mode badge takes its colour from the one table: NORMAL is the focus
/// border's, INSERT and VISUAL the accent.
#[test]
fn the_portals_mode_badge_comes_from_the_one_table() {
    let theme = badge_theme();
    let look = Look::new(theme.clone(), IconSet::Unicode);
    let draw = |p: &mut Portal| {
        let mut t = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        t.draw(|f| {
            let area = f.area();
            render(p, &look, area, f.buffer_mut());
        })
        .expect("draw");
        t.backend().buffer().clone()
    };
    let mut p = personal();
    let insert = draw(&mut p);
    assert_eq!(
        word_fg(&insert, " INSERT "),
        crate::view::tui_color(theme.accent)
    );
    p.handle(Key::Esc);
    let normal = draw(&mut p);
    assert_eq!(
        word_fg(&normal, " NORMAL "),
        crate::view::tui_color(theme.border_focus)
    );
    p.handle(Key::Char('v'));
    let visual = draw(&mut p);
    assert_eq!(
        word_fg(&visual, " VISUAL "),
        crate::view::tui_color(theme.accent)
    );
}

/// Every mode maps to its token: NORMAL the focus border, INSERT, VISUAL and ACTIONS
/// the accent, a confirm the error colour.
#[test]
fn the_mode_table_maps_each_mode_to_its_token() {
    use crate::view::ModeBadge::{Actions, Confirm, Insert, Normal, Visual};
    let t = badge_theme();
    assert_eq!(Normal.color(&t), t.border_focus);
    for m in [Insert, Visual, Actions] {
        assert_eq!(m.color(&t), t.accent, "{m:?}");
    }
    assert_eq!(Confirm.color(&t), t.status_error);
}

/// A project on a host with a 37-character name (a CI runner's), in the one-line
/// row the preview leaves room for: the name column keeps its room and the host label is cut, with an
/// ellipsis, instead of squeezing the name to a bare `…`.
#[test]
fn a_long_host_label_gives_way_before_the_project_name_does() {
    let long = "runner-abc123-project-53-concurrent-0";
    let h = HostId::new(long);
    let host = Item::new(
        ItemId::host(&h),
        long,
        h.clone(),
        Profile::Personal,
        Detail::host(true),
    );
    let project = Item::new(
        ItemId::local_project(&h, "/path/to/src/long-project-name"),
        "long-project-name",
        h,
        Profile::Personal,
        Detail::Project { remote: None },
    );
    let g = Graph::build([host, project]).expect("graph");
    let mut p = Portal::new(Entries::build(&g), FAKE_NOW);
    p.handle(Key::Esc);
    p.handle(Key::Char('P'));
    p.preview = true;
    let s = draw(&mut p, 70, 24);
    let (_, line) = line_with(&s, "long-project-name");
    assert!(line.contains('…'), "the host label is cut: {line}");
    assert!(!line.contains(long), "{line}");
    // Roomy, the host reads whole.
    let s = draw(&mut p, 200, 24);
    line_with(&s, long);
}
