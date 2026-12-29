//! The terminal loop: draw, read a key or a mouse event, hand it to the portal, and
//! carry out what it asks for.

use std::io::{self, Write as _};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use ratatui::layout::Position;
use tde_core::{Attach, Graph, ItemId, MuxActions, Switched, Target, WorkItemSource};

use crate::attach::Attacher;
use crate::context_view::render_context;
use crate::graphics::term::Uploads;
use crate::graphics::{LateReply, Plan};
use crate::keys::Key;
use crate::portal::{Outcome, Portal, Request};
use crate::section::{Load, Redraw, Section, spinner_now};
use crate::view::{Look, render};
use crate::wake::{Listener, Wake};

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
pub(crate) fn copy(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

/// What carrying out a request came to.
struct Done {
    result: Result<String, String>,
    close: bool,
    accepted: Option<Vec<Target>>,
    /// A switch with no client to move: close, then attach the terminal.
    attach: Option<Attach>,
}

impl Done {
    fn msg(result: Result<String, String>) -> Self {
        Self {
            result,
            close: false,
            accepted: None,
            attach: None,
        }
    }

    /// The surface closes: the client is where the user asked, or `attach` takes
    /// the terminal there once tde has given it back.
    fn closed(attach: Option<Attach>) -> Self {
        Self {
            result: Ok(String::new()),
            close: true,
            accepted: None,
            attach,
        }
    }

    /// What a switch came to.
    fn switched(s: Switched) -> Self {
        Self::closed(match s {
            Switched::Done => None,
            Switched::Attach(a) => Some(a),
        })
    }
}

/// The attach a switch answered, if it had no client to move.
fn attach_of(s: Switched) -> Option<Attach> {
    match s {
        Switched::Done => None,
        Switched::Attach(a) => Some(a),
    }
}

/// Give the terminal back, then, when the surface closed on a switch that had no
/// client to move, attach the terminal through `attacher`: the TUI is gone by then,
/// so nothing of tde is left underneath. Returns only when there is no attach, or it
/// failed.
fn close_then_attach<W: io::Write, T>(
    restore: Restore<W>,
    result: io::Result<(T, Option<Attach>)>,
    attacher: &mut dyn Attacher,
) -> io::Result<T> {
    restore.finish()?;
    let (value, attach) = result?;
    match attach {
        Some(a) => Err(attacher.attach(&a)),
        None => Ok(value),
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

/// The editor: `$VISUAL`, else `$EDITOR`, else `vi`.
fn editor() -> String {
    pick_editor(std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok())
}

/// The first of `visual` and `editor` that names a program, else `vi`: one set to
/// nothing (`VISUAL=`) or to spaces counts as unset, as it does for git.
fn pick_editor(visual: Option<String>, editor: Option<String>) -> String {
    [visual, editor]
        .into_iter()
        .flatten()
        .find(|e| !e.trim().is_empty())
        .unwrap_or_else(|| "vi".to_owned())
}

/// The command that runs `editor` (a program and its words, split on spaces) in
/// `dir`, on `file`, else on `.`: the file is one argument of argv, never handed to
/// a shell.
fn editor_command(editor: &str, dir: &str, file: Option<&Path>) -> Command {
    let mut words = editor.split_whitespace();
    let mut cmd = Command::new(words.next().unwrap_or("vi"));
    cmd.args(words);
    match file {
        Some(f) => cmd.arg(f),
        None => cmd.arg("."),
    };
    cmd.current_dir(dir);
    cmd
}

fn edit(dir: &str, file: Option<&Path>, opts: Options) -> Result<String, String> {
    let editor = editor();
    if opts.fake {
        let what = file.map_or_else(|| dir.to_owned(), |f| f.display().to_string());
        return Ok(format!("{editor} would open {what} (sample data)"));
    }
    stop(opts.mouse).map_err(|e| e.to_string())?;
    let status = editor_command(&editor, dir, file).status();
    match status {
        Ok(s) if s.success() => Ok(String::new()),
        Ok(s) => Err(format!("{editor} exited with {s}")),
        Err(e) => Err(format!("{editor}: {e}")),
    }
}

fn carry_out(
    req: &Request,
    mux: &mut dyn MuxActions,
    opts: Options,
    read: Option<&crate::card::BlockedOn>,
) -> Done {
    match req {
        Request::Switch(t) => match mux.switch(t) {
            Ok(s) => Done::switched(s),
            Err(e) => Done::msg(Err(format!("switch {}: {e}", t.name))),
        },
        Request::OpenProject(t) => match mux.switch(t) {
            Ok(s) => Done::switched(s),
            Err(e) => Done::msg(Err(format!("open {}: {e}", t.name))),
        },
        // The feed asks its hosts again, not the multiplexer: the loop does that
        // before it gets here.
        Request::RetryHosts(_) => Done::msg(Err("hosts are asked by the portal's feed".to_owned())),
        Request::Copy { text, what } => Done::msg(
            copy(text)
                .map(|()| format!("copied the {what}"))
                .map_err(|e| e.to_string()),
        ),
        Request::New { target, name } => match mux.new_session(target, name) {
            Ok(s) => Done::switched(s),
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
        Request::Send {
            targets,
            text,
            guards,
        } => {
            let sent = crate::cmdline::send_each(
                targets
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (t, guards.get(i).cloned().flatten())),
                text,
                read,
                mux,
            );
            Done::msg(if sent.all_sent() {
                Ok(format!("sent to {}", Portal::describe(targets)))
            } else {
                Err(sent.line())
            })
        }
        Request::Answer {
            target,
            text,
            enter,
            what,
            ..
        } => Done::msg(
            // A reply is a line, then Enter; a choice is a key on its own, which a
            // select prompt acts on, and a stray Enter could confirm the next one.
            if *enter {
                mux.send(target, text)
            } else {
                mux.type_keys(target, text)
            }
            .map(|()| format!("sent to {what}"))
            .map_err(|e| format!("send to {}: {e}", target.name)),
        ),
        Request::Edit { target, file } => Done::msg(edit(
            target.path.as_deref().unwrap_or("."),
            file.as_deref(),
            opts,
        )),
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
        Request::Open(p) => match mux.open(p) {
            Ok(s) => Done::switched(s),
            Err(e) => Done::msg(Err(format!("{}: {e}", p.name))),
        },
        Request::MuxKey(k) => match mux.run_key(k) {
            Ok(()) => Done::closed(None),
            Err(e) => Done::msg(Err(format!("{}: {e}", k.keys))),
        },
        Request::Accept(t) => Done {
            accepted: Some(t.clone()),
            ..Done::closed(None)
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
/// path out, panics included ([`Restore`], then ratatui's panic hook).
pub fn run(
    portal: Portal,
    look: &Look,
    mux: &mut dyn MuxActions,
    opts: Options,
    attacher: &mut dyn Attacher,
) -> io::Result<Exit> {
    run_fed(
        portal,
        look,
        &mut crate::portal_feed::Ready(mux),
        opts,
        attacher,
    )
}

/// How often the loop pumps a feed whose sources are still out.
const FEED_TICK: Duration = Duration::from_millis(50);

/// [`run`] with rows that arrive while it runs ([`crate::portal_feed`]): the first
/// frame is drawn at once, before any source has answered, and each one that
/// answers is fed in. The loop draws when something changed, or a spinner turned
/// (`ui.motion`); a source that never answers draws nothing more with motion off.
pub fn run_fed(
    mut portal: Portal,
    look: &Look,
    feed: &mut dyn crate::portal_feed::PortalFeed,
    opts: Options,
    attacher: &mut dyn Attacher,
) -> io::Result<Exit> {
    let reach = |mux: &dyn MuxActions| crate::card::Reach {
        keys: mux.types_keys(),
        reply: mux.sends(),
    };
    let restore = Restore {
        out: io::stdout(),
        mouse: opts.mouse,
        stop: true,
        done: false,
    };
    let mut terminal = start(opts.mouse)?;
    // A paste arrives as one event, never as keys: a pasted Enter must not send a
    // reply, and a digit after it must not answer a card.
    execute!(io::stdout(), EnableBracketedPaste)?;
    let base = look;
    let mut logos = Logos::new(base);
    let mut last_click: Option<(u16, u16, Instant)> = None;
    let mut last_tick = Instant::now();
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<(Exit, Option<Attach>)> {
        // A card's digits answer only where the multiplexer types a key with no
        // Enter; asked again whenever a source arrives (the multiplexer among them).
        portal.set_reach(reach(feed.mux()));
        loop {
            // Agent logos take the labels' place once the first frame is up.
            redraw.mark_if(logos.update(base));
            let look = logos.look.as_ref().unwrap_or(base);
            if feed.pump(&mut portal) {
                portal.set_reach(reach(feed.mux()));
                redraw.mark();
            }
            // An answer whose fresh read came back still blocked on the same message
            // goes out now; a refusal has already said why.
            if let Some(req) = portal.checked() {
                let done = carry_out(&req, feed.mux(), opts, None);
                portal.finish(&req, done.result);
                redraw.mark();
            }
            let spinning = portal.loading() || portal.animating();
            if redraw.due(look.motion(), spinning) {
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    if let Some((x, y)) = render(&mut portal, look, area, f.buffer_mut()) {
                        f.set_cursor_position(Position::new(x, y));
                    }
                })?;
            }
            logos.drawn = true;
            // A portal with a clock looks again now and then, so a row ages out of
            // the live window and `(ended 12m)` moves while it sits open.
            // Steady input does not hold it back: the tick is due by time, not by
            // idleness, and the poll waits only for what is left of the interval.
            let tick_left = portal
                .ticking()
                .then(|| CLOCK_TICK.saturating_sub(last_tick.elapsed()));
            if tick_left == Some(Duration::ZERO) {
                redraw.mark_if(portal.tick());
                last_tick = Instant::now();
                continue;
            }
            // An action run before git had answered for its row opens now that it
            // has, as if its key had just been pressed.
            let outcome = if let Some(req) = portal.ready_action() {
                redraw.mark();
                Outcome::Run(req)
            } else {
                // A preview being read arrives with no key, and a live screen is read
                // again when it is due: wake for whichever comes first. A source still
                // out is pumped every FEED_TICK, and a spinner turns on its frame.
                let previewing = portal.preview_busy() || portal.preview_due().is_some();
                let fed = feed
                    .loading()
                    .then(|| Redraw::wait(FEED_TICK, look.motion(), spinning));
                let wait = [
                    wake_in(portal.preview_busy(), portal.preview_due(), tick_left),
                    fed,
                    logos.waiting().then_some(FEED_TICK),
                ]
                .into_iter()
                .flatten()
                .min();
                let Some((ev, replayed)) = logos.active.next(|| match wait {
                    Some(wait) => event::poll(wait),
                    None => Ok(true),
                })?
                else {
                    // A preview may have come in: draw it.
                    redraw.mark_if(previewing);
                    continue;
                };
                redraw.mark();
                logos
                    .active
                    .uploads
                    .on_event(&ev, Instant::now(), &mut io::stdout())?;
                match ev {
                    Event::Key(k) if !replayed && late_key(&mut logos.active.late, &k) => {
                        Outcome::Continue
                    }
                    Event::Key(k) if k.kind == KeyEventKind::Press => portal.handle(decode(k)),
                    Event::Paste(text) => {
                        portal.paste(&text);
                        Outcome::Continue
                    }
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
                }
            };
            match outcome {
                Outcome::Continue => {}
                Outcome::Quit => return Ok((Exit::default(), None)),
                Outcome::Run(req) => {
                    if matches!(req, Request::Edit { .. }) && !opts.fake {
                        // The editor gets the terminal as it was before tde.
                        let _ = execute!(io::stdout(), DisableBracketedPaste);
                    }
                    let read = portal.blocked_reader();
                    let done = if let Request::RetryHosts(hosts) = &req {
                        Done::msg(Ok(feed.retry_hosts(hosts)))
                    } else {
                        carry_out(&req, feed.mux(), opts, read.as_ref())
                    };
                    if matches!(req, Request::Edit { .. }) && !opts.fake {
                        // The editor had the terminal; take it back.
                        resume(opts.mouse)?;
                        execute!(io::stdout(), EnableBracketedPaste)?;
                        // Back on a fresh alternate screen: kitty and Ghostty drop
                        // the images of the old one.
                        logos.active.uploads.send(&mut io::stdout())?;
                        terminal.clear()?;
                    }
                    if done.close && done.result.is_ok() {
                        portal.record_visits(&req, unix_now());
                        return Ok((
                            Exit {
                                accepted: done.accepted,
                            },
                            done.attach,
                        ));
                    }
                    portal.finish(&req, done.result);
                }
            }
        }
    })();
    close_then_attach(restore, result, attacher)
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

/// How often the sidebar asks where focus is.
pub(crate) const TICK: Duration = Duration::from_millis(500);

/// How often a portal with a clock re-reads it.
const CLOCK_TICK: Duration = Duration::from_secs(15);
/// How often it re-reads todo lists (and, following focus, the panes) with focus
/// unchanged.
pub(crate) const RELOAD: Duration = Duration::from_secs(5);

/// The least time between two reloads the daemon's changes wake the sidebar for. A
/// busy daemon announces many changes a second; each reload reads a snapshot on the
/// render thread, which is the thread that reads keys.
pub(crate) const WOKEN_RELOAD: Duration = Duration::from_millis(500);

/// Spaces out the reloads the daemon's changes ask for: a change that comes too soon
/// after the last reload is kept, and is acted on once the gap is over (at the next
/// tick), so the sidebar is never more than [`WOKEN_RELOAD`] plus a tick behind.
#[derive(Debug)]
pub(crate) struct WokenReloads {
    gap: Duration,
    last: Option<Instant>,
    /// A change came in the gap and is still to be read.
    waiting: bool,
}

impl WokenReloads {
    pub(crate) const fn new(gap: Duration) -> Self {
        Self {
            gap,
            last: None,
            waiting: false,
        }
    }

    /// Whether to reload now, given whether a change `woke` the loop at `now`.
    pub(crate) fn due(&mut self, woke: bool, now: Instant) -> bool {
        self.waiting |= woke;
        if self.waiting && self.last.is_none_or(|t| now.duration_since(t) >= self.gap) {
            self.waiting = false;
            self.last = Some(now);
            true
        } else {
            false
        }
    }
}

/// Run the context sidebar full screen until it closes. Its frame is drawn at
/// once; the panes, the ticket, the todo lists and the branch fill in as their
/// workers answer ([`crate::context_driver`]), a spinner in each place until then.
pub fn run_context(
    mut driver: crate::context_driver::ContextDriver,
    look: &Look,
) -> io::Result<()> {
    let mut terminal = start(false)?;
    // A paste into the `:` line arrives as one event, never as keys.
    execute!(io::stdout(), EnableBracketedPaste)?;
    let base = look;
    let mut logos = Logos::new(base);
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<()> {
        loop {
            // Agent logos take the labels' place once the first frame is up.
            redraw.mark_if(logos.update(base));
            let look = logos.look.as_ref().unwrap_or(base);
            redraw.mark_if(driver.pump());
            if redraw.due(look.motion(), driver.loading()) {
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    if let Some((x, y)) =
                        render_context(driver.sidebar(), look, area, f.buffer_mut())
                    {
                        f.set_cursor_position(Position::new(x, y));
                    }
                })?;
            }
            logos.drawn = true;
            let wait = logos.cap(Redraw::wait(driver.wait(), look.motion(), driver.loading()));
            if let Some((ev, replayed)) = logos.active.next(|| driver.poll(wait))? {
                redraw.mark();
                logos
                    .active
                    .uploads
                    .on_event(&ev, Instant::now(), &mut io::stdout())?;
                if let Event::Key(k) = ev
                    && (replayed || !late_key(&mut logos.active.late, &k))
                    && k.kind == KeyEventKind::Press
                {
                    driver.sidebar_mut().key(decode(k));
                }
                if let Event::Paste(text) = &ev {
                    driver.sidebar_mut().paste(text);
                }
                if driver.sidebar().closed() {
                    return Ok(());
                }
            }
        }
    })();
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    stop(false)?;
    result
}

/// What [`logos`] leaves the event loop: the look to draw with, the uploads to
/// send again when the terminal may have dropped them, the filter for a graphics
/// reply that comes after the probe gave up, and the keys typed while it read.
#[derive(Default)]
struct Active {
    look: Option<Look>,
    uploads: Uploads,
    late: LateReply,
    /// Keys typed while the probe read standard input, to replay before any read.
    typed: std::collections::VecDeque<Event>,
}

impl Active {
    /// The next event, and whether it is a replayed one: a key typed while the
    /// probe read standard input first, else one read once `ready` says one waits
    /// (`ready` waits as the loop does). `None`: nothing came.
    fn next(
        &mut self,
        ready: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<Option<(Event, bool)>> {
        if let Some(ev) = self.typed.pop_front() {
            return Ok(Some((ev, true)));
        }
        if !ready()? {
            return Ok(None);
        }
        Ok(Some((event::read()?, false)))
    }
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
                crate::view::paint_ground(look, f.area(), f.buffer_mut());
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

/// Run tde's which-key until a key is chosen or it is cancelled (`tde keys
/// --which-key`): the key to replay after the sub-prefix, or `None`.
pub fn run_which_key(mut which: crate::whichkey::WhichKey, look: &Look) -> io::Result<Option<Key>> {
    let mut terminal = start(false)?;
    let result = (|| -> io::Result<Option<Key>> {
        loop {
            terminal.draw(|f| {
                crate::view::paint_ground(look, f.area(), f.buffer_mut());
                let area = f.area();
                crate::whichkey::render_which_key(&which, look, area, f.buffer_mut());
            })?;
            if event::poll(TICK)?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                match which.key(decode(k)) {
                    crate::whichkey::Outcome::Continue => {}
                    crate::whichkey::Outcome::Cancel => return Ok(None),
                    crate::whichkey::Outcome::Chosen(key) => return Ok(Some(key)),
                }
            }
        }
    })();
    stop(false)?;
    result
}

/// Run the key menu (`tde keys --menu`) until it closes: the entry to run, or
/// `None`. `C-y` copies the entry's binding with OSC 52 and the menu stays open.
pub fn run_key_menu(menu: &mut crate::keymenu::KeyMenu, look: &Look) -> io::Result<Option<usize>> {
    run_key_menu_fed(menu, look, &mut |_| false)
}

/// [`run_key_menu`] with a group still being read: `pump` takes in what arrived
/// (never waiting) and says whether anything changed. The menu draws at once, the
/// group shows a spinner until its keys arrive, and the loop draws only on a
/// change, a key, or a spinner's frame (`ui.motion`).
pub fn run_key_menu_fed(
    menu: &mut crate::keymenu::KeyMenu,
    look: &Look,
    pump: &mut dyn FnMut(&mut crate::keymenu::KeyMenu) -> bool,
) -> io::Result<Option<usize>> {
    use crate::keymenu::Outcome as O;
    let mut terminal = start(false)?;
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<Option<usize>> {
        loop {
            redraw.mark_if(pump(menu));
            let spinning = menu.is_loading();
            if redraw.due(look.motion(), spinning) {
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    crate::keymenu::render_key_menu(menu, look, area, f.buffer_mut());
                })?;
            }
            let wait = if spinning {
                Redraw::wait(FEED_TICK, look.motion(), true)
            } else {
                TICK
            };
            if event::poll(wait)?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                redraw.mark();
                match menu.key(decode(k)) {
                    O::Continue => {}
                    O::Close => return Ok(None),
                    O::Run(i) => return Ok(Some(i)),
                    O::Copy(text) => menu.copied(copy(&text).map_err(|e| e.to_string())),
                }
            }
        }
    })();
    stop(false)?;
    result
}

/// Run `tde observe` full screen until it closes (decision P7). `probe` looks for
/// the sources on a worker thread, so a slow or down host never holds the keys: past
/// `deadline` it counts as down. `open` opens a command in a pane beside or a new
/// tab and says what it did; a command opened closes the picker, a failure is shown
/// on its footer and it stays, so `open` must never print while the picker holds the
/// screen. `y` copies with OSC 52. A probe still running when it closes is the
/// caller's to stop (its runner's cancel): nothing here waits on it. The phone's
/// layout (`--full`) takes the mouse: a tap selects a row or opens with the button.
pub fn run_observe(
    mut picker: crate::observe::Observe,
    look: &Look,
    probe: impl Fn() -> tde_core::observe::Found + Send + Sync + 'static,
    deadline: Duration,
    open: &mut dyn FnMut(crate::observe::Place, &str) -> Result<String, String>,
) -> io::Result<()> {
    use crate::observe::Request;
    let mut fetch = crate::worker::Fetch::new(probe, deadline);
    fetch.start();
    let mouse = picker.full();
    let mut terminal = start(mouse)?;
    let mut hits = Vec::new();
    let result = (|| -> io::Result<()> {
        while !picker.closed() {
            if let Some(found) = fetch.poll() {
                picker.answer(found);
            } else if fetch.stalled() && *picker.phase() == crate::observe::Phase::Looking {
                picker.down(tde_core::observe::NO_ANSWER.to_owned());
            }
            terminal.draw(|f| {
                crate::view::paint_ground(look, f.area(), f.buffer_mut());
                let area = f.area();
                hits = crate::observe_view::render_observe(&picker, look, area, f.buffer_mut());
            })?;
            if !event::poll(FOLLOW_TICK)? {
                continue;
            }
            let request = match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => picker.key(decode(k)),
                Event::Mouse(m) if mouse => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => hits
                        .iter()
                        .find(|(y, _)| *y == m.row)
                        .and_then(|(_, hit)| picker.tap(*hit)),
                    MouseEventKind::ScrollDown => {
                        picker.scroll(true);
                        None
                    }
                    MouseEventKind::ScrollUp => {
                        picker.scroll(false);
                        None
                    }
                    _ => None,
                },
                _ => continue,
            };
            match request {
                // The browser leaves the picker where it was.
                Some(Request::Open(crate::observe::Place::Browser, url)) => {
                    picker.say(open(crate::observe::Place::Browser, &url));
                }
                Some(Request::Open(place, command)) => match open(place, &command) {
                    Ok(_) => break,
                    Err(e) => picker.say(Err(e)),
                },
                Some(Request::Copy(command)) => picker.say(
                    copy(&command)
                        .map(|()| "copied".to_owned())
                        .map_err(|e| e.to_string()),
                ),
                Some(Request::Retry) => {
                    if fetch.start() {
                        picker.looking();
                    } else {
                        picker.say(Err("still waiting on the last try".to_owned()));
                    }
                }
                None => {}
            }
        }
        Ok(())
    })();
    stop(mouse)?;
    result
}

/// Run `tde configure` full screen until it ends: written, printed, skipped or
/// quit. Nothing is written here; the caller reads [`crate::Configure::outcome`] and
/// the answers once the terminal is back. The preview (the answers
/// applied to a copy of the config, and its diff) is drafted on a worker: the form
/// draws and takes keys at once, and the preview pane spins until the draft of the
/// latest answers is in. Answers changed while a draft runs are drafted next, once,
/// whatever came between. The draft is pure work on the config in memory, so the
/// form waits for the one running (if any) when it closes.
pub fn run_configure(
    mut form: crate::Configure,
    drafter: &(dyn crate::Drafter + Sync),
    look: &Look,
) -> io::Result<crate::Configure> {
    use std::sync::mpsc::{self, TryRecvError};
    let mut terminal = start(false)?;
    // Whatever happens in the loop, the terminal is put back before it is said.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        std::thread::scope(|scope| -> io::Result<()> {
            let (ask, asked) = mpsc::channel::<(u64, crate::configure::Answers)>();
            let (tell, told) = mpsc::channel::<(u64, Result<crate::configure::Preview, String>)>();
            scope.spawn(move || {
                while let Ok(mut job) = asked.recv() {
                    // Only the latest answers: the ones in between are stale already.
                    while let Ok(newer) = asked.try_recv() {
                        job = newer;
                    }
                    if tell.send((job.0, draft(drafter, &job.1))).is_err() {
                        break;
                    }
                }
            });
            let mut asked_for = 0u64;
            let mut redraw = Redraw::new();
            while !form.closed() {
                if let Some(answers) = form.to_draft() {
                    asked_for += 1;
                    if ask.send((asked_for, answers)).is_err() {
                        form.draft_failed("the drafting worker stopped");
                    }
                    redraw.mark();
                }
                loop {
                    match told.try_recv() {
                        Ok((n, Ok(preview))) => form.drafted(preview, n == asked_for),
                        Ok((_, Err(why))) => {
                            form.draft_failed(why);
                            // A panic's hook put the terminal back: take it again.
                            resume(false)?;
                            terminal.clear()?;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            if form.drafting().is_some() {
                                form.draft_failed("the drafting worker stopped");
                            }
                            break;
                        }
                    }
                    redraw.mark();
                }
                let spinning = form.drafting().is_some();
                if redraw.due(look.motion(), spinning) {
                    terminal.draw(|f| {
                        crate::view::paint_ground(look, f.area(), f.buffer_mut());
                        let area = f.area();
                        if let Some((x, y)) =
                            crate::render_configure(&form, look, area, f.buffer_mut())
                        {
                            f.set_cursor_position(Position::new(x, y));
                        }
                    })?;
                }
                let wait = if spinning {
                    Redraw::wait(FEED_TICK, look.motion(), true)
                } else {
                    TICK
                };
                if event::poll(wait)? {
                    let ev = event::read()?;
                    redraw.mark();
                    if let Event::Key(k) = ev
                        && k.kind == KeyEventKind::Press
                    {
                        form.key(decode(k));
                    }
                }
            }
            drop(ask);
            // The last draft, if the form closed before it came: the review reads it.
            while form.drafting().is_some() {
                match told.recv() {
                    Ok((n, Ok(preview))) => form.drafted(preview, n == asked_for),
                    Ok((_, Err(why))) => form.draft_failed(why),
                    Err(_) => form.draft_failed("the drafting worker stopped"),
                }
            }
            Ok(())
        })
    }));
    stop(false)?;
    match result {
        Ok(r) => r.map(|()| form),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Draft the preview of `answers`. A drafter that panics is a draft that failed,
/// and why: the form says so instead of waiting on it for good.
fn draft(
    drafter: &(dyn crate::Drafter + Sync),
    answers: &crate::configure::Answers,
) -> Result<crate::configure::Preview, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drafter.preview(answers))).map_err(
        |panic| {
            let why = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "it stopped".to_owned());
            format!("the drafter panicked: {why}")
        },
    )
}

/// Agent logos, carried out after a surface's first frame: the surface draws text
/// labels at once, and its logos take their place when they are ready. One for each
/// loop (the portal, the context sidebar, the nav): [`Logos::update`] each turn,
/// draw with its `look` (or the base look until then), and read events through
/// [`Active::next`].
///
/// Reading them (the environment, each logo, an SVG rasterized) runs on a worker
/// ([`Look::with_logos_later`]); every surface drawn with the look sees its result,
/// one that closed before it was ready included. The terminal probe and the uploads
/// stay on the loop's thread: the probe writes a query and reads the reply from
/// standard input (up to [`crate::graphics::term::TIMEOUT`]), which nothing else may
/// read at the same time, so it runs between frames, before the next event is read.
/// Keys typed while it read are replayed ([`Active::typed`]); a reply that comes
/// after the probe gave up is swallowed by [`late_key`].
struct Logos {
    /// A plan already read ([`Look::with_logos`]).
    now: Option<Plan>,
    /// A plan still being read.
    later: Option<crate::view::LaterPlan>,
    /// Whether the first frame is drawn: nothing happens before it.
    pub(crate) drawn: bool,
    /// What the probe and the uploads left the loop.
    active: Active,
    /// The look that draws the logos, once they are uploaded.
    look: Option<Look>,
}

impl Logos {
    fn new(look: &Look) -> Self {
        Self {
            now: look.logos.clone(),
            later: look.logos_later.clone(),
            drawn: false,
            active: Active::default(),
            look: None,
        }
    }

    /// Whether a plan is still to come: the loop wakes every [`FEED_TICK`] for it.
    fn waiting(&self) -> bool {
        self.later.is_some() || (self.now.is_some() && !self.drawn)
    }

    /// `wait`, no longer than [`FEED_TICK`] while a plan is still to come, and no
    /// wait at all while typed keys wait to be replayed.
    fn cap(&self, wait: Duration) -> Duration {
        if !self.active.typed.is_empty() {
            Duration::ZERO
        } else if self.waiting() {
            wait.min(FEED_TICK)
        } else {
            wait
        }
    }

    /// Take the logos in once they are ready (probe, upload, the look that draws
    /// them). Whether the look changed, so the loop draws.
    fn update(&mut self, base: &Look) -> bool {
        let Some(mut active) = self.ready(base) else {
            return false;
        };
        self.look = active.look.take();
        self.active = active;
        true
    }

    /// Once the first frame is drawn and the plan is in: probe, upload, and the
    /// look that draws them. `None` until then, and after.
    fn ready(&mut self, look: &Look) -> Option<Active> {
        if !self.drawn {
            return None;
        }
        let plan = match self.now.take() {
            Some(p) => p,
            None => {
                let p = self.later.as_ref()?.get()?.clone();
                self.later = None;
                p
            }
        };
        Some(logos(look, &plan))
    }
}

/// Decide whether agent logos are drawn and, if so, upload each one. Runs in raw
/// mode, after the first frame ([`Logos`]). `look: None` keeps the caller's look
/// (text labels, or logos already set with [`Look::with_slots`]).
fn logos(look: &Look, plan: &Plan) -> Active {
    let mut active = Active::default();
    if plan.logos.is_empty() {
        return active;
    }
    let decision = crate::graphics::decide(plan.mode, &plan.env, || {
        let p = crate::graphics::term::probe(plan.env.tmux);
        if p.timed_out {
            active.late = LateReply::armed(Instant::now());
        }
        active.typed = crate::graphics::term::typed_events(&p.typed).into();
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

/// Keep one line drawn in place at the top of the terminal until `q`, `Esc` or `C-c`:
/// the status bar in a one-row pane (`tde status --line --follow`). `fetch` reads
/// what to show, at once and then every `every`; `draw` lays it out at a width, the
/// terminal's or `width`, and runs again when the terminal is resized. Each redraw
/// clears the row and writes it with no newline, so the line never scrolls. Raw mode
/// and a hidden cursor last as long as the loop, and are put back however it ends.
pub fn follow_line<T>(
    mut fetch: impl FnMut() -> T,
    mut draw: impl FnMut(&T, usize) -> String,
    width: Option<usize>,
    every: Duration,
) -> io::Result<()> {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = ratatui::crossterm::terminal::disable_raw_mode();
            let _ = execute!(io::stdout(), ratatui::crossterm::cursor::Show);
        }
    }
    enable_raw_mode()?;
    let _restore = Restore;
    let mut out = io::stdout();
    execute!(out, ratatui::crossterm::cursor::Hide)?;
    let cols = || {
        width
            .unwrap_or_else(|| terminal_cols().map_or(80, usize::from))
            .max(1)
    };
    let mut data = fetch();
    let mut fetched = Instant::now();
    let mut dirty = true;
    let mut listener = Listener::process();
    loop {
        if dirty {
            let line = draw(&data, cols());
            write!(out, "\x1b[H\r\x1b[2K{line}")?;
            out.flush()?;
            dirty = false;
        }
        // The daemon said something changed: read now, not at the next interval.
        let woke = listener.woke();
        let wait = listener.every(every).saturating_sub(fetched.elapsed());
        if woke || wait.is_zero() {
            data = fetch();
            fetched = Instant::now();
            dirty = true;
            continue;
        }
        if !listener.poll(wait.min(TICK))? {
            continue;
        }
        match event::read()? {
            Event::Resize(..) => dirty = true,
            Event::Key(k) if k.kind != KeyEventKind::Release => match decode(k) {
                Key::Char('q') | Key::Esc | Key::Ctrl('c') => return Ok(()),
                _ => {}
            },
            _ => {}
        }
    }
}

/// The terminal's size, columns then rows, when stdout is a terminal.
pub fn terminal_size() -> Option<(u16, u16)> {
    ratatui::crossterm::terminal::size().ok()
}

/// How often the nav reads a fresh snapshot.
const NAV_RELOAD: Duration = Duration::from_secs(5);
/// How often it asks where focus is.
const NAV_FOCUS: Duration = Duration::from_millis(500);
/// How often the nav's status line is read: as often as the status bar reads its own.
const NAV_BAR: Duration = Duration::from_secs(3);
/// How long a snapshot or focus read may take before the nav says it is slow.
pub(crate) const NAV_DEADLINE: Duration = Duration::from_secs(5);

/// One preview state per pane, read on workers: a state keeps only the live screen
/// it was last asked for, and a surface reads several at once. The nav and the
/// dashboard read blocked agents' choices through it.
pub struct Screens {
    map: std::collections::HashMap<ItemId, crate::preview::PreviewState>,
    make: Box<dyn Fn() -> crate::preview::PreviewState>,
}

impl std::fmt::Debug for Screens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screens")
            .field("panes", &self.map.len())
            .finish_non_exhaustive()
    }
}

impl Screens {
    /// Screens read through the preview states `make` makes, one per pane.
    pub fn new(make: impl Fn() -> crate::preview::PreviewState + 'static) -> Self {
        Self {
            map: std::collections::HashMap::new(),
            make: Box::new(make),
        }
    }

    /// Keep only the panes in `wanted`, and take in what their reads answered.
    pub fn keep(&mut self, wanted: &std::collections::HashSet<ItemId>) {
        self.map.retain(|p, _| wanted.contains(p));
        for st in self.map.values_mut() {
            st.tick();
        }
    }

    /// A new snapshot: every screen is read again.
    pub fn invalidate_all(&mut self) {
        for st in self.map.values_mut() {
            st.invalidate();
        }
    }

    /// `pane` changed (an answer went to it): read it again.
    pub fn invalidate(&mut self, pane: &ItemId) {
        if let Some(st) = self.map.get_mut(pane) {
            st.invalidate();
        }
    }

    /// Whether a read is out.
    pub fn busy(&self) -> bool {
        self.map.values().any(crate::preview::PreviewState::busy)
    }

    /// The screen of `pane` as plain lines: `None` while it is read, `Some(None)`
    /// when it could not be.
    /// With `fresh`, a stale screen (read before the last snapshot) counts as not
    /// read yet: choices must come from a read of the question asked now.
    pub fn lines(&mut self, pane: &ItemId, fresh: bool) -> Option<Option<Vec<String>>> {
        let make = &self.make;
        let st = self.map.entry(pane.clone()).or_insert_with(make);
        screen_lines(st, pane, fresh)
    }
}

/// [`Screens::lines`] through one preview state.
fn screen_lines(
    st: &mut crate::preview::PreviewState,
    pane: &ItemId,
    fresh: bool,
) -> Option<Option<Vec<String>>> {
    {
        use crate::preview::{Preview, Shown, Want};
        let want = Want::Screen(pane.clone());
        // Fresh: a screen from before the last snapshot or answer is not read yet.
        let got = if fresh {
            st.get_fresh(&want)
        } else {
            st.get(&want)
        };
        match got {
            // The read since the last change failed: not read, and unknown.
            Some(Preview::Stale(_)) if fresh => Some(None),
            Some(Preview::Ready(Shown::Lines(l)) | Preview::Stale(Shown::Lines(l))) => Some(Some(
                l.iter()
                    .map(|spans| spans.iter().map(|s| s.content.as_ref()).collect())
                    .collect(),
            )),
            Some(Preview::Ready(_) | Preview::Stale(_) | Preview::TimedOut) => Some(None),
            Some(Preview::Loading) | None => None,
        }
    }
}

/// The nav and its workers: snapshots, focus and pane screens are all read on
/// worker threads with a deadline ([`crate::worker::Fetch`], [`PreviewState`]), so a
/// key is answered at once whatever a host or multiplexer is doing.
pub struct NavDriver {
    nav: crate::nav::Nav,
    /// The items of a snapshot that just came in, for the loop to hand to the
    /// multiplexer bridge ([`MuxActions::refresh`]).
    fresh: Option<Vec<tde_core::Item>>,
    snap: crate::worker::Fetch<Result<crate::nav::NavData, String>>,
    focus: crate::worker::Fetch<Result<Option<ItemId>, String>>,
    screens: Screens,
    /// The one preview state the float the nav draws itself reads its pane through,
    /// kept for the driver's life as the portal keeps its preview's: its guard holds
    /// a pane that is still being read, so no pane ever has two captures out. Asked
    /// only while that float is open, and again every [`crate::peek::REFRESH`].
    last: crate::preview::PreviewState,
    /// How the float is drawn here ([`crate::peek::PeekMode`]).
    peek: crate::peek::PeekMode,
    /// Which pane the float is told to show, once the cursor settles.
    debounce: crate::peek::Debounce,
    /// The row the float showed went away, and no row has settled since.
    peek_gone: bool,
    /// Remembers where the user is before a go ([`crate::nav::NavRequest::Go`]), for
    /// `tde nav --back`.
    origin: Option<Box<dyn FnMut() -> Result<(), String>>>,
    /// The nav's own pane: focus anywhere else closes the float.
    own_pane: Option<ItemId>,
    /// When the float last opened: a focus read asked before then says where focus
    /// was before the user pressed the key, and closes nothing.
    peek_opened: Option<Instant>,
    /// When the focus read in flight was asked. Unlike `focused`, which a jump
    /// clears to force the next read, it always names the read that will answer.
    focus_asked: Option<Instant>,
    /// The agent last told to the source ([`crate::nav::NavSource::set_cursor`]).
    told: Option<ItemId>,
    /// The clock the cursor settles by ([`crate::peek::SETTLE`]); tests set their
    /// own.
    clock: std::sync::Arc<dyn Fn() -> Instant + Send + Sync>,
    source: std::sync::Arc<dyn crate::nav::NavSource>,
    snapped: Option<Instant>,
    focused: Option<Instant>,
    /// `--fake`: a jump moves the (made-up) focus, so the card folds as it would.
    fake: bool,
    problem: Option<String>,
    /// A choice or reply waiting for its fresh read.
    pending: Option<crate::card::Recheck<crate::nav::NavRequest>>,
    /// How long that read may take.
    recheck: Duration,
    /// A jump with no client to move: the nav closes and the terminal attaches.
    attach: Option<Attach>,
    /// The state shared with the navs in other sessions (`nav.share: all`).
    share: Option<SharedNav>,
    /// The status line's reads (`nav.status_line`), and when the last one started.
    bar: Option<(BarFetch, Option<Instant>)>,
    /// What the daemon's feed wakes the loop with ([`crate::wake`]).
    listener: Listener,
}

/// The status line's worker ([`NavDriver::with_status_line`]).
type BarFetch = crate::worker::Fetch<Result<Option<crate::status_bar::Bar>, String>>;

/// The file the navs share ([`tde_core::nav_share`]), and what this nav last wrote
/// or took from it.
#[derive(Debug)]
struct SharedNav {
    path: std::path::PathBuf,
    /// The state last written or applied: a read that finds it again changes
    /// nothing, and the user's next change is measured against it.
    last: Option<tde_core::nav_share::NavShared>,
    /// When the file was last read.
    read: Option<Instant>,
}

impl std::fmt::Debug for NavDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NavDriver")
            .field("snap", &self.snap)
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl NavDriver {
    /// A driver for `nav`, reading from `source`, and pane screens through the
    /// preview states `screens` makes (one per pane).
    pub fn new(
        nav: crate::nav::Nav,
        source: std::sync::Arc<dyn crate::nav::NavSource>,
        screens: impl Fn() -> crate::preview::PreviewState + 'static,
        fake: bool,
    ) -> Self {
        Self::with_deadline(nav, source, screens, fake, NAV_DEADLINE)
    }

    /// [`NavDriver::new`] with its own deadline, for tests.
    pub fn with_deadline(
        nav: crate::nav::Nav,
        source: std::sync::Arc<dyn crate::nav::NavSource>,
        screens: impl Fn() -> crate::preview::PreviewState + 'static,
        fake: bool,
        deadline: Duration,
    ) -> Self {
        let s = std::sync::Arc::clone(&source);
        let snap = crate::worker::Fetch::new(move || s.snapshot(), deadline);
        let s = std::sync::Arc::clone(&source);
        let focus = crate::worker::Fetch::new(move || s.focus(), deadline);
        let last = screens().with_ttl(crate::peek::REFRESH);
        Self {
            nav,
            fresh: None,
            snap,
            focus,
            last,
            peek: crate::peek::PeekMode::Unavailable(
                "the preview needs tmux or Rex: it opens beside the nav there".to_owned(),
            ),
            debounce: crate::peek::Debounce::default(),
            peek_gone: false,
            origin: None,
            own_pane: None,
            peek_opened: None,
            focus_asked: None,
            told: None,
            clock: std::sync::Arc::new(Instant::now),
            screens: Screens::new(screens),
            source,
            snapped: None,
            focused: None,
            fake,
            problem: None,
            pending: None,
            recheck: crate::card::RECHECK,
            attach: None,
            share: None,
            bar: None,
            listener: Listener::process(),
        }
    }

    /// Listen to `wake` instead of this process's, for tests.
    #[must_use]
    pub fn with_wake(mut self, wake: std::sync::Arc<Wake>) -> Self {
        self.listener = Listener::new(wake);
        self
    }

    /// Show the status line above the footer, read from the source every
    /// [`NAV_BAR`] on a worker (`nav.status_line`).
    #[must_use]
    pub fn with_status_line(mut self) -> Self {
        let s = std::sync::Arc::clone(&self.source);
        self.bar = Some((
            crate::worker::Fetch::new(move || s.bar(), NAV_DEADLINE),
            None,
        ));
        self
    }

    /// Share the lens, folds, filter and cursor with every other nav through the
    /// file at `path` (`nav.share: all`). What it holds now is shown at once.
    #[must_use]
    pub fn with_share(mut self, path: std::path::PathBuf) -> Self {
        self.share = Some(SharedNav {
            path,
            last: None,
            read: None,
        });
        self.read_shared();
        self
    }

    /// Take in what another nav wrote, if anything changed since this one last
    /// wrote or read it. Called every [`NAV_FOCUS`] from [`NavDriver::pump`].
    /// Returns whether it changed anything.
    pub fn read_shared(&mut self) -> bool {
        let Some(share) = self.share.as_mut() else {
            return false;
        };
        share.read = Some(Instant::now());
        let Some(found) = tde_core::nav_share::NavShared::load(&share.path) else {
            return false;
        };
        if share.last.as_ref() == Some(&found) {
            return false;
        }
        self.nav.apply_shared(&found);
        share.last = Some(found);
        true
    }

    /// After the user's key, click or paste: write what this nav shares, if the
    /// input changed it. Only input writes, never a snapshot: a nav whose rows lag
    /// must not move the cursor of the one in use. A write that fails is left
    /// for the next change.
    pub fn write_shared(&mut self) {
        let Some(share) = self.share.as_mut() else {
            return;
        };
        let now = self.nav.shared();
        if share.last.as_ref() == Some(&now) {
            return;
        }
        if now.save(&share.path).is_ok() {
            share.last = Some(now);
        }
    }

    /// Give up on a fresh read after `deadline` instead of [`crate::card::RECHECK`],
    /// for tests.
    #[must_use]
    pub const fn with_recheck(mut self, deadline: Duration) -> Self {
        self.recheck = deadline;
        self
    }

    /// Draw the float this way ([`crate::peek::PeekMode`]); by default the toggle
    /// says it cannot.
    #[must_use]
    pub fn with_peek(mut self, peek: crate::peek::PeekMode) -> Self {
        self.nav
            .set_peek_inline(matches!(peek, crate::peek::PeekMode::Inline));
        self.peek = peek;
        self
    }

    /// The nav's own pane: focus on any other pane closes the float.
    #[must_use]
    pub fn with_own_pane(mut self, pane: Option<ItemId>) -> Self {
        self.own_pane = pane;
        self
    }

    /// Remember where the user is before a go, for `tde nav --back`.
    #[must_use]
    pub fn with_origin(mut self, origin: impl FnMut() -> Result<(), String> + 'static) -> Self {
        self.origin = Some(Box::new(origin));
        self
    }

    /// The nav's terminal lost focus (a focus report): the float closes, and opens
    /// again only on its key.
    pub fn focus_lost(&mut self) {
        if self.nav.peek_open() {
            self.close_peek();
            self.nav
                .set_status(Some("preview closed: the nav lost focus".to_owned()));
        }
    }

    /// Open the float, or close it.
    fn toggle_peek(&mut self) -> Result<(), String> {
        use crate::peek::PeekMode;
        if self.nav.peek_open() {
            self.close_peek();
            return Ok(());
        }
        match &mut self.peek {
            PeekMode::Unavailable(why) => return Err(format!("no preview: {why}")),
            PeekMode::Host(h) => h.open().map_err(|e| format!("preview: {e}"))?,
            PeekMode::Inline => {}
        }
        self.debounce.reset();
        self.nav.set_peek_open(true);
        self.peek_opened = Some(Instant::now());
        Ok(())
    }

    /// Close the float if it is open: no capture and no conversation read for it
    /// after this.
    fn close_peek(&mut self) {
        if !self.nav.peek_open() {
            return;
        }
        if let crate::peek::PeekMode::Host(h) = &mut self.peek {
            h.close();
        }
        self.nav.set_peek_open(false);
        self.debounce.reset();
        self.peek_gone = false;
        self.tell_cursor(None);
    }

    /// Settle the cursor by `clock` instead of the system's, for tests.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        self.clock = std::sync::Arc::new(clock);
        self
    }

    /// The attach a jump answered outside the multiplexer: the nav then closes, and
    /// the terminal is attached once it is given back.
    pub const fn take_attach(&mut self) -> Option<Attach> {
        self.attach.take()
    }

    /// The nav.
    pub const fn nav(&self) -> &crate::nav::Nav {
        &self.nav
    }

    /// The nav, to draw it.
    pub const fn nav_mut(&mut self) -> &mut crate::nav::Nav {
        &mut self.nav
    }

    /// Which reads are out: one that answers, or starts, is a change to draw.
    fn busy(&self) -> [bool; 5] {
        [
            self.snap.busy(),
            self.focus.busy(),
            self.screens.busy(),
            self.last.busy(),
            self.pending.is_some(),
        ]
    }

    /// Take in what the workers answered and start the reads that are due. Never
    /// waits on a read. Returns whether anything shown may have changed: the loop
    /// draws only then, or for a spinner.
    pub fn pump(&mut self) -> bool {
        let busy = self.busy();
        let status = self.nav.status().map(str::to_owned);
        let told = self.debounce.told().cloned();
        let mut changed = false;
        self.nav.set_now(self.source.now());
        if let Some(r) = self.snap.poll() {
            changed = true;
            match r {
                Ok(d) => {
                    self.problem = d.problem.clone();
                    self.fresh = Some(d.graph.items().cloned().collect());
                    self.nav.set_data(d);
                    self.screens.invalidate_all();
                    self.last.invalidate();
                }
                Err(e) => {
                    // The first snapshot failed: not loading any more, and why.
                    self.nav.set_failed(e.clone());
                    self.problem = Some(e);
                }
            }
        }
        if let Some(Ok(Some(f))) = self.focus.poll() {
            changed |= self.nav.focus() != Some(&f);
            // Focus moved off the nav (another pane or window of its session): the
            // float closes, as on a focus report, for a tmux with focus-events off.
            // Only a read asked once the float was open: one asked before says where
            // focus was then, and would close a float the user just opened.
            let fresh = self
                .focus_asked
                .is_some_and(|asked| self.peek_opened.is_none_or(|open| asked >= open));
            if fresh && self.own_pane.as_ref().is_some_and(|own| own != &f) {
                self.focus_lost();
            }
            self.nav.set_focus(Some(f));
        }
        // The daemon said something changed: read everything again now. A read still
        // in flight leaves the marks cleared, so the next pump asks again the moment
        // it is done.
        if self.listener.woke() {
            self.snapped = None;
            self.focused = None;
            if let Some((_, started)) = self.bar.as_mut() {
                *started = None;
            }
        }
        if self
            .snapped
            .is_none_or(|t| t.elapsed() >= self.listener.every(NAV_RELOAD))
            && self.snap.start()
        {
            self.snapped = Some(Instant::now());
        }
        if self.focused.is_none_or(|t| t.elapsed() >= NAV_FOCUS) && self.focus.start() {
            self.focused = Some(Instant::now());
            self.focus_asked = self.focused;
        }
        if self
            .share
            .as_ref()
            .is_some_and(|s| s.read.is_none_or(|t| t.elapsed() >= NAV_FOCUS))
        {
            changed |= self.read_shared();
        }
        if let Some((fetch, started)) = self.bar.as_mut() {
            // A read that fails keeps the line shown: the next one tries again.
            if let Some(Ok(bar)) = fetch.poll() {
                changed |= self.nav.bar() != bar.as_ref();
                self.nav.set_bar(bar);
            }
            if started.is_none_or(|t| t.elapsed() >= self.listener.every(NAV_BAR)) && fetch.start()
            {
                *started = Some(Instant::now());
            }
        }
        let slow = self.snap.stalled().then(|| {
            if self.nav.loading() {
                "⋯ still reading the hosts".to_owned()
            } else {
                "⋯ snapshot is slow: showing the last one".to_owned()
            }
        });
        // A status of the user's own (a send) stays until the next key.
        if self.nav.status().is_none() || slow.is_some() {
            self.nav.set_status(slow.or_else(|| self.problem.clone()));
        }
        // One preview state per pane: a state keeps only the live screen it was
        // last asked for, and the nav reads several at once.
        self.follow();
        let choices = self.nav.wants_choices();
        let wanted: std::collections::HashSet<ItemId> =
            choices.iter().map(|(_, p)| p.clone()).collect();
        self.screens.keep(&wanted);
        for (agent, pane) in choices {
            match self.screens.lines(&pane, true) {
                Some(Some(t)) => self.nav.set_choices(&agent, crate::nav::parse_choices(&t)),
                // Failed or timed out: unknown, never "no menu".
                Some(None) => self.nav.set_unread(&agent),
                None => {}
            }
        }
        changed
            || busy != self.busy()
            || status.as_deref() != self.nav.status()
            || told != self.debounce.told().cloned()
    }

    /// The float follows the cursor: the row it rests on is told to it once it has
    /// rested for [`crate::peek::SETTLE`] ([`crate::peek::Debounce`]), and the source
    /// is told that row's agent, so its conversation is read with the next snapshot
    /// (at once when it was never looked up). With the float closed nothing is read
    /// for it: no capture and no conversation.
    fn follow(&mut self) {
        use crate::peek::PeekMode;
        self.last.tick();
        if !self.nav.peek_open() {
            return;
        }
        // The row shown went away (its session closed, its host went down): the
        // float stops reading its pane and says so, until the cursor settles again.
        if self
            .debounce
            .told()
            .is_some_and(|t| !self.nav.shows(&t.pane))
        {
            self.debounce.gone();
            self.peek_gone = true;
            if let PeekMode::Host(h) = &mut self.peek
                && let Err(e) = h.show(None)
            {
                self.nav.set_status(Some(format!("preview: {e}")));
            }
        }
        if let Some(spot) = self.debounce.next(self.nav.peek_spot(), (self.clock)()) {
            self.peek_gone = false;
            if let PeekMode::Host(h) = &mut self.peek
                && let Err(e) = h.show(Some(&spot))
            {
                self.nav.set_status(Some(format!("preview: {e}")));
            }
        }
        if !self.debounce.settling() && self.debounce.told().is_some() {
            self.tell_cursor(self.nav.last_agent());
        }
        if matches!(self.peek, PeekMode::Inline) {
            self.inline_view();
        }
    }

    /// The float the nav draws itself: the told row's pane, read through
    /// [`NavDriver::last`], one capture at a time, again every
    /// [`crate::peek::REFRESH`].
    fn inline_view(&mut self) {
        use crate::preview::{Preview, Shown, Want};
        let Some(spot) = self.debounce.told().cloned() else {
            let note = self.peek_gone.then(|| crate::peek::GONE.to_owned());
            self.nav.set_peek_view(None, None, note);
            return;
        };
        let (screen, note) = match self.last.get(&Want::Screen(spot.pane.clone())) {
            Some(Preview::Ready(Shown::Lines(l)) | Preview::Stale(Shown::Lines(l))) => {
                (Some(l.clone()), None)
            }
            Some(Preview::Ready(Shown::Failed(e)) | Preview::Stale(Shown::Failed(e))) => {
                (None, Some(e.clone()))
            }
            Some(Preview::TimedOut) => (None, Some("the pane did not answer in time".to_owned())),
            _ => (None, None),
        };
        self.nav.set_peek_view(Some(spot), screen, note);
    }

    /// Tell the source the agent whose conversation the float's header reads, and
    /// snapshot soon when its conversation was never looked up.
    fn tell_cursor(&mut self, agent: Option<ItemId>) {
        if agent == self.told {
            return;
        }
        self.source.set_cursor(agent.clone());
        if agent.as_ref().is_some_and(|a| self.nav.talk_pending(a)) {
            self.snapped = None;
        }
        self.told = agent;
    }

    /// How long the loop may wait for an event: soon while a read is out, or while
    /// the cursor settles.
    pub fn wait(&self) -> Duration {
        let settling = self.debounce.settling();
        if self.pending.is_some()
            || self.snap.busy()
            || self.focus.busy()
            || self.screens.busy()
            || self.last.busy()
            || settling
        {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(250)
        }
    }

    /// Whether a choice is waiting for its fresh read before it is sent.
    pub const fn checking(&self) -> bool {
        self.pending.is_some()
    }

    /// Send a choice or reply whose fresh read has come back, if it still matches,
    /// or say why not. Past its deadline with no answer, nothing is sent. Never waits.
    pub fn settle(&mut self, mux: &mut dyn MuxActions) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let (req, guard, verdict) = match p.poll() {
            Ok(done) => done,
            Err(p) => {
                self.pending = Some(p);
                return;
            }
        };
        let who = match &req {
            crate::nav::NavRequest::Send { target, .. } => target.name.clone(),
            crate::nav::NavRequest::Jump(t)
            | crate::nav::NavRequest::Go(t)
            | crate::nav::NavRequest::Rename { target: t, .. }
            | crate::nav::NavRequest::Run { target: t, .. } => t.name.clone(),
            crate::nav::NavRequest::Suggested(sug) => sug.shown.clone(),
            crate::nav::NavRequest::Peek | crate::nav::NavRequest::Close(_) => String::new(),
        };
        let result = match verdict.refusal(&who) {
            Some(why) => Err(why),
            None => self.deliver(&req, mux),
        };
        if result.is_ok() {
            self.nav.sent(&guard.agent);
            if let crate::nav::NavRequest::Send { target, .. } = &req {
                // The choices come from a screen read after this answer.
                self.screens.invalidate(&target.id);
            }
        }
        self.focused = None;
        self.nav.finish(&req, result);
    }

    fn deliver(
        &mut self,
        req: &crate::nav::NavRequest,
        mux: &mut dyn MuxActions,
    ) -> Result<(), String> {
        use crate::nav::NavRequest;
        match req {
            NavRequest::Jump(t) => {
                let s = mux.switch(t).map_err(|e| format!("jump {}: {e}", t.name))?;
                self.attach = attach_of(s);
                Ok(())
            }
            NavRequest::Go(t) => {
                // The float is peek; going is the real pane. It closes first, and
                // where the user was is kept for `tde nav --back`.
                self.close_peek();
                let kept = self.origin.as_mut().map_or(Ok(()), |o| o());
                let s = mux
                    .switch(t)
                    .map_err(|e| format!("go to {}: {e}", t.name))?;
                self.attach = attach_of(s);
                kept.map_err(|e| format!("went to {}, but back will not return: {e}", t.name))
            }
            NavRequest::Peek => self.toggle_peek(),
            NavRequest::Run { name, target } => self.source.run_action(name, &target.id).map(drop),
            NavRequest::Suggested(sug) => self.source.run_suggested(sug).map(drop),
            NavRequest::Close(list) => {
                // Each one in turn; one that fails does not stop the rest.
                let mut failed = Vec::new();
                for c in list {
                    let done = if c.session {
                        mux.kill(&c.target)
                    } else {
                        mux.close_pane(&c.target)
                    };
                    if let Err(e) = done {
                        failed.push(format!("{}: {e}", c.target.name));
                    }
                }
                match failed.as_slice() {
                    [] => Ok(()),
                    [one] if list.len() == 1 => Err(format!("close {one}")),
                    _ => Err(format!(
                        "closed {} of {}; not {}",
                        list.len() - failed.len(),
                        list.len(),
                        failed.join(", ")
                    )),
                }
            }
            NavRequest::Rename { target, of, name } => self.rename(mux, target, of, name),
            NavRequest::Send {
                target,
                text,
                enter,
                ..
            } => if *enter {
                mux.send(target, text)
            } else {
                mux.type_keys(target, text)
            }
            .map_err(|e| format!("send to {}: {e}", target.name)),
        }
    }

    /// Rename `target` where its name lives. An agent's `/rename` is typed only
    /// once a fresh read of its state, past every cache, finds it idle at its
    /// prompt: never into its work or its question.
    fn rename(
        &self,
        mux: &mut dyn MuxActions,
        target: &tde_core::Target,
        of: &crate::nav::Renaming,
        name: &str,
    ) -> Result<(), String> {
        use crate::nav::Renaming;
        let Renaming::Agent { agent, .. } = of else {
            return mux
                .rename(target, name)
                .map_err(|e| format!("rename {}: {e}", target.name));
        };
        // The line typed is exactly `/rename <name>` and Enter: a name that would
        // be a key, a new line or a file picker is never typed.
        if let Some(why) = crate::nav::agent_name_refused(name) {
            return Err(format!("nothing renamed · {why}"));
        }
        match self.source.state_of(agent) {
            Ok(None) => Err(format!("nothing renamed · {} is gone", target.name)),
            Ok(Some(state)) => match crate::nav::rename_refused(&target.name, Some(state)) {
                Some(why) => Err(format!("nothing renamed · {why}")),
                None => mux
                    .send(target, &format!("/rename {name}"))
                    .map_err(|e| format!("rename {}: {e}", target.name)),
            },
            Err(e) => Err(format!("nothing renamed · {e}")),
        }
    }

    /// A paste, from bracketed paste: only ever text for the line being typed.
    pub fn paste(&mut self, text: &str) {
        self.nav.paste(text);
    }

    /// Carry out `req` through `mux` and tell the nav how it went.
    pub fn run(&mut self, req: &crate::nav::NavRequest, mux: &mut dyn MuxActions) {
        use crate::nav::NavRequest;
        // A choice goes out only once its agent is read again: off the UI thread.
        if let NavRequest::Send {
            guard: Some(g),
            what,
            ..
        } = req
        {
            if self.pending.is_some() {
                self.nav.set_status(Some(
                    "still checking the last answer: nothing sent".to_owned(),
                ));
                return;
            }
            let source = std::sync::Arc::clone(&self.source);
            let read: crate::card::BlockedOn = std::sync::Arc::new(move |a| source.blocked_on(a));
            self.pending = Some(crate::card::Recheck::with_deadline(
                &read,
                g.clone(),
                req.clone(),
                self.recheck,
            ));
            self.nav.set_status(Some(format!("checking {what}…")));
            return;
        }
        let result = self.deliver(req, mux);
        if self.fake
            && result.is_ok()
            && let NavRequest::Jump(t) | NavRequest::Go(t) = req
        {
            self.nav.set_focus(Some(t.id.clone()));
        }
        // Look again soon: a jump moves focus, an answer unblocks an agent.
        self.focused = None;
        let went = result.is_ok();
        self.nav.finish(req, result);
        // Nothing was kept for `tde nav --back` (no pane of its own, `--fake`): the
        // status does not promise a way back.
        if went
            && self.origin.is_none()
            && let NavRequest::Go(t) = req
        {
            self.nav.set_status(Some(format!("went to {}", t.name)));
        }
    }
}

impl Drop for NavDriver {
    /// The nav is closing: its float closes with it (on `q`, an error or a panic;
    /// a nav killed outright leaves a follower that sees it gone and exits).
    fn drop(&mut self) {
        self.close_peek();
    }
}

/// Puts the terminal back however the nav ends, a panic or an early error
/// included: bracketed paste off (no panic hook knows it was on), then raw mode,
/// the mouse and the alternate screen. Made before the terminal is touched.
struct Restore<W: io::Write> {
    out: W,
    mouse: bool,
    /// Also restore raw mode and the screen ([`stop`]); off in tests.
    stop: bool,
    done: bool,
}

impl<W: io::Write> Restore<W> {
    /// Restore now, reporting a failure, rather than on drop.
    fn finish(mut self) -> io::Result<()> {
        self.done = true;
        // The cursor too: ratatui shows it again only when its `Terminal` drops,
        // which an exec of an attach never lets happen.
        let _ = execute!(self.out, DisableBracketedPaste, Show);
        if self.stop {
            stop(self.mouse)?;
        }
        Ok(())
    }
}

impl<W: io::Write> Drop for Restore<W> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let _ = execute!(self.out, DisableBracketedPaste, Show);
        if self.stop {
            let _ = stop(self.mouse);
        }
    }
}

/// Run the nav full screen until it closes.
pub fn run_nav(
    mut driver: NavDriver,
    look: &Look,
    mux: &mut dyn MuxActions,
    opts: Options,
    attacher: &mut dyn Attacher,
) -> io::Result<()> {
    use crate::nav::NavOutcome;
    let restore = Restore {
        out: io::stdout(),
        mouse: opts.mouse,
        stop: true,
        done: false,
    };
    // Digits answer a card only where the multiplexer types a key with no Enter.
    driver.nav_mut().set_reach(crate::card::Reach {
        keys: mux.types_keys(),
        reply: mux.sends(),
    });
    let mut terminal = start(opts.mouse)?;
    // A paste arrives as one event, never as keys: a pasted Enter must not send a
    // reply and a digit after it must not answer a card.
    execute!(io::stdout(), EnableBracketedPaste)?;
    // Focus reports close the float when the nav loses focus. tmux sends them only
    // with `focus-events on`; with it off, the focus poll still sees a move to
    // another pane or window of the nav's session.
    let _ = execute!(io::stdout(), EnableFocusChange);
    let base = look;
    let mut logos = Logos::new(base);
    let mut last_click: Option<(u16, u16, Instant)> = None;
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<((), Option<Attach>)> {
        loop {
            // Agent logos take the labels' place once the first frame is up.
            redraw.mark_if(logos.update(base));
            let look = logos.look.as_ref().unwrap_or(base);
            redraw.mark_if(driver.pump());
            // Actions go to what this snapshot shows, never a session that once had
            // a row's name.
            if let Some(items) = driver.fresh.take() {
                mux.refresh(&items);
            }
            let checking = driver.checking();
            driver.settle(mux);
            redraw.mark_if(checking != driver.checking());
            if let Some(a) = driver.take_attach() {
                return Ok(((), Some(a)));
            }
            // The spinner turns while the first snapshot, or a host, is read.
            let spinning = driver.nav().spinning();
            if redraw.due(look.motion(), spinning) {
                driver
                    .nav_mut()
                    .set_spin(spinner_now(look.icons, look.motion()));
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    if let Some((x, y)) = crate::nav_view::render_nav_peek(
                        driver.nav_mut(),
                        look,
                        area,
                        f.buffer_mut(),
                    ) {
                        f.set_cursor_position(Position::new(x, y));
                    }
                })?;
            }
            logos.drawn = true;
            let wait = logos.cap(Redraw::wait(driver.wait(), look.motion(), spinning));
            let Some((ev, replayed)) = logos.active.next(|| driver.listener.poll(wait))? else {
                continue;
            };
            redraw.mark();
            logos
                .active
                .uploads
                .on_event(&ev, Instant::now(), &mut io::stdout())?;
            let outcome = match ev {
                Event::Key(k) if !replayed && late_key(&mut logos.active.late, &k) => {
                    NavOutcome::Continue
                }
                Event::Key(k) if k.kind == KeyEventKind::Press => driver.nav_mut().key(decode(k)),
                Event::Paste(text) => {
                    driver.paste(&text);
                    NavOutcome::Continue
                }
                Event::FocusLost => {
                    driver.focus_lost();
                    NavOutcome::Continue
                }
                Event::Mouse(m) if opts.mouse => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        let now = Instant::now();
                        let double = last_click.is_some_and(|(x, y, at)| {
                            x == m.column && y == m.row && now.duration_since(at) < DOUBLE_CLICK
                        });
                        last_click = (!double).then_some((m.column, m.row, now));
                        driver.nav_mut().click(m.column, m.row, double)
                    }
                    MouseEventKind::ScrollDown => {
                        driver.nav_mut().wheel(true);
                        NavOutcome::Continue
                    }
                    MouseEventKind::ScrollUp => {
                        driver.nav_mut().wheel(false);
                        NavOutcome::Continue
                    }
                    _ => NavOutcome::Continue,
                },
                _ => NavOutcome::Continue,
            };
            // Before a jump runs: the nav in the session it lands in reads the
            // cursor that took it there.
            driver.write_shared();
            match outcome {
                NavOutcome::Continue => {}
                NavOutcome::Quit => return Ok(((), None)),
                NavOutcome::Run(req) => {
                    driver.run(&req, mux);
                    if let Some(a) = driver.take_attach() {
                        return Ok(((), Some(a)));
                    }
                }
            }
        }
    })();
    close_then_attach(restore, result, attacher)
}

/// What the follower is told, each time it looks ([`run_follow`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Show this row.
    Show(crate::peek::Spot),
    /// The row shown is gone: stop reading its pane, and say so.
    Clear,
    /// Nothing new: keep showing what it shows.
    Keep,
    /// The nav is gone, or closed the float: exit.
    Gone,
}

/// How often the follower looks for a new order and redraws.
pub const FOLLOW_TICK: Duration = Duration::from_millis(100);

/// The preview float's follower (on tmux, the pane the nav owns; on Rex, its
/// floating layer): draw the row `order` names, its pane mirrored through `screens`
/// (one capture at a time, again every [`crate::peek::REFRESH`]), until `order`
/// says the nav is gone. It is never focused and reads no key: a key that reaches
/// it anyway is dropped.
pub fn run_follow(
    look: &Look,
    mut order: impl FnMut() -> Order,
    mut screens: crate::preview::PreviewState,
) -> io::Result<()> {
    use crate::preview::{Preview, Shown, Want};
    let restore = Restore {
        out: io::stdout(),
        mouse: false,
        stop: true,
        done: false,
    };
    let mut terminal = start(false)?;
    let mut spot: Option<crate::peek::Spot> = None;
    let mut cleared = false;
    let result = (|| -> io::Result<()> {
        loop {
            match order() {
                Order::Gone => return Ok(()),
                Order::Show(s) => {
                    spot = Some(s);
                    cleared = false;
                }
                Order::Clear => {
                    spot = None;
                    cleared = true;
                }
                Order::Keep => {}
            }
            screens.tick();
            let (screen, note) = match &spot {
                None if cleared => (None, Some(crate::peek::GONE.to_owned())),
                Some(s) => match screens.get(&Want::Screen(s.pane.clone())) {
                    Some(Preview::Ready(Shown::Lines(l)) | Preview::Stale(Shown::Lines(l))) => {
                        (Some(l.clone()), None)
                    }
                    Some(Preview::Ready(Shown::Failed(e)) | Preview::Stale(Shown::Failed(e))) => {
                        (None, Some(e.clone()))
                    }
                    Some(Preview::TimedOut) => {
                        (None, Some("the pane did not answer in time".to_owned()))
                    }
                    _ => (None, None),
                },
                None => (None, None),
            };
            terminal.draw(|f| {
                crate::view::paint_ground(look, f.area(), f.buffer_mut());
                let view = crate::nav_view::PeekView {
                    spot: spot.as_ref(),
                    screen: screen.as_deref(),
                    note: note.as_deref(),
                    // The follower is told the row, not where it sits.
                    place: None,
                    footer: None,
                };
                crate::nav_view::render_peek(view, look, f.area(), f.buffer_mut());
            })?;
            if event::poll(FOLLOW_TICK)? {
                let _ = event::read()?;
            }
        }
    })();
    restore.finish()?;
    result
}

/// Makes the work-item source for a snapshot's graph.
pub type WorkFor = Box<dyn Fn(&Graph) -> Box<dyn WorkItemSource>>;

/// Where the dashboard's snapshots come from: the nav's source (read on a worker,
/// never the UI thread), the work items behind its cards, and the quota.
pub struct DashFeed {
    /// The snapshot: the nav's, so the two agree on every agent's state.
    pub source: std::sync::Arc<dyn crate::nav::NavSource>,
    /// The work items behind the cards. Read on the UI thread when a snapshot
    /// arrives, so it must not block.
    pub work: WorkFor,
    /// Where the agent quota is read, on a worker of its own, when a source
    /// reports one.
    pub quota: Option<QuotaRead>,
}

/// Reads the agent quota: `Ok(None)` when the source has none now.
pub type QuotaRead =
    std::sync::Arc<dyn Fn() -> Result<Option<crate::status_bar::Quota>, String> + Send + Sync>;

/// How often the dashboard reads a new snapshot.
const DASH_RELOAD: Duration = Duration::from_secs(5);

/// The dashboard and its workers: snapshots and the screens of agents waiting on
/// a numbered answer are read on workers, and a choice goes out only after its
/// agent's fresh read ([`crate::card::Recheck`]), the nav's way.
pub struct DashDriver {
    dash: crate::dash::Dash,
    /// The items of a snapshot that just came in, for the loop to hand to the
    /// multiplexer bridge ([`MuxActions::refresh`]), as the nav does.
    fresh: Option<Vec<tde_core::Item>>,
    feed: DashFeed,
    snap: Section<crate::nav::NavData>,
    /// The quota, read on its own worker so a slow source never holds the cards.
    quota: Option<Section<Option<crate::status_bar::Quota>>>,
    screens: Screens,
    /// A choice waiting for its fresh read.
    pending: Option<crate::card::Recheck<crate::dash::DashSend>>,
    /// How long that read may take.
    recheck: Duration,
    /// An open with no client to move: the dashboard closes and the terminal
    /// attaches.
    attach: Option<Attach>,
    /// What the daemon's feed wakes the loop with ([`crate::wake`]).
    listener: Listener,
}

impl std::fmt::Debug for DashDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashDriver")
            .field("snap", &self.snap)
            .finish_non_exhaustive()
    }
}

impl DashDriver {
    /// A driver for `dash`, reading from `feed`, and pane screens through the
    /// preview states `screens` makes (one per pane).
    pub fn new(
        dash: crate::dash::Dash,
        feed: DashFeed,
        screens: impl Fn() -> crate::preview::PreviewState + 'static,
    ) -> Self {
        let src = std::sync::Arc::clone(&feed.source);
        let snap = Section::new("the hosts", move || src.snapshot(), NAV_DEADLINE);
        let quota = feed
            .quota
            .clone()
            .map(|read| Section::new("the quota", move || read(), NAV_DEADLINE));
        Self {
            dash,
            fresh: None,
            feed,
            snap,
            quota,
            screens: Screens::new(screens),
            pending: None,
            recheck: crate::card::RECHECK,
            attach: None,
            listener: Listener::process(),
        }
    }

    /// Listen to `wake` instead of this process's, for tests.
    #[must_use]
    pub fn with_wake(mut self, wake: std::sync::Arc<Wake>) -> Self {
        self.listener = Listener::new(wake);
        self
    }

    /// The attach an open answered outside the multiplexer, once [`DashDriver::run`]
    /// has said to close.
    pub const fn take_attach(&mut self) -> Option<Attach> {
        self.attach.take()
    }

    /// Give up on a fresh read after `deadline` instead of [`crate::card::RECHECK`],
    /// for tests.
    #[must_use]
    pub const fn with_recheck(mut self, deadline: Duration) -> Self {
        self.recheck = deadline;
        self
    }

    /// The dashboard.
    pub const fn dash(&self) -> &crate::dash::Dash {
        &self.dash
    }

    /// The dashboard, to draw it or give it a key.
    pub const fn dash_mut(&mut self) -> &mut crate::dash::Dash {
        &mut self.dash
    }

    /// Which reads are out: one that answers, or starts, is a change to draw.
    fn busy(&self) -> [bool; 4] {
        [
            self.snap.busy(),
            self.quota.as_ref().is_some_and(Section::busy),
            self.screens.busy(),
            self.pending.is_some(),
        ]
    }

    /// Take in what the workers answered and start the reads that are due. Never
    /// waits on a read. Returns whether anything shown may have changed: the loop
    /// draws only then, or for a spinner.
    pub fn pump(&mut self) -> bool {
        let busy = self.busy();
        let status = self.dash.status().map(str::to_owned);
        let before = self.dash.load().clone();
        let now = self.feed.source.now();
        self.dash.set_now(now);
        let mut changed = false;
        if let Some(q) = self.quota.as_mut()
            && q.poll()
        {
            changed = true;
            if let Some(v) = q.value() {
                self.dash.set_quota(*v);
            }
        }
        let quota = self
            .quota
            .as_ref()
            .and_then(Section::value)
            .copied()
            .flatten();
        if self.snap.poll() {
            changed = true;
            match self.snap.load() {
                Load::Ready(d) => {
                    self.fresh = Some(d.graph.items().cloned().collect());
                    let work = (self.feed.work)(&d.graph);
                    self.dash.set_data(d, work.as_ref(), quota, now);
                    self.screens.invalidate_all();
                    if let Some(p) = &d.problem {
                        self.dash.set_status(Some(p.clone()));
                    }
                }
                Load::Stale(_, e) | Load::Failed(e) => {
                    self.dash.set_status(Some(e.clone()));
                }
                Load::Loading { .. } => {}
            }
        }
        // The daemon said something changed: read again now (see `NavDriver::pump`).
        if self.listener.woke() {
            self.snap.soon();
        }
        let every = self.listener.every(DASH_RELOAD);
        if self.snap.due(every) {
            self.snap.start();
        }
        if let Some(q) = self.quota.as_mut()
            && q.due(every)
        {
            q.start();
        }
        self.dash.set_load(crate::dash::DashLoad {
            hosts: self.snap.status(),
            quota: self.quota.as_ref().map(Section::status),
        });
        let choices = self.dash.wants_choices();
        let wanted = choices.iter().map(|(_, p)| p.clone()).collect();
        self.screens.keep(&wanted);
        for (agent, pane) in choices {
            match self.screens.lines(&pane, true) {
                Some(Some(t)) => self
                    .dash
                    .set_choices(&agent, crate::card::parse_choices(&t)),
                // Failed or timed out: unknown, never "no menu".
                Some(None) => self.dash.set_unread(&agent),
                None => {}
            }
        }
        changed
            || busy != self.busy()
            || status.as_deref() != self.dash.status()
            || before != *self.dash.load()
    }

    /// How long the loop may wait for an event: soon while a read is out.
    pub fn wait(&self) -> Duration {
        if self.busy().contains(&true) {
            Duration::from_millis(60)
        } else {
            TICK
        }
    }

    /// Whether a choice is waiting for its fresh read before it is sent.
    pub const fn checking(&self) -> bool {
        self.pending.is_some()
    }

    /// Carry out what a key or a tap came to. `true` to close.
    pub fn run(&mut self, outcome: crate::dash::DashOutcome, mux: &mut dyn MuxActions) -> bool {
        use crate::dash::DashOutcome;
        match outcome {
            DashOutcome::Continue => {}
            DashOutcome::Quit => return true,
            DashOutcome::Open(t) => {
                let r = mux.switch(&t).map_err(|e| format!("open {}: {e}", t.name));
                if let Ok(Switched::Attach(a)) = r {
                    // Outside the multiplexer: close, then attach the terminal.
                    self.attach = Some(a);
                    return true;
                }
                self.dash.opened(&t, r.map(drop));
            }
            DashOutcome::Send(send) => {
                if self.pending.is_some() {
                    self.dash.checked(
                        &send,
                        Err("still checking the last answer: nothing sent".to_owned()),
                    );
                    return false;
                }
                let source = std::sync::Arc::clone(&self.feed.source);
                let read: crate::card::BlockedOn =
                    std::sync::Arc::new(move |a| source.blocked_on(a));
                self.dash
                    .set_status(Some(format!("checking {}…", send.what)));
                self.pending = Some(crate::card::Recheck::with_deadline(
                    &read,
                    send.guard.clone(),
                    send,
                    self.recheck,
                ));
            }
        }
        false
    }

    /// Send a choice whose fresh read has come back, if the agent still asks the
    /// same thing, or say why not, naming it. Past its deadline with no answer,
    /// nothing is sent. Never waits.
    pub fn settle(&mut self, mux: &mut dyn MuxActions) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let (send, _, verdict) = match p.poll() {
            Ok(done) => done,
            Err(p) => {
                self.pending = Some(p);
                return;
            }
        };
        let result = match verdict.refusal(&send.target.name) {
            Some(why) => Err(why),
            None => mux
                .type_keys(&send.target, &send.key.to_string())
                .map_err(|e| format!("send to {}: {e}", send.target.name)),
        };
        if result.is_ok() {
            // The choices come from a screen read after this answer.
            self.screens.invalidate(&send.target.id);
        }
        self.dash.checked(&send, result);
    }
}

/// Run the dashboard full screen until it closes. `⏎` switches the client through
/// `mux`, the nav's jump path, and a digit answers the focused entry through it.
/// With `mouse`, a click or a tap works like the keys.
pub fn run_dash(
    mut driver: DashDriver,
    look: &Look,
    mux: &mut dyn MuxActions,
    mouse: bool,
    attacher: &mut dyn Attacher,
) -> io::Result<()> {
    let restore = Restore {
        out: io::stdout(),
        mouse,
        stop: true,
        done: false,
    };
    // Digits answer an entry only where the multiplexer types a key with no Enter.
    driver.dash_mut().set_reach(crate::card::Reach {
        keys: mux.types_keys(),
        reply: false,
    });
    let mut terminal = start(mouse)?;
    // A paste arrives as one event, never as keys: a pasted digit must not answer.
    execute!(io::stdout(), EnableBracketedPaste)?;
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<((), Option<Attach>)> {
        loop {
            redraw.mark_if(driver.pump());
            // Actions go to what this snapshot shows, never a session that once had
            // a row's name.
            if let Some(items) = driver.fresh.take() {
                mux.refresh(&items);
            }
            let checking = driver.checking();
            driver.settle(mux);
            redraw.mark_if(checking != driver.checking());
            // A spinner turns while a part, or a host, loads.
            let spinning = driver.dash().spinning();
            if redraw.due(look.motion(), spinning) {
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    crate::dash_view::render_dash(driver.dash_mut(), look, area, f.buffer_mut());
                })?;
            }
            if !driver
                .listener
                .poll(Redraw::wait(driver.wait(), look.motion(), spinning))?
            {
                continue;
            }
            redraw.mark();
            let outcome = match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => driver.dash_mut().key(decode(k)),
                Event::Paste(_) => {
                    driver
                        .dash_mut()
                        .set_status(Some("paste ignored: nothing here takes text".to_owned()));
                    crate::dash::DashOutcome::Continue
                }
                Event::Mouse(m)
                    if mouse && matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) =>
                {
                    driver.dash_mut().click(m.column, m.row)
                }
                _ => crate::dash::DashOutcome::Continue,
            };
            if driver.run(outcome, mux) {
                return Ok(((), driver.take_attach()));
            }
        }
    })();
    close_then_attach(restore, result, attacher)
}

/// Run `tde cmd`'s line until it closes. The line takes keys from its first frame;
/// targets read on a worker arrive through [`crate::cmdline::Exec::pump`], a
/// spinner on the line until then (`cmd.loading`). The loop draws on a key, an
/// arrival, or a spinner's frame (`ui.motion`). `resize` sizes the line's own
/// pane, called again whenever something arrives.
pub fn run_cmd(
    cmd: &mut crate::cmdline::CmdLine,
    look: &Look,
    exec: &mut dyn crate::cmdline::Exec,
    resize: &mut dyn FnMut(usize),
) -> io::Result<()> {
    let restore = Restore {
        out: io::stdout(),
        mouse: false,
        stop: true,
        done: false,
    };
    let mut terminal = start(false)?;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let mut wanted = 0;
    let mut redraw = Redraw::new();
    let result = (|| -> io::Result<()> {
        loop {
            if exec.pump(cmd) {
                redraw.mark();
                wanted = 0;
            }
            let spinning = cmd.loading.is_some();
            if redraw.due(look.motion(), spinning) {
                let spin = spinner_now(look.icons, look.motion());
                let comp = cmd.completion_spinning(spin);
                let w = usize::from(terminal.size()?.width);
                let h = crate::cmdline_view::height(&cmd.edit, &comp, &cmd.said, look, w);
                if h != wanted {
                    wanted = h;
                    resize(h);
                }
                terminal.draw(|f| {
                    crate::view::paint_ground(look, f.area(), f.buffer_mut());
                    let area = f.area();
                    let (x, y) = crate::cmdline_view::render(
                        &cmd.edit,
                        &comp,
                        &cmd.said,
                        look,
                        area,
                        f.buffer_mut(),
                        cmd.ctx.now,
                    );
                    f.set_cursor_position(Position::new(x, y));
                })?;
            }
            let wait = Redraw::wait(FEED_TICK, look.motion(), spinning);
            if !event::poll(if spinning { wait } else { TICK })? {
                continue;
            }
            redraw.mark();
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    if !cmd.key(decode(k), exec) {
                        return Ok(());
                    }
                }
                Event::Paste(text) => cmd.paste(&text),
                // A resize redraws.
                _ => {}
            }
        }
    })();
    restore.finish()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_mux::{NoMux, RecordingMux};

    /// Every surface's frame starts from the ground ([`crate::view::paint_ground`]):
    /// a draw that skips it leaves body text in the terminal's default foreground,
    /// which tmux's inactive `window-style` greys.
    #[test]
    fn every_draw_paints_the_ground_first() {
        let src = include_str!("run.rs");
        let code = &src[..src.find("#[cfg(test)]\nmod tests").expect("tests")];
        let draws: Vec<usize> = code
            .match_indices("terminal.draw(|f| {")
            .map(|(i, _)| i)
            .collect();
        assert!(!draws.is_empty());
        for at in draws {
            let next = code[at..].lines().nth(1).unwrap_or_default();
            assert!(
                next.trim() == "crate::view::paint_ground(look, f.area(), f.buffer_mut());",
                "a draw at byte {at} does not paint the ground first: {next:?}"
            );
        }
    }

    /// Logos read on a worker wait for the first frame and never block it: before
    /// the frame nothing happens, a plan still being read is waited for with
    /// FEED_TICK polls, and a plan with no logos probes nothing.
    #[test]
    fn logos_come_after_the_first_frame_and_never_block_it() {
        let (tx, rx) = std::sync::mpsc::channel::<std::sync::mpsc::Sender<()>>();
        let base = Look::new(tde_core::Theme::default(), tde_core::IconSet::Unicode)
            .with_logos_later(move || {
                // Held until the test lets it go: a wedged read.
                let (go, wait) = std::sync::mpsc::channel();
                let _ = tx.send(go);
                let _ = wait.recv();
                Plan::default()
            });
        // A surface that closes before the plan is read takes nothing with it.
        drop(Logos::new(&base));
        let mut logos = Logos::new(&base);
        assert!(logos.waiting());
        assert!(
            logos.ready(&base).is_none(),
            "nothing before the first frame"
        );
        logos.drawn = true;
        assert!(
            logos.ready(&base).is_none(),
            "still being read: labels stay"
        );
        assert_eq!(logos.cap(Duration::from_secs(5)), FEED_TICK);
        let go = rx.recv().expect("the worker runs");
        go.send(()).expect("let it finish");
        let t = Instant::now();
        let active = loop {
            if let Some(a) = logos.ready(&base) {
                break a;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "never arrived");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(active.look.is_none(), "no logos: the labels stay");
        assert!(!logos.waiting());
        assert_eq!(logos.cap(Duration::from_secs(5)), Duration::from_secs(5));
        // A later surface on the same look gets the plan too, once its first frame
        // is up.
        let mut later = Logos::new(&base);
        assert!(later.waiting());
        later.drawn = true;
        assert!(later.update(&base), "the plan was there already");
        assert!(!later.waiting());
    }

    #[test]
    fn a_drafter_that_panics_is_a_draft_that_failed() {
        struct Boom;
        impl crate::Drafter for Boom {
            fn preview(&self, _: &crate::configure::Answers) -> crate::configure::Preview {
                panic!("no config here");
            }
        }
        let answers = crate::configure::Answers::default();
        let why = draft(&Boom, &answers).expect_err("it panicked");
        assert_eq!(why, "the drafter panicked: no config here");
    }

    #[test]
    fn keys_typed_during_the_probe_are_read_first_and_marked_replayed() {
        let mut active = Active::default();
        let k = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        active.typed = crate::graphics::term::typed_events(b"ab").into();
        let mut asked = 0;
        for want in ['a', 'b'] {
            let got = active
                .next(|| {
                    asked += 1;
                    Ok(false)
                })
                .expect("next");
            assert_eq!(got, Some((k(want), true)));
        }
        assert_eq!(asked, 0, "no read while keys wait to be replayed");
        let got = active
            .next(|| {
                asked += 1;
                Ok(false)
            })
            .expect("next");
        assert_eq!(got, None);
        assert_eq!(asked, 1, "then the loop waits as before");
        let mut logos = Logos::new(&Look::new(
            tde_core::Theme::default(),
            tde_core::IconSet::Unicode,
        ));
        logos.active.typed.push_back(k('c'));
        assert_eq!(
            logos.cap(Duration::from_secs(5)),
            Duration::ZERO,
            "a key to replay: no wait"
        );
    }

    #[test]
    fn woken_reloads_are_spaced_and_none_is_lost() {
        let gap = Duration::from_millis(500);
        let mut w = WokenReloads::new(gap);
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        assert!(!w.due(false, at(0)), "nothing asked");
        assert!(w.due(true, at(1)), "the first change reloads at once");
        // A burst of changes inside the gap: no reload yet.
        for ms in [10, 50, 200, 499] {
            assert!(!w.due(true, at(ms)), "{ms} ms: too soon");
        }
        // The gap over, with no new wake: the kept change is read, once.
        assert!(w.due(false, at(501)), "the change kept in the gap");
        assert!(!w.due(false, at(502)), "and only once");
        assert!(!w.due(false, at(5_000)), "nothing pending, nothing read");
        // A change long after the last reload is read at once.
        assert!(w.due(true, at(6_000)));
    }

    /// Take in a choice's fresh read, as the loop does on each pass.
    fn settled(d: &mut NavDriver, mux: &mut RecordingMux) {
        let t = Instant::now();
        while d.checking() {
            d.settle(mux);
            assert!(t.elapsed() < Duration::from_secs(5), "never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A stub editor under the workspace's `target/` that records the directory it
    /// ran in, then each argument on a line of its own: never a real `$EDITOR`.
    #[cfg(unix)]
    fn stub_editor(test: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/test-editor"
        ))
        .join(format!("{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("row")).expect("a row's directory");
        let out = dir.join("argv");
        let stub = dir.join("editor.sh");
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\npwd > '{}'\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\n",
                out.display(),
                out.display()
            ),
        )
        .expect("the stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("exec");
        (stub, dir)
    }

    #[test]
    fn the_editor_is_visual_then_editor_then_vi_and_empty_is_unset() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(pick_editor(s("hx"), s("nano")), "hx");
        assert_eq!(pick_editor(None, s("nano -w")), "nano -w");
        assert_eq!(pick_editor(s(""), s("nano")), "nano");
        assert_eq!(pick_editor(s("  "), s("")), "vi");
        assert_eq!(pick_editor(None, None), "vi");
    }

    #[cfg(unix)]
    #[test]
    fn the_editor_gets_the_file_as_one_argument_never_through_a_shell() {
        let (stub, dir) = stub_editor("argv");
        let row = dir.join("row");
        let row_s = row.to_str().expect("utf-8");
        // A name a shell would split and run; and one that does not exist yet.
        let file = row.join("new notes; touch pwned $(id).md");
        let editor = format!("{} --wait", stub.display());
        let status = editor_command(&editor, row_s, Some(&file))
            .status()
            .expect("the stub runs");
        assert!(status.success());
        let got = std::fs::read_to_string(dir.join("argv")).expect("recorded");
        let lines: Vec<&str> = got.lines().collect();
        let canon = std::fs::canonicalize(&row).expect("the row");
        assert_eq!(
            lines[0],
            canon.to_str().expect("utf-8"),
            "runs in the row's directory"
        );
        assert_eq!(lines[1..], ["--wait", file.to_str().expect("utf-8")]);
        assert!(
            !file.exists(),
            "the editor creates a new file, tde does not"
        );
        assert!(!row.join("pwned").exists(), "nothing went through a shell");
        // With no file, on the directory, as `tde:edit` always did.
        std::fs::remove_file(dir.join("argv")).expect("reset");
        editor_command(&editor, row_s, None)
            .status()
            .expect("the stub runs");
        let got = std::fs::read_to_string(dir.join("argv")).expect("recorded");
        assert_eq!(got.lines().skip(1).collect::<Vec<_>>(), ["--wait", "."]);
    }

    #[test]
    fn the_restore_guard_turns_bracketed_paste_off_when_dropped() {
        let mut out: Vec<u8> = Vec::new();
        {
            let _guard = Restore {
                out: &mut out,
                mouse: false,
                stop: false,
                done: false,
            };
            // A panic or an early `?` unwinds through here.
        }
        assert_eq!(String::from_utf8_lossy(&out), "\u{1b}[?2004l\u{1b}[?25h");
        // A panic unwinds through it too.
        let mut out: Vec<u8> = Vec::new();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = Restore {
                out: &mut out,
                mouse: false,
                stop: false,
                done: false,
            };
            panic!("a bug in a surface");
        }));
        assert!(caught.is_err());
        assert_eq!(String::from_utf8_lossy(&out), "\u{1b}[?2004l\u{1b}[?25h");
        // And a normal finish writes it once.
        let mut out: Vec<u8> = Vec::new();
        Restore {
            out: &mut out,
            mouse: false,
            stop: false,
            done: false,
        }
        .finish()
        .expect("finish");
        assert_eq!(String::from_utf8_lossy(&out), "\u{1b}[?2004l\u{1b}[?25h");
    }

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

    /// The portal's `:send` goes through the send guard: a blocked target that has
    /// moved on is skipped, the rest are sent to, and the result names the skip.
    #[test]
    fn a_portal_send_skips_a_target_that_moved_on() {
        let guard = |agent: &str| crate::card::Guard {
            agent: tde_core::ItemId::new(agent),
            message: Some("approval: Bash".to_owned()),
            since: Some(100),
        };
        let req = Request::Send {
            targets: vec![t("a"), t("b"), t("c")],
            text: "yes".to_owned(),
            guards: vec![
                Some(crate::card::Expect::Blocked(guard("agent:a"))),
                Some(crate::card::Expect::Blocked(guard("agent:b"))),
                None,
            ],
        };
        let read: crate::card::BlockedOn = std::sync::Arc::new(|a: &tde_core::ItemId| {
            Ok((a.as_str() == "agent:a").then(|| crate::card::Blocked {
                message: Some("approval: Bash".to_owned()),
                since: Some(100),
            }))
        });
        let mut mux = RecordingMux::sample();
        let opts = Options {
            mouse: false,
            fake: true,
        };
        let d = carry_out(&req, &mut mux, opts, Some(&read));
        assert_eq!(mux.calls, ["send a yes", "send c yes"]);
        assert_eq!(
            d.result,
            Err("sent to a, c · skipped b: it is no longer blocked".to_owned())
        );
        // With no fresh read, nothing guarded goes out.
        let mut mux = RecordingMux::sample();
        let d = carry_out(&req, &mut mux, opts, None);
        assert_eq!(mux.calls, ["send c yes"]);
        assert!(d.result.is_err());
    }

    #[test]
    fn requests_go_through_the_mux_trait() {
        let mut mux = RecordingMux::sample();
        let opts = Options {
            mouse: false,
            fake: true,
        };
        let d = carry_out(&Request::Switch(t("api")), &mut mux, opts, None);
        assert!(d.close);
        let d = carry_out(&Request::Kill(vec![t("a"), t("b")]), &mut mux, opts, None);
        assert_eq!(d.result, Ok("killed 2 sessions".to_owned()));
        assert!(!d.close);
        carry_out(
            &Request::Rename {
                target: t("a"),
                name: "c".to_owned(),
            },
            &mut mux,
            opts,
            None,
        );
        carry_out(
            &Request::Send {
                targets: vec![t("a")],
                text: "go on".to_owned(),
                guards: Vec::new(),
            },
            &mut mux,
            opts,
            None,
        );
        let d = carry_out(
            &Request::Edit {
                target: t("a"),
                file: None,
            },
            &mut mux,
            opts,
            None,
        );
        assert!(
            d.result.is_ok_and(|m| m.contains("/path/to/project")),
            "fake never starts an editor"
        );
        let d = carry_out(
            &Request::Edit {
                target: t("a"),
                file: Some("/path/to/project/src/main.rs".into()),
            },
            &mut mux,
            opts,
            None,
        );
        assert!(
            d.result
                .is_ok_and(|m| m.contains("would open /path/to/project/src/main.rs")),
            "fake names the file, and starts no editor"
        );
        let d = carry_out(&Request::Accept(vec![t("a")]), &mut mux, opts, None);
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
        let d = carry_out(&Request::OpenProject(project), &mut mux, opts, None);
        assert!(d.close && d.result.is_ok());
        assert_eq!(mux.calls, vec!["switch api"]);
    }

    fn tmux_attach() -> Attach {
        Attach::new(["tmux", "-L", "tde-test", "attach-session", "-t", "={}"])
    }

    fn row(name: &str) -> Target {
        Target {
            id: ItemId::new(format!("session:host-a:tmux/{name}")),
            name: name.to_owned(),
            path: Some("/path/to/api".to_owned()),
        }
    }

    #[test]
    fn a_switch_outside_the_multiplexer_closes_with_its_attach() {
        let mut mux = RecordingMux::sample().outside(tmux_attach());
        let opts = Options::default();
        let attach = |name: &str| {
            Some(Attach::new([
                "tmux",
                "-L",
                "tde-test",
                "attach-session",
                "-t",
                &format!("={name}"),
            ]))
        };
        for req in [
            Request::Switch(row("api")),
            Request::OpenProject(row("api")),
        ] {
            let d = carry_out(&req, &mut mux, opts, None);
            assert!(d.close && d.result.is_ok(), "{:?}", d.result);
            assert_eq!(d.attach, attach("api"));
        }
        let new = Request::New {
            target: row("api"),
            name: "web".to_owned(),
        };
        let d = carry_out(&new, &mut mux, opts, None);
        assert!(d.close);
        assert_eq!(d.attach, attach("web"));
        // Inside a client nothing is left to do once it has switched.
        let d = carry_out(
            &Request::Switch(row("api")),
            &mut RecordingMux::sample(),
            opts,
            None,
        );
        assert!(d.close && d.attach.is_none());
    }

    /// Shared output, so the attacher can see what was written before it ran.
    #[derive(Clone, Default)]
    struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl io::Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Records each attach with what the terminal had been sent by then.
    struct Seen(Shared, Vec<(Vec<String>, String)>);

    impl Attacher for Seen {
        fn attach(&mut self, a: &Attach) -> io::Error {
            let written = String::from_utf8_lossy(&self.0.0.borrow()).into_owned();
            self.1.push((a.argv.clone(), written));
            io::Error::other("recorded, not run")
        }
    }

    #[test]
    fn the_terminal_is_given_back_before_the_attach_runs() {
        let out = Shared::default();
        let restore = |out: &Shared| Restore {
            out: out.clone(),
            mouse: false,
            stop: false,
            done: false,
        };
        let mut seen = Seen(out.clone(), Vec::new());
        let a = Attach::new(["tmux", "attach-session", "-t", "=api"]);
        let r = close_then_attach(restore(&out), Ok(((), Some(a))), &mut seen);
        assert!(r.is_err(), "returns only when the attach did not take over");
        assert_eq!(
            seen.1,
            [(
                vec![
                    "tmux".to_owned(),
                    "attach-session".to_owned(),
                    "-t".to_owned(),
                    "=api".to_owned()
                ],
                // Bracketed paste was turned off and the cursor shown before
                // the attach ran.
                "\u{1b}[?2004l\u{1b}[?25h".to_owned()
            )]
        );
        // With no attach, the surface just closes.
        let out = Shared::default();
        let mut seen = Seen(out.clone(), Vec::new());
        close_then_attach(restore(&out), Ok((7, None)), &mut seen).expect("closed");
        assert!(seen.1.is_empty());
        // A surface that failed never attaches.
        let out = Shared::default();
        let mut seen = Seen(out.clone(), Vec::new());
        let failed: io::Result<((), Option<Attach>)> = Err(io::Error::other("a bug"));
        assert!(close_then_attach(restore(&out), failed, &mut seen).is_err());
        assert!(seen.1.is_empty());
    }

    /// A close goes to the multiplexer one by one: a session killed, a pane closed;
    /// one that fails does not stop the rest, and the status says which.
    #[test]
    fn a_nav_close_kills_sessions_and_closes_panes() {
        use crate::nav::{Closing, Nav, NavRequest};
        struct Empty;
        impl crate::nav::NavSource for Empty {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
        }
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::new(Empty),
            crate::preview::PreviewState::default,
            false,
        );
        let close = NavRequest::Close(vec![
            Closing {
                target: row("old"),
                session: true,
                ours: false,
            },
            Closing {
                target: row("%4"),
                session: false,
                ours: false,
            },
        ]);
        let mut mux = RecordingMux::sample();
        d.run(&close, &mut mux);
        assert_eq!(mux.calls, ["kill old", "close-pane %4"]);
        assert_eq!(d.nav.status(), Some("closed session old, %4"));
        // A multiplexer that cannot close a pane: the session still goes.
        let mut none = crate::fake_mux::NoMux;
        d.run(&close, &mut none);
        assert!(
            d.nav
                .status()
                .is_some_and(|s| s.starts_with("closed 0 of 2")),
            "{:?}",
            d.nav.status()
        );
    }

    #[test]
    fn a_nav_jump_outside_the_multiplexer_hands_back_its_attach() {
        use crate::nav::{Nav, NavRequest};
        struct Empty;
        impl crate::nav::NavSource for Empty {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
        }
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::new(Empty),
            crate::preview::PreviewState::default,
            false,
        );
        let mut mux = RecordingMux::sample().outside(tmux_attach());
        d.run(&NavRequest::Jump(row("api")), &mut mux);
        assert_eq!(mux.calls, ["switch api"]);
        let a = d.take_attach().expect("an attach");
        assert_eq!(a.argv.last().map(String::as_str), Some("=api"));
        assert_eq!(d.take_attach(), None, "taken once");
        // Inside a client a jump leaves nothing to attach.
        d.run(&NavRequest::Jump(row("api")), &mut RecordingMux::sample());
        assert_eq!(d.take_attach(), None);
    }

    /// A source whose reads hang until the test lets them go: a wedged host.
    struct Hung {
        gate: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        reads: std::sync::atomic::AtomicU32,
    }

    impl crate::nav::NavSource for Hung {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self.gate.lock().map(|g| g.recv());
            Err("gone".into())
        }
        fn focus(&self) -> Result<Option<ItemId>, String> {
            let _ = self.gate.lock().map(|g| g.recv());
            Ok(None)
        }
        fn now(&self) -> i64 {
            0
        }
    }

    #[test]
    fn a_stalled_source_never_holds_up_a_key() {
        use crate::nav::{Nav, NavOutcome};
        let (tx, rx) = std::sync::mpsc::channel();
        let source = std::sync::Arc::new(Hung {
            gate: std::sync::Mutex::new(rx),
            reads: std::sync::atomic::AtomicU32::new(0),
        });
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::with_deadline(
            nav,
            source.clone(),
            crate::preview::PreviewState::default,
            false,
            Duration::from_millis(30),
        );
        let t = Instant::now();
        d.pump();
        // Keys are answered while the snapshot hangs.
        assert_eq!(d.nav_mut().key(Key::Char('z')), NavOutcome::Continue);
        assert!(d.nav().dense());
        assert_eq!(d.nav_mut().key(Key::Char('/')), NavOutcome::Continue);
        d.nav_mut().key(Key::Char('a'));
        assert_eq!(d.nav().filter(), "a");
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "{:?}",
            t.elapsed()
        );
        std::thread::sleep(Duration::from_millis(50));
        d.pump();
        d.pump();
        assert!(
            d.nav()
                .status()
                .is_some_and(|s| s.contains("still reading")),
            "{:?}",
            d.nav().status()
        );
        assert!(d.nav().loading());
        assert_eq!(
            source.reads.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one hung read, never a second"
        );
        // The frame still draws, mode line and all.
        let area = ratatui::layout::Rect::new(0, 0, 34, 10);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        crate::nav_view::render_nav(
            d.nav_mut(),
            &Look::new(tde_core::Theme::default(), tde_core::IconSet::Unicode),
            area,
            &mut buf,
        );
        let text: String = (0..10)
            .flat_map(|y| (0..34).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_owned())
            .collect();
        assert!(text.contains("INS"), "{text}");
        drop(tx);
    }

    #[test]
    fn a_jump_and_a_reply_go_through_the_mux() {
        use crate::nav::{Nav, NavRequest};
        struct Empty;
        impl crate::nav::NavSource for Empty {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
        }
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::new(Empty),
            crate::preview::PreviewState::default,
            true,
        );
        let mut mux = RecordingMux::sample();
        let pane = Target {
            id: ItemId::new("pane:host-a:%1"),
            name: "claude in api".into(),
            path: None,
        };
        d.run(&NavRequest::Jump(pane.clone()), &mut mux);
        assert_eq!(
            d.nav().focus(),
            Some(&pane.id),
            "--fake moves its made-up focus"
        );
        assert_eq!(d.nav().status(), Some("jumped to claude in api"));
        d.run(
            &NavRequest::Send {
                target: pane,
                text: "go on".into(),
                what: "claude in api".into(),
                enter: true,
                guard: None,
            },
            &mut mux,
        );
        assert_eq!(d.nav().status(), Some("sent to claude in api"));
        assert_eq!(
            mux.calls,
            ["switch claude in api", "send claude in api go on"]
        );
    }

    /// A rename goes where the name lives: a session or pane through the
    /// multiplexer, an agent's as `/rename` typed into its pane, and only when a
    /// fresh read, made right then, finds it idle at its prompt. Busy, asking,
    /// gone or unread: not one key is typed.
    #[test]
    fn a_rename_types_into_an_agent_only_when_a_fresh_read_finds_it_idle() {
        use crate::nav::{Nav, NavRequest, Renaming};
        use tde_core::State;
        struct Now(std::sync::Mutex<Result<Option<State>, String>>);
        impl crate::nav::NavSource for Now {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
            fn state_of(&self, _: &ItemId) -> Result<Option<State>, String> {
                self.0.lock().expect("lock").clone()
            }
        }
        let source = std::sync::Arc::new(Now(std::sync::Mutex::new(Ok(Some(State::Working)))));
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::clone(&source) as std::sync::Arc<dyn crate::nav::NavSource>,
            crate::preview::PreviewState::default,
            true,
        );
        let mut mux = RecordingMux::sample();
        let pane = Target {
            id: ItemId::new("pane:host-a:%1"),
            name: "claude in api".into(),
            path: None,
        };
        let agent = Renaming::Agent {
            agent: ItemId::new("agent:host-a:%1"),
            program: "claude".into(),
            session: "api".into(),
        };
        let rename = |of: &Renaming, name: &str| NavRequest::Rename {
            target: pane.clone(),
            of: of.clone(),
            name: name.into(),
        };
        for (now, said) in [
            (Ok(Some(State::Working)), "is busy: try later"),
            (Ok(Some(State::Silent)), "is busy: try later"),
            (Ok(Some(State::Blocked)), "is asking something"),
            (Ok(None), "is gone"),
            (Err("no status log".to_owned()), "no status log"),
        ] {
            *source.0.lock().expect("lock") = now;
            d.run(&rename(&agent, "routing"), &mut mux);
            let status = d.nav().status().unwrap_or_default().to_owned();
            assert!(status.starts_with("nothing renamed"), "{status}");
            assert!(status.contains(said), "{status}");
        }
        assert!(mux.calls.is_empty(), "nothing typed: {:?}", mux.calls);
        for idle in [State::Idle, State::Done] {
            *source.0.lock().expect("lock") = Ok(Some(idle));
            d.run(&rename(&agent, "routing ADR"), &mut mux);
            assert_eq!(
                d.nav().status(),
                Some("sent /rename routing ADR to claude in api")
            );
        }
        // A session or pane is renamed by the multiplexer, with no read of an agent.
        *source.0.lock().expect("lock") = Err("never read".into());
        let pane_name = Renaming::Pane {
            lives: crate::nav::PaneName::Window(1),
        };
        d.run(&rename(&pane_name, "logs"), &mut mux);
        assert_eq!(d.nav().status(), Some("renamed claude in api to logs"));
        assert_eq!(
            mux.calls,
            [
                "send claude in api /rename routing ADR",
                "send claude in api /rename routing ADR",
                "rename claude in api logs",
            ]
        );
    }

    /// The line typed into an agent is `/rename <name>` and Enter, nothing more: a
    /// name holding a control character (a newline, a CR, an escape sequence), a
    /// trailing `\\` or an `@` is refused before the agent is read or typed into,
    /// even when it is idle.
    #[test]
    fn a_name_that_would_type_more_than_a_line_is_never_sent_to_an_agent() {
        use crate::nav::{Nav, NavRequest, Renaming};
        struct Idle;
        impl crate::nav::NavSource for Idle {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
            fn state_of(&self, _: &ItemId) -> Result<Option<tde_core::State>, String> {
                Ok(Some(tde_core::State::Idle))
            }
        }
        let nav = Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::new(Idle),
            crate::preview::PreviewState::default,
            true,
        );
        let mut mux = RecordingMux::sample();
        for name in [
            "a\nb",
            "a\rb",
            "\u{1b}[A",
            "tab\there",
            "ends in \\",
            "see @src/main.rs",
        ] {
            d.run(
                &NavRequest::Rename {
                    target: Target {
                        id: ItemId::new("pane:host-a:%1"),
                        name: "claude in api".into(),
                        path: None,
                    },
                    of: Renaming::Agent {
                        agent: ItemId::new("agent:host-a:%1"),
                        program: "claude".into(),
                        session: "api".into(),
                    },
                    name: name.into(),
                },
                &mut mux,
            );
            let status = d.nav().status().unwrap_or_default();
            assert!(status.starts_with("nothing renamed"), "{name:?}: {status}");
        }
        assert!(mux.calls.is_empty(), "nothing typed: {:?}", mux.calls);
    }

    #[test]
    fn a_portal_answer_types_a_choice_with_no_enter_and_a_reply_with_one() {
        let mut mux = RecordingMux::sample();
        let pane = Target {
            id: ItemId::new("pane:host-a:%1"),
            name: "claude in api".into(),
            path: None,
        };
        let answer = |text: &str, enter: bool| Request::Answer {
            agent: ItemId::new("agent:host-a:%1"),
            target: pane.clone(),
            text: text.into(),
            enter,
            what: "claude in api".into(),
        };
        let opts = Options {
            mouse: false,
            fake: true,
        };
        let done = carry_out(&answer("2", false), &mut mux, opts, None);
        assert_eq!(done.result, Ok("sent to claude in api".to_owned()));
        assert!(!done.close, "the portal stays open");
        carry_out(&answer("keep dist", true), &mut mux, opts, None);
        assert_eq!(
            mux.calls,
            ["type claude in api 2", "send claude in api keep dist"]
        );
        // No multiplexer: nothing typed, and it says so.
        let done = carry_out(&answer("1", false), &mut NoMux, opts, None);
        assert!(done.result.is_err());
    }

    #[test]
    fn a_panic_with_the_restore_guard_alive_turns_bracketed_paste_off() {
        // `run` and `run_nav` hold a `Restore` for the whole loop: a panic anywhere in
        // it unwinds through the guard's drop.
        let out = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Shared {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.0.lock().expect("lock").extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let sink = Shared(std::sync::Arc::clone(&out));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _restore = Restore {
                out: sink,
                mouse: false,
                stop: false,
                done: false,
            };
            panic!("a key handler panicked");
        }));
        assert!(r.is_err());
        assert_eq!(*out.lock().expect("lock"), b"\x1b[?2004l\x1b[?25h");
    }

    /// A source whose agent is blocked on `now`, or not blocked at all.
    struct Fresh(Option<crate::card::Blocked>);

    impl crate::nav::NavSource for Fresh {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            Ok(crate::nav::NavData::default())
        }
        fn blocked_on(&self, _: &ItemId) -> crate::card::Read {
            Ok(self.0.clone())
        }
        fn now(&self) -> i64 {
            0
        }
    }

    #[test]
    fn a_choice_is_checked_again_right_before_it_is_sent_and_has_no_enter() {
        use crate::nav::{Guard, Nav, NavRequest};
        let req = NavRequest::Send {
            target: Target {
                id: ItemId::new("pane:host-a:%1"),
                name: "claude in api".into(),
                path: None,
            },
            text: "1".into(),
            what: "claude in api: yes".into(),
            enter: false,
            guard: Some(Guard {
                agent: ItemId::new("agent:host-a:%1"),
                message: Some("approval: Bash: ls".into()),
                since: Some(100),
            }),
        };
        let blocked = |m: &str, since: i64| crate::card::Blocked {
            message: Some(m.into()),
            since: Some(since),
        };
        let driver = |now: Option<crate::card::Blocked>| {
            NavDriver::new(
                Nav::new(tde_core::Lenses::default(), "host-project", 0),
                std::sync::Arc::new(Fresh(now)),
                crate::preview::PreviewState::default,
                false,
            )
        };
        // Still blocked on the same thing: typed, with no Enter.
        let mut d = driver(Some(blocked("approval: Bash: ls", 100)));
        let mut mux = RecordingMux::sample();
        d.run(&req, &mut mux);
        // The read runs on a worker: nothing is typed until it answers.
        assert!(mux.calls.is_empty() && d.checking());
        assert!(d.nav().status().is_some_and(|s| s.starts_with("checking")));
        settled(&mut d, &mut mux);
        assert_eq!(mux.calls, ["type claude in api 1"]);
        // Answered meanwhile, blocked on something else, or answered in the pane
        // and asking the same again: nothing goes out.
        for now in [
            None,
            Some(blocked("approval: Bash: rm -rf /tmp/x", 100)),
            Some(blocked("approval: Bash: ls", 160)),
        ] {
            let mut d = driver(now);
            let mut mux = RecordingMux::sample();
            d.run(&req, &mut mux);
            settled(&mut d, &mut mux);
            assert!(mux.calls.is_empty(), "{:?}", mux.calls);
            assert!(d.nav().status().is_some_and(|s| s.contains("nothing sent")));
        }
        // A source that cannot say: nothing either.
        struct Mute;
        impl crate::nav::NavSource for Mute {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
        }
        let mut d = NavDriver::new(
            Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Mute),
            crate::preview::PreviewState::default,
            false,
        );
        let mut mux = RecordingMux::sample();
        d.run(&req, &mut mux);
        settled(&mut d, &mut mux);
        assert!(mux.calls.is_empty());
    }

    /// A dashboard driver over the sample, its approver's choices read, the column
    /// focused, reading the agent again through `fresh`.
    fn dash_driver(fresh: Option<crate::card::Blocked>) -> DashDriver {
        use tde_adapters::Adapter as _;
        let items = tde_adapters::Fake::sample().snapshot().expect("snapshot");
        let data = crate::nav::NavData {
            graph: tde_core::Graph::build(items).expect("graph"),
            ..crate::nav::NavData::default()
        };
        let feed = DashFeed {
            source: std::sync::Arc::new(Fresh(fresh)),
            work: Box::new(|_: &tde_core::Graph| {
                Box::new(tde_core::NoWork) as Box<dyn tde_core::WorkItemSource>
            }),
            quota: None,
        };
        let mut dash = crate::dash::Dash::new(tde_core::Lenses::default(), "work-item", 0);
        dash.set_data(&data, &tde_core::NoWork, None, 0);
        let agent = ItemId::new("agent:host-b:1");
        dash.set_choices(
            &agent,
            crate::card::parse_choices(&["1. Yes".to_owned(), "2. No".to_owned()]),
        );
        dash.key(crate::keys::Key::Tab);
        DashDriver::new(dash, feed, crate::preview::PreviewState::default)
    }

    #[test]
    fn a_dashboard_open_outside_the_multiplexer_closes_with_its_attach() {
        let mut d = dash_driver(None);
        let mut mux = RecordingMux::sample().outside(tmux_attach());
        let close = d.run(crate::dash::DashOutcome::Open(row("api")), &mut mux);
        assert!(close, "the dashboard closes to attach");
        let a = d.take_attach().expect("an attach");
        assert_eq!(a.argv.last().map(String::as_str), Some("=api"));
        // Inside a client it stays open.
        let mut d = dash_driver(None);
        let close = d.run(
            crate::dash::DashOutcome::Open(row("api")),
            &mut RecordingMux::sample(),
        );
        assert!(!close);
        assert_eq!(d.take_attach(), None);
    }

    /// Take in a dashboard choice's fresh read.
    fn dash_settled(d: &mut DashDriver, mux: &mut RecordingMux) {
        let t = Instant::now();
        while d.checking() {
            d.settle(mux);
            assert!(t.elapsed() < Duration::from_secs(5), "never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_dashboard_answer_goes_out_only_while_the_agent_still_asks_it() {
        let asked = crate::card::Blocked {
            message: Some("approval: Bash: rm -rf dist/".into()),
            since: Some(tde_adapters::fake::FAKE_NOW - 120),
        };
        let d = dash_driver(Some(asked.clone()));
        let since = d.dash().picked_entry().and_then(|e| e.changed_at);
        let asked = crate::card::Blocked { since, ..asked };
        let mut d = dash_driver(Some(asked));
        let mut mux = RecordingMux::sample();
        let out = d.dash_mut().key(crate::keys::Key::Char('1'));
        assert!(matches!(out, crate::dash::DashOutcome::Send(_)), "{out:?}");
        d.run(out, &mut mux);
        // Nothing is typed until the fresh read answers.
        assert!(mux.calls.is_empty() && d.checking());
        dash_settled(&mut d, &mut mux);
        assert_eq!(mux.calls, ["type claude in api-refactor 1"]);
        assert_eq!(d.dash().status(), Some("sent claude in api-refactor: yes"));
        // It stopped being blocked before the send: skipped, named, never sent to.
        let mut d = dash_driver(None);
        let mut mux = RecordingMux::sample();
        let out = d.dash_mut().key(crate::keys::Key::Char('1'));
        d.run(out, &mut mux);
        dash_settled(&mut d, &mut mux);
        assert!(mux.calls.is_empty(), "{:?}", mux.calls);
        assert_eq!(
            d.dash().status(),
            Some("nothing sent · claude in api-refactor is no longer blocked")
        );
        // Asking something else now: the same.
        let mut d = dash_driver(Some(crate::card::Blocked {
            message: Some("approval: Bash: ls".into()),
            since: Some(1),
        }));
        let mut mux = RecordingMux::sample();
        let out = d.dash_mut().key(crate::keys::Key::Char('1'));
        d.run(out, &mut mux);
        dash_settled(&mut d, &mut mux);
        assert!(mux.calls.is_empty());
        assert!(
            d.dash()
                .status()
                .is_some_and(|s| s.contains("claude in api-refactor is asking something else")),
            "{:?}",
            d.dash().status()
        );
    }

    /// A source whose fresh read never answers.
    struct Hangs(std::sync::Mutex<std::sync::mpsc::Receiver<()>>);

    impl crate::nav::NavSource for Hangs {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            Ok(crate::nav::NavData::default())
        }
        fn blocked_on(&self, _: &ItemId) -> crate::card::Read {
            let _ = self.0.lock().map(|r| r.recv());
            Ok(None)
        }
        fn now(&self) -> i64 {
            0
        }
    }

    #[test]
    fn a_choice_waiting_on_its_read_never_holds_up_a_key() {
        use crate::nav::{Guard, Nav, NavOutcome, NavRequest};
        let (tx, rx) = std::sync::mpsc::channel();
        let mut d = NavDriver::new(
            Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Hangs(std::sync::Mutex::new(rx))),
            crate::preview::PreviewState::default,
            false,
        );
        let req = NavRequest::Send {
            target: Target {
                id: ItemId::new("pane:host-a:%1"),
                name: "claude in api".into(),
                path: None,
            },
            text: "1".into(),
            what: "claude in api: yes".into(),
            enter: false,
            guard: Some(Guard {
                agent: ItemId::new("agent:host-a:%1"),
                message: None,
                since: None,
            }),
        };
        let mut mux = RecordingMux::sample();
        let t = Instant::now();
        d.run(&req, &mut mux);
        d.settle(&mut mux);
        assert_eq!(d.nav_mut().key(Key::Char('z')), NavOutcome::Continue);
        assert!(d.nav().dense());
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "{:?}",
            t.elapsed()
        );
        // A second answer while one is checked is refused, not queued.
        d.run(&req, &mut mux);
        assert!(
            d.nav()
                .status()
                .is_some_and(|s| s.contains("still checking"))
        );
        assert!(mux.calls.is_empty());
        drop(tx);
    }

    /// The nav sample, as `tde nav --fake` reads it.
    struct Sample;

    impl crate::nav::NavSource for Sample {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            use tde_adapters::Adapter as _;
            let items = tde_adapters::Fake::nav()
                .snapshot()
                .map_err(|e| e.to_string())?;
            Ok(crate::nav::NavData {
                graph: tde_core::Graph::build(items).map_err(|e| e.to_string())?,
                ..crate::nav::NavData::default()
            })
        }
        fn now(&self) -> i64 {
            tde_adapters::fake::FAKE_NOW
        }
    }

    /// Sample screens that record every capture.
    #[derive(Debug, Clone, Default)]
    struct Counted(std::sync::Arc<std::sync::Mutex<Vec<ItemId>>>);

    impl crate::preview::Previews for Counted {
        fn project(&self, _: &str) -> tde_core::ProjectPreview {
            tde_core::ProjectPreview::default()
        }
        fn screen(&self, target: &ItemId) -> Result<String, String> {
            self.0.lock().expect("lock").push(target.clone());
            crate::preview::SamplePreviews.screen(target)
        }
        fn command(&self, _: &[String]) -> Result<String, String> {
            Err("none".to_owned())
        }
    }

    /// A float host that records what the nav tells it.
    #[derive(Debug, Clone, Default)]
    struct Host(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    impl Host {
        fn calls(&self) -> Vec<String> {
            self.0.lock().expect("lock").clone()
        }
    }

    impl crate::peek::PeekHost for Host {
        fn open(&mut self) -> Result<(), String> {
            self.0.lock().expect("lock").push("open".to_owned());
            Ok(())
        }
        fn show(&mut self, spot: Option<&crate::peek::Spot>) -> Result<(), String> {
            self.0
                .lock()
                .expect("lock")
                .push(spot.map_or_else(|| "gone".to_owned(), |s| format!("show {}", s.pane)));
            Ok(())
        }
        fn close(&mut self) {
            self.0.lock().expect("lock").push("close".to_owned());
        }
    }

    /// A driver on the nav sample, its screens counted and its clock the test's,
    /// once its first snapshot is in. `advance` moves the clock.
    fn peek_driver(peek: crate::peek::PeekMode) -> (NavDriver, Counted, impl Fn(Duration)) {
        use crate::nav::Nav;
        let seen = Counted::default();
        let made = seen.clone();
        let at = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
        let clock = std::sync::Arc::clone(&at);
        let mut d = NavDriver::new(
            Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Sample),
            move || crate::preview::PreviewState::with(made.clone()),
            true,
        )
        .with_clock(move || *clock.lock().expect("clock"))
        .with_peek(peek);
        let t = Instant::now();
        while d.nav().loading() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "no snapshot");
            std::thread::sleep(Duration::from_millis(10));
        }
        (d, seen, move |by| *at.lock().expect("clock") += by)
    }

    /// A driver on the nav sample that shares its state through `path`, once its
    /// first snapshot is in.
    fn shared_driver(path: &std::path::Path) -> NavDriver {
        use crate::nav::Nav;
        let mut d = NavDriver::new(
            Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Sample),
            crate::preview::PreviewState::default,
            true,
        )
        .with_share(path.to_owned());
        let t = Instant::now();
        while d.nav().loading() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "no snapshot");
            std::thread::sleep(Duration::from_millis(10));
        }
        d
    }

    /// Two navs, as in two sessions, act as one: what the user changes in one (the
    /// cursor, the lens) the other shows once it reads the file. A nav whose own
    /// state matches what it last read writes nothing, so a read never echoes.
    #[test]
    fn navs_that_share_a_file_show_the_same_cursor_and_lens() {
        let dir = std::env::temp_dir().join(format!("tde-nav-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(tde_core::nav_share::FILE);
        let mut a = shared_driver(&path);
        let mut b = shared_driver(&path);
        let mut mux = RecordingMux::sample();
        assert!(!path.exists(), "nothing written before any input");

        press(&mut a, "jjj", &mut mux);
        a.write_shared();
        assert_ne!(a.nav().shared().cursor, b.nav().shared().cursor);
        b.read_shared();
        assert_eq!(b.nav().shared(), a.nav().shared(), "b follows a's cursor");

        // b's own move goes to a.
        press(&mut b, "k", &mut mux);
        b.write_shared();
        a.read_shared();
        assert_eq!(a.nav().shared().cursor, b.nav().shared().cursor);

        // A lens change too.
        a.nav_mut().set_lens("repo-worktree").expect("lens");
        a.write_shared();
        b.read_shared();
        assert_eq!(b.nav().lens().name, "repo-worktree");

        // Nothing changed since the last read: no write, the file stays as it is.
        let before = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        std::thread::sleep(Duration::from_millis(20));
        b.write_shared();
        assert_eq!(
            std::fs::metadata(&path).and_then(|m| m.modified()).ok(),
            before
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the status line on, the driver reads the source's bar on a worker and
    /// hands it to the nav; without it, the source is never asked.
    #[test]
    fn the_status_line_is_read_only_when_it_is_on() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Barred(AtomicUsize);
        impl crate::nav::NavSource for Barred {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Ok(crate::nav::NavData::default())
            }
            fn now(&self) -> i64 {
                0
            }
            fn bar(&self) -> Result<Option<crate::status_bar::Bar>, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(Some(crate::status_bar::Bar {
                    stack: Some((1, 2)),
                    ..crate::status_bar::Bar::default()
                }))
            }
        }
        let make = |source: std::sync::Arc<Barred>| {
            NavDriver::new(
                crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
                source,
                crate::preview::PreviewState::default,
                false,
            )
        };
        let off = std::sync::Arc::new(Barred(AtomicUsize::new(0)));
        let mut d = make(std::sync::Arc::clone(&off));
        for _ in 0..20 {
            d.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(off.0.load(Ordering::SeqCst), 0);
        assert!(d.nav().bar().is_none());

        let on = std::sync::Arc::new(Barred(AtomicUsize::new(0)));
        let mut d = make(std::sync::Arc::clone(&on)).with_status_line();
        let t = Instant::now();
        while d.nav().bar().is_none() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never read");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(d.nav().bar().and_then(|b| b.stack), Some((1, 2)));
    }

    /// A nav without sharing (`nav.share: none`) reads and writes nothing.
    #[test]
    fn a_nav_without_sharing_keeps_its_own_state() {
        let mut d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Sample),
            crate::preview::PreviewState::default,
            true,
        );
        d.write_shared();
        d.read_shared();
        assert!(d.share.is_none());
    }

    /// The panes read for something other than the float: blocked agents' choices.
    fn captured(d: &NavDriver, seen: &Counted) -> Vec<ItemId> {
        let choices: std::collections::HashSet<ItemId> = d
            .nav()
            .wants_choices()
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        seen.0
            .lock()
            .expect("lock")
            .iter()
            .filter(|p| !choices.contains(*p))
            .cloned()
            .collect()
    }

    /// Press `keys` in the nav and carry out what they ask, as the loop does.
    fn press(d: &mut NavDriver, keys: &str, mux: &mut RecordingMux) {
        for c in keys.chars() {
            let k = match c {
                '\n' => Key::Enter,
                '\x1b' => Key::Esc,
                c => Key::Char(c),
            };
            if let crate::nav::NavOutcome::Run(req) = d.nav_mut().key(k) {
                d.run(&req, mux);
            }
            d.pump();
        }
    }

    /// Holding `j` with the float open reads no screen on the way: the cursor's
    /// pane is captured once it has rested on its row, through one state, so many
    /// moves in one interval start at most one capture, for the last row. The settle
    /// clock is the test's: it stands still while the keys go in, then moves past
    /// [`crate::peek::SETTLE`].
    #[test]
    fn many_cursor_moves_with_the_float_open_start_one_capture_for_the_last_row() {
        let (mut d, seen, advance) = peek_driver(crate::peek::PeekMode::Inline);
        let mut mux = RecordingMux::sample();
        press(&mut d, "p", &mut mux);
        assert!(d.nav().peek_open());
        let mut keys = "j".repeat(12);
        keys.push_str("kkkkk/docs\nj");
        for c in keys.chars() {
            press(&mut d, &c.to_string(), &mut mux);
            advance(Duration::from_millis(5));
        }
        // Real time for any capture that was started to show up: none was.
        std::thread::sleep(Duration::from_millis(50));
        d.pump();
        assert!(
            captured(&d, &seen).is_empty(),
            "none while the cursor moves"
        );
        advance(crate::peek::SETTLE);
        let t = Instant::now();
        while d.nav().peek_view().is_none_or(|v| v.screen.is_none()) {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never read");
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..10 {
            d.pump();
        }
        assert_eq!(
            captured(&d, &seen),
            [ItemId::new("pane:host-a:%3")],
            "one capture, for the row it rests on"
        );
        let v = d.nav().peek_view().expect("open");
        assert_eq!(
            v.spot.map(|s| s.head.name.as_str()),
            Some("api-docs-sync/claude")
        );
    }

    /// With the float closed nothing is read for it: no capture however long the
    /// cursor rests, and the source is never told an agent to read.
    #[test]
    fn no_capture_while_the_float_is_closed() {
        let (mut d, seen, advance) = peek_driver(crate::peek::PeekMode::Inline);
        let mut mux = RecordingMux::sample();
        press(&mut d, "/docs\nj", &mut mux);
        for _ in 0..20 {
            advance(crate::peek::SETTLE);
            d.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(captured(&d, &seen).is_empty(), "{:?}", captured(&d, &seen));
        assert_eq!(d.told, None);
        // Opened and closed again: the reads stop with it.
        press(&mut d, "p", &mut mux);
        advance(crate::peek::SETTLE);
        let t = Instant::now();
        while captured(&d, &seen).is_empty() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never read");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(d.told, Some(ItemId::new("agent:host-a:%3")));
        press(&mut d, "\x1b", &mut mux);
        assert!(!d.nav().peek_open(), "esc closes it");
        assert_eq!(d.told, None, "the source reads no conversation for it");
        let n = captured(&d, &seen).len();
        for _ in 0..5 {
            advance(crate::peek::REFRESH * 2);
            d.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(captured(&d, &seen).len(), n);
    }

    /// A float drawn by the multiplexer is told the settled row once, the last one,
    /// is closed on its key, on focus loss and when the driver goes, and a go closes
    /// it before the switch and remembers where the user was.
    #[test]
    fn a_float_host_follows_the_settled_row_and_closes_every_way_out() {
        let host = Host::default();
        let (d, _, advance) = peek_driver(crate::peek::PeekMode::Host(Box::new(host.clone())));
        let kept = std::sync::Arc::new(std::sync::Mutex::new(0));
        let k = std::sync::Arc::clone(&kept);
        let mut d = d.with_origin(move || {
            *k.lock().expect("lock") += 1;
            Ok(())
        });
        let mut mux = RecordingMux::sample();
        press(&mut d, "p", &mut mux);
        assert_eq!(host.calls(), ["open"]);
        press(&mut d, "jjjjj/docs\nj", &mut mux);
        assert_eq!(host.calls(), ["open"], "nothing told while it moves");
        advance(crate::peek::SETTLE);
        d.pump();
        d.pump();
        assert_eq!(host.calls(), ["open", "show pane:host-a:%3"]);
        // The same key closes it; a focus report then has nothing to close.
        press(&mut d, "p", &mut mux);
        assert_eq!(host.calls().last().map(String::as_str), Some("close"));
        d.focus_lost();
        assert_eq!(host.calls().iter().filter(|c| *c == "close").count(), 1);
        // Open again: losing focus closes it, and it stays closed.
        press(&mut d, "p", &mut mux);
        d.focus_lost();
        assert!(!d.nav().peek_open());
        assert_eq!(d.nav().status(), Some("preview closed: the nav lost focus"));
        for _ in 0..3 {
            advance(crate::peek::SETTLE);
            d.pump();
        }
        assert!(!d.nav().peek_open(), "focus back does not reopen it");
        // Go: closed first, the origin kept, then the switch.
        press(&mut d, "p", &mut mux);
        let before = host.calls().len();
        press(&mut d, "o", &mut mux);
        assert_eq!(host.calls()[before..], ["close".to_owned()]);
        assert_eq!(*kept.lock().expect("lock"), 1);
        assert!(
            d.nav()
                .status()
                .is_some_and(|s| s.ends_with("tde nav --back returns")),
            "{:?}",
            d.nav().status()
        );
        assert_eq!(
            mux.calls.last().map(String::as_str),
            Some("switch claude in api-docs-sync")
        );
        // Open, then the nav goes: the float goes with it.
        press(&mut d, "p", &mut mux);
        drop(d);
        assert_eq!(host.calls().last().map(String::as_str), Some("close"));
    }

    /// The sample with the docs session gone: its session, window, pane and agent.
    fn without_docs() -> crate::nav::NavData {
        use tde_adapters::Adapter as _;
        let items: Vec<_> = tde_adapters::Fake::nav()
            .snapshot()
            .expect("sample")
            .into_iter()
            .filter(|i| {
                let id = i.id.as_str();
                !id.contains("api-docs-sync") && !id.ends_with(":%3")
            })
            .collect();
        crate::nav::NavData {
            graph: tde_core::Graph::build(items).expect("graph"),
            ..crate::nav::NavData::default()
        }
    }

    /// The row the float shows goes away: the float is told so (it stops reading
    /// that pane and says the row is gone), and the next settled row is shown.
    #[test]
    fn a_row_that_goes_away_clears_the_float_and_its_reads_stop() {
        let host = Host::default();
        let (mut d, _, advance) = peek_driver(crate::peek::PeekMode::Host(Box::new(host.clone())));
        let mut mux = RecordingMux::sample();
        press(&mut d, "p/docs\nj", &mut mux);
        advance(crate::peek::SETTLE);
        d.pump();
        assert_eq!(host.calls(), ["open", "show pane:host-a:%3"]);
        d.nav_mut().set_data(without_docs());
        d.pump();
        assert_eq!(host.calls()[2], "gone", "{:?}", host.calls());
        // The nav drew it itself: no screen, the note, and no more reads of it.
        let (mut d, seen, advance) = peek_driver(crate::peek::PeekMode::Inline);
        press(&mut d, "p/docs\nj", &mut mux);
        advance(crate::peek::SETTLE);
        let t = Instant::now();
        while captured(&d, &seen).is_empty() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never read");
            std::thread::sleep(Duration::from_millis(10));
        }
        d.nav_mut().set_data(without_docs());
        d.pump();
        let v = d.nav().peek_view().expect("open");
        assert!(v.spot.is_none() && v.screen.is_none());
        assert_eq!(v.note, Some(crate::peek::GONE));
        let n = captured(&d, &seen).len();
        for _ in 0..5 {
            advance(crate::peek::REFRESH * 2);
            d.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        let docs = ItemId::new("pane:host-a:%3");
        assert_eq!(
            captured(&d, &seen).iter().filter(|p| **p == docs).count(),
            n,
            "the gone pane is read no more"
        );
    }

    /// A focus poll that finds another pane focused closes the float: a tmux with
    /// focus-events off sends no report, but a move inside the nav's session shows.
    #[test]
    fn focus_on_another_pane_closes_the_float() {
        struct Elsewhere;
        impl crate::nav::NavSource for Elsewhere {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Sample.snapshot()
            }
            fn focus(&self) -> Result<Option<ItemId>, String> {
                Ok(Some(ItemId::new("pane:host-a:%10")))
            }
            fn now(&self) -> i64 {
                tde_adapters::fake::FAKE_NOW
            }
        }
        let host = Host::default();
        let mut d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Elsewhere),
            crate::preview::PreviewState::default,
            true,
        )
        .with_peek(crate::peek::PeekMode::Host(Box::new(host.clone())))
        .with_own_pane(Some(ItemId::new("pane:host-a:%99")));
        let mut mux = RecordingMux::sample();
        press(&mut d, "p", &mut mux);
        let t = Instant::now();
        while d.nav().peek_open() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never closed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(host.calls(), ["open", "close"]);
    }

    /// A focus read asked before `p` answers after it: it says where focus was
    /// before the float opened, and leaves the float open. A read asked after closes
    /// it, as before.
    #[test]
    fn a_focus_read_from_before_the_float_opened_closes_nothing() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // Its first read waits until the test lets it go: it is asked before `p`
        // and answers after.
        struct Elsewhere(std::sync::Arc<AtomicBool>);
        impl crate::nav::NavSource for Elsewhere {
            fn snapshot(&self) -> Result<crate::nav::NavData, String> {
                Sample.snapshot()
            }
            fn focus(&self) -> Result<Option<ItemId>, String> {
                while !self.0.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(Some(ItemId::new("pane:host-a:%10")))
            }
            fn now(&self) -> i64 {
                tde_adapters::fake::FAKE_NOW
            }
        }
        let go = std::sync::Arc::new(AtomicBool::new(false));
        let host = Host::default();
        let mut d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Elsewhere(go.clone())),
            crate::preview::PreviewState::default,
            true,
        )
        .with_peek(crate::peek::PeekMode::Host(Box::new(host.clone())))
        .with_own_pane(Some(ItemId::new("pane:host-a:%99")));
        let mut mux = RecordingMux::sample();
        // A focus read is asked with the float closed.
        d.pump();
        press(&mut d, "p", &mut mux);
        assert!(d.nav().peek_open());
        // It answers now: the pump that takes it in leaves the float open.
        go.store(true, Ordering::SeqCst);
        let t = Instant::now();
        while d.nav().focus().is_none() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            d.nav().peek_open(),
            "a read from before p closed the float: {:?}",
            host.calls()
        );
        assert_eq!(host.calls(), ["open"]);
        // A read asked with the float open closes it.
        let t = Instant::now();
        while d.nav().peek_open() {
            d.pump();
            assert!(t.elapsed() < Duration::from_secs(5), "never closed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(host.calls(), ["open", "close"]);
    }

    /// A go with nothing kept for `tde nav --back` (`--fake`, no pane of its own)
    /// promises no way back.
    #[test]
    fn a_go_with_no_origin_kept_promises_no_way_back() {
        let (mut d, _, _) = peek_driver(crate::peek::PeekMode::Inline);
        press(&mut d, "/docs\njo", &mut RecordingMux::sample());
        assert_eq!(d.nav().status(), Some("went to claude in api-docs-sync"));
    }

    /// Off a multiplexer the toggle says why there is no float, and opens nothing.
    #[test]
    fn the_toggle_says_why_there_is_no_float() {
        let (mut d, _, _) = peek_driver(crate::peek::PeekMode::Unavailable(
            "not inside tmux or Rex".to_owned(),
        ));
        press(&mut d, "p", &mut RecordingMux::sample());
        assert!(!d.nav().peek_open());
        assert_eq!(d.nav().status(), Some("no preview: not inside tmux or Rex"));
    }

    /// A blocked agent's card answers with the float open, through its fresh read
    /// ([`crate::card::Recheck`]): nothing is typed before it.
    #[test]
    fn a_card_answers_through_its_fresh_read_with_the_float_open() {
        let host = Host::default();
        let (mut d, _, advance) = peek_driver(crate::peek::PeekMode::Host(Box::new(host.clone())));
        let mut mux = RecordingMux::sample();
        press(&mut d, "p/refactor\n", &mut mux);
        advance(crate::peek::SETTLE);
        let refactor = ItemId::new("agent:host-b:1");
        let t = Instant::now();
        loop {
            d.pump();
            let a = d
                .nav()
                .model()
                .groups
                .iter()
                .flat_map(|g| &g.blocks)
                .flat_map(|b| &b.agents)
                .find(|a| a.id == refactor)
                .cloned();
            if a.is_some_and(|a| d.nav().card_of(&a).choices.len() == 3) {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "no choices");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(d.nav().peek_open());
        press(&mut d, "1", &mut mux);
        assert!(d.checking(), "the answer waits for its fresh read");
        assert!(mux.calls.is_empty(), "{:?}", mux.calls);
        settled(&mut d, &mut mux);
        // The sample cannot read the agent again: nothing is sent, and says so.
        assert!(mux.calls.is_empty(), "{:?}", mux.calls);
        assert!(d.nav().peek_open(), "the float stays open");
    }

    /// Screens that never read.
    #[derive(Debug)]
    struct Gone;

    impl crate::preview::Previews for Gone {
        fn project(&self, _: &str) -> tde_core::ProjectPreview {
            tde_core::ProjectPreview::default()
        }
        fn screen(&self, _: &ItemId) -> Result<String, String> {
            Err("pane gone".to_owned())
        }
    }

    #[test]
    fn a_screen_that_does_not_read_leaves_the_card_unknown_not_empty() {
        use crate::nav::Nav;
        let mut d = NavDriver::new(
            Nav::new(tde_core::Lenses::default(), "host-project", 0),
            std::sync::Arc::new(Sample),
            || crate::preview::PreviewState::with(Gone),
            true,
        );
        let web = ItemId::new("agent:host-a:%10");
        let t = Instant::now();
        loop {
            d.pump();
            let agent = d
                .nav()
                .model()
                .groups
                .iter()
                .flat_map(|g| &g.blocks)
                .flat_map(|b| &b.agents)
                .find(|a| a.id == web)
                .cloned();
            if agent.as_ref().is_some_and(|a| d.nav().unread(a)) {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "never marked unread");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A source that counts its snapshots, to see when a driver reads.
    struct Counting(std::sync::atomic::AtomicUsize);

    impl Counting {
        fn reads(&self) -> usize {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl crate::nav::NavSource for Counting {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::nav::NavData::default())
        }
        fn now(&self) -> i64 {
            0
        }
    }

    /// Pump `pump` until `source` has read `n` times, or two seconds pass: far less
    /// than the safety interval a followed surface waits otherwise.
    fn reads_within_two_seconds(
        source: &Counting,
        n: usize,
        mut pump: impl FnMut() -> bool,
    ) -> bool {
        let end = Instant::now() + Duration::from_secs(2);
        while source.reads() < n && Instant::now() < end {
            pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        source.reads() >= n
    }

    #[test]
    fn a_followed_nav_reads_on_a_change_not_on_its_timer() {
        let source = std::sync::Arc::new(Counting(std::sync::atomic::AtomicUsize::new(0)));
        let wake = std::sync::Arc::new(Wake::new());
        wake.set_live(true);
        let mut d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            source.clone(),
            crate::preview::PreviewState::default,
            false,
        )
        .with_wake(wake.clone());
        assert!(
            reads_within_two_seconds(&source, 1, || d.pump()),
            "the first"
        );
        // Quiet: the timer is the safety net, ten seconds, so nothing reads again.
        let quiet = Instant::now() + Duration::from_millis(400);
        while Instant::now() < quiet {
            d.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(source.reads(), 1, "no change, no read");
        wake.notify();
        assert!(
            reads_within_two_seconds(&source, 2, || d.pump()),
            "a change reads at once, long before the safety interval"
        );
    }

    #[test]
    fn a_nav_without_a_feed_reads_on_its_own_timer_as_before() {
        let source = std::sync::Arc::new(Counting(std::sync::atomic::AtomicUsize::new(0)));
        let wake = std::sync::Arc::new(Wake::new());
        let d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            source,
            crate::preview::PreviewState::default,
            false,
        )
        .with_wake(wake.clone());
        assert_eq!(d.listener.every(NAV_RELOAD), NAV_RELOAD);
        wake.set_live(true);
        assert_eq!(d.listener.every(NAV_RELOAD), crate::wake::SAFETY);
        wake.set_live(false);
        assert_eq!(
            d.listener.every(NAV_RELOAD),
            NAV_RELOAD,
            "the feed dropped: the timer again"
        );
    }

    #[test]
    fn a_change_during_a_read_is_read_again_when_it_ends() {
        // The wake lands while the first read is in flight: the mark is kept, so the
        // read that follows is the one that sees the change.
        let source = std::sync::Arc::new(Counting(std::sync::atomic::AtomicUsize::new(0)));
        let wake = std::sync::Arc::new(Wake::new());
        wake.set_live(true);
        let mut d = NavDriver::new(
            crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0),
            source.clone(),
            crate::preview::PreviewState::default,
            false,
        )
        .with_wake(wake.clone());
        d.pump();
        wake.notify();
        assert!(reads_within_two_seconds(&source, 2, || d.pump()));
    }

    #[test]
    fn a_followed_dashboard_reads_on_a_change_not_on_its_timer() {
        let source = std::sync::Arc::new(Counting(std::sync::atomic::AtomicUsize::new(0)));
        let wake = std::sync::Arc::new(Wake::new());
        wake.set_live(true);
        let feed = DashFeed {
            source: source.clone(),
            work: Box::new(|_: &tde_core::Graph| {
                Box::new(tde_core::NoWork) as Box<dyn tde_core::WorkItemSource>
            }),
            quota: None,
        };
        let dash = crate::dash::Dash::new(tde_core::Lenses::default(), "work-item", 0);
        let mut d = DashDriver::new(dash, feed, crate::preview::PreviewState::default)
            .with_wake(wake.clone());
        assert!(reads_within_two_seconds(&source, 1, || d.pump()));
        std::thread::sleep(Duration::from_millis(300));
        d.pump();
        assert_eq!(source.reads(), 1, "no change, no read");
        wake.notify();
        assert!(reads_within_two_seconds(&source, 2, || d.pump()));
    }

    /// A source held until the test lets it go.
    struct Held(std::sync::Mutex<bool>, std::sync::Condvar);

    impl Held {
        fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self(
                std::sync::Mutex::new(false),
                std::sync::Condvar::new(),
            ))
        }
        fn wait(&self) {
            let mut open = self.0.lock().expect("lock");
            while !*open {
                open = self.1.wait(open).expect("wait");
            }
        }
        fn open(&self) {
            *self.0.lock().expect("lock") = true;
            self.1.notify_all();
        }
    }

    /// The sample's snapshot, behind a gate.
    struct HeldSample(std::sync::Arc<Held>);

    impl crate::nav::NavSource for HeldSample {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            use tde_adapters::Adapter as _;
            self.0.wait();
            let items = tde_adapters::Fake::sample()
                .snapshot()
                .map_err(|e| e.to_string())?;
            Ok(crate::nav::NavData {
                graph: tde_core::Graph::build(items).map_err(|e| e.to_string())?,
                ..crate::nav::NavData::default()
            })
        }
        fn now(&self) -> i64 {
            0
        }
    }

    fn dash_screen(d: &mut DashDriver) -> String {
        let (w, h) = (180, 30);
        let area = ratatui::layout::Rect::new(0, 0, w, h);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        let look = Look::new(tde_core::Theme::default(), tde_core::IconSet::Unicode);
        crate::dash_view::render_dash(d.dash_mut(), &look, area, &mut buf);
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_dashboard_draws_its_frame_first_and_each_part_as_it_arrives() {
        let (agents, quota) = (Held::new(), Held::new());
        let q = std::sync::Arc::clone(&quota);
        let feed = DashFeed {
            source: std::sync::Arc::new(HeldSample(std::sync::Arc::clone(&agents))),
            work: Box::new(|_: &tde_core::Graph| {
                Box::new(tde_core::NoWork) as Box<dyn tde_core::WorkItemSource>
            }),
            quota: Some(std::sync::Arc::new(move || {
                q.wait();
                Ok(Some(crate::status_bar::Quota {
                    percent: 62,
                    resets_in: None,
                }))
            })),
        };
        let dash = crate::dash::Dash::new(tde_core::Lenses::default(), "work-item", 0);
        let mut d = DashDriver::new(dash, feed, crate::preview::PreviewState::default)
            .with_wake(std::sync::Arc::new(Wake::new()));
        let t = Instant::now();
        d.pump();
        assert!(t.elapsed() < Duration::from_millis(100), "pump never waits");
        assert!(d.dash().load().loading());
        let s = dash_screen(&mut d);
        assert!(s.contains("tde · dashboard"), "{s}");
        assert!(s.contains("reading the hosts…"), "the cards' place: {s}");
        assert!(s.contains("NEEDS A DECISION"), "the column's frame: {s}");
        assert!(!s.contains("the agents"), "one name for one read: {s}");
        let turning = |s: &str| {
            s.split("quota ")
                .nth(1)
                .and_then(|r| r.chars().next())
                .is_some_and(|c| ('⠀'..='⣿').contains(&c))
        };
        assert!(turning(&s), "the quota's spinner: {s}");

        // The snapshot comes: the cards and counts, while the quota still loads.
        agents.open();
        let until = |d: &mut DashDriver, ok: &dyn Fn(&DashDriver) -> bool| {
            for _ in 0..400 {
                d.pump();
                if ok(d) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("never came");
        };
        until(&mut d, &|d| d.dash().loaded());
        let s = dash_screen(&mut d);
        assert!(!s.contains("reading the"), "{s}");
        assert!(s.contains("need you"), "the counts: {s}");
        assert!(s.contains("hosts ███░ 3/4"), "hosts answered so far: {s}");
        assert!(d.dash().spinning(), "a host still loads: its spinner turns");
        assert!(turning(&s) && !s.contains("62%"), "{s}");

        quota.open();
        until(&mut d, &|d| !d.dash().load().loading());
        let s = dash_screen(&mut d);
        assert!(s.contains("62%"), "{s}");
    }

    /// A source whose every snapshot fails.
    struct Failing;

    impl crate::nav::NavSource for Failing {
        fn snapshot(&self) -> Result<crate::nav::NavData, String> {
            Err("tmux: no server running".into())
        }
        fn now(&self) -> i64 {
            0
        }
    }

    #[test]
    fn a_first_snapshot_that_fails_ends_the_loading_state_and_the_spinner() {
        let nav = crate::nav::Nav::new(tde_core::Lenses::default(), "host-project", 0);
        let mut d = NavDriver::new(
            nav,
            std::sync::Arc::new(Failing),
            crate::preview::PreviewState::default,
            false,
        )
        .with_wake(std::sync::Arc::new(Wake::new()));
        assert!(d.nav().spinning());
        for _ in 0..400 {
            d.pump();
            if !d.nav().loading() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!d.nav().loading(), "still loading after a failed read");
        assert!(!d.nav().spinning(), "the spinner stops");
        assert_eq!(d.nav().failed(), Some("tmux: no server running"));
        assert_eq!(d.nav().status(), Some("tmux: no server running"));
        // Nothing changes while nothing answers: no redraw with motion off.
        let mut redraw = Redraw::new();
        assert!(redraw.due(false, d.nav().spinning()));
        redraw.mark_if(d.pump());
        assert!(!redraw.due(false, d.nav().spinning()));
    }

    fn dash_loading(full: bool, view: bool) -> DashDriver {
        let feed = DashFeed {
            source: std::sync::Arc::new(HeldSample(Held::new())),
            work: Box::new(|_: &tde_core::Graph| {
                Box::new(tde_core::NoWork) as Box<dyn tde_core::WorkItemSource>
            }),
            quota: None,
        };
        let mut dash =
            crate::dash::Dash::new(tde_core::Lenses::default(), "work-item", 0).with_full(full);
        if view {
            dash.key(crate::keys::Key::Char('v'));
        }
        let mut d = DashDriver::new(dash, feed, crate::preview::PreviewState::default)
            .with_wake(std::sync::Arc::new(Wake::new()));
        d.pump();
        d
    }

    fn dash_at(d: &mut DashDriver, w: u16, h: u16) -> String {
        let area = ratatui::layout::Rect::new(0, 0, w, h);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        let look = Look::new(tde_core::Theme::default(), tde_core::IconSet::Unicode);
        crate::dash_view::render_dash(d.dash_mut(), &look, area, &mut buf);
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_narrow_list_and_phone_dashboards_show_spinners_while_they_load() {
        for (what, full, view, w) in [
            ("narrow", false, false, 80),
            ("the list (v)", false, true, 120),
            ("the grid (v at 80)", false, true, 80),
            ("the phone", true, false, 50),
        ] {
            let mut d = dash_loading(full, view);
            let s = dash_at(&mut d, w, 24);
            assert!(s.contains("reading the hosts…"), "{what}: {s}");
            assert!(crate::section::shows_spinner(&s), "{what}: a spinner: {s}");
            assert!(!s.contains("the agents"), "{what}: {s}");
        }
    }
}
