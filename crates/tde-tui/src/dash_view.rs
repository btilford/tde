//! Drawing the dashboard, after the SurfDashboard (180 columns), SurfDash120,
//! SurfNarrow and SurfEmpty boards.
//!
//! ```text
//!  tde · dashboard  lens work-item · sorted by attention
//!  [Overview]  Review  Dispatch  Cleanup  Metrics
//!  ? 3 need you  ◔ 2 working  ◑ 1 stalled  ✓ 1 done  ✗ 1 error │ quota ████░░░░ 62% ↻4h12m │ hosts ● ● ◔ ✗ │ updated now
//!
//! ╭─ api v2 routes ── ? needs you ─╮╭─ ... ─╮╭─ NEEDS A DECISION ─╮
//! │▌story · in-progress · size M   ││       ││ NEEDS YOU        3 │
//! │▌? λ claude host-b              ││       ││                    │
//! │▌next: update the docs site     ││       ││ ERRORS           1 │
//! │▌             2m  ██████░░ 3/5  ││       ││                    │
//! │                                ││       ││ REVIEW           0 │
//! ╰────────────────────────────────╯╰───────╯╰────────────────────╯
//!
//!   NOR   ⏎ open  hjkl move  ] [ tab  q quit
//! ```
//!
//! Cards go 3 across from 180 columns and 2 from 120, beside the "needs a decision"
//! column, whose frame and counts are drawn here and whose rows lane B adds. Below 120
//! the cards are a list in one frame ([`crate::dash::columns`]). Every color is a
//! theme token and every mark a glyph of the icon set.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::ticket::printable;
use tde_core::{Attention, IconSet, State};

use crate::dash::{Columns, Dash, DashCard, DashTab, columns};
use crate::entry::HostStatus;
use crate::status_bar::{Tone, duration, quota_tone};
use crate::view::{Look, age, badge, fit, spread, width};

type Spans = Vec<Span<'static>>;

/// Lines in a card, borders included.
pub const CARD_HEIGHT: usize = 7;

/// The state whose glyph and color stand for an attention level.
pub const fn state_of(a: Attention) -> State {
    match a {
        Attention::NeedsYou => State::Blocked,
        Attention::Error => State::Error,
        Attention::Stalled => State::Stalled,
        Attention::DoneUnseen => State::Done,
        Attention::Working => State::Working,
        Attention::Idle => State::Idle,
        Attention::Cached => State::Quiet,
    }
}

/// The word a card's title line says for its attention.
const fn word(a: Attention) -> &'static str {
    match a {
        Attention::DoneUnseen => "done",
        other => other.label(),
    }
}

fn glyph(a: Attention, look: &Look) -> Span<'static> {
    let s = state_of(a);
    Span::styled(look.icons.state(s), look.state(s))
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// `██████░░`, `n` cells, `done` of `total` filled.
fn meter(done: usize, total: usize, n: usize, look: &Look) -> Spans {
    let filled = (done * n).checked_div(total).unwrap_or(0).min(n);
    let (full, empty) = if look.icons == IconSet::Ascii {
        ("#", "-")
    } else {
        ("█", "░")
    };
    vec![
        Span::styled(full.repeat(filled), look.state(State::Done)),
        Span::styled(empty.repeat(n - filled), look.muted()),
    ]
}

/// The state whose color a quota tone borrows; `None` is muted.
const fn tone(t: Tone) -> Option<State> {
    match t {
        Tone::Warn => Some(State::Stalled),
        Tone::Bad => Some(State::Error),
        _ => None,
    }
}

fn sep(look: &Look) -> Span<'static> {
    let s = if look.icons == IconSet::Ascii {
        " | "
    } else {
        " │ "
    };
    Span::styled(s, look.muted())
}

/// The summary line's segments at one level of detail.
struct Detail {
    words: bool,
    quota_bar: bool,
    quota: bool,
    hosts: bool,
    updated: bool,
}

/// The summary line: counts, quota, hosts and the snapshot's age, as much as fits
/// in `w` columns. Words go first, then the snapshot's age, the quota's bar, the
/// quota, and the hosts; the counts always stay.
pub fn summary(dash: &Dash, look: &Look, w: usize) -> Spans {
    let all = [
        (true, true, true, true, true),
        (false, true, true, true, true),
        (false, true, true, true, false),
        (false, false, true, true, false),
        (false, false, false, true, false),
        (false, false, false, false, false),
    ];
    let mut last = Vec::new();
    for (words, quota_bar, quota, hosts, updated) in all {
        let d = Detail {
            words,
            quota_bar,
            quota,
            hosts,
            updated,
        };
        last = summary_at(dash, look, &d);
        if width(&last) <= w {
            return last;
        }
    }
    fit(last, w)
}

fn summary_at(dash: &Dash, look: &Look, d: &Detail) -> Spans {
    let m = dash.model();
    let mut out = Vec::new();
    for (i, (level, long, short)) in [
        (Attention::NeedsYou, "need you", "need you"),
        (Attention::Working, "working", ""),
        (Attention::Stalled, "stalled", ""),
        (Attention::DoneUnseen, "done", ""),
        (Attention::Error, "error", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let n = m.counts.get(level);
        let s = state_of(level);
        let style = if n > 0 { look.state(s) } else { look.muted() };
        let label = if d.words { long } else { short };
        if i > 0 {
            out.push(Span::raw(if d.words { "  " } else { " " }));
        }
        let text = if label.is_empty() {
            format!("{} {n}", look.icons.state(s))
        } else {
            format!("{} {n} {label}", look.icons.state(s))
        };
        out.push(Span::styled(text, style));
    }
    if d.quota
        && let Some(q) = m.quota
    {
        out.push(sep(look));
        out.push(Span::styled("quota ", look.muted()));
        let st = tone(quota_tone(q.percent)).map_or_else(|| look.muted(), |s| look.state(s));
        if d.quota_bar {
            let cells = 8;
            let filled = usize::from(q.percent.min(100)) * cells / 100;
            out.extend(meter(filled, cells, cells, look));
            out.push(Span::raw(" "));
        }
        out.push(Span::styled(format!("{}%", q.percent), st));
        if d.quota_bar
            && let Some(r) = q.resets_in
        {
            let reset = if look.icons == IconSet::Ascii {
                "~"
            } else {
                "↻"
            };
            out.push(Span::styled(
                format!(" {reset}{}", duration(r)),
                look.muted(),
            ));
        }
    }
    if d.hosts && !m.hosts.is_empty() {
        out.push(sep(look));
        out.push(Span::styled("hosts", look.muted()));
        let dot = if look.icons == IconSet::Ascii {
            "*"
        } else {
            "●"
        };
        for h in &m.hosts {
            let (g, st) = match h.status {
                HostStatus::Local | HostStatus::Up => (dot, State::Done),
                HostStatus::Loading => (look.icons.state(State::Working), State::Working),
                HostStatus::Down => (look.icons.state(State::Error), State::Error),
            };
            out.push(Span::raw(" "));
            out.push(Span::styled(g, look.state(st)));
        }
    }
    if d.updated
        && let Some(at) = dash.updated()
    {
        out.push(sep(look));
        out.push(Span::styled(
            format!("updated {}", age(dash.now(), at)),
            look.muted(),
        ));
    }
    out
}

/// The tab bar: the tab shown in brackets.
fn tab_bar(dash: &Dash, look: &Look, gap: &str) -> Spans {
    let mut out = Vec::new();
    for (i, t) in DashTab::ALL.into_iter().enumerate() {
        if i > 0 {
            out.push(Span::raw(gap.to_owned()));
        }
        if t == dash.tab() {
            out.push(Span::styled(
                format!("[{}]", t.label()),
                look.accent().add_modifier(Modifier::BOLD),
            ));
        } else {
            out.push(Span::styled(t.label(), look.muted()));
        }
    }
    out
}

/// The footer: the mode, the key hints for the keys this surface has, and the
/// status on the right.
fn footer(dash: &Dash, look: &Look, list: bool, w: usize) -> Spans {
    let mut left = vec![Span::raw(" "), badge(" NOR ", look.theme.accent)];
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let cards = dash.tab() == DashTab::Overview && !dash.model().cards.is_empty();
    if cards {
        pairs.push(("⏎", "open"));
        pairs.push((if list { "jk" } else { "hjkl" }, "move"));
    }
    pairs.push(("] [", "tab"));
    pairs.push(("q", "quit"));
    for (k, what) in pairs {
        left.push(Span::raw("  "));
        left.push(Span::styled(k, look.muted()));
        left.push(Span::raw(format!(" {what}")));
    }
    let right = dash
        .status()
        .map(|s| vec![Span::styled(printable(s), look.muted()), Span::raw(" ")])
        .unwrap_or_default();
    spread(left, right, w)
}

/// A frame `w` wide with `title` (bold) in its top edge and `right` before the
/// corner: `╭─ title ──── right ─╮`.
fn top(title: Spans, right: Spans, edge: Style, w: usize) -> Spans {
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

fn bottom(edge: Style, w: usize) -> Spans {
    vec![Span::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        edge,
    )]
}

/// A body line inside a frame: `│`, the line cut or padded to fit, `│`.
fn side(line: Spans, edge: Style, w: usize) -> Spans {
    let inner = w.saturating_sub(2);
    let line = fit(line, inner);
    let pad = inner.saturating_sub(width(&line));
    let mut out = vec![Span::styled("│", edge)];
    out.extend(line);
    out.push(Span::raw(" ".repeat(pad)));
    out.push(Span::styled("│", edge));
    out
}

/// An agent as a card names it: state glyph, agent glyph, program, and the host
/// when it is not this one.
fn agent_spans(a: &crate::dash::DashAgent, look: &Look) -> Spans {
    let mut out = vec![
        glyph(a.attention, look),
        Span::raw(" "),
        Span::styled(look.icons.agent(), look.muted()),
        Span::raw(format!(" {}", printable(&a.program))),
    ];
    if !a.local {
        out.push(Span::styled(
            format!(" {}", printable(a.host.as_str())),
            look.muted(),
        ));
    }
    out
}

/// What a card says of its agents: each of them, or why there are none.
fn agents_line(c: &DashCard, look: &Look) -> Spans {
    if c.agents.is_empty() {
        let why = if c.sessions.is_empty() {
            "no session yet"
        } else {
            "no agent running"
        };
        return vec![Span::styled(why, look.muted())];
    }
    let mut out = Vec::new();
    for (i, a) in c.agents.iter().enumerate() {
        if i > 0 {
            out.push(Span::raw("   "));
        }
        out.extend(agent_spans(a, look));
    }
    out
}

/// The time since the last change, and the plan's progress when it has one.
fn time_line(c: &DashCard, now: i64, look: &Look) -> Spans {
    let mut out = vec![Span::raw(
        c.changed_at.map_or_else(|| "—".to_owned(), |t| age(now, t)),
    )];
    if let Some((done, total)) = c.progress {
        out.push(Span::raw("  "));
        out.extend(meter(done, total, 8, look));
        out.push(Span::raw(format!(" {done}/{total}")));
    }
    out
}

/// One card, `w` columns wide and [`CARD_HEIGHT`] lines high (SurfDashboard): the
/// title and state, kind · status · size, the agents, `next:`, then the time and
/// progress. The focused card has `▌` down its left edge as well as an accent frame.
pub fn card(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Vec<Spans> {
    let edge = if focused { look.accent() } else { look.muted() };
    let st = state_of(c.attention);
    let right = vec![
        glyph(c.attention, look),
        Span::styled(format!(" {}", word(c.attention)), look.state(st)),
    ];
    let title = vec![Span::styled(printable(&c.name), bold())];
    let mut out = vec![top(title, right, edge, w)];
    // The frame, the mark and a column of air on the right.
    let inner = w.saturating_sub(4);
    let mark = || {
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        }
    };
    let with_mark = |line: Spans| {
        let mut l = vec![mark()];
        l.extend(fit(line, inner));
        l
    };
    let meta = c
        .meta
        .iter()
        .map(|m| printable(m))
        .collect::<Vec<_>>()
        .join(" · ");
    out.push(side(
        with_mark(vec![Span::styled(meta, look.muted())]),
        edge,
        w,
    ));
    out.push(side(with_mark(agents_line(c, look)), edge, w));
    let next = c.next.as_ref().map_or_else(Vec::new, |n| {
        vec![
            Span::styled("next: ", look.muted()),
            Span::raw(printable(n)),
        ]
    });
    out.push(side(with_mark(next), edge, w));
    out.push(side(
        with_mark(spread(Vec::new(), time_line(c, now, look), inner)),
        edge,
        w,
    ));
    out.push(side(Vec::new(), edge, w));
    out.push(bottom(edge, w));
    out
}

/// The "needs a decision" column, `h` lines high: its frame, title and per-section
/// counts. Lane B lists the items under each heading.
fn decisions(dash: &Dash, look: &Look, w: usize, h: usize) -> Vec<Spans> {
    let edge = look.muted();
    let inner = w.saturating_sub(2);
    let m = dash.model();
    let mut out = vec![top(
        vec![Span::styled("NEEDS A DECISION", bold())],
        Vec::new(),
        edge,
        w,
    )];
    let heading = |g: Option<Span<'static>>, text: &str, n: usize| {
        let mut left = vec![Span::raw(" ")];
        if let Some(g) = g {
            left.push(g);
            left.push(Span::raw(" "));
        }
        left.push(Span::styled(
            text.to_owned(),
            look.muted().add_modifier(Modifier::BOLD),
        ));
        spread(left, vec![Span::raw(format!("{n} "))], inner)
    };
    let rows = [
        heading(
            Some(glyph(Attention::NeedsYou, look)),
            "NEEDS YOU",
            m.decision_counts.get(Attention::NeedsYou),
        ),
        Vec::new(),
        heading(
            Some(glyph(Attention::Error, look)),
            "ERRORS",
            m.decision_counts.get(Attention::Error),
        ),
        Vec::new(),
        heading(None, "REVIEW", 0),
    ];
    let body = h.saturating_sub(2);
    for i in 0..body {
        let line = rows.get(i).cloned().unwrap_or_default();
        out.push(side(line, edge, w));
    }
    out.push(bottom(edge, w));
    out
}

/// SurfEmpty: nothing to show, and where to start.
/// What the empty state says is running: the agents the summary counts as working
/// or waiting on you, outside any work item since there is none.
fn running(dash: &Dash) -> String {
    let c = &dash.model().counts;
    match c.get(Attention::Working) + c.get(Attention::NeedsYou) {
        0 => "Nothing is running.".to_owned(),
        1 => "1 agent is running outside any work item.".to_owned(),
        n => format!("{n} agents are running outside any work item."),
    }
}

/// The empty state (SurfEmpty), for a body `w` columns wide: the commands in one
/// column, their descriptions in the next, and every line at least one column short
/// of `w`, so nothing touches the frame. With no work item, agents can still be
/// running or waiting: the line under the title says how many, from the summary's
/// counts, and "Nothing is running." only when there are none.
fn empty(dash: &Dash, look: &Look, w: usize) -> Vec<Spans> {
    const HINTS: [(&str, &str); 2] = [
        ("tde portal", "open the portal"),
        ("tde new --story", "start from a story"),
    ];
    let key_w = HINTS.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let room = w.saturating_sub(1);
    let mut out = vec![
        Vec::new(),
        vec![Span::styled("   No work items yet", bold())],
        Vec::new(),
        vec![Span::raw(format!("   {}", running(dash)))],
        Vec::new(),
    ];
    out.extend(HINTS.iter().map(|(k, what)| {
        vec![
            Span::raw("   "),
            Span::styled(format!("{k:<key_w$}"), look.accent()),
            Span::raw(format!("  {what}")),
        ]
    }));
    out.into_iter().map(|l| fit(l, room)).collect()
}

/// A tab that another story delivers: one line that says which.
fn placeholder(tab: DashTab, look: &Look) -> Vec<Spans> {
    let story = tab.story().unwrap_or_default();
    vec![
        Vec::new(),
        vec![
            Span::raw("   "),
            Span::styled(tab.label(), bold()),
            Span::styled(
                format!(" is not built yet: story {story} adds it."),
                look.muted(),
            ),
        ],
    ]
}

/// What the body shows when there are no cards to lay out.
fn no_cards(dash: &Dash, look: &Look, w: usize) -> Option<Vec<Spans>> {
    if dash.tab() != DashTab::Overview {
        return Some(placeholder(dash.tab(), look));
    }
    if !dash.loaded() {
        return Some(vec![
            Vec::new(),
            vec![Span::styled("   ⋯ reading the hosts", look.muted())],
        ]);
    }
    dash.model().cards.is_empty().then(|| empty(dash, look, w))
}

/// One list row (SurfNarrow): mark, state, name, then who is on it, progress and age.
fn list_row(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Spans {
    let left = vec![
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        },
        glyph(c.attention, look),
        Span::raw(" "),
        Span::styled(
            printable(&c.name),
            if focused { bold() } else { Style::new() },
        ),
    ];
    let who = c.agents.first().map_or_else(
        || {
            if c.sessions.is_empty() {
                "no session".to_owned()
            } else {
                "no agent".to_owned()
            }
        },
        |a| {
            if a.local {
                printable(&a.program)
            } else {
                format!("{} · {}", printable(&a.program), printable(a.host.as_str()))
            }
        },
    );
    let progress = c
        .progress
        .map(|(d, t)| format!("{d}/{t}"))
        .unwrap_or_default();
    let right = vec![
        Span::styled(who, look.muted()),
        Span::styled(format!("  {progress:>5}"), look.muted()),
    ];
    let mut right = right;
    let when = c.changed_at.map_or_else(|| "—".to_owned(), |t| age(now, t));
    right.push(Span::raw(format!("  {when:>3} ")));
    spread(left, right, w)
}

/// The first row to draw, when `fit` rows fit, so the focused row is on screen.
const fn first_row(focused_row: usize, fit: usize) -> usize {
    if fit == 0 || focused_row < fit {
        0
    } else {
        focused_row + 1 - fit
    }
}

fn put(buf: &mut Buffer, area: Rect, x: usize, y: usize, line: Spans, w: usize) {
    let (Ok(x), Ok(y), Ok(w)) = (u16::try_from(x), u16::try_from(y), u16::try_from(w)) else {
        return;
    };
    if y >= area.height || x >= area.width {
        return;
    }
    let w = w.min(area.width - x);
    let line = fit(line, usize::from(w));
    buf.set_line(area.x + x, area.y + y, &Line::from(line), w);
}

/// Draw the dashboard into `area`. Tells `dash` how many cards go across, so its
/// keys move by rows.
pub fn render_dash(dash: &mut Dash, look: &Look, area: Rect, buf: &mut Buffer) {
    match columns(usize::from(area.width)) {
        Columns::Cards(n) => {
            dash.set_across(n);
            render_wide(dash, look, area, buf, n);
        }
        Columns::List => {
            dash.set_across(1);
            render_list(dash, look, area, buf);
        }
    }
}

/// The one height rule for the decision column: as tall as the card grid, every row
/// of it that fits, whatever the focus scrolled to; one card's height with none.
pub const fn decision_height(cards: usize, across: usize, body_h: usize) -> usize {
    let rows = cards.div_ceil(across);
    let fit = body_h / CARD_HEIGHT;
    let rows = if rows < fit { rows } else { fit };
    let rows = if rows == 0 { 1 } else { rows };
    let h = rows * CARD_HEIGHT;
    if h < body_h { h } else { body_h }
}

fn render_wide(dash: &Dash, look: &Look, area: Rect, buf: &mut Buffer, across: usize) {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    let head = vec![
        Span::raw(" "),
        Span::styled("tde · dashboard", bold()),
        Span::styled(
            format!("  lens {} · sorted by attention", printable(dash.lens())),
            look.muted(),
        ),
    ];
    put(buf, area, 0, 0, head, w);
    let mut tabs = vec![Span::raw(" ")];
    tabs.extend(tab_bar(dash, look, "  "));
    put(buf, area, 0, 1, tabs, w);
    let mut sum = vec![Span::raw(" ")];
    sum.extend(summary(dash, look, w.saturating_sub(2)));
    put(buf, area, 0, 2, sum, w);
    put(
        buf,
        area,
        0,
        h.saturating_sub(1),
        footer(dash, look, false, w),
        w,
    );
    let top_y = 4;
    let body_h = h.saturating_sub(top_y + 2);
    if let Some(lines) = no_cards(dash, look, w) {
        for (i, l) in lines.into_iter().take(body_h).enumerate() {
            put(buf, area, 0, top_y + i, l, w);
        }
        return;
    }
    // The decision column takes a quarter at 3 across, a third at 2.
    let dec_w = w / (across + 1);
    let card_w = (w - dec_w) / across;
    let dec_w = w - card_w * across;
    let cards = &dash.model().cards;
    let focus = dash.focused();
    let fit_rows = body_h / CARD_HEIGHT;
    let first = first_row(focus.unwrap_or(0) / across, fit_rows);
    for (i, c) in cards.iter().enumerate().skip(first * across) {
        let row = i / across - first;
        if row >= fit_rows {
            break;
        }
        let lines = card(c, focus == Some(i), dash.now(), look, card_w);
        for (j, l) in lines.into_iter().enumerate() {
            put(
                buf,
                area,
                (i % across) * card_w,
                top_y + row * CARD_HEIGHT + j,
                l,
                card_w,
            );
        }
    }
    let col_h = decision_height(cards.len(), across, body_h);
    for (j, l) in decisions(dash, look, dec_w, col_h).into_iter().enumerate() {
        put(buf, area, across * card_w, top_y + j, l, dec_w);
    }
}

fn render_list(dash: &Dash, look: &Look, area: Rect, buf: &mut Buffer) {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if h < 2 {
        return;
    }
    let edge = look.muted();
    let inner = w.saturating_sub(2);
    put(
        buf,
        area,
        0,
        0,
        top(
            vec![Span::styled("tde · dashboard", bold())],
            Vec::new(),
            edge,
            w,
        ),
        w,
    );
    let mut body: Vec<Spans> = Vec::new();
    let mut tabs = vec![Span::raw(" ")];
    tabs.extend(tab_bar(dash, look, " "));
    body.push(tabs);
    let mut sum = vec![Span::raw(" ")];
    sum.extend(summary(dash, look, inner.saturating_sub(2)));
    body.push(sum);
    body.push(Vec::new());
    // Rows between the head and the footer, the frame's edges not counted.
    let room = h.saturating_sub(2 + body.len() + 2);
    if let Some(lines) = no_cards(dash, look, inner) {
        body.extend(lines);
    } else {
        let focus = dash.focused();
        let first = first_row(focus.unwrap_or(0), room);
        for (i, c) in dash.model().cards.iter().enumerate().skip(first).take(room) {
            body.push(list_row(c, focus == Some(i), dash.now(), look, inner));
        }
    }
    let foot_y = h.saturating_sub(2);
    for y in 1..foot_y {
        let line = body.get(y - 1).cloned().unwrap_or_default();
        put(buf, area, 0, y, side(line, edge, w), w);
    }
    put(
        buf,
        area,
        0,
        foot_y,
        side(footer(dash, look, true, inner), edge, w),
        w,
    );
    put(buf, area, 0, h - 1, bottom(edge, w), w);
}
