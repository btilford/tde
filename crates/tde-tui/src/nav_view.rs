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
use tde_core::Glyphs;
use unicode_width::UnicodeWidthStr;

use crate::nav::{
    Hit, Input, Nav, NavAction, NavLine, Overlay, Seg, Tone, cut, layout, lens_label,
};
use crate::view::{Look, ModeBadge};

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

/// The lens line in `w` columns: the lens, and `L` (full), `condensed`, or, with a
/// filter kept, the filter and how many that need you it hides.
///
/// Too narrow for all of it, the filter's text keeps its place: the `lens ` word
/// goes, the count shortens (`· ? 3`), then goes, and only then is the filter
/// cut. Without a filter the `lens ` word goes before the
/// lens's own name is cut.
pub fn lens_line(nav: &Nav, w: usize) -> NavLine {
    let label = lens_label(nav.lens());
    let worded = format!("lens {label}");
    // Two columns between the sides, so the lens never runs into the filter.
    let fits = |left: &str, right: usize| left.width() + 2 + right <= w;
    // A filter kept after ⏎ narrows the rows but not the footer's count, which is
    // of everything: the line says what narrows them and how many that need you
    // it hides (`/cli · ? 4 hidden`, the footer's `?`), so the two never seem to
    // disagree. On the phone too, where the right side is otherwise empty.
    if !nav.filter().is_empty() && nav.input().is_none() {
        let query = format!("/{}", nav.filter());
        let hidden = nav.need_you_hidden();
        let counts: Vec<Option<String>> = if hidden > 0 {
            vec![
                Some(format!("? {hidden} hidden")),
                Some(format!("? {hidden}")),
            ]
        } else {
            vec![None]
        };
        let count_w = |c: &Option<String>| c.as_deref().map_or(0, |c| 3 + c.width());
        let qw = query.width();
        // Widest first: the `lens ` word goes first; then the long count shortens
        // (a bare `? 3` reads like the footer's count, so it is the later step);
        // then no count.
        let longest = counts.first().cloned().flatten();
        let mut tries = [(worded.as_str(), longest)]
            .into_iter()
            .chain(counts.iter().map(|c| (label.as_str(), c.clone())))
            .chain([(label.as_str(), None)]);
        let (left, query, count) = tries
            .find(|(l, c)| fits(l, qw + count_w(c)))
            .map(|(l, c)| (l.to_owned(), query.clone(), c))
            .unwrap_or_else(|| {
                // Still too narrow: the filter is cut, never below half the line,
                // and the lens's name is cut to what is left.
                let room = w.saturating_sub(label.width() + 2).max(qw.min(w / 2));
                (label.clone(), crate::nav::cut(&query, room), None)
            });
        let mut right = vec![seg(query, Tone::Muted)];
        if let Some(c) = count {
            right.push(seg(" · ".to_owned(), Tone::Muted));
            right.push(seg(c, Tone::State(tde_core::State::Blocked)));
        }
        return line(vec![seg(left, Tone::Plain)], right);
    }
    let right = if nav.phone() {
        // The phone's count is in its footer: said once.
        Vec::new()
    } else if nav.dense() {
        vec![seg("condensed", Tone::Muted)]
    } else {
        vec![seg(
            nav.keys().hint(NavAction::Lens).unwrap_or_default(),
            Tone::Muted,
        )]
    };
    let rw: usize = right.iter().map(|s| s.text.width()).sum();
    // The `lens ` word gives way before the lens's name is cut.
    let left = if fits(&worded, rw) || rw == 0 && worded.width() <= w {
        worded
    } else {
        label
    };
    line(vec![seg(left, Tone::Plain)], right)
}

/// `? N need you`, where the `?` is the icon set's blocked glyph (`?` in the plain
/// sets, the Nerd set's own mark): the count wears the mark of what it counts.
fn need_you(nav: &Nav, icons: Glyphs, long: bool) -> Vec<Seg> {
    // Before the first snapshot there is no count to give, not a zero: the
    // spinner while it is read, a dash once it failed. No `?`, which is the help key.
    if nav.loading() || nav.failed().is_some() {
        let mark = if nav.loading() { nav.spin() } else { "-" };
        let text = if long {
            format!("{mark} need you")
        } else {
            mark.to_owned()
        };
        return vec![seg(text, Tone::Muted)];
    }
    let n = nav.need_you();
    let tone = if n > 0 {
        Tone::State(tde_core::State::Blocked)
    } else {
        Tone::Muted
    };
    let mark = icons.state(tde_core::State::Blocked);
    let text = if long {
        format!("{mark} {n} need you")
    } else {
        format!("{mark} {n}")
    };
    vec![seg(text, tone)]
}

/// `· 3 done` (`words`), else ` ✓3` in the icon set's state glyphs: the agents worth
/// a look that wait on no one, in the done color; nothing when there are none. A
/// silent agent is not one of them.
fn wants_a_look(nav: &Nav, icons: Glyphs, words: bool) -> Vec<Seg> {
    let done = nav.wants_a_look();
    let state = tde_core::State::Done;
    if done == 0 {
        return Vec::new();
    }
    let text = if words {
        format!(" · {done} done")
    } else {
        format!(" {}{done}", icons.state(state))
    };
    vec![seg(text, Tone::State(state))]
}

/// `]a next`, while something needs you or wants a look: the key that steps to it.
/// The suggested action on its key, first among the hints: `! review api`. None
/// with nothing suggested, or with `!` unbound.
fn suggest_hint(nav: &Nav) -> Option<String> {
    let s = nav.suggestion()?;
    let key = nav.keys().hint(NavAction::Suggested)?;
    Some(format!("{key} {} {}", s.action, s.shown))
}

fn cycle_hint(nav: &Nav) -> Option<String> {
    let key = nav.keys().hint(NavAction::AttentionNext)?;
    nav.can_cycle().then(|| format!("{key} next"))
}

/// The mode line in `w` columns: the mode, the `? N need you` count, then hints.
/// The mode and the count always fit (the count shortens to `? N`), and with a line
/// being typed `esc cancel` is kept before any other hint.
pub fn mode_line(nav: &Nav, w: usize) -> NavLine {
    mode_line_with(nav, tde_core::IconSet::Unicode, w)
}

/// [`mode_line`] with the state glyphs of `icons`, for the compact form of what
/// wants a look (`? 3 ✓1`).
pub fn mode_line_with(nav: &Nav, icons: impl Into<Glyphs>, w: usize) -> NavLine {
    let icons: Glyphs = icons.into();
    // A close waiting for its answer owns the line: what each key does, in the
    // error tone, so `]a` or `? keys` never read as keys that still work.
    if nav.confirm().is_some() {
        let alarm = Tone::State(tde_core::State::Error);
        let hints = if w >= 24 { "y close  n keep" } else { "y/n" };
        return line(
            vec![
                seg(" CLOSE? ", Tone::Mode(ModeBadge::Confirm)),
                seg(" ", Tone::Plain),
            ],
            vec![seg(hints, alarm)],
        );
    }
    let typing = nav.input().is_some();
    let badge = seg(
        if typing { " INS " } else { " NOR " },
        Tone::Mode(if typing {
            ModeBadge::Insert
        } else {
            ModeBadge::Normal
        }),
    );
    let keys = nav.keys();
    let k = |a: NavAction| keys.hint(a).unwrap_or_default();
    // Hints, the first kept longest.
    let hints: Vec<String> = match (nav.input(), nav.overlay()) {
        (Some(Input::Reply { .. }), _) => vec!["esc cancel".into(), "⏎ send".into()],
        // The commit key first: it stays when the line is narrow.
        (Some(Input::Rename { .. }), _) => {
            vec!["⏎ rename".into(), "esc cancel".into(), "^u clear".into()]
        }
        (Some(Input::Filter(_)), _) => vec!["esc cancel".into(), "⏎ keep".into()],
        (Some(Input::Command(_)), _) => vec![
            "esc cancel".into(),
            "tab complete".into(),
            "⏎ run".into(),
            "↑ history".into(),
        ],
        (None, Some(_)) => vec!["esc close".into()],
        // The phone's float over the rows: back to them, that it follows j/k (the
        // rows are hidden, so nothing else says so), then what the cursor's row
        // can do. A key bound to nothing gives no hint.
        (None, None) if nav.peek_open() && nav.phone() && nav.peek_view().is_some() => [
            Some("esc back".to_owned()),
            Some("j/k next".to_owned()),
            keys.hint(NavAction::Jump).map(|j| format!("{j} jump")),
            keys.hint(NavAction::Go).map(|g| format!("{g} go")),
        ]
        .into_iter()
        .flatten()
        .collect(),
        // The float open beside the nav: how to close it and go, kept while the
        // cursor moves and the status line above it says other things.
        // `esc` closes it too, so it shares the label; `? keys` last, where it fits.
        // A key bound to nothing (`keys.nav`) gives no hint.
        (None, None) if nav.peek_open() && !nav.phone() => [
            Some(
                keys.hint(NavAction::Peek)
                    .map_or_else(|| "esc close".to_owned(), |p| format!("{p}/esc close")),
            ),
            keys.hint(NavAction::Go).map(|g| format!("{g} go")),
            keys.hint(NavAction::Help).map(|h| format!("{h} keys")),
        ]
        .into_iter()
        .flatten()
        .collect(),
        // `r reply` only where `r` would reply: never on a permission card.
        // The phone keeps jump, reply and peek before the lens key goes.
        (None, None) if nav.phone() => [
            suggest_hint(nav),
            Some(format!("{} jump", k(NavAction::Jump))),
            nav.cursor_replies()
                .then(|| format!("{} reply", k(NavAction::Reply))),
            Some(format!("{} peek", k(NavAction::Peek))),
            Some(format!("{} lens", k(NavAction::Lens))),
            Some("tap".into()),
        ]
        .into_iter()
        .flatten()
        .collect(),
        (None, None) if nav.dense() => [
            suggest_hint(nav),
            Some(format!("{} full", k(NavAction::Toggle))),
            cycle_hint(nav),
        ]
        .into_iter()
        .flatten()
        .collect(),
        (None, None) => [
            suggest_hint(nav),
            Some(format!("{} keys", k(NavAction::Help))),
            cycle_hint(nav),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    let sep = if nav.phone() { " · " } else { "  " };
    // `long`: `? N need you`, else `? N`; then what wants a look, beside it and
    // never in it: in words (`· 3 done`), in glyphs (` ✓3`), or not.
    let left = |long: bool, more: More| {
        let mut l = vec![badge.clone(), seg(" ", Tone::Plain)];
        l.extend(need_you(nav, icons, long));
        match more {
            More::Words => l.extend(wants_a_look(nav, icons, true)),
            More::Glyphs => l.extend(wants_a_look(nav, icons, false)),
            More::No => {}
        }
        l
    };
    let more = !typing && nav.wants_a_look() != 0;
    // Candidates, richest first: the count long then short, with as many hints as
    // fit. While typing, a cancel hint beats the long count.
    let mut tries: Vec<(bool, More, Vec<String>)> = Vec::new();
    // The extra counts only where every hint still fits (a key beats a count):
    // in words, else in glyphs beside the long count. The long count alone beats
    // the glyphs beside the short one: `need you` is the number that matters.
    if more {
        tries.push((true, More::Words, hints.clone()));
        tries.push((true, More::Glyphs, hints.clone()));
        tries.push((true, More::No, hints.clone()));
        tries.push((false, More::Glyphs, hints.clone()));
    }
    // A rename line keeps its keys: the short count (`? 3`) leaves them room.
    let renaming = matches!(nav.input(), Some(Input::Rename { .. }));
    let order = if renaming {
        [false, true]
    } else {
        [true, false]
    };
    for long in order {
        // With extras, the long count with every hint was tried above.
        let top = if more && long {
            hints.len().saturating_sub(1)
        } else {
            hints.len()
        };
        for n in (1..=top).rev() {
            tries.push((long, More::No, hints[..n].to_vec()));
        }
        if !typing {
            tries.push((long, More::No, Vec::new()));
        }
    }
    if typing {
        // The badge and the count never drop: the hints collapse first, to keys.
        let keys = if hints.len() > 1 { "esc ⏎" } else { "esc" };
        tries.insert(hints.len(), (true, More::No, vec![keys.to_owned()]));
        tries.push((false, More::No, vec![keys.to_owned()]));
        tries.push((false, More::No, vec!["esc".to_owned()]));
        tries.push((false, More::No, Vec::new()));
    }
    for (long, more, hs) in tries {
        let l = left(long, more);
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
    line(left(false, More::No), Vec::new())
}

/// How [`mode_line_with`] says what wants a look.
#[derive(Clone, Copy)]
enum More {
    Words,
    Glyphs,
    No,
}

/// A rename's prompt in `w` columns, leaving half of them to type in: the agent
/// and its session where they fit (`rename claude in web › `), then the verb, and
/// at least the noun (`window › `), like a reply's `claude › `.
fn rename_prompt(of: &crate::nav::Renaming, w: usize) -> String {
    let noun = of.noun();
    let mut tries = Vec::new();
    if let crate::nav::Renaming::Agent { session, .. } = of {
        tries.push(format!("rename {noun} in {session} › "));
    }
    tries.push(format!("rename {noun} › "));
    let last = format!("{noun} › ");
    // In the default 34-column nav (30 inside its frame) the verb goes: the line
    // is already a rename, and the noun says what of. From the 42-column sidebar
    // (38 inside) it stays.
    if w < 34 {
        return last;
    }
    tries
        .into_iter()
        .find(|p| p.width() * 2 <= w)
        .unwrap_or(last)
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
        Input::Rename { of, text, .. } => (rename_prompt(of, w), text.clone()),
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
            left: vec![seg(label, Tone::Plain)],
            right: vec![seg(
                l.key.map(|k| k.to_string()).unwrap_or_default(),
                Tone::Muted,
            )],
            key: Some(key),
            hit: Some(Hit::Lens(i)),
            spots: Vec::new(),
            label: None,
            parents: Vec::new(),
            wash: false,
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
    for (k, name) in nav.keys().action_keys() {
        out.push(line(
            vec![
                seg(format!("{:<6} ", k.to_string()), Tone::Accent),
                seg(format!("run {name}"), Tone::Plain),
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
        Tone::Faint => look.faint(),
        Tone::State(s) => look.state(s),
        Tone::Live(s) => look.live(s).1,
        Tone::Warn => look.warn(),
        Tone::Accent | Tone::Bar => look.accent(),
        Tone::Header => Style::new().add_modifier(Modifier::BOLD),
        Tone::Button => look.muted().add_modifier(Modifier::REVERSED),
        Tone::Mode(m) => {
            Look::fg(m.color(&look.theme)).add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
        Tone::Color(c) => Look::fg(c),
        Tone::Syntax(class) => look.syntax(class),
    }
}

/// The spans of `l` in `w` columns, cut like [`NavLine::text`].
fn spans(l: &NavLine, look: &Look, w: usize) -> Vec<Span<'static>> {
    let to = |segs: &[Seg]| -> Vec<Span<'static>> {
        segs.iter()
            .map(|s| match s.tone {
                // The text holds the still glyph: the live one takes its place.
                Tone::Live(st) => {
                    let (glyph, style) = look.live(st);
                    Span::styled(s.text.replacen(look.icons.state(st), glyph, 1), style)
                }
                tone => Span::styled(s.text.clone(), style(tone, look)),
            })
            .collect()
    };
    if l.right.is_empty() {
        crate::view::fit(to(&l.left), w)
    } else {
        crate::view::spread(to(&l.left), to(&l.right), w)
    }
}

/// A status bar span ([`crate::status_bar::fit`]) in the nav's look: the tones the
/// status bar prints with, from the same theme tokens.
fn bar_span(s: crate::status_bar::Span, look: &Look) -> Span<'static> {
    use crate::status_bar::Tone as BarTone;
    use tde_core::State;
    let style = match s.tone {
        BarTone::Plain => Style::new(),
        BarTone::Muted => look.muted(),
        BarTone::Faint => look.faint(),
        BarTone::Accent => look.accent(),
        BarTone::Good => look.state(State::Done),
        BarTone::Warn => look.warn(),
        BarTone::Bad => look.state(State::Error),
        BarTone::Chip => look.state(State::Blocked).add_modifier(Modifier::REVERSED),
    };
    Span::styled(s.text, style)
}

/// For each line, which copy of its key it is part of, from 0: a run of lines with
/// one key is one row, and a key's second run is its second copy.
fn copies(lines: &[NavLine]) -> Vec<usize> {
    let mut seen: std::collections::HashMap<&crate::nav::LineKey, usize> =
        std::collections::HashMap::new();
    let mut prev: Option<&crate::nav::LineKey> = None;
    lines
        .iter()
        .map(|l| {
            let Some(k) = l.key.as_ref() else {
                prev = None;
                return 0;
            };
            if prev != Some(k) {
                *seen.entry(k).or_insert(0) += 1;
            }
            prev = Some(k);
            seen[k] - 1
        })
        .collect()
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
        let mut body = if l.key.is_some() {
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
        if !cursor {
            // What needs you is on the wash; under the cursor the selected fill wins.
            body = look.wash(l.wash, body, bw);
        }
        if cursor {
            body = body
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    if i == 0 {
                        s
                    } else {
                        // A dimmed span (`status.quiet`, or any token set to `dim`)
                        // stays calmer than the rest: never bolded.
                        let st = if s.style.add_modifier.contains(Modifier::DIM) {
                            s.style
                        } else {
                            s.style.add_modifier(Modifier::BOLD)
                        };
                        Span::styled(s.content, st)
                    }
                })
                .collect();
            // On a tint the row wears the fill the portal's rows do (at 256 colors
            // the nav has none: its `▌` and bold are the mark).
            if look.keeps_state_on_selected() {
                body = crate::view::select(body, look, bw);
            }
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
    put(mode_y, &mode_line_with(nav, look.icons, bw), false, buf);
    let mut free = inner - 1;
    // The status line (`nav.status_line`) just above the footer, while the body
    // keeps a row or two. The footer already counts what needs you, so the line
    // shows only when it has more to say, and without its own count.
    let mut above = mode_y;
    if let Some(bar) = nav.bar().filter(|b| !b.only_counts())
        && free > 2
    {
        above = mode_y - 1;
        let mut out: Vec<Span<'static>> = Vec::new();
        if framed {
            out.push(Span::raw("│"));
        }
        // `fit` keeps a column of margin at each end: in the frame they are the
        // spaces beside its sides.
        let mut spans = crate::status_bar::fit(bar, bw + 2, look.icons);
        // `? N need you` is the last segment: blanked, so the rest keep their place.
        if let Some(count) = spans
            .iter_mut()
            .rev()
            .find(|s| s.text.trim_start().starts_with('?'))
        {
            count.text = " ".repeat(count.text.width());
            count.tone = crate::status_bar::Tone::Plain;
        }
        let used: usize = spans.iter().map(|s| s.text.width()).sum();
        out.extend(spans.into_iter().map(|s| bar_span(s, look)));
        out.push(Span::raw(" ".repeat((bw + 2).saturating_sub(used))));
        if framed {
            out.push(Span::raw("│"));
        }
        buf.set_line(area.x, row(above), &Line::from(out), area.width);
        free -= 1;
    }
    let mut cursor_at = None;
    let input = input_line(nav, bw);
    let status = nav.status().map(str::to_owned);
    // A refusal in the attention tone; anything else the status says, dim.
    let status_tone = if nav.warned() {
        Tone::Warn
    } else {
        Tone::Muted
    };
    if free > 0 {
        if let Some((l, at)) = &input {
            put(above - 1, l, false, buf);
            cursor_at = Some((col(bx + at), row(above - 1)));
            free -= 1;
            // Over a rename line: why it was refused, else where the name goes.
            if free > 0
                && let Some(goes) = nav.renaming_to()
            {
                let (text, tone) = match status {
                    Some(s) => (s, status_tone),
                    None => (goes.to_owned(), Tone::Muted),
                };
                above -= 1;
                put(
                    above - 1,
                    &line(vec![seg(text, tone)], Vec::new()),
                    false,
                    buf,
                );
                free -= 1;
            }
        } else if let Some(q) = nav.confirm() {
            // The question, cut before its `y/n` is: a long name loses its end.
            let alarm = Tone::State(tde_core::State::Error);
            put(
                above - 1,
                &line(vec![seg(q.to_owned(), alarm)], vec![seg("y/n", alarm)]),
                false,
                buf,
            );
            free -= 1;
        } else if let Some(s) = status {
            put(
                above - 1,
                &line(vec![seg(s, status_tone)], Vec::new()),
                false,
                buf,
            );
            free -= 1;
        }
    }
    let mut y = top;
    if free > 0 {
        put(y, &lens_line(nav, bw), false, buf);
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
    // Which copy of its key each line belongs to: a session whose panes are in
    // two groups shows under both, with the same keys. A row may take several
    // lines (an agent's card), so a copy is a run of lines with one key.
    let copies = copies(&lines);
    let want = if nav.overlay().is_some() {
        0
    } else {
        nav.cursor_nth()
    };
    // The cursor's copy, else the last there is (as the nav steps).
    let want = cursor_key.as_ref().map_or(0, |k| {
        lines
            .iter()
            .zip(&copies)
            .filter(|(l, _)| l.key.as_ref() == Some(k))
            .map(|(_, c)| *c)
            .filter(|c| *c <= want)
            .max()
            .unwrap_or(0)
    });
    let on_cursor =
        |i: usize| cursor_key.is_some() && lines[i].key == cursor_key && copies[i] == want;
    let first = (0..lines.len()).find(|i| on_cursor(*i));
    let tall = (0..lines.len()).filter(|i| on_cursor(*i)).count().max(1);
    // A list that fills the body keeps its last row off the footer: blank, or a
    // `↓ N more` when there are rows below.
    let overflow = nav.overlay().is_none()
        && (lines.len() > body_rows || (lines.len() == body_rows && body_rows >= 4))
        && body_rows >= 2;
    let shown_rows = if overflow { body_rows - 1 } else { body_rows };
    // Scrolled into a block, its parents' line on top (story tde-nav-density).
    let (crumb, shown_rows) = if nav.overlay().is_none() {
        nav.window(&lines, first, tall, shown_rows)
    } else {
        (None, shown_rows)
    };
    let skip = if nav.overlay().is_none() {
        nav.scroll()
    } else {
        first.map_or(0, |f| (f + 1).saturating_sub(body_rows))
    };
    if let Some(c) = &crumb {
        put(y, &crate::nav::crumb_line(c, bw), false, buf);
        y += 1;
    }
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
        let cursor = on_cursor(skip + i);
        put(y + i, l, cursor, buf);
        let ly = usize::from(row(y + i));
        let x0 = usize::from(col(bx));
        let slot = usize::from(l.key.is_some());
        let copy = copies[skip + i];
        for (a, b, hit) in &l.spots {
            // A row's click names its copy, so it lands on the one clicked.
            let hit = match hit {
                Hit::Line(k) => Hit::Row(k.clone(), copy),
                other => other.clone(),
            };
            hits.push((ly, x0 + slot + a, x0 + slot + b, hit));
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

/// What the float draws: the row it shows, the pane's screen as read, and a note
/// when there is something to say instead (the read failed, nothing to show).
#[derive(Debug, Clone, Default)]
pub struct PeekView<'a> {
    /// The row: its pane and header.
    pub spot: Option<&'a crate::peek::Spot>,
    /// The pane's screen, styled, once read.
    pub screen: Option<&'a [crate::renderer::Styled]>,
    /// A note under the header instead of the screen.
    pub note: Option<&'a str>,
    /// Which row of how many the float shows, `3/12`, in its title.
    pub place: Option<(usize, usize)>,
    /// The phone's mode line, drawn inside the frame at its foot: the float then
    /// wears the phone nav's frame (`╭─ tde ─── preview 3/12 ─╮`).
    pub footer: Option<NavLine>,
}

/// Draw the preview float into `area`: a frame, the header
/// ([`crate::peek::head_lines`]) and the live mirror of the pane under it, its last
/// lines, so an agent's prompt stays in view.
pub fn render_peek(view: PeekView<'_>, look: &Look, area: Rect, buf: &mut Buffer) {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 8 || h < 3 {
        return;
    }
    let row = |y: usize| area.y + u16::try_from(y).unwrap_or(u16::MAX);
    let bw = w.saturating_sub(4);
    let clear = Line::raw(" ".repeat(w));
    for y in 0..h {
        buf.set_line(area.x, row(y), &clear, area.width);
    }
    let place = view
        .place
        .map(|(at, of)| format!(" {at}/{of}"))
        .unwrap_or_default();
    // The phone nav's frame on the phone, the desk's beside the nav.
    let title = |place: &str| {
        if view.footer.is_some() {
            ("╭─ tde ".to_owned(), format!(" preview{place} ─╮"))
        } else {
            (format!("╭─ tde · preview{place} "), "╮".to_owned())
        }
    };
    // Too narrow for the place: the title without it, so the corner stays.
    let (left, right) = Some(title(&place))
        .filter(|(l, r)| l.width() + r.width() <= w)
        .unwrap_or_else(|| title(""));
    let top = Line::from(vec![
        Span::raw(left.clone()),
        Span::raw("─".repeat(w.saturating_sub(left.width() + right.width()))),
        Span::styled(right, look.muted()),
    ]);
    buf.set_line(area.x, area.y, &top, area.width);
    let bottom = format!("╰{}╯", "─".repeat(w.saturating_sub(2)));
    buf.set_line(area.x, row(h - 1), &Line::raw(bottom), area.width);
    let put = |y: usize, body: Vec<Span<'static>>, buf: &mut Buffer| {
        let mut out = vec![Span::raw("│ ")];
        let body = crate::view::fit(body, bw);
        let pad = bw.saturating_sub(crate::view::width(&body));
        out.extend(body);
        out.push(Span::raw(" ".repeat(pad)));
        out.push(Span::raw(" │"));
        buf.set_line(area.x, row(y), &Line::from(out), area.width);
    };
    let mut inner = h - 2;
    let mut y = 1;
    for y in 1..=inner {
        put(y, Vec::new(), buf);
    }
    // The phone's mode line at the foot, inside the frame, as on the phone nav.
    if let Some(f) = &view.footer {
        put(inner, spans(f, look, bw), buf);
        inner -= 1;
    }
    let Some(spot) = view.spot else {
        let say = view
            .note
            .unwrap_or("move to an agent or a pane to see it here");
        // A float only tall enough for its footer keeps the footer.
        if y <= inner {
            put(y, vec![Span::styled(say.to_owned(), look.muted())], buf);
        }
        return;
    };
    let text = view.screen.map(crate::peek::plain);
    for l in crate::peek::head_lines(&spot.head, look.icons, text.as_deref(), bw) {
        if y > inner {
            return;
        }
        put(y, spans(&l, look, bw), buf);
        y += 1;
    }
    let rows = (inner + 1).saturating_sub(y);
    if let Some(note) = view.note {
        if rows > 0 {
            put(y, vec![Span::styled(note.to_owned(), look.muted())], buf);
        }
        return;
    }
    let Some(screen) = view.screen else {
        if rows > 0 {
            put(y, vec![Span::styled("⋯".to_owned(), look.muted())], buf);
        }
        return;
    };
    for l in crate::peek::mirror_rows(screen, rows) {
        put(y, l.clone(), buf);
        y += 1;
    }
}

/// Draw the nav, and the float when the nav draws it itself
/// ([`crate::peek::PeekMode::Inline`]): beside the rows where there is room
/// ([`crate::peek::fits_beside`]), else over them, as on the phone, with what goes
/// back to them. A line being typed or an overlay shows the nav itself.
pub fn render_nav_peek(
    nav: &mut Nav,
    look: &Look,
    area: Rect,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    if nav.peek_view().is_none() || nav.input().is_some() || nav.overlay().is_some() {
        return render_nav(nav, look, area, buf);
    }
    if !nav.phone() && crate::peek::fits_beside(area.width) {
        let nav_w = crate::peek::NAV_COLS.min(area.width);
        let left = Rect {
            width: nav_w,
            ..area
        };
        let right = Rect {
            x: area.x + nav_w,
            width: area.width - nav_w,
            ..area
        };
        let at = render_nav(nav, look, left, buf);
        if let Some(view) = nav.peek_view() {
            render_peek(view, look, right, buf);
        }
        return at;
    }
    // Over the rows: the keys still move the cursor, and the float follows it. It
    // wears the phone nav's frame, its mode line inside at the foot.
    let footer = mode_line_with(nav, look.icons, usize::from(area.width).saturating_sub(4));
    if let Some(mut view) = nav.peek_view() {
        view.footer = Some(footer);
        render_peek(view, look, area, buf);
    }
    // No row is drawn, so no row takes a tap.
    nav.set_frame(Vec::new(), usize::from(area.height));
    None
}
