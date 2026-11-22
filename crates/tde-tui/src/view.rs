//! Drawing the portal with ratatui, after the canvas boards.
//!
//! ```text
//! ╭─ tde · portal ───────────────── 4 hosts · 1 down · 2 need you ─╮
//! │  All 9   Sessions 5   Agents 5   Projects 3   Bookmarks 4       │   tabs, counts
//! ├━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┤   focus divider
//! │  / api                                                  6 of 9  │   search
//! │                                                                 │
//! │  ✗ 1 host unreachable · showing cache                           │   banners
//! │ ▌r ? ◆ api-refactor claude              blocked  host-b     2m  │   rows
//! ├─────────────────────────────────────────────────────────────────┤
//! │  INSERT   esc normal   C-u clear   C-c close                    │   mode line
//! ╰─────────────────────────────────────────────────────────────────╯
//! ```
//!
//! Surfaces never name a color: everything comes from [`Theme`] tokens, and every
//! state has its own glyph from [`IconSet`] so color is only the second cue
//! (decision 39).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color as TuiColor, Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::{Color, EntityKind, IconSet, State, Theme};
use unicode_width::UnicodeWidthStr;

use crate::entry::{Entry, HostStatus, RowKind};
use crate::mode::Mode;
use crate::portal::{InputMode, Portal, RowStyle};

/// A theme color as ratatui draws it. ANSI colors stay ANSI, so the terminal's
/// palette (Ghostty, Rex, wallust) decides the RGB.
pub fn tui_color(c: Color) -> TuiColor {
    match c {
        Color::Default => TuiColor::Reset,
        Color::Ansi(i) => match i & 0x0f {
            0 => TuiColor::Black,
            1 => TuiColor::Red,
            2 => TuiColor::Green,
            3 => TuiColor::Yellow,
            4 => TuiColor::Blue,
            5 => TuiColor::Magenta,
            6 => TuiColor::Cyan,
            7 => TuiColor::Gray,
            8 => TuiColor::DarkGray,
            9 => TuiColor::LightRed,
            10 => TuiColor::LightGreen,
            11 => TuiColor::LightYellow,
            12 => TuiColor::LightBlue,
            13 => TuiColor::LightMagenta,
            14 => TuiColor::LightCyan,
            _ => TuiColor::White,
        },
        Color::Rgb(rgb) => TuiColor::Rgb(rgb.0, rgb.1, rgb.2),
    }
}

/// The styles the portal draws with, resolved once from the theme.
#[derive(Debug, Clone)]
pub struct Look {
    theme: Theme,
    icons: IconSet,
}

impl Look {
    /// Draw with this theme and glyph set.
    pub const fn new(theme: Theme, icons: IconSet) -> Self {
        Self { theme, icons }
    }

    fn fg(c: Color) -> Style {
        Style::new().fg(tui_color(c))
    }

    fn muted(&self) -> Style {
        Self::fg(self.theme.text_muted)
    }

    fn accent(&self) -> Style {
        Self::fg(self.theme.accent)
    }

    fn state(&self, s: State) -> Style {
        Self::fg(self.theme.status(s))
    }

    fn selected(&self) -> Style {
        Style::new().bg(tui_color(self.theme.bg_selected))
    }
}

/// "now", "9m", "2h", "3d".
pub fn age(now: i64, at: i64) -> String {
    let s = (now - at).max(0);
    match s {
        s if s < 60 => "now".to_owned(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

fn pad(s: &str, n: usize) -> String {
    let w = s.width();
    if w >= n {
        s.to_owned()
    } else {
        format!("{s}{}", " ".repeat(n - w))
    }
}

fn pad_left(s: &str, n: usize) -> String {
    let w = s.width();
    if w >= n {
        s.to_owned()
    } else {
        format!("{}{s}", " ".repeat(n - w))
    }
}

/// Cut spans to `max` columns, ending in `…` when anything was cut.
fn fit(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if width(&spans) <= max {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let w = s.content.width();
        if used + w < max {
            used += w;
            out.push(s);
            continue;
        }
        let mut cut = String::new();
        for c in s.content.chars() {
            let cw = c.to_string().width();
            if used + cw + 1 > max {
                break;
            }
            used += cw;
            cut.push(c);
        }
        cut.push('…');
        out.push(Span::styled(cut, s.style));
        break;
    }
    out
}

/// `left`, a gap, then `right` flush with the end of `w` columns. `left` gives way.
fn spread(left: Vec<Span<'static>>, right: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let rw = width(&right);
    let mut out = fit(left, w.saturating_sub(rw + 1));
    let gap = w.saturating_sub(width(&out) + rw);
    out.push(Span::raw(" ".repeat(gap)));
    out.extend(right);
    out
}

fn join(parts: Vec<Vec<Span<'static>>>, sep: &Span<'static>) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(sep.clone());
        }
        out.extend(p);
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Draw the portal into `buf`. Returns where the search cursor goes in insert mode.
pub fn render(
    portal: &mut Portal,
    look: &Look,
    area: Rect,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 24 || h < 8 {
        buf.set_line(
            area.x,
            area.y,
            &Line::raw("tde: window too small"),
            area.width,
        );
        return None;
    }
    // A one-column margin inside the frame on both sides, as on the boards.
    let iw = w - 4;
    let border = Style::new();
    let put = |y: usize, spans: Vec<Span<'static>>, buf: &mut Buffer| {
        let y = area.y + u16::try_from(y).unwrap_or(u16::MAX);
        let mut line = vec![Span::styled("│ ", border)];
        let body = fit(spans, iw);
        let pad_n = iw.saturating_sub(width(&body));
        line.extend(body);
        line.push(Span::raw(" ".repeat(pad_n)));
        line.push(Span::styled(" │", border));
        buf.set_line(area.x, y, &Line::from(line), area.width);
    };
    let rule = |y: usize, l: &str, fill: &str, r: &str, style: Style, buf: &mut Buffer| {
        let y = area.y + u16::try_from(y).unwrap_or(u16::MAX);
        let line = Line::from(vec![
            Span::styled(l.to_owned(), border),
            Span::styled(fill.repeat(w - 2), style),
            Span::styled(r.to_owned(), border),
        ]);
        buf.set_line(area.x, y, &line, area.width);
    };

    // Header.
    let top = header(portal, look, w);
    buf.set_line(area.x, area.y, &Line::from(top), area.width);
    put(1, tabs(portal, look, iw), buf);
    rule(2, "├", "━", "┤", Look::fg(look.theme.border_focus), buf);

    // Search line.
    let total = portal.entries().count(portal.mode());
    let mut left = vec![
        Span::raw(" "),
        Span::styled("/ ", look.accent().add_modifier(Modifier::BOLD)),
    ];
    // Frame, margin, " / ", then the query.
    let cursor_x = area.x + 5 + u16::try_from(portal.query().width()).unwrap_or(0);
    if portal.query().is_empty() {
        left.push(Span::styled("type to search…", look.muted()));
    } else {
        left.push(Span::raw(portal.query().to_owned()));
    }
    let right = vec![Span::styled(
        format!("{} of {total} ", portal.shown()),
        look.muted(),
    )];
    put(3, spread(left, right, iw), buf);
    put(4, Vec::new(), buf);

    // Body.
    let body_top = 5;
    let body_end = h - 3;
    let lines = body(portal, look, iw);
    for y in body_top..body_end {
        let spans = lines.get(y - body_top).cloned().unwrap_or_default();
        put(y, spans, buf);
    }

    rule(h - 3, "├", "─", "┤", border, buf);
    put(h - 2, mode_line(portal, look), buf);
    rule(h - 1, "╰", "─", "╯", border, buf);
    (portal.input() == InputMode::Insert).then_some((cursor_x, area.y + 3))
}

fn header(portal: &Portal, look: &Look, w: usize) -> Vec<Span<'static>> {
    let e = portal.entries();
    let down = e.hosts_with(HostStatus::Down).count();
    let loading = e.hosts_with(HostStatus::Loading).count();
    let need = portal.need_you();
    let sep = Span::styled(" · ", look.muted());
    let mut alerts = Vec::new();
    if down > 0 {
        alerts.push(vec![Span::styled(
            format!("{down} down"),
            look.state(State::Error),
        )]);
    }
    if loading > 0 {
        alerts.push(vec![Span::styled(
            format!("{loading} loading"),
            look.state(State::Working),
        )]);
    }
    if need > 0 {
        alerts.push(vec![Span::styled(
            format!("{need} need you"),
            look.state(State::Blocked).add_modifier(Modifier::BOLD),
        )]);
    }
    let hosts = vec![Span::raw(plural(e.hosts.len(), "host", "hosts"))];
    let build = |long: bool| {
        let mut left = vec![
            Span::raw("╭─ "),
            Span::styled("tde", look.accent().add_modifier(Modifier::BOLD)),
        ];
        if long {
            left.push(Span::styled(" · portal", look.muted()));
        }
        left.push(Span::raw(" "));
        let mut parts = Vec::new();
        if long || alerts.is_empty() {
            parts.push(hosts.clone());
        }
        parts.extend(alerts.iter().cloned());
        let mut right = vec![Span::raw(" ")];
        right.extend(join(parts, &sep));
        right.push(Span::raw(" ─╮"));
        (left, right)
    };
    let (mut left, mut right) = build(true);
    if width(&left) + width(&right) + 1 > w {
        (left, right) = build(false);
    }
    let fill = w.saturating_sub(width(&left) + width(&right));
    left.push(Span::raw("─".repeat(fill)));
    left.extend(right);
    fit(left, w)
}

fn tabs(portal: &Portal, look: &Look, iw: usize) -> Vec<Span<'static>> {
    let e = portal.entries();
    let build = |words: bool| {
        let mut out = Vec::new();
        for (i, m) in Mode::ALL.into_iter().enumerate() {
            if i > 0 {
                out.push(Span::raw("  "));
            }
            let label = match (words, m.icon_kind()) {
                (false, Some(k)) => look.icons.kind(k).to_owned(),
                _ => m.label().to_owned(),
            };
            let n = e.count(m).to_string();
            if m == portal.mode() {
                let s = look.selected().add_modifier(Modifier::BOLD);
                out.push(Span::styled(format!(" {label} {n} "), s));
            } else {
                out.push(Span::styled(format!(" {label} "), look.muted()));
                out.push(Span::raw(format!("{n} ")));
            }
        }
        out
    };
    let words = build(true);
    if width(&words) <= iw {
        words
    } else {
        build(false)
    }
}

fn mode_line(portal: &Portal, look: &Look) -> Vec<Span<'static>> {
    // Hints follow the mode (decision 39): in insert, `]` and `/` are typed.
    let (name, color, hints): (&str, Color, &[(&str, &str)]) = match portal.input() {
        InputMode::Insert => (
            " INSERT ",
            look.theme.status_done,
            &[("esc", "normal"), ("C-u", "clear"), ("C-c", "close")],
        ),
        InputMode::Normal => (
            " NORMAL ",
            look.theme.border_focus,
            &[("/", "search"), ("] [", "mode"), ("q", "close")],
        ),
    };
    let mut out = vec![
        Span::styled(
            name,
            Look::fg(color).add_modifier(Modifier::REVERSED | Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    for (k, what) in hints {
        out.push(Span::raw("  "));
        out.push(Span::styled((*k).to_owned(), look.muted()));
        out.push(Span::raw(format!(" {what}")));
    }
    out
}

/// The body lines: first-run block, hosts-down banner, then the rows or the empty
/// state.
fn body(portal: &mut Portal, look: &Look, iw: usize) -> Vec<Vec<Span<'static>>> {
    let mut out = getting_started(portal, look);
    let down: Vec<String> = portal
        .entries()
        .hosts_with(HostStatus::Down)
        .map(|h| h.id.to_string())
        .collect();
    if !down.is_empty() {
        out.push(vec![
            Span::raw("  "),
            Span::styled(
                format!(
                    "{} {} unreachable · showing cache",
                    look.icons.state(State::Error),
                    plural(down.len(), "host", "hosts")
                ),
                look.state(State::Error),
            ),
        ]);
        out.push(Vec::new());
    }
    let loading: Vec<String> = portal
        .entries()
        .hosts_with(HostStatus::Loading)
        .map(|h| h.id.to_string())
        .collect();

    if portal.shown() == 0 {
        out.extend(empty_state(portal, look, &loading));
        return out;
    }

    let style = portal.row_style();
    let rows: Vec<Entry> = portal.visible().cloned().collect();
    for (i, e) in rows.iter().enumerate() {
        let matches = portal.name_matches(&e.name, &e.haystack());
        let sel = i == 0;
        let lines = match style {
            RowStyle::Slim => vec![slim(e, &matches, sel, portal.now(), look, iw)],
            RowStyle::Rich => rich(e, &matches, sel, portal.now(), look, iw),
        };
        let n = lines.len();
        for l in lines {
            out.push(if sel { select(l, look, iw) } else { l });
        }
        if style == RowStyle::Rich && n > 0 {
            out.push(Vec::new());
        }
    }
    if !loading.is_empty() {
        if style == RowStyle::Slim {
            out.push(Vec::new());
        }
        for h in loading {
            out.push(vec![
                Span::raw("   "),
                Span::styled(look.icons.state(State::Working), look.state(State::Working)),
                Span::styled(format!(" {h}: loading…"), look.muted()),
            ]);
        }
    }
    out
}

/// Fill a row with the selected background, to the full width.
fn select(mut l: Vec<Span<'static>>, look: &Look, iw: usize) -> Vec<Span<'static>> {
    let pad_n = iw.saturating_sub(width(&l));
    l.push(Span::raw(" ".repeat(pad_n)));
    l.into_iter()
        .map(|s| {
            let style = s.style.patch(look.selected());
            Span::styled(s.content, style)
        })
        .collect()
}

fn bar(sel: bool, look: &Look) -> Span<'static> {
    if sel {
        Span::styled("▌", look.accent())
    } else {
        Span::raw(" ")
    }
}

/// The left part both row styles share: selection bar, mark, state, kind, name.
fn lead(e: &Entry, matches: &[usize], sel: bool, look: &Look) -> Vec<Span<'static>> {
    let dim = e.cached();
    let mut out = vec![bar(sel, look)];
    out.push(match e.mark {
        Some(k) => Span::styled(k.to_string(), look.accent().add_modifier(Modifier::BOLD)),
        None => Span::raw(" "),
    });
    out.push(Span::raw(" "));
    out.push(match e.shown_state() {
        Some(s) => Span::styled(look.icons.state(s), look.state(s)),
        None => Span::raw(" "),
    });
    out.push(Span::raw(" "));
    let kind_style = if dim { look.muted() } else { Style::new() };
    out.push(Span::styled(look.icons.kind(e.kind), kind_style));
    out.push(Span::raw(" "));
    let name_style = if dim { look.muted() } else { Style::new() };
    let hit = look.accent().add_modifier(Modifier::BOLD);
    for (i, c) in e.name.chars().enumerate() {
        let s = if matches.contains(&i) {
            hit
        } else {
            name_style
        };
        out.push(Span::styled(c.to_string(), s));
    }
    out
}

fn word_style(e: &Entry, look: &Look) -> Style {
    match (e.row, e.shown_state()) {
        (_, Some(State::Quiet)) | (RowKind::Conversation, _) => look.muted(),
        (_, Some(s)) => look.state(s),
        _ => look.muted(),
    }
}

fn agents_badge(e: &Entry) -> Option<String> {
    (e.more_agents > 0).then(|| format!("+{}", e.more_agents))
}

/// One line: state, kind, name (and agent), then state word, host and age.
fn slim(
    e: &Entry,
    matches: &[usize],
    sel: bool,
    now: i64,
    look: &Look,
    iw: usize,
) -> Vec<Span<'static>> {
    let mut left = lead(e, matches, sel, look);
    if let (RowKind::Session | RowKind::Agent, Some(p)) = (e.row, &e.program) {
        left.push(Span::styled(format!(" {p}"), look.muted()));
    }
    if let Some(b) = agents_badge(e) {
        left.push(Span::styled(format!(" {b}"), look.muted()));
    }
    let age_s = e.changed_at.map(|t| age(now, t)).unwrap_or_default();
    // The host label is always drawn, local or not: results keep it (review finding 8).
    let right = vec![
        Span::styled(pad(e.word().unwrap_or(""), 9), word_style(e, look)),
        Span::styled(pad(e.host.as_str(), 9), look.muted()),
        Span::styled(
            pad_left(&age_s, 4),
            if e.cached() {
                look.muted()
            } else {
                Style::new()
            },
        ),
        Span::raw(" "),
    ];
    spread(left, right, iw)
}

/// Two lines: the name and age, then "agent · host · state" (decision 34). A blocked
/// agent adds what it is blocked on.
fn rich(
    e: &Entry,
    matches: &[usize],
    sel: bool,
    now: i64,
    look: &Look,
    iw: usize,
) -> Vec<Vec<Span<'static>>> {
    let left = lead(e, matches, sel, look);
    let bar = || bar(sel, look);
    let age_s = e.changed_at.map(|t| age(now, t)).unwrap_or_default();
    let first = spread(
        left,
        vec![Span::raw(pad_left(&age_s, 4)), Span::raw(" ")],
        iw,
    );

    let what = match e.row {
        RowKind::Session | RowKind::Agent | RowKind::Conversation => e
            .program
            .clone()
            .unwrap_or_else(|| EntityKind::Session.name().to_owned()),
        RowKind::Project => EntityKind::Project.name().to_owned(),
        RowKind::Bookmark => EntityKind::Bookmark.name().to_owned(),
    };
    let what = match agents_badge(e) {
        Some(b) => format!("{what} {b}"),
        None => what,
    };
    let mut parts = vec![
        vec![Span::styled(what, look.muted())],
        vec![Span::styled(e.host.to_string(), look.muted())],
    ];
    if let Some(word) = e.word() {
        parts.push(vec![Span::styled(word.to_owned(), word_style(e, look))]);
    }
    let mut second = vec![bar(), Span::raw("      ")];
    second.extend(join(parts, &Span::styled(" · ", look.muted())));
    let mut out = vec![first, fit(second, iw)];
    if let (Some(State::Blocked), Some(msg)) = (e.shown_state(), &e.message) {
        out.push(fit(
            vec![
                bar(),
                Span::raw("      "),
                Span::styled(look.icons.state(State::Blocked), look.state(State::Blocked)),
                Span::raw(format!(" {msg}")),
            ],
            iw,
        ));
    }
    out
}

/// The first-run block (decision 40): what is missing, with what fixes it. Each line
/// hides once its item exists, and the block with the last of them.
fn getting_started(portal: &Portal, look: &Look) -> Vec<Vec<Span<'static>>> {
    let e = portal.entries();
    let mut items: Vec<(EntityKind, &str)> = Vec::new();
    if !e.has_bookmarks {
        items.push((
            EntityKind::Bookmark,
            "No bookmarks yet. Select a row and press b, or m and a letter.",
        ));
    }
    if e.hosts.len() <= 1 {
        items.push((
            EntityKind::Host,
            "Only this machine is known. Add hosts: tde host import ssh",
        ));
    }
    if !e.has_roots {
        items.push((EntityKind::Root, "No roots set. Set roots in config."));
    }
    if !e.has_agent_status {
        items.push((
            EntityKind::Agent,
            "No agent hooks. Status needs them: tde setup claude",
        ));
    }
    if items.is_empty() {
        return Vec::new();
    }
    let mut out = vec![vec![
        Span::raw("  "),
        Span::styled("GETTING STARTED", Style::new().add_modifier(Modifier::BOLD)),
    ]];
    for (k, text) in items {
        out.push(vec![
            Span::raw("   "),
            Span::styled(look.icons.kind(k), look.accent()),
            Span::raw(format!(" {text}")),
        ]);
    }
    out.push(Vec::new());
    out
}

/// No rows (decision 40): say what found nothing, and offer the next step.
fn empty_state(portal: &Portal, look: &Look, loading: &[String]) -> Vec<Vec<Span<'static>>> {
    let mode = portal.mode();
    let q = portal.query().trim();
    let indent = || Span::raw("        ");
    let headline = match (q.is_empty(), mode) {
        (false, Mode::All) => format!("Nothing matches \"{q}\""),
        (false, m) => format!("No {} matches \"{q}\"", m.noun()),
        (true, Mode::All) => "Nothing here yet".to_owned(),
        (true, m) => format!("No {}s yet", m.noun()),
    };
    let mut out = vec![
        Vec::new(),
        vec![
            indent(),
            Span::styled(headline, Style::new().add_modifier(Modifier::BOLD)),
        ],
        Vec::new(),
    ];
    // In insert, `]` and `[` are typed, so the hint starts with `esc`.
    // With nothing anywhere, the first-run block is the next step.
    if portal.entries().rows.is_empty() {
        return out;
    }
    let esc = if portal.input() == InputMode::Insert {
        "esc "
    } else {
        ""
    };
    let hint = |keys: String, text: String| {
        vec![
            indent(),
            Span::styled(keys, look.accent()),
            Span::raw(format!(" {text}")),
        ]
    };
    if mode != Mode::All {
        let n = portal.entries().count(Mode::All);
        out.push(hint(
            format!("{esc}{}", mode.keys_to(Mode::All)),
            format!("search All instead ({})", plural(n, "item", "items")),
        ));
    }
    if !q.is_empty() {
        out.push(hint("C-u".to_owned(), "clear the query".to_owned()));
    }
    if mode != Mode::Projects {
        out.push(hint(
            format!("{esc}{}", mode.keys_to(Mode::Projects)),
            "search Projects, to start a new session".to_owned(),
        ));
    }
    if !loading.is_empty() {
        out.push(Vec::new());
        let verb = if loading.len() == 1 { "is" } else { "are" };
        out.push(vec![
            indent(),
            Span::styled(look.icons.state(State::Working), look.state(State::Working)),
            Span::styled(
                format!(
                    " {} {verb} still loading. More may appear.",
                    loading.join(" and ")
                ),
                look.muted(),
            ),
        ]);
    }
    out
}

#[cfg(test)]
mod tests;
