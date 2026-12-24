//! Drawing the context sidebar, after the SurfWorkspace, SurfContextTabs,
//! SurfPhoneContext and SurfEmpty boards.
//!
//! ```text
//! ╭─ tde · context ──────── follows focus ─╮
//! │ [Ticket] Checks Plan Links Agents      │   only tabs with data
//! │                                        │
//! │ Move v1 handlers to v2 routes          │
//! │ story · in-progress · size M           │
//! │ ...                                    │
//! │  NOR  gt gT tab  A all  q close        │
//! ╰────────────────────────────────────────╯
//! ```
//!
//! 42 columns is the sidebar; `--full` is the 50-column phone layout. Every color is
//! a theme token and every mark a glyph of the icon set (decision 39).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::ticket::{Field, FieldType, Layout, LinkKind, Page, Section, Ticket};
use tde_core::{Check, CheckState, RefGroup, State};
use unicode_width::UnicodeWidthStr;

use crate::context::{Sidebar, Tab, tally};
use crate::section::{spinner, status_spans};
use crate::view::{Look, age, fit, hints, spread, width};

type Spans = Vec<Span<'static>>;

/// Word-wrap `text` to `w` columns.
fn wrap(text: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let need = if line.is_empty() {
            word.width()
        } else {
            line.width() + 1 + word.width()
        };
        if need > w && !line.is_empty() {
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

fn mark(c: &Check, look: &Look) -> Span<'static> {
    let (state, style) = match c.state {
        CheckState::Done => (State::Done, look.state(State::Done)),
        CheckState::Active => (State::Working, look.state(State::Working)),
        CheckState::Open => (State::Idle, look.muted()),
    };
    Span::styled(look.icons.state(state).to_owned(), style)
}

fn heading(text: &str, right: Option<String>, look: &Look, w: usize) -> Spans {
    let left = vec![Span::styled(
        text.to_owned(),
        look.muted().add_modifier(Modifier::BOLD),
    )];
    match right {
        Some(r) => spread(left, vec![Span::raw(r)], w),
        None => left,
    }
}

/// `█████░░░`, `n` cells.
fn meter(done: usize, total: usize, n: usize, look: &Look) -> Spans {
    let filled = (done * n).checked_div(total).unwrap_or(0);
    vec![
        Span::styled("█".repeat(filled), look.accent()),
        Span::styled("░".repeat(n - filled), look.muted()),
    ]
}

fn title(s: &Sidebar) -> Spans {
    let t = s.work().map(|w| w.title.clone()).unwrap_or_default();
    vec![Span::styled(t, Style::new().add_modifier(Modifier::BOLD))]
}

/// One check row, the source on the right, and its tick line under it.
fn check_rows(c: &Check, now: i64, look: &Look, w: usize, source: bool) -> Vec<Spans> {
    let left = vec![mark(c, look), Span::raw(" "), Span::raw(c.text.clone())];
    let first = if source {
        spread(
            left,
            vec![Span::styled(c.source.name().to_owned(), look.muted())],
            w,
        )
    } else {
        left
    };
    let mut out = vec![first];
    let sub = if let Some(t) = &c.ticked {
        Some(format!("ticked {} ago by {}", age(now, t.at), t.by))
    } else if c.state == CheckState::Active {
        Some(c.note.as_ref().map_or_else(
            || "in progress".to_owned(),
            |n| format!("in progress · {n}"),
        ))
    } else if let Some(a) = &c.added {
        Some(format!("added {} ago by {}", age(now, a.at), a.by))
    } else {
        c.note.clone()
    };
    if let Some(sub) = sub
        && source
    {
        out.push(vec![Span::styled(format!("  {sub}"), look.muted())]);
    }
    out
}

fn ticket(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let Some(work) = s.work() else {
        return Vec::new();
    };
    let mut out = vec![title(s)];
    out.extend(ticket_origin(work, look, w));
    let mut meta = work.meta.clone();
    if s.full()
        && let Some(p) = &work.parent
    {
        meta.push(p.clone());
    }
    if !meta.is_empty() {
        out.push(vec![Span::styled(meta.join(" · "), look.muted())]);
    }
    if !s.full()
        && let Some(p) = &work.parent
    {
        out.push(vec![Span::styled(format!("epic {p}"), look.muted())]);
    }
    for text in [&work.description, &work.notes].into_iter().flatten() {
        out.push(Vec::new());
        out.extend(wrap(text, w).into_iter().map(|l| vec![Span::raw(l)]));
    }
    let layout = work.ticket.as_deref().map(Ticket::layout);
    if let (Some(t), Some(l)) = (work.ticket.as_deref(), &layout) {
        let rows = ticket_sections(t, l, look, w);
        if !rows.is_empty() {
            out.push(Vec::new());
            out.extend(rows);
        }
    }
    let placed = |sec: Section| layout.as_ref().is_some_and(|l| l.placed.contains(&sec));
    let checks = s.all_checks();
    let (done, total) = tally(&checks);
    if s.full() {
        if !work.acceptance.is_empty() && !placed(Section::Acceptance) {
            let (shown, _) = s.checks();
            let acc: Vec<Check> = shown
                .into_iter()
                .filter(|c| work.acceptance.iter().any(|a| a.same_text(&c.text)))
                .collect();
            let (d, t) = tally(&acc);
            out.push(Vec::new());
            out.push(heading("ACCEPTANCE", Some(format!("{d}/{t}")), look, w));
            for c in &acc {
                out.extend(check_rows(c, s.now(), look, w, false));
            }
        }
        let code: Vec<_> = work
            .links
            .iter()
            .filter(|l| l.group == RefGroup::Code && !placed(Section::Links))
            .take(2)
            .collect();
        if !code.is_empty() {
            out.push(Vec::new());
            for l in code {
                out.push(link_row(l, look, w));
            }
        }
        if !s.agents().is_empty() {
            out.push(Vec::new());
            out.push(heading("AGENTS", None, look, w));
            out.extend(agent_rows(s.agents(), s.now(), look, w));
        }
        return out;
    }
    out.push(Vec::new());
    if total > 0 {
        let mut right = vec![Span::raw(format!("{done}/{total} "))];
        right.extend(meter(done, total, 8, look));
        out.push(spread(vec![Span::raw("Checks")], right, w));
    }
    if let Some(first) = work.links.first() {
        let more = work.links.len() - 1;
        let mut r = first
            .label
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        if first.ok == Some(true) {
            r.push_str(" ✓");
        }
        if more > 0 {
            r.push_str(&format!(" · {more} more"));
        }
        out.push(spread(vec![Span::raw("Links")], vec![Span::raw(r)], w));
    }
    if !s.agents().is_empty() {
        let mut right = Vec::new();
        for st in [State::Blocked, State::Working, State::Done] {
            let n = s.agents().iter().filter(|a| a.state == Some(st)).count();
            if n > 0 {
                right.push(Span::styled(
                    format!("{} {n} ", look.icons.state(st)),
                    look.state(st),
                ));
            }
        }
        right.push(Span::raw(format!("· {}", s.agents().len())));
        out.push(spread(vec![Span::raw("Agents")], right, w));
    }
    out
}

fn checks(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let Some(work) = s.work() else {
        return Vec::new();
    };
    let mut out = vec![title(s)];
    let (shown, hidden) = s.checks();
    if let Some(repo) = s.repo()
        && (!hidden.is_empty() || s.all_repos())
    {
        let total = s.all_checks().len();
        let label = if s.all_repos() {
            "all worktrees".to_owned()
        } else {
            format!("this worktree: {repo}")
        };
        out.push(spread(
            vec![Span::styled(label, look.muted())],
            vec![Span::styled(
                format!("{} of {total} items", shown.len()),
                look.muted(),
            )],
            w,
        ));
    }
    if !shown.is_empty() {
        let (d, t) = tally(&shown);
        out.push(Vec::new());
        out.push(heading("CHECKS", Some(format!("{d}/{t}")), look, w));
        for c in &shown {
            out.extend(check_rows(c, s.now(), look, w, true));
        }
    }
    if !hidden.is_empty() {
        out.push(Vec::new());
        out.push(vec![Span::styled(
            format!("+ {} more in {}", s.hidden_count(), hidden.join(", ")),
            look.muted(),
        )]);
    }
    if !work.done.is_empty() {
        let (d, t) = tally(&work.done);
        out.push(Vec::new());
        out.push(heading(
            "DEFINITION OF DONE",
            Some(format!("{d}/{t}")),
            look,
            w,
        ));
        for c in &work.done {
            out.extend(check_rows(c, s.now(), look, w, false));
        }
    }
    out
}

fn plan(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let Some(work) = s.work() else {
        return Vec::new();
    };
    let mut out = vec![title(s)];
    for p in &work.plans {
        let (d, t) = tally(&p.tasks);
        out.push(Vec::new());
        out.push(heading(
            &format!("{} {}", p.kind.to_uppercase(), p.name),
            (t > 0).then(|| format!("{d}/{t}")),
            look,
            w,
        ));
        for c in &p.tasks {
            let mut rows = check_rows(c, s.now(), look, w, true);
            // The source is always "plan" here; the repo says more.
            if let Some(r) = &c.repo {
                rows[0] = spread(
                    vec![mark(c, look), Span::raw(" "), Span::raw(c.text.clone())],
                    vec![Span::styled(r.clone(), look.muted())],
                    w,
                );
            }
            out.extend(rows);
        }
    }
    out
}

fn link_row(l: &tde_core::Reference, look: &Look, w: usize) -> Spans {
    let mut left = Vec::new();
    if l.group == RefGroup::Environments {
        let (g, st) = if l.ok == Some(true) {
            ("●", look.state(State::Done))
        } else {
            ("○", look.muted())
        };
        left.push(Span::styled(g, st));
        left.push(Span::raw(" "));
    }
    left.push(Span::raw(l.label.clone()));
    let mut right = Vec::new();
    if l.group != RefGroup::Environments {
        match l.ok {
            Some(true) => right.push(Span::styled(
                format!("{} ", look.icons.state(State::Done)),
                look.state(State::Done),
            )),
            Some(false) => right.push(Span::styled(
                format!("{} ", look.icons.state(State::Error)),
                look.state(State::Error),
            )),
            None => {}
        }
    }
    if let Some(d) = &l.detail {
        right.push(Span::styled(d.clone(), look.muted()));
    }
    spread(left, right, w)
}

fn links(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let links = s.links();
    // With no work item (the branch's links alone) there is no title to show.
    let mut out = if s.work().is_some() {
        vec![title(s)]
    } else {
        Vec::new()
    };
    for g in RefGroup::ALL {
        let rows: Vec<_> = links.iter().filter(|l| l.group == g).collect();
        if rows.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(Vec::new());
        }
        out.push(heading(g.heading(), None, look, w));
        for l in rows {
            out.push(link_row(l, look, w));
        }
    }
    out
}

/// One agent's row: the left and right halves, before they are spread to a width.
/// `wide` is the width the program's name is spelled to, 0 for the two-letter slot.
fn agent_parts(a: &crate::context::AgentRow, now: i64, look: &Look, wide: usize) -> (Spans, Spans) {
    // A leftover in a removed worktree: no state glyph, muted, the nav's words for
    // it. Its program's icon stays, muted too, so a named row still says which.
    if a.gone {
        let when = a
            .changed_at
            .map(|t| format!(" {}", age(now, t)))
            .unwrap_or_default();
        let mut left = vec![Span::raw("  ")];
        left.extend(look.agent_muted(&a.program));
        push_after_icon(&mut left, a.label(), look.muted());
        return (
            left,
            vec![Span::styled(
                format!("{}{when}", crate::nav::GONE),
                look.muted(),
            )],
        );
    }
    let st = a.state.unwrap_or(State::Quiet);
    let left = vec![
        Span::styled(look.icons.state(st).to_owned(), look.state(st)),
        Span::raw(" "),
    ];
    let mut left = left;
    left.extend(look.agent_spelled(&a.program, wide));
    if let Some(n) = &a.name {
        push_after_icon(&mut left, n, Style::new());
    }
    let when = a
        .changed_at
        .map(|t| format!(" {}", age(now, t)))
        .unwrap_or_default();
    (
        left,
        vec![Span::styled(format!("{}{when}", st.name()), look.state(st))],
    )
}

/// The agents' rows, `w` columns wide. Each program is spelled out (`claude`) when
/// every row still fits with it, and all of them keep the two-letter slot when any
/// would overflow, so the names stay in one column either way.
pub(crate) fn agent_rows(
    agents: &[crate::context::AgentRow],
    now: i64,
    look: &Look,
    w: usize,
) -> Vec<Spans> {
    let wide = look.spelled_width(agents.iter().map(|a| a.program.as_str()));
    let spelled: Vec<(Spans, Spans)> = agents
        .iter()
        .map(|a| agent_parts(a, now, look, wide))
        .collect();
    let fits = spelled.iter().all(|(l, r)| width(l) + width(r) < w);
    let parts = if fits || wide == 0 {
        spelled
    } else {
        agents
            .iter()
            .map(|a| agent_parts(a, now, look, 0))
            .collect()
    };
    parts.into_iter().map(|(l, r)| spread(l, r, w)).collect()
}

/// `text` after an agent's icon, a space apart: a glyph comes padded, a two-letter
/// slot not.
fn push_after_icon(left: &mut Vec<Span<'static>>, text: &str, style: Style) {
    let pad = left.last().is_some_and(|s| !s.content.ends_with(' '));
    left.push(Span::styled(
        format!("{}{text}", if pad { " " } else { "" }),
        style,
    ));
}

fn agents(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let mut out = vec![title(s), Vec::new()];
    out.push(heading(
        "AGENTS ON THIS WORK",
        Some(s.agents().len().to_string()),
        look,
        w,
    ));
    let rows = agent_rows(s.agents(), s.now(), look, w);
    for (a, row) in s.agents().iter().zip(rows) {
        out.push(row);
        // What it is working on, by its title, above where it runs: in italics,
        // so it does not read as a second heading, and left out when it only
        // repeats the work item's title.
        // Nor when it only repeats the name the row already shows.
        let work = s.work().map(|w| w.title.to_lowercase());
        if let Some(t) = a
            .title
            .as_ref()
            .filter(|t| work.as_deref() != Some(t.to_lowercase().as_str()))
            .filter(|t| {
                !a.name
                    .as_deref()
                    .is_some_and(|n| crate::nav::repeats_name(t, n))
            })
            .and_then(|t| crate::nav::cut_title(t, w.saturating_sub(2)))
        {
            out.push(vec![
                Span::raw("  "),
                Span::styled(t, Style::new().add_modifier(Modifier::ITALIC)),
            ]);
        }
        out.push(vec![Span::styled(format!("  {}", a.place), look.muted())]);
    }
    out
}

/// SurfEmpty: no work item for this pane.
fn empty(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let p = s.place();
    // Its directory went with a removed worktree: a leftover to close, not a place
    // to start work. That is the message, in the nav's words.
    if p.gone {
        let mut out = vec![
            Vec::new(),
            vec![Span::styled(
                format!("  {}", capitalize(crate::nav::GONE)),
                Style::new().add_modifier(Modifier::BOLD),
            )],
        ];
        let what = match &p.session {
            Some(s) => format!("This pane's directory was removed: close it, or its session {s}."),
            None => "This pane's directory was removed: close it.".to_owned(),
        };
        out.extend(
            wrap(&what, w.saturating_sub(2))
                .into_iter()
                .map(|l| vec![Span::raw(format!("  {l}"))]),
        );
        return out;
    }
    let mut out = vec![
        Vec::new(),
        vec![Span::styled(
            "  No work item for this pane",
            Style::new().add_modifier(Modifier::BOLD),
        )],
        vec![Span::styled(
            "  tabs show only when they have data",
            look.muted(),
        )],
        Vec::new(),
    ];
    let shell = p.command.as_deref().is_some_and(tde_core::is_shell);
    let what = match (&p.command, &p.cwd) {
        (Some(_), Some(d)) if shell => format!("This pane is a plain shell in {d}."),
        (Some(_), None) if shell => "This pane is a plain shell.".to_owned(),
        (Some(c), Some(d)) => format!("This pane runs {c} in {d}."),
        (None, Some(d)) => format!("This pane is in {d}."),
        (Some(c), None) => format!("This pane runs {c}."),
        (None, None) => match &p.session {
            Some(s) => format!("This pane is in session {s}."),
            None => "No pane has focus yet.".to_owned(),
        },
    };
    out.extend(
        wrap(&what, w.saturating_sub(2))
            .into_iter()
            .map(|l| vec![Span::raw(format!("  {l}"))]),
    );
    out.push(Vec::new());
    for (k, what) in [
        (":link", "link it to a story or handoff"),
        (":new --story", "start a work item here"),
    ] {
        out.push(vec![
            Span::raw("  "),
            Span::styled(k, look.accent()),
            Span::raw(format!(" {what}")),
        ]);
    }
    out
}

/// A line for each part still loading (its spinner) or that never arrived (why).
fn unsettled(s: &Sidebar, look: &Look) -> Vec<Spans> {
    s.load()
        .parts()
        .iter()
        .filter_map(|(what, st)| status_spans(look, what, st))
        .map(|l| {
            let mut row = vec![Span::raw("  ")];
            row.extend(l);
            row
        })
        .collect()
}

/// No tab to show: while a part is loading, a spinner for each one that is, and no
/// empty state yet (the ticket may still come); after, why any part failed above
/// the empty state.
fn no_tab(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let rest = unsettled(s, look);
    if rest.is_empty() {
        return empty(s, look, w);
    }
    let mut out = vec![Vec::new()];
    out.extend(rest);
    if !s.load().loading() {
        out.extend(empty(s, look, w));
    }
    out
}

/// The tab bar, `w` columns wide: every tab's whole label, on as many rows as they
/// need. A tab never wraps inside its label and none is cut or hidden, so at the
/// 42-column default the last ones go on a second row instead of ending in `Rev…`.
fn tab_bar(s: &Sidebar, look: &Look, w: usize) -> Vec<Spans> {
    let cur = s.tab();
    let mut rows: Vec<Spans> = vec![Vec::new()];
    let mut used = 0;
    for t in s.tabs() {
        let item = if Some(&t) == cur.as_ref() {
            Span::styled(
                format!("[{}]", s.label(&t)),
                look.accent().add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(s.label(&t), look.muted())
        };
        let need = item.width() + usize::from(used > 0);
        if used > 0 && used + need > w {
            rows.push(Vec::new());
            used = 0;
        }
        let row = rows.last_mut().expect("a row");
        if used > 0 {
            row.push(Span::raw(" "));
        }
        used += item.width() + usize::from(used > 0);
        row.push(item);
    }
    rows
}

/// The tab bar while the ticket is read, before any tab is known: the usual tabs
/// dimmed after a spinner, where the real bar will stand, so the body does not move
/// down when the ticket arrives.
fn loading_tab_bar(s: &Sidebar, look: &Look) -> Vec<Spans> {
    let ticket = &s.load().ticket;
    let mut row = vec![Span::styled(
        spinner(look.icons, ticket.elapsed(), look.motion()),
        look.state(State::Working),
    )];
    for t in [Tab::Ticket, Tab::Checks, Tab::Plan, Tab::Links] {
        row.push(Span::raw(" "));
        row.push(Span::styled(
            t.label().to_owned(),
            look.muted().add_modifier(Modifier::DIM),
        ));
    }
    vec![row]
}

/// The footer: the mode badge and the key hints that fit in `w` columns. Hints are
/// listed most needed first and drop from the end, so a narrow pane loses `r refresh`
/// before `c hide`, and never shows a hint cut in half.
fn mode_line(s: &Sidebar, look: &Look, w: usize) -> Spans {
    let mut out = vec![
        Span::raw(" "),
        crate::view::mode_badge(" NOR ", crate::view::ModeBadge::Normal, look),
    ];
    // A count or a held key: it, then what can follow it (vim's showcmd and
    // which-key).
    let count = s.count().map(|n| n.to_string()).unwrap_or_default();
    if let Some(k) = s.held() {
        out.push(Span::styled(format!(" {count}{k}…"), look.accent()));
        let pairs: Vec<(String, &str)> = match (s.count(), s.tabs().len() > 1) {
            (Some(_), _) => vec![("t".into(), "go to tab"), ("T".into(), "back")],
            (None, true) => vec![("gt gT".into(), "tab"), ("gg".into(), "top")],
            (None, false) => vec![("gg".into(), "top")],
        };
        hints(&mut out, look, &pairs);
        return out;
    }
    if s.count().is_some() {
        out.push(Span::styled(format!(" {count}…"), look.accent()));
        hints(&mut out, look, &[("gt".into(), "go to tab")]);
        return out;
    }
    // After a key that started nothing: what it could have started.
    if let Some(f) = s.flash() {
        out.push(Span::styled(format!("  {f}"), look.muted()));
        return out;
    }
    let mut pairs: Vec<(String, &str)> = Vec::new();
    if s.tabs().len() > 1 {
        pairs.push(("gt gT".into(), "tab"));
    }
    if s.tab() == Some(Tab::Checks)
        && s.repo().is_some()
        && s.hidden_count() + usize::from(s.all_repos()) > 0
    {
        pairs.push((
            "A".into(),
            if s.all_repos() {
                "this repo"
            } else {
                "all repos"
            },
        ));
    }
    pairs.push(("c".into(), "hide"));
    if s.work().is_some_and(|w| w.id.is_some()) {
        pairs.push(("r".into(), "refresh"));
    }
    // vim's own key, so the first to go when the row is short.
    pairs.push((":".into(), "command"));
    // Each hint takes two spaces, the key, a space and the word.
    let cost = |p: &(String, &str)| 2 + p.0.width() + 1 + p.1.width();
    let mut room = w.saturating_sub(width(&out));
    let mut keep = 0;
    for p in &pairs {
        if cost(p) > room {
            break;
        }
        room -= cost(p);
        keep += 1;
    }
    pairs.truncate(keep);
    hints(&mut out, look, &pairs);
    out
}

/// The ticket id, where it came from, a stale marker when the copy is old, and a
/// mark when the source's output lost something to load (the warnings are listed at
/// the end of the Ticket tab).
fn ticket_origin(work: &tde_core::WorkItem, look: &Look, w: usize) -> Vec<Spans> {
    let mut out = Vec::new();
    if let Some(id) = &work.id {
        let mut line = vec![Span::styled(id.clone(), look.state(State::Working))];
        if let Some(o) = &work.origin {
            line.push(Span::styled(format!(" · {o}"), look.muted()));
        }
        out.push(line);
    }
    if let Some(why) = &work.stale {
        out.push(fit(
            vec![
                Span::styled(
                    format!("{} stale ", look.icons.state(State::Blocked)),
                    look.state(State::Blocked),
                ),
                Span::styled(why.clone(), look.muted()),
            ],
            w,
        ));
    }
    let skipped = work.ticket.as_deref().map_or(0, |t| t.warnings.len());
    if skipped > 0 {
        let what = if skipped == 1 { "warning" } else { "warnings" };
        out.push(fit(
            vec![
                Span::styled(
                    format!("{} {skipped} {what} ", look.icons.state(State::Blocked)),
                    look.state(State::Blocked),
                ),
                Span::styled("listed at the end".to_owned(), look.muted()),
            ],
            w,
        ));
    }
    out
}

/// Custom fields as label and value rows, a markdown one as its label then the text.
fn field_rows(fields: &[&Field], look: &Look, w: usize) -> Vec<Spans> {
    let mut out = Vec::new();
    for f in fields {
        let value = f.value.display();
        if f.kind == FieldType::Markdown {
            out.push(vec![Span::styled(f.label.clone(), look.muted())]);
            out.extend(wrap(&value, w).into_iter().map(|l| vec![Span::raw(l)]));
        } else {
            out.push(spread(
                vec![Span::styled(f.label.clone(), look.muted())],
                vec![Span::raw(value)],
                w,
            ));
        }
    }
    out
}

/// One core section of a ticket, without a blank line before it.
fn section_rows(t: &Ticket, sec: Section, look: &Look, w: usize) -> Vec<Spans> {
    let mut out = Vec::new();
    match sec {
        Section::Relationships => {
            for (label, list) in t.relationships.lists() {
                for rel in list {
                    let mut left = vec![
                        Span::styled(format!("{label} "), look.muted()),
                        Span::raw(rel.id.as_str().to_owned()),
                    ];
                    if let Some(title) = &rel.title {
                        left.push(Span::raw(format!(" {title}")));
                    }
                    let right = rel
                        .status
                        .clone()
                        .map(|st| vec![Span::styled(st, look.muted())])
                        .unwrap_or_default();
                    out.push(spread(left, right, w));
                }
            }
        }
        Section::Comments => {
            if let Some(c) = t.comments.last() {
                out.push(heading(
                    "COMMENTS",
                    Some(t.comments.len().to_string()),
                    look,
                    w,
                ));
                out.push(vec![Span::styled(
                    format!("{} · {}", c.author, c.time.date()),
                    look.muted(),
                )]);
                out.extend(wrap(&c.body, w).into_iter().map(|l| vec![Span::raw(l)]));
            }
        }
        Section::Activity => {
            if let Some(a) = t.activity.last() {
                out.push(heading(
                    "ACTIVITY",
                    Some(t.activity.len().to_string()),
                    look,
                    w,
                ));
                out.push(fit(
                    vec![
                        Span::styled(format!("{} {} ", a.time.date(), a.actor), look.muted()),
                        Span::raw(a.text.clone()),
                    ],
                    w,
                ));
            }
        }
        Section::Links => {
            for l in &t.links {
                let text = l.label.as_deref().unwrap_or_else(|| l.url.as_str());
                out.push(fit(
                    vec![
                        Span::styled(format!("{} ", link_kind(l.kind)), look.muted()),
                        Span::raw(text.to_owned()),
                    ],
                    w,
                ));
            }
        }
        Section::Acceptance => {
            for c in &t.acceptance {
                let st = if c.done() { State::Done } else { State::Idle };
                let style = if c.done() {
                    look.state(State::Done)
                } else {
                    look.muted()
                };
                out.push(fit(
                    vec![
                        Span::styled(look.icons.state(st).to_owned(), style),
                        Span::raw(format!(" {}", c.text())),
                    ],
                    w,
                ));
            }
        }
    }
    out
}

const fn link_kind(k: LinkKind) -> &'static str {
    match k {
        LinkKind::Mr => "mr",
        LinkKind::Pr => "pr",
        LinkKind::Doc => "doc",
        LinkKind::Url => "url",
    }
}

/// A titled, bordered block, `w` columns wide: cards stack one above the other.
fn card(label: &str, body: Vec<Spans>, look: &Look, w: usize) -> Vec<Spans> {
    let inner = w.saturating_sub(4);
    // `╭─ ` and ` ─╮` around the label: a longer one is cut, never the corner, and
    // below 6 columns there is no room for one.
    let room = w.saturating_sub(6);
    let label: String = if room == 0 {
        String::new()
    } else {
        fit(vec![Span::raw(tde_core::ticket::printable(label))], room)
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect()
    };
    let left = if label.is_empty() {
        "╭".to_owned()
    } else {
        format!("╭─ {label} ")
    };
    let fill = w.saturating_sub(left.width() + 1);
    let mut out = vec![vec![Span::styled(
        format!("{left}{}╮", "─".repeat(fill)),
        look.faint(),
    )]];
    for row in body {
        let row = fit(row, inner);
        let pad = inner.saturating_sub(width(&row));
        let mut line = vec![Span::styled("│ ", look.faint())];
        line.extend(row);
        line.push(Span::raw(" ".repeat(pad)));
        line.push(Span::styled(" │", look.faint()));
        out.push(line);
    }
    out.push(vec![Span::styled(
        format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
        look.faint(),
    )]);
    out
}

/// Blocks one above another, a blank line between.
fn stack(blocks: Vec<Vec<Spans>>) -> Vec<Spans> {
    let mut out: Vec<Spans> = Vec::new();
    for b in blocks.into_iter().filter(|b| !b.is_empty()) {
        if !out.is_empty() {
            out.push(Vec::new());
        }
        out.extend(b);
    }
    out
}

/// A page's fields, its sections, then its cards.
fn page_blocks(t: &Ticket, page: &Page<'_>, look: &Look, w: usize) -> Vec<Vec<Spans>> {
    let mut blocks = vec![field_rows(&page.fields, look, w)];
    blocks.extend(page.sections.iter().map(|s| section_rows(t, *s, look, w)));
    for c in &page.cards {
        let inner = w.saturating_sub(4);
        let mut parts = vec![field_rows(&c.fields, look, inner)];
        parts.extend(c.sections.iter().map(|s| section_rows(t, *s, look, inner)));
        let body = stack(parts);
        blocks.push(card(c.group.title(), body, look, w));
    }
    blocks
}

/// What only a ticket has, in the Ticket tab: custom fields in `position` order, the
/// ticket's cards, then the relationships, comments and activity no group took.
fn ticket_sections(t: &Ticket, layout: &Layout<'_>, look: &Look, w: usize) -> Vec<Spans> {
    let mut blocks = page_blocks(t, &layout.main, look, w);
    for sec in [Section::Relationships, Section::Comments, Section::Activity] {
        if !layout.placed.contains(&sec) {
            blocks.push(section_rows(t, sec, look, w));
        }
    }
    if !layout.warnings.is_empty() {
        let mark = look.icons.state(State::Blocked).to_owned();
        let mut rows = Vec::new();
        for m in &layout.warnings {
            for (i, l) in wrap(m, w.saturating_sub(2)).into_iter().enumerate() {
                let lead = if i == 0 {
                    format!("{mark} ")
                } else {
                    "  ".to_owned()
                };
                rows.push(vec![
                    Span::styled(lead, look.state(State::Blocked)),
                    Span::styled(l, look.muted()),
                ]);
            }
        }
        blocks.push(rows);
    }
    stack(blocks)
}

/// A tab group: what the ticket's layout put in it.
fn group_tab(s: &Sidebar, name: &str, look: &Look, w: usize) -> Vec<Spans> {
    let Some(t) = s.work().and_then(|w| w.ticket.as_deref()) else {
        return Vec::new();
    };
    let layout = t.layout();
    let Some(page) = layout.tab(name) else {
        return Vec::new();
    };
    stack(page_blocks(t, page, look, w))
}

/// A problem for the line above the mode line, cut to fit. The sidebar owns the
/// screen, so a problem is never printed over it, and it never takes the key
/// hints' place.
fn problem_line(s: &Sidebar, look: &Look) -> Option<Spans> {
    s.cmd_problem().or_else(|| s.status()).map(|p| {
        vec![Span::styled(
            format!("{} {p}", look.icons.state(State::Error)),
            look.state(State::Error),
        )]
    })
}

/// Draw the sidebar into `buf`. Where the cursor goes, while the `:` line is open.
pub fn render_context(
    s: &Sidebar,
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
            &Line::raw("tde: pane too small"),
            area.width,
        );
        return None;
    }
    let iw = w - 4;
    let row = |y: usize| area.y + u16::try_from(y).unwrap_or(u16::MAX);
    let put = |y: usize, spans: Spans, buf: &mut Buffer| {
        let body = fit(spans, iw);
        let pad_n = iw.saturating_sub(width(&body));
        let mut line = vec![Span::raw("│ ")];
        line.extend(body);
        line.push(Span::raw(" ".repeat(pad_n)));
        line.push(Span::raw(" │"));
        buf.set_line(area.x, row(y), &Line::from(line), area.width);
    };

    // Header: `╭─ tde · context ───── follows focus ─╮`.
    let name = if s.full() { "tde" } else { "tde · context" };
    let right = if s.tabs().is_empty() {
        s.place().label().unwrap_or("").to_owned()
    } else if s.full() {
        "context".to_owned()
    } else if let Some(t) = s.target() {
        format!("follows {t}")
    } else {
        "follows focus".to_owned()
    };
    let left = format!("╭─ {name} ");
    let right = if right.is_empty() {
        "╮".to_owned()
    } else {
        format!(" {right} ─╮")
    };
    let fill = w.saturating_sub(left.width() + right.width());
    let top = Line::from(vec![
        Span::raw(left),
        Span::raw("─".repeat(fill)),
        Span::styled(right, look.muted()),
    ]);
    buf.set_line(area.x, area.y, &top, area.width);

    let (head, body): (Vec<Spans>, Vec<Spans>) = match s.tab() {
        // The ticket is still read: its tabs' place, dimmed.
        None if s.load().ticket.is_loading() => (
            loading_tab_bar(s, look)
                .into_iter()
                .chain(std::iter::once(Vec::new()))
                .collect(),
            {
                // The bar's blank line stands above the spinners already.
                let mut body = no_tab(s, look, iw);
                if body.first().is_some_and(Vec::is_empty) {
                    body.remove(0);
                }
                body
            },
        ),
        None => (Vec::new(), no_tab(s, look, iw)),
        Some(t) => (
            tab_bar(s, look, iw)
                .into_iter()
                .chain(std::iter::once(Vec::new()))
                .collect(),
            {
                let mut body = match t {
                    Tab::Ticket => ticket(s, look, iw),
                    Tab::Checks => checks(s, look, iw),
                    Tab::Plan => plan(s, look, iw),
                    Tab::Links => links(s, look, iw),
                    Tab::Agents => agents(s, look, iw),
                    Tab::Group(name) => group_tab(s, &name, look, iw),
                };
                // What has not arrived yet, under what has: a todo list adds
                // checks, the branch adds links.
                let rest = unsettled(s, look);
                if !rest.is_empty() {
                    body.push(Vec::new());
                    body.extend(rest);
                }
                body
            },
        ),
    };
    // The `:` line takes the mode line's row, its completion the rows above it,
    // never more than half the body.
    let cmd = s.cmd_line().map(|edit| {
        let comp = crate::cmdline::complete(edit.text(), &s.cmd_ctx());
        let said = crate::cmdline_view::Said::default();
        let (mut lines, cursor) = crate::cmdline_view::lines(edit, &comp, &said, look, iw, s.now());
        let input = lines.pop().unwrap_or_default();
        let room = (h - 3) / 2;
        let above = lines.split_off(lines.len().saturating_sub(room));
        (above, input, cursor)
    });
    let above_n = cmd.as_ref().map_or(0, |(a, _, _)| a.len());
    let problem = problem_line(s, look);
    let rows = h - 3 - usize::from(problem.is_some()) - above_n;
    let body_rows = rows.saturating_sub(head.len());
    let skip = s.scroll().min(body.len().saturating_sub(body_rows));
    let lines: Vec<Spans> = head
        .into_iter()
        .chain(body.into_iter().skip(skip))
        .collect();
    for y in 0..rows {
        put(1 + y, lines.get(y).cloned().unwrap_or_default(), buf);
    }
    if let Some(p) = problem {
        put(h - 3 - above_n, p, buf);
    }
    let bottom = format!("╰{}╯", "─".repeat(w - 2));
    buf.set_line(area.x, row(h - 1), &Line::raw(bottom), area.width);
    let Some((above, input, cursor)) = cmd else {
        put(h - 2, mode_line(s, look, iw), buf);
        return None;
    };
    for (i, l) in above.into_iter().enumerate() {
        put(h - 2 - above_n + i, l, buf);
    }
    put(h - 2, input, buf);
    Some((area.x + 2 + u16::try_from(cursor).unwrap_or(0), row(h - 2)))
}

/// `card` with one row, for tests of its edges.
#[cfg(test)]
pub(crate) fn card_for_tests(label: &str, look: &Look, w: usize) -> Vec<Spans> {
    card(label, vec![vec![Span::raw("row")]], look, w)
}

/// `text` with its first letter upper-case.
fn capitalize(text: &str) -> String {
    let mut c = text.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}
