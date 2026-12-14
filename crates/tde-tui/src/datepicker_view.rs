//! Drawing the date picker, after the History design's "Date picker" mockup
//! (decision 7 of the history design, decision 58 of the epic).
//!
//! ```text
//! ╭─ Date ──────────────────────────────────────╮
//! │ > since mon▏                                │
//! │ = Mon 16 – Thu 19 Nov                       │
//! ├─ Presets ────┬─ Month ──────────────────────┤
//! │▌ Today       │       ‹ November 2026 ›      │
//! │▌ Yesterday   │  Mo Tu We Th Fr Sa Su        │
//! │▌▸This week   │                     1        │
//! │▌ Last week   │   2  3  4  5  6  7  8        │
//! │▌ ...         │ ...                          │
//! │ j k move  Tab grid  / type  Enter apply  Esc│
//! ╰─────────────────────────────────────────────╯
//! ```
//!
//! Every color is a theme token: the marked range is the selected fill, today is
//! bold and underlined in the accent, the cursor is the selection token reversed, a
//! problem with the text is the error status color. Each section (input, presets,
//! month; Tab moves the focus) is named in the edge above it; the focused one's name
//! is in `border.focus`, bold, its rows have `▌` in `border.focus` down their first
//! column (above: the presets), and its inside is on `bg.focus` when that is set.
//! The edges are `text.muted` throughout.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::State;
use tde_core::daterange::{self, Date, Preset, Range, month_name};
use unicode_width::UnicodeWidthStr;

use crate::datepicker::{DatePicker, Focus, TimeField};
use crate::focus::{self, FocusStyle};
use crate::view::{Look, fit, hints, pad, pad_left, width};

type Spans = Vec<Span<'static>>;

/// The popup's width: the design canvas's 47 columns.
pub const WIDTH: u16 = 47;
/// The popup's height: borders, input, preview, rule, nine body rows and the hints.
pub const HEIGHT: u16 = 15;
/// Narrowest the popup is drawn: presets, rule and a month grid.
const MIN_WIDTH: u16 = 41;

/// Presets column: the gutter, a marker and the label (`Last 30 days` fills it).
const PRESETS: usize = 14;
/// A grid cell: a space and two digits.
const CELL: usize = 3;

/// Draw the picker centered in `area`.
pub fn render_date_picker(p: &DatePicker, look: &Look, area: Rect, buf: &mut Buffer) {
    if area.width < MIN_WIDTH || area.height < HEIGHT {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: pane too small"),
            area.width,
        );
        return;
    }
    let w = usize::from(WIDTH.min(area.width));
    let iw = w - 2;
    let left = area.x + (area.width - u16::try_from(w).unwrap_or(WIDTH)) / 2;
    let top = area.y + (area.height - HEIGHT) / 2;
    let mut y = top;
    let mut put = |spans: Spans, buf: &mut Buffer| {
        buf.set_line(
            left,
            y,
            &Line::from(spans),
            u16::try_from(w).unwrap_or(WIDTH),
        );
        y += 1;
    };
    // Three sections take the focus in turn (Tab): the input, the presets and the
    // month. Each has a name in the edge above it: `Date` in the top edge (the input
    // owns the top of the popup), `Presets` and `Month` in the rule under the input.
    // The focused section's name is in `border.focus`, bold, the others muted; its
    // rows have `▌` in `border.focus` down their first column, and its inside is on
    // `bg.focus` when that is set. Every edge, the rule and the column between
    // presets and month stay muted: they are shared, so coloring part of them drew
    // open, ambiguous shapes. The hints belong to no section.
    let focus = p.focus();
    let theme = &look.theme;
    let edge = look.muted();
    let label = |name: &str, focused: bool| -> Span<'static> {
        let style = if focused {
            FocusStyle::of(theme, true).title
        } else {
            look.muted()
        };
        Span::styled(name.to_owned(), style)
    };
    // A section's rows: the gutter in their first column, on the fill when focused.
    let rows = |section: Focus, line: Spans| -> Spans {
        let on = focus == section;
        FocusStyle::fill_only(theme, on).on_fill(focus::with_gutter(theme, on, line))
    };

    put(
        focus::top(
            vec![label("Date", focus == Focus::Input)],
            Vec::new(),
            edge,
            w,
        ),
        buf,
    );
    put(
        focus::side(rows(Focus::Input, pad_to(input_line(p, look), iw)), edge, w),
        buf,
    );
    put(
        focus::side(
            rows(Focus::Input, pad_to(preview_line(p, look), iw)),
            edge,
            w,
        ),
        buf,
    );
    let grid_w = iw - PRESETS - 1;
    // `├─ Presets ────┬─ Month ─────┤`: each name heads the column under it, the
    // `┬` over the `│` between them, measured from what is drawn.
    let mut rule = vec![Span::styled("├", edge)];
    rule.extend(named_edge(
        label("Presets", focus == Focus::Presets),
        PRESETS,
        edge,
    ));
    rule.push(Span::styled("┬", edge));
    rule.extend(named_edge(
        label("Month", focus == Focus::Grid),
        grid_w,
        edge,
    ));
    rule.push(Span::styled("┤", edge));
    put(rule, buf);

    let presets = preset_rows(p, look);
    let grid = grid_rows(p, look, grid_w - 1);
    for i in 0..9 {
        let left = presets.get(i).cloned().unwrap_or_default();
        // The grid's gutter goes in front of its rows: they lead with a day's space,
        // and `▌21` would read as part of the number.
        let mut right = vec![Span::raw(" ")];
        right.extend(grid.get(i).cloned().unwrap_or_default());
        let mut row = vec![Span::styled("│", edge)];
        row.extend(rows(Focus::Presets, pad_to(left, PRESETS)));
        row.push(Span::styled("│", edge));
        row.extend(rows(Focus::Grid, pad_to(right, grid_w)));
        row.push(Span::styled("│", edge));
        put(row, buf);
    }

    let mut keys: Spans = Vec::new();
    hints(&mut keys, look, &hint_pairs(p));
    // `hints` leads with two spaces; one is the margin.
    if let Some(first) = keys.first_mut() {
        *first = Span::raw(" ");
    }
    put(focus::side(keys, edge, w), buf);
    put(focus::bottom(edge, w), buf);

    // The cursor: only in the input line, where text is typed.
    if p.focus() == Focus::Input {
        let col = 1 + 2 + p.input().width();
        let x = left + u16::try_from(col.min(iw)).unwrap_or(0);
        if let Some(cell) = buf.cell_mut((x, top + 1)) {
            cell.set_style(Style::new().add_modifier(Modifier::REVERSED));
        }
    }
}

/// `spans` cut or padded to exactly `w` columns.
fn pad_to(spans: Spans, w: usize) -> Spans {
    let mut out = fit(spans, w);
    let n = width(&out);
    if n < w {
        out.push(Span::raw(" ".repeat(w - n)));
    }
    out
}

/// `─ name ────`, exactly `room` wide: a section's name in a shared edge.
fn named_edge(name: Span<'static>, room: usize, edge: Style) -> Spans {
    let used = 3 + name.content.width();
    vec![
        Span::styled("─ ", edge),
        name,
        Span::styled(format!(" {}", "─".repeat(room.saturating_sub(used))), edge),
    ]
}

fn input_line(p: &DatePicker, look: &Look) -> Spans {
    let focused = p.focus() == Focus::Input;
    let prompt = Span::styled(
        ">",
        if focused {
            look.accent().add_modifier(Modifier::BOLD)
        } else {
            look.muted()
        },
    );
    let text = if p.input().is_empty() && !focused {
        Span::styled(" / to type: 2w, yesterday, since mon", look.muted())
    } else {
        Span::raw(format!(" {}", p.input()))
    };
    vec![Span::raw(" "), prompt, text]
}

/// `= Mon 16 – Thu 19 Nov` or `! why`.
fn preview_line(p: &DatePicker, look: &Look) -> Spans {
    match p.preview() {
        Ok(range) => vec![
            Span::raw(" "),
            Span::styled("=", look.muted()),
            Span::raw(format!(" {}", range.describe(p.today()))),
        ],
        Err(_) if p.input().trim().is_empty() => {
            vec![Span::raw(" "), Span::styled("= type a range", look.muted())]
        }
        Err(e) => vec![
            Span::raw(" "),
            Span::styled(
                format!("{} {e}", look.icons.state(State::Error)),
                look.state(State::Error),
            ),
        ],
    }
}

fn preset_rows(p: &DatePicker, look: &Look) -> Vec<Spans> {
    Preset::ALL
        .iter()
        .map(|preset| {
            let on = *preset == p.preset();
            let marker = if on { "▸" } else { " " };
            // The first column is the section's gutter.
            let text = pad(&format!(" {marker}{}", preset.label()), PRESETS);
            let style = match (on, p.focus()) {
                (true, Focus::Presets) => look.selected().add_modifier(Modifier::BOLD),
                (true, _) => Style::new().add_modifier(Modifier::BOLD),
                _ => Style::new(),
            };
            vec![Span::styled(text, style)]
        })
        .collect()
}

/// The month grid's rows: the month, the weekdays, up to six weeks and the times.
fn grid_rows(p: &DatePicker, look: &Look, w: usize) -> Vec<Spans> {
    let (year, month) = p.month();
    let marked = p.marked();
    let mut rows: Vec<Spans> = Vec::new();

    let title = format!("‹ {} {year} ›", month_name(month));
    rows.push(vec![Span::styled(
        pad_left(&title, (w + title.width()) / 2),
        Style::new().add_modifier(Modifier::BOLD),
    )]);
    rows.push(vec![Span::styled(
        p.week_start()
            .days()
            .iter()
            .map(|d| format!(" {}", d.two()))
            .collect::<String>(),
        look.muted(),
    )]);
    for week in daterange::month_weeks(year, month, p.week_start()) {
        rows.push(
            week.iter()
                .map(|slot| {
                    slot.map_or_else(|| Span::raw(" ".repeat(CELL)), |d| cell(p, look, marked, d))
                })
                .collect(),
        );
    }
    // Times sit under the grid, in a fixed row so the popup does not jump.
    rows.resize(8, Vec::new());
    rows.push(times_row(p, look));
    rows
}

fn cell(p: &DatePicker, look: &Look, marked: Option<Range>, d: Date) -> Span<'static> {
    let in_range = marked.is_some_and(|r| covers(r, d));
    let mut style = if in_range {
        look.selected()
    } else {
        Style::new()
    };
    let mark = Modifier::BOLD | Modifier::UNDERLINED;
    if d == p.today() {
        // On the range's fill every text is `text.selected`: today keeps its
        // underline there, and the accent outside it.
        style = if in_range {
            style.add_modifier(mark)
        } else {
            style.patch(look.accent().add_modifier(mark))
        };
    }
    if p.focus() == Focus::Grid && d == p.cursor() {
        style = if style.add_modifier.contains(Modifier::REVERSED) {
            // Already on the reverse-video fill: marked by bold and an underline.
            style.add_modifier(mark)
        } else {
            style.patch(
                Look::fg(look.theme.selection).add_modifier(Modifier::BOLD | Modifier::REVERSED),
            )
        };
    }
    if p.anchor() == Some(d) {
        style = style.add_modifier(Modifier::BOLD);
    }
    Span::styled(format!("{:>CELL$}", d.day()), style)
}

/// Whether `r` includes any of the day `d`.
fn covers(r: Range, d: Date) -> bool {
    let from = daterange::LocalDateTime::midnight(d);
    let to = daterange::LocalDateTime::midnight(d.add_days(1));
    r.start.is_none_or(|s| s < to) && r.end.is_none_or(|e| e > from)
}

fn times_row(p: &DatePicker, look: &Look) -> Spans {
    let Some(t) = p.times() else {
        return Vec::new();
    };
    let clock = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    let field = |text: String, which: TimeField| {
        let on = t.editing == Some(which);
        Span::styled(
            text,
            if on {
                Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::new()
            },
        )
    };
    vec![
        Span::styled(" time ", look.muted()),
        field(clock(t.start), TimeField::Start),
        Span::styled(" → ", look.muted()),
        field(clock(t.end), TimeField::End),
    ]
}

fn hint_pairs(p: &DatePicker) -> Vec<(String, &'static str)> {
    let pairs: &[(&str, &'static str)] = match p.focus() {
        Focus::Presets => &[
            ("Tab", "grid"),
            ("/", "type"),
            ("Enter", "apply"),
            ("Esc", "close"),
        ],
        Focus::Grid if p.times().is_some_and(|t| t.editing.is_some()) => {
            &[("j k", "±15m"), ("J K", "±1h"), ("t", "next"), ("↵", "ok")]
        }
        Focus::Grid => &[
            ("hjkl", "day"),
            ("HL", "month"),
            ("v", "range"),
            ("t", "time"),
            ("↵", "ok"),
        ],
        Focus::Input => &[("Enter", "apply"), ("Esc", "back"), ("Tab", "next")],
    };
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color as TuiColor;
    use tde_core::daterange::WeekStart;
    use tde_core::{IconSet, Theme};

    use super::*;
    use crate::keys::Key;

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).expect("a real date")
    }

    /// Thursday 19 November 2026.
    fn picker() -> DatePicker {
        DatePicker::new(d(2026, 11, 19), WeekStart::Monday)
    }

    fn draw(p: &DatePicker, w: u16, h: u16) -> Buffer {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        render_date_picker(p, &look, buf.area, &mut buf);
        buf
    }

    fn lines(buf: &Buffer) -> Vec<String> {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn find(buf: &Buffer, needle: &str) -> (u16, u16) {
        let screen = lines(buf);
        screen
            .iter()
            .enumerate()
            .find_map(|(y, l)| {
                let at = l.find(needle)?;
                let x = l[..at].chars().count();
                Some((u16::try_from(x).ok()?, u16::try_from(y).ok()?))
            })
            .unwrap_or_else(|| panic!("no {needle:?} in\n{}", screen.join("\n")))
    }

    #[test]
    fn draws_the_mockup() {
        let buf = draw(&picker(), 47, 15);
        let screen = lines(&buf);
        assert_eq!(screen.len(), 15);
        assert!(screen[0].starts_with("╭─ Date "), "{}", screen[0]);
        assert!(screen[1].contains("> "), "{}", screen[1]);
        assert!(screen[2].contains("= Thu 19 Nov"), "{}", screen[2]);
        for preset in [
            "Today",
            "Yesterday",
            "This week",
            "Last week",
            "Last 7 days",
            "Last 30 days",
            "This month",
            "All time",
        ] {
            assert!(screen.iter().any(|l| l.contains(preset)), "{preset}");
        }
        assert!(screen.iter().any(|l| l.contains("‹ November 2026 ›")));
        assert!(screen.iter().any(|l| l.contains("Mo Tu We Th Fr Sa Su")));
        // November 2026 begins on a Sunday: the 1st is alone in the first week.
        assert!(
            screen
                .iter()
                .any(|l| l.contains("│                     1 ")),
            "{}",
            screen.join("\n")
        );
        assert!(screen.iter().any(|l| l.contains("30")));
        assert!(screen[13].contains("Tab grid"), "{}", screen[13]);
        assert!(screen[14].starts_with('╰') && screen[14].ends_with('╯'));
        // Every row is the popup's width, so the box has no ragged edge.
        for l in &screen[..15] {
            assert_eq!(l.chars().count(), 47, "{l:?}");
        }
    }

    fn draw_in(p: &DatePicker, theme: Theme) -> Buffer {
        let look = Look::new(theme, IconSet::Unicode);
        let mut buf = Buffer::empty(Rect::new(0, 0, 47, 15));
        render_date_picker(p, &look, buf.area, &mut buf);
        buf
    }

    #[test]
    fn the_focused_section_is_named_in_border_focus_and_the_edges_stay_muted() {
        let theme = Theme::default();
        let focus = crate::view::tui_color(theme.border_focus);
        let muted = crate::view::tui_color(theme.text_muted);
        let mut p = picker();
        let screen = lines(&draw_in(&p, theme.clone()));
        assert!(
            screen[3].starts_with("├─ Presets ────┬─ Month ──"),
            "{}",
            screen[3]
        );
        assert!(screen[3].ends_with('┤'), "{}", screen[3]);
        // Every edge is muted whichever section has the focus: the corners, the
        // sides, the rule and the column, the `┬` where they meet included.
        let edges = [
            (0, 0),
            (46, 0),
            (0, 1),
            (46, 2),
            (0, 3),
            (1, 3),
            (13, 3),
            (15, 3),
            (30, 3),
            (46, 3),
            (0, 5),
            (15, 5),
            (46, 5),
            (0, 14),
        ];
        let name = |buf: &Buffer, needle: &str| {
            let (x, y) = find(buf, needle);
            (
                buf[(x, y)].fg,
                buf[(x, y)].modifier.contains(Modifier::BOLD),
            )
        };
        // Presets (the first focus), then the month, then the input.
        let steps: [(Option<Key>, Focus, &str); 3] = [
            (None, Focus::Presets, "Presets"),
            (Some(Key::Tab), Focus::Grid, "Month"),
            (Some(Key::Char('/')), Focus::Input, "Date"),
        ];
        for (key, want, named) in steps {
            if let Some(k) = key {
                p.key(k);
            }
            assert_eq!(p.focus(), want);
            let buf = draw_in(&p, theme.clone());
            for (x, y) in edges {
                assert_eq!(buf[(x, y)].fg, muted, "{want:?}: edge at {x},{y}");
            }
            for other in ["Presets", "Month", "Date"] {
                if other == named {
                    assert_eq!(name(&buf, other), (focus, true), "{want:?}: {other}");
                } else {
                    assert_eq!(name(&buf, other), (muted, false), "{want:?}: {other}");
                }
            }
        }
    }

    #[test]
    fn the_focused_section_has_a_bar_down_its_gutter_with_no_fill() {
        // bg.focus off (the default): the bar is what marks the section, besides
        // its name. Input rows 1-2 at column 1, presets and month rows 4-12 at
        // columns 1 and 16.
        let theme = Theme::default();
        let focus = crate::view::tui_color(theme.border_focus);
        let input = [(1, 1), (1, 2)];
        let presets: Vec<(u16, u16)> = (4..13).map(|y| (1, y)).collect();
        let month: Vec<(u16, u16)> = (4..13).map(|y| (16, y)).collect();
        let mut p = picker();
        let steps: [(Option<Key>, Focus); 3] = [
            (None, Focus::Presets),
            (Some(Key::Tab), Focus::Grid),
            (Some(Key::Char('/')), Focus::Input),
        ];
        for (key, want) in steps {
            if let Some(k) = key {
                p.key(k);
            }
            assert_eq!(p.focus(), want);
            let buf = draw_in(&p, theme.clone());
            for (section, cells) in [
                (Focus::Input, &input[..]),
                (Focus::Presets, &presets[..]),
                (Focus::Grid, &month[..]),
            ] {
                for &(x, y) in cells {
                    let c = &buf[(x, y)];
                    if section == want {
                        assert_eq!(c.symbol(), "▌", "{want:?}: {x},{y}");
                        assert_eq!(c.fg, focus, "{want:?}: {x},{y}");
                    } else {
                        assert_eq!(c.symbol(), " ", "{want:?}: {section:?} at {x},{y}");
                    }
                    assert_eq!(c.bg, TuiColor::Reset, "no fill: {x},{y}");
                }
            }
            // Same size whichever has the focus: the hints and the bottom edge stay put.
            let screen = lines(&buf);
            assert!(screen[14].starts_with('╰') && screen[14].ends_with('╯'));
            assert!(
                screen.iter().all(|l| l.width() <= 47),
                "{}",
                screen.join("\n")
            );
        }
    }

    #[test]
    fn readable_at_50_columns_every_preset_whole() {
        let p = picker();
        let buf = draw(&p, 50, 15);
        let screen = lines(&buf);
        for preset in Preset::ALL {
            assert!(
                screen
                    .iter()
                    .any(|l| l.contains(&format!("│▌ {}", preset.label()))
                        || l.contains(&format!("│▌▸{}", preset.label()))),
                "{}: {}",
                preset.label(),
                screen.join("\n")
            );
        }
        assert!(screen.iter().any(|l| l.contains("  16 17 18 19 20 21 22")));
    }

    #[test]
    fn bg_focus_fills_the_focused_section_and_the_range_keeps_its_fill() {
        let theme = Theme {
            bg_focus: tde_core::Color::Indexed(236),
            ..Theme::default()
        };
        let fill = TuiColor::Indexed(236);
        let mut p = picker();
        let buf = draw_in(&p, theme.clone());
        // Presets: their cells are filled, the chosen one keeps reverse video.
        assert_eq!(buf[(2, 5)].bg, fill, "Yesterday");
        assert_eq!(buf[(14, 12)].bg, fill, "a blank cell of the column");
        let (x, y) = find(&buf, "Today");
        assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
        assert_ne!(buf[(x, y)].bg, fill);
        assert_eq!(buf[(0, 5)].bg, TuiColor::Reset, "never the edge");
        assert_eq!(buf[(30, 5)].bg, TuiColor::Reset, "never the month");
        assert_eq!(buf[(5, 1)].bg, TuiColor::Reset, "never the input");
        // The month: filled, the marked range still the selected fill.
        p.key(Key::Tab);
        let buf = draw_in(&p, theme.clone());
        assert_eq!(buf[(30, 4)].bg, fill);
        assert_eq!(buf[(2, 5)].bg, TuiColor::Reset);
        // Today, the marked range of the `Today` preset.
        let (x, y) = find(&buf, " 16 17 18 19 20 21 22");
        assert!(buf[(x + 10, y)].modifier.contains(Modifier::REVERSED));
        assert_ne!(buf[(x + 10, y)].bg, fill);
        assert_eq!(buf[(x + 1, y)].bg, fill, "the 16th, outside it");
        // Unset, nothing is filled.
        let buf = draw_in(&p, Theme::default());
        assert_eq!(buf[(30, 4)].bg, TuiColor::Reset);
    }

    #[test]
    fn a_week_start_of_sunday_changes_the_header() {
        let p = DatePicker::new(d(2026, 11, 19), WeekStart::Sunday);
        let screen = lines(&draw(&p, 47, 15));
        assert!(screen.iter().any(|l| l.contains("Su Mo Tu We Th Fr Sa")));
    }

    #[test]
    fn the_range_is_filled_and_today_is_marked_with_theme_tokens() {
        let mut p = picker();
        p.key(Key::Char('j'));
        p.key(Key::Char('j'));
        let buf = draw(&p, 47, 15);
        // The default fill is reverse video (`bg.selected: inverse`).
        let filled = |x, y| {
            let st: ratatui::style::Style = buf[(x, y)].style();
            st.add_modifier.contains(Modifier::REVERSED)
        };
        // "This week" is Mon 16 to Sun 22: both ends are filled, the 15th is not.
        let (x, y) = find(&buf, " 16 17 18 19 20 21 22");
        assert!(filled(x + 1, y), "16 is in the range");
        assert!(filled(x + 19, y), "22 is in the range");
        let (x15, y15) = find(&buf, "9 10 11 12 13 14 15");
        assert!(!filled(x15 + 17, y15), "15 is not");
        // Today, in the range, is underlined in the fill's text color, not the accent
        // (a palette color on the fill is what made it unreadable).
        let t = buf[(x + 10, y)].style();
        assert!(t.add_modifier.contains(Modifier::UNDERLINED), "{t:?}");
        assert!(filled(x + 10, y));
        assert_ne!(t.fg, Some(TuiColor::Magenta));
        // Out of the range, today carries the accent.
        let mut p = picker();
        p.key(Key::Char('j'));
        let buf = draw(&p, 47, 15);
        let (x, y) = find(&buf, " 16 17 18 19 20 21 22");
        let t = buf[(x + 10, y)].style();
        assert!(t.add_modifier.contains(Modifier::UNDERLINED), "{t:?}");
        assert_eq!(t.fg, Some(TuiColor::Magenta), "the accent token");
    }

    #[test]
    fn the_selected_preset_is_marked() {
        let mut p = picker();
        p.key(Key::Char('j'));
        let screen = lines(&draw(&p, 47, 15));
        assert!(screen.iter().any(|l| l.contains("▸Yesterday")));
        assert!(!screen.iter().any(|l| l.contains("▸Today")));
        assert!(screen[2].contains("= Wed 18 Nov"), "{}", screen[2]);
    }

    #[test]
    fn the_input_line_shows_the_text_and_resolves_it() {
        let p = picker().with_input("since mon");
        let buf = draw(&p, 47, 15);
        let screen = lines(&buf);
        assert!(screen[1].contains("> since mon"), "{}", screen[1]);
        assert!(screen[2].contains("= Mon 16 – Thu 19 Nov"), "{}", screen[2]);
        // The cursor sits after the text.
        let cursor = buf[(1 + 2 + 9, 1)].style();
        assert!(cursor.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn text_that_does_not_parse_says_why_inline() {
        let p = picker().with_input("nov 31");
        let screen = lines(&draw(&p, 47, 15));
        assert!(
            screen[2].contains("November has 30 days, not 31"),
            "{}",
            screen[2]
        );
        let p = picker().with_input("banana");
        let buf = draw(&p, 47, 15);
        let (x, y) = find(&buf, "don't know");
        assert_eq!(
            buf[(x, y)].style().fg,
            Some(TuiColor::Red),
            "the error status color"
        );
    }

    #[test]
    fn a_range_that_crosses_a_month_shows_where_it_begins() {
        let p = DatePicker::new(d(2027, 1, 3), WeekStart::Monday).with_input("nov 3..nov 9");
        let screen = lines(&draw(&p, 47, 15));
        assert!(
            screen.iter().any(|l| l.contains("‹ November 2026 ›")),
            "{}",
            screen.join("\n")
        );
    }

    #[test]
    fn grid_cursor_and_times_show_on_the_grid() {
        let p = picker()
            .with_cursor(d(2026, 12, 25))
            .with_times(9 * 60, 17 * 60);
        let buf = draw(&p, 47, 15);
        let screen = lines(&buf);
        assert!(screen.iter().any(|l| l.contains("‹ December 2026 ›")));
        assert!(
            screen.iter().any(|l| l.contains("time 09:00 → 17:00")),
            "{}",
            screen.join("\n")
        );
        assert!(
            screen[2].contains("Fri 25 Dec 09:00 → Fri 25 Dec 17:00"),
            "{}",
            screen[2]
        );
        let (x, y) = find(&buf, " 21 22 23 24 25 26 27");
        assert!(
            buf[(x + 13, y)]
                .style()
                .add_modifier
                .contains(Modifier::REVERSED),
            "the cursor"
        );
    }

    #[test]
    fn centers_in_a_larger_area_and_refuses_a_tiny_one() {
        let buf = draw(&picker(), 120, 30);
        let screen = lines(&buf);
        let (x, y) = find(&buf, "╭─ Date");
        assert_eq!((x, y), (36, 7), "centered in 120x30");
        assert!(screen[0].is_empty());
        let screen = lines(&draw(&picker(), 30, 10));
        assert!(screen[0].contains("too small"));
        // The phone width still fits.
        let screen = lines(&draw(&picker(), 50, 15));
        assert!(screen[0].contains("╭─ Date"));
    }

    #[test]
    fn narrow_areas_cut_the_hints_not_the_box() {
        let screen = lines(&draw(&picker(), 41, 15));
        for l in &screen {
            assert!(l.chars().count() <= 41, "{l:?}");
        }
        assert!(screen[14].starts_with('╰') && screen[14].ends_with('╯'));
    }
}
