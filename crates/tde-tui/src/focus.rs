//! The focused section, drawn the same way on every surface that has more than one
//! section to move between (the dashboard's cards and its "needs a decision"
//! column, configure's panes, the date picker's input, presets and month).
//!
//! ```text
//! ╭─ 4 · agent hooks ─────────╮   focused: frame and title in `border.focus`
//! │ ▌[x] claude               │   (title bold), inside filled with `bg.focus`
//! ╰───────────────────────────╯   when it is set
//! ╭─ PREVIEW ─────────────────╮   unfocused: frame in `text.muted`, title as is,
//! │ WILL WRITE                │   no fill
//! ╰───────────────────────────╯
//! ```
//!
//! The fill never covers a span that brings its own background: the selected row's
//! `bg.selected` (or its reverse video) stays distinct on top of `bg.focus`.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use tde_core::{Color, Theme};

use crate::view::{Look, tui_color};

type Spans = Vec<Span<'static>>;

/// How a section's frame is drawn: focused or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The frame's edges.
    pub border: Style,
    /// Patched onto the title's spans.
    pub title: Style,
    /// The background inside the frame: `bg.focus` when focused and set, else none.
    pub fill: Style,
}

/// The frame of a section, `focused` or not.
pub fn frame(theme: &Theme, focused: bool) -> Frame {
    if !focused {
        return Frame {
            border: Look::fg(theme.text_muted),
            title: Style::new(),
            fill: Style::new(),
        };
    }
    let fill = match theme.bg_focus {
        // `default` (and the attributes that are not a color) draw no fill.
        Color::Default | Color::Dim | Color::Inverse => Style::new(),
        c => Style::new().bg(tui_color(c)),
    };
    Frame {
        border: Look::fg(theme.border_focus),
        title: Look::fg(theme.border_focus).add_modifier(Modifier::BOLD),
        fill,
    }
}

impl Frame {
    /// `spans` on the fill: each span without a background of its own takes it.
    /// Reverse video counts as a background of its own (the default selected row).
    pub fn fill(&self, spans: Spans) -> Spans {
        let Some(bg) = self.fill.bg else {
            return spans;
        };
        spans
            .into_iter()
            .map(|mut s| {
                if s.style.bg.is_none() && !s.style.add_modifier.contains(Modifier::REVERSED) {
                    s.style = s.style.bg(bg);
                }
                s
            })
            .collect()
    }

    /// The title's spans in the frame's title style.
    pub fn title(&self, spans: Spans) -> Spans {
        spans
            .into_iter()
            .map(|s| {
                let style = s.style.patch(self.title);
                Span::styled(s.content, style)
            })
            .collect()
    }

    /// The top edge, `╭─ title ──── right ─╮`, `w` wide.
    pub fn top(&self, title: Spans, right: Spans, w: usize) -> Spans {
        crate::dash_view::top(self.title(title), right, self.border, w)
    }

    /// A body line between the edges, `w` wide, the inside on the fill.
    pub fn side(&self, line: Spans, w: usize) -> Spans {
        let mut out = crate::dash_view::side(line, self.border, w);
        let n = out.len();
        if n >= 2 {
            let inner: Spans = out.drain(1..n - 1).collect();
            let inner = self.fill(inner);
            let last = out.pop();
            out.extend(inner);
            out.extend(last);
        }
        out
    }

    /// The bottom edge, `w` wide.
    pub fn bottom(&self, w: usize) -> Spans {
        crate::dash_view::bottom(self.border, w)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color as TuiColor;

    use super::*;

    #[test]
    fn focused_is_border_focus_and_bold_unfocused_is_muted() {
        let theme = Theme::default();
        let on = frame(&theme, true);
        assert_eq!(on.border.fg, Some(tui_color(theme.border_focus)));
        assert_eq!(on.title.fg, Some(tui_color(theme.border_focus)));
        assert!(on.title.add_modifier.contains(Modifier::BOLD));
        let off = frame(&theme, false);
        assert_eq!(off.border, Look::fg(theme.text_muted));
        assert_eq!(off.title, Style::new());
        assert_eq!(off.fill, Style::new());
    }

    #[test]
    fn the_fill_is_absent_by_default_and_spares_a_selected_row() {
        let theme = Theme::default();
        assert_eq!(frame(&theme, true).fill.bg, None);
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        let on = frame(&theme, true);
        assert_eq!(on.fill.bg, Some(TuiColor::Indexed(236)));
        assert_eq!(frame(&theme, false).fill.bg, None);
        let look = Look::new(theme.clone(), tde_core::IconSet::Unicode);
        let spans = on.fill(vec![
            Span::raw("plain"),
            Span::styled("muted", look.muted()),
            Span::styled("chosen", look.selected()),
        ]);
        assert_eq!(spans[0].style.bg, Some(TuiColor::Indexed(236)));
        assert_eq!(spans[1].style.bg, Some(TuiColor::Indexed(236)));
        assert_eq!(spans[1].style.fg, look.muted().fg, "text keeps its color");
        assert_eq!(
            spans[2].style,
            look.selected(),
            "the selected row is its own"
        );
        // A colored `bg.selected` keeps its color too.
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            bg_selected: Color::Ansi(4),
            ..Theme::default()
        };
        let look = Look::new(theme.clone(), tde_core::IconSet::Unicode);
        let spans = frame(&theme, true).fill(vec![Span::styled("row", look.selected())]);
        assert_eq!(spans[0].style.bg, Some(TuiColor::Blue));
    }

    #[test]
    fn side_fills_the_inside_not_the_edges() {
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        let line = frame(&theme, true).side(vec![Span::raw("x")], 6);
        assert_eq!(line.first().map(|s| s.content.as_ref()), Some("│"));
        assert_eq!(line.first().and_then(|s| s.style.bg), None);
        assert_eq!(line.last().and_then(|s| s.style.bg), None);
        for s in &line[1..line.len() - 1] {
            assert_eq!(s.style.bg, Some(TuiColor::Indexed(236)), "{s:?}");
        }
    }
}
