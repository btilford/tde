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
//! the list; a down host's last list follows its state, greyed. As the board has
//! it, a down host's body holds no raw error: why it is down is on the footer, and
//! behind `?`. `--full` draws the
//! phone's layout (board SurfPhoneMore) instead, and says what a tap hits. Every
//! color is a theme token.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tde_core::observe::{Origin, Source, THIS_MACHINE};
use tde_core::text::clean_line;
use tde_core::ticket::printable;
use tde_core::{SignalKind, State};

use crate::observe::{Hit, Input, Kept, Observe, ObserveAction, Phase};
use crate::view::{Look, fit, spread, width};

type Spans = Vec<Span<'static>>;

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// `tde · observe`'s frame title and the right side of its top edge: the target
/// and host, or on the phone `tde` and `observe`, as board SurfPhoneMore has it.
fn top(o: &Observe, look: &Look, w: usize) -> Spans {
    let edge = look.muted();
    let (title, right) = if o.full() {
        (
            vec![Span::styled("tde", bold())],
            vec![Span::styled("observe", look.muted())],
        )
    } else {
        (
            vec![Span::styled("tde · observe", bold())],
            vec![Span::raw(printable(&match (o.host(), o.env()) {
                (Some(h), Some(e)) => format!("{} · {h} · {e}", o.target()),
                (Some(h), None) => format!("{} · {h}", o.target()),
                (None, Some(e)) => format!("{} · {e}", o.target()),
                (None, None) => o.target().to_owned(),
            }))],
        )
    };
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
    let mut out = vec![Span::styled("│ ", look.faint())];
    out.extend(line);
    out.push(Span::raw(" ".repeat(pad)));
    out.push(Span::styled(" │", look.faint()));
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
/// the tool flush right. A greyed row (a down host's last list) is all muted. The
/// phone's row (`short`) has the label up to its first comma and no tool.
fn row(s: &Source, focused: bool, greyed: bool, short: bool, look: &Look, w: usize) -> Spans {
    let bar = if focused {
        Span::styled("▌", look.accent())
    } else {
        Span::raw(" ")
    };
    let mut name = if focused { bold() } else { Style::new() };
    let (mut glyph, mut adapter) = (look.accent(), look.muted());
    if greyed {
        name = look.muted();
        glyph = look.muted();
        adapter = look.muted();
    }
    let label = if short {
        s.label.split(", ").next().unwrap_or_default()
    } else {
        &s.label
    };
    let left = vec![
        bar,
        Span::styled(mark(s.kind), glyph),
        Span::raw(" "),
        Span::styled(s.origin.name(), adapter),
        Span::raw(" "),
        Span::styled(printable(label), name),
    ];
    let right = if short {
        Vec::new()
    } else if let Some(program) = s.missing.as_ref().and(s.needs.as_ref()) {
        vec![Span::styled(
            printable(&format!("{program} not on PATH")),
            look.muted(),
        )]
    } else if s.tool.is_empty() {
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
        return help(o, look, w);
    }
    let visible = o.rows();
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
        Phase::Down { last, .. } => {
            out.extend(down(o, last, look, w));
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
    // Rows, with a section heading where the kind changes, and one more where a
    // section's hosted providers start (they run here, not on the host, so the
    // host's heading must not cover them), scrolled to the cursor.
    let mut rows: Vec<(Option<usize>, Spans)> = Vec::new();
    let mut last: Option<(SignalKind, bool)> = None;
    for (i, r) in visible.iter().enumerate() {
        let s = r.source;
        let hosted = matches!(s.origin, Origin::Provider(_));
        if last != Some((s.kind, hosted)) {
            if last.is_some() {
                rows.push((None, Vec::new()));
            }
            let word = s.kind.word().to_uppercase();
            let heading = if hosted {
                format!("{word} · hosted · runs on this machine")
            } else if s.kind == SignalKind::Logs || last.is_none() {
                if o.untouched() {
                    format!("{word} · {} on {host}", o.target())
                } else {
                    format!("{word} on {host}")
                }
            } else {
                word
            };
            rows.push((None, vec![Span::styled(printable(&heading), bold())]));
            last = Some((s.kind, hosted));
        }
        rows.push((Some(i), row(s, i == o.cursor(), r.greyed, false, look, w)));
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
    let k = |a: ObserveAction| o.keys().hint(a);
    let keys: Vec<(String, &str)> = match o.input() {
        Input::Edit(..) => vec![
            ("⏎".to_owned(), "new pane beside"),
            ("C-t".to_owned(), "new tab"),
            ("esc".to_owned(), "cancel"),
        ],
        // A down host's greyed source is only copied.
        _ if o.selected_greyed() => {
            vec![(
                k(ObserveAction::Copy),
                "copy the commands, for when it is back",
            )]
        }
        _ => vec![
            (k(ObserveAction::Open), "new pane beside"),
            (k(ObserveAction::Tab), "new tab"),
            (k(ObserveAction::Copy), "copy"),
            (k(ObserveAction::Edit), "edit first"),
        ],
    };
    let mut line = Vec::new();
    for (k, what) in keys.iter().filter(|(k, _)| !k.is_empty()) {
        line.push(Span::raw(" "));
        line.push(Span::styled(format!("{k:<2}"), look.accent()));
        line.push(Span::raw(format!(" {what}   ")));
    }
    out.push(line);
    out
}

/// SurfEmpty's down host: that it is down, how old the last list is (or that
/// there is none, or that it could not be read), and the keys. Why it is down is on
/// the footer and behind `?`, not here: the board's body holds no raw error.
fn down(o: &Observe, last: &Kept, look: &Look, w: usize) -> Vec<Spans> {
    let host = o.host().unwrap_or(THIS_MACHINE);
    let mut keys = vec![Span::raw("  ")];
    let retry = o.keys().hint(ObserveAction::Retry);
    if !retry.is_empty() {
        keys.extend([Span::styled(retry, look.accent()), Span::raw(" retry   ")]);
    }
    let copy = o.keys().hint(ObserveAction::Copy);
    if !o.visible().is_empty() && !copy.is_empty() {
        keys.extend([
            Span::styled(copy, look.accent()),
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
    let said = match last {
        Kept::Age(age) => format!(
            "Sources need the host. The last list is from {}, and every source is greyed.",
            tde_core::observe::ago(*age)
        ),
        Kept::None => "Sources need the host, and there is no earlier list of them.".to_owned(),
        Kept::Unread(e) => format!(
            "Sources need the host, and the last list could not be read: {}",
            printable(&clean_line(e))
        ),
    };
    out.extend(wrap(&said, w, Style::new()));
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
    let (search, help) = (
        o.keys().hint(ObserveAction::Search),
        o.keys().hint(ObserveAction::Help),
    );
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
            Span::styled(search, look.accent()),
            Span::raw(" search all sources   "),
            Span::styled(help, look.accent()),
            Span::raw(" add your own"),
        ],
    ]);
    out
}

/// The key that leaves the help: `?`'s own, else close's, as `keys.observe` binds
/// them.
fn back_key(o: &Observe) -> String {
    let k = o.keys().hint(ObserveAction::Help);
    if k.is_empty() {
        o.keys().hint(ObserveAction::Quit)
    } else {
        k
    }
}

/// Where the sources come from (`?`), and why the host is down when it is.
fn help(o: &Observe, look: &Look, w: usize) -> Vec<Spans> {
    let mut out: Vec<Spans> = Vec::new();
    if let Phase::Down { why, .. } = o.phase() {
        let host = o.host().unwrap_or(THIS_MACHINE);
        out.push(vec![Span::styled(
            format!("  WHY {} IS DOWN", printable(host).to_uppercase()),
            bold(),
        )]);
        out.extend(wrap(&printable(&clean_line(why)), w, look.muted()));
        out.push(Vec::new());
    }
    let retry = o.keys().hint(ObserveAction::Retry);
    let again = if retry.is_empty() {
        "--fresh forgets the last list.".to_owned()
    } else {
        format!("{retry} asks again; --fresh forgets the last list.")
    };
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
            "traefik   a traefik container's access log, kept to target.*,",
            false,
        ),
        (
            "          and its request rate: the last hour from Prometheus",
            false,
        ),
        ("          on the host, else two samples 10s apart", false),
        (
            "netdata   a netdata container or unit: the target's values,",
            false,
        ),
        ("          and its dashboard in the browser", false),
        (
            "hosted    observe.providers: CloudWatch, GCP, Datadog, Dash0,",
            false,
        ),
        (
            "          Elastic, OpenSearch, Loki, Azure, Splunk, New Relic;",
            false,
        ),
        (
            "          their CLI runs on this machine, never over ssh",
            false,
        ),
        ("", false),
        (
            "Asked in one run, over ssh with --host. tde keeps the names it",
            false,
        ),
        (
            "found, never a log or a metric, so a down host shows its last list.",
            false,
        ),
        (again.as_str(), false),
        ("", false),
        ("ADD YOUR OWN in the config, observe.sources:", true),
        ("  - name: nginx access log", false),
        ("    targets: [api]", false),
        (
            "    command: ssh {host} tail -F /var/log/{target}.log | lnav",
            false,
        ),
        ("", false),
        (
            "Keys: keys.observe in the config, tde keys for the names.",
            false,
        ),
        ("", false),
    ];
    out.extend(text.iter().map(|(t, head)| {
        let style = if *head { bold() } else { Style::new() };
        vec![Span::styled(format!("  {t}"), style)]
    }));
    out.push(vec![
        Span::raw("  "),
        Span::styled(back_key(o), look.accent()),
        Span::raw(" back"),
    ]);
    out
}

/// The mode line: the mode, then a message or the keys of the mode.
fn footer(o: &Observe, look: &Look, w: usize) -> Spans {
    let k = |a: ObserveAction| o.keys().hint(a);
    let own = |pairs: &[(&str, &'static str)]| -> Vec<(String, &'static str)> {
        pairs.iter().map(|(k, w)| ((*k).to_owned(), *w)).collect()
    };
    let down = match o.phase() {
        Phase::Down { why, .. } => Some(why),
        _ => None,
    };
    let (mode, keys): (&str, Vec<(String, &str)>) = match o.input() {
        Input::Normal if o.help() => (" NOR ", vec![(back_key(o), "back")]),
        // Board SurfEmpty: a down host's footer only closes; retry and copy are in
        // the body, and why it is down is on the right.
        Input::Normal if down.is_some() => (" NOR ", vec![(k(ObserveAction::Quit), "close")]),
        Input::Normal => {
            let mut keys = vec![
                (k(ObserveAction::Search), "search"),
                (k(ObserveAction::Retry), "retry"),
            ];
            if !o.envs().is_empty() {
                keys.push((k(ObserveAction::Env), "env"));
            }
            keys.push((k(ObserveAction::Quit), "close"));
            (" NOR ", keys)
        }
        Input::Search if o.full() => (" INS ", own(&[("esc", "normal")])),
        Input::Search => (
            " INS ",
            own(&[("⏎", "keep"), ("C-u", "clear"), ("esc", "normal")]),
        ),
        Input::Edit(..) => (" INS ", own(&[("⏎", "open"), ("esc", "normal")])),
    };
    let keys: Vec<(String, &str)> = keys.into_iter().filter(|(k, _)| !k.is_empty()).collect();
    let kind = if mode == " NOR " {
        crate::view::ModeBadge::Normal
    } else {
        crate::view::ModeBadge::Insert
    };
    let mut left = vec![crate::view::mode_badge(mode, kind, look)];
    let right = match (o.message(), down) {
        (Some(Ok(m)), _) => vec![Span::styled(printable(m), look.state(State::Done))],
        (Some(Err(m)), _) => vec![Span::styled(printable(m), look.state(State::Error))],
        (None, Some(why)) if !o.help() => {
            vec![Span::styled(printable(&clean_line(why)), look.muted())]
        }
        (None, _) => Vec::new(),
    };
    for (k, what) in keys {
        left.push(Span::raw("  "));
        left.push(Span::styled(k, look.muted()));
        left.push(Span::raw(format!(" {what}")));
    }
    spread(left, right, w)
}

/// Draw the picker into `area`. Returns what a tap on each line hits, by row of
/// `area`: only the phone's layout (`--full`) has any.
pub fn render_observe(o: &Observe, look: &Look, area: Rect, buf: &mut Buffer) -> Vec<(u16, Hit)> {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    if w < 10 || h < 4 {
        return Vec::new();
    }
    if o.full() {
        return render_phone(o, look, area, buf);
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
    let help = o.keys().hint(ObserveAction::Help);
    lines.push(if o.help() || help.is_empty() {
        Vec::new()
    } else {
        vec![
            Span::styled(help, look.accent()),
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
    Vec::new()
}

/// The command as the phone shows it: the first stage cut to fit with `…`, then
/// the last, after `|`, as board SurfPhoneMore has it.
fn phone_command(command: &str, w: usize) -> Vec<String> {
    let stages = stages(command);
    let cut = |s: String| -> String {
        if s.chars().count() <= w {
            s
        } else {
            let mut t: String = s.chars().take(w.saturating_sub(1)).collect();
            t.push('…');
            t
        }
    };
    let mut out = vec![cut(format!(
        "$ {}",
        stages.first().copied().unwrap_or_default()
    ))];
    if let Some(last) = stages.get(1..).and_then(<[&str]>::last) {
        out.push(cut(format!("  | {last}")));
    }
    out
}

/// `--full`, the phone (board SurfPhoneMore): `tde` and `observe` on the frame,
/// the search line, the sources without sections or tools, the command in two
/// lines, and a button to open it. Every line a tap can hit is returned.
fn render_phone(o: &Observe, look: &Look, area: Rect, buf: &mut Buffer) -> Vec<(u16, Hit)> {
    let w = usize::from(area.width);
    let h = usize::from(area.height);
    let inner = w.saturating_sub(4);
    put(buf, area, 0, top(o, look, w));
    let search_style = if matches!(o.input(), Input::Search) {
        look.accent()
    } else {
        look.muted()
    };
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
    let count = format!("{} of {}", o.visible().len(), o.all().len());
    let mut lines: Vec<(Spans, Option<Hit>)> = vec![
        (
            spread(q, vec![Span::styled(count, look.muted())], inner),
            None,
        ),
        (Vec::new(), None),
    ];
    // The body: what stands in for the list, or before it, then the rows.
    let room = h.saturating_sub(2 + 1);
    let visible = o.visible();
    let host = o.host().unwrap_or(THIS_MACHINE);
    let mut only_state = false;
    match o.phase() {
        _ if o.help() => {
            lines.extend(help(o, look, inner).into_iter().map(|l| (l, None)));
            only_state = true;
        }
        Phase::Looking if visible.is_empty() => {
            lines.push((
                vec![Span::styled(
                    format!("  Looking for sources on {}…", printable(host)),
                    look.muted(),
                )],
                None,
            ));
            only_state = true;
        }
        Phase::Down { last, .. } => {
            lines.extend(down(o, last, look, inner).into_iter().map(|l| (l, None)));
            lines.push((Vec::new(), None));
            only_state = visible.is_empty();
        }
        Phase::Up { adapters, problems } if visible.is_empty() => {
            lines.extend(
                none(o, adapters, problems, look, inner)
                    .into_iter()
                    .map(|l| (l, None)),
            );
            only_state = true;
        }
        _ => {}
    }
    if !only_state {
        let command = o.command().unwrap_or_default();
        let cmd: Vec<Spans> = match o.input() {
            Input::Edit(text, at) => edit_lines(text, *at, look, inner),
            _ => phone_command(&command, inner)
                .into_iter()
                .map(|l| vec![Span::raw(printable(&l))])
                .collect(),
        };
        let openable = o.selected().is_some() && !o.selected_greyed();
        // A gap, the command, a gap, the button.
        let after = 1 + cmd.len() + if openable { 2 } else { 0 };
        let fit_rows = room.saturating_sub(lines.len() + after).max(1);
        let first = o.cursor().saturating_sub(fit_rows.saturating_sub(1));
        for (i, r) in o.rows().iter().enumerate().skip(first).take(fit_rows) {
            lines.push((
                row(r.source, i == o.cursor(), r.greyed, true, look, inner),
                Some(Hit::Row(i)),
            ));
        }
        lines.push((Vec::new(), None));
        lines.extend(cmd.into_iter().map(|l| (l, None)));
        if openable {
            lines.push((Vec::new(), None));
            lines.push((
                vec![
                    Span::raw("   "),
                    Span::styled(
                        "[ Open in a pane ]",
                        look.accent().add_modifier(Modifier::BOLD),
                    ),
                ],
                Some(Hit::Open),
            ));
        }
    }
    lines.truncate(room);
    let drawn = lines.len();
    let mut hits = Vec::new();
    for (i, (l, hit)) in lines.into_iter().enumerate() {
        if let (Some(hit), Ok(y)) = (hit, u16::try_from(i + 1)) {
            hits.push((area.y + y, hit));
        }
        put(buf, area, i + 1, side(l, look, w));
    }
    for y in 1 + drawn..h.saturating_sub(2) {
        put(buf, area, y, side(Vec::new(), look, w));
    }
    put(buf, area, h - 2, side(footer(o, look, inner), look, w));
    put(
        buf,
        area,
        h - 1,
        vec![Span::styled(
            format!("╰{}╯", "─".repeat(w.saturating_sub(2))),
            look.muted(),
        )],
    );
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::Hit;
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

    /// The picker's badges come from the one mode table: `NOR` the focus border's,
    /// `INS` (while the search is typed) the accent.
    #[test]
    fn the_pickers_mode_badges_come_from_the_one_table() {
        use ratatui::style::Color as TuiColor;
        let theme = Theme {
            accent: tde_core::Color::Indexed(201),
            border_focus: tde_core::Color::Indexed(33),
            ..Theme::default()
        };
        let look = Look::new(theme, IconSet::Unicode);
        let fg = |o: &Observe, word: &str| {
            let area = Rect::new(0, 0, 100, 20);
            let mut buf = Buffer::empty(area);
            render_observe(o, &look, area, &mut buf);
            crate::view::badge_fg(&buf, word)
        };
        let mut o = picker();
        assert_eq!(fg(&o, "NOR"), Some(TuiColor::Indexed(33)));
        o.key(crate::keys::Key::Char('/'));
        assert_eq!(o.input(), &crate::observe::Input::Search);
        assert_eq!(fg(&o, "INS"), Some(TuiColor::Indexed(201)));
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
    fn hosted_providers_follow_the_host_s_rows_labelled_by_env() {
        let providers = tde_core::observe::provider::sample();
        let own = tde_core::ObserveConfig {
            providers: providers.clone(),
            ..tde_core::ObserveConfig::default()
        }
        .provider_sources("api", None, Viewer::Visidata)
        .expect("sources");
        let mut o = Observe::new("api", Some("my-host"), None, own)
            .with_envs(tde_core::observe::provider::envs(&providers), Some("prod"));
        o.answer(up(
            vec![journald(Some("my-host"), "api.service")],
            vec!["journald"],
        ));
        let t = text(&o, 100, 40);
        assert!(t.contains("api · my-host · prod"), "{t}");
        assert!(t.contains("LOGS · api on my-host"), "{t}");
        assert!(t.contains("LOGS · hosted · runs on this machine"), "{t}");
        assert!(t.contains("METRICS · hosted · runs on this machine"), "{t}");
        // The host's heading is above the host's rows only.
        let host_at = t.find("LOGS · api on my-host").unwrap_or_default();
        let hosted_at = t.find("LOGS · hosted").unwrap_or_default();
        let journald_at = t.find("journald api.service").unwrap_or_default();
        let aws_at = t
            .find("cloudwatch prod · /ecs/api-prod")
            .unwrap_or_default();
        assert!(
            host_at < journald_at && journald_at < hosted_at && hosted_at < aws_at,
            "{t}"
        );
        assert!(t.contains("cloudwatch prod · /ecs/api-prod, follow"), "{t}");
        assert!(t.contains("elasticsearch prod · Kibana Discover"), "{t}");
        assert!(t.contains("browser ↗"), "{t}");
        assert!(!t.contains("staging"), "--env prod: {t}");
        assert!(t.contains("E env"), "{t}");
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
        let t = text(&o, 100, 16);
        assert!(t.contains("✗ my-host is down"), "{t}");
        assert!(t.contains("C-r retry"), "{t}");
        assert!(!t.contains("copy the commands anyway"), "{t}");
        // Board SurfEmpty: no raw error in the body; the footer only closes, and
        // says why on its right.
        let footer = t.lines().find(|l| l.contains("NOR")).expect("a footer");
        assert!(footer.contains("NOR   esc close"), "{footer}");
        assert!(
            !footer.contains("search") && !footer.contains("retry"),
            "{footer}"
        );
        assert!(footer.contains("No route to host"), "{footer}");
        assert_eq!(
            t.lines().filter(|l| l.contains("No route to host")).count(),
            1,
            "only on the footer\n{t}"
        );
        // Behind `?`: why it is down.
        o.key(crate::keys::Key::Char('?'));
        let t = text(&o, 100, 34);
        assert!(t.contains("WHY MY-HOST IS DOWN"), "{t}");
        assert!(
            t.contains("ssh: connect to host my-host port 22: No route to host"),
            "{t}"
        );
        assert!(t.contains("? back"), "{t}");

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
            note: None,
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
    fn a_down_host_shows_its_last_list_greyed_with_its_age() {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.answer(Found::Last {
            why: "ssh: connect to host my-host port 22: No route to host".to_owned(),
            sources: vec![
                journald(Some("my-host"), "api.service"),
                netdata(Some("my-host"), "api", Viewer::Visidata),
            ],
            age: 2 * 3600 + 120,
        });
        let t = text(&o, 100, 30);
        for want in [
            "✗ my-host is down",
            "The last list is from 2h ago, and every source is greyed.",
            "C-r retry   y copy the commands anyway",
            "y  copy the commands, for when it is back",
            "≡ journald api.service, follow",
            "≈ netdata my-host · api values",
        ] {
            assert!(t.contains(want), "{want:?} in\n{t}");
        }
        // Greyed: the label is drawn muted, not in the default color.
        let area = Rect::new(0, 0, 100, 30);
        let mut buf = Buffer::empty(area);
        render_observe(&o, &look(), area, &mut buf);
        let y = (0..30)
            .find(|y| {
                (0..100)
                    .map(|x| buf[(x, *y)].symbol().to_owned())
                    .collect::<String>()
                    .contains("api.service, follow")
            })
            .expect("the row");
        let x = (0..100)
            .find(|x| buf[(*x, y)].symbol() == "a" && buf[(*x + 1, y)].symbol() == "p")
            .expect("the label");
        assert_eq!(
            buf[(x, y)].fg,
            look().muted().fg.expect("muted has a color")
        );
        // No last list: says there is none.
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.down("no route".to_owned());
        assert!(
            text(&o, 100, 20).contains("there is no earlier list of them"),
            "{}",
            text(&o, 100, 20)
        );
        // A list that could not be read says so, cleaned, not "no earlier list".
        o.answer(Found::Unread {
            why: "no route".to_owned(),
            error: "observe/my-host.json: not a list\u{1b}[2J".to_owned(),
        });
        let t = text(&o, 100, 20);
        assert!(
            t.contains("the last list could not be read: observe/my-host.json: not a list"),
            "{t}"
        );
        assert!(
            !t.contains("no earlier list") && !t.contains('\u{1b}'),
            "{t}"
        );
    }

    #[test]
    fn the_phone_layout_follows_board_surf_phone_more() {
        let o = picker().with_full(true);
        let area = Rect::new(0, 0, 50, 20);
        let mut buf = Buffer::empty(area);
        let hits = render_observe(&o, &look(), area, &mut buf);
        let t = text(&o, 50, 20);
        assert!(t.lines().all(|l| l.chars().count() <= 50), "{t}");
        assert!(t.lines().all(|l| l.starts_with(['╭', '│', '╰'])), "{t}");
        let first = t.lines().next().unwrap_or_default();
        assert!(
            first.starts_with("╭─ tde ─") && first.ends_with("─ observe ─╮"),
            "{t}"
        );
        for want in [
            "/ api",
            "2 of 3",
            "▌≡ journald api.service",
            "≈ netdata my-host · api values",
            "$ ssh -- my-host 'journalctl -u api.service -…",
            "  | lnav",
            "[ Open in a pane ]",
            "INS",
            "esc normal",
        ] {
            assert!(t.contains(want), "{want:?} in\n{t}");
        }
        assert!(
            !t.contains("LOGS") && !t.contains("follow"),
            "no sections, short labels\n{t}"
        );
        assert!(!t.contains("visidata"), "no tools\n{t}");
        // A row and the button can be tapped, each on its line.
        let line_of = |want: &str| {
            t.lines()
                .position(|l| l.contains(want))
                .and_then(|y| u16::try_from(y).ok())
                .expect("drawn")
        };
        assert!(
            hits.contains(&(line_of("journald api.service"), Hit::Row(0))),
            "{hits:?}"
        );
        assert!(
            hits.contains(&(line_of("netdata"), Hit::Row(1))),
            "{hits:?}"
        );
        assert!(
            hits.contains(&(line_of("[ Open in a pane ]"), Hit::Open)),
            "{hits:?}"
        );
        // Not the phone: nothing to tap.
        assert!(render_observe(&picker(), &look(), area, &mut buf).is_empty());
    }

    #[test]
    fn a_greyed_source_has_no_open_button_on_the_phone() {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new()).with_full(true);
        o.answer(Found::Last {
            why: "no route".to_owned(),
            sources: vec![journald(Some("my-host"), "api.service")],
            age: 60,
        });
        let t = text(&o, 50, 24);
        assert!(t.contains("my-host is down"), "{t}");
        assert!(t.contains("from 1m ago"), "{t}");
        assert!(t.contains("journald api.service"), "{t}");
        assert!(!t.contains("Open in a pane"), "{t}");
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
