//! Drawing the dashboard, after the SurfDashboard (180 columns), SurfDash120,
//! SurfNarrow and SurfEmpty boards.
//!
//! ```text
//!  tde · dashboard  lens work-item · sorted by attention
//!  [Overview]  Review  Dispatch  Cleanup  Metrics
//!  ? 3 need you  ◔ 2 working  ◌ 1 silent  ✓ 1 done  ✗ 1 error │ quota ████░░░░ 62% ↻4h12m │ hosts ● ● ◔ ✗ │ updated now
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

use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::rollup::Rollup;
use tde_core::ticket::printable;
use tde_core::{Attention, IconSet, State};
use unicode_width::UnicodeWidthStr as _;

use crate::card::{Card, CardKind, Phase, press_again};
use crate::dash::{Columns, Dash, DashCard, DashHit, DashTab, DashView, Decision, Side, columns};
use crate::entry::HostStatus;
use crate::focus::{self, FocusStyle, bottom, side, top};
use crate::keys::{Action, format_keys};
use crate::section::{Load, loading_spans, progress, spinner, spinner_now, status_spans};
use crate::status_bar::{Tone, duration, quota_tone};
use crate::view::{Look, age, fit, spread, width};

type Spans = Vec<Span<'static>>;

/// Lines in a card, borders included.
pub const CARD_HEIGHT: usize = 7;

pub use tde_core::rollup::state_of;

/// The word a card's title line says for its attention.
const fn word(a: Attention) -> &'static str {
    match a {
        Attention::DoneUnseen => "done",
        other => other.label(),
    }
}

fn glyph(a: Attention, look: &Look) -> Span<'static> {
    let (glyph, style) = look.live(state_of(a));
    Span::styled(glyph, style)
}

/// The mark a collapsed card wears: the glyph of what it rolls up (or the quiet one
/// of a cache). `None` for a count, which has no glyph ([`DashCard::rollup`]).
fn roll_glyph(c: &DashCard, look: &Look) -> Option<Span<'static>> {
    match c.rollup() {
        Rollup::Needs(a) => Some(glyph(a, look)),
        Rollup::Cached => Some(glyph(Attention::Cached, look)),
        Rollup::Count(..) => None,
    }
}

/// [`roll_glyph`], or a blank its width where a row keeps its columns.
fn roll_mark(c: &DashCard, look: &Look) -> Span<'static> {
    roll_glyph(c, look).unwrap_or_else(|| Span::raw(" "))
}

/// What a card says of its state: the word of what it rolls up (`blocked`, `done`,
/// `cached`), else a count of its windows, muted. `None` when it has neither.
fn roll_word(c: &DashCard, look: &Look) -> Option<Span<'static>> {
    match c.rollup() {
        Rollup::Needs(a) => Some(Span::styled(word(a), look.state(state_of(a)))),
        Rollup::Cached => Some(Span::styled("cached", look.muted())),
        r @ Rollup::Count(..) => r.count_text().map(|t| Span::styled(t, look.muted())),
    }
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// `██████░░`, `n` cells, `done` of `total` filled, the filled ones in `fill`: the
/// accent for work in progress (not `status.done`, which says a state), the quota's
/// tone for a quota.
fn meter(done: usize, total: usize, n: usize, fill: Style, look: &Look) -> Spans {
    let filled = (done * n).checked_div(total).unwrap_or(0).min(n);
    let (full, empty) = if look.icons == IconSet::Ascii {
        ("#", "-")
    } else {
        ("█", "░")
    };
    vec![
        Span::styled(full.repeat(filled), fill),
        Span::styled(empty.repeat(n - filled), look.muted()),
    ]
}

/// The style a quota tone draws in: the warning tone is `status.warn`, never a
/// state's color; muted otherwise.
fn tone(t: Tone, look: &Look) -> Style {
    match t {
        Tone::Warn => look.warn(),
        Tone::Bad => look.state(State::Error),
        Tone::Accent => look.accent(),
        _ => look.muted(),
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
    blocked: bool,
    hosts: bool,
    updated: bool,
}

/// The summary line: counts, quota, hosts and the snapshot's age, as much as fits
/// in `w` columns. Words go first, then the snapshot's age, the quota's bar, the
/// time blocked on you, the quota, and the hosts; the counts always stay.
pub fn summary(dash: &Dash, look: &Look, w: usize) -> Spans {
    let all = [
        (true, true, true, true, true, true),
        (false, true, true, true, true, true),
        (false, true, true, true, true, false),
        (false, false, true, true, true, false),
        (false, false, true, false, true, false),
        (false, false, false, false, true, false),
        (false, false, false, false, false, false),
    ];
    let mut last = Vec::new();
    for (words, quota_bar, quota, blocked, hosts, updated) in all {
        let d = Detail {
            words,
            quota_bar,
            quota,
            blocked,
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
    // No snapshot of the hosts yet: no counts to give, only that they are read
    // (`⠹ reading the hosts…`, or `hosts ⠹` where words do not fit).
    if !dash.loaded() {
        let st = &dash.load().hosts;
        if d.words {
            out.extend(status_spans(look, "the hosts", st).unwrap_or_default());
        } else {
            out.push(Span::styled("hosts ", look.muted()));
            out.push(match st {
                Load::Failed(_) => {
                    Span::styled(look.icons.state(State::Error), look.state(State::Error))
                }
                _ => Span::styled(
                    spinner(look.icons, st.elapsed(), look.motion()),
                    look.state(State::Working),
                ),
            });
        }
    }
    for (i, (level, long, short)) in [
        (Attention::NeedsYou, "need you", "need you"),
        (Attention::Working, "working", ""),
        (Attention::Silent, "silent", ""),
        (Attention::DoneUnseen, "done", ""),
        (Attention::Error, "error", ""),
    ]
    .into_iter()
    .enumerate()
    .filter(|_| dash.loaded())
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
        && m.quota.is_none()
        && let Some(Load::Loading { since }) = &dash.load().quota
    {
        out.push(sep(look));
        out.push(Span::styled("quota ", look.muted()));
        out.push(Span::styled(
            spinner(look.icons, since.elapsed(), look.motion()),
            look.state(State::Working),
        ));
    }
    if d.quota
        && let Some(q) = m.quota
    {
        out.push(sep(look));
        out.push(Span::styled("quota ", look.muted()));
        let st = tone(quota_tone(q.percent), look);
        if d.quota_bar {
            let cells = 8;
            let filled = usize::from(q.percent.min(100)) * cells / 100;
            let fill = tone(crate::status_bar::quota_bar_tone(q.percent), look);
            out.extend(meter(filled, cells, cells, fill, look));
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
    if d.blocked
        && let Some(secs) = m.blocked_today
    {
        out.push(sep(look));
        let label = if d.words {
            "blocked on you today "
        } else {
            "blocked "
        };
        out.push(Span::styled(label, look.muted()));
        out.push(Span::raw(duration(secs)));
    }
    if d.hosts && !m.hosts.is_empty() {
        out.push(sep(look));
        out.push(Span::styled("hosts", look.muted()));
        let dot = if look.icons == IconSet::Ascii {
            "*"
        } else {
            "●"
        };
        // Hosts still loading: how many have answered, `██░ 2/3`.
        let loading = m
            .hosts
            .iter()
            .filter(|h| h.status == HostStatus::Loading)
            .count();
        if loading > 0 && d.words {
            let total = m.hosts.len();
            out.push(Span::raw(" "));
            out.push(Span::styled(
                progress(look.icons, total - loading, total, total.min(5)),
                look.muted(),
            ));
        }
        for h in &m.hosts {
            let (g, st) = match h.status {
                HostStatus::Local | HostStatus::Up => (dot, State::Done),
                HostStatus::Loading => (spinner_now(look.icons, look.motion()), State::Working),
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
            out.push(Span::styled(format!("[{}]", t.label()), look.active_tab()));
        } else {
            out.push(Span::styled(t.label(), look.muted()));
        }
    }
    out
}

/// The footer: the mode, the key hints for the keys that apply now, and the status
/// on the right. A `]` or `[` waiting for its second key says so. When the hints do
/// not fit, they say less: `]a next` for `]a [a next/prev needs you`, and so on.
fn footer(dash: &Dash, look: &Look, w: usize) -> Spans {
    let right = dash
        .status()
        .map(|s| vec![Span::styled(printable(s), look.muted()), Span::raw(" ")])
        .unwrap_or_default();
    let room = w.saturating_sub(width(&right) + 1);
    let mut last = Vec::new();
    for short in [false, true] {
        let mut left = vec![
            Span::raw(" "),
            crate::view::mode_badge(" NOR ", crate::view::ModeBadge::Normal, look),
        ];
        if !dash.pending().is_empty() {
            left.push(Span::raw("  "));
            left.push(Span::styled(
                format!("{} …", format_keys(dash.pending())),
                look.accent().add_modifier(Modifier::BOLD),
            ));
        }
        if dash.typing() || !dash.filter().is_empty() {
            let caret = if dash.typing() { "▏" } else { "" };
            left.push(Span::raw("  "));
            left.push(Span::styled(
                format!("/{}{caret}", printable(dash.filter())),
                look.accent().add_modifier(Modifier::BOLD),
            ));
        }
        for (k, what) in hints(dash, short) {
            left.push(Span::raw("  "));
            left.push(Span::styled(k, look.muted()));
            left.push(Span::raw(format!(" {what}")));
        }
        last = left;
        if width(&last) <= room {
            break;
        }
    }
    spread(last, right, w)
}

/// The key hints for what applies now, the short words with `short`.
fn hints(dash: &Dash, short: bool) -> Vec<(String, &'static str)> {
    let pick = |long: &'static str, brief: &'static str| if short { brief } else { long };
    let mut pairs: Vec<(String, &str)> = Vec::new();
    let overview = dash.tab() == DashTab::Overview;
    let m = dash.model();
    // Typing into the filter: the keys that end it.
    if dash.typing() {
        pairs.push(("⏎".to_owned(), "keep"));
        pairs.push(("esc".to_owned(), "clear"));
        return pairs;
    }
    let has_decisions = overview && !m.decisions.is_empty();
    // A chord waiting for its next key: what each key after it does.
    if !dash.pending().is_empty() {
        for (keys, action) in dash.continuations() {
            let what = match action {
                Action::NextMode => "next tab",
                Action::PrevMode => "previous tab",
                Action::AttentionNext => pick("next needs you", "next"),
                Action::AttentionPrev => pick("previous needs you", "prev"),
                _ => continue,
            };
            let k: String = keys.iter().map(|k| format_keys(&[*k])).collect();
            pairs.push((k, what));
        }
        pairs.push(("other".to_owned(), "cancel"));
        return pairs;
    }
    if let Some(d) = dash.picked_entry().filter(|_| overview) {
        let c = dash.card_of(d);
        if dash.armed_on(d).is_some() {
            pairs.push(("same digit".to_owned(), "send"));
            pairs.push(("esc".to_owned(), "cancel"));
        } else if !c.choices.is_empty() && matches!(dash.phase(d), Phase::Open) {
            let n = c.choices.len();
            pairs.push((format!("1-{n}"), "answer"));
        }
        pairs.push(("⏎".to_owned(), "jump"));
        pairs.push(("jk".to_owned(), "move"));
        pairs.push(("Tab".to_owned(), "cards"));
    } else if overview && !m.cards.is_empty() {
        pairs.push(("⏎".to_owned(), "open"));
        let moves = if dash.view() == DashView::List {
            "jk"
        } else {
            "hjkl"
        };
        pairs.push((moves.to_owned(), "move"));
        if has_decisions {
            pairs.push(("Tab".to_owned(), pick("decisions", "column")));
        }
    } else if has_decisions {
        pairs.push(("Tab".to_owned(), pick("decisions", "entries")));
    }
    if has_decisions {
        let k = if short { "]a" } else { "]a [a" };
        pairs.push((k.to_owned(), pick("next/prev needs you", "next")));
    }
    let k = if short { "gt" } else { "gt gT" };
    pairs.push((k.to_owned(), "tab"));
    if overview && !m.cards.is_empty() {
        pairs.push(("v".to_owned(), view_word(dash)));
    }
    if overview && dash.has_cards() {
        pairs.push(("/".to_owned(), "filter"));
    }
    if overview && !dash.filter().is_empty() {
        pairs.push(("esc".to_owned(), "clear"));
    }
    pairs.push(("?".to_owned(), "help"));
    pairs.push(("q".to_owned(), "quit"));
    pairs
}

/// What `v` switches to from the view drawn.
const fn view_word(dash: &Dash) -> &'static str {
    match dash.view() {
        DashView::Cards => "list",
        DashView::List => "grid",
        DashView::Grid if dash.wide() => "cards",
        DashView::Grid => "list",
    }
}

/// An agent as a card names it: state glyph, agent glyph, program, and the host
/// when it is not this one.
fn agent_spans(a: &crate::dash::DashAgent, look: &Look) -> Spans {
    let mut out = vec![
        glyph(a.attention, look),
        Span::raw(" "),
        {
            let (glyph, color) = look.icons.agent_mark(&a.program);
            Span::styled(glyph, color.map_or_else(|| look.muted(), Look::fg))
        },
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
        out.extend(meter(done, total, 8, look.accent(), look));
        out.push(Span::raw(format!(" {done}/{total}")));
    }
    out
}

/// One card, `w` columns wide and [`CARD_HEIGHT`] lines high (SurfDashboard): the
/// title and state, kind · status · size, the agents, `next:`, then the time and
/// progress. The focused card has `▌` down its left edge as well as the focused
/// frame ([`crate::focus`]).
pub fn card(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Vec<Spans> {
    let fr = FocusStyle::of(&look.theme, focused);
    // A glyph and its word, or a bare count; a card with neither leaves the border
    // whole.
    let mut right: Vec<Span<'static>> = roll_glyph(c, look).into_iter().collect();
    let lead = if right.is_empty() { "" } else { " " };
    right.extend(roll_word(c, look).map(|w| Span::styled(format!("{lead}{}", w.content), w.style)));
    let title = vec![Span::styled(printable(&c.name), bold())];
    let mut out = vec![fr.top(title, right, w)];
    // The frame, the mark and a column of air on the right.
    let inner = w.saturating_sub(4);
    let mark = || {
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        }
    };
    // On a tint the focused card is on the selected row's fill, as a portal row is.
    let tinted = focused && look.keeps_state_on_selected();
    // A card that needs you is on the wash unless the selected fill is on it.
    let washed = !tinted && needs_you(c) && look.theme.has_attention_fill();
    let with_mark = |line: Spans| {
        let mut l = vec![mark()];
        l.extend(fit(line, inner));
        if tinted {
            crate::view::select(l, look, inner + 1)
        } else {
            look.wash(washed, l, inner + 1)
        }
    };
    let meta = c
        .meta
        .iter()
        .map(|m| printable(m))
        .collect::<Vec<_>>()
        .join(" · ");
    out.push(fr.side(with_mark(vec![Span::styled(meta, look.muted())]), w));
    out.push(fr.side(with_mark(agents_line(c, look)), w));
    let next = c.next.as_ref().map_or_else(Vec::new, |n| {
        vec![
            Span::styled("next: ", look.muted()),
            Span::raw(printable(n)),
        ]
    });
    out.push(fr.side(with_mark(next), w));
    out.push(fr.side(
        with_mark(spread(Vec::new(), time_line(c, now, look), inner)),
        w,
    ));
    out.push(fr.side(
        if tinted || washed {
            with_mark(Vec::new())
        } else {
            Vec::new()
        },
        w,
    ));
    out.push(fr.bottom(w));
    out
}

/// Hits of a block of lines, relative to its first row and column.
type Hits = Vec<(usize, usize, usize, DashHit)>;

/// Lines drawn, and what a click on each part of them hits.
#[derive(Default)]
struct Drawn {
    lines: Vec<Spans>,
    hits: Hits,
}

impl Drawn {
    fn push(&mut self, line: Spans) {
        self.lines.push(line);
    }

    /// Add `other` below, its hits moved down and right by `dx`.
    fn extend(&mut self, other: Self, dx: usize) {
        let dy = self.lines.len();
        self.lines.extend(other.lines);
        self.hits.extend(
            other
                .hits
                .into_iter()
                .map(|(y, x0, x1, h)| (y + dy, x0 + dx, x1 + dx, h)),
        );
    }
}

/// The kind of ask a blocked agent's message names, as the status machine writes it:
/// approval, clarify, input, sudo or auth.
fn ask_kind(message: Option<&str>) -> &'static str {
    let head = message
        .and_then(|m| m.split_once(':').map(|(k, _)| k).or(Some(m)))
        .unwrap_or("")
        .trim();
    match head {
        "approval" => "approval",
        "clarify" => "clarify",
        "sudo" => "sudo",
        "auth" => "auth",
        _ => "input",
    }
}

/// What an entry's last line says when it shows no choices.
fn entry_hint(d: &Decision, c: &Card, phase: &Phase) -> Option<String> {
    Some(match phase {
        Phase::Checking(what) => format!("checking {what}…"),
        Phase::Answered(a) => format!("✓ sent {a}"),
        Phase::Gone => "no longer blocked".to_owned(),
        Phase::Unread => "answer in the pane · ⏎ jump".to_owned(),
        Phase::Reading => "⋯ reading its screen".to_owned(),
        Phase::Open => match c.kind {
            _ if d.pane.is_none() => "no pane: answer it where it runs".to_owned(),
            CardKind::Secret => "answer in the pane · ⏎ jump".to_owned(),
            CardKind::Approval if c.choices.is_empty() => "answer in the pane · ⏎ jump".to_owned(),
            CardKind::Approval => return None,
            CardKind::Question => "⏎ answer in the pane".to_owned(),
        },
    })
}

/// A choice on a line being laid out: `(x0, x1, digit, (plain width, armed extra))`.
type Placed = (usize, usize, char, (usize, usize));

/// A line of choices, and where each digit is on it: `(x0, x1, digit)`.
type ChoiceRow = (Spans, Vec<(usize, usize, char)>);

/// The choices of an entry, as many on a line as fit in `w`: `1 Yes   2 Always (2×)`.
/// The one waiting for its second press says so in its place. On the phone they are
/// padded buttons. Each line comes with where each digit is, for a tap.
fn choice_rows(
    c: &Card,
    armed: Option<char>,
    look: &Look,
    w: usize,
    phone: bool,
) -> Vec<ChoiceRow> {
    let gap = if phone { 2 } else { 3 };
    let mut rows: Vec<(Spans, Vec<Placed>)> = Vec::new();
    let mut line: Spans = Vec::new();
    // Each choice drawn so far on the line: where it is, its digit, its plain width
    // and what arming it adds.
    let mut at: Vec<Placed> = Vec::new();
    let pad = if phone { 2 } else { 0 };
    for ch in &c.choices {
        let on = armed == Some(ch.key);
        let plain = format!("{} {}", ch.key, ch.short());
        let again = press_again(ch);
        // Wrap as if the widest armed label on the line were armed: only one is at a
        // time, so arming a choice never moves the others to another line, nor the
        // entries below. `room_for` is its plain width, `extra` what arming adds.
        let room_for = plain.width() + pad;
        let extra = again.width().saturating_sub(plain.width());
        let text = if on { again } else { plain };
        let text = if phone { format!(" {text} ") } else { text };
        let style = if look.keeps_state_on_selected() && (on || phone) {
            // On a tint the armed chip is the selected fill, bold, in the accent; the
            // others are the faint button.
            if on {
                look.button(true)
                    .fg(crate::view::tui_color(look.theme.accent))
            } else {
                look.button(false)
            }
        } else if on {
            look.accent()
                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else if phone {
            look.muted().add_modifier(Modifier::REVERSED)
        } else {
            Style::new()
        };
        let tw = text.width();
        let used: usize = at.iter().map(|(_, _, _, (r, _))| r + gap).sum();
        let most = at
            .iter()
            .map(|(_, _, _, (_, e))| *e)
            .max()
            .unwrap_or(0)
            .max(extra);
        if !line.is_empty() && used + room_for + most > w {
            rows.push((std::mem::take(&mut line), std::mem::take(&mut at)));
        }
        if !line.is_empty() {
            line.push(Span::raw(" ".repeat(gap)));
        }
        let x = width(&line);
        line.push(Span::styled(text, style));
        at.push((x, x + tw, ch.key, (room_for, extra)));
    }
    if !line.is_empty() {
        rows.push((line, at));
    }
    rows.into_iter()
        .map(|(l, a)| {
            let a = a.into_iter().map(|(x0, x1, k, _)| (x0, x1, k)).collect();
            (fit(l, w), a)
        })
        .collect()
}

/// One entry of the "needs a decision" column, `w` columns wide: who and where,
/// the kind of ask and how long ago; what it asks or what failed; then its choices
/// as digits, or what to do. The focused entry has `▌` down its left edge.
fn entry(dash: &Dash, d: &Decision, look: &Look, w: usize, phone: bool) -> Drawn {
    let focused = dash.picked_entry().is_some_and(|p| p.id == d.id);
    let mark = || {
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        }
    };
    let inner = w.saturating_sub(1);
    let attention = if d.needs_you() {
        Attention::NeedsYou
    } else {
        Attention::Error
    };
    let mut who = vec![glyph(attention, look), Span::raw(" ")];
    if d.pane.is_some() || d.session.is_some() || d.state.is_some() && d.needs_you() {
        who.push(Span::styled(look.icons.agent(), look.muted()));
        who.push(Span::raw(" "));
    }
    who.push(Span::styled(
        printable(&d.who),
        if focused { bold() } else { Style::new() },
    ));
    if !d.local {
        who.push(Span::styled(
            format!(" {}", printable(d.host.as_str())),
            look.muted(),
        ));
    }
    if let Some(s) = &d.session {
        who.push(Span::styled(format!(" · {}", printable(s)), look.muted()));
    }
    let what = if d.needs_you() {
        ask_kind(d.message.as_deref())
    } else if d.pane.is_none() && d.session.is_none() {
        "work item"
    } else {
        "error"
    };
    let when = d
        .changed_at
        .map_or_else(String::new, |t| format!(" {}", age(dash.now(), t)));
    let right = vec![Span::styled(format!("{what}{when}"), look.muted())];
    let mut out = Drawn::default();
    let hit = DashHit::Decision(d.id.clone());
    let line = |out: &mut Drawn, l: Spans| {
        let y = out.lines.len();
        out.hits.push((y, 0, w, hit.clone()));
        let mut row = vec![mark()];
        row.extend(fit(l, inner));
        out.push(row);
    };
    line(&mut out, spread(who, right, inner));
    if !d.needs_you() {
        let msg = d.message.as_deref().map_or_else(
            || {
                if what == "work item" {
                    "in error".to_owned()
                } else {
                    String::new()
                }
            },
            printable,
        );
        if !msg.is_empty() {
            line(
                &mut out,
                vec![Span::raw("  "), Span::styled(msg, look.muted())],
            );
        }
        return out;
    }
    let c = dash.card_of(d);
    line(
        &mut out,
        vec![Span::raw("  "), Span::raw(printable(&c.question))],
    );
    let phase = dash.phase(d);
    let live = matches!(phase, Phase::Open);
    if live && c.kind == CardKind::Approval && !c.choices.is_empty() {
        if phone {
            line(&mut out, Vec::new());
        }
        for (row, at) in choice_rows(&c, dash.armed_on(d), look, inner.saturating_sub(3), phone) {
            let y = out.lines.len();
            line(&mut out, {
                let mut l = vec![Span::raw("   ")];
                l.extend(row);
                l
            });
            for (x0, x1, k) in at {
                out.hits
                    .push((y, 4 + x0, 4 + x1, DashHit::Choice(d.id.clone(), k)));
            }
        }
        if phone {
            line(&mut out, Vec::new());
        }
    } else if let Some(h) = entry_hint(d, &c, &phase) {
        let style = if matches!(phase, Phase::Answered(_)) {
            look.state(State::Done)
        } else {
            look.muted()
        };
        line(&mut out, vec![Span::raw("   "), Span::styled(h, style)]);
    }
    out
}

/// A section heading of the column: `? NEEDS YOU   3`. With `focused` (the phone,
/// where no frame says which section has the focus) it is a [`section_heading`]'s
/// style: `▌` and `border.focus` on the focused section's, muted on the other's.
fn heading(
    g: Span<'static>,
    text: &str,
    n: usize,
    focused: Option<bool>,
    look: &Look,
    w: usize,
) -> Spans {
    let left = vec![
        focused.map_or_else(|| Span::raw(" "), |on| focus::gutter(&look.theme, on)),
        g,
        Span::raw(" "),
        Span::styled(text.to_owned(), heading_style(focused, look)),
    ];
    spread(left, vec![Span::raw(format!("{n}"))], w)
}

/// A heading's text: bold and muted, or in the focused title's style when its
/// section has the focus.
fn heading_style(focused: Option<bool>, look: &Look) -> Style {
    if focused == Some(true) {
        FocusStyle::of(&look.theme, true).title
    } else {
        look.muted().add_modifier(Modifier::BOLD)
    }
}

/// The heading of a section of the list or the phone, where the sections share one
/// frame and Tab moves the focus between them: `▌NEEDS A DECISION   3`. The focused
/// section's has `▌` and its title in `border.focus`, bold; the other's is muted.
fn section_heading(text: &str, n: usize, focused: bool, look: &Look, w: usize) -> Spans {
    let left = vec![
        focus::gutter(&look.theme, focused),
        Span::styled(text.to_owned(), heading_style(Some(focused), look)),
    ];
    spread(left, vec![Span::styled(format!("{n} "), look.muted())], w)
}

/// `lines` padded to `w` and on the fill, when `fr` has one: the focused section of
/// the list or the phone as a panel.
fn on_fill(lines: &mut [Spans], fr: &FocusStyle, w: usize) {
    if fr.fill.bg.is_none() {
        return;
    }
    for line in lines {
        let mut l = fit(std::mem::take(line), w);
        let n = width(&l);
        l.push(Span::raw(" ".repeat(w.saturating_sub(n))));
        *line = fr.on_fill(l);
    }
}

/// The entries that need a decision, in at most `room` lines `w` wide: needs you,
/// then errors, each under its heading (with `headings`; `Some(focused)` marks them
/// as the focused section's or not, see [`heading`]) and with the focused entry
/// on screen. What does not fit is `+N more` at the bottom of its section, never an
/// entry cut off. Room is kept for the errors' heading and a line under it.
fn decision_lines(
    dash: &Dash,
    look: &Look,
    w: usize,
    room: usize,
    headings: Option<Option<bool>>,
    phone: bool,
) -> Drawn {
    let m = dash.model();
    let mut out = Drawn::default();
    if !dash.loaded() {
        if room > 0 {
            out.push(
                status_spans(look, "the hosts", &dash.load().hosts)
                    .unwrap_or_else(|| loading_spans(look, "the hosts", Duration::ZERO)),
            );
        }
        return out;
    }
    if m.decisions.is_empty() {
        if room > 0 {
            out.push(vec![
                glyph(Attention::DoneUnseen, look),
                Span::styled(" nothing needs a decision", look.muted()),
            ]);
        }
        return out;
    }
    let sections: Vec<(Attention, &str, Vec<&Decision>)> = [
        (Attention::NeedsYou, "NEEDS YOU", true),
        (Attention::Error, "ERRORS", false),
    ]
    .into_iter()
    .map(|(a, t, needs)| {
        (
            a,
            t,
            m.decisions
                .iter()
                .filter(|d| d.needs_you() == needs)
                .collect::<Vec<_>>(),
        )
    })
    .filter(|(_, _, e)| !e.is_empty())
    .collect();
    let head = usize::from(headings.is_some());
    let picked = dash.picked_entry().map(|d| d.id.clone());
    for (i, (level, title, entries)) in sections.iter().enumerate() {
        // Room for what follows: a blank line, a heading, one line.
        let later = (sections.len() - i - 1) * (2 + head);
        let left = room.saturating_sub(out.lines.len() + later);
        if i > 0 && left > 0 {
            out.push(Vec::new());
        }
        let left = room.saturating_sub(out.lines.len() + later);
        if left < head + 1 {
            continue;
        }
        if let Some(focused) = headings {
            let n = m.decision_counts.get(*level);
            out.push(heading(glyph(*level, look), title, n, focused, look, w));
        }
        let drawn: Vec<Drawn> = entries
            .iter()
            .map(|d| {
                let mut drawn = entry(dash, d, look, w, phone);
                let on = picked.as_ref() == Some(&d.id);
                // Every entry needs you: an agent waiting, or something in error.
                drawn.lines = drawn
                    .lines
                    .into_iter()
                    .map(|l| tinted(l, on, true, look, w))
                    .collect();
                drawn
            })
            .collect();
        let hs: Vec<usize> = drawn.iter().map(|d| d.lines.len()).collect();
        let at = picked
            .as_ref()
            .and_then(|p| entries.iter().position(|d| &d.id == p))
            .unwrap_or(0);
        let (from, to) = window(&hs, at, left - head);
        let hidden = hs.len() - (to - from);
        for d in drawn.into_iter().skip(from).take(to - from) {
            out.extend(d, 0);
        }
        if hidden > 0 {
            out.push(vec![Span::styled(
                format!("  +{hidden} more"),
                look.muted(),
            )]);
        }
    }
    out
}

/// The entries `from..to` to show of ones `hs` lines high, in `room` lines, with
/// entry `at` among them and a line for `+N more` whenever any are left out.
fn window(hs: &[usize], at: usize, room: usize) -> (usize, usize) {
    let n = hs.len();
    let fits = |from: usize, to: usize| {
        let more = usize::from(to - from < n);
        hs[from..to].iter().sum::<usize>() + more <= room
    };
    if fits(0, n) {
        return (0, n);
    }
    let at = at.min(n.saturating_sub(1));
    // The earliest start that still shows `at`, then as many after it as fit.
    let Some(from) = (0..=at).find(|&f| fits(f, at + 1)) else {
        return (at, at);
    };
    let mut to = at + 1;
    while to < n && fits(from, to + 1) {
        to += 1;
    }
    (from, to)
}

/// The "needs a decision" column, `h` lines high, in its frame: the focused frame
/// while the decisions have the focus.
fn decisions(dash: &Dash, look: &Look, w: usize, h: usize) -> Drawn {
    let fr = FocusStyle::of(&look.theme, dash.side() == Side::Decisions);
    let inner = w.saturating_sub(2);
    let mut out = Drawn::default();
    out.push(fr.top(
        vec![Span::styled("NEEDS A DECISION", bold())],
        Vec::new(),
        w,
    ));
    let body = h.saturating_sub(2);
    // A column of air each side of the entries.
    let lines = decision_lines(dash, look, inner.saturating_sub(2), body, Some(None), false);
    for i in 0..body {
        let mut l = vec![Span::raw(" ")];
        l.extend(lines.lines.get(i).cloned().unwrap_or_default());
        out.push(fr.side(l, w));
    }
    out.hits.extend(
        lines
            .hits
            .into_iter()
            .filter(|(y, ..)| *y < body)
            .map(|(y, x0, x1, hit)| (y + 1, x0 + 2, x1 + 2, hit)),
    );
    out.push(fr.bottom(w));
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
    // Work items, but the filter lets none by: say so, not "No work items yet".
    if dash.has_cards() {
        let room = w.saturating_sub(1);
        let out = vec![
            Vec::new(),
            vec![
                Span::raw("   "),
                Span::styled("No work item matches ", bold()),
                Span::styled(format!("/{}", printable(dash.filter())), look.accent()),
            ],
            Vec::new(),
            vec![
                Span::raw("   "),
                Span::styled("esc", look.accent()),
                Span::raw("  clear the filter"),
            ],
        ];
        return out.into_iter().map(|l| fit(l, room)).collect();
    }
    const HINTS: [(&str, &str); 3] = [
        ("tde portal", "open the portal"),
        ("tde new --story", "start from a story"),
        ("?", "where work items come from"),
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

/// What the body shows when there are no cards to lay out, in `room` lines `w`
/// wide. With no work item, agents may still wait on you: their entries come first,
/// above the empty state, so what `]a` steps to is on screen.
fn no_cards(dash: &Dash, look: &Look, w: usize, room: usize, phone: bool) -> Option<Drawn> {
    let lines = |l: Vec<Spans>| Drawn {
        lines: l,
        hits: Vec::new(),
    };
    if dash.tab() != DashTab::Overview {
        return Some(lines(placeholder(dash.tab(), look)));
    }
    if !dash.loaded() {
        let mut row = vec![Span::raw("   ")];
        row.extend(
            status_spans(look, "the hosts", &dash.load().hosts)
                .unwrap_or_else(|| loading_spans(look, "the hosts", Duration::ZERO)),
        );
        return Some(lines(vec![Vec::new(), row]));
    }
    if !dash.model().cards.is_empty() {
        return None;
    }
    let empty = empty(dash, look, w);
    let mut out = Drawn::default();
    if !dash.model().decisions.is_empty() {
        let budget = room.saturating_sub(empty.len());
        let entries = decision_lines(dash, look, w.saturating_sub(2), budget, Some(None), phone);
        out.hits.extend(
            entries
                .hits
                .into_iter()
                .map(|(y, x0, x1, h)| (y, x0 + 1, x1 + 1, h)),
        );
        for l in entries.lines {
            let mut row = vec![Span::raw(" ")];
            row.extend(l);
            out.push(row);
        }
    }
    out.lines.extend(empty);
    Some(out)
}

/// `l`, `w` wide, on the selected fill when it is the focused one's and the fill is
/// a tint (the state colors stay; see [`Look::keeps_state_on_selected`]).
fn tinted(l: Spans, focused: bool, needs: bool, look: &Look, w: usize) -> Spans {
    if focused && look.keeps_state_on_selected() {
        crate::view::select(l, look, w)
    } else {
        // What needs you is on the wash; the selected fill wins under the cursor.
        look.wash(needs, l, w)
    }
}

/// Whether a card rolls up something that needs you (blocked or in error).
fn needs_you(c: &DashCard) -> bool {
    c.needs.is_some_and(Attention::needs_you)
}

/// One list row (SurfNarrow): mark, state, name, then who is on it, progress and age.
fn list_row(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Spans {
    let left = vec![
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        },
        roll_mark(c, look),
        Span::raw(" "),
        Span::styled(
            printable(&c.name),
            if focused { bold() } else { Style::new() },
        ),
    ];
    let progress = c
        .progress
        .map(|(d, t)| format!("{d}/{t}"))
        .unwrap_or_default();
    // Who is on it, and what it holds when nothing in it rolls up.
    let held = match c.rollup() {
        r @ Rollup::Count(..) => r.count_text().map(|t| format!("{t} · ")),
        Rollup::Needs(_) | Rollup::Cached => None,
    };
    let mut right = vec![
        Span::styled(
            format!("{}{}", held.unwrap_or_default(), who(c)),
            look.muted(),
        ),
        Span::styled(format!("  {progress:>5}"), look.muted()),
    ];
    let when = c.changed_at.map_or_else(|| "—".to_owned(), |t| age(now, t));
    right.push(Span::raw(format!("  {when:>3} ")));
    spread(left, right, w)
}

/// Who is on a card, in a few words: its lead agent (and host when not this one),
/// or why there is none.
fn who(c: &DashCard) -> String {
    c.agents.first().map_or_else(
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
    )
}

/// The width a grid cell needs at the least.
pub const GRID_CELL: usize = 36;

/// Grid cells across in `w` columns: as many [`GRID_CELL`]-wide cells as fit, at
/// least one.
pub const fn grid_across(w: usize) -> usize {
    let n = w / GRID_CELL;
    if n == 0 { 1 } else { n }
}

/// One grid cell, `w` wide: the mark, the state, the title, then its agents (the lead
/// one's program and how many more) and its age.
fn grid_cell(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Spans {
    let left = vec![
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        },
        roll_mark(c, look),
        Span::raw(" "),
        Span::styled(
            printable(&c.name),
            if focused { bold() } else { Style::new() },
        ),
    ];
    // The lead agent, never a count of agents: a collapsed card counts its windows.
    let agents = c.agents.first().map_or_else(String::new, |a| {
        format!("{} {}", look.icons.agent(), printable(&a.program))
    });
    let when = c.changed_at.map_or_else(|| "—".to_owned(), |t| age(now, t));
    let mut right = Vec::new();
    if let Some(w) = roll_word(c, look) {
        right.push(Span::styled(format!("{} ", w.content), w.style));
    }
    right.push(Span::styled(agents, look.muted()));
    right.push(Span::raw(format!(" {when:>3} ")));
    spread(left, right, w)
}

/// One card as two lines to tap (SurfPhone): the name and its state, then who is on
/// it and its next step.
fn phone_row(c: &DashCard, focused: bool, now: i64, look: &Look, w: usize) -> Vec<Spans> {
    let mark = || {
        if focused {
            Span::styled("▌", look.accent())
        } else {
            Span::raw(" ")
        }
    };
    let when = c
        .changed_at
        .map_or_else(String::new, |t| format!(" {}", age(now, t)));
    let mut first = vec![mark()];
    first.extend(spread(
        vec![Span::styled(
            printable(&c.name),
            if focused { bold() } else { Style::new() },
        )],
        {
            let mut right = vec![roll_mark(c, look)];
            if let Some(w) = roll_word(c, look) {
                right.push(Span::styled(format!(" {}", w.content), w.style));
            }
            right.push(Span::raw(when));
            right
        },
        w.saturating_sub(1),
    ));
    let mut second = vec![mark(), Span::raw(" ")];
    let next = c
        .next
        .as_ref()
        .map_or_else(String::new, |n| format!(" · next: {}", printable(n)));
    second.extend(fit(
        vec![Span::styled(format!("{}{next}", who(c)), look.muted())],
        w.saturating_sub(2),
    ));
    vec![first, second]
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

/// Where each tab of a tab bar drawn from column `x` with `gap` between them is.
fn tab_hits(dash: &Dash, x: usize, gap: usize, y: usize) -> Hits {
    let mut at = x;
    let mut out = Vec::new();
    for t in DashTab::ALL {
        let w = if t == dash.tab() {
            t.label().len() + 2
        } else {
            t.label().len()
        };
        out.push((y, at, at + w, DashHit::Tab(t)));
        at += w + gap;
    }
    out
}

/// Draw the dashboard into `area`. Tells `dash` how it was laid out, so its keys
/// move by rows and its clicks land.
pub fn render_dash(dash: &mut Dash, look: &Look, area: Rect, buf: &mut Buffer) {
    let w = usize::from(area.width);
    let wide = matches!(columns(w), Columns::Cards(_));
    // The view `v` asked for, as this width draws it.
    dash.set_layout(1, true, wide);
    let drawn = if dash.help() {
        render_help(look, area, buf)
    } else if dash.full() {
        dash.set_layout(1, true, wide);
        render_phone(dash, look, area, buf)
    } else {
        match (dash.view(), columns(w)) {
            (DashView::Cards, Columns::Cards(n)) => {
                dash.set_layout(n, false, true);
                render_wide(dash, look, area, buf, n)
            }
            (DashView::Grid, _) => {
                dash.set_layout(grid_across(w.saturating_sub(2)), true, wide);
                render_stacked(dash, look, area, buf)
            }
            _ => {
                dash.set_layout(1, true, wide);
                render_stacked(dash, look, area, buf)
            }
        }
    };
    dash.clear_hits();
    let (ax, ay) = (usize::from(area.x), usize::from(area.y));
    for (y, x0, x1, h) in drawn {
        dash.hit(y + ay, x0 + ax, x1 + ax, h);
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

fn render_wide(dash: &Dash, look: &Look, area: Rect, buf: &mut Buffer, across: usize) -> Hits {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    let mut hits = tab_hits(dash, 1, 2, 1);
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
    put(buf, area, 0, h.saturating_sub(1), footer(dash, look, w), w);
    let top_y = 4;
    let body_h = h.saturating_sub(top_y + 2);
    // The decision column takes a quarter at 3 across, a third at 2.
    let dec_w = w / (across + 1);
    let card_w = (w - dec_w) / across;
    let dec_w = w - card_w * across;
    if !dash.loaded() {
        // Both halves are drawn while the first snapshot is read, each saying so.
        if let Some(body) = no_cards(dash, look, w - dec_w, body_h, false) {
            for (i, l) in body.lines.into_iter().take(body_h).enumerate() {
                put(buf, area, 0, top_y + i, l, w - dec_w);
            }
        }
        let col = decisions(dash, look, dec_w, CARD_HEIGHT.min(body_h));
        for (j, l) in col.lines.into_iter().enumerate() {
            put(buf, area, w - dec_w, top_y + j, l, dec_w);
        }
        return hits;
    }
    if let Some(body) = no_cards(dash, look, w, body_h, false) {
        hits.extend(
            body.hits
                .into_iter()
                .filter(|(y, ..)| *y < body_h)
                .map(|(y, x0, x1, h)| (y + top_y, x0, x1, h)),
        );
        for (i, l) in body.lines.into_iter().take(body_h).enumerate() {
            put(buf, area, 0, top_y + i, l, w);
        }
        return hits;
    }
    let cards = &dash.model().cards;
    let focus = dash.focused().filter(|_| dash.side() == Side::Cards);
    let fit_rows = body_h / CARD_HEIGHT;
    let first = first_row(dash.focused().unwrap_or(0) / across, fit_rows);
    for (i, c) in cards.iter().enumerate().skip(first * across) {
        let row = i / across - first;
        if row >= fit_rows {
            break;
        }
        let lines = card(c, focus == Some(i), dash.now(), look, card_w);
        let x = (i % across) * card_w;
        for (j, l) in lines.into_iter().enumerate() {
            let y = top_y + row * CARD_HEIGHT + j;
            hits.push((y, x, x + card_w, DashHit::Card(c.id.clone())));
            put(buf, area, x, y, l, card_w);
        }
    }
    let col_h = decision_height(cards.len(), across, body_h);
    let col = decisions(dash, look, dec_w, col_h);
    let x = across * card_w;
    hits.extend(
        col.hits
            .into_iter()
            .map(|(y, x0, x1, hit)| (y + top_y, x0 + x, x1 + x, hit)),
    );
    for (j, l) in col.lines.into_iter().enumerate() {
        put(buf, area, x, top_y + j, l, dec_w);
    }
    hits
}

/// The cards below the entries that need a decision: one line each in the list, as
/// many cells across as fit in the grid, two lines each on the phone. `room` lines,
/// the focused card on screen.
fn card_rows(dash: &Dash, look: &Look, w: usize, room: usize, phone: bool) -> Drawn {
    let mut out = Drawn::default();
    let cards = &dash.model().cards;
    let focus = dash.focused().filter(|_| dash.side() == Side::Cards);
    let now = dash.now();
    let across = if !phone && dash.view() == DashView::Grid {
        grid_across(w)
    } else {
        1
    };
    let cell = w / across;
    // A row of cards is one line, two on the phone. The rows on screen keep the
    // focused one among them, and the cards left out are `+N more`, the column's
    // way: a card is never dropped without saying so.
    let rows: Vec<&[DashCard]> = cards.chunks(across).collect();
    let hs = vec![if phone { 2 } else { 1 }; rows.len()];
    let at = dash.focused().unwrap_or(0) / across;
    let (from, to) = window(&hs, at, room);
    for (r, row) in rows.iter().enumerate().take(to).skip(from) {
        if phone {
            let c = &row[0];
            for l in phone_row(c, focus == Some(r), now, look, w) {
                let y = out.lines.len();
                out.hits.push((y, 0, w, DashHit::Card(c.id.clone())));
                out.push(tinted(l, focus == Some(r), needs_you(c), look, w));
            }
            continue;
        }
        let mut line = Vec::new();
        let y = out.lines.len();
        for (j, c) in row.iter().enumerate() {
            let i = r * across + j;
            let x = j * cell;
            out.hits.push((y, x, x + cell, DashHit::Card(c.id.clone())));
            if across == 1 {
                let l = list_row(c, focus == Some(i), now, look, w);
                line.extend(tinted(l, focus == Some(i), needs_you(c), look, w));
            } else {
                let l = grid_cell(c, focus == Some(i), now, look, cell);
                line.extend(tinted(l, focus == Some(i), needs_you(c), look, cell));
            }
        }
        out.push(line);
    }
    let shown: usize = rows[from..to].iter().map(|r| r.len()).sum();
    let hidden = cards.len() - shown;
    if hidden > 0 && out.lines.len() < room {
        out.push(vec![Span::styled(
            format!("  +{hidden} more · jk scroll"),
            look.muted(),
        )]);
    }
    out
}

/// The body of the list, the grid and the phone, below the summary: the entries that
/// need a decision first (at most two thirds of `room` when there are cards), then
/// the cards. Tab moves the focus between those two sections, which share one frame,
/// so each says whether it has it: the list heads both with a [`section_heading`]
/// (`NEEDS A DECISION`, then `WORK ITEMS`), the phone styles its `NEEDS YOU` and
/// `ERRORS` headings the same way and heads the cards with `WORK ITEMS`. The headings
/// take the blank lines that stood there, so nothing moves; the focused section is
/// on `bg.focus` when that is set. The first line is the one under the summary.
fn stacked_body(dash: &Dash, look: &Look, w: usize, room: usize, phone: bool) -> Drawn {
    let mut out = Drawn::default();
    let m = dash.model();
    let on_decisions = dash.side() == Side::Decisions;
    let section = |on: bool| FocusStyle::of(&look.theme, on);
    let has_decisions = !m.decisions.is_empty();
    if has_decisions && !phone {
        out.push(section_heading(
            "NEEDS A DECISION",
            m.decisions.len(),
            on_decisions,
            look,
            w,
        ));
    } else {
        out.push(Vec::new());
    }
    let room = room.saturating_sub(1);
    if has_decisions {
        let budget = room * 2 / 3;
        let headings = phone.then_some(Some(on_decisions));
        // A column of air on the right of the entries, which end in their age.
        let mut entries = decision_lines(dash, look, w.saturating_sub(1), budget, headings, phone);
        let fr = section(on_decisions);
        if phone {
            on_fill(&mut entries.lines, &fr, w);
        } else {
            // The heading above is the section's too.
            on_fill(&mut out.lines, &fr, w);
            on_fill(&mut entries.lines, &fr, w);
        }
        out.extend(entries, 0);
        out.push(section_heading(
            "WORK ITEMS",
            m.cards.len(),
            !on_decisions,
            look,
            w,
        ));
    }
    let left = (room + 1).saturating_sub(out.lines.len());
    let mut cards = card_rows(dash, look, w, left, phone);
    let fr = section(!on_decisions);
    if has_decisions {
        let at = out.lines.len() - 1;
        on_fill(&mut out.lines[at..], &fr, w);
        on_fill(&mut cards.lines, &fr, w);
    }
    out.extend(cards, 0);
    out
}

/// The list and the grid in one frame (board SurfNarrow): the tabs, the summary,
/// the entries that need a decision, then the cards.
fn render_stacked(dash: &Dash, look: &Look, area: Rect, buf: &mut Buffer) -> Hits {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if h < 2 {
        return Vec::new();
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
    let mut body = Drawn::default();
    let mut tabs = vec![Span::raw(" ")];
    tabs.extend(tab_bar(dash, look, " "));
    body.hits.extend(tab_hits(dash, 1, 1, 0));
    body.push(tabs);
    let mut sum = vec![Span::raw(" ")];
    sum.extend(summary(dash, look, inner.saturating_sub(2)));
    body.push(sum);
    // Rows between the head and the footer, the frame's edges not counted.
    let room = h.saturating_sub(2 + body.lines.len() + 2);
    if let Some(empty) = no_cards(dash, look, inner, room.saturating_sub(1), false) {
        body.push(Vec::new());
        body.extend(empty, 0);
    } else {
        body.extend(stacked_body(dash, look, inner, room, false), 0);
    }
    let foot_y = h.saturating_sub(2);
    for y in 1..foot_y {
        let line = body.lines.get(y - 1).cloned().unwrap_or_default();
        put(buf, area, 0, y, side(line, edge, w), w);
    }
    put(
        buf,
        area,
        0,
        foot_y,
        side(footer(dash, look, inner), edge, w),
        w,
    );
    put(buf, area, 0, h - 1, bottom(edge, w), w);
    body.hits
        .into_iter()
        .filter(|(y, ..)| *y + 1 < foot_y)
        .map(|(y, x0, x1, hit)| (y + 1, x0 + 1, x1 + 1, hit))
        .collect()
}

/// `text` broken at spaces into lines of at most `width` columns (a word longer than
/// that gets a line of its own, and `fit` cuts it).
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(l) if l.chars().count() + 1 + word.chars().count() <= width => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

/// What `?` says: where a work item comes from, and where to read more. `w` is the
/// columns inside the frame: prose wraps to it, and the two ways in sit side by side
/// from 70 columns, one under the other below.
fn help_lines(look: &Look, w: usize) -> Vec<Spans> {
    let room = w.saturating_sub(4).max(10);
    let mut out = vec![
        Vec::new(),
        vec![Span::styled("   Where work items come from", bold())],
        Vec::new(),
    ];
    out.extend(
        wrap_words(
            "A work item is a ticket. The dashboard draws a card for each open ticket a source's `list` command prints, with or without a session.",
            room,
        )
        .into_iter()
        .map(|l| vec![Span::raw(format!("   {l}"))]),
    );
    out.push(Vec::new());
    let ways = [
        (
            "tickets.sources[].list",
            "a program that prints your open tickets",
        ),
        (
            "tde new --story SLUG",
            "start from a story: its worktrees and a session",
        ),
    ];
    let key_w = ways.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    for (k, what) in ways {
        if w >= 70 {
            out.push(vec![
                Span::raw("   "),
                Span::styled(format!("{k:<key_w$}"), look.accent()),
                Span::raw(format!("  {what}")),
            ]);
        } else {
            out.push(vec![Span::raw("   "), Span::styled(k, look.accent())]);
            out.extend(
                wrap_words(what, room.saturating_sub(2))
                    .into_iter()
                    .map(|l| vec![Span::raw(format!("     {l}"))]),
            );
        }
    }
    out.push(Vec::new());
    out.push(vec![
        Span::raw("   "),
        Span::styled("docs/config.md, \"The list command\"", look.muted()),
    ]);
    out
}

/// The help page `?` opens: the dashboard's frame with the page in the body. It
/// draws no hits, so a tap behind it does nothing.
fn render_help(look: &Look, area: Rect, buf: &mut Buffer) -> Hits {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if h < 2 {
        return Vec::new();
    }
    let edge = look.muted();
    let inner = w.saturating_sub(2);
    put(
        buf,
        area,
        0,
        0,
        top(
            vec![Span::styled("tde · dashboard · help", bold())],
            Vec::new(),
            edge,
            w,
        ),
        w,
    );
    let body = help_lines(look, inner);
    let foot_y = h.saturating_sub(2);
    for y in 1..foot_y {
        let line = body.get(y - 1).cloned().unwrap_or_default();
        put(buf, area, 0, y, side(fit(line, inner), edge, w), w);
    }
    let footer = vec![
        Span::raw(" "),
        crate::view::mode_badge(" NOR ", crate::view::ModeBadge::Normal, look),
        Span::raw("  "),
        Span::styled("esc", look.muted()),
        Span::raw(" close"),
    ];
    put(buf, area, 0, foot_y, side(footer, edge, w), w);
    put(buf, area, 0, h - 1, bottom(edge, w), w);
    Vec::new()
}

/// The phone's footer: tap first, the keys after.
fn phone_footer(dash: &Dash, look: &Look, w: usize) -> Spans {
    let mut left = vec![
        Span::raw(" "),
        crate::view::mode_badge(" NOR ", crate::view::ModeBadge::Normal, look),
    ];
    let mut hint = vec!["tap"];
    if dash
        .picked_entry()
        .is_some_and(|d| dash.armed_on(d).is_some())
    {
        hint.push("tap again to send");
    }
    if !dash.pending().is_empty() {
        hint = vec![];
        for (keys, _) in dash.continuations() {
            hint.push(if keys.last() == Some(&crate::keys::Key::Char('a')) {
                "a needs you"
            } else {
                "t tab"
            });
        }
        hint.dedup();
        hint.push("other cancels");
        left.push(Span::styled(
            format!("  {} … {}", format_keys(dash.pending()), hint.join(" · ")),
            look.accent(),
        ));
        return spread(left, Vec::new(), w);
    }
    hint.extend(["⏎ open", "gt gT tab"]);
    if !dash.model().decisions.is_empty() {
        hint.push("]a next");
    }
    left.push(Span::styled(
        format!("  {}", hint.join(" · ")),
        look.muted(),
    ));
    let right = dash
        .status()
        .map(|s| vec![Span::styled(printable(s), look.muted()), Span::raw(" ")])
        .unwrap_or_default();
    spread(left, right, w)
}

/// `--full`, the phone (boards SurfPhone, SurfPhoneMore): full screen in one frame,
/// the tabs as `[Overview] Review Dispatch ›  1/5`, the summary, what needs you
/// first with its choices as buttons to tap, then the cards as two-line rows.
fn render_phone(dash: &Dash, look: &Look, area: Rect, buf: &mut Buffer) -> Hits {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if h < 4 {
        return Vec::new();
    }
    let edge = look.muted();
    let inner = w.saturating_sub(2);
    put(
        buf,
        area,
        0,
        0,
        top(
            vec![Span::styled("tde", bold())],
            vec![Span::styled("dash", look.muted())],
            edge,
            w,
        ),
        w,
    );
    let mut body = Drawn::default();
    // The tabs from the one shown, as many as fit, then where it is of all of them.
    let at = DashTab::ALL
        .iter()
        .position(|t| *t == dash.tab())
        .unwrap_or(0);
    let count = format!("{}/{}", at + 1, DashTab::ALL.len());
    let mut tabs = vec![Span::raw(" ")];
    let mut x = 1;
    for (i, t) in DashTab::ALL.into_iter().enumerate().skip(at) {
        let label = if i == at {
            format!("[{}]", t.label())
        } else {
            t.label().to_owned()
        };
        if x + label.len() + 3 + count.len() + 2 > inner {
            tabs.push(Span::styled("›", look.muted()));
            break;
        }
        body.hits.push((0, x, x + label.len(), DashHit::Tab(t)));
        x += label.len() + 1;
        tabs.push(if i == at {
            Span::styled(label, look.active_tab())
        } else {
            Span::styled(label, look.muted())
        });
        tabs.push(Span::raw(" "));
    }
    body.push(spread(
        tabs,
        vec![Span::styled(format!("{count} "), look.muted())],
        inner,
    ));
    body.push(Vec::new());
    let mut sum = vec![Span::raw(" ")];
    sum.extend(summary(dash, look, inner.saturating_sub(2)));
    body.push(sum);
    let room = h.saturating_sub(2 + body.lines.len() + 2);
    if let Some(empty) = no_cards(dash, look, inner, room.saturating_sub(1), true) {
        body.push(Vec::new());
        body.extend(empty, 0);
    } else {
        body.extend(stacked_body(dash, look, inner, room, true), 0);
    }
    let foot_y = h.saturating_sub(2);
    for y in 1..foot_y {
        let line = body.lines.get(y - 1).cloned().unwrap_or_default();
        put(buf, area, 0, y, side(line, edge, w), w);
    }
    put(
        buf,
        area,
        0,
        foot_y,
        side(phone_footer(dash, look, inner), edge, w),
        w,
    );
    put(buf, area, 0, h - 1, bottom(edge, w), w);
    body.hits
        .into_iter()
        .filter(|(y, ..)| *y + 1 < foot_y)
        .map(|(y, x0, x1, hit)| (y + 1, x0 + 1, x1 + 1, hit))
        .collect()
}

#[cfg(test)]
mod warn_tests {
    use super::*;
    use tde_core::Theme;

    /// A quota getting close draws in `status.warn`, never the silent state's color.
    #[test]
    fn the_quota_warning_is_the_warn_token_not_silent() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let warn = tone(Tone::Warn, &look);
        assert_eq!(warn, look.warn());
        assert_ne!(warn, look.state(State::Silent));
        assert_eq!(tone(Tone::Bad, &look), look.state(State::Error));
        assert_eq!(tone(Tone::Muted, &look), look.muted());
        let theme = Theme {
            status_silent: tde_core::Color::Ansi(5),
            ..Theme::default()
        };
        let look = Look::new(theme, IconSet::Unicode);
        assert_eq!(
            tone(Tone::Warn, &look),
            Look::new(Theme::default(), IconSet::Unicode).warn()
        );
    }

    /// Progress is the accent, not `status.done`: a bar that fills while work is under
    /// way says how far, not that it is finished or well.
    #[test]
    fn a_progress_fill_is_the_accent_and_not_the_done_color() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let fills = meter(3, 5, 8, look.accent(), &look);
        assert_eq!(fills[0].style, look.accent());
        assert_ne!(fills[0].style, look.state(State::Done));
        assert_eq!(fills[1].style, look.muted(), "the rest stays muted");
    }

    /// The quota bar fills in the same tone on the dashboard and the status line:
    /// the accent, then the warning and the error at their thresholds.
    #[test]
    fn the_quota_bar_is_accent_then_warn_then_error() {
        use crate::status_bar::{Tone as Bar, quota_bar_tone};
        let look = Look::new(Theme::default(), IconSet::Unicode);
        assert_eq!(quota_bar_tone(10), Bar::Accent);
        assert_eq!(quota_bar_tone(74), Bar::Accent);
        assert_eq!(quota_bar_tone(75), Bar::Warn);
        assert_eq!(quota_bar_tone(90), Bar::Bad);
        assert_eq!(tone(quota_bar_tone(10), &look), look.accent());
        assert_eq!(tone(quota_bar_tone(80), &look), look.warn());
        assert_eq!(tone(quota_bar_tone(95), &look), look.state(State::Error));
    }
}
