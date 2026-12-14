//! Drawing `tde observe`, after boards SurfObserve and SurfEmpty.
//!
//! ```text
//! ╭─ tde · observe ─────────────────────────────── api · my-host ─╮
//! │ / api                                                 3 of 8  │
//! │                                                               │
//! │ LOGS · api on my-host                                         │
//! │ ▌≡ journald api.service, follow                         lnav  │
//! │  ≡ coolify api-app container (api)                      lnav  │
//! │                                                               │
//! │ METRICS                                                       │
//! │  ≈ netdata my-host · api values                     visidata  │
//! │                                                               │
//! │ THE COMMAND · tde writes it, the pane runs it                 │
//! │ $ ssh -- my-host 'journalctl -u api.service -f -o json' \     │
//! │     | jq -c '{t: .__REALTIME_TIMESTAMP, m: .MESSAGE}' \       │
//! │     | lnav                                                    │
//! │                                                               │
//! │ OPEN IN                                                       │
//! │  ⏎  new pane beside    t  new tab    y  copy    e  edit first │
//! │                                                               │
//! │ ? where the sources come from                                 │
//! │  NOR  esc close                                               │
//! ╰───────────────────────────────────────────────────────────────╯
//! ```
//!
//! A down host and a target no adapter knows draw the SurfEmpty states instead of
//! the list. Every color is a theme token.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::observe::{Source, THIS_MACHINE};
use tde_core::ticket::printable;
use tde_core::{SignalKind, State};

use crate::observe::{Input, Observe, Phase};
use crate::view::{Look, badge, fit, spread, width};

type Spans = Vec<Span<'static>>;

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// `tde · observe`'s frame title and the right side of its top edge.
fn top(o: &Observe, look: &Look, w: usize) -> Spans {
    let edge = look.muted();
    let title = vec![Span::styled("tde · observe", bold())];
    let right = vec![Span::raw(printable(&match o.host() {
        Some(h) => format!("{} · {h}", o.target()),
        None => o.target().to_owned(),
    }))];
    let mut left = vec![Span::styled("╭─ ", edge)];
    left.extend(title);
    left.push(Span::raw(" "));
    let rw = width(&right);
    let fill = w.saturating_sub(width(&left) + rw + 4);
    left.push(Span::styled("─".repeat(fill), edge));
    left.push(Span::raw(" "));
    left.extend(right);
    left.push(Span::styled(" ─╮", edge));
    fit(left, w)
}

fn put(buf: &mut Buffer, area: Rect, y: usize, line: Spans) {
    let (Ok(y), w) = (u16::try_from(y), area.width) else {
        return;
    };
    if y >= area.height {
        return;
    }
    let line = fit(line, usize::from(w));
    buf.set_line(area.x, area.y + y, &Line::from(line), w);
}

/// A body line inside the frame.
fn side(line: Spans, look: &Look, w: usize) -> Spans {
    let inner = w.saturating_sub(4);
    let line = fit(line, inner);
    let pad = inner.saturating_sub(width(&line));
    let mut out = vec![Span::styled("│ ", look.muted())];
    out.extend(line);
    out.push(Span::raw(" ".repeat(pad)));
    out.push(Span::styled(" │", look.muted()));
    out
}

/// The glyph of a kind: `≡` logs, `≈` metrics.
const fn mark(kind: SignalKind) -> &'static str {
    match kind {
        SignalKind::Logs => "≡",
        SignalKind::Metrics => "≈",
    }
}

/// One source row, `w` wide: the focus bar, the mark, the adapter, the label, and
/// the tool flush right.
fn row(s: &Source, focused: bool, look: &Look, w: usize) -> Spans {
    let bar = if focused {
        Span::styled("▌", look.accent())
    } else {
        Span::raw(" ")
    };
    let name = if focused { bold() } else { Style::new() };
    let left = vec![
        bar,
        Span::styled(mark(s.kind), look.accent()),
        Span::raw(" "),
        Span::styled(s.origin.name(), look.muted()),
        Span::raw(" "),
        Span::styled(printable(&s.label), name),
    ];
    let right = if s.tool.is_empty() {
        Vec::new()
    } else {
        vec![Span::styled(printable(&s.tool), look.muted())]
    };
    spread(left, right, w)
}

/// The pipe stages of a shell line: split at each ` | ` outside quotes, so a `|`
/// inside a jq filter stays in its stage.
fn stages(command: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut quote, mut escaped, mut start) = (None, false, 0);
    let bytes = command.as_bytes();
    for (i, c) in command.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (None, '\\') => escaped = true,
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => escaped = true,
            (None, '|')
                if i > start
                    && bytes.get(i - 1) == Some(&b' ')
                    && bytes.get(i + 1) == Some(&b' ') =>
            {
                out.push(&command[start..i - 1]);
                start = i + 2;
            }
            _ => {}
        }
    }
    out.push(&command[start.min(command.len())..]);
    out
}

/// The command as the board shows it: one line per pipe stage, each but the last
/// ending in ` \`, the stages after the first indented under `$`.
pub fn command_lines(command: &str) -> Vec<String> {
    let stages = stages(command);
    let n = stages.len();
    stages
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let lead = if i == 0 { "$ " } else { "    | " };
            let tail = if i + 1 < n { " \\" } else { "" };
            format!("{lead}{s}{tail}")
        })
        .collect()
}

/// The edited command, wrapped to `w` columns, the cursor drawn reversed. Each
/// character counts one column: a command line is ASCII but for a rare label.
fn edit_lines(text: &str, at: usize, look: &Look, w: usize) -> Vec<Spans> {
    let mut chars: Vec<char> = text.chars().collect();
    // The cursor past the end sits on a blank.
    chars.push(' ');
    let room = w.saturating_sub(2).max(1);
    let cursor = Style::new().add_modifier(Modifier::REVERSED);
    chars
        .chunks(room)
        .enumerate()
        .map(|(row, chunk)| {
            let lead = if row == 0 {
                Span::styled("$ ", look.accent())
            } else {
                Span::raw("  ")
            };
            let mut line = vec![lead];
            for (i, c) in chunk.iter().enumerate() {
                let style = if row * room + i == at {
                    cursor
                } else {
                    Style::new()
                };
                line.push(Span::styled(printable(&c.to_string()), style));
            }
            line
        })
        .collect()
}

/// `text` broken into lines of at most `w` columns at spaces, each indented two.
fn wrap(text: &str, w: usize, style: Style) -> Vec<Spans> {
    let room = w.saturating_sub(3).max(10);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && width(&[Span::raw(format!("{line} {word}"))]) > room {
            out.push(vec![Span::styled(format!("  {line}"), style)]);
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(vec![Span::styled(format!("  {line}"), style)]);
    }
    out
}

/// The list, its sections and the command, or what stands in for them.
fn body(o: &Observe, look: &Look, w: usize, room: usize) -> Vec<Spans> {
    if o.help() {
        return help(look);
    }
    let visible = o.visible();
    let host = o.host().unwrap_or(THIS_MACHINE);
    let mut out: Vec<Spans> = Vec::new();
    match o.phase() {
        Phase::Looking if visible.is_empty() => {
            out.push(Vec::new());
            out.push(vec![Span::styled(
                format!("  Looking for sources on {}…", printable(host)),
                look.muted(),
            )]);
            return out;
        }
        Phase::Down(why) => {
            out.extend(down(o, why, look, w));
            if visible.is_empty() {
                return out;
            }
            out.push(Vec::new());
        }
        Phase::Up { adapters, problems } if visible.is_empty() => {
            return none(o, adapters, problems, look, w);
        }
        _ => {}
    }
    // Rows, with a section heading where the kind changes, scrolled to the cursor.
    let mut rows: Vec<(Option<usize>, Spans)> = Vec::new();
    let mut last = None;
    for (i, s) in visible.iter().enumerate() {
        if last != Some(s.kind) {
            if last.is_some() {
                rows.push((None, Vec::new()));
            }
            let heading = match (s.kind, last) {
                (SignalKind::Logs, _) | (SignalKind::Metrics, None) if o.untouched() => {
                    format!(
                        "{} · {} on {host}",
                        s.kind.word().to_uppercase(),
                        o.target()
                    )
                }
                (SignalKind::Logs, _) | (SignalKind::Metrics, None) => {
                    format!("{} on {host}", s.kind.word().to_uppercase())
                }
                (SignalKind::Metrics, Some(_)) => "METRICS".to_owned(),
            };
            rows.push((None, vec![Span::styled(printable(&heading), bold())]));
            last = Some(s.kind);
        }
        rows.push((Some(i), row(s, i == o.cursor(), look, w)));
    }
    let command = o.command().unwrap_or_default();
    let cmd_lines = match o.input() {
        Input::Edit(text, _) => text.chars().count() / w.saturating_sub(2).max(1) + 1,
        _ => command_lines(&command).len(),
    };
    // What follows the list: a gap, the command's heading and lines, a gap, OPEN IN
    // and its keys.
    let after = 1 + 1 + cmd_lines + 1 + 2;
    let fit_rows = room.saturating_sub(out.len() + after).max(3);
    let at = rows
        .iter()
        .position(|(i, _)| *i == Some(o.cursor()))
        .unwrap_or(0);
    let first = at.saturating_sub(fit_rows.saturating_sub(1));
    out.extend(rows.into_iter().skip(first).take(fit_rows).map(|(_, l)| l));
    out.push(Vec::new());
    out.push(vec![
        Span::styled("THE COMMAND", bold()),
        Span::styled(" · tde writes it, the pane runs it", look.muted()),
    ]);
    match o.input() {
        Input::Edit(text, at) => out.extend(edit_lines(text, *at, look, w)),
        _ => out.extend(
            command_lines(&command)
                .into_iter()
                .map(|l| vec![Span::raw(printable(&l))]),
        ),
    }
    out.push(Vec::new());
    out.push(vec![Span::styled("OPEN IN", bold())]);
    let keys: &[(&str, &str)] = match o.input() {
        Input::Edit(..) => &[
            ("⏎", "new pane beside"),
            ("C-t", "new tab"),
            ("esc", "cancel"),
        ],
        _ => &[
            ("⏎", "new pane beside"),
            ("t", "new tab"),
            ("y", "copy"),
            ("e", "edit first"),
        ],
    };
    let mut line = Vec::new();
    for (k, what) in keys {
        line.push(Span::raw(" "));
        line.push(Span::styled(format!("{k:<2}"), look.accent()));
        line.push(Span::raw(format!(" {what}   ")));
    }
    out.push(line);
    out
}

/// SurfEmpty's down host: what failed, that tde has no list to show, and the keys.
fn down(o: &Observe, why: &str, look: &Look, w: usize) -> Vec<Spans> {
    let host = o.host().unwrap_or(THIS_MACHINE);
    let mut keys = vec![
        Span::raw("  "),
        Span::styled("C-r", look.accent()),
        Span::raw(" retry"),
    ];
    if !o.visible().is_empty() {
        keys.extend([
            Span::raw("   "),
            Span::styled("y", look.accent()),
            Span::raw(" copy the commands anyway"),
        ]);
    }
    let mut out = vec![
        Vec::new(),
        vec![
            Span::raw("  "),
            Span::styled(look.icons.state(State::Error), look.state(State::Error)),
            Span::styled(format!(" {} is down", printable(host)), bold()),
        ],
        Vec::new(),
    ];
    out.extend(wrap(&printable(why), w, look.muted()));
    out.extend(wrap(
        "Sources need the host, and tde keeps no list of them.",
        w,
        Style::new(),
    ));
    out.push(Vec::new());
    out.push(keys);
    out
}

/// SurfEmpty's no source: the target, the adapters asked, what failed (so an
/// adapter that could not answer is not taken for one that has nothing), and the
/// keys.
fn none(
    o: &Observe,
    adapters: &[&'static str],
    problems: &[String],
    look: &Look,
    w: usize,
) -> Vec<Spans> {
    let host = o.host().unwrap_or(THIS_MACHINE);
    let what = if o.untouched() {
        format!("No sources for \"{}\"", printable(o.target()))
    } else {
        format!("Nothing matches \"{}\"", printable(o.query()))
    };
    let asked = if adapters.is_empty() && !problems.is_empty() {
        [
            format!("Nothing answered on {}.", printable(host)),
            String::new(),
        ]
    } else if adapters.is_empty() {
        [
            format!("Nothing answered on {}:", printable(host)),
            "no systemd units, no containers.".to_owned(),
        ]
    } else {
        [
            "No adapter knows a service by that name".to_owned(),
            format!("on {} ({}).", printable(host), adapters.join(", ")),
        ]
    };
    let mut out = vec![
        Vec::new(),
        vec![Span::styled(format!("  {what}"), bold())],
        Vec::new(),
        vec![Span::raw(format!("  {}", asked[0]))],
    ];
    if !asked[1].is_empty() {
        out.push(vec![Span::raw(format!("  {}", asked[1]))]);
    }
    for p in problems {
        out.extend(wrap(
            &format!("{} {}", look.icons.state(State::Error), printable(p)),
            w,
            look.state(State::Error),
        ));
    }
    out.extend([
        Vec::new(),
        vec![
            Span::raw("  "),
            Span::styled("/", look.accent()),
            Span::raw(" search all sources   "),
            Span::styled("?", look.accent()),
            Span::raw(" add your own"),
        ],
    ]);
    out
}

/// Where the sources come from (`?`).
fn help(look: &Look) -> Vec<Spans> {
    let text = [
        ("WHERE THE SOURCES COME FROM", true),
        ("", false),
        (
            "journald  every service unit, the system's and the user's",
            false,
        ),
        ("docker    every container `docker ps` lists", false),
        ("coolify   containers labelled coolify.managed=true", false),
        (
            "traefik   a traefik container's access log, kept to target.*",
            false,
        ),
        (
            "netdata   a netdata container or unit: the target's values",
            false,
        ),
        ("", false),
        (
            "Asked in one run, over ssh with --host. tde keeps nothing:",
            false,
        ),
        ("C-r asks again.", false),
        ("", false),
        ("ADD YOUR OWN in the config, observe.sources:", true),
        ("  - name: nginx access log", false),
        ("    targets: [api]", false),
        (
            "    command: ssh {host} tail -F /var/log/{target}.log | lnav",
            false,
        ),
        ("", false),
        ("esc back", false),
    ];
    text.iter()
        .map(|(t, head)| {
            let style = if *head { bold() } else { Style::new() };
            vec![Span::styled(format!("  {t}"), style)]
        })
        .map(|l| {
            if l.first().is_some_and(|s| s.content.trim() == "esc back") {
                vec![
                    Span::raw("  "),
                    Span::styled("esc", look.accent()),
                    Span::raw(" back"),
                ]
            } else {
                l
            }
        })
        .collect()
}

/// The mode line: the mode, then a message or the keys of the mode.
fn footer(o: &Observe, look: &Look, w: usize) -> Spans {
    let (mode, keys): (&str, &[(&str, &str)]) = match o.input() {
        Input::Normal if o.help() => (" NOR ", &[("esc", "back")]),
        Input::Normal => (
            " NOR ",
            &[("/", "search"), ("C-r", "retry"), ("esc", "close")],
        ),
        Input::Search => (
            " INS ",
            &[("⏎", "keep"), ("C-u", "clear"), ("esc", "normal")],
        ),
        Input::Edit(..) => (" INS ", &[("⏎", "open"), ("esc", "normal")]),
    };
    let mut left = vec![badge(mode, look.theme.accent)];
    let right = match o.message() {
        Some(Ok(m)) => vec![Span::styled(printable(m), look.state(State::Done))],
        Some(Err(m)) => vec![Span::styled(printable(m), look.state(State::Error))],
        None => Vec::new(),
    };
    for (k, what) in keys {
        left.push(Span::raw("  "));
        left.push(Span::styled(*k, look.muted()));
        left.push(Span::raw(format!(" {what}")));
    }
    spread(left, right, w)
}

/// Draw the picker into `area`.
pub fn render_observe(o: &Observe, look: &Look, area: Rect, buf: &mut Buffer) {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 10 || h < 4 {
        return;
    }
    let inner = w.saturating_sub(4);
    put(buf, area, 0, top(o, look, w));
    // The search line, with the count flush right.
    let search_style = if matches!(o.input(), Input::Search) {
        look.accent()
    } else {
        look.muted()
    };
    let count = format!("{} of {}", o.visible().len(), o.all().len());
    let mut q = vec![
        Span::styled("/ ", search_style),
        Span::raw(printable(o.query())),
    ];
    if matches!(o.input(), Input::Search) {
        q.push(Span::styled(
            " ",
            Style::new().add_modifier(Modifier::REVERSED),
        ));
    }
    let query = spread(q, vec![Span::styled(count, look.muted())], inner);
    // Rows 1.. are the body; the last two inside are the help hint and the footer.
    let room = h.saturating_sub(2 + 2 + 2);
    let mut lines = vec![query, Vec::new()];
    lines.extend(body(o, look, inner, room));
    lines.truncate(room + 2);
    while lines.len() < room + 2 {
        lines.push(Vec::new());
    }
    lines.push(if o.help() {
        Vec::new()
    } else {
        vec![
            Span::styled("?", look.accent()),
            Span::raw(" where the sources come from"),
        ]
    });
    lines.push(footer(o, look, inner));
    for (i, l) in lines.into_iter().enumerate() {
        put(buf, area, i + 1, side(l, look, w));
    }
    put(
        buf,
        area,
        h - 1,
        vec![Span::styled(
            format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
            look.muted(),
        )],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::tests::up;
    use tde_core::observe::{Found, Viewer, journald, netdata};
    use tde_core::{IconSet, Theme};

    fn look() -> Look {
        Look::new(Theme::default(), IconSet::Unicode)
    }

    fn text(o: &Observe, w: u16, h: u16) -> String {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        render_observe(o, &look(), area, &mut buf);
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn picker() -> Observe {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.answer(up(
            vec![
                journald(Some("my-host"), "api.service"),
                netdata(Some("my-host"), "api", Viewer::Visidata),
                journald(Some("my-host"), "sshd.service"),
            ],
            vec!["journald", "netdata"],
        ));
        o
    }

    #[test]
    fn the_board_shows_sections_the_command_and_the_keys() {
        let t = text(&picker(), 100, 30);
        for want in [
            "tde · observe",
            "api · my-host",
            "/ api",
            "2 of 3",
            "LOGS · api on my-host",
            "▌≡ journald api.service, follow",
            "METRICS",
            "≈ netdata my-host · api values",
            "THE COMMAND",
            "$ ssh -- my-host 'journalctl -u api.service -f -o json' \\",
            "    | lnav",
            "new pane beside",
            "edit first",
            "? where the sources come from",
            "NOR",
        ] {
            assert!(t.contains(want), "{want:?} in\n{t}");
        }
    }

    #[test]
    fn a_down_host_and_an_unknown_target_draw_the_empty_states() {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.down("ssh: connect to host my-host port 22: No route to host".to_owned());
        let t = text(&o, 60, 16);
        assert!(t.contains("✗ my-host is down"), "{t}");
        assert!(t.contains("C-r retry"), "{t}");
        assert!(!t.contains("copy the commands anyway"), "{t}");

        let mut o = Observe::new("thing", Some("my-host"), None, Vec::new());
        o.answer(up(
            vec![journald(Some("my-host"), "api.service")],
            vec!["journald", "docker"],
        ));
        let t = text(&o, 60, 16);
        assert!(t.contains("No sources for \"thing\""), "{t}");
        assert!(t.contains("(journald, docker)"), "{t}");
        assert!(t.contains("/ search all sources"), "{t}");

        // docker could not answer: the empty state says so, not just "nothing".
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.answer(Found::Up {
            sources: Vec::new(),
            adapters: Vec::new(),
            problems: vec!["docker: permission denied".to_owned()],
        });
        let t = text(&o, 60, 16);
        assert!(t.contains("Nothing answered on my-host."), "{t}");
        assert!(t.contains("✗ docker: permission denied"), "{t}");
        assert!(!t.contains("no containers"), "{t}");
    }

    #[test]
    fn the_phone_width_still_draws_the_frame() {
        let t = text(&picker(), 50, 24);
        assert!(t.lines().all(|l| l.chars().count() <= 50), "{t}");
        assert!(t.contains("tde · observe"), "{t}");
        assert!(t.contains("THE COMMAND"), "{t}");
    }

    #[test]
    fn commands_break_at_each_pipe() {
        assert_eq!(
            command_lines("a b | c | d"),
            ["$ a b \\", "    | c \\", "    | d"]
        );
        assert_eq!(command_lines("solo"), ["$ solo"]);
        assert_eq!(
            command_lines("x 2>&1 | jq 'a | b' | vd \"c | d\""),
            ["$ x 2>&1 \\", "    | jq 'a | b' \\", "    | vd \"c | d\""]
        );
    }
}
