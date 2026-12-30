//! Drawing the command line (P4, the COMMAND LINE board): the completion rows over
//! the input, at most [`max_rows`] of them, then a rule and the input line with what
//! the keys do at its right. The input is always one row: where the keys do not
//! all fit, whole hints are dropped, `↑ history` first, then `tab complete`; the
//! targets count and `esc cancel` stay.
//!
//! The lines are built bottom up from the line typed, so `tde cmd`, the portal and the
//! nav draw the same thing wherever the line sits: [`lines`] gives them top to
//! bottom, and [`render`] puts them at the bottom of an area.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::State;
use unicode_width::UnicodeWidthStr;

use crate::cmdline::{Cand, Completion, LineEdit, TargetRow, max_rows};
use crate::view::{Look, age, fit, pad, spread, width};

/// What the command line shows besides the line itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    /// The output of the last command, short (the caller opens a pane for more).
    pub output: Vec<String>,
    /// Whether that command failed or skipped a target: its lines are drawn as a
    /// problem.
    pub problem: bool,
}

/// The most lines the command line grows to: completion or short output, the rules
/// and the input (decision 22: "about 10").
pub const MAX_HEIGHT: usize = 10;

/// The hints at the right of the input, fullest first: each drops a whole hint,
/// never part of one.
const HINTS: [&[(&str, &str)]; 4] = [
    &[("tab", "complete"), ("↑", "history"), ("esc", "cancel")],
    &[("tab", "complete"), ("esc", "cancel")],
    &[("esc", "cancel")],
    &[],
];

fn hint_spans(look: &Look, set: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (i, (k, what)) in set.iter().enumerate() {
        if i > 0 {
            out.push(Span::styled(" · ", look.faint()));
        }
        out.push(Span::styled((*k).to_owned(), look.accent()));
        if !what.is_empty() {
            out.push(Span::styled(format!(" {what}"), look.muted()));
        }
    }
    out
}

/// What an agent is asking, without its kind: `Allow Bash: rm -rf dist/`.
fn question(r: &TargetRow) -> String {
    match (&r.message, r.state) {
        (Some(m), Some(State::Blocked)) => crate::card::card(Some(m)).question,
        (Some(m), _) => m.clone(),
        (None, _) => String::new(),
    }
}

/// The columns a target row's lead takes before its name: the state glyph and the
/// space after it. A group word (`@agents:blocked`) is padded to the name column
/// plus these, so the words and the rows after them share one meta column.
const LEAD: usize = 2;

/// The width of the name column for rows `w` wide: the longest target name among
/// `cands` (or the longest group word, less the lead it has no glyph for), never
/// under the usual 12 (16 when wide) and never over 28 (16 when narrow), so one
/// long name does not push the rest out of line.
fn name_width(cands: &[Cand], w: usize) -> usize {
    let (least, most) = if w > 60 { (16, 28) } else { (12, 16) };
    let longest = cands
        .iter()
        .filter_map(|c| match c {
            Cand::Target(r) => Some(r.name().chars().count()),
            Cand::Word { text, .. } => Some((text.chars().count() + 1).saturating_sub(LEAD + 1)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    longest.clamp(least, most)
}

/// A target row: its state glyph, name, program and host, what it asks, its age.
/// `name_w` is the width of the name column.
fn target_row(r: &TargetRow, look: &Look, w: usize, now: i64, name_w: usize) -> Vec<Span<'static>> {
    let mut left = Vec::new();
    match r.state {
        Some(s) => left.push(Span::styled(
            format!("{} ", look.icons.state(s)),
            look.state(s),
        )),
        None => left.push(Span::raw("  ")),
    }
    left.push(Span::styled(
        pad(r.name(), name_w),
        Style::new().add_modifier(Modifier::BOLD),
    ));
    left.push(Span::raw(" "));
    let mut about: Vec<String> = Vec::new();
    if let Some(p) = &r.program {
        about.push(p.clone());
    }
    if w > 60 {
        about.push(r.host.clone());
    }
    let asks = question(r);
    if !about.is_empty() {
        // The `·` joins what a row is to what it asks: with no question it dangles.
        let tail = if asks.is_empty() { "" } else { " · " };
        left.push(Span::styled(
            format!("{}{tail}", about.join(" · ")),
            look.muted(),
        ));
    }
    left.push(Span::raw(asks));
    let age = r
        .since
        .filter(|_| w > 40)
        .map(|at| Span::styled(format!("  {}", age(now, at)), look.muted()));
    // The age sits next to what the row asks while there is room for both, so the
    // eye does not cross the row; else it keeps the right edge and the question
    // gives way.
    match age {
        Some(a) if width(&left) + width(std::slice::from_ref(&a)) <= w => {
            left.push(a);
            spread(left, Vec::new(), w)
        }
        Some(a) => spread(left, vec![a], w),
        None => spread(left, Vec::new(), w),
    }
}

/// One completion row, `selected` when `Tab` put it in the line.
fn cand_row(
    c: &Cand,
    look: &Look,
    w: usize,
    now: i64,
    name_w: usize,
    selected: bool,
) -> Vec<Span<'static>> {
    let spans = match c {
        Cand::Verb(v) => {
            let left = vec![
                Span::styled(pad(&format!(":{}", v.name), 9), look.accent()),
                Span::raw(v.about.to_owned()),
            ];
            // The example stays wherever it fits beside the verb: it goes at 50.
            let right = if width(&left) + 2 + v.example.width() <= w {
                vec![Span::styled(v.example.to_owned(), look.muted())]
            } else {
                Vec::new()
            };
            spread(left, right, w)
        }
        Cand::Word { text, about } => spread(
            vec![
                Span::styled(pad(text, name_w + LEAD + 1), look.accent()),
                Span::styled(about.clone(), look.muted()),
            ],
            Vec::new(),
            w,
        ),
        Cand::Target(r) => target_row(r, look, w, now, name_w),
        // A directory in the accent, ending in `/`; a file plain.
        Cand::Path(p) if p.dir => vec![Span::styled(p.text.clone(), look.accent())],
        Cand::Path(p) => vec![Span::raw(p.text.clone())],
    };
    if selected {
        spans
            .into_iter()
            .map(|s| Span::styled(s.content, look.selected()))
            .collect()
    } else {
        spans
    }
}

/// The rows to show of `n`, at most `max`, keeping row `at` in sight.
fn window(n: usize, max: usize, at: Option<usize>) -> std::ops::Range<usize> {
    let start = at.map_or(0, |a| (a + 1).saturating_sub(max));
    start..n.min(start + max)
}

/// The command line `w` columns wide, top to bottom, and the column of the cursor
/// on its input line (the last line).
/// Empty completion and nothing said give the input line alone.
pub fn lines(
    edit: &LineEdit,
    comp: &Completion,
    said: &Said,
    look: &Look,
    w: usize,
    now: i64,
) -> (Vec<Vec<Span<'static>>>, usize) {
    let rule = || vec![Span::styled("─".repeat(w), look.faint())];
    let inner = w.saturating_sub(1);
    let row = |spans: Vec<Span<'static>>| {
        let mut l = vec![Span::raw(" ")];
        l.extend(fit(spans, inner));
        l
    };
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    if let Some(p) = &comp.problem {
        out.push(row(vec![Span::styled(p.clone(), look.state(State::Error))]));
    } else if !comp.is_empty() {
        if let Some(h) = &comp.header {
            // The spec and what it names; where that is too wide the spec stands
            // alone, whole, rather than the sentence being cut.
            let h = match h.split_once(" · ") {
                Some((spec, _)) if h.width() > inner => spec,
                _ => h,
            };
            out.push(row(vec![Span::styled(h.to_owned(), look.muted())]));
        }
        // The rows that fit above the input beside the header and the preview, and
        // the `N more` line when some are cut: the count it says is then true.
        let fixed = usize::from(comp.header.is_some()) + usize::from(comp.preview.is_some());
        let room = (MAX_HEIGHT - 3).saturating_sub(fixed);
        let max = if comp.cands.len() > max_rows(w).min(room) {
            max_rows(w).min(room.saturating_sub(1)).max(1)
        } else {
            max_rows(w)
        };
        let name_w = name_width(&comp.cands, inner);
        for i in window(comp.cands.len(), max, edit.picked()) {
            let c = &comp.cands[i];
            let picked = edit.picked() == Some(i);
            out.push(row(cand_row(c, look, inner, now, name_w, picked)));
        }
        if comp.cands.len() > max {
            out.push(row(vec![Span::styled(
                format!("{} more · tab to go through them", comp.cands.len() - max),
                look.muted(),
            )]));
        }
        if let Some(p) = &comp.preview {
            // The long sentence where it fits, else its short form, else it is cut.
            let p = match &comp.preview_short {
                Some(short) if p.width() > inner => short,
                _ => p,
            };
            out.push(row(vec![Span::styled(p.clone(), look.accent())]));
        }
    } else {
        let style = if said.problem {
            look.state(State::Error)
        } else {
            Style::new()
        };
        for l in &said.output {
            out.push(row(vec![Span::styled(l.clone(), style)]));
        }
    }
    // Room for the two rules and the input. Completion rows were budgeted above, so
    // this only trims what a command said, oldest line first.
    let keep = MAX_HEIGHT - 3;
    if out.len() > keep {
        out.drain(..out.len() - keep);
    }
    if !out.is_empty() {
        out.insert(0, rule());
        out.push(rule());
    }
    let input = vec![
        Span::styled(":", look.accent().add_modifier(Modifier::BOLD)),
        Span::raw(edit.text().trim_start_matches(':').to_owned()),
    ];
    let cursor = width(&input);
    let count = comp.count.clone().map(|c| Span::styled(c, look.muted()));
    let right_of = |set: &[(&str, &str)]| {
        let mut r: Vec<Span<'static>> = Vec::new();
        if let Some(c) = &count {
            r.push(c.clone());
            if !set.is_empty() {
                r.push(Span::styled(" · ", look.faint()));
            }
        }
        r.extend(hint_spans(look, set));
        r
    };
    // The fullest set of whole hints that fits beside what is typed: the count and
    // `esc cancel` go last, and nothing shows when not even the count fits.
    let right = HINTS
        .iter()
        .map(|s| right_of(s))
        // A column between the cursor and what is at the right: `"yes"█3 targets`
        // read as one word.
        .find(|r| cursor + 1 + width(r) < w)
        .unwrap_or_default();
    out.push(spread(input, right, w));
    for l in &mut out {
        let n = width(l);
        if n < w {
            l.push(Span::raw(" ".repeat(w - n)));
        }
    }
    (out, cursor.min(w.saturating_sub(1)))
}

/// The lines over the input, for a surface that draws the input itself in its own
/// mode line (the portal): [`lines`] without its input and the rule under the
/// rows. Empty when there is nothing to show.
pub fn above(
    edit: &LineEdit,
    comp: &Completion,
    said: &Said,
    look: &Look,
    w: usize,
    now: i64,
) -> Vec<Vec<Span<'static>>> {
    let (mut all, _) = lines(edit, comp, said, look, w, now);
    all.pop();
    // The rule under the rows: the surface's own rule stands there.
    all.pop();
    all
}

/// How many lines [`lines`] gives, for a pane that sizes itself to the line.
pub fn height(edit: &LineEdit, comp: &Completion, said: &Said, look: &Look, w: usize) -> usize {
    lines(edit, comp, said, look, w, 0).0.len()
}

/// Draw the command line at the bottom of `area`, and return where the cursor goes.
pub fn render(
    edit: &LineEdit,
    comp: &Completion,
    said: &Said,
    look: &Look,
    area: Rect,
    buf: &mut Buffer,
    now: i64,
) -> (u16, u16) {
    let w = usize::from(area.width);
    let (all, cursor) = lines(edit, comp, said, look, w, now);
    let h = usize::from(area.height);
    let skip = all.len().saturating_sub(h);
    let shown = &all[skip..];
    let top = area.y + u16::try_from(h - shown.len()).unwrap_or(0);
    let input_y = area.bottom().saturating_sub(1);
    for (i, l) in shown.iter().enumerate() {
        let y = top + u16::try_from(i).unwrap_or(0);
        buf.set_line(area.x, y, &Line::from(l.clone()), area.width);
    }
    let x = area.x + u16::try_from(cursor).unwrap_or(0);
    (x, input_y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmdline::{Ctx, Scope, complete};
    use tde_core::cmdline::Surface;
    use tde_core::{IconSet, ItemId, Target, Theme};

    fn text(l: &[Span<'_>]) -> String {
        l.iter().map(|s| s.content.as_ref()).collect()
    }

    fn row(name: &str, message: &str) -> TargetRow {
        let id = ItemId::new(format!("agent:host-a:{name}"));
        TargetRow {
            target: Target {
                id: id.clone(),
                name: name.to_owned(),
                path: None,
            },
            session: None,
            program: Some("claude".to_owned()),
            host: "host-a".to_owned(),
            state: Some(State::Blocked),
            message: Some(message.to_owned()),
            since: Some(880),
            guard: Some(crate::card::Guard {
                agent: id.clone(),
                message: Some(message.to_owned()),
                since: Some(880),
            }),
            agent_id: Some(id),
        }
    }

    fn ctx() -> Ctx {
        let mut c = Ctx::new(Surface::Cmd, 1000);
        c.scope = Scope {
            rows: vec![
                row("api", "approval: Bash: rm -rf dist/"),
                row("web", "clarify: Which ADR number for this?"),
            ],
            ..Scope::default()
        };
        c
    }

    fn draw(line: &str, w: usize) -> Vec<String> {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let e = LineEdit::with(line);
        let c = complete(line, &ctx());
        lines(&e, &c, &Said::default(), &look, w, 1000)
            .0
            .iter()
            .map(|l| text(l))
            .collect()
    }

    #[test]
    fn a_send_shows_its_targets_the_preview_and_the_keys() {
        let got = draw(":send @agents:blocked \"yes\"", 120);
        assert_eq!(got.len(), 7, "{got:#?}");
        assert!(got[1].contains("@agents:blocked · the agents this target sends to"));
        assert!(
            got[2].contains("api") && got[2].contains("claude · host-a · Allow Bash: rm -rf dist/")
        );
        assert!(got[2].trim_end().ends_with("2m"), "{}", got[2]);
        assert!(got[4].contains("send \"yes\" to both? ⏎ sends to each after the send guard"));
        assert!(got[6].starts_with(":send @agents:blocked \"yes\""));
        assert!(
            got[6]
                .trim_end()
                .ends_with("2 targets · tab complete · ↑ history · esc cancel"),
            "{}",
            got[6]
        );
        for l in &got {
            assert_eq!(l.chars().count(), 120, "{l}");
        }
    }

    #[test]
    fn narrow_keeps_one_input_row_and_drops_whole_hints() {
        let got = draw(":", 50);
        // A rule, three verbs, `N more`, a rule, the input: no line of keys under it.
        assert_eq!(got.len(), 7, "{got:#?}");
        assert!(got[1].contains(":send") && got[1].contains("send text to a target"));
        assert!(got[4].contains("more · tab"));
        let input = got[6].trim_end();
        assert!(input.starts_with(':'), "{input}");
        assert!(
            input.ends_with("tab complete · ↑ history · esc cancel"),
            "{input}"
        );
        // With targets counted, `↑ history` goes first, then `tab complete`: the count
        // and `esc cancel` stay, and no hint is ever cut in half.
        for (line, w, keys) in [
            (":send @agents:b", 50, "tab complete · esc cancel"),
            (":send @agents:blocked \"yes\"", 50, "2 targets"),
            (":send @agents:blocked \"yes please\"", 50, "2 targets"),
        ] {
            let got = draw(line, w);
            let input = got.last().expect("the input");
            assert_eq!(input.chars().count(), w, "{input}");
            assert!(input.starts_with(line), "one row: {got:#?}");
            assert!(input.trim_end().ends_with(keys), "{input}");
            for half in ["esc\n", "esc ·", "↑\n", "tab\n"] {
                assert!(!format!("{}\n", input.trim_end()).contains(half), "{input}");
            }
            assert!(
                got.iter().all(|l| !l.contains("esc cancel") || l == input),
                "hints only on the input row: {got:#?}"
            );
        }
    }

    #[test]
    fn render_at_50_columns_puts_the_cursor_on_the_one_input_row() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let line = ":send @agents:blocked \"yes\"";
        let e = LineEdit::with(line);
        let c = complete(line, &ctx());
        let area = Rect::new(0, 0, 50, 10);
        let mut buf = Buffer::empty(area);
        let (x, y) = render(&e, &c, &Said::default(), &look, area, &mut buf, 1000);
        assert_eq!(y, 9, "the bottom row is the input");
        assert_eq!(usize::from(x), line.chars().count());
        let bottom: String = (0..50).map(|i| buf[(i, 9)].symbol().to_owned()).collect();
        assert!(bottom.starts_with(line), "{bottom}");
        assert!(bottom.trim_end().ends_with("2 targets"), "{bottom}");
    }

    #[test]
    fn path_completion_keeps_the_row_cap_directories_first() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let mut c = Ctx::new(Surface::Portal, 1000);
        c.edit = Some(crate::cmdline::EditRow {
            name: "api".to_owned(),
            dir: Some("/path/to/src/api".into()),
        });
        c.files = crate::cmdline::files::Files::Sample;
        for (w, rows) in [(120, 6), (50, 3)] {
            let e = LineEdit::with("e ");
            let comp = complete("e ", &c);
            let got: Vec<String> = lines(&e, &comp, &Said::default(), &look, w, 1000)
                .0
                .iter()
                .map(|l| text(l))
                .collect();
            // A rule, the rows, `N more`, a rule, the input.
            assert_eq!(got.len(), rows + 4, "{got:#?}");
            assert_eq!(got[1].trim(), "benches/");
            assert!(got[rows + 1].contains("more · tab"), "{got:#?}");
            assert!(got.last().is_some_and(|l| l.contains("matches")));
        }
    }

    #[test]
    fn a_tall_completion_drops_target_rows_and_keeps_its_header() {
        // Nine blocked agents: the header, six rows, `3 more`, and the preview are
        // nine lines, two over what fits above the input.
        let mut c = ctx();
        c.scope.rows = (0..9)
            .map(|i| row(&format!("agent-{i}"), "approval: Bash: ls"))
            .collect();
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let line = ":send @agents:blocked \"yes\"";
        let got: Vec<String> = lines(
            &LineEdit::with(line),
            &complete(line, &c),
            &Said::default(),
            &look,
            120,
            1000,
        )
        .0
        .iter()
        .map(|l| text(l))
        .collect();
        assert_eq!(got.len(), MAX_HEIGHT, "{got:#?}");
        assert!(
            got[1].contains("@agents:blocked · the agents this target sends to"),
            "the header stays: {got:#?}"
        );
        assert!(got[2].contains("agent-"), "{got:#?}");
        // Four rows show and five are cut: the line says five.
        assert_eq!(got.iter().filter(|l| l.contains("agent-")).count(), 4);
        assert!(got[got.len() - 4].contains("5 more · tab"), "{got:#?}");
        assert!(
            got[got.len() - 3].contains("send \"yes\" to all 9? ⏎"),
            "the preview stays: {got:#?}"
        );
    }

    #[test]
    fn the_send_guard_sentence_is_shortened_not_cut_in_a_narrow_window() {
        let line = ":send @agents:blocked \"yes\"";
        for w in [80, 50] {
            let got = draw(line, w);
            let said = &got[got.len() - 3];
            assert!(!said.contains('…'), "{w}: cut: {said:?}");
            assert!(said.contains("⏎ sends"), "{w}: {said:?}");
            assert!(said.contains("rechecks each"), "{w}: {said:?}");
        }
        // Where the long sentence fits it is kept.
        let got = draw(line, 120);
        assert!(got[got.len() - 3].contains("after the send guard checks"));
    }

    #[test]
    fn a_verb_keeps_its_example_at_80_and_loses_it_at_50() {
        let at_80 = draw(":", 80);
        assert!(at_80[1].contains(":send") && at_80[1].contains("@agents:blocked \"yes\""));
        assert_eq!(at_80[1].chars().count(), 80, "{:?}", at_80[1]);
        let at_50 = draw(":", 50);
        assert!(!at_50[1].contains("@agents:blocked"), "{:?}", at_50[1]);
        assert!(at_50[1].contains("send text to a target"), "{:?}", at_50[1]);
    }

    #[test]
    fn a_target_with_no_question_has_no_dangling_dot() {
        let mut c = ctx();
        c.scope.rows = vec![row("api", "")];
        c.scope.rows[0].message = None;
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let line = ":switch @api";
        let got: Vec<String> = lines(
            &LineEdit::with(line),
            &complete(line, &c),
            &Said::default(),
            &look,
            120,
            1000,
        )
        .0
        .iter()
        .map(|l| text(l))
        .collect();
        let target = got.iter().find(|l| l.contains("claude")).expect("the row");
        assert!(
            !target.contains("host-a ·"),
            "dangling dot before the age: {target:?}"
        );
        assert!(target.contains("claude · host-a"), "{target:?}");
    }

    #[test]
    fn the_name_column_is_as_wide_as_the_longest_name() {
        let mut c = ctx();
        c.scope.rows = vec![
            row("api", "approval: Bash: ls"),
            row("api-gateway-tests", "approval: Bash: ls"),
        ];
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let line = ":send @agents:blocked \"yes\"";
        let got: Vec<String> = lines(
            &LineEdit::with(line),
            &complete(line, &c),
            &Said::default(),
            &look,
            120,
            1000,
        )
        .0
        .iter()
        .map(|l| text(l))
        .collect();
        let rows: Vec<&String> = got.iter().filter(|l| l.contains("claude")).collect();
        assert_eq!(rows.len(), 2, "{got:#?}");
        let at = |l: &str| l.find("claude").expect("program");
        assert_eq!(
            at(rows[0]),
            at(rows[1]),
            "program column lines up: {rows:#?}"
        );
        assert!(
            rows[1].contains("api-gateway-tests claude"),
            "{:?}",
            rows[1]
        );
    }

    #[test]
    fn a_count_never_sits_against_the_cursor_and_a_wide_header_is_not_cut() {
        // `:send @agents:blocked "yes"` is 27 columns: the count fits at 50 only
        // with a column to spare once `esc cancel` is dropped.
        let got = draw(":send @agents:blocked \"yes\"", 50);
        let input = got.last().expect("the input");
        assert!(input.contains("\"yes\" "), "{input:?}");
        assert!(!input.contains("\"yes\"2"), "{input:?}");
        let at = input.find("2 targets").expect("the count");
        assert!(
            input[..at].ends_with("  "),
            "two spaces before it: {input:?}"
        );
        // The header is 49 columns long: at 40 it stands as the spec alone, not cut.
        let got = draw(":send @agents:blocked \"yes\"", 40);
        assert!(got[1].contains("@agents:blocked"), "{got:#?}");
        assert!(
            !got[1].contains('…') && !got[1].contains("sends to"),
            "{got:#?}"
        );
    }

    #[test]
    fn mode_completion_says_what_each_mode_lists() {
        let got = draw(":mode ", 120).join("\n");
        for (mode, says) in [
            ("sessions", "one row per session"),
            ("agents", "one row per agent, and saved conversations"),
            ("history", "every saved conversation"),
            ("all", "everything but the agent rows"),
        ] {
            let row = got
                .lines()
                .find(|l| l.trim_start().starts_with(mode))
                .unwrap_or_else(|| panic!("no {mode} row in\n{got}"));
            assert!(row.contains(says), "{row:?}");
        }
        assert!(!got.contains("show "), "no `show … rows` left:\n{got}");
    }

    #[test]
    fn the_portal_draws_the_same_completion_rows_as_the_standalone_line() {
        // One drawing for both: the portal's rows are the standalone line's, less
        // its input and the rule under the rows (the portal has its own mode line).
        let look = Look::new(Theme::default(), IconSet::Unicode);
        for w in [120, 80, 50] {
            let line = ":send @agents:blocked \"yes\"";
            let (e, c) = (LineEdit::with(line), complete(line, &ctx()));
            let said = Said::default();
            let (all, _) = lines(&e, &c, &said, &look, w, 1000);
            let above = above(&e, &c, &said, &look, w, 1000);
            assert_eq!(above.as_slice(), &all[..all.len() - 2], "{w}");
        }
    }

    #[test]
    fn the_age_sits_next_to_the_question_until_there_is_no_room_for_both() {
        let got = draw(":send @agents:blocked \"yes\"", 120);
        assert!(got[2].contains("rm -rf dist/  2m"), "{:?}", got[2]);
        // A long question fills the row: the age keeps the right edge instead.
        let mut c = ctx();
        c.scope.rows = vec![row("api", &format!("approval: Bash: {}", "x".repeat(80)))];
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let line = ":send @agents:blocked \"yes\"";
        let (all, _) = lines(
            &LineEdit::with(line),
            &complete(line, &c),
            &Said::default(),
            &look,
            70,
            1000,
        );
        let all: Vec<String> = all.iter().map(|l| text(l)).collect();
        let target = all.iter().find(|l| l.contains("claude")).expect("the row");
        assert!(target.contains('…'), "{target:?}");
        assert!(target.trim_end().ends_with("2m"), "{target:?}");
    }

    #[test]
    fn group_words_and_target_rows_share_one_meta_column() {
        let got = draw(":send @a", 120);
        let word = got
            .iter()
            .find(|l| l.contains("@agents"))
            .unwrap_or_else(|| panic!("{got:#?}"));
        let target = got.iter().find(|l| l.contains("claude")).expect("a row");
        let start = |l: &str, at: &str| l.find(at).map(|b| l[..b].chars().count());
        // The word's description starts where the target's program does.
        let about = word
            .split_once("@agents:blocked")
            .map(|(_, rest)| rest.trim_start())
            .expect("words");
        let first = about.split_whitespace().next().expect("an about");
        assert_eq!(
            start(word, &format!(" {first}")).map(|c| c + 1),
            start(target, "claude"),
            "{got:#?}"
        );
    }

    #[test]
    fn a_send_to_a_working_agent_says_the_guard_checks_it_is_still_not_blocked() {
        let mut working = row("web", "");
        working.guard = None;
        working.state = Some(State::Working);
        working.message = None;
        let mut c = ctx();
        c.scope.rows = vec![working.clone()];
        let line = ":send @web \"go on\"";
        let comp = complete(line, &c);
        let said = comp.preview.as_deref().unwrap_or_default();
        assert!(
            said.contains("sends it after the send guard checks it is still not blocked"),
            "{said:?}"
        );
        assert!(
            comp.preview_short
                .as_deref()
                .is_some_and(|s| s.contains("rechecks it")),
            "{:?}",
            comp.preview_short
        );
        // A mix of blocked and working agents says what it can: unchanged.
        c.scope.rows = vec![working, row("api", "approval: Bash: ls")];
        let comp = complete(":send @web @api \"go on\"", &c);
        let said = comp.preview.as_deref().unwrap_or_default();
        assert!(said.contains("checks it is unchanged"), "{said:?}");
        // A pane that runs no agent is sent to as typed: no guard to mention.
        let mut c = ctx();
        c.scope.rows = vec![TargetRow::pane(
            ItemId::new("pane:host-a:%1"),
            "logs",
            "host-a",
        )];
        let comp = complete(":send @logs hi", &c);
        let said = comp.preview.as_deref().unwrap_or_default();
        assert!(
            said.ends_with("⏎ sends it") && comp.preview_short.is_none(),
            "{said:?}"
        );
    }

    #[test]
    fn nothing_to_show_is_the_input_line_alone() {
        let look = Look::new(Theme::default(), IconSet::Unicode);
        let e = LineEdit::with(":keys");
        let c = complete(":keys", &ctx());
        assert_eq!(
            height(&e, &c, &Said::default(), &look, 80),
            4,
            "the verb row and its rules"
        );
        let e = LineEdit::with(":keys ");
        let c = complete(":keys ", &ctx());
        assert_eq!(height(&e, &c, &Said::default(), &look, 80), 1);
        let said = Said {
            output: (0..20).map(|i| format!("line {i}")).collect(),
            problem: false,
        };
        assert_eq!(height(&e, &c, &said, &look, 80), MAX_HEIGHT);
    }
}
