//! Drawing `tde configure` full screen, after the SurfConfigure board.
//!
//! ```text
//! ╭─ tde · configure ─────────╮╭─ 4 · agent hooks ──────────────╮╭─ PREVIEW ───────────────╮
//! │ SECTIONS · 4 of 10        ││ AGENT HOOKS · status for ...   ││ WILL WRITE · shown again │
//! │                           ││                                ││                          │
//! │ ✓ multiplexer        tmux ││ TDE reads agent state from ... ││ ~/.config/tde/config.yaml│
//! │▌◔ agent hooks         now ││▌[x] claude    ~/.claude/...    ││ + layout: ...            │
//! │ ○ keys           prefix a ││ space toggle  ⏎ next  b back   ││ at the end:              │
//! │                           ││  NOR  step 4 of 10             ││  w write  p print  n skip│
//! ╰───────────────────────────╯╰────────────────────────────────╯╰──────────────────────────╯
//! ```
//!
//! At 120 columns and wider the three panes sit side by side. Narrower, the section
//! list goes: a one-line strip of its marks (`3/10 layout ✓✓◔○○○○○○○`) heads the
//! questions instead, and under 80 columns the preview moves under them. Every color is a theme
//! token; the theme section adds a swatch drawn with the theme its answers make.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::{Color, State};

use crate::configure::{Answer, Configure, Focus, Kind, Preview, Question, Row};
use crate::focus::FocusStyle;
use crate::nav::wrap;
use crate::view::{Look, fit, pad, spread, width};

type Spans = Vec<Span<'static>>;

/// Narrowest the form is drawn.
const MIN_WIDTH: u16 = 40;
/// Lowest.
const MIN_HEIGHT: u16 = 12;
/// From this width the section list has a pane of its own.
const THREE_PANES: u16 = 120;
/// From this width the preview sits beside the questions; under it, below them.
const TWO_PANES: u16 = 80;

/// Draw the form in `area`. Returns where the terminal cursor goes while a line is
/// typed.
pub fn render_configure(
    c: &Configure,
    look: &Look,
    area: Rect,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: pane too small"),
            area.width,
        );
        return None;
    }
    let (w, h) = (area.width, area.height);
    let cursor;
    if w >= TWO_PANES {
        let (left, right) = if w >= THREE_PANES {
            (
                (u32::from(w) * 38 / 150).clamp(28, 42),
                (u32::from(w) * 54 / 150).clamp(40, 64),
            )
        } else {
            (0, u32::from(w) * 45 / 100)
        };
        let (left, right) = (to_u16(left), to_u16(right));
        let mid = w - left - right;
        if left > 0 {
            draw(
                buf,
                area.x,
                area.y,
                &sections_pane(c, look, usize::from(left), usize::from(h)),
            );
        }
        let (lines, at) = questions_pane(c, look, usize::from(mid), usize::from(h), left == 0);
        draw(buf, area.x + left, area.y, &lines);
        cursor = at.map(|(x, y)| (area.x + left + x, area.y + y));
        draw(
            buf,
            area.x + left + mid,
            area.y,
            &preview_pane(c, look, usize::from(right), usize::from(h)),
        );
    } else {
        let ph = h * 2 / 5;
        let qh = h - ph;
        let (lines, at) = questions_pane(c, look, usize::from(w), usize::from(qh), true);
        draw(buf, area.x, area.y, &lines);
        cursor = at.map(|(x, y)| (area.x + x, area.y + y));
        draw(
            buf,
            area.x,
            area.y + qh,
            &preview_pane(c, look, usize::from(w), usize::from(ph)),
        );
    }
    if c.help_open() {
        help(look, area, buf);
        return None;
    }
    cursor
}

fn to_u16(n: u32) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn draw(buf: &mut Buffer, x: u16, y: u16, lines: &[Spans]) {
    for (i, l) in lines.iter().enumerate() {
        let w = u16::try_from(width(l)).unwrap_or(u16::MAX);
        let y = y + u16::try_from(i).unwrap_or(u16::MAX);
        buf.set_line(x, y, &Line::from(l.clone()), w);
    }
}

/// A framed pane `w` by `h`: the body cut to fit above the footer, in the focused
/// frame or not ([`crate::focus`]).
fn framed_pane(
    title: Spans,
    body: Vec<Spans>,
    footer: Vec<Spans>,
    fr: FocusStyle,
    w: usize,
    h: usize,
) -> Vec<Spans> {
    let room = h.saturating_sub(2 + footer.len());
    let mut out = vec![fr.top(title, Vec::new(), w)];
    let n = body.len().min(room);
    out.extend(body.into_iter().take(room).map(|l| fr.side(l, w)));
    out.extend((n..room).map(|_| fr.side(Vec::new(), w)));
    out.extend(footer.into_iter().map(|l| fr.side(l, w)));
    out.push(fr.bottom(w));
    out
}

fn bold(s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), Style::new().add_modifier(Modifier::BOLD))
}

fn muted(look: &Look, s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), look.muted())
}

/// Lines of `text` at most `w` wide, each styled `style`.
fn para(text: &str, w: usize, style: Style) -> Vec<Spans> {
    wrap(text, w.max(1), usize::MAX)
        .into_iter()
        .map(|l| vec![Span::styled(l, style)])
        .collect()
}

/// The step names as the list and the titles say them.
fn step_name(c: &Configure, i: usize) -> String {
    c.form()
        .sections
        .get(i)
        .map_or_else(|| "review and write".to_owned(), |s| s.name.clone())
}

fn sections_pane(c: &Configure, look: &Look, w: usize, h: usize) -> Vec<Spans> {
    let iw = w.saturating_sub(2);
    let steps = c.steps();
    let mut body = vec![
        vec![bold(format!(
            " SECTIONS · {} of {steps}",
            c.section_index() + 1
        ))],
        Vec::new(),
    ];
    let marked = match c.focus() {
        Focus::Sections(at) => at,
        Focus::Questions => c.section_index(),
    };
    for i in 0..steps {
        let here = i == c.section_index();
        let (glyph, style) = if here {
            (look.icons.state(State::Working), look.state(State::Working))
        } else if c.is_done(i) {
            (look.icons.state(State::Done), look.state(State::Done))
        } else {
            (look.icons.state(State::Idle), look.muted())
        };
        let bar = if i == marked {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        };
        let name = step_name(c, i);
        let name = if here { bold(name) } else { Span::raw(name) };
        let left = vec![
            bar,
            Span::styled(glyph.to_owned(), style),
            Span::raw(" "),
            name,
        ];
        let right = if here { "now".to_owned() } else { c.summary(i) };
        // The name stays whole; the summary gives way.
        let room = iw.saturating_sub(width(&left) + 2);
        let right = fit(vec![muted(look, right)], room);
        let mut right = right;
        right.push(Span::raw(" "));
        body.push(spread(left, right, iw));
    }
    body.push(Vec::new());
    if c.form().sections.len() > 1 {
        body.push(vec![muted(look, " first install runs every section.")]);
    }
    if let Some(s) = c.section() {
        body.push(vec![muted(
            look,
            format!(" later: tde configure {}", s.arg),
        )]);
    }
    let title = vec![bold("tde"), muted(look, " · configure")];
    framed_pane(
        title,
        body,
        Vec::new(),
        FocusStyle::of(&look.theme, matches!(c.focus(), Focus::Sections(_))),
        w,
        h,
    )
}

/// The question pane, and where the cursor goes when a line is typed (relative to
/// the pane).
fn questions_pane(
    c: &Configure,
    look: &Look,
    w: usize,
    h: usize,
    alone: bool,
) -> (Vec<Spans>, Option<(u16, u16)>) {
    let iw = w.saturating_sub(2);
    let n = c.section_index() + 1;
    let title = vec![bold(format!("{n} · {}", step_name(c, c.section_index())))];
    let mut body: Vec<Spans> = Vec::new();
    // Without the section list, a strip of its marks says where this step is.
    if alone {
        body.push(fit(strip(c, look), iw));
    }
    let mut at: Option<(usize, usize)> = None;
    match c.section() {
        Some(s) => {
            body.push(vec![bold(format!(" {}", s.title))]);
            body.push(Vec::new());
            for p in &s.intro {
                body.extend(indent(para(p, iw.saturating_sub(1), Style::new())));
            }
            if !s.intro.is_empty() {
                body.push(Vec::new());
            }
            let rows = c.rows();
            let label_w = s
                .questions
                .iter()
                .filter(|q| one_line(q))
                .map(|q| q.label.chars().count())
                .max()
                .unwrap_or(0)
                .min(20);
            let cursor = c.cursor();
            for row in rows {
                let qi = row.question();
                let Some(q) = s.questions.get(qi) else {
                    continue;
                };
                // A list's label heads its rows.
                if matches!(row, Row::Item(_, 0) | Row::Add(_))
                    && !matches!(row, Row::Add(_) if entries_len(c, q) > 0)
                    || matches!(row, Row::Entry(_, 0))
                {
                    body.push(vec![Span::raw(" "), muted(look, q.label.clone())]);
                }
                let here = cursor == Some(row);
                let bar = if here && c.focus() == Focus::Questions {
                    Span::styled("▌", look.accent())
                } else {
                    Span::raw(" ")
                };
                let (spans, col) = row_spans(c, look, q, row, label_w);
                if let Some(col) = col {
                    at = Some((body.len(), 1 + 1 + col));
                }
                let mut line = vec![bar];
                line.extend(spans);
                body.push(line);
            }
            body.push(Vec::new());
            if let Some(q) = cursor.and_then(|r| s.questions.get(r.question()))
                && !q.help.is_empty()
            {
                body.extend(indent(para(&q.help, iw.saturating_sub(1), look.muted())));
            }
            for p in &s.outro {
                body.extend(indent(para(p, iw.saturating_sub(1), look.muted())));
            }
        }
        None => review_body(c, look, iw, &mut body),
    }
    if let Some(st) = c.status() {
        body.push(Vec::new());
        body.extend(indent(para(
            st,
            iw.saturating_sub(1),
            look.state(State::Error),
        )));
    }
    let footer = vec![hints(c, look), mode_line(c, look, alone)];
    let fr = FocusStyle::of(&look.theme, c.focus() == Focus::Questions);
    let room = h.saturating_sub(2 + footer.len());
    let cursor = at
        .filter(|(y, _)| *y < room)
        .and_then(|(y, x)| Some((u16::try_from(x.min(iw)).ok()?, u16::try_from(y + 1).ok()?)));
    (framed_pane(title, body, footer, fr, w, h), cursor)
}

/// The section list on one line, for a pane without it: `3/9 layout ✓✓◔○○○○○○`,
/// each step's mark as the list draws it.
fn strip(c: &Configure, look: &Look) -> Spans {
    let here = c.section_index();
    let mut out = vec![
        Span::raw(" "),
        bold(format!("{}/{}", here + 1, c.steps())),
        Span::raw(" "),
        muted(look, step_name(c, here)),
        Span::raw(" "),
    ];
    for i in 0..c.steps() {
        let (state, style) = if i == here {
            (State::Working, look.state(State::Working))
        } else if c.is_done(i) {
            (State::Done, look.state(State::Done))
        } else {
            (State::Idle, look.muted())
        };
        out.push(Span::styled(look.icons.state(state).to_owned(), style));
    }
    out
}

fn indent(lines: Vec<Spans>) -> Vec<Spans> {
    lines
        .into_iter()
        .map(|mut l| {
            l.insert(0, Span::raw(" "));
            l
        })
        .collect()
}

fn one_line(q: &Question) -> bool {
    !matches!(q.kind, Kind::Checks { .. } | Kind::Entries { .. })
}

fn entries_len(c: &Configure, q: &Question) -> usize {
    match c.answer(&q.id) {
        Answer::Entries(e) => e.len(),
        _ => 0,
    }
}

/// One row, after its bar; with the column the typing cursor is at when this row
/// is being typed in.
fn row_spans(
    c: &Configure,
    look: &Look,
    q: &Question,
    row: Row,
    label_w: usize,
) -> (Spans, Option<usize>) {
    let typing = c
        .input()
        .filter(|i| i.question == row.question() && !matches!(row, Row::Entry(..)));
    let answer = c.answer(&q.id);
    match (row, &q.kind) {
        (Row::Item(_, i), Kind::Checks { items }) => {
            let Some(item) = items.get(i) else {
                return (Vec::new(), None);
            };
            let on = matches!(answer, Answer::Checks(v) if v.contains(&item.value));
            (
                vec![
                    Span::raw(if on { "[x] " } else { "[ ] " }),
                    Span::raw(pad(&item.value, 10)),
                    muted(look, item.note.clone()),
                ],
                None,
            )
        }
        (Row::Entry(_, i), Kind::Entries { .. }) => {
            let e = match answer {
                Answer::Entries(e) => e.get(i).cloned().unwrap_or_default(),
                _ => Vec::new(),
            };
            let mut out = vec![Span::styled("+ ", look.state(State::Done))];
            for (n, v) in e.iter().enumerate() {
                if n == 0 {
                    out.push(Span::raw(pad(v, 10)));
                } else {
                    out.push(muted(look, format!(" {v}")));
                }
            }
            (out, None)
        }
        (Row::Add(_), Kind::Entries { fields }) => match typing {
            Some(input) => {
                let field = fields.get(input.field).cloned().unwrap_or_default();
                let mut out = vec![
                    muted(look, format!("{field}: ")),
                    Span::raw(input.text.clone()),
                ];
                let col = width(&out);
                out.push(Span::raw(" "));
                (out, Some(col))
            }
            None => (vec![muted(look, "+ add one (a)")], None),
        },
        (_, kind) => {
            let mut out = vec![Span::raw(pad(&q.label, label_w)), Span::raw("  ")];
            if let Some(input) = typing {
                out.push(Span::raw(input.text.clone()));
                let col = width(&out);
                return (out, Some(col));
            }
            match kind {
                Kind::Choice { options } => {
                    let picked = match answer {
                        Answer::Pick(v) => Some(v.as_str()),
                        _ => None,
                    };
                    for o in options {
                        if Some(o.value.as_str()) == picked {
                            out.push(Span::styled(
                                format!("[{}]", o.value),
                                look.accent().add_modifier(Modifier::BOLD),
                            ));
                        } else {
                            out.push(muted(look, format!(" {} ", o.value)));
                        }
                    }
                    if let Some(o) = options.iter().find(|o| Some(o.value.as_str()) == picked)
                        && !o.note.is_empty()
                    {
                        out.push(muted(look, format!("  {}", o.note)));
                    }
                    if picked.is_none() {
                        out.push(muted(look, "  as is"));
                    }
                }
                Kind::YesNo => {
                    let yes = matches!(answer, Answer::Yes(true));
                    for (v, on) in [("on", yes), ("off", !yes)] {
                        if on {
                            out.push(Span::styled(
                                format!("[{v}]"),
                                look.accent().add_modifier(Modifier::BOLD),
                            ));
                        } else {
                            out.push(muted(look, format!(" {v} ")));
                        }
                    }
                }
                Kind::Text { .. } => {
                    out.push(Span::styled(answer.brief(), look.accent()));
                }
                Kind::Color { .. } => {
                    let set = match answer {
                        Answer::Color(Some(s)) => Some(s.clone()),
                        _ => None,
                    };
                    let color = set
                        .as_deref()
                        .and_then(|s| s.parse::<Color>().ok())
                        .or_else(|| c.color_default(q))
                        .unwrap_or(Color::Default);
                    out.push(swatch(color));
                    out.push(Span::raw(" "));
                    match set {
                        Some(s) => out.push(Span::styled(s, look.accent())),
                        None if color == Color::Default => out.push(muted(look, "default")),
                        None => out.push(muted(look, format!("default ({color})"))),
                    }
                }
                Kind::Checks { .. } | Kind::Entries { .. } => {}
            }
            (out, None)
        }
    }
}

/// `██` in `color`; reverse video (the selected fill) as a reversed block.
fn swatch(color: Color) -> Span<'static> {
    match color {
        Color::Inverse => Span::styled("  ", Style::new().add_modifier(Modifier::REVERSED)),
        c => Span::styled("██", Look::fg(c)),
    }
}

fn review_body(c: &Configure, look: &Look, iw: usize, body: &mut Vec<Spans>) {
    body.push(vec![bold(
        " REVIEW AND WRITE · nothing is written until you say",
    )]);
    body.push(Vec::new());
    let Some(p) = c.preview() else { return };
    let changes = p
        .diff
        .iter()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .count();
    let what = if changes == 0 {
        format!("{}: nothing to change", p.path)
    } else {
        format!("{}: {changes} changed lines (the preview has them)", p.path)
    };
    body.extend(indent(para(&what, iw.saturating_sub(1), Style::new())));
    let hooks = if p.hooks.is_empty() {
        "agent hooks: none".to_owned()
    } else {
        format!("agent hooks: {}", p.hooks.join("; "))
    };
    body.extend(indent(para(&hooks, iw.saturating_sub(1), Style::new())));
    for n in &p.notes {
        body.extend(indent(para(
            &format!("! {n}"),
            iw.saturating_sub(1),
            look.state(State::Blocked),
        )));
    }
    body.push(Vec::new());
    if let Some(l) = &p.link {
        body.extend(indent(para(
            &format!("! writing goes through the link: {l}"),
            iw.saturating_sub(1),
            look.state(State::Blocked),
        )));
        body.push(Vec::new());
    }
    let keys: &[(&str, &str)] = if c.dry_run() {
        &[
            ("⏎", "finish: the diff is printed, nothing written"),
            ("p", "print the YAML instead"),
        ]
    } else if p.link.is_some() {
        &[
            ("w", "write through the link and install the hooks"),
            ("p", "print the YAML (no hooks)"),
            ("n", "skip both"),
        ]
    } else {
        &[
            ("w", "write it and install the hooks"),
            ("p", "print the YAML (no hooks)"),
            ("n", "skip both"),
        ]
    };
    for (k, what) in keys {
        body.push(vec![
            Span::raw("  "),
            Span::styled((*k).to_owned(), look.accent()),
            Span::raw(format!("  {what}")),
        ]);
    }
}

fn hints(c: &Configure, look: &Look) -> Spans {
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if c.input().is_some() {
        pairs.extend([("⏎", "take it"), ("esc", "drop it"), ("C-u", "clear")]);
    } else if let Focus::Sections(_) = c.focus() {
        pairs.extend([("j k", "move"), ("⏎", "open"), ("esc", "back")]);
    } else if c.section().is_none() {
        if c.dry_run() {
            pairs.push(("⏎", "finish"));
        } else {
            pairs.extend([("w", "write"), ("p", "print"), ("n", "skip")]);
        }
        pairs.extend([("b", "back"), ("q", "quit")]);
    } else {
        match c.cursor().and_then(|r| {
            c.section()
                .and_then(|s| s.questions.get(r.question()))
                .map(|q| (r, &q.kind))
        }) {
            Some((_, Kind::Checks { .. })) => pairs.push(("space", "toggle")),
            Some((_, Kind::Choice { .. } | Kind::YesNo)) => pairs.push(("h l", "choose")),
            Some((_, Kind::Text { .. })) => pairs.push(("i", "type")),
            Some((_, Kind::Color { .. })) => pairs.extend([("h l", "color"), ("i", "type")]),
            Some((Row::Entry(..), _)) => pairs.push(("x", "remove")),
            Some((_, Kind::Entries { .. })) => pairs.push(("a", "add")),
            None => {}
        }
        pairs.extend([("⏎", "next"), ("b", "back"), ("q", "quit, nothing written")]);
    }
    let mut out = Vec::new();
    for (k, what) in pairs {
        out.push(Span::raw(" "));
        out.push(Span::styled(k.to_owned(), look.accent()));
        out.push(Span::raw(format!(" {what} ")));
    }
    out
}

fn mode_line(c: &Configure, look: &Look, alone: bool) -> Spans {
    let typing = c.input().is_some();
    let mut out = vec![
        Span::raw(" "),
        crate::view::mode_badge(
            if typing { " INS " } else { " NOR " },
            if typing {
                crate::view::ModeBadge::Insert
            } else {
                crate::view::ModeBadge::Normal
            },
            look,
        ),
        muted(
            look,
            format!("  step {} of {}", c.section_index() + 1, c.steps()),
        ),
    ];
    if alone && let Some(s) = c.section() {
        out.push(muted(look, format!(" · tde configure {}", s.arg)));
    }
    out.push(muted(look, "  ? keys"));
    out
}

fn preview_pane(c: &Configure, look: &Look, w: usize, h: usize) -> Vec<Spans> {
    let iw = w.saturating_sub(2);
    let mut head = vec![
        vec![
            bold(" WILL WRITE"),
            muted(look, " · shown again before anything changes"),
        ],
        Vec::new(),
    ];
    let mut body: Vec<Spans> = Vec::new();
    let footer = preview_footer(c, look);
    // Drafted on a worker: a spinner until the latest answers' draft is in, over
    // the last one meanwhile.
    if let Some(since) = c.drafting() {
        let what = if c.preview().is_some() {
            "drafting the preview again"
        } else {
            "drafting the preview"
        };
        head.push(vec![
            Span::raw(" "),
            Span::styled(
                crate::section::spinner(look.icons, since.elapsed(), look.motion()),
                look.state(State::Working),
            ),
            muted(
                look,
                format!(" {what}{}", crate::section::ellipsis(look.icons)),
            ),
        ]);
        head.push(Vec::new());
    } else if let Some(why) = c.draft_failure() {
        let text = format!(
            "{} the preview could not be drafted: {why}",
            look.icons.state(State::Error)
        );
        for l in wrap(&text, w.saturating_sub(2).max(1), 4) {
            head.push(vec![
                Span::raw(" "),
                Span::styled(l, look.state(State::Error)),
            ]);
        }
        head.push(Vec::new());
    }
    if let Some(p) = c.preview() {
        head.push(vec![Span::raw(format!(" {}", p.path))]);
        if let Some(l) = &p.link {
            head.extend(indent(para(
                &format!("! {l}"),
                iw.saturating_sub(1),
                look.state(State::Blocked),
            )));
        }
        if p.new_file {
            head.extend(indent(para(
                "a new file: the documented defaults (tde config init), plus:",
                iw.saturating_sub(1),
                look.muted(),
            )));
        }
        head.push(Vec::new());
        if c.section().is_some_and(|s| s.arg == "theme") {
            body.extend(swatch_lines(p, look, iw));
            body.push(Vec::new());
        }
        body.extend(diff_lines(p, look));
        for n in &p.notes {
            body.extend(indent(para(
                &format!("! {n}"),
                iw.saturating_sub(1),
                look.state(State::Blocked),
            )));
        }
        if !p.hooks.is_empty() {
            body.push(Vec::new());
            body.push(vec![muted(look, " agent hooks to install:")]);
            for hk in &p.hooks {
                body.push(vec![
                    Span::styled(" + ", look.state(State::Done)),
                    Span::raw(hk.clone()),
                ]);
            }
        }
    }
    let room = h.saturating_sub(2 + footer.len() + head.len());
    let scroll = c.scroll().min(body.len().saturating_sub(room));
    let mut lines = head;
    lines.extend(body.into_iter().skip(scroll));
    // The preview is never focused: it scrolls with the keys of the question pane.
    framed_pane(
        vec![bold("PREVIEW")],
        lines,
        footer,
        FocusStyle::of(&look.theme, false),
        w,
        h,
    )
}

fn diff_lines(p: &Preview, look: &Look) -> Vec<Spans> {
    let changes: Vec<&String> = p
        .diff
        .iter()
        .filter(|l| !l.starts_with("---") && !l.starts_with("+++"))
        // Context that is only a comment says nothing about where a change is.
        .filter(|l| !(l.starts_with(' ') && l.trim_start().starts_with('#')))
        .collect();
    if changes.is_empty() {
        return vec![vec![muted(look, " nothing changes yet")]];
    }
    changes
        .into_iter()
        .map(|l| {
            let style = match l.chars().next() {
                Some('+') => look.state(State::Done),
                Some('-') => look.state(State::Error),
                _ => look.muted(),
            };
            let (mark, rest) = if l.starts_with("@@") {
                (String::new(), l.clone())
            } else {
                let mut ch = l.chars();
                let m = ch.next().map(String::from).unwrap_or_default();
                (m, ch.collect())
            };
            vec![Span::styled(format!(" {mark} {rest}"), style)]
        })
        .collect()
}

/// The theme the answers make, drawn: every state, the selected row, the other
/// tokens and a line of code.
fn swatch_lines(p: &Preview, look: &Look, iw: usize) -> Vec<Spans> {
    let sw = Look::new(p.theme.clone(), look.icons);
    let st = |s: State, word: &str| -> Spans {
        vec![
            Span::styled(format!(" {} ", sw.icons.state(s)), sw.state(s)),
            Span::styled(format!("{word:<8}"), sw.state(s)),
        ]
    };
    let mut row1 = st(State::Blocked, "blocked");
    row1.extend(st(State::Done, "done"));
    row1.extend(st(State::Working, "working"));
    row1.extend(st(State::Silent, "silent"));
    let mut row2 = st(State::Idle, "idle");
    row2.extend(st(State::Error, "error"));
    row2.extend(st(State::Quiet, "quiet"));
    let selected = crate::view::select(
        vec![
            Span::styled("▌", sw.accent()),
            Span::styled(
                format!("{} ", sw.icons.state(State::Blocked)),
                sw.state(State::Blocked),
            ),
            Span::raw("the selected row "),
            Span::styled("muted", sw.muted()),
        ],
        &sw,
        iw,
    );
    let others = vec![
        Span::raw(" "),
        Span::styled("muted text", sw.muted()),
        Span::raw("  "),
        Span::styled("accent", sw.accent()),
        Span::raw("  "),
        Span::styled("'a", sw.mark()),
        Span::raw(" mark  "),
        Span::styled(
            "●",
            Look::fg(sw.theme.selection).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" chosen"),
    ];
    let code = vec![
        Span::raw(" "),
        Span::styled("fn", sw.syntax(crate::highlight::Class::Keyword)),
        Span::raw(" "),
        Span::styled("main", sw.syntax(crate::highlight::Class::Function)),
        Span::raw("() -> "),
        Span::styled("Ok", sw.syntax(crate::highlight::Class::Type)),
        Span::raw(" { "),
        Span::styled("\"hi\"", sw.syntax(crate::highlight::Class::String)),
        Span::raw(" "),
        Span::styled("42", sw.syntax(crate::highlight::Class::Number)),
        Span::raw(" } "),
        Span::styled("// note", sw.syntax(crate::highlight::Class::Comment)),
    ];
    // The depth this terminal draws at, and the 256-color slot each tint lands in
    // (the left column has the RGB): the swatch is exact only at truecolor.
    let mut out = vec![fit(
        vec![
            bold(" SWATCH"),
            muted(look, " · these colors, as tde draws them"),
        ],
        iw,
    )];
    if !p.depth.is_empty() {
        out.push(fit(vec![muted(look, format!(" colors: {}", p.depth))], iw));
    }
    let tints: Vec<String> = p
        .theme
        .rgb_at_256()
        .into_iter()
        .filter_map(|(name, _, slot)| {
            name.strip_prefix("bg.")
                .filter(|t| matches!(*t, "selected" | "focus" | "attention"))
                .map(|t| format!("{t} {slot}"))
        })
        .collect();
    if !tints.is_empty() {
        out.push(fit(
            vec![muted(
                look,
                format!(" at 256 colors: {}", tints.join(" · ")),
            )],
            iw,
        ));
    }
    out.extend([
        fit(row1, iw),
        fit(row2, iw),
        selected,
        fit(others, iw),
        fit(code, iw),
    ]);
    out.extend(focus_swatch(&sw, iw));
    out
}

/// A focused section beside an unfocused one, drawn with the swatch's theme: the
/// frame and title in `border.focus`, the inside on `bg.focus`, a selected row on
/// it; the other frame muted.
fn focus_swatch(sw: &Look, iw: usize) -> Vec<Spans> {
    const BOX: usize = 18;
    let boxes = [
        (FocusStyle::of(&sw.theme, true), "focused"),
        (FocusStyle::of(&sw.theme, false), "other"),
    ];
    let body = || {
        vec![
            Span::raw(" text "),
            Span::styled("muted", sw.muted()),
            Span::raw(" "),
        ]
    };
    let row = || -> Spans {
        let mut l = vec![Span::raw(" ")];
        l.extend(crate::view::select(
            vec![Span::raw(" selected")],
            sw,
            BOX - 3,
        ));
        l
    };
    let mut lines: Vec<Spans> = vec![Vec::new(); 4];
    for (fr, name) in boxes {
        let parts = [
            fr.top(vec![bold(name)], Vec::new(), BOX),
            fr.side(body(), BOX),
            fr.side(row(), BOX),
            fr.bottom(BOX),
        ];
        for (l, part) in lines.iter_mut().zip(parts) {
            l.push(Span::raw(" "));
            l.extend(part);
        }
    }
    lines.into_iter().map(|l| fit(l, iw)).collect()
}

fn preview_footer(c: &Configure, look: &Look) -> Vec<Spans> {
    let k = |s: &str| Span::styled(format!(" {s} "), look.accent());
    if c.dry_run() {
        return vec![vec![muted(look, " dry run: nothing is written")]];
    }
    let link = c.preview().is_some_and(|p| p.link.is_some());
    vec![
        vec![muted(look, " at the end:")],
        vec![
            k("w"),
            Span::raw(if link {
                "write through the link "
            } else {
                "write "
            }),
            k("p"),
            Span::raw("print YAML "),
            k("n"),
            Span::raw("skip"),
        ],
    ]
}

/// The key menu (`?`), over the form.
fn help(look: &Look, area: Rect, buf: &mut Buffer) {
    const KEYS: &[(&str, &str)] = &[
        ("j k", "move between rows"),
        ("g G", "the first or last row"),
        ("h l", "choose: the previous or next value"),
        ("space", "toggle a check, or the next value"),
        ("i e", "type a value (a key, a color)"),
        ("a", "add a new group"),
        ("x d", "remove a group added"),
        ("⏎", "next section"),
        ("b", "back a section; answers are kept"),
        ("1-9", "go to that section"),
        ("0", "review and write"),
        ("Tab", "the section list"),
        ("C-d C-u", "scroll the preview"),
        ("w p n", "at the end: write, print the YAML, skip"),
        ("q", "quit: nothing written, nothing installed"),
        ("?  esc", "close this"),
    ];
    let w = 56.min(usize::from(area.width));
    let h = KEYS.len() + 4;
    let body: Vec<Spans> = std::iter::once(Vec::new())
        .chain(KEYS.iter().map(|(k, what)| {
            vec![
                Span::styled(format!(" {k:<8}"), look.accent()),
                Span::raw((*what).to_owned()),
            ]
        }))
        .collect();
    let lines = framed_pane(
        vec![bold("keys"), muted(look, " · tde configure")],
        body,
        Vec::new(),
        // An overlay, not a section: its frame is the accent, as before.
        FocusStyle::plain(look.accent()),
        w,
        h,
    );
    let x = area.x + (area.width - u16::try_from(w).unwrap_or(area.width)) / 2;
    let y = area.y + area.height.saturating_sub(u16::try_from(h).unwrap_or(0)) / 2;
    for (i, l) in lines.iter().enumerate() {
        let y = y + u16::try_from(i).unwrap_or(0);
        if y >= area.y + area.height {
            break;
        }
        // Reset the cells first: a span with no color of its own keeps the color of
        // what was drawn under it.
        for dx in 0..u16::try_from(w).unwrap_or(0) {
            if let Some(cell) = buf.cell_mut((x + dx, y)) {
                cell.reset();
                cell.set_style(look.ground());
            }
        }
        buf.set_line(x, y, &Line::from(l.clone()), u16::try_from(w).unwrap_or(0));
    }
}

#[cfg(test)]
mod tests {
    use tde_core::{IconSet, Theme};

    use super::*;
    use crate::configure::{Answers, Drafter, Form, Opt, Section};
    use crate::keys::Key;

    fn form() -> Form {
        Form {
            sections: vec![
                Section {
                    name: "multiplexer".into(),
                    arg: "multiplexer".into(),
                    title: "MULTIPLEXER · where tde opens things".into(),
                    intro: vec!["Inside tmux, Rex or zellij, tde uses that one.".into()],
                    questions: vec![
                        crate::configure::Question::new(
                            "default_mux",
                            "multiplexer",
                            Kind::Choice {
                                options: vec![Opt::new("tmux", "found"), Opt::new("zellij", "")],
                            },
                            Answer::Pick("tmux".into()),
                        )
                        .short("")
                        .help("Outside one, tde uses this."),
                    ],
                    outro: vec![],
                },
                Section {
                    name: "agent hooks".into(),
                    arg: "hooks".into(),
                    title: "AGENT HOOKS · status for the nav".into(),
                    intro: vec![],
                    questions: vec![crate::configure::Question::new(
                        "hooks",
                        "Install them for:",
                        Kind::Checks {
                            items: vec![
                                Opt::new("claude", "merge into ~/.claude/settings.json"),
                                Opt::new("pi", "not found on PATH"),
                            ],
                        },
                        Answer::Checks(vec![]),
                    )],
                    outro: vec!["Undo any time: tde setup <agent> --uninstall".into()],
                },
                Section {
                    name: "theme".into(),
                    arg: "theme".into(),
                    title: "THEME".into(),
                    intro: vec![],
                    questions: vec![crate::configure::Question::new(
                        "theme.status.blocked",
                        "status.blocked",
                        Kind::Color {
                            choices: vec![String::new(), "red".into()],
                            default: Color::Ansi(1),
                            follows: None,
                        },
                        Answer::Color(None),
                    )],
                    outro: vec![],
                },
            ],
        }
    }

    struct Fixed;
    impl Drafter for Fixed {
        fn preview(&self, a: &Answers) -> Preview {
            let mux = match a.get("default_mux") {
                Some(Answer::Pick(m)) => m.clone(),
                _ => String::new(),
            };
            Preview {
                path: "~/.config/tde/config.yaml".into(),
                link: Some("a symlink to ~/dotfiles/tde/config.yaml".into()),
                diff: vec![
                    "--- a".into(),
                    "+++ b".into(),
                    "@@ -1 +1 @@".into(),
                    "-default_mux: \"tmux\"".into(),
                    format!("+default_mux: \"{mux}\""),
                ],
                hooks: vec!["claude: ~/.claude/settings.json".into()],
                ..Preview::default()
            }
        }
    }

    fn screen(c: &mut Configure, w: u16, h: u16) -> Vec<String> {
        c.refresh(&Fixed);
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        render_configure(c, &look, buf.area, &mut buf);
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// The form's `NOR` is the focus border's colour, as the portal's NORMAL is.
    #[test]
    fn the_forms_normal_badge_is_the_focus_borders_colour() {
        let theme = Theme {
            accent: Color::Indexed(201),
            border_focus: Color::Indexed(33),
            ..Theme::default()
        };
        let c = Configure::new(form(), false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 150, 24));
        render_configure(&c, &Look::new(theme, IconSet::Unicode), buf.area, &mut buf);
        assert_eq!(
            crate::view::badge_fg(&buf, "NOR"),
            Some(ratatui::style::Color::Indexed(33))
        );
    }

    /// Drawn without the drafter: what the first frame shows while the worker drafts.
    fn raw_screen(c: &Configure, w: u16, h: u16) -> String {
        let look = Look::new(Theme::default(), IconSet::Unicode).with_motion(false);
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        render_configure(c, &look, buf.area, &mut buf);
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_form_draws_at_once_and_the_preview_spins_until_its_draft_is_in() {
        let mut c = Configure::new(form(), false);
        let first = c.to_draft().expect("the first draft is asked for");
        let s = raw_screen(&c, 150, 24);
        assert!(s.contains("[tmux]"), "the questions are there: {s}");
        assert!(s.contains("drafting the preview…"), "{s}");
        assert!(!s.contains("default_mux: \"tmux\""), "{s}");
        // An answer changes while the first draft runs: the first one shows, and the
        // pane keeps spinning for the second.
        c.key(Key::Char('l'));
        let second = c.to_draft().expect("a change asks again");
        c.drafted(Fixed.preview(&first), false);
        let s = raw_screen(&c, 150, 24);
        assert!(s.contains("drafting the preview again…"), "{s}");
        assert!(s.contains("+ default_mux: \"tmux\""), "{s}");
        c.drafted(Fixed.preview(&second), true);
        let s = raw_screen(&c, 150, 24);
        assert!(!s.contains("drafting the preview"), "{s}");
        assert!(c.drafting().is_none());
        assert!(c.to_draft().is_none(), "nothing changed since");
    }

    #[test]
    fn a_draft_that_failed_says_why_and_stops_spinning() {
        let mut c = Configure::new(form(), false);
        c.to_draft().expect("the first draft is asked for");
        c.draft_failed("the drafter panicked: boom");
        assert!(c.drafting().is_none(), "no spinner left turning");
        let s = raw_screen(&c, 150, 24);
        assert!(s.contains("✗ the preview could not be drafted:"), "{s}");
        assert!(s.contains("panicked: boom"), "{s}");
        assert!(!s.contains("drafting the preview"), "{s}");
        // A changed answer drafts again, and a draft that comes clears it.
        c.key(Key::Char('l'));
        let again = c.to_draft().expect("asked again");
        c.drafted(Fixed.preview(&again), true);
        assert!(c.draft_failure().is_none());
        assert!(!raw_screen(&c, 150, 24).contains("could not be drafted"));
    }

    #[test]
    fn three_panes_at_150_columns_like_the_board() {
        let mut c = Configure::new(form(), false);
        let s = screen(&mut c, 150, 24);
        let all = s.join("\n");
        assert!(s[0].starts_with("╭─ tde · configure"), "{all}");
        assert!(s[0].contains("1 · multiplexer"), "{all}");
        assert!(s[0].contains("PREVIEW"), "{all}");
        assert!(all.contains("SECTIONS · 1 of 4"), "{all}");
        assert!(all.contains("○ review and write"), "{all}");
        assert!(all.contains("[tmux]"), "{all}");
        assert!(all.contains("+ default_mux: \"tmux\""), "{all}");
        assert!(all.contains("! a symlink"), "{all}");
        assert!(all.contains("NOR"), "{all}");
        assert!(all.contains("w write through the link"), "{all}");
    }

    #[test]
    fn the_preview_follows_the_answers_and_progress_marks_sections() {
        let mut c = Configure::new(form(), false);
        c.key(Key::Char('l'));
        c.key(Key::Enter);
        let all = screen(&mut c, 150, 24).join("\n");
        assert!(all.contains("+ default_mux: \"zellij\""), "{all}");
        assert!(all.contains("✓ multiplexer"), "{all}");
        assert!(all.contains("◔ agent hooks"), "{all}");
        assert!(all.contains("[ ] claude"), "{all}");
        assert!(all.contains("space toggle"), "{all}");
        c.key(Key::Char(' '));
        let all = screen(&mut c, 150, 24).join("\n");
        assert!(all.contains("[x] claude"), "{all}");
    }

    #[test]
    fn the_theme_section_shows_a_swatch() {
        let mut c = Configure::new(form(), false);
        c.key(Key::Char('3'));
        let all = screen(&mut c, 150, 30).join("\n");
        assert!(all.contains("SWATCH"), "{all}");
        assert!(all.contains("? blocked"), "{all}");
        assert!(all.contains("default (red)"), "{all}");
    }

    #[test]
    fn the_swatch_header_says_the_depth_and_where_each_tint_lands_at_256_colors() {
        use tde_core::{Background, ColorDepth};
        let text = |theme: Theme, depth: &str| {
            let p = Preview {
                theme,
                depth: depth.to_owned(),
                ..Preview::default()
            };
            let look = Look::new(Theme::default(), IconSet::Unicode);
            swatch_lines(&p, &look, 140)
                .iter()
                .take(3)
                .map(|l| l.iter().map(|s| s.content.as_ref()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let tc = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let head = text(tc.clone(), "truecolor (COLORTERM)");
        assert!(head.contains("SWATCH"), "{head}");
        assert!(head.contains("colors: truecolor (COLORTERM)"), "{head}");
        for (token, rgb) in [
            ("selected", tc.bg_selected),
            ("focus", tc.bg_focus),
            ("attention", tc.bg_attention),
        ] {
            let tde_core::Color::Rgb(rgb) = rgb else {
                panic!("{token}")
            };
            let want = format!("{token} {}", rgb.nearest_256());
            assert!(head.contains(&want), "{want}\n{head}");
        }
        // At 256 colors the theme holds slots, not RGB: nothing to map, only the depth.
        let low = text(
            Theme::tde(Background::Dark, ColorDepth::Indexed256),
            "256 colors (--colors)",
        );
        assert!(low.contains("256 colors (--colors)"), "{low}");
        assert!(!low.contains("→ color"), "{low}");
        // No depth said, none shown.
        assert!(!text(tc, "").contains("colors: truecolor"));
    }

    #[test]
    fn narrower_the_section_list_goes_and_under_80_the_preview_moves_below() {
        let mut c = Configure::new(form(), false);
        let s = screen(&mut c, 100, 24);
        assert!(s[0].starts_with("╭─ 1 · multiplexer"), "{}", s.join("\n"));
        // The list's marks, on one line, say where this step is.
        assert!(s[1].contains("1/4 multiplexer ◔○○○"), "{}", s.join("\n"));
        c.key(Key::Enter);
        let s = screen(&mut c, 60, 30);
        assert!(s[1].contains("2/4 agent hooks ✓◔○○"), "{}", s.join("\n"));
        c.key(Key::Char('b'));
        let s = screen(&mut c, 60, 30);
        assert!(s[0].starts_with("╭─ 1 · multiplexer"), "{}", s.join("\n"));
        assert!(
            s.iter().any(|l| l.starts_with("╭─ PREVIEW")),
            "{}",
            s.join("\n")
        );
        let s = screen(&mut c, 30, 10);
        assert_eq!(s[0], "tde: pane too small");
    }

    #[test]
    fn the_review_offers_write_print_and_skip() {
        let mut c = Configure::new(form(), false);
        c.key(Key::Char('4'));
        let all = screen(&mut c, 150, 30).join("\n");
        assert!(all.contains("REVIEW AND WRITE"), "{all}");
        assert!(all.contains("w  write through the link"), "{all}");
        assert!(
            all.contains("agent hooks: none") || all.contains("agent hooks: claude"),
            "{all}"
        );
        let mut c = Configure::new(form(), true);
        c.key(Key::Char('4'));
        let all = screen(&mut c, 150, 30).join("\n");
        assert!(all.contains("dry run: nothing is written"), "{all}");
    }

    fn buffer(c: &mut Configure, theme: Theme, w: u16, h: u16) -> Buffer {
        c.refresh(&Fixed);
        let look = Look::new(theme, IconSet::Unicode);
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        render_configure(c, &look, buf.area, &mut buf);
        buf
    }

    /// The left edge of each pane on the top row.
    fn corners(buf: &Buffer) -> Vec<u16> {
        (0..buf.area.width)
            .filter(|&x| buf[(x, 0)].symbol() == "╭")
            .collect()
    }

    #[test]
    fn the_focused_pane_is_framed_in_border_focus_and_the_preview_never_is() {
        use ratatui::style::Color as TuiColor;
        let theme = Theme::default();
        let focus = crate::view::tui_color(theme.border_focus);
        let muted = crate::view::tui_color(theme.text_muted);
        let mut c = Configure::new(form(), false);
        let buf = buffer(&mut c, theme.clone(), 150, 24);
        let xs = corners(&buf);
        assert_eq!(xs.len(), 3);
        let (sections, questions, preview) = (xs[0], xs[1], xs[2]);
        // The questions have the focus: frame and title in border.focus, bold.
        assert_eq!(buf[(questions, 0)].fg, focus);
        assert_eq!(buf[(questions, 3)].fg, focus, "its side");
        assert_eq!(buf[(questions + 3, 0)].fg, focus, "its title");
        assert!(buf[(questions + 3, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(buf[(sections, 0)].fg, muted);
        assert_eq!(buf[(preview, 0)].fg, muted);
        assert_eq!(buf[(questions + 2, 3)].bg, TuiColor::Reset, "no fill");
        // Tab: the section list has it.
        c.key(Key::Tab);
        let buf = buffer(&mut c, theme, 150, 24);
        assert_eq!(buf[(sections, 0)].fg, focus);
        assert_eq!(buf[(questions, 0)].fg, muted);
        assert_eq!(buf[(preview, 0)].fg, muted);
    }

    #[test]
    fn bg_focus_fills_inside_the_focused_pane_only() {
        use ratatui::style::Color as TuiColor;
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            bg_selected: Color::Ansi(4),
            ..Theme::default()
        };
        let mut c = Configure::new(form(), false);
        c.key(Key::Tab);
        let buf = buffer(&mut c, theme, 150, 24);
        let xs = corners(&buf);
        let (sections, questions) = (xs[0], xs[1]);
        let fill = TuiColor::Indexed(236);
        assert_eq!(buf[(sections + 2, 1)].bg, fill, "inside");
        assert_eq!(buf[(questions - 2, 20)].bg, fill, "a blank line");
        assert_eq!(buf[(sections, 1)].bg, TuiColor::Reset, "not the edge");
        assert_eq!(
            buf[(questions + 2, 1)].bg,
            TuiColor::Reset,
            "not the others"
        );
    }

    #[test]
    fn the_theme_swatch_shows_a_focused_and_an_unfocused_frame() {
        use ratatui::style::Color as TuiColor;
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        let mut c = Configure::new(form(), false);
        c.key(Key::Char('3'));
        // The swatch draws the answers' theme: the default one here.
        let all = screen(&mut c, 150, 34).join("\n");
        assert!(all.contains("╭─ focused "), "{all}");
        assert!(all.contains("╭─ other "), "{all}");
        let buf = buffer(&mut c, theme, 150, 34);
        let at = |needle: &str| {
            (0..buf.area.height)
                .find_map(|y| {
                    let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                    let i = row.find(needle)?;
                    Some((u16::try_from(row[..i].chars().count()).ok()?, y))
                })
                .unwrap_or_else(|| panic!("no {needle}"))
        };
        let (x, y) = at("╭─ focused ");
        let focus = crate::view::tui_color(Theme::default().border_focus);
        assert_eq!(buf[(x, y)].fg, focus);
        let (ox, oy) = at("╭─ other ");
        assert_eq!(
            buf[(ox, oy)].fg,
            crate::view::tui_color(Theme::default().text_muted)
        );
        // The swatch's own theme is the answers' (default: no fill), whatever the
        // screen's is.
        assert_eq!(buf[(x + 2, y + 1)].bg, TuiColor::Reset);
    }

    #[test]
    fn the_swatch_selected_row_stays_distinct_on_the_focus_fill() {
        use ratatui::style::Color as TuiColor;
        let sw = Look::new(
            Theme {
                bg_focus: Color::Indexed(236),
                ..Theme::default()
            },
            IconSet::Unicode,
        );
        let lines = focus_swatch(&sw, 60);
        assert_eq!(lines.len(), 4);
        let cell = |line: &Spans, text: &str| {
            line.iter()
                .find(|s| s.content.contains(text))
                .map(|s| s.style)
                .unwrap_or_else(|| panic!("no {text} in {line:?}"))
        };
        // The focused box: text on the fill, the selected row reversed on it.
        assert_eq!(cell(&lines[1], "text").bg, Some(TuiColor::Indexed(236)));
        let chosen = cell(&lines[2], "selected");
        assert_eq!(chosen, chosen.patch(sw.selected()));
        assert!(chosen.add_modifier.contains(Modifier::REVERSED));
        // The other box has no fill.
        let other: Vec<_> = lines[1]
            .iter()
            .filter(|s| s.content.contains("text"))
            .collect();
        assert_eq!(other.len(), 2);
        assert_eq!(other[1].style.bg, None);
    }

    #[test]
    fn help_lists_the_keys() {
        let mut c = Configure::new(form(), false);
        c.key(Key::Char('?'));
        let all = screen(&mut c, 150, 30).join("\n");
        assert!(all.contains("keys · tde configure"), "{all}");
        assert!(all.contains("back a section"), "{all}");
        for k in ["g G", "i e", "x d"] {
            assert!(all.contains(k), "{k}: {all}");
        }
    }
}
