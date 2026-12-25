//! Drawing History (story tde-history-view), after the history design's mockup:
//!
//! ```text
//!  week 47 · 16–22 Nov · group: day · sort: recent    agent:cl,op  proj:tde  X clear
//!   Mo  Tu  We  Th  Fr  Sa  Su
//!   ▂   ▅   ▇  [█]  ▃   ·   ▁     Thu 19 Nov · 31   0 all days
//! ─ Today · 3 ─────────────────────────────── │ claude · opus · tde
//! ▌    cl  tde      worktree store review  14:02   38 │ started 13:10 · last 14:02
//!      he  —        grocery list           12:40    6 │ via telegram · Phone
//! ```
//!
//! Only the rows in the window are drawn, so a long history costs what fits on the
//! screen. Every color is a theme token.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use tde_core::State;
use tde_core::daterange::Date;
use tde_core::history::{Grouping, Sort};

use crate::entry::Entry;
use crate::portal::{Hit, Portal};
use crate::view::{
    Line_, Look, Panel, Sel, bar, fit, gap, pad, pad_left, plural, select, spread, width,
};

type Spans = Vec<Span<'static>>;

/// Click targets relative to the body's top left: `(x, y, width, hit)`.
type Hits = Vec<(usize, usize, usize, Hit)>;

/// The line under the search: week, grouping, sort, then the filter chips.
pub(crate) fn status(portal: &Portal, look: &Look, iw: usize) -> Spans {
    let h = portal.history();
    let sep = || Span::styled(" · ", look.faint());
    // The left part, widest first: with the week's dates, without them, the bare
    // values, the week alone.
    let forms = [
        vec![
            Span::raw(" "),
            Span::styled(format!("week {}", h.week_number()), look.accent()),
            sep(),
            Span::raw(week_span(h.week())),
            sep(),
            Span::styled("group: ", look.muted()),
            Span::raw(h.group().label()),
            sep(),
            Span::styled("sort: ", look.muted()),
            Span::raw(h.sort().label()),
        ],
        vec![
            Span::raw(" "),
            Span::styled(format!("week {}", h.week_number()), look.accent()),
            sep(),
            Span::styled("group: ", look.muted()),
            Span::raw(h.group().label()),
            sep(),
            Span::styled("sort: ", look.muted()),
            Span::raw(h.sort().label()),
        ],
        vec![
            Span::raw(" "),
            Span::styled(format!("wk {}", h.week_number()), look.accent()),
            sep(),
            Span::raw(h.group().label()),
            sep(),
            Span::raw(h.sort().label()),
        ],
        vec![
            Span::raw(" "),
            Span::styled(format!("wk {}", h.week_number()), look.accent()),
        ],
    ];
    // The filters as chips; a selected day is one too, so `X clear` always has
    // something beside it.
    let mut chips: Vec<String> = h.chips().into_iter().map(|c| c.text).collect();
    if let Some(d) = h.day() {
        chips.push(format!("day:{}", d.label()));
    }
    let chip = |t: &str| {
        Span::styled(
            format!(" {t} "),
            look.selected().add_modifier(Modifier::BOLD),
        )
    };
    let clear = || {
        vec![
            Span::styled("X", look.accent()),
            Span::styled(" clear ", look.muted()),
        ]
    };
    // What may stand on the right, most first: every chip; the last ones after
    // `… `; one `N filters` chip. Chips win over the labels on the left: each is
    // tried with every left form, widest first, before giving up a chip.
    let mut rights: Vec<Spans> = Vec::new();
    if chips.is_empty() {
        rights.push(Vec::new());
    } else {
        for k in (1..=chips.len()).rev() {
            let mut r = Vec::new();
            if k < chips.len() {
                r.push(Span::styled("… ", look.muted()));
            }
            for c in &chips[chips.len() - k..] {
                r.push(chip(c));
                r.push(Span::raw(" "));
            }
            r.extend(clear());
            rights.push(r);
        }
        let mut r = vec![
            chip(&plural(chips.len(), "filter", "filters")),
            Span::raw(" "),
        ];
        r.extend(clear());
        rights.push(r);
    }
    for right in &rights {
        if let Some(left) = forms.iter().find(|l| width(l) + width(right) < iw) {
            return spread(left.clone(), right.clone(), iw);
        }
    }
    let narrowest = forms.last().cloned().unwrap_or_default();
    spread(narrowest, rights.last().cloned().unwrap_or_default(), iw)
}

/// `11–17 Jan`, or `29 Dec – 4 Jan` across months.
fn week_span(start: Date) -> String {
    let end = start.add_days(6);
    let month = |d: Date| tde_core::daterange::month_short(d.month());
    if start.month() == end.month() {
        format!("{}–{} {}", start.day(), end.day(), month(end))
    } else {
        format!(
            "{} {} – {} {}",
            start.day(),
            month(start),
            end.day(),
            month(end)
        )
    }
}

/// The week strip: day names, then a bar per day with the selection bracketed.
fn strip(portal: &Portal, look: &Look, iw: usize) -> (Vec<Spans>, Vec<(usize, usize, Hit)>) {
    let h = portal.history();
    let days = h.strip();
    let mut names = vec![Span::raw(" ")];
    let mut bars = vec![Span::raw(" ")];
    let mut hits = Vec::new();
    for d in &days {
        let x = width(&bars);
        let name_style = if d.today {
            look.accent()
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            look.muted()
        };
        // Four columns a day: ` Mo ` over ` ▅  `, the selection as `[▅] `.
        names.push(Span::raw(" "));
        names.push(Span::styled(d.date.weekday().two().to_owned(), name_style));
        names.push(Span::raw(" "));
        let bar_style = if d.count == 0 {
            look.muted()
        } else {
            look.accent()
        };
        let edge = look.accent().add_modifier(Modifier::BOLD);
        let (open, close) = if d.selected { ("[", "]") } else { (" ", " ") };
        bars.push(Span::styled(open, edge));
        bars.push(Span::styled(d.bar.to_string(), bar_style));
        bars.push(Span::styled(close, edge));
        bars.push(Span::raw(" "));
        hits.push((x, 4, Hit::Day(d.date)));
    }
    let map = portal.keymap();
    let clear = map.hint(crate::keys::Context::History, crate::keys::Action::ClearDay);
    let mut what = match h.day() {
        Some(day) => {
            let n = days.iter().find(|d| d.date == day).map_or(0, |d| d.count);
            vec![
                Span::styled(
                    format!("{} ", day.label()),
                    look.accent().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("· {n}"), look.muted()),
            ]
        }
        None => {
            let n: usize = days.iter().map(|d| d.count).sum();
            vec![Span::styled(format!("{n} this week"), look.muted())]
        }
    };
    // The key back to every day, as a hint in the keymap's own spelling.
    if let (Some(_), Some(k)) = (h.day(), clear) {
        what.push(Span::raw("   "));
        what.push(Span::styled(k, look.muted()));
        what.push(Span::raw(" all days"));
    }
    let mut bars_line = bars;
    bars_line.push(Span::raw("  "));
    bars_line.extend(what);
    let bars_line = fit(bars_line, iw);
    (vec![names, bars_line], hits)
}

/// One flat line of the list: a group header or a row (its list index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Header(usize),
    Row(usize),
}

/// The strip and the grouped list, from the window's top line. Scrolls to keep the
/// cursor in the `avail` lines; draws only those.
pub(crate) fn body(
    portal: &mut Portal,
    look: &Look,
    iw: usize,
    avail: usize,
) -> (Vec<Line_>, Hits) {
    let (strip_lines, strip_hits) = strip(portal, look, iw);
    let mut out: Vec<Line_> = strip_lines.into_iter().map(|l| (l, None)).collect();
    let hits = strip_hits
        .into_iter()
        .map(|(x, w, hit)| (x, 1, w, hit))
        .collect();
    out.push((Vec::new(), None));
    if portal.shown() == 0 {
        out.extend(empty(portal, look).into_iter().map(|l| (l, None)));
        return (out, hits);
    }
    let groups = portal.history().groups();
    let mut items = Vec::with_capacity(portal.shown() + groups.len());
    for (g, group) in groups.iter().enumerate() {
        items.push(Item::Header(g));
        items.extend((group.first..group.first + group.count).map(Item::Row));
    }
    let cursor = portal.cursor();
    let at = items
        .iter()
        .position(|i| *i == Item::Row(cursor))
        .unwrap_or(0);
    let room = avail.saturating_sub(out.len()).max(1);
    let mut top = portal.history_top.min(at.saturating_sub(1));
    if at >= top + room {
        top = at + 1 - room;
    }
    // Keep the cursor's group header in sight when it fits.
    if top == at && at > 0 && room > 1 {
        top -= 1;
    }
    portal.history_top = top;
    let portal: &Portal = portal;
    for item in items.iter().skip(top).take(room) {
        match *item {
            Item::Header(g) => {
                out.push((header(&groups[g].label, groups[g].count, look, iw), None))
            }
            Item::Row(i) => {
                let sel = Sel {
                    cursor: i == cursor,
                    chosen: portal.is_selected(i),
                };
                let Some(e) = portal.row_at(i) else {
                    continue;
                };
                let mut l = row(portal, e, sel, look, iw);
                if sel.cursor {
                    l = select(l, look, iw);
                }
                out.push((l, Some(Hit::Row(i))));
            }
        }
    }
    (out, hits)
}

/// `─ Today 3 ─────`.
fn header(label: &str, count: usize, look: &Look, iw: usize) -> Spans {
    let mut l = vec![
        Span::styled("─ ", look.faint()),
        Span::styled(label.to_owned(), Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {count} "), look.muted()),
    ];
    let fill = iw.saturating_sub(width(&l));
    l.push(Span::styled("─".repeat(fill), look.faint()));
    l
}

/// From this list width the agent's name is spelled out (`claude`) in a row, to
/// [`SPELLED_WIDE`] cells, the longest of the four known (`opencode`); below it the
/// two-letter slot keeps the room for the title. At this width, with the project
/// column, the time and the count, the title still has about 25 cells.
const SPELLED_MIN_WIDTH: usize = 64;
const SPELLED_WIDE: usize = 8;

/// One conversation: mark, agent, project, name, then the time and message count.
fn row(portal: &Portal, e: &Entry, sel: Sel, look: &Look, iw: usize) -> Spans {
    let h = portal.history();
    let meta = portal.conversation(e);
    let mut left = vec![bar(sel, look)];
    // One column: a hidden row's marker (only the hidden view lists them), else the
    // pin, else the bookmark's letter. A letter the column has no room for follows
    // the name instead, so a pinned bookmark shows both.
    let marks = h.marks().get(e.id.as_str());
    let hidden = marks.is_some_and(|m| m.hidden);
    let pinned = marks.is_some_and(|m| m.pinned);
    let late_letter = e.mark.filter(|_| hidden || pinned);
    left.push(if hidden {
        Span::styled(look.icons.hidden().to_owned(), look.muted())
    } else if pinned {
        Span::styled(look.icons.pin().to_owned(), look.accent())
    } else if let Some(k) = e.mark {
        Span::styled(k.to_string(), look.mark())
    } else {
        Span::raw(" ")
    });
    left.push(gap(sel, look));
    left.push(match e.shown_state() {
        Some(s) => Span::styled(look.icons.state(s), look.state(s)),
        None => Span::raw(" "),
    });
    left.push(Span::raw(" "));
    left.extend(
        e.program
            .as_deref()
            .map(|p| {
                look.agent_spelled(
                    p,
                    if iw >= SPELLED_MIN_WIDTH {
                        SPELLED_WIDE
                    } else {
                        0
                    },
                )
            })
            .unwrap_or_default(),
    );
    left.push(Span::raw("  "));
    if h.group() != Grouping::Project && iw >= 60 {
        let project = meta
            .and_then(|m| m.project.as_deref())
            .filter(|p| !tde_core::history::is_no_project(Some(p)))
            .unwrap_or("—");
        let p: String = project.chars().take(10).collect();
        left.push(Span::styled(pad(&p, 11), look.muted()));
    }
    let name_style = if sel.chosen {
        Style::new().add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    left.push(Span::styled(e.name.clone(), name_style));
    // Tags follow the name in the accent colour, so they read apart from the title;
    // a long row gives them up first.
    if let Some(m) = marks {
        for t in &m.tags {
            left.push(Span::styled(format!(" #{t}"), look.accent()));
        }
    }
    if let Some(k) = late_letter {
        left.push(Span::styled(format!(" '{k}"), look.mark()));
    }
    // The time the row is grouped and sorted by: its start under sort by start.
    let at = if h.sort() == Sort::Started {
        meta.and_then(|m| m.started_at).or(e.changed_at)
    } else {
        e.changed_at
    };
    let when = at.map_or_else(|| "—".to_owned(), |t| h.when(t));
    let msgs = meta
        .and_then(|m| m.messages)
        .map_or_else(|| "—".to_owned(), |n| n.to_string());
    let when_w = if h.group() == Grouping::Day { 5 } else { 10 };
    let right = vec![
        Span::styled(pad_left(&when, when_w), look.muted()),
        Span::raw(pad_left(&msgs, 5)),
        Span::raw(" "),
    ];
    spread(fit(left, iw.saturating_sub(when_w + 7)), right, iw)
}

fn empty(portal: &Portal, look: &Look) -> Vec<Spans> {
    let h = portal.history();
    // History still being read, or failed: say so, not that there is none.
    let history = crate::portal_feed::Source::History;
    if let Some(p) = portal.parts().iter().find(|p| p.source == history) {
        let mut line = vec![Span::raw("  ")];
        match &p.status {
            crate::section::Load::Loading { .. } if p.stalled => {
                line.push(Span::styled(
                    look.icons.state(tde_core::State::Silent),
                    look.warn(),
                ));
                line.push(Span::styled(
                    format!(" {} has not answered yet; still waiting", history.what()),
                    look.muted(),
                ));
                return vec![line];
            }
            crate::section::Load::Loading { since } => {
                line.extend(crate::section::loading_spans(
                    look,
                    history.what(),
                    since.elapsed(),
                ));
                return vec![line];
            }
            crate::section::Load::Failed(why) => {
                line.extend(crate::section::failed_spans(look, history.what(), why));
                return vec![line];
            }
            crate::section::Load::Ready(()) | crate::section::Load::Stale((), _) => {}
        }
    }
    if portal.count(crate::mode::Mode::History) == 0 {
        return vec![
            vec![Span::styled("  No saved conversations yet.", look.muted())],
            vec![Span::styled(
                "  Conversations of claude, pi, opencode and Hermes show here.",
                look.muted(),
            )],
        ];
    }
    let mut out = vec![vec![Span::styled(
        "  No conversation matches.",
        look.muted(),
    )]];
    if !h.chips().is_empty() || h.day().is_some() || !portal.query().is_empty() {
        out.push(vec![
            Span::raw("  "),
            Span::styled("X", look.accent()),
            Span::styled(" clears the filters and the day", look.muted()),
        ]);
    }
    out
}

/// Split `text` into lines of at most `w` columns, on spaces where it can.
fn wrap(text: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let word_w = unicode_width::UnicodeWidthStr::width(word);
        let line_w = unicode_width::UnicodeWidthStr::width(line.as_str());
        if !line.is_empty() && line_w + 1 + word_w > w {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The preview beside the list: who, model and project; when it started and how
/// long it is; where it came from; tags; then the last messages.
pub(crate) fn preview(portal: &Portal, look: &Look, w: usize, rows: usize) -> Panel {
    let mut p = Panel::default();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let Some(e) = portal.row_at(portal.cursor()) else {
        p.lines.push(vec![Span::styled("PREVIEW", bold)]);
        return p;
    };
    let h = portal.history();
    let meta = portal.conversation(e).cloned().unwrap_or_default();
    let sep = || Span::styled(" · ", look.faint());
    let mut who = vec![Span::styled(e.program.clone().unwrap_or_default(), bold)];
    if let Some(m) = &meta.model {
        who.push(sep());
        who.push(Span::raw(m.clone()));
    }
    let project = meta
        .project
        .clone()
        .filter(|p| !tde_core::history::is_no_project(Some(p)))
        .unwrap_or_else(|| tde_core::history::NO_PROJECT.to_owned());
    who.push(sep());
    who.push(Span::styled(project, look.accent()));
    p.lines.push(who);
    // Both times, labelled: a row shows one of them without a label.
    let stamp = |t: i64| {
        let at = h.local(t);
        if at.date == h.today() {
            at.clock()
        } else {
            format!("{} {}", at.date.label(), at.clock())
        }
    };
    let mut when = Vec::new();
    for (label, t) in [("started ", meta.started_at), ("last ", e.changed_at)] {
        if let Some(t) = t {
            if !when.is_empty() {
                when.push(sep());
            }
            when.push(Span::styled(label, look.muted()));
            when.push(Span::raw(stamp(t)));
        }
    }
    if let Some(n) = meta.messages {
        if !when.is_empty() {
            when.push(sep());
        }
        when.push(Span::raw(plural(
            usize::try_from(n).unwrap_or(0),
            "msg",
            "msgs",
        )));
    }
    if !when.is_empty() {
        p.lines.push(when);
    }
    let origin =
        tde_core::history::origin(e.program.as_deref().unwrap_or(""), meta.channel.as_deref());
    let mut via = vec![Span::styled("via ", look.muted()), Span::raw(origin)];
    // `telegram · Phone`: the chat after the origin, not the channel again.
    if let Some((_, chat)) = meta.channel.as_deref().and_then(|c| c.split_once('·')) {
        via.push(sep());
        via.push(Span::raw(chat.trim().to_owned()));
    }
    if e.state.is_some() {
        via.push(sep());
        via.push(Span::styled("running", look.state(State::Working)));
    }
    p.lines.push(via);
    // What the user did to it in tde: pinned, hidden, tags.
    if let Some(m) = h.marks().get(e.id.as_str()) {
        let mut kept = Vec::new();
        if m.pinned {
            kept.push(Span::raw("pinned"));
        }
        if m.hidden {
            if !kept.is_empty() {
                kept.push(sep());
            }
            kept.push(Span::styled("hidden", look.muted()));
        }
        if !kept.is_empty() {
            p.lines.push(kept);
        }
        if !m.tags.is_empty() {
            let mut tags = vec![Span::styled("tags ", look.muted())];
            for (i, t) in m.tags.iter().enumerate() {
                if i > 0 {
                    tags.push(Span::raw(" "));
                }
                tags.push(Span::styled(format!("#{t}"), look.accent()));
            }
            p.lines.push(tags);
        }
    }
    p.lines.push(Vec::new());
    let mut said: Vec<Spans> = Vec::new();
    for m in &meta.last {
        let (mark, style) = if m.role == "user" {
            ("> ", look.accent())
        } else {
            ("< ", look.muted())
        };
        // Inline code and strong text, colored as in a README, over the message's
        // wrapped lines at once so a code span the wrap split stays one. On the draw
        // path: a few short messages, bounded by MAX_LINE per line.
        let wrapped = wrap(&m.text, w.saturating_sub(2).max(8));
        for (i, l) in crate::highlight::prose(&wrapped).iter().enumerate() {
            let lead = if i == 0 { mark } else { "  " };
            let mut line = vec![Span::styled(lead, style)];
            line.extend(look.highlighted(l));
            said.push(line);
        }
    }
    if said.is_empty() {
        p.lines
            .push(vec![Span::styled("No messages to show.", look.muted())]);
    }
    // The newest messages matter most: keep the tail that fits.
    let room = rows.saturating_sub(p.lines.len());
    let skip = said.len().saturating_sub(room);
    p.lines.extend(said.into_iter().skip(skip));
    p
}

#[cfg(test)]
mod tests {
    use super::{week_span, wrap};
    use tde_core::daterange::Date;

    #[test]
    fn week_spans_name_one_month_or_two() {
        let d = |m, day| Date::new(2027, m, day).expect("date");
        assert_eq!(week_span(d(1, 11)), "11–17 Jan");
        let dec = Date::new(2026, 12, 29).expect("date");
        assert_eq!(week_span(dec), "29 Dec – 4 Jan");
    }

    #[test]
    fn wrap_breaks_on_spaces() {
        assert_eq!(wrap("one two three four", 9), ["one two", "three", "four"]);
        assert_eq!(wrap("", 9), Vec::<String>::new());
        assert_eq!(wrap("longerthanwidth x", 4), ["longerthanwidth", "x"]);
    }
}
