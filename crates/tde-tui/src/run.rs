//! The terminal loop: draw, read a key or a mouse event, hand it to the portal, and
//! carry out what it asks for.

use std::io::{self, Write as _};
use std::process::Command;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture, Event,
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use ratatui::layout::Position;
use tde_core::{Check, Graph, ItemId, MuxActions, Target, WorkItemSource};

use crate::context::{PaneKey, Sidebar};
use crate::context_view::render_context;
use crate::graphics::LateReply;
use crate::graphics::term::Uploads;
use crate::keys::Key;
use crate::portal::{Outcome, Portal, Request};
use crate::view::{Look, render};

/// Decode a crossterm key into the portal's own [`Key`].
pub fn decode(k: KeyEvent) -> Key {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    match k.code {
        // Terminals send C-\ C-] C-^ C-_ as 0x1c-0x1f, which crossterm reads as C-4..C-7.
        // 0x1f is also what C-/ sends, and `C-/` is the name keys use for it (fzf's
        // preview toggle), so it decodes as that.
        KeyCode::Char(c @ '4'..='7') if ctrl => Key::Ctrl(match c {
            '4' => '\\',
            '5' => ']',
            '6' => '^',
            _ => '/',
        }),
        KeyCode::Char(c) if ctrl => Key::Ctrl(c.to_ascii_lowercase()),
        KeyCode::Char(c) if alt => Key::Alt(c),
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Esc => Key::Esc,
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::F(n) => Key::F(n),
        _ => Key::Other,
    }
}

/// How the loop runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// Capture the mouse (config `mouse`, decision 37).
    pub mouse: bool,
    /// Sample data: `$EDITOR` is described, not started, since the paths are made up.
    pub fake: bool,
}

/// How the portal closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exit {
    /// `--multi`: the rows accepted with Enter. `None` when the portal closed
    /// without an answer.
    pub accepted: Option<Vec<Target>>,
}

/// Two clicks on one cell within this long are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Standard base64, for OSC 52.
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(T[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Copy text to the clipboard with OSC 52, which reaches the local clipboard
/// through ssh and tmux (`set-clipboard on`).
fn copy(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

/// What carrying out a request came to.
struct Done {
    result: Result<String, String>,
    close: bool,
    accepted: Option<Vec<Target>>,
}

impl Done {
    fn msg(result: Result<String, String>) -> Self {
        Self {
            result,
            close: false,
            accepted: None,
        }
    }
}

fn each(
    targets: &[Target],
    mut f: impl FnMut(&Target) -> Result<(), tde_core::MuxError>,
) -> Result<(), String> {
    let errors: Vec<String> = targets
        .iter()
        .filter_map(|t| f(t).err().map(|e| format!("{}: {e}", t.name)))
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn edit(path: &str, opts: Options) -> Result<String, String> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_owned());
    if opts.fake {
        return Ok(format!("{editor} would open {path} (sample data)"));
    }
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    stop(opts.mouse).map_err(|e| e.to_string())?;
    let status = Command::new(program)
        .args(words)
        .arg(".")
        .current_dir(path)
        .status();
    match status {
        Ok(s) if s.success() => Ok(String::new()),
        Ok(s) => Err(format!("{editor} exited with {s}")),
        Err(e) => Err(format!("{editor}: {e}")),
    }
}

fn carry_out(req: &Request, mux: &mut dyn MuxActions, opts: Options) -> Done {
    match req {
        Request::Switch(t) => match mux.switch(t) {
            Ok(()) => Done {
                result: Ok(String::new()),
                close: true,
                accepted: None,
            },
            Err(e) => Done::msg(Err(format!("switch {}: {e}", t.name))),
        },
        Request::OpenProject(t) => match mux.switch(t) {
            Ok(()) => Done {
                result: Ok(String::new()),
                close: true,
                accepted: None,
            },
            Err(e) => Done::msg(Err(format!("open {}: {e}", t.name))),
        },
        Request::Copy { text, what } => Done::msg(
            copy(text)
                .map(|()| format!("copied the {what}"))
                .map_err(|e| e.to_string()),
        ),
        Request::New { target, name } => match mux.new_session(target, name) {
            Ok(()) => Done {
                result: Ok(String::new()),
                close: true,
                accepted: None,
            },
            Err(e) => Done::msg(Err(format!("new {name}: {e}"))),
        },
        Request::Rename { target, name } => Done::msg(
            mux.rename(target, name)
                .map(|()| format!("renamed {} to {name}", target.name))
                .map_err(|e| format!("rename: {e}")),
        ),
        Request::Kill(targets) => Done::msg(
            each(targets, |t| mux.kill(t))
                .map(|()| format!("killed {}", Portal::describe(targets))),
        ),
        Request::Send { targets, text } => Done::msg(
            each(targets, |t| mux.send(t, text))
                .map(|()| format!("sent to {}", Portal::describe(targets))),
        ),
        Request::Edit(t) => Done::msg(edit(t.path.as_deref().unwrap_or("."), opts)),
        Request::CopyPath(targets) => {
            let text: Vec<&str> = targets.iter().filter_map(|t| t.path.as_deref()).collect();
            Done::msg(
                copy(&text.join("\n"))
                    .map(|()| match text.as_slice() {
                        [one] => format!("copied {one}"),
                        many => format!("copied {} paths", many.len()),
                    })
                    .map_err(|e| e.to_string()),
            )
        }
        Request::MuxKey(k) => match mux.run_key(k) {
            Ok(()) => Done {
                result: Ok(String::new()),
                close: true,
                accepted: None,
            },
            Err(e) => Done::msg(Err(format!("{}: {e}", k.keys))),
        },
        Request::Accept(t) => Done {
            result: Ok(String::new()),
            close: true,
            accepted: Some(t.clone()),
        },
    }
}

fn start(mouse: bool) -> io::Result<ratatui::DefaultTerminal> {
    let terminal = ratatui::try_init()?;
    if mouse {
        execute!(io::stdout(), EnableMouseCapture)?;
    }
    Ok(terminal)
}

/// Take the terminal back after `$EDITOR`. Not [`start`]: `ratatui::try_init`
/// would install its panic hook again on every edit.
fn resume(mouse: bool) -> io::Result<()> {
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    if mouse {
        execute!(io::stdout(), EnableMouseCapture)?;
    }
    Ok(())
}

fn stop(mouse: bool) -> io::Result<()> {
    // Turned on only when logos are drawn; turning it off is harmless otherwise.
    let _ = execute!(io::stdout(), DisableFocusChange);
    if mouse {
        execute!(io::stdout(), DisableMouseCapture)?;
    }
    ratatui::try_restore()
}

/// Run the portal full screen until it closes. The terminal is restored on every
/// path out, panics included (ratatui's panic hook).
pub fn run(
    mut portal: Portal,
    look: &Look,
    mux: &mut dyn MuxActions,
    opts: Options,
) -> io::Result<Exit> {
    let mut terminal = start(opts.mouse)?;
    let mut active = logos(look);
    let logo_look = active.look.take();
    let look = logo_look.as_ref().unwrap_or(look);
    let mut last_click: Option<(u16, u16, Instant)> = None;
    let mut last_tick = Instant::now();
    let result = (|| -> io::Result<Exit> {
        loop {
            terminal.draw(|f| {
                let area = f.area();
                if let Some((x, y)) = render(&mut portal, look, area, f.buffer_mut()) {
                    f.set_cursor_position(Position::new(x, y));
                }
            })?;
            // A portal with a clock looks again now and then, so a row ages out of
            // the live window and `(ended 12m)` moves while it sits open.
            // Steady input does not hold it back: the tick is due by time, not by
            // idleness, and the poll waits only for what is left of the interval.
            let tick_left = portal
                .ticking()
                .then(|| CLOCK_TICK.saturating_sub(last_tick.elapsed()));
            if tick_left == Some(Duration::ZERO) {
                portal.tick();
                last_tick = Instant::now();
                continue;
            }
            // A preview being read arrives with no key, and a live screen is read
            // again when it is due: wake for whichever comes first.
            if let Some(wait) = wake_in(portal.preview_busy(), portal.preview_due(), tick_left)
                && !event::poll(wait)?
            {
                continue;
            }
            let ev = event::read()?;
            active
                .uploads
                .on_event(&ev, Instant::now(), &mut io::stdout())?;
            let outcome = match ev {
                Event::Key(k) if late_key(&mut active.late, &k) => Outcome::Continue,
                Event::Key(k) if k.kind == KeyEventKind::Press => portal.handle(decode(k)),
                Event::Mouse(m) if opts.mouse => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let now = Instant::now();
                        let double = last_click.is_some_and(|(x, y, at)| {
                            x == m.column && y == m.row && now.duration_since(at) < DOUBLE_CLICK
                        });
                        last_click = (!double).then_some((m.column, m.row, now));
                        portal.click(m.column, m.row, double)
                    }
                    MouseEventKind::ScrollDown => {
                        portal.wheel(true);
                        Outcome::Continue
                    }
                    MouseEventKind::ScrollUp => {
                        portal.wheel(false);
                        Outcome::Continue
                    }
                    _ => Outcome::Continue,
                },
                _ => Outcome::Continue,
            };
            match outcome {
                Outcome::Continue => {}
                Outcome::Quit => return Ok(Exit::default()),
                Outcome::Run(req) => {
                    let done = carry_out(&req, mux, opts);
                    if matches!(req, Request::Edit(_)) && !opts.fake {
                        // The editor had the terminal; take it back.
                        resume(opts.mouse)?;
                        // Back on a fresh alternate screen: kitty and Ghostty drop
                        // the images of the old one.
                        active.uploads.send(&mut io::stdout())?;
                        terminal.clear()?;
                    }
                    if done.close && done.result.is_ok() {
                        portal.record_visits(&req, unix_now());
                        return Ok(Exit {
                            accepted: done.accepted,
                        });
                    }
                    portal.finish(&req, done.result);
                }
            }
        }
    })();
    stop(opts.mouse)?;
    result
}

/// How long the loop may wait for an event before it should draw again: 60 ms while
/// a preview is being read, else until the live preview is due or the clock ticks.
/// `None` waits for an event alone.
fn wake_in(busy: bool, due: Option<Duration>, tick_left: Option<Duration>) -> Option<Duration> {
    let soon = busy.then_some(Duration::from_millis(60));
    [soon, due, tick_left].into_iter().flatten().min()
}

/// Now, in seconds since the Unix epoch.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// What the context sidebar's loop reads on each tick: the focused pane, fresh
/// snapshots, the work item source and the agents' todo lists.
pub trait Feed {
    /// The pane to show now. `None` keeps the one shown: focus is on the sidebar
    /// itself, or the multiplexer cannot say.
    fn focus(&mut self) -> Option<ItemId>;
    /// A fresh graph, for a pane the sidebar's graph does not have. `None` keeps it.
    fn snapshot(&mut self) -> Option<Graph>;
    /// Re-read what changes while the sidebar is open (the todo lists).
    fn reload(&mut self);
    /// Where work items come from.
    fn source(&self) -> &dyn WorkItemSource;
    /// The agent checks of one pane. Empty for a host whose event log this feed
    /// does not read.
    fn todos(&self, key: &PaneKey) -> Vec<Check>;
    /// A problem to show in the status line, for example a snapshot that failed.
    /// Never printed: the sidebar owns the screen.
    fn status(&self) -> Option<String> {
        None
    }
    /// Now, in seconds since the Unix epoch.
    fn now(&self) -> i64;
}

/// How often the sidebar asks where focus is.
const TICK: Duration = Duration::from_millis(500);

/// How often a portal with a clock re-reads it.
const CLOCK_TICK: Duration = Duration::from_secs(15);
/// How often it re-reads todo lists (and, following focus, the panes) with focus
/// unchanged.
const RELOAD: Duration = Duration::from_secs(5);

/// Show `id` (a pane or session) in `sidebar`, with what `feed` has now. The graph
/// is re-read when `refresh` is set or it does not have `id`.
pub fn show(sidebar: &mut Sidebar, feed: &mut dyn Feed, id: Option<&ItemId>, refresh: bool) {
    let missing = id.is_some_and(|id| sidebar.graph().get(id).is_none());
    if (refresh || missing)
        && let Some(g) = feed.snapshot()
    {
        sidebar.set_graph(g);
    }
    feed.reload();
    sidebar.set_now(feed.now());
    let feed: &dyn Feed = feed;
    sidebar.show(id, feed.source(), &|k| feed.todos(k));
    sidebar.set_status(feed.status());
}

/// Run the context sidebar full screen until it closes. With `follow`, it asks
/// `feed` where focus is every tick and shows that pane (no multiplexer hooks are
/// installed); otherwise it stays on `first`.
pub fn run_context(
    mut sidebar: Sidebar,
    look: &Look,
    feed: &mut dyn Feed,
    first: Option<ItemId>,
    follow: bool,
) -> io::Result<()> {
    let mut terminal = start(false)?;
    let mut active = logos(look);
    let logo_look = active.look.take();
    let look = logo_look.as_ref().unwrap_or(look);
    let mut shown = first;
    show(&mut sidebar, feed, shown.as_ref(), false);
    let mut reloaded = Instant::now();
    let result = (|| -> io::Result<()> {
        loop {
            terminal.draw(|f| {
                let area = f.area();
                render_context(&sidebar, look, area, f.buffer_mut());
            })?;
            if event::poll(TICK)? {
                let ev = event::read()?;
                active
                    .uploads
                    .on_event(&ev, Instant::now(), &mut io::stdout())?;
                if let Event::Key(k) = ev
                    && !late_key(&mut active.late, &k)
                    && k.kind == KeyEventKind::Press
                {
                    sidebar.key(decode(k));
                }
                if sidebar.closed() {
                    return Ok(());
                }
            }
            if sidebar.take_refresh() {
                feed.source().refresh();
            }
            let now_focus = if follow { feed.focus() } else { None };
            if now_focus.is_some() && now_focus != shown {
                shown = now_focus;
                show(&mut sidebar, feed, shown.as_ref(), false);
                reloaded = Instant::now();
            } else if feed.source().changed() {
                // A ticket fetched in the background, or a refresh: look again.
                show(&mut sidebar, feed, shown.as_ref(), false);
            } else if reloaded.elapsed() >= RELOAD {
                // Panes change what they run and new ones appear: re-read them too.
                // A fresh snapshot also clears a problem that has gone away.
                show(&mut sidebar, feed, shown.as_ref(), true);
                reloaded = Instant::now();
            } else {
                // A focus read that failed, or recovered, shows on this tick.
                sidebar.set_status(feed.status());
            }
        }
    })();
    stop(false)?;
    result
}

/// What [`logos`] leaves the event loop: the look to draw with, the uploads to
/// send again when the terminal may have dropped them, and the filter for a
/// graphics reply that comes after the probe gave up.
struct Active {
    look: Option<Look>,
    uploads: Uploads,
    late: LateReply,
}

/// Run the date picker full screen until it closes: the range chosen, or `Cancelled`.
/// A surface that embeds the picker draws [`crate::render_date_picker`] itself and
/// feeds it keys; this is the loop for the picker on its own (`tde date`).
pub fn run_date_picker(
    mut picker: crate::DatePicker,
    look: &Look,
) -> io::Result<crate::PickOutcome> {
    let mut terminal = start(false)?;
    let result = (|| -> io::Result<crate::PickOutcome> {
        while !picker.closed() {
            terminal.draw(|f| {
                let area = f.area();
                crate::render_date_picker(&picker, look, area, f.buffer_mut());
            })?;
            if event::poll(TICK)?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                picker.key(decode(k));
            }
        }
        Ok(picker.outcome())
    })();
    stop(false)?;
    result
}

/// Decide whether agent logos are drawn and, if so, upload each one. Runs in raw
/// mode, before the first frame. `look: None` keeps the caller's look (text labels,
/// or logos already set with [`Look::with_slots`]).
fn logos(look: &Look) -> Active {
    let mut active = Active {
        look: None,
        uploads: Uploads::default(),
        late: LateReply::default(),
    };
    let Some(plan) = look.logos.as_ref().filter(|p| !p.logos.is_empty()) else {
        return active;
    };
    let decision = crate::graphics::decide(plan.mode, &plan.env, || {
        let p = crate::graphics::term::probe(plan.env.tmux);
        if p.timed_out {
            active.late = LateReply::armed(Instant::now());
        }
        p.reply
    });
    if !decision.image {
        return active;
    }
    let (seq, slots) = plan.uploads();
    let uploads = Uploads::new(seq);
    // A failed upload draws empty cells, never garbage: the labels are safer.
    if uploads.send(&mut io::stdout()).is_err() {
        return active;
    }
    // Focus reports let a tmux client that re-attaches get the images again.
    let _ = execute!(io::stdout(), EnableFocusChange);
    active.look = Some(look.clone().with_slots(slots));
    active.uploads = uploads;
    active
}

/// Whether a key is part of a late graphics reply, which must not reach a surface.
fn late_key(late: &mut LateReply, k: &KeyEvent) -> bool {
    match k.code {
        KeyCode::Char(c) => {
            late.swallow(c, k.modifiers.contains(KeyModifiers::ALT), Instant::now())
        }
        // Enter, arrows and the like are never part of a reply: the user's own key.
        _ => {
            *late = LateReply::default();
            false
        }
    }
}

/// Turn the terminal's raw mode on or off, for a probe outside the portal
/// (`tde doctor`).
pub fn raw_mode(on: bool) -> io::Result<()> {
    if on {
        enable_raw_mode()
    } else {
        ratatui::crossterm::terminal::disable_raw_mode()
    }
}

/// The terminal's width in columns, when stdout is a terminal. For placing a
/// floating layer: below 60 columns it fills the window.
pub fn terminal_cols() -> Option<u16> {
    ratatui::crossterm::terminal::size().ok().map(|(c, _)| c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_mux::RecordingMux;

    #[test]
    fn decodes_keys_with_their_modifiers() {
        let k = |code, m| decode(KeyEvent::new(code, m));
        assert_eq!(k(KeyCode::Char('c'), KeyModifiers::CONTROL), Key::Ctrl('c'));
        assert_eq!(k(KeyCode::Char('k'), KeyModifiers::CONTROL), Key::Ctrl('k'));
        assert_eq!(k(KeyCode::Char('5'), KeyModifiers::CONTROL), Key::Ctrl(']'));
        // C-/ arrives as 0x1f (read as C-7), or as itself with the kitty protocol.
        assert_eq!(k(KeyCode::Char('7'), KeyModifiers::CONTROL), Key::Ctrl('/'));
        assert_eq!(k(KeyCode::Char('/'), KeyModifiers::CONTROL), Key::Ctrl('/'));
        assert_eq!(k(KeyCode::Char('x'), KeyModifiers::ALT), Key::Alt('x'));
        assert_eq!(k(KeyCode::Char(']'), KeyModifiers::NONE), Key::Char(']'));
        assert_eq!(k(KeyCode::Char('A'), KeyModifiers::SHIFT), Key::Char('A'));
        assert_eq!(k(KeyCode::Esc, KeyModifiers::NONE), Key::Esc);
        assert_eq!(k(KeyCode::Backspace, KeyModifiers::NONE), Key::Backspace);
        assert_eq!(k(KeyCode::Enter, KeyModifiers::NONE), Key::Enter);
        assert_eq!(k(KeyCode::BackTab, KeyModifiers::SHIFT), Key::BackTab);
        assert_eq!(k(KeyCode::F(1), KeyModifiers::NONE), Key::F(1));
    }

    #[test]
    fn a_live_preview_wakes_the_loop_before_the_clock_tick() {
        let s = Duration::from_secs;
        // A live screen due in 2 s wakes the loop then, not at the 15 s tick.
        assert_eq!(wake_in(false, Some(s(2)), Some(s(15))), Some(s(2)));
        // Without a clock too.
        assert_eq!(wake_in(false, Some(s(2)), None), Some(s(2)));
        // A read in flight polls quickly.
        assert_eq!(
            wake_in(true, Some(s(2)), Some(s(15))),
            Some(Duration::from_millis(60))
        );
        // Nothing live, no clock: wait for a key.
        assert_eq!(wake_in(false, None, None), None);
        assert_eq!(wake_in(false, None, Some(s(15))), Some(s(15)));
    }

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    fn t(name: &str) -> Target {
        Target {
            id: tde_core::ItemId::new(format!("session:{name}")),
            name: name.to_owned(),
            path: Some("/path/to/project".to_owned()),
        }
    }

    #[test]
    fn requests_go_through_the_mux_trait() {
        let mut mux = RecordingMux::sample();
        let opts = Options {
            mouse: false,
            fake: true,
        };
        let d = carry_out(&Request::Switch(t("api")), &mut mux, opts);
        assert!(d.close);
        let d = carry_out(&Request::Kill(vec![t("a"), t("b")]), &mut mux, opts);
        assert_eq!(d.result, Ok("killed 2 sessions".to_owned()));
        assert!(!d.close);
        carry_out(
            &Request::Rename {
                target: t("a"),
                name: "c".to_owned(),
            },
            &mut mux,
            opts,
        );
        carry_out(
            &Request::Send {
                targets: vec![t("a")],
                text: "go on".to_owned(),
            },
            &mut mux,
            opts,
        );
        let d = carry_out(&Request::Edit(t("a")), &mut mux, opts);
        assert!(
            d.result.is_ok_and(|m| m.contains("/path/to/project")),
            "fake never starts an editor"
        );
        let d = carry_out(&Request::Accept(vec![t("a")]), &mut mux, opts);
        assert_eq!(d.accepted, Some(vec![t("a")]));
        assert_eq!(
            mux.calls,
            vec![
                "switch api",
                "kill a",
                "kill b",
                "rename a c",
                "send a go on"
            ]
        );
    }

    #[test]
    fn open_project_switches_and_closes_like_a_project_row() {
        let mut mux = RecordingMux::sample();
        let opts = Options {
            mouse: false,
            fake: true,
        };
        let project = Target {
            id: tde_core::ItemId::new("project:local/path/to/api"),
            name: "api".to_owned(),
            path: Some("/path/to/api".to_owned()),
        };
        let d = carry_out(&Request::OpenProject(project), &mut mux, opts);
        assert!(d.close && d.result.is_ok());
        assert_eq!(mux.calls, vec!["switch api"]);
    }
}
