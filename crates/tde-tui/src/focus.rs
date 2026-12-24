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
//! Where sections share their edges, so that no frame of their own can show the
//! focus, the focused one has a [`gutter`] instead: `▌` in `border.focus` down its
//! first column (the date picker's input, presets and month), or on its heading
//! (the dashboard's list and phone, below 120 columns: `NEEDS A DECISION` and
//! `WORK ITEMS`), its name or heading in the focused title's style and, with
//! `bg.focus` set, its inside on the fill ([`FocusStyle::fill_only`]).
//!
//! The fill never covers a span that brings its own background: the selected row's
//! `bg.selected` (or its reverse video) stays distinct on top of `bg.focus`.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use tde_core::Theme;

use crate::view::{Look, fit, tui_color, width};

type Spans = Vec<Span<'static>>;

/// How a section's frame is drawn: focused or not. Named apart from
/// [`ratatui::Frame`], which is the terminal frame a whole surface draws into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusStyle {
    /// The frame's edges.
    pub border: Style,
    /// Patched onto the title's spans.
    pub title: Style,
    /// The background inside the frame: `bg.focus` when focused and set, else none.
    pub fill: Style,
}

impl FocusStyle {
    /// The frame of a section, `focused` or not.
    pub fn of(theme: &Theme, focused: bool) -> Self {
        if !focused {
            return Self::plain(Look::fg(theme.text_faint));
        }
        let fill = if theme.has_focus_fill() {
            Style::new().bg(tui_color(theme.bg_focus))
        } else {
            // `default` (and the attributes that are not a color) draw no fill.
            Style::new()
        };
        Self {
            border: Look::fg(theme.border_focus),
            title: Look::fg(theme.border_focus).add_modifier(Modifier::BOLD),
            fill,
        }
    }

    /// A section whose edges are shared with its neighbours (the date picker's):
    /// the edges stay `text.faint` whatever has the focus, and only the inside
    /// shows it, on `bg.focus` when `focused` and that is set. Name the section
    /// with [`Self::title`] of [`Self::of`].
    pub fn fill_only(theme: &Theme, focused: bool) -> Self {
        Self {
            fill: Self::of(theme, focused).fill,
            ..Self::plain(Look::fg(theme.text_faint))
        }
    }

    /// A frame with `border` edges, its title as is and no fill: an overlay or an
    /// unfocused section.
    pub const fn plain(border: Style) -> Self {
        Self {
            border,
            title: Style::new(),
            fill: Style::new(),
        }
    }

    /// `spans` on the fill: each span without a background of its own takes it.
    /// Reverse video counts as a background of its own (the default selected row).
    pub fn on_fill(&self, spans: Spans) -> Spans {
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
        top(self.title(title), right, self.border, w)
    }

    /// A body line between the edges, `w` wide, the inside on the fill.
    pub fn side(&self, line: Spans, w: usize) -> Spans {
        let mut out = side(line, self.border, w);
        let n = out.len();
        if n >= 2 {
            let inner: Spans = out.drain(1..n - 1).collect();
            let inner = self.on_fill(inner);
            let last = out.pop();
            out.extend(inner);
            out.extend(last);
        }
        out
    }

    /// The bottom edge, `w` wide.
    pub fn bottom(&self, w: usize) -> Spans {
        bottom(self.border, w)
    }
}

/// The gutter of a section's rows where no frame shows the focus: `▌` in
/// `border.focus` down the left of the focused section, a space elsewhere, so the
/// rows do not move when the focus does.
pub(crate) fn gutter(theme: &Theme, focused: bool) -> Span<'static> {
    if focused {
        Span::styled("▌", Look::fg(theme.border_focus))
    } else {
        Span::raw(" ")
    }
}

/// `line` with its first column, a space, made the [`gutter`]. A line that does not
/// start with a space gets the gutter in front.
pub(crate) fn with_gutter(theme: &Theme, focused: bool, line: Spans) -> Spans {
    let mut out = vec![gutter(theme, focused)];
    let mut rest = line.into_iter();
    match rest.next() {
        Some(first) if first.content.starts_with(' ') => {
            let tail = first.content[1..].to_owned();
            if !tail.is_empty() {
                out.push(Span::styled(tail, first.style));
            }
        }
        Some(first) => out.push(first),
        None => {}
    }
    out.extend(rest);
    out
}

/// A top edge in `edge`: `╭─ title ──── right ─╮`, `w` wide. The title and the
/// right-hand spans keep their own styles.
pub(crate) fn top(title: Spans, right: Spans, edge: Style, w: usize) -> Spans {
    let room = w.saturating_sub(4);
    let rw = if right.is_empty() {
        0
    } else {
        width(&right) + 2
    };
    let title = fit(title, room.saturating_sub(rw + 3).max(1));
    let mut out = vec![Span::styled("╭─", edge)];
    if !title.is_empty() {
        out.push(Span::raw(" "));
        out.extend(title);
        out.push(Span::raw(" "));
    }
    let used = width(&out) + rw + 2;
    out.push(Span::styled("─".repeat(w.saturating_sub(used)), edge));
    if !right.is_empty() {
        out.push(Span::raw(" "));
        out.extend(right);
        out.push(Span::raw(" "));
    }
    out.push(Span::styled("─╮", edge));
    fit(out, w)
}

/// A bottom edge in `edge`, `w` wide.
pub(crate) fn bottom(edge: Style, w: usize) -> Spans {
    vec![Span::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        edge,
    )]
}

/// A body line inside a frame: `│`, the line cut or padded to fit, `│`.
pub(crate) fn side(line: Spans, edge: Style, w: usize) -> Spans {
    let inner = w.saturating_sub(2);
    let line = fit(line, inner);
    let pad = inner.saturating_sub(width(&line));
    let mut out = vec![Span::styled("│", edge)];
    out.extend(line);
    out.push(Span::raw(" ".repeat(pad)));
    out.push(Span::styled("│", edge));
    out
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color as TuiColor;
    use tde_core::Color;

    use super::*;

    /// tde's own palette: its faint grey is not its muted one, so a frame drawn in the
    /// wrong one shows.
    fn preset() -> Theme {
        use tde_core::theme::{Background, ColorDepth};
        let t = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        assert_ne!(t.text_faint, t.text_muted);
        t
    }

    #[test]
    fn plain_is_its_border_and_nothing_else() {
        let edge = Style::new().fg(TuiColor::Magenta);
        let p = FocusStyle::plain(edge);
        assert_eq!(p.border, edge);
        assert_eq!(p.title, Style::new());
        assert_eq!(p.fill, Style::new());
        assert_eq!(
            FocusStyle::of(&preset(), false),
            FocusStyle::plain(Look::fg(preset().text_faint))
        );
    }

    #[test]
    fn focused_is_border_focus_and_bold_unfocused_is_faint() {
        let theme = preset();
        let on = FocusStyle::of(&theme, true);
        assert_eq!(on.border.fg, Some(tui_color(theme.border_focus)));
        assert_eq!(on.title.fg, Some(tui_color(theme.border_focus)));
        assert!(on.title.add_modifier.contains(Modifier::BOLD));
        let off = FocusStyle::of(&theme, false);
        assert_eq!(off.border, Look::fg(theme.text_faint));
        assert_eq!(off.title, Style::new());
        assert_eq!(off.fill, Style::new());
    }

    #[test]
    fn the_fill_is_absent_by_default_and_spares_a_selected_row() {
        let theme = Theme::default();
        assert_eq!(FocusStyle::of(&theme, true).fill.bg, None);
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        let on = FocusStyle::of(&theme, true);
        assert_eq!(on.fill.bg, Some(TuiColor::Indexed(236)));
        assert_eq!(FocusStyle::of(&theme, false).fill.bg, None);
        let look = Look::new(theme.clone(), tde_core::IconSet::Unicode);
        let spans = on.on_fill(vec![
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
        let spans =
            FocusStyle::of(&theme, true).on_fill(vec![Span::styled("row", look.selected())]);
        assert_eq!(spans[0].style.bg, Some(TuiColor::Blue));
    }

    #[test]
    fn fill_only_keeps_faint_edges_and_the_fill() {
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..preset()
        };
        let on = FocusStyle::fill_only(&theme, true);
        assert_eq!(on.border, Look::fg(theme.text_faint));
        assert_eq!(on.title, Style::new());
        assert_eq!(on.fill.bg, Some(TuiColor::Indexed(236)));
        assert_eq!(
            FocusStyle::fill_only(&theme, false),
            FocusStyle::plain(Look::fg(theme.text_faint))
        );
    }

    #[test]
    fn the_gutter_takes_the_leading_space_and_is_a_space_when_unfocused() {
        let theme = Theme::default();
        let line = with_gutter(&theme, true, vec![Span::raw(" > x"), Span::raw("y")]);
        let text: String = line.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "▌> xy");
        assert_eq!(line[0].style.fg, Some(tui_color(theme.border_focus)));
        let line = with_gutter(&theme, false, vec![Span::raw(" > x")]);
        let text: String = line.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, " > x");
        // No leading space: the gutter goes in front.
        let line = with_gutter(&theme, true, vec![Span::raw("ab")]);
        let text: String = line.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "▌ab");
    }

    #[test]
    fn side_fills_the_inside_not_the_edges() {
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        let line = FocusStyle::of(&theme, true).side(vec![Span::raw("x")], 6);
        assert_eq!(line.first().map(|s| s.content.as_ref()), Some("│"));
        assert_eq!(line.first().and_then(|s| s.style.bg), None);
        assert_eq!(line.last().and_then(|s| s.style.bg), None);
        for s in &line[1..line.len() - 1] {
            assert_eq!(s.style.bg, Some(TuiColor::Indexed(236)), "{s:?}");
        }
    }
}
