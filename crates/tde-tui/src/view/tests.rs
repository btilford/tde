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
    let (_, tabs) = line_with(&s, "All 9");
    for want in ["Sessions 5", "Agents 4", "Projects 3", "Bookmarks 4"] {
        assert!(tabs.contains(want), "{want} not in {tabs}");
    }
}

#[test]
fn narrow_tabs_use_glyphs_not_abbreviations() {
    // FinderPhone: "All 152  λ 118  □ 9 ...", review finding 10.
    let mut p = personal();
    let s = draw(&mut p, 50, 30);
    let (_, tabs) = line_with(&s, "All 9");
    for want in ["❯ 5", "◆ 4", "▣ 3", "★ 4"] {
        assert!(tabs.contains(want), "{want} not in {tabs}");
    }
    assert!(!tabs.contains("Sessions"));
}

#[test]
fn the_current_tab_is_filled_and_follows_brackets() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char(']'));
    let buf = draw_buf(&mut p, 80, 24);
    let s = lines(&buf);
    let (y, _) = line_with(&s, "Sessions 5");
    assert_eq!(cell_at(&buf, &s, y, "Sessions").bg, TuiColor::Blue);
    assert_ne!(cell_at(&buf, &s, y, "All").bg, TuiColor::Blue);
}

#[test]
fn header_counts_hosts_and_only_shows_alerts_that_exist() {
    let mut p = personal();
    let s = draw(&mut p, 80, 24);
    assert!(s[0].starts_with("╭─ tde · portal "), "{}", s[0]);
    assert!(
        s[0].contains("4 hosts · 1 down · 1 loading · 2 need you ─╮"),
        "{}",
        s[0]
    );
    // The phone header drops the host count and the subtitle, keeps the alerts.
    let s = draw(&mut p, 50, 30);
    assert!(s[0].starts_with("╭─ tde ─"), "{}", s[0]);
    assert!(
        s[0].contains("1 down · 1 loading · 2 need you ─╮"),
        "{}",
        s[0]
    );
}

#[test]
fn opens_in_search_with_a_slash_prompt_and_a_mode_aware_line() {
    let mut p = personal();
    let s = draw(&mut p, 80, 24);
    let (_, search) = line_with(&s, "/ type to search…");
    assert!(search.contains("9 of 9"));
    let (_, mode) = line_with(&s, "INSERT");
    assert!(mode.contains("esc normal"));
    assert!(!mode.contains("] [ mode"), "] is typed in insert");

    p.handle(Key::Esc);
    let s = draw(&mut p, 80, 24);
    let (_, mode) = line_with(&s, "NORMAL");
    assert!(mode.contains("/ search") && mode.contains("] [ mode"));
    assert!(!mode.contains("esc normal"));
}

#[test]
fn slim_rows_are_one_line_with_word_host_and_age() {
    // Main board: `▌? λ api-refactor cl    blocked  homelab   2m`.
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
    let (_, done) = line_with(&s, "✓ ◆ api-docs-sync op ");
    assert!(done.contains("done") && done.contains("host-a") && done.contains("9m"));
    // A conversation older than the live window shows once the query reaches it,
    // marked as ended.
    let (_, ended) = line_with(&s, "≡ api auth middleware");
    assert!(ended.contains("(ended 12m)"), "{ended}");
    assert!(!ended.contains("saved"), "{ended}");
}

#[test]
fn rich_rows_put_agent_host_and_state_on_a_second_line() {
    // FinderPhone: `✓ λ api-docs-sync   9m` / `op · laptop · done` (the agent's two-cell slot).
    let mut p = personal();
    type_str(&mut p, "api");
    let s = draw(&mut p, 50, 30);
    let (y, first) = line_with(&s, "✓ ◆ api-docs-sync");
    assert!(first.contains("9m"));
    assert!(!first.contains(" op "), "agent moves to line two");
    assert!(s[y + 1].contains("op · host-a · done"), "{}", s[y + 1]);
    let (y, _) = line_with(&s, "· ❯ api-ios-build");
    assert!(
        s[y + 1].contains("session · host-d · cached"),
        "{}",
        s[y + 1]
    );
    let (y, _) = line_with(&s, "? ◆ api-refactor");
    assert!(s[y + 1].contains("cl · host-b · blocked"));
    assert!(
        s[y + 2].contains("? Bash command: rm -rf dist/"),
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

#[test]
fn more_agents_show_as_plus_n() {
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
    line_with(&s, "api-refactor cl +2");
    p.preview = false;
    let s = draw(&mut p, 80, 24);
    line_with(&s, "cl +2 · host-b · blocked");
}

#[test]
fn state_glyphs_carry_their_theme_color_as_a_second_cue() {
    let mut p = personal();
    p.preview = true;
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
    assert_eq!(cell_at(&buf, &s, y, "api-refactor").bg, TuiColor::Blue);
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
        TuiColor::Reset,
        "the default foreground, not ANSI 7"
    );
    assert!(cell.modifier.contains(Modifier::DIM), "dim");
    let (y, _) = line_with(&s, "dotfiles");
    assert_ne!(
        cell_at(&buf, &s, y, "dotfiles").fg,
        TuiColor::Gray,
        "local stays normal"
    );
    line_with(&s, "◔ host-c: loading…");
}

#[test]
fn no_results_board_names_the_mode_and_offers_next_steps() {
    let mut p = personal();
    p.handle(Key::Esc);
    p.handle(Key::Char(']'));
    p.handle(Key::Char('/'));
    type_str(&mut p, "xyzzy");
    let s = draw(&mut p, 80, 24);
    line_with(&s, "/ xyzzy");
    line_with(&s, "0 of 5");
    line_with(&s, "No session matches \"xyzzy\"");
    line_with(&s, "esc [ search All instead (10 items)");
    line_with(&s, "C-u clear the query");
    line_with(&s, "esc ]] search Projects, to start a new session");
    line_with(&s, "◔ host-c is still loading. More may appear.");

    // In normal mode the brackets need no `esc`.
    p.handle(Key::Esc);
    let s = draw(&mut p, 80, 24);
    line_with(&s, "        [ search All instead");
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
    let buf = draw_buf(&mut p, 80, 24);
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
    // The cursor's row shows both marks and keeps the fill.
    let (y, _) = line_with(&s, "│ ▌a●");
    assert_eq!(cell_at(&buf, &s, y, "▌").fg, TuiColor::Magenta);
    assert_eq!(cell_at(&buf, &s, y, "●").fg, TuiColor::Reset);
    assert_eq!(cell_at(&buf, &s, y, "api").bg, TuiColor::Blue);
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
    // Off the cursor row the same kind of text is dim.
    let (y, _) = line_with(&s, "api-ios-build");
    assert!(
        cell_at(&buf, &s, y, "api-ios-build")
            .modifier
            .contains(Modifier::DIM)
    );
}

#[test]
fn the_bookmarks_pane_shows_beside_the_results_when_it_is_on_and_wide() {
    let mut p = personal().with_bookmarks_pane(BookmarksPane::Auto);
    let wide = draw(&mut p, 120, 30);
    let (_, title) = line_with(&wide, "BOOKMARKS");
    assert!(title.contains(" │ "), "beside the results: {title}");
    // The same bookmarks, each with its jump key.
    assert!(wide.iter().any(|l| l.contains("'a ")), "{wide:?}");
    // Too narrow: the results keep the room.
    let narrow = draw(&mut p, 90, 30);
    assert!(!narrow.iter().any(|l| l.contains("BOOKMARKS")));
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
    // A session row: the bookmarks pane, not a preview.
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
    // Narrower than the pane's minimum.
    on_project(&mut p);
    let screen = draw(&mut p, 80, 30);
    assert!(screen.iter().all(|l| !l.contains("PROJECT ·")));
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
        let (_, other) = line_with(&sb, "api-docs-sync");
        if preview {
            assert!(other.contains("api-docs-sync op "), "{other}");
        }
    }
}

/// The Agents list is what is live: running agents, and conversations that ended
/// within the window. Older ones are found by typing (decision 58).
#[test]
fn agents_lists_the_live_and_just_ended_and_hides_old_conversations() {
    let mut p = personal().with_mode(Mode::Agents);
    let s = draw(&mut p, 100, 24);
    let screen = s.join("\n");
    assert!(
        screen.contains("api auth middleware (ended 12m)"),
        "{screen}"
    );
    assert!(!screen.contains("billing refactor plan"), "{screen}");
    assert!(!screen.contains("fix api rate limits"), "{screen}");
    // The header counts what is running and what ended.
    assert!(
        s[0].contains("2 running, 1 done, 1 ended 12m ago"),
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
    p.handle(Key::Char('['));
    p.handle(Key::Char('['));
    p.handle(Key::Char('['));
    p.handle(Key::Char('['));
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
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(s.contains("api auth middleware (ended 12m)"), "{s}");
    clock.store(FAKE_NOW + 10 * 60, Ordering::Relaxed);
    assert!(p.tick());
    let s = draw(&mut p, 100, 24).join("\n");
    assert!(s.contains("api auth middleware (ended 22m)"), "{s}");
    clock.store(FAKE_NOW + 2 * 3600, Ordering::Relaxed);
    assert!(p.tick());
    let s = draw(&mut p, 100, 24).join("\n");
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
    // Anchor below the row that will age out.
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
