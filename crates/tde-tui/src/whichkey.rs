//! tde's own which-key after the sub-prefix (decision 46, P13; board SurfKeys):
//! `prefix a` opens it along the bottom, it waits for one key, and the bind line
//! replays that key in the multiplexer's key table (`tde keys --which-key`).
//!
//! ```text
//! ╭─ which-key · after prefix a ─────────────────────────────────────────────╮
//! │  p  portal               '  jump to mark         :  command line         │
//! │  n  toggle nav           c  toggle context       d  dashboard            │
//! │  o  observe              a  next needs you       ?  all keys             │
//! │ esc cancel                                                               │
//! ╰──────────────────────────────────────────────────────────────────────────╯
//! ```
//!
//! Three columns, two below 60 columns (P15). A key the export does not bind (`p`
//! with no `keys.launch`, say) is drawn muted and does nothing.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::bindfiles::SubEntry;
use crate::keys::Key;
use crate::view::{Look, fit, width};

/// The box's widest: the board's 76 columns.
pub const WIDTH: u16 = 76;

/// The keys that close the which-key with nothing chosen: Esc, `C-c` and `C-g`. A
/// grid entry on one of them could never be chosen, so the export opens the which-key
/// only over keys that are none of these ([`crate::bindfiles::export_tmux_sub`]).
pub const fn cancels(key: Key) -> bool {
    matches!(key, Key::Esc | Key::Ctrl('c' | 'g'))
}

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Keep waiting: a key that is not in the grid, or not there yet.
    Continue,
    /// Close with nothing chosen.
    Cancel,
    /// Close and replay this key after the sub-prefix.
    Chosen(Key),
}

/// The which-key's state: the keys after the sub-prefix and a note for a key
/// that did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhichKey {
    sub: String,
    entries: Vec<SubEntry>,
    note: Option<String>,
}

impl WhichKey {
    /// The which-key for `entries` after `prefix <sub>`
    /// ([`crate::bindfiles::Exports::sub_entries`]); `sub` is the keys after the
    /// prefix, `a` or `a x`.
    pub fn new(sub: impl Into<String>, entries: Vec<SubEntry>) -> Self {
        Self {
            sub: sub.into(),
            entries,
            note: None,
        }
    }

    /// The entries: key, label, and whether it does anything yet.
    pub fn entries(&self) -> &[SubEntry] {
        &self.entries
    }

    /// Take a key.
    pub fn key(&mut self, key: Key) -> Outcome {
        self.note = None;
        if cancels(key) {
            return Outcome::Cancel;
        }
        match self.entries.iter().find(|e| e.key == key) {
            Some(e) if e.live => Outcome::Chosen(e.key),
            Some(e) => {
                self.note = Some(format!("{} {}: not there yet", e.key, e.label));
                Outcome::Continue
            }
            None => {
                self.note = Some(format!("{key}: not a tde key after prefix {}", self.sub));
                Outcome::Continue
            }
        }
    }

    /// The rows of the box for an inner width: the grid, then the footer.
    fn rows(&self, look: &Look, inner: usize) -> Vec<Vec<Span<'static>>> {
        let per = if inner >= 58 { 3 } else { 2 };
        let col = inner.saturating_sub(1) / per;
        let mut out = Vec::new();
        for chunk in self.entries.chunks(per) {
            let mut line = vec![Span::raw(" ")];
            for e in chunk {
                let on = e.live;
                let key_style = if on {
                    look.accent().add_modifier(Modifier::BOLD)
                } else {
                    look.muted()
                };
                let text_style = if on { Style::new() } else { look.muted() };
                let k = e.key.to_string();
                let label = if on {
                    e.label.clone()
                } else {
                    format!("{} (not yet)", e.label)
                };
                let cell = vec![
                    Span::styled(format!(" {k:<2} "), key_style),
                    Span::styled(label, text_style),
                ];
                let cell = fit(cell, col);
                let gap = col.saturating_sub(width(&cell));
                line.extend(cell);
                line.push(Span::raw(" ".repeat(gap)));
            }
            out.push(line);
        }
        let foot = self.note.clone().map_or_else(
            || Span::styled(" esc cancel".to_owned(), look.muted()),
            |n| Span::styled(format!(" {n} · esc cancel"), look.muted()),
        );
        out.push(vec![foot]);
        out
    }
}

/// Draw the which-key box at the bottom left of `area`.
pub fn render_which_key(w: &WhichKey, look: &Look, area: Rect, buf: &mut Buffer) {
    let bw = usize::from(WIDTH.min(area.width));
    if bw < 24 {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: pane too small"),
            area.width,
        );
        return;
    }
    let inner = bw - 2;
    let rows = w.rows(look, inner);
    let h = u16::try_from(rows.len() + 2).unwrap_or(u16::MAX);
    let mut y = area.y + area.height.saturating_sub(h);
    let bw16 = u16::try_from(bw).unwrap_or(WIDTH);
    let mut put = |spans: Vec<Span<'static>>, buf: &mut Buffer| {
        if y < area.y + area.height {
            buf.set_line(area.x, y, &Line::from(spans), bw16);
        }
        y += 1;
    };
    let title = format!(" which-key · after prefix {} ", w.sub);
    put(
        vec![
            Span::styled("╭─", look.faint()),
            Span::styled(title.clone(), Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("{}╮", "─".repeat(inner.saturating_sub(title.width() + 1))),
                look.faint(),
            ),
        ],
        buf,
    );
    for row in rows {
        let row = fit(row, inner);
        let gap = inner.saturating_sub(width(&row));
        let mut line = vec![Span::styled("│", look.faint())];
        line.extend(row);
        line.push(Span::raw(" ".repeat(gap)));
        line.push(Span::styled("│", look.faint()));
        put(line, buf);
    }
    put(
        vec![Span::styled(
            format!("╰{}╯", "─".repeat(inner)),
            look.faint(),
        )],
        buf,
    );
}

#[cfg(test)]
mod tests {
    use tde_core::theme::{Background, ColorDepth};
    use tde_core::{IconSet, Theme};

    use super::*;

    fn sample() -> WhichKey {
        let c = Key::Char;
        let e = |key, label: &str, live| SubEntry {
            key,
            label: label.to_owned(),
            live,
        };
        WhichKey::new(
            "a",
            vec![
                e(c('p'), "portal", false),
                e(c('\''), "jump to mark", true),
                e(c(':'), "command line", true),
                e(c('n'), "toggle nav", true),
                e(c('c'), "toggle context", true),
                e(c('d'), "dashboard", true),
                e(c('o'), "observe", true),
                e(c('a'), "next needs you", true),
                e(c('?'), "all keys", true),
            ],
        )
    }

    fn screen(w: &WhichKey, cols: u16, rows: u16) -> String {
        let area = Rect::new(0, 0, cols, rows);
        let mut buf = Buffer::empty(area);
        render_which_key(
            w,
            &Look::new(Theme::default(), IconSet::Unicode),
            area,
            &mut buf,
        );
        (0..rows)
            .map(|y| {
                (0..cols)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_frame_is_faint_and_the_words_in_it_are_not() {
        let theme = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let look = Look::new(theme.clone(), IconSet::Unicode);
        let area = Rect::new(0, 0, 100, 10);
        let mut buf = Buffer::empty(area);
        render_which_key(&sample(), &look, area, &mut buf);
        let fg = |x, y| buf[(x, y)].style().fg;
        let find = |sym: &str, next: &str| {
            (0..100)
                .flat_map(|x| (0..10).map(move |y| (x, y)))
                .find(|&(x, y)| buf[(x, y)].symbol() == sym && buf[(x + 1, y)].symbol() == next)
                .unwrap_or_else(|| panic!("`{sym}{next}` is drawn"))
        };
        let faint = look.faint().fg;
        assert_ne!(faint, look.muted().fg, "the preset's two greys differ");
        // The frame: the top-left corner, and the bottom-left one.
        let (cx, cy) = find("╭", "─");
        assert_eq!(fg(cx, cy), faint, "top-left corner");
        let (bx, by) = find("╰", "─");
        assert_eq!(fg(bx, by), faint, "bottom-left corner");
        // The grid's words are not decoration.
        let (x, y) = find("j", "u");
        assert_ne!(fg(x, y), faint);
    }

    #[test]
    fn a_key_in_the_grid_is_chosen_and_esc_cancels() {
        let mut w = sample();
        assert_eq!(w.key(Key::Char('n')), Outcome::Chosen(Key::Char('n')));
        assert_eq!(w.key(Key::Char('\'')), Outcome::Chosen(Key::Char('\'')));
        assert_eq!(w.key(Key::Esc), Outcome::Cancel);
        assert_eq!(w.key(Key::Ctrl('c')), Outcome::Cancel);
    }

    #[test]
    fn a_key_not_there_yet_or_not_in_the_grid_says_so_and_waits() {
        let mut w = sample();
        assert_eq!(w.key(Key::Char('p')), Outcome::Continue);
        assert!(screen(&w, 100, 10).contains("p portal: not there yet"));
        assert_eq!(w.key(Key::Char('z')), Outcome::Continue);
        assert!(screen(&w, 100, 10).contains("z: not a tde key after prefix a"));
    }

    #[test]
    fn the_grid_is_three_across_wide_and_two_across_narrow() {
        let w = sample();
        let wide = screen(&w, 100, 10);
        assert!(wide.contains("which-key · after prefix a"), "{wide}");
        let row = wide
            .lines()
            .find(|l| l.contains("portal"))
            .expect("portal row");
        assert!(
            row.contains("jump to mark") && row.contains("command line"),
            "{wide}"
        );
        assert!(wide.contains("portal (not yet)"), "{wide}");
        assert!(!wide.contains("observe (not yet)"), "{wide}");
        let narrow = screen(&w, 50, 10);
        let row = narrow
            .lines()
            .find(|l| l.contains("portal"))
            .expect("portal row");
        assert!(
            row.contains("jump to mark") && !row.contains("command"),
            "{narrow}"
        );
        assert!(narrow.contains("all keys"), "{narrow}");
        assert!(narrow.lines().all(|l| l.width() <= 50), "{narrow}");
    }
}
