//! Drawing the nav sidebar (surface P1), after SurfWorkspace, SurfNavRail,
//! SurfNavLenses and SurfNavStatus.
//!
//! ```text
//! ╭─ tde · nav ────────────────────╮
//! │ lens host › project          L │   the lens; `condensed` in that form
//! │                                │
//! │ HOST-B                         │   a header of the lens
//! │ ▾ api-refactor          ◀ here │   a session block, unfolded
//! │   ? ◆ claude       blocked  2m │   its agent
//! │     Allow Bash: rm -rf dist/?  │   the inline card
//! │     1 Yes  2 Always  3 No      │
//! │  NOR  ? 2 need you      ? keys │   always shown, at every height
//! ╰────────────────────────────────╯
//! ```
//!
//! What shows and how each line is cut is [`crate::nav::layout`]'s; this module
//! frames it, scrolls it, draws the overlays and records where a click lands.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::nav::{
    Hit, Input, Nav, NavAction, NavLine, Overlay, Seg, Tone, cut, layout, lens_label,
};
use crate::view::Look;

fn seg(text: impl Into<String>, tone: Tone) -> Seg {
    Seg {
        text: text.into(),
        tone,
    }
}

fn line(left: Vec<Seg>, right: Vec<Seg>) -> NavLine {
    NavLine {
        left,
        right,
        ..NavLine::default()
    }
}

/// The lens line: the lens, and `L` (full), `condensed`, or the count on the phone.
pub fn lens_line(nav: &Nav) -> NavLine {
    // The phone's count is in its footer: said once.
    let right = if nav.phone() {
        Vec::new()
    } else if nav.dense() {
        vec![seg("condensed", Tone::Muted)]
    } else {
        vec![seg(
            nav.keys().hint(NavAction::Lens).unwrap_or_default(),
            Tone::Muted,
        )]
    };
    line(
        vec![seg(format!("lens {}", lens_label(nav.lens())), Tone::Plain)],
        right,
    )
}

fn need_you(nav: &Nav, long: bool) -> Vec<Seg> {
    let n = nav.need_you();
    let tone = if n > 0 {
        Tone::State(tde_core::State::Blocked)
    } else {
        Tone::Muted
    };
    let text = if long {
        format!("? {n} need you")
    } else {
        format!("? {n}")
    };
    vec![seg(text, tone)]
}

/// `]a next`, while something needs you: the key that steps to it.
fn cycle_hint(nav: &Nav) -> Option<String> {
    let key = nav.keys().hint(NavAction::AttentionNext)?;
    nav.can_cycle().then(|| format!("{key} next"))
}

/// The mode line in `w` columns: the mode, the `? N need you` count, then hints.
/// The mode and the count always fit (the count shortens to `? N`), and with a line
/// being typed `esc cancel` is kept before any other hint.
pub fn mode_line(nav: &Nav, w: usize) -> NavLine {
    let typing = nav.input().is_some();
    let badge = seg(if typing { " INS " } else { " NOR " }, Tone::Badge);
    let keys = nav.keys();
    let k = |a: NavAction| keys.hint(a).unwrap_or_default();
    // Hints, the first kept longest.
    let hints: Vec<String> = match (nav.input(), nav.overlay()) {
        (Some(Input::Reply { .. }), _) => vec!["esc cancel".into(), "⏎ send".into()],
        (Some(Input::Filter(_)), _) => vec!["esc cancel".into(), "⏎ keep".into()],
        (Some(Input::Command(_)), _) => vec![
            "esc cancel".into(),
            "tab complete".into(),
            "⏎ run".into(),
            "↑ history".into(),
        ],
        (None, Some(_)) => vec!["esc close".into()],
        // `r reply` only where `r` would reply: never on a permission card.
        (None, None) if nav.phone() => [
            Some(format!("{} lens", k(NavAction::Lens))),
            Some(format!("{} jump", k(NavAction::Jump))),
            nav.cursor_replies()
                .then(|| format!("{} reply", k(NavAction::Reply))),
            Some("tap".into()),
        ]
        .into_iter()
        .flatten()
        .collect(),
        (None, None) if nav.dense() => [
            Some(format!("{} full", k(NavAction::Toggle))),
            cycle_hint(nav),
        ]
        .into_iter()
        .flatten()
        .collect(),
        (None, None) => [
            Some(format!("{} keys", k(NavAction::Help))),
            cycle_hint(nav),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    let sep = if nav.phone() { " · " } else { "  " };
    let left = |long: bool| {
        let mut l = vec![badge.clone(), seg(" ", Tone::Plain)];
        l.extend(need_you(nav, long));
        l
    };
    // Candidates, richest first: the count long then short, with as many hints as
    // fit. While typing, a cancel hint beats the long count.
    let mut tries: Vec<(bool, Vec<String>)> = Vec::new();
    for long in [true, false] {
        for n in (1..=hints.len()).rev() {
            tries.push((long, hints[..n].to_vec()));
        }
        if !typing {
            tries.push((long, Vec::new()));
        }
    }
    if typing {
        // The badge and the count never drop: the hints collapse first, to keys.
        let keys = if hints.len() > 1 { "esc ⏎" } else { "esc" };
        tries.insert(hints.len(), (true, vec![keys.to_owned()]));
        tries.push((false, vec![keys.to_owned()]));
        tries.push((false, vec!["esc".to_owned()]));
        tries.push((false, Vec::new()));
    }
    for (long, hs) in tries {
        let l = left(long);
        let lw: usize = l.iter().map(|s| s.text.width()).sum();
        let text = hs.join(sep);
        let need = if hs.is_empty() {
            lw
        } else {
            lw + 2 + text.width()
        };
        if need <= w {
            let right = if hs.is_empty() {
                Vec::new()
            } else {
                vec![seg(text, Tone::Muted)]
            };
            return line(l, right);
        }
    }
    line(left(false), Vec::new())
}

/// The line being typed, `/ api▏` or `reply claude › …`, and where the cursor goes
/// in it.
pub fn input_line(nav: &Nav, w: usize) -> Option<(NavLine, usize)> {
    let (prompt, text) = match nav.input()? {
        Input::Filter(f) => ("/ ".to_owned(), f.clone()),
        Input::Command(c) => (":".to_owned(), c.clone()),
        Input::Reply {
            program,
            session,
            text,
            ..
        } => (format!("reply {session}/{program} › "), text.clone()),
    };
    // A narrow pane keeps room to type: the prompt shortens to its agent.
    let prompt = match nav.input()? {
        Input::Reply { program, .. } if prompt.width() * 2 > w => format!("{program} › "),
        _ => prompt,
    };
    // The end of the text stays in view: a long reply scrolls left.
    let room = w.saturating_sub(prompt.width() + 1);
    let shown = if text.width() > room {
        let mut tail: Vec<char> = Vec::new();
        let mut used = 1;
        for c in text.chars().rev() {
            let cw = UnicodeWidthStr::width(c.to_string().as_str());
            if used + cw > room {
                break;
            }
            used += cw;
            tail.push(c);
        }
        let mut t = String::from("…");
        t.extend(tail.into_iter().rev());
        t
    } else {
        text
    };
    let at = prompt.width() + shown.width();
    Some((
        line(
            vec![seg(prompt, Tone::Accent), seg(shown, Tone::Plain)],
            Vec::new(),
        ),
        at,
    ))
}

/// The lens picker (SurfNavLenses): every lens with its key, the config's marked.
pub fn picker_lines(nav: &Nav, w: usize) -> Vec<NavLine> {
    let mut out = vec![
        line(
            vec![seg(
                format!(
                    "LENSES · {} or :lens",
                    nav.keys().hint(NavAction::Lens).unwrap_or_default()
                ),
                Tone::Header,
            )],
            Vec::new(),
        ),
        NavLine::default(),
    ];
    let current = nav.lens().name.clone();
    // The name as `lenses:` and `--lens` write it, then its path, for every row when
    // every row fits; else the path alone (a config lens by its name), so the rows
    // read alike. The lens shown now is marked apart from the cursor.
    let full = |i: usize, l: &&tde_core::Lens| {
        let config = if nav.from_config(i) { " (config)" } else { "" };
        format!("{}{config} · {}", l.name, lens_label(l))
    };
    let all_fit = nav
        .lenses()
        .iter()
        .enumerate()
        .all(|(i, l)| full(i, l).width() + 2 + 3 <= w);
    for (i, l) in nav.lenses().iter().enumerate() {
        let mark = if l.name == current { "● " } else { "  " };
        let label = if all_fit {
            format!("{mark}{}", full(i, l))
        } else if nav.from_config(i) {
            format!("{mark}{} (config)", l.name)
        } else {
            format!("{mark}{}", lens_label(l))
        };
        let key = crate::nav::LineKey::Block(tde_core::ItemId::new(format!("lens:{i}")));
        out.push(NavLine {
            gutter: false,
            left: vec![seg(label, Tone::Plain)],
            right: vec![seg(
                l.key.map(|k| k.to_string()).unwrap_or_default(),
                Tone::Muted,
            )],
            key: Some(key),
            hit: Some(Hit::Lens(i)),
            spots: Vec::new(),
        });
    }
    out.push(NavLine::default());
    for l in wrap_words(
        "A lens is a group-by path, a filter and a layout, set in lenses: in config.yaml.",
        w,
    ) {
        out.push(line(vec![seg(l, Tone::Muted)], Vec::new()));
    }
    out.push(NavLine::default());
    let keys: Vec<char> = nav.lenses().iter().filter_map(|l| l.key).collect();
    let range = match (keys.first(), keys.last()) {
        (Some(a), Some(b)) if a != b => format!("{a}-{b} pick  "),
        (Some(a), _) => format!("{a} pick  "),
        _ => String::new(),
    };
    out.push(line(
        vec![seg(format!("{range}⏎ apply  esc close"), Tone::Muted)],
        Vec::new(),
    ));
    out
}

/// The keys (`?`): each nav action and its keys.
pub fn help_lines(nav: &Nav) -> Vec<NavLine> {
    let mut out = vec![
        line(vec![seg("KEYS", Tone::Header)], Vec::new()),
        NavLine::default(),
    ];
    for a in NavAction::ALL {
        let keys = nav.keys().keys_for(a);
        if keys.is_empty() {
            continue;
        }
        out.push(line(
            vec![
                seg(format!("{:<6} ", keys.join(" ")), Tone::Accent),
                seg(a.what(), Tone::Plain),
            ],
            Vec::new(),
        ));
    }
    out.push(line(
        vec![
            seg("1-3    ", Tone::Accent),
            seg("answer a card", Tone::Plain),
        ],
        Vec::new(),
    ));
    out.push(NavLine::default());
    out.push(line(vec![seg("esc close", Tone::Muted)], Vec::new()));
    out
}

fn wrap_words(text: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && cur.width() + 1 + word.width() > w {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|l| cut(&l, w)).collect()
}

fn style(tone: Tone, look: &Look) -> Style {
    match tone {
        Tone::Plain => Style::new(),
        Tone::Muted => look.muted(),
        Tone::State(s) => look.state(s),
        Tone::Accent | Tone::Bar => look.accent(),
        Tone::Header => Style::new().add_modifier(Modifier::BOLD),
        Tone::Button => look.muted().add_modifier(Modifier::REVERSED),
        Tone::Badge => {
            Look::fg(look.theme.accent).add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    }
}

/// The spans of `l` in `w` columns, cut like [`NavLine::text`].
fn spans(l: &NavLine, look: &Look, w: usize) -> Vec<Span<'static>> {
    let to = |segs: &[Seg]| -> Vec<Span<'static>> {
        segs.iter()
            .map(|s| Span::styled(s.text.clone(), style(s.tone, look)))
            .collect()
    };
    if l.right.is_empty() {
        crate::view::fit(to(&l.left), w)
    } else {
        crate::view::spread(to(&l.left), to(&l.right), w)
    }
}

/// Draw the nav into `buf` and record what each click hits. Returns where the
/// terminal cursor goes: the end of a line being typed.
pub fn render_nav(nav: &mut Nav, look: &Look, area: Rect, buf: &mut Buffer) -> Option<(u16, u16)> {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w == 0 || h == 0 {
        return None;
    }
    let row = |y: usize| area.y + u16::try_from(y).unwrap_or(u16::MAX);
    let col = |x: usize| area.x + u16::try_from(x).unwrap_or(u16::MAX);
    let framed = h >= 3 && w >= 8;
    // The body's first column and width inside the frame.
    let (bx, bw) = if framed {
        (2, w.saturating_sub(4))
    } else {
        (0, w)
    };
    let mut hits: Vec<(usize, usize, usize, Hit)> = Vec::new();
    let put = |y: usize, l: &NavLine, cursor: bool, buf: &mut Buffer| {
        let mut out: Vec<Span<'static>> = Vec::new();
        if framed {
            out.push(Span::raw("│ "));
        }
        let mut body = if l.gutter && cursor {
            // A root header under the cursor reads like any selected row: the bar in
            // its column, the fold glyph one column over, the label bold in the text
            // color (the bold the cursor gives every row, below). Never the accent
            // on the label: in the nav that color means something needs you.
            let mut b = vec![Span::styled("▌", look.accent())];
            b.extend(spans(l, look, bw.saturating_sub(1)));
            b
        } else if l.gutter {
            // The fold glyph in the cursor's column.
            spans(l, look, bw)
        } else if l.key.is_some() {
            let bar = if cursor {
                Span::styled("▌", look.accent())
            } else {
                Span::raw(" ")
            };
            let mut b = vec![bar];
            b.extend(spans(l, look, bw.saturating_sub(1)));
            b
        } else {
            spans(l, look, bw)
        };
        let pad = bw.saturating_sub(crate::view::width(&body));
        body.push(Span::raw(" ".repeat(pad)));
        if cursor {
            body = body
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    if i == 0 {
                        s
                    } else {
                        let st = s.style.add_modifier(Modifier::BOLD);
                        Span::styled(s.content, st)
                    }
                })
                .collect();
        }
        out.extend(body);
        if framed {
            out.push(Span::raw(" │"));
        }
        buf.set_line(area.x, row(y), &Line::from(out), area.width);
    };

    // The frame's top: `╭─ tde · nav ───╮`, or `╭─ tde ─── nav ─╮` on the phone.
    if framed {
        let (left, right) = if nav.phone() {
            ("╭─ tde ".to_owned(), " nav ─╮".to_owned())
        } else {
            ("╭─ tde · nav ".to_owned(), "╮".to_owned())
        };
        let fill = w.saturating_sub(left.width() + right.width());
        let top = Line::from(vec![
            Span::raw(left),
            Span::raw("─".repeat(fill)),
            Span::styled(right, look.muted()),
        ]);
        buf.set_line(area.x, area.y, &top, area.width);
        let bottom = format!("╰{}╯", "─".repeat(w.saturating_sub(2)));
        buf.set_line(area.x, row(h - 1), &Line::raw(cut(&bottom, w)), area.width);
    }
    let (top, inner) = if framed { (1, h - 2) } else { (0, h) };
    // Bottom up: the mode line always, then the input or the status line, then the
    // lens line and the body with what is left.
    let mode_y = top + inner - 1;
    put(mode_y, &mode_line(nav, bw), false, buf);
    let mut free = inner - 1;
    let mut cursor_at = None;
    let input = input_line(nav, bw);
    let status = nav.status().map(str::to_owned);
    if free > 0 {
        if let Some((l, at)) = &input {
            put(mode_y - 1, l, false, buf);
            cursor_at = Some((col(bx + at), row(mode_y - 1)));
            free -= 1;
        } else if let Some(s) = status {
            put(
                mode_y - 1,
                &line(vec![seg(s, Tone::Muted)], Vec::new()),
                false,
                buf,
            );
            free -= 1;
        }
    }
    let mut y = top;
    if free > 0 {
        put(y, &lens_line(nav), false, buf);
        y += 1;
        free -= 1;
    }
    let body_rows = free;
    let lines: Vec<NavLine> = match nav.overlay() {
        Some(Overlay::Lenses(_)) => picker_lines(nav, bw),
        Some(Overlay::Help) => help_lines(nav),
        None => {
            let mut l = layout(nav, look.icons, bw);
            if !nav.dense() && !nav.phone() && l.first().is_some_and(|f| !f.left.is_empty()) {
                // A blank line under the lens line, as the boards have it.
                l.insert(0, NavLine::default());
            }
            l
        }
    };
    // Which line the cursor is on, and how many lines its row takes.
    let cursor_key = match nav.overlay() {
        Some(Overlay::Lenses(at)) => Some(crate::nav::LineKey::Block(tde_core::ItemId::new(
            format!("lens:{at}"),
        ))),
        Some(Overlay::Help) => None,
        None => nav.cursor().cloned(),
    };
    let first = cursor_key
        .as_ref()
        .and_then(|k| lines.iter().position(|l| l.key.as_ref() == Some(k)));
    let tall = cursor_key.as_ref().map_or(1, |k| {
        lines
            .iter()
            .filter(|l| l.key.as_ref() == Some(k))
            .count()
            .max(1)
    });
    // A list that fills the body keeps its last row off the footer: blank, or a
    // `↓ N more` when there are rows below.
    let overflow = nav.overlay().is_none()
        && (lines.len() > body_rows || (lines.len() == body_rows && body_rows >= 4))
        && body_rows >= 2;
    let shown_rows = if overflow { body_rows - 1 } else { body_rows };
    if nav.overlay().is_none() {
        nav.follow(first, tall, shown_rows);
        nav.clamp_scroll(lines.len(), shown_rows);
    }
    let skip = if nav.overlay().is_none() {
        nav.scroll()
    } else {
        first.map_or(0, |f| (f + 1).saturating_sub(body_rows))
    };
    let below: Vec<&NavLine> = lines.iter().skip(skip + shown_rows).collect();
    let more = {
        // The rows under the fold: a root group's header is not one, as it was not
        // before headers took the cursor.
        let mut keys: Vec<&crate::nav::LineKey> = below
            .iter()
            .filter_map(|l| l.key.as_ref())
            .filter(|k| !matches!(k, crate::nav::LineKey::Group(_)))
            .collect();
        keys.dedup();
        keys.len()
    };
    let body_rows = shown_rows;
    if overflow {
        let cue = if more > 0 {
            line(vec![seg(format!("↓ {more} more"), Tone::Muted)], Vec::new())
        } else {
            NavLine::default()
        };
        put(y + shown_rows, &cue, false, buf);
    }
    for (i, l) in lines.iter().skip(skip).take(body_rows).enumerate() {
        let cursor = cursor_key.is_some() && l.key == cursor_key;
        put(y + i, l, cursor, buf);
        let ly = usize::from(row(y + i));
        let x0 = usize::from(col(bx));
        // The cursor's bar takes the first column: the line's click targets move
        // with it (a root header's glyph moves only on the cursor's row).
        let slot = usize::from(l.key.is_some() && (!l.gutter || cursor));
        for (a, b, hit) in &l.spots {
            // A root's glyph answers where it was too, so a second click on the same
            // cell, now the bar's, folds it back.
            let from = if l.gutter { x0 + a } else { x0 + slot + a };
            hits.push((ly, from, x0 + slot + b, hit.clone()));
        }
        if let Some(hit) = &l.hit {
            hits.push((
                ly,
                usize::from(area.x),
                usize::from(area.x) + w,
                hit.clone(),
            ));
        }
    }
    // Clear the rows the body does not fill.
    let used = lines.len().saturating_sub(skip).min(body_rows);
    for i in used..body_rows {
        put(y + i, &NavLine::default(), false, buf);
    }
    nav.set_frame(hits, body_rows);
    cursor_at
}
