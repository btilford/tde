//! Terminal text to styled lines, for pane previews (decision 4).
//!
//! A pane's screen arrives as text with escape sequences ([`tde_adapters`]' capture:
//! tmux `capture-pane -e`, Rex `capture --format=vt`). A [`Renderer`] turns it into
//! ratatui spans. The trait is the seam for libghostty-vt, whose C API is new: until
//! it can be built with no system library and no new toolchain, [`Ansi`] stands in,
//! a small pure-Rust parser that keeps SGR colors and attributes and drops every
//! other control sequence.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

/// One styled line.
pub type Styled = Vec<Span<'static>>;

/// Turns terminal text into styled lines. Runs on the preview worker thread.
pub trait Renderer: Send + Sync + std::fmt::Debug {
    /// The last `max` lines of `text` with their styles, trailing blank lines
    /// dropped. Lines are not cut to a width: the view fits them.
    fn render(&self, text: &str, max: usize) -> Vec<Styled>;
}

/// The pure-Rust renderer: SGR (`ESC [ … m`) colors and attributes, everything else
/// dropped (other CSI sequences, OSC, DCS, APC, SOS and PM strings, 7- and 8-bit).
/// Tabs become spaces to the next multiple of 8, `\r` returns to the start of the
/// line (later text overwrites earlier).
///
/// The work is bounded by what is shown, not by the input: only the last lines are
/// laid out in cells (the ones before are scanned for their SGR state only), and a
/// line keeps at most [`MAX_COLS`] cells, so 4 MiB of tabs cannot become millions of
/// cells.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ansi;

/// The most cells one line keeps; a preview is never wider.
pub const MAX_COLS: usize = 1024;

/// Lines laid out beyond the `max` asked for, to absorb the trailing blank lines a
/// screen capture ends with (a whole screen's worth, at most).
const SLACK: usize = 256;

impl Renderer for Ansi {
    fn render(&self, text: &str, max: usize) -> Vec<Styled> {
        // Find where the tail starts without splitting the whole input.
        let want = max.saturating_add(SLACK);
        let mut start = 0;
        let mut seen = 0;
        for (i, b) in text.bytes().enumerate().rev() {
            if b == b'\n' {
                seen += 1;
                if seen > want {
                    start = i + 1;
                    break;
                }
            }
        }
        let mut style = Style::new();
        // The style the lines before the tail leave behind, as a terminal carries it.
        scan(&text[..start], &mut style);
        let mut out: Vec<Styled> = text[start..]
            .split('\n')
            .map(|line| render_line(line, &mut style))
            .collect();
        while out.last().is_some_and(blank) {
            out.pop();
        }
        let skip = out.len().saturating_sub(max);
        out.drain(..skip);
        out
    }
}

fn blank(l: &Styled) -> bool {
    l.iter().all(|s| s.content.trim().is_empty())
}

/// What one escape introducer starts.
enum Esc {
    /// A control sequence: parameters, then a final byte.
    Csi,
    /// A string up to ST (`ESC \` or 0x9c) or BEL: OSC, DCS, SOS, PM, APC.
    Str,
    /// One more char (a charset selection).
    One,
    /// Nothing more.
    Done,
}

/// The kind of sequence after `ESC c`, or for the 8-bit (C1) introducer `c`.
fn introducer(c: char) -> Esc {
    match c {
        '[' | '\u{9b}' => Esc::Csi,
        ']' | 'P' | 'X' | '^' | '_' | '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
            Esc::Str
        }
        '(' | ')' | '*' | '+' => Esc::One,
        _ => Esc::Done,
    }
}

/// Consume the rest of a sequence of kind `kind` from `chars`, applying SGR to
/// `style`.
fn consume(kind: Esc, chars: &mut std::iter::Peekable<std::str::Chars<'_>>, style: &mut Style) {
    match kind {
        Esc::Csi => {
            let mut params = String::new();
            let mut end = None;
            for p in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&p) {
                    end = Some(p);
                    break;
                }
                // A runaway sequence is not kept whole.
                if params.len() < 256 {
                    params.push(p);
                }
            }
            if end == Some('m') {
                sgr(&params, style);
            }
        }
        Esc::Str => {
            while let Some(p) = chars.next() {
                if p == '\u{7}' || p == '\u{9c}' {
                    break;
                }
                if p == '\u{1b}' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        }
        Esc::One => {
            chars.next();
        }
        Esc::Done => {}
    }
}

/// Escape handling for the char `c`: whether it was (or started) a sequence.
fn escape(
    c: char,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    style: &mut Style,
) -> bool {
    match c {
        '\u{1b}' => {
            let kind = chars.next().map_or(Esc::Done, introducer);
            consume(kind, chars, style);
            true
        }
        '\u{9b}' | '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
            consume(introducer(c), chars, style);
            true
        }
        _ => false,
    }
}

/// Follow `text`'s SGR state into `style`, laying out nothing.
fn scan(text: &str, style: &mut Style) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        escape(c, &mut chars, style);
    }
}

/// One line, the style carried over from the line before (as a terminal does).
fn render_line(line: &str, style: &mut Style) -> Styled {
    // Cells as (char, style): `\r` and tabs need positions, not just appends.
    let mut cells: Vec<(char, Style)> = Vec::new();
    let mut col = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if escape(c, &mut chars, style) {
            continue;
        }
        match c {
            '\r' => col = 0,
            '\t' => {
                let to = ((col / 8 + 1) * 8).min(MAX_COLS);
                while col < to {
                    put(&mut cells, col, ' ', *style);
                    col += 1;
                }
            }
            c if c.is_control() => {}
            c => {
                put(&mut cells, col, c, *style);
                col = (col + 1).min(MAX_COLS);
            }
        }
    }
    // Merge runs of one style into spans.
    let mut out: Styled = Vec::new();
    let mut run = String::new();
    let mut run_style = None;
    for (c, s) in cells {
        if run_style != Some(s) && !run.is_empty() {
            out.push(Span::styled(
                std::mem::take(&mut run),
                run_style.unwrap_or_default(),
            ));
        }
        run_style = Some(s);
        run.push(c);
    }
    if !run.is_empty() {
        out.push(Span::styled(run, run_style.unwrap_or_default()));
    }
    out
}

/// Write `c` at `col`; past [`MAX_COLS`] it is dropped.
fn put(cells: &mut Vec<(char, Style)>, col: usize, c: char, style: Style) {
    if col >= MAX_COLS {
        return;
    }
    if col < cells.len() {
        cells[col] = (c, style);
    } else {
        while cells.len() < col {
            cells.push((' ', Style::new()));
        }
        cells.push((c, style));
    }
}

/// The 16 ANSI colors, as ratatui names them, so the terminal's palette decides.
fn ansi(i: u16) -> Color {
    match i {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        _ => Color::White,
    }
}

/// `5;n` or `2;r;g;b` after a 38 or 48: the color, and how many values it took.
fn extended(rest: &[u16]) -> Option<(Color, usize)> {
    let byte = |v: u16| u8::try_from(v.min(255)).unwrap_or(u8::MAX);
    match rest {
        [5, n, ..] => Some((
            if *n < 16 {
                ansi(*n)
            } else {
                Color::Indexed(byte(*n))
            },
            2,
        )),
        [2, r, g, b, ..] => Some((Color::Rgb(byte(*r), byte(*g), byte(*b)), 4)),
        _ => None,
    }
}

fn number(p: &str) -> u16 {
    p.parse().unwrap_or(0)
}

/// Apply one SGR sequence's parameters to `style`. Groups are `;`-separated; a group
/// may hold `:` sub-parameters (`38:2::r:g:b`, `4:3` for a curly underline), which
/// belong to that group alone.
fn sgr(params: &str, style: &mut Style) {
    let groups: Vec<&str> = if params.is_empty() {
        vec!["0"]
    } else {
        params.split(';').collect()
    };
    let mut i = 0;
    while i < groups.len() {
        let group = groups[i];
        i += 1;
        if let Some((head, subs)) = group.split_once(':') {
            let subs: Vec<&str> = subs.split(':').collect();
            *style = match number(head) {
                // `4:0` is no underline; `4:1`..`4:5` are underline kinds.
                4 => match subs.first().map(|s| number(s)) {
                    Some(0) => style.remove_modifier(Modifier::UNDERLINED),
                    _ => style.add_modifier(Modifier::UNDERLINED),
                },
                p @ (38 | 48) => {
                    // `38:2:<space>:r:g:b` has a color-space slot; `38:2:r:g:b` not.
                    let mut v: Vec<u16> = subs.iter().map(|s| number(s)).collect();
                    if v.first() == Some(&2) && v.len() >= 5 {
                        v.remove(1);
                    }
                    match extended(&v) {
                        Some((c, _)) if p == 38 => style.fg(c),
                        Some((c, _)) => style.bg(c),
                        None => *style,
                    }
                }
                _ => *style,
            };
            continue;
        }
        let p = number(group);
        *style = match p {
            0 => Style::new(),
            1 => style.add_modifier(Modifier::BOLD),
            2 => style.add_modifier(Modifier::DIM),
            3 => style.add_modifier(Modifier::ITALIC),
            4 => style.add_modifier(Modifier::UNDERLINED),
            5 | 6 => style.add_modifier(Modifier::SLOW_BLINK),
            7 => style.add_modifier(Modifier::REVERSED),
            8 => style.add_modifier(Modifier::HIDDEN),
            9 => style.add_modifier(Modifier::CROSSED_OUT),
            22 => style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style.remove_modifier(Modifier::ITALIC),
            24 => style.remove_modifier(Modifier::UNDERLINED),
            25 => style.remove_modifier(Modifier::SLOW_BLINK),
            27 => style.remove_modifier(Modifier::REVERSED),
            28 => style.remove_modifier(Modifier::HIDDEN),
            29 => style.remove_modifier(Modifier::CROSSED_OUT),
            30..=37 => style.fg(ansi(p - 30)),
            // The default foreground: no color of its own, so the cell keeps the
            // surface's ground (`text.body`), as after SGR 0. `Reset` would be the
            // terminal's default, which tmux's inactive `window-style` greys.
            39 => Style { fg: None, ..*style },
            40..=47 => style.bg(ansi(p - 40)),
            49 => style.bg(Color::Reset),
            90..=97 => style.fg(ansi(p - 90 + 8)),
            100..=107 => style.bg(ansi(p - 100 + 8)),
            38 | 48 => {
                let rest: Vec<u16> = groups[i..].iter().take(4).map(|g| number(g)).collect();
                match extended(&rest) {
                    Some((c, n)) => {
                        i += n;
                        if p == 38 { style.fg(c) } else { style.bg(c) }
                    }
                    None => *style,
                }
            }
            _ => *style,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &Styled) -> String {
        l.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn plain_text_is_lines() {
        let out = Ansi.render("one\ntwo\n\n\n", 10);
        assert_eq!(out.iter().map(text).collect::<Vec<_>>(), ["one", "two"]);
    }

    #[test]
    fn sgr_colors_and_attributes_become_styles() {
        let out = Ansi.render(
            "\u{1b}[1;31mred\u{1b}[0m plain \u{1b}[38;5;208mo\u{1b}[38;2;1;2;3mr",
            5,
        );
        let l = &out[0];
        assert_eq!(text(l), "red plain or");
        assert_eq!(
            l[0].style,
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)
        );
        assert_eq!(l[1].style, Style::new());
        assert_eq!(l[2].style.fg, Some(Color::Indexed(208)));
        assert_eq!(l[3].style.fg, Some(Color::Rgb(1, 2, 3)));
    }

    #[test]
    fn bright_and_background_colors_and_resets() {
        let out = Ansi.render("\u{1b}[92;44mok\u{1b}[39;49m.\u{1b}[7mR\u{1b}[27mn", 5);
        let l = &out[0];
        assert_eq!(l[0].style.fg, Some(Color::LightGreen));
        assert_eq!(l[0].style.bg, Some(Color::Blue));
        // 39 clears the foreground, as 0 does: the ground shows through.
        assert_eq!(l[1].style.fg, None);
        assert!(l[2].style.add_modifier.contains(Modifier::REVERSED));
        assert!(!l[3].style.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_style_carries_to_the_next_line_as_on_a_terminal() {
        let out = Ansi.render("\u{1b}[32mone\ntwo\u{1b}[m", 5);
        assert_eq!(out[1][0].style.fg, Some(Color::Green));
    }

    #[test]
    fn other_sequences_are_dropped_not_printed() {
        let out = Ansi.render(
            "\u{1b}]0;title\u{7}\u{1b}[2J\u{1b}[?25l\u{1b}(Bhi\u{1b}]8;;x\u{1b}\\link\u{7}",
            5,
        );
        assert_eq!(text(&out[0]), "hilink");
    }

    #[test]
    fn tabs_and_carriage_returns_move_the_column() {
        let out = Ansi.render("a\tb\nxyz\rA", 5);
        assert_eq!(text(&out[0]), "a       b");
        assert_eq!(text(&out[1]), "Ayz");
    }

    #[test]
    fn four_mib_of_tabs_is_bounded_by_the_columns_kept() {
        // The 4 MiB a preview command may print, all tabs: 33M cells before the cap.
        let mut s = "\t".repeat(4 << 20);
        s.push('x');
        let start = std::time::Instant::now();
        let out = Ansi.render(&s, MAX_LINES_TEST);
        let cells: usize = out
            .iter()
            .flatten()
            .map(|sp| sp.content.chars().count())
            .sum();
        assert!(cells <= MAX_COLS, "{cells} cells");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn many_lines_lay_out_only_the_tail_and_keep_the_carried_style() {
        let mut s = String::from("\u{1b}[31m");
        for i in 0..200_000 {
            s.push_str(&format!("line {i}\n"));
        }
        let start = std::time::Instant::now();
        let out = Ansi.render(&s, 3);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(text(&out[2]), "line 199999");
        assert_eq!(
            out[0][0].style.fg,
            Some(Color::Red),
            "the style from line 1"
        );
    }

    #[test]
    fn string_sequences_and_8_bit_csi_print_nothing() {
        let out = Ansi.render(
            "a\u{1b}_Gf=100;AAAA\u{1b}\\b\u{1b}Pq#0\u{1b}\\c\u{9b}31mX\u{90}dcs\u{9c}d\u{1b}^pm\u{7}e",
            5,
        );
        assert_eq!(text(&out[0]), "abcXde");
        let x = out[0]
            .iter()
            .find(|sp| sp.content.contains('X'))
            .expect("X");
        assert_eq!(x.style.fg, Some(Color::Red));
    }

    #[test]
    fn a_curly_underline_is_an_underline_only() {
        let out = Ansi.render("\u{1b}[4:3mx\u{1b}[4:0my", 5);
        assert_eq!(
            out[0][0].style.add_modifier,
            Modifier::UNDERLINED,
            "not italic"
        );
        assert!(!out[0][1].style.add_modifier.contains(Modifier::UNDERLINED));
    }

    const MAX_LINES_TEST: usize = 200;

    #[test]
    fn keeps_the_last_lines() {
        let s: String = (0..50).map(|i| format!("line {i}\n")).collect();
        let out = Ansi.render(&s, 3);
        assert_eq!(
            out.iter().map(text).collect::<Vec<_>>(),
            ["line 47", "line 48", "line 49"]
        );
    }

    #[test]
    fn colon_sub_parameters_and_junk_do_not_panic() {
        let out = Ansi.render("\u{1b}[38:2::9:8:7mx\u{1b}[38;5m\u{1b}[99999;1my\u{1b}[", 5);
        assert_eq!(out[0][0].style.fg, Some(Color::Rgb(9, 8, 7)));
        assert_eq!(text(&out[0]), "xy");
    }
}
