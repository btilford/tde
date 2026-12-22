//! Opening TDE surfaces as tmux split panes, and finding the ones tde opened: what
//! `tde nav --toggle` and `tde layout` share.
//!
//! Each pane runs `<exe> --config <path> <surface>` as argv ([`place::tmux_argv`]),
//! never through the user's shell, and carries a tmux pane option, its mark, so a
//! later command finds the panes it opened and only those ([`Tmux::marked`]).

use std::path::Path;
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result, bail};
use tde_adapters::mux::{self, Env, place};
use tde_adapters::{Runner, SystemRunner};
use tde_core::MuxKind;
use tde_core::layout::{Side, Surface};

use crate::rex_panes::RexPanes;

/// The variables that place a process inside a multiplexer: stripped from tmux
/// calls to a private server, so they reach that server and only it.
pub(crate) const MUX_VARS: [&str; 9] = [
    "TMUX",
    "TMUX_PANE",
    "REX_SESSION",
    "REX_CLIENT",
    "REX_BLOCK",
    "REX_SERVER",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

/// The tmux server to talk to: the one tde runs in (`$TMUX`), or a private one on
/// its own socket (`tmux -L <name>`) that tde started, for the sample.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tmux {
    socket: Option<String>,
}

/// One pane a [`Tmux::marked`] listing found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Marked {
    /// Its id, `%N`.
    pub id: String,
    /// The mark's value.
    pub value: String,
}

/// Why a window cannot take a pane now: the multiplexer is not showing it, so has
/// no size for it (Rex, a session the app is not on). Not a failure for
/// `nav.every_window`, which leaves the window to a later fill.
#[derive(Debug)]
pub(crate) struct NotShown(pub String);

impl std::fmt::Display for NotShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is not on screen, so it has no size", self.0)
    }
}

impl std::error::Error for NotShown {}

/// How to split a new pane off a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Split {
    /// The edge of the window the pane spans, full height or full width.
    pub side: Side,
    /// Columns beside, rows above or below.
    pub size: u16,
    /// Keep focus where it is (`-d`) instead of moving it to the new pane.
    pub detached: bool,
}

impl Tmux {
    /// The tmux this process runs in.
    pub(crate) fn current() -> Self {
        Self::default()
    }

    /// A private server on socket `name`, never the user's.
    pub(crate) fn private(name: &str) -> Self {
        Self {
            socket: Some(name.to_owned()),
        }
    }

    /// The socket name of a private server.
    pub(crate) fn socket(&self) -> Option<&str> {
        self.socket.as_deref()
    }

    /// Run tmux with `args` and return what it printed.
    pub(crate) fn run(&self, args: &[&str]) -> Result<String> {
        let Some(socket) = &self.socket else {
            return Ok(SystemRunner.stdout("tmux", args)?);
        };
        let mut c = Command::new("tmux");
        for v in MUX_VARS {
            c.env_remove(v);
        }
        let out = c
            .arg("-L")
            .arg(socket)
            .args(args)
            .output()
            .context("running tmux")?;
        if !out.status.success() {
            bail!(
                "tmux {}: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The window the user is in: the one of `client` (a key bind's
    /// `#{client_name}`), else of the pane tde runs in, else tmux's current one.
    pub(crate) fn window(&self, client: Option<&str>, pane: Option<&str>) -> Result<String> {
        Ok(self.run(&window_query(client, pane))?.trim().to_owned())
    }

    /// The panes of `window` that carry `mark` and are still a TDE surface this
    /// binary started as `<exe> … <word> …`. An empty `word` is any surface.
    pub(crate) fn marked(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        let exe = std::env::current_exe().context("finding the tde binary")?;
        self.marked_from(window, mark, word, &exe.display().to_string())
    }

    /// [`Tmux::marked`], but run by any tde binary: an older build's nav counts.
    pub(crate) fn marked_by_any(
        &self,
        window: &str,
        mark: &str,
        word: &str,
    ) -> Result<Vec<Marked>> {
        self.marked_from(window, mark, word, "")
    }

    fn marked_from(&self, window: &str, mark: &str, word: &str, exe: &str) -> Result<Vec<Marked>> {
        let format = format!(
            "#{{pane_id}}\t#{{{mark}}}\t#{{pane_current_command}}\t#{{pane_start_command}}"
        );
        let list = self.run(&["list-panes", "-t", window, "-F", &format])?;
        Ok(marked_panes(&list, exe, word))
    }

    /// Split a pane off `window` as `split` says, running `argv`, mark it `mark` =
    /// `value`, and return its id.
    pub(crate) fn open(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        self.open_with(window, split, argv, mark, value, false)
    }

    /// [`Tmux::open`], and with `undimmed` the new pane gets [`PANE_MARK_VAR`] in
    /// its environment from the split: its opener keeps it undimmed
    /// ([`Panes::open_undimmed`]), so the process in it does not.
    fn open_with(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
        undimmed: bool,
    ) -> Result<String> {
        let a = split_args(window, split, argv, value, undimmed);
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let id = self.run(&a)?.trim().to_owned();
        self.run(&["set-option", "-p", "-t", &id, mark, value])?;
        Ok(id)
    }

    /// Set a pane opened with `split` back to its size: columns for a pane beside
    /// the others, rows for one above or below.
    pub(crate) fn resize(&self, pane: &str, split: Split) -> Result<()> {
        let axis = if split.side.beside() { "-x" } else { "-y" };
        let size = split.size.to_string();
        self.run(&["resize-pane", "-t", pane, axis, &size])
            .map(drop)
    }

    /// `pane`'s own value of `option`, `None` when it has none of its own (it
    /// inherits the window's).
    pub(crate) fn pane_option(&self, pane: &str, option: &str) -> Result<Option<String>> {
        let got = self.run(&["show-options", "-pqv", "-t", pane, option])?;
        let v = got.trim_end_matches('\n');
        Ok((!v.is_empty()).then(|| v.to_owned()))
    }

    /// [`Tmux::undim`], having read `pane`'s own values first: the guard puts them
    /// back when dropped.
    pub(crate) fn undim_restoring(&self, pane: &str) -> Result<Undimmed> {
        let prior = UNDIM_OPTIONS
            .into_iter()
            .map(|o| Ok((o, self.pane_option(pane, o)?)))
            .collect::<Result<Vec<_>>>()?;
        let guard = Undimmed {
            tmux: self.clone(),
            pane: pane.to_owned(),
            prior,
        };
        self.undim(pane)?;
        Ok(guard)
    }

    /// [`Panes::undim`]: `pane`'s own `window-style` and `window-active-style`, both
    /// `default`. Pane options only: the window's and the session's are left alone.
    pub(crate) fn undim(&self, pane: &str) -> Result<()> {
        for option in UNDIM_OPTIONS {
            self.run(&["set-option", "-p", "-t", pane, option, "default"])?;
        }
        Ok(())
    }

    /// Close a pane.
    pub(crate) fn kill(&self, pane: &str) -> Result<()> {
        self.run(&["kill-pane", "-t", pane]).map(drop)
    }

    /// Set `mark` on `pane` to `value`, or unset it with `None`.
    pub(crate) fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.run(&["set-option", "-p", "-t", pane, mark, v]),
            None => self.run(&["set-option", "-p", "-u", "-t", pane, mark]),
        }
        .map(drop)
    }

    /// Whether `pane` spans the whole of `side`'s edge of its window: full height
    /// along the left or right edge, full width along the top or bottom.
    pub(crate) fn spans(&self, pane: &str, side: Side) -> Result<bool> {
        let got = self.run(&[
            "display-message",
            "-p",
            "-t",
            pane,
            "#{pane_at_left} #{pane_at_right} #{pane_at_top} #{pane_at_bottom}",
        ])?;
        parse_edges(&got)
            .map(|e| spans_edge(e, side))
            .with_context(|| format!("tmux gave {:?} for the edges of {pane}", got.trim()))
    }

    /// The size of `window`, columns then rows. An answer that does not read as two
    /// numbers is an error, never a size to skip a check with.
    pub(crate) fn window_size(&self, window: &str) -> Result<(u16, u16)> {
        let got = self.run(&[
            "display-message",
            "-p",
            "-t",
            window,
            "#{window_width} #{window_height}",
        ])?;
        parse_size(&got)
            .with_context(|| format!("tmux gave {:?} for the size of {window}", got.trim()))
    }
}

/// The tmux call that names the user's window: [`Tmux::window`].
fn window_query<'a>(client: Option<&'a str>, pane: Option<&'a str>) -> Vec<&'a str> {
    let mut ask = vec!["display-message", "-p"];
    match (client, pane) {
        (Some(c), _) => ask.extend(["-c", c]),
        (None, Some(p)) => ask.extend(["-t", p]),
        (None, None) => {}
    }
    ask.push("#{window_id}");
    ask
}

/// `"<cols> <rows>"` as tmux prints `#{window_width} #{window_height}`.
fn parse_size(text: &str) -> Option<(u16, u16)> {
    let mut f = text.split_whitespace().map(str::parse::<u16>);
    match (f.next(), f.next(), f.next()) {
        (Some(Ok(c)), Some(Ok(r)), None) => Some((c, r)),
        _ => None,
    }
}

/// `"<left> <right> <top> <bottom>"`, each `0` or `1`, as tmux prints
/// `#{pane_at_left} #{pane_at_right} #{pane_at_top} #{pane_at_bottom}`.
fn parse_edges(text: &str) -> Option<[bool; 4]> {
    let mut e = [false; 4];
    let mut f = text.split_whitespace();
    for slot in &mut e {
        *slot = match f.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
    }
    f.next().is_none().then_some(e)
}

/// Whether a pane touching the edges `[left, right, top, bottom]` spans `side`.
fn spans_edge([left, right, top, bottom]: [bool; 4], side: Side) -> bool {
    match side {
        Side::Left => left && top && bottom,
        Side::Right => right && top && bottom,
        Side::Top => top && left && right,
        Side::Bottom => bottom && left && right,
    }
}

/// What a layout does with the panes of a window: the calls `tde layout apply`
/// makes, so they can be tested against a fake.
pub(crate) trait Panes {
    /// [`Tmux::marked`].
    fn marked(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>>;
    /// [`Panes::marked`], run by any tde binary, not only this one: whether a
    /// window has a nav already, whichever build started it.
    fn marked_by_any(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        self.marked(window, mark, word)
    }
    /// [`Panes::marked_by_any`] for each of `marks`, in order, from one look at
    /// the window where the multiplexer allows.
    fn marked_many_by_any(
        &self,
        window: &str,
        marks: &[&str],
        word: &str,
    ) -> Result<Vec<Vec<Marked>>> {
        marks
            .iter()
            .map(|m| self.marked_by_any(window, m, word))
            .collect()
    }
    /// [`Tmux::window_size`].
    fn window_size(&self, window: &str) -> Result<(u16, u16)>;
    /// [`Tmux::open`].
    fn open(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String>;
    /// [`Panes::open`] for a pane the caller then keeps undimmed ([`Panes::undim`],
    /// a failure the caller's warning): opened with [`PANE_MARK_VAR`] in its
    /// environment, so the process in it leaves undimming to its opener. Only a
    /// caller that undims the pane itself takes this: any other pane, a command's
    /// or the nav's, is opened without the mark, so a `tde context` run in it still
    /// keeps its own pane undimmed. Required, so a dispatcher cannot drop it.
    fn open_undimmed(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String>;
    /// [`Tmux::resize`].
    fn resize(&self, pane: &str, split: Split) -> Result<()>;
    /// [`Tmux::kill`].
    fn kill(&self, pane: &str) -> Result<()>;
    /// [`Tmux::set_mark`].
    fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()>;
    /// [`Tmux::spans`].
    fn spans(&self, pane: &str, side: Side) -> Result<bool>;
    /// The active window of every session but `window`'s, as this trait names
    /// windows: where a nav shared across sessions (`nav.share: all`) opens or
    /// closes besides `window`.
    fn other_sessions_windows(&self, window: &str) -> Result<Vec<String>> {
        let _ = window;
        Ok(Vec::new())
    }
    /// Keep `pane`'s colors when it loses focus: its own `window-style` and
    /// `window-active-style` set to `default`, so the window's (a dim inactive style)
    /// does not apply to it. A pane option, set at run time: nothing is written to
    /// an rc file. A multiplexer with no such remap does nothing, said in its own
    /// impl: no default, so a dispatcher cannot drop it silently.
    fn undim(&self, pane: &str) -> Result<()>;
    /// Whether a layout opens `surface` here. A multiplexer can decline one it
    /// cannot show well: Rex, the 1-row status bar.
    fn keeps(&self, _surface: Surface) -> bool {
        true
    }
    /// Every window of every session, each once, never one of tde's own control
    /// session: where `nav.every_window` keeps a nav.
    fn all_windows(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// [`Panes::all_windows`], each with whether `nav.every_window` has seen it:
    /// given it a nav, or found one, or `tde nav --toggle` acted there. A seen
    /// window never gets another automatically, so a nav closed in it stays
    /// closed. One look for every window, not one each.
    fn windows_seen(&self) -> Result<Vec<(String, bool)>> {
        Ok(self
            .all_windows()?
            .into_iter()
            .map(|w| (w, false))
            .collect())
    }
    /// Mark `window` seen ([`Panes::windows_seen`]).
    fn set_seen(&self, window: &str) -> Result<()> {
        let _ = window;
        Ok(())
    }
    /// Mark each of `windows` seen: [`Panes::set_seen`] on each, or one write for
    /// all where the marks share a file (Rex).
    fn set_seen_many(&self, windows: &[String]) -> Result<()> {
        windows.iter().try_for_each(|w| self.set_seen(w))
    }
    /// Forget the seen windows not in `live`, where the mark outlives its window.
    fn prune_seen(&self, live: &[String]) -> Result<()> {
        let _ = live;
        Ok(())
    }
}

/// The `split-window` arguments of [`Tmux::open`]: with `undimmed`, the pane's
/// environment carries [`PANE_MARK_VAR`] (`value`), and only then.
fn split_args(
    window: &str,
    split: Split,
    argv: &[String],
    value: &str,
    undimmed: bool,
) -> Vec<String> {
    let size = split.size.to_string();
    let mut a: Vec<String> = ["split-window"].map(str::to_owned).into();
    a.push(if split.side.beside() { "-h" } else { "-v" }.to_owned());
    if matches!(split.side, Side::Left | Side::Top) {
        a.push("-b".to_owned());
    }
    if split.detached {
        a.push("-d".to_owned());
    }
    a.extend(["-f", "-l", &size, "-P", "-F", "#{pane_id}", "-t", window].map(str::to_owned));
    // This process's home, state and daemon, not the tmux server's: a nav the
    // daemon opens must reach that daemon (Rex's blocks get the same). The
    // daemon only to a pane that runs tde.
    a.extend(crate::peek::passed_on_args(argv));
    if undimmed {
        a.extend(["-e".to_owned(), format!("{PANE_MARK_VAR}={value}")]);
    }
    a.extend(place::tmux_argv(argv));
    a
}

/// Set in the environment of a pane [`Panes::open_undimmed`] starts (its mark's
/// value): tde opened that pane and keeps it undimmed itself, so the process in it
/// does not ([`own_pane_to_undim`]). No other pane gets it. Given at the split
/// (`-e`), so the process has it from its first instruction: no race with a pane
/// option set after the split.
pub(crate) const PANE_MARK_VAR: &str = "TDE_PANE_MARK";

/// The tmux pane this process runs in, when `enabled` (`ui.undim_sidebars`), it
/// runs inside tmux (`$TMUX` set, `$TMUX_PANE` a pane id) and tde did not open the
/// pane ([`PANE_MARK_VAR`] unset), read through `var`.
pub(crate) fn own_pane_to_undim(
    enabled: bool,
    var: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if !enabled
        || var("TMUX").is_none_or(|t| t.is_empty())
        || var(PANE_MARK_VAR).is_some_and(|m| !m.is_empty())
    {
        return None;
    }
    var("TMUX_PANE").filter(|p| p.starts_with('%'))
}

/// What [`undim_own_pane`] changed: the pane's own values of [`UNDIM_OPTIONS`]
/// before it (`None`: unset, inherited from the window), put back when this is
/// dropped, so a pane that outlives the process (a shell the bar ran in) gets its
/// own style back, a value the user set on it included. Dropped on return, on an
/// error and on a key that quits (`q`, and `C-c`, a key in raw mode). Not on a
/// signal: SIGTERM or SIGHUP (`kill`, `tmux respawn-pane -k`) end the process
/// without unwinding, and a pane that outlives it stays undimmed until the window's
/// style is set again or the pane closes. A known gap; no signal handling here.
#[must_use = "dropping it restores the pane's style at once"]
pub(crate) struct Undimmed {
    tmux: Tmux,
    pane: String,
    prior: Vec<(&'static str, Option<String>)>,
}

impl Undimmed {
    /// Put the pane's own values back: set the ones it had, unset the others.
    fn restore(&self) -> Result<()> {
        for (option, value) in &self.prior {
            match value {
                Some(v) => self
                    .tmux
                    .run(&["set-option", "-p", "-t", &self.pane, option, v]),
                None => self
                    .tmux
                    .run(&["set-option", "-pu", "-t", &self.pane, option]),
            }?;
        }
        Ok(())
    }
}

impl Drop for Undimmed {
    fn drop(&mut self) {
        // Nowhere to report it: the surface has closed. The pane keeps `default`.
        let _ = self.restore();
    }
}

/// Keep this process's own tmux pane at full color while it runs ([`Tmux::undim`]):
/// for `tde context` and `tde status --follow` started in a pane tde did not open.
/// The pane's own values are read first and put back when the returned guard is
/// dropped. `None` outside tmux, with `enabled` false, or in a pane tde opened.
pub(crate) fn undim_own_pane(enabled: bool) -> Result<Option<Undimmed>> {
    match own_pane_to_undim(enabled, |k| std::env::var(k).ok()) {
        Some(pane) => Tmux::current().undim_restoring(&pane).map(Some),
        None => Ok(None),
    }
}

/// The pane options [`Tmux::undim`] sets to `default`: what tmux draws an inactive
/// and an active pane with.
pub(crate) const UNDIM_OPTIONS: [&str; 2] = ["window-style", "window-active-style"];

/// The tmux window option that marks a window seen ([`Panes::windows_seen`]).
pub(crate) const SEEN: &str = "@tde-nav-seen";

/// `list-windows -a` rows made with [`with_control`], tde's control session's left
/// out and the two fields in front stripped.
fn user_rows(list: &str) -> String {
    use tde_adapters::mux::tmux_control::CONTROL_SESSION;
    let mut out = String::new();
    for line in list.lines() {
        let mut f = line.splitn(3, '\t');
        let (Some(mark), Some(name), Some(rest)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if mark == "1" || name == CONTROL_SESSION {
            continue;
        }
        out.push_str(rest);
        out.push('\n');
    }
    out
}

/// `format` for `list-windows -a`, with the control session's mark and the
/// session name in front, for [`user_rows`].
fn with_control(format: &str) -> String {
    format!(
        "#{{{}}}\t#{{session_name}}\t{format}",
        tde_adapters::mux::tmux_control::CONTROL_OPTION
    )
}

impl Panes for Tmux {
    fn marked(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        Tmux::marked(self, window, mark, word)
    }

    fn marked_by_any(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        Tmux::marked_by_any(self, window, mark, word)
    }

    /// One `list-panes` for every mark.
    fn marked_many_by_any(
        &self,
        window: &str,
        marks: &[&str],
        word: &str,
    ) -> Result<Vec<Vec<Marked>>> {
        let fields: String = marks.iter().map(|m| format!("#{{{m}}}\t")).collect();
        let format =
            format!("#{{pane_id}}\t{fields}#{{pane_current_command}}\t#{{pane_start_command}}");
        let list = self.run(&["list-panes", "-t", window, "-F", &format])?;
        Ok(marked_panes_many(&list, marks.len(), "", word))
    }

    fn other_sessions_windows(&self, window: &str) -> Result<Vec<String>> {
        // Never tde's control session: a nav there is a pane nobody sees.
        let format = with_control("#{session_id}\t#{window_active}\t#{window_id}");
        let list = self.run(&["list-windows", "-a", "-F", &format])?;
        Ok(other_sessions_windows_of(&user_rows(&list), window))
    }

    fn all_windows(&self) -> Result<Vec<String>> {
        let list = self.run(&["list-windows", "-a", "-F", &with_control("#{window_id}")])?;
        let mut out: Vec<String> = Vec::new();
        // Grouped sessions share windows: each once.
        for id in user_rows(&list).lines() {
            if !id.is_empty() && !out.iter().any(|w| w == id) {
                out.push(id.to_owned());
            }
        }
        Ok(out)
    }

    /// One `list-windows` for every window and its mark.
    fn windows_seen(&self) -> Result<Vec<(String, bool)>> {
        let format = with_control(&format!("#{{window_id}}\t#{{{SEEN}}}"));
        let list = self.run(&["list-windows", "-a", "-F", &format])?;
        Ok(windows_seen_of(&user_rows(&list)))
    }

    fn set_seen(&self, window: &str) -> Result<()> {
        self.run(&["set-option", "-w", "-t", window, SEEN, "1"])?;
        Ok(())
    }

    fn window_size(&self, window: &str) -> Result<(u16, u16)> {
        Tmux::window_size(self, window)
    }

    fn open(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        Tmux::open(self, window, split, argv, mark, value)
    }

    fn open_undimmed(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        self.open_with(window, split, argv, mark, value, true)
    }

    fn resize(&self, pane: &str, split: Split) -> Result<()> {
        Tmux::resize(self, pane, split)
    }

    fn undim(&self, pane: &str) -> Result<()> {
        Tmux::undim(self, pane)
    }

    fn kill(&self, pane: &str) -> Result<()> {
        Tmux::kill(self, pane)
    }

    fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()> {
        Tmux::set_mark(self, pane, mark, value)
    }

    fn spans(&self, pane: &str, side: Side) -> Result<bool> {
        Tmux::spans(self, pane, side)
    }
}

/// The multiplexer the surfaces open in: tmux, or Rex ([`crate::rex_panes`]).
#[derive(Debug, Clone)]
pub(crate) enum Here {
    Tmux(Tmux),
    Rex(Box<RexPanes>),
}

impl Panes for Here {
    fn marked(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        match self {
            Self::Tmux(t) => t.marked(window, mark, word),
            Self::Rex(r) => r.marked(window, mark, word),
        }
    }

    fn marked_by_any(&self, window: &str, mark: &str, word: &str) -> Result<Vec<Marked>> {
        match self {
            Self::Tmux(t) => t.marked_by_any(window, mark, word),
            Self::Rex(r) => r.marked_by_any(window, mark, word),
        }
    }

    fn marked_many_by_any(
        &self,
        window: &str,
        marks: &[&str],
        word: &str,
    ) -> Result<Vec<Vec<Marked>>> {
        match self {
            Self::Tmux(t) => Panes::marked_many_by_any(t, window, marks, word),
            Self::Rex(r) => r.marked_many_by_any(window, marks, word),
        }
    }

    fn other_sessions_windows(&self, window: &str) -> Result<Vec<String>> {
        match self {
            Self::Tmux(t) => t.other_sessions_windows(window),
            Self::Rex(r) => r.other_sessions_windows(window),
        }
    }

    fn window_size(&self, window: &str) -> Result<(u16, u16)> {
        match self {
            Self::Tmux(t) => t.window_size(window),
            Self::Rex(r) => r.window_size(window),
        }
    }

    fn open(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        match self {
            Self::Tmux(t) => t.open(window, split, argv, mark, value),
            Self::Rex(r) => r.open(window, split, argv, mark, value),
        }
    }

    fn open_undimmed(
        &self,
        window: &str,
        split: Split,
        argv: &[String],
        mark: &str,
        value: &str,
    ) -> Result<String> {
        match self {
            Self::Tmux(t) => Panes::open_undimmed(t, window, split, argv, mark, value),
            Self::Rex(r) => r.open_undimmed(window, split, argv, mark, value),
        }
    }

    fn resize(&self, pane: &str, split: Split) -> Result<()> {
        match self {
            Self::Tmux(t) => t.resize(pane, split),
            Self::Rex(r) => r.resize(pane, split),
        }
    }

    fn undim(&self, pane: &str) -> Result<()> {
        match self {
            Self::Tmux(t) => Tmux::undim(t, pane),
            Self::Rex(r) => r.undim(pane),
        }
    }

    fn kill(&self, pane: &str) -> Result<()> {
        match self {
            Self::Tmux(t) => t.kill(pane),
            Self::Rex(r) => r.kill(pane),
        }
    }

    fn set_mark(&self, pane: &str, mark: &str, value: Option<&str>) -> Result<()> {
        match self {
            Self::Tmux(t) => t.set_mark(pane, mark, value),
            Self::Rex(r) => r.set_mark(pane, mark, value),
        }
    }

    fn spans(&self, pane: &str, side: Side) -> Result<bool> {
        match self {
            Self::Tmux(t) => Tmux::spans(t, pane, side),
            Self::Rex(r) => r.spans(pane, side),
        }
    }

    fn keeps(&self, surface: Surface) -> bool {
        match self {
            Self::Tmux(t) => t.keeps(surface),
            Self::Rex(r) => r.keeps(surface),
        }
    }

    fn all_windows(&self) -> Result<Vec<String>> {
        match self {
            Self::Tmux(t) => t.all_windows(),
            Self::Rex(r) => r.all_windows(),
        }
    }

    fn windows_seen(&self) -> Result<Vec<(String, bool)>> {
        match self {
            Self::Tmux(t) => t.windows_seen(),
            Self::Rex(r) => r.windows_seen(),
        }
    }

    fn set_seen(&self, window: &str) -> Result<()> {
        match self {
            Self::Tmux(t) => t.set_seen(window),
            Self::Rex(r) => r.set_seen(window),
        }
    }

    fn set_seen_many(&self, windows: &[String]) -> Result<()> {
        match self {
            Self::Tmux(t) => t.set_seen_many(windows),
            Self::Rex(r) => r.set_seen_many(windows),
        }
    }

    fn prune_seen(&self, live: &[String]) -> Result<()> {
        match self {
            Self::Tmux(t) => t.prune_seen(live),
            Self::Rex(r) => r.prune_seen(live),
        }
    }
}

/// The multiplexer `name` names (`tmux` or `rex`), with no window of its own: for
/// `tde nav --fill`, which the daemon runs, from inside a multiplexer or not, and
/// which acts on every window. The server is the one `env` names, as the
/// daemon's own reads find it.
pub(crate) fn mux_here(name: &str, env: &Env) -> Option<Here> {
    match name {
        "tmux" => Some(Here::Tmux(Tmux::current())),
        "rex" => Some(Here::Rex(Box::new(RexPanes::current(env)))),
        _ => None,
    }
}

/// The multiplexer this runs in and the user's window there, for the command
/// `what`: tmux (the window of `client`, a key bind's, else of the pane this runs
/// in) or Rex (the window of the block this runs in). Elsewhere, what `what` says to
/// stderr, and the exit code.
pub(crate) fn here(
    what: &str,
    env: &Env,
    client: Option<&str>,
) -> Result<Result<(Here, String), ExitCode>> {
    Ok(find_here(env, client)?.map_err(|why| {
        eprintln!("{what}: {why}");
        ExitCode::FAILURE
    }))
}

/// [`here`] without printing: elsewhere, why there is no pane to split. For a
/// surface that holds the screen (`tde observe`'s picker), which shows it itself.
pub(crate) fn find_here(env: &Env, client: Option<&str>) -> Result<Result<(Here, String), String>> {
    match mux::detect(env, None, &SystemRunner) {
        Some(MuxKind::Tmux) => {
            let tmux = Tmux::current();
            let window = tmux.window(client, env.tmux_pane.as_deref())?;
            Ok(Ok((Here::Tmux(tmux), window)))
        }
        Some(MuxKind::Rex) => {
            let rex = RexPanes::current(env);
            let window = rex.window()?;
            Ok(Ok((Here::Rex(Box::new(rex)), window)))
        }
        Some(other) => Ok(Err(format!("tmux and Rex only for now, not {other}"))),
        None => Ok(Err(
            "not inside tmux or Rex ($TMUX, $REX_BLOCK and $REX_SESSION are not set)".to_owned(),
        )),
    }
}

/// From `list-windows -a -F '#{session_id}\t#{window_active}\t#{window_id}'`, the
/// active window of each session that does not hold `window`, each once (grouped
/// sessions share windows).
fn other_sessions_windows_of(list: &str, window: &str) -> Vec<String> {
    let rows: Vec<(&str, &str, &str)> = list
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some((f.next()?, f.next()?, f.next()?))
        })
        .collect();
    let own: Vec<&str> = rows
        .iter()
        .filter(|(_, _, w)| *w == window)
        .map(|(s, _, _)| *s)
        .collect();
    let mut out: Vec<String> = Vec::new();
    for (session, active, id) in rows {
        if active == "1"
            && !id.is_empty()
            && id != window
            && !own.contains(&session)
            && !out.iter().any(|w| w == id)
        {
            out.push(id.to_owned());
        }
    }
    out
}

/// `tde --config <path> <args>`: this binary, with the same config as the command
/// that opens the pane, by path.
pub(crate) fn tde_argv(config_path: &Path, args: &[&str]) -> Result<Vec<String>> {
    let exe = std::env::current_exe().context("finding the tde binary")?;
    let mut argv = vec![
        exe.display().to_string(),
        "--config".to_owned(),
        config_path.display().to_string(),
    ];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    Ok(argv)
}

/// `Ok(())` inside tmux; otherwise what `what` says to stderr, and the exit code.
/// Rex and zellij have no split with a size in their adapters yet.
pub(crate) fn require_tmux(what: &str, env: &Env) -> Result<(), ExitCode> {
    match mux::detect(env, None, &SystemRunner) {
        Some(MuxKind::Tmux) => Ok(()),
        Some(other) => {
            eprintln!("{what}: tmux only for now, not {other}");
            Err(ExitCode::FAILURE)
        }
        None => {
            eprintln!("{what}: not inside tmux ($TMUX is not set)");
            Err(ExitCode::FAILURE)
        }
    }
}

/// [`marked_panes`] of a listing with `n` marks between the pane id and its
/// commands: one list for each mark, in order.
fn marked_panes_many(list: &str, n: usize, exe: &str, word: &str) -> Vec<Vec<Marked>> {
    let rows: Vec<Vec<&str>> = list
        .lines()
        .map(|l| l.splitn(n + 3, '\t').collect::<Vec<_>>())
        .filter(|f| f.len() == n + 3)
        .collect();
    (0..n)
        .map(|i| {
            marked_of(
                rows.iter().map(|f| (f[0], f[1 + i], f[n + 1], f[n + 2])),
                exe,
                word,
            )
        })
        .collect()
}

/// Each window of `list-windows` rows `<id>\t<seen mark>`, once, and whether the
/// mark says it was seen.
fn windows_seen_of(rows: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    // Grouped sessions share windows: each once.
    for row in rows.lines() {
        let (id, mark) = row.split_once('\t').unwrap_or((row, ""));
        if !id.is_empty() && !out.iter().any(|(w, _)| w == id) {
            out.push((id.to_owned(), mark.trim() == "1"));
        }
    }
    out
}

/// The panes of a `list-panes` answer (id, mark, command, start command) that tde
/// opened: marked, running tde now (or about to: just forked), and started as `<exe> … <word>` by this tde
/// binary, the program first (tmux joins an argv with spaces, quoting a path that
/// has one). A shell where someone ran the surface by hand was started as the shell,
/// and a command line given to tmux as one string starts with whatever ran first
/// (`exec env … tde …`), so neither is one, even with a mark an older tde left on it.
pub(crate) fn marked_panes(list: &str, exe: &str, word: &str) -> Vec<Marked> {
    marked_of(
        list.lines().filter_map(|l| {
            let mut f = l.splitn(4, '\t');
            Some((f.next()?, f.next()?, f.next()?, f.next()?))
        }),
        exe,
        word,
    )
}

/// [`marked_panes`] of rows already split into (id, mark, command, start command).
fn marked_of<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a str)>,
    exe: &str,
    word: &str,
) -> Vec<Marked> {
    let word = format!(" {word}");
    rows.filter(|(_, mark, cmd, start)| {
        let program = start.strip_prefix('"').unwrap_or(start);
        // A pane tmux has just forked reports `tmux` until the program execs:
        // a second command right after the first must still find it.
        !mark.is_empty()
            && (*cmd == "tde" || *cmd == "tmux")
            && program.starts_with(exe)
            && start.contains(&word)
    })
    .map(|(id, mark, ..)| Marked {
        id: id.to_owned(),
        value: mark.to_owned(),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    /// `tde context` and `tde status --follow` undim their own pane only inside
    /// tmux and only with `ui.undim_sidebars` on.
    /// Only a pane opened to be kept undimmed carries the mark: a command's pane,
    /// the pager or the nav does not, so `tde context` run in one undims itself.
    #[test]
    fn only_an_undimmed_open_carries_the_pane_mark() {
        let at = super::Split {
            side: tde_core::layout::Side::Right,
            size: 40,
            detached: true,
        };
        let argv = vec!["sh".to_owned()];
        let has_mark = |undimmed| {
            super::split_args("@1", at, &argv, "dev/context", undimmed)
                .iter()
                .any(|a| a.starts_with("TDE_PANE_MARK="))
        };
        assert!(has_mark(true));
        assert!(!has_mark(false));
        let a = super::split_args("@1", at, &argv, "dev/context", true);
        let i = a
            .iter()
            .position(|x| x == "TDE_PANE_MARK=dev/context")
            .expect("mark");
        assert_eq!(a[i - 1], "-e");
    }

    #[test]
    fn the_own_pane_is_undimmed_only_inside_tmux_and_when_on() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let inside: &[(&str, &str)] = &[("TMUX", "/private/sock,1,0"), ("TMUX_PANE", "%4")];
        assert_eq!(
            super::own_pane_to_undim(true, env(inside)),
            Some("%4".to_owned())
        );
        assert_eq!(super::own_pane_to_undim(false, env(inside)), None);
        // A pane tde opened: the opener keeps it undimmed, not the process in it.
        let opened: &[(&str, &str)] = &[
            ("TMUX", "/private/sock,1,0"),
            ("TMUX_PANE", "%4"),
            ("TDE_PANE_MARK", "dev/context"),
        ];
        assert_eq!(super::own_pane_to_undim(true, env(opened)), None);
        assert_eq!(
            super::own_pane_to_undim(true, env(&[("TMUX_PANE", "%4")])),
            None
        );
        assert_eq!(
            super::own_pane_to_undim(true, env(&[("TMUX", ""), ("TMUX_PANE", "%4")])),
            None
        );
        assert_eq!(
            super::own_pane_to_undim(true, env(&[("TMUX", "/s,1,0"), ("TMUX_PANE", "x")])),
            None
        );
    }

    #[test]
    fn the_other_sessions_active_windows_each_once() {
        // $1 holds @1 (inactive) and @2 (active); $2 holds @3; $3 is grouped
        // with $2 and shares @3.
        let list = "$1\t0\t@1\n$1\t1\t@2\n$2\t1\t@3\n$3\t1\t@3\n\n$4\t1\t\n";
        // From @1: not @2, its own session's active window.
        assert_eq!(super::other_sessions_windows_of(list, "@1"), ["@3"]);
        assert_eq!(super::other_sessions_windows_of(list, "@3"), ["@2"]);
        assert!(super::other_sessions_windows_of("", "@1").is_empty());
    }

    /// `--fill` reads every window's seen mark from one `list-windows`, each
    /// window once however many sessions share it.
    #[test]
    fn every_window_and_its_seen_mark_from_one_listing() {
        let rows = "@1\t1\n@2\t\n@1\t1\n@3\t0\n\n";
        assert_eq!(
            super::windows_seen_of(rows),
            [
                ("@1".to_owned(), true),
                ("@2".to_owned(), false),
                ("@3".to_owned(), false)
            ]
        );
    }

    /// Both marks of a nav from one `list-panes`, each read as [`marked_panes`]
    /// reads one.
    #[test]
    fn several_marks_from_one_listing() {
        let list = "%1\t1\t\ttde\t/old/tde nav\n%2\t\tdev/nav\ttde\t/new/tde nav\n\
                    %3\t1\t\tzsh\t/new/tde nav\n%4\t\t\ttde\t/new/tde nav\n";
        let ids = |marks: Vec<super::Marked>| marks.into_iter().map(|m| m.id).collect::<Vec<_>>();
        let mut both = super::marked_panes_many(list, 2, "", "nav").into_iter();
        assert_eq!(ids(both.next().expect("first")), ["%1"]);
        assert_eq!(ids(both.next().expect("second")), ["%2"]);
        assert!(both.next().is_none());
    }

    /// `nav.every_window` counts a nav from any tde build as a nav; a toggle only
    /// its own build's, as before.
    #[test]
    fn a_nav_from_another_build_counts_only_when_any_build_does() {
        let list = "%1\t1\ttde\t/old/tde --config c nav\n%2\t\ttde\t/new/tde nav\n\
                    %3\t1\tzsh\t/new/tde nav\n";
        let ids = |exe| {
            super::marked_panes(list, exe, "nav")
                .into_iter()
                .map(|m| m.id)
                .collect::<Vec<_>>()
        };
        assert!(ids("/new/tde").is_empty());
        assert_eq!(ids(""), ["%1"]);
    }

    /// A window the multiplexer is not showing is told apart from a failure, also
    /// under the context the callers add.
    #[test]
    fn not_shown_survives_context() {
        let e = anyhow::Error::new(super::NotShown("@3".to_owned()))
            .context("rex gave a size of 0 in @3")
            .context("opening a nav");
        assert!(e.downcast_ref::<super::NotShown>().is_some());
        assert!(
            anyhow::anyhow!("other")
                .downcast_ref::<super::NotShown>()
                .is_none()
        );
    }

    /// tde's control session is no user's: its windows are left out by its mark,
    /// and by its name where the mark is not set.
    #[test]
    fn the_control_session_is_left_out_of_window_lists() {
        let list = "\tapi\t@1\n1\t_tde\t@2\n\t_tde\t@3\n\tweb\t@4\n";
        assert_eq!(super::user_rows(list), "@1\n@4\n");
        assert!(super::with_control("#{window_id}").starts_with("#{@tde-control}\t"));
    }

    use super::*;

    #[test]
    fn a_window_size_is_two_numbers_or_nothing() {
        assert_eq!(parse_size("180 48\n"), Some((180, 48)));
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("180"), None);
        assert_eq!(parse_size("wide 48"), None);
        assert_eq!(parse_size("180 48 2"), None);
    }

    #[test]
    fn the_client_names_the_window_over_the_pane() {
        let q = |c, p| window_query(c, p).join(" ");
        assert_eq!(
            q(Some("/dev/pts/3"), Some("%0")),
            "display-message -p -c /dev/pts/3 #{window_id}"
        );
        assert_eq!(q(None, Some("%0")), "display-message -p -t %0 #{window_id}");
        assert_eq!(q(None, None), "display-message -p #{window_id}");
    }

    #[test]
    fn a_pane_spans_an_edge_only_along_the_whole_of_it() {
        // A full-height pane on the left, as `nav --toggle` opens it.
        let left = parse_edges("1 0 1 1\n").expect("edges");
        assert!(spans_edge(left, Side::Left));
        assert!(!spans_edge(left, Side::Right));
        assert!(
            !spans_edge(left, Side::Top),
            "touches the top, not across it"
        );
        // Left of a bar: it stops above the bottom edge.
        assert!(!spans_edge([true, false, true, false], Side::Left));
        assert!(spans_edge([false, true, true, true], Side::Right));
        assert!(spans_edge([true, true, false, true], Side::Bottom));
        assert_eq!(parse_edges(""), None);
        assert_eq!(parse_edges("1 0 1"), None);
        assert_eq!(parse_edges("1 0 1 2"), None);
        assert_eq!(parse_edges("1 0 1 1 0"), None);
    }

    #[test]
    fn only_a_marked_pane_still_running_tde_is_one_tde_opened() {
        let exe = "/path/to/bin/tde";
        let list = "%0\t1\tzsh\t\n\
                    %1\t1\ttde\t/path/to/bin/tde --config /path/to/c.yaml nav\n\
                    %2\t\ttde\t/path/to/bin/tde --config /path/to/c.yaml nav\n\
                    %3\t\tsleep\t\n\
                    %4\t1\ttde\t\n\
                    %5\tdev/status\ttde\t/path/to/bin/tde --config /path/to/c.yaml status --line --follow\n\
                    %6\tdev/status\ttde\t\"exec env /path/to/bin/tde status --line --follow\"\n\
                    %7\tdev/nav\ttmux\t/path/to/bin/tde --config /path/to/c.yaml nav\n";
        // %4: a shell (empty start command) running a hand-started nav, with a mark
        // an older tde left: never one.
        let ids = |word| {
            marked_panes(list, exe, word)
                .into_iter()
                .map(|m| m.id)
                .collect::<Vec<_>>()
        };
        // %7: just forked, not yet exec'd: tmux names it `tmux` for a moment.
        assert_eq!(ids("nav"), ["%1", "%7"]);
        // %6: a command line run by hand that execs tde: started as `exec`, not tde.
        assert_eq!(ids("status"), ["%5"]);
        assert_eq!(marked_panes(list, exe, "status")[0].value, "dev/status");
        // Another binary's panes are not this one's.
        assert!(marked_panes(list, "/path/to/other/tde", "nav").is_empty());
    }
}
