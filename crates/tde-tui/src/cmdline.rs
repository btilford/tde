//! The command line (decision 22, P4): the line being typed, its completion and
//! history, the targets a command acts on, and `:send`'s send guard. The portal's
//! `:`, the nav's `:` and `tde cmd` all use it, with the one verb table of
//! [`tde_core::cmdline`].
//!
//! - `Tab` completes the word under the cursor: a verb, then its arguments (a mode, a
//!   lens, a target). Again moves to the next candidate.
//! - `↑` and `↓` walk the history, kept in tde's state directory ([`History`]).
//! - Completion shows at most [`max_rows`] rows: 6, or 3 in a narrow window.
//! - `:e` completes a path against the row's directory ([`files`]).
//!
//! `:send` sends to each target in turn, and right before each send it reads every
//! agent target again ([`crate::card::Expect`], the check the cards make): one that
//! was blocked when the line was typed is sent to only while it is still blocked on
//! the same message, since the same time; one that was not is sent to only while it
//! is still not blocked. One that changed is skipped and named in the result;
//! nothing is sent to it.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tde_core::cmdline::{self as table, GROUP_SPECS};
pub use tde_core::cmdline::{Arg, Line, ParseError, Surface, TargetSpec, VERBS, Verb, parse};
use tde_core::{Grouping, ItemId, MuxActions, Sort, State, Target};

use crate::card::{BlockedOn, Expect, Guard, Verdict};
use crate::entry::{Entry, RowKind};
use crate::keys::Key;

/// The history file under tde's state directory.
pub const HISTORY_FILE: &str = "cmd-history";

/// How many lines the history keeps: the oldest go first.
pub const HISTORY_CAP: usize = 500;

/// The most completion rows above the line in a window `width` columns wide: 6,
/// or 3 at 60 columns and narrower (the 50-column board).
pub const fn max_rows(width: usize) -> usize {
    if width <= 60 { 3 } else { 6 }
}

/// Something a command can act on: a session or agent row, or a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRow {
    /// What a send or switch goes to: the row (an agent's row types into its pane).
    pub target: Target,
    /// The session the row belongs to: what kill and rename act on.
    pub session: Option<Target>,
    /// The agent program, if it runs one.
    pub program: Option<String>,
    /// The host it is on.
    pub host: String,
    /// Its state.
    pub state: Option<State>,
    /// What its agent is asking, or its last message.
    pub message: Option<String>,
    /// When its state began, seconds since the Unix epoch.
    pub since: Option<i64>,
    /// The ask a send to it answers, while it is blocked: checked again right before
    /// the send.
    pub guard: Option<Guard>,
    /// Its agent, if it runs one tde knows of: read again right before a send.
    pub agent_id: Option<ItemId>,
}

impl TargetRow {
    /// The row of a session or agent entry; `None` for any other row, or a row from
    /// a host that is down.
    pub fn of(e: &Entry) -> Option<Self> {
        if e.cached() || !matches!(e.row, RowKind::Session | RowKind::Agent) {
            return None;
        }
        let guard = match (&e.agent, e.state) {
            (Some(a), Some(State::Blocked)) => Some(Guard {
                agent: a.clone(),
                message: e.message.clone(),
                since: e.agent_since,
            }),
            _ => None,
        };
        Some(Self {
            target: Target {
                id: e.id.clone(),
                name: e.name.clone(),
                path: e.path.clone(),
            },
            session: e.session.as_ref().map(|id| Target {
                id: id.clone(),
                name: e.name.clone(),
                path: e.path.clone(),
            }),
            program: e.agent.as_ref().and(e.program.clone()),
            host: e.host.to_string(),
            state: e.state,
            message: e.message.clone(),
            since: e.agent_since.or(e.changed_at),
            guard,
            agent_id: e.agent.clone(),
        })
    }

    /// A pane that runs no agent tde knows of, by its id.
    pub fn pane(id: ItemId, name: &str, host: &str) -> Self {
        Self {
            target: Target {
                id,
                name: name.to_owned(),
                path: None,
            },
            session: None,
            program: None,
            host: host.to_owned(),
            state: None,
            message: None,
            since: None,
            guard: None,
            agent_id: None,
        }
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.target.name
    }

    /// Whether it runs an agent.
    pub const fn agent(&self) -> bool {
        self.program.is_some()
    }

    /// What a send to it expects of its agent, checked again right before the send:
    /// still blocked on the same ask, or still not blocked. `None` for a row that
    /// runs no agent: it is sent to as typed.
    pub fn expect(&self) -> Option<Expect> {
        self.guard
            .clone()
            .map(Expect::Blocked)
            .or_else(|| self.agent_id.clone().map(Expect::Free))
    }
}

/// The targets of every session and agent row, each once: an agent's session row
/// and its own row (the Agents tab's) are the one target.
pub fn rows_of(entries: &[Entry]) -> Vec<TargetRow> {
    let mut seen: HashSet<&ItemId> = HashSet::new();
    let mut out: Vec<TargetRow> = Vec::new();
    for e in entries {
        let Some(r) = TargetRow::of(e) else {
            continue;
        };
        let key = e.agent.as_ref().or(e.session.as_ref()).unwrap_or(&e.id);
        if seen.insert(key) {
            out.push(r);
        }
    }
    out
}

/// What a command's targets are drawn from.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// Every session and agent.
    pub rows: Vec<TargetRow>,
    /// The selection, else the cursor's row (the portal's).
    pub selection: Vec<TargetRow>,
    /// The pane that had focus (`tde cmd`'s).
    pub focused: Option<TargetRow>,
}

impl Scope {
    /// The rows `spec` names.
    pub fn of(&self, spec: &TargetSpec) -> Vec<TargetRow> {
        match spec {
            TargetSpec::Selection => self.selection.clone(),
            TargetSpec::Focused => self.focused.iter().cloned().collect(),
            TargetSpec::Agents(st) => self
                .rows
                .iter()
                .filter(|r| r.agent() && st.is_none_or(|s| r.state == Some(s)))
                .cloned()
                .collect(),
            TargetSpec::Sessions(None) => self
                .rows
                .iter()
                .filter(|r| r.session.is_some())
                .cloned()
                .collect(),
            TargetSpec::Sessions(Some(n)) | TargetSpec::Named(n) => self
                .rows
                .iter()
                .filter(|r| r.name() == n)
                .cloned()
                .collect(),
        }
    }

    /// The rows `specs` name together, each once; with no spec, the surface's own:
    /// the selection, else the focused pane.
    ///
    /// # Errors
    /// A spec that names nothing, said as the line shows it.
    pub fn resolve(&self, specs: &[TargetSpec]) -> Result<Vec<TargetRow>, String> {
        let defaults;
        let specs = if specs.is_empty() {
            defaults = [if self.selection.is_empty() {
                TargetSpec::Focused
            } else {
                TargetSpec::Selection
            }];
            &defaults[..]
        } else {
            specs
        };
        let mut out: Vec<TargetRow> = Vec::new();
        for s in specs {
            let found = self.of(s);
            if found.is_empty() {
                return Err(match s {
                    TargetSpec::Focused => "no target: no pane had focus".to_owned(),
                    TargetSpec::Selection => "no target: nothing selected".to_owned(),
                    other => format!("{} names nothing here", other.shown()),
                });
            }
            for r in found {
                if !out.iter().any(|o| o.target.id == r.target.id) {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }
}

/// How a `:send` went: who it was sent to, who the send guard skipped and why, and
/// who the multiplexer refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sent {
    /// The targets it was sent to.
    pub sent: Vec<String>,
    /// The targets skipped, each with why: nothing was sent to them.
    pub skipped: Vec<(String, String)>,
    /// The targets the multiplexer refused, each with its error.
    pub failed: Vec<(String, String)>,
}

impl Sent {
    /// Whether every target was sent to.
    pub fn all_sent(&self) -> bool {
        self.skipped.is_empty() && self.failed.is_empty()
    }

    /// The result line: `sent to a, b · skipped c: it is asking something else now`.
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if self.sent.is_empty() {
            parts.push("nothing sent".to_owned());
        } else {
            parts.push(format!("sent to {}", self.sent.join(", ")));
        }
        for (who, why) in &self.skipped {
            parts.push(format!("skipped {who}: {why}"));
        }
        for (who, e) in &self.failed {
            parts.push(format!("not sent to {who}: {e}"));
        }
        parts.join(" · ")
    }
}

/// Why the send guard skipped a target, short: what the result line says after
/// its name.
fn skip_reason(v: &Verdict) -> String {
    match v {
        Verdict::Same => String::new(),
        Verdict::Moved(_) => "it is asking something else now".to_owned(),
        Verdict::Gone => "it is no longer blocked".to_owned(),
        Verdict::Failed(e) => e.clone(),
        Verdict::Late => "it did not read in time".to_owned(),
        Verdict::Asking(_) => "it is asking something now".to_owned(),
    }
}

/// How long the whole of one `:send` waits on its reads: once it is spent, each
/// agent not yet read is skipped as late. Each read alone waits at most
/// [`RECHECK`](crate::card::RECHECK), as a card's does.
pub const SEND_READS: Duration = Duration::from_secs(10);

/// Read `agent` through `read` on a worker, and wait at most `wait` for it. `None`
/// when it is late: the worker is left to finish and its answer is dropped.
fn read_within(read: &BlockedOn, agent: &ItemId, wait: Duration) -> Option<crate::card::Read> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (read, agent) = (std::sync::Arc::clone(read), agent.clone());
    std::thread::spawn(move || {
        let _ = tx.send(read(&agent));
    });
    rx.recv_timeout(wait).ok()
}

/// Send `text` then Enter to each target, in order. Right before each send, every
/// agent target is read again through `read`: one that was blocked is sent to only
/// while it is still blocked on the same message, since the same time, and one that
/// was not only while it is still not blocked. A row that fails the check is
/// skipped, and nothing is sent to it. Without `read`, no agent target is sent to.
///
/// A read that does not come back in time (a slow or hung status log) is a late
/// read, and the target is skipped like a card's: the line is never held longer than
/// [`SEND_READS`] by its reads, and no one read longer than a card's.
pub fn send_each<'a>(
    rows: impl IntoIterator<Item = (&'a Target, Option<Expect>)>,
    text: &str,
    read: Option<&BlockedOn>,
    mux: &mut dyn MuxActions,
) -> Sent {
    send_each_within(rows, text, read, mux, crate::card::RECHECK, SEND_READS)
}

/// [`send_each`] with its own deadlines: `each` for one read, `all` for every read
/// of the line together.
fn send_each_within<'a>(
    rows: impl IntoIterator<Item = (&'a Target, Option<Expect>)>,
    text: &str,
    read: Option<&BlockedOn>,
    mux: &mut dyn MuxActions,
    each: Duration,
    all: Duration,
) -> Sent {
    let started = Instant::now();
    let mut out = Sent::default();
    for (target, expect) in rows {
        if let Some(x) = expect {
            let v = match read {
                Some(read) => {
                    let wait = each.min(all.saturating_sub(started.elapsed()));
                    read_within(read, x.agent(), wait).map_or(Verdict::Late, |r| x.verdict(r))
                }
                None => Verdict::Failed("its state cannot be read again".to_owned()),
            };
            if v != Verdict::Same {
                out.skipped.push((target.name.clone(), skip_reason(&v)));
                continue;
            }
        }
        match mux.send(target, text) {
            Ok(()) => out.sent.push(target.name.clone()),
            Err(e) => out.failed.push((target.name.clone(), e.to_string())),
        }
    }
    out
}

/// [`send_each`] over target rows, each with what it expects of its agent.
pub fn send_rows(
    rows: &[TargetRow],
    text: &str,
    read: Option<&BlockedOn>,
    mux: &mut dyn MuxActions,
) -> Sent {
    send_each(
        rows.iter().map(|r| (&r.target, r.expect())),
        text,
        read,
        mux,
    )
}

/// The lines typed before, oldest first, shared by every surface and saved in
/// tde's state directory. A file that does not read is an empty history, never an
/// error that stops the line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    path: Option<PathBuf>,
    lines: Vec<String>,
    /// The file is there but did not read (not UTF-8, no permission): it is never
    /// overwritten, so what is in it is not lost.
    unreadable: bool,
}

impl History {
    /// The history in `path`, or an empty one.
    pub fn load(path: &Path) -> Self {
        let (lines, unreadable) = match std::fs::read_to_string(path) {
            Ok(t) => (
                t.lines()
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect(),
                false,
            ),
            // No file yet is an empty history; any other failure is a file to leave.
            Err(e) => (Vec::new(), e.kind() != io::ErrorKind::NotFound),
        };
        Self {
            path: Some(path.to_owned()),
            lines,
            unreadable,
        }
    }

    /// A history that is never saved (the sample data, tests).
    pub fn in_memory(lines: &[&str]) -> Self {
        Self {
            path: None,
            lines: lines.iter().map(|&l| l.to_owned()).collect(),
            unreadable: false,
        }
    }

    /// The lines, oldest first.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Add `line` as the newest and save: what another surface added since this one
    /// read the file is kept, the same line twice in a row is kept once, and only the
    /// newest [`HISTORY_CAP`] stay. A line is kept with its `:`, typed or not (the
    /// portal's and the nav's `:` opens the line, so it is never in their text): every
    /// surface reads the same line back.
    ///
    /// # Errors
    /// The file could not be written. The line is in this history either way.
    pub fn push(&mut self, line: &str) -> io::Result<()> {
        let body = line.trim().trim_start_matches(':').trim_start();
        if body.is_empty() || body.contains('\n') {
            return Ok(());
        }
        let line = format!(":{body}");
        let line = line.as_str();
        let Some(path) = self.path.clone() else {
            self.add(line);
            return Ok(());
        };
        let saved = self.save(&path, line);
        if saved.is_err() && self.lines.last().map(String::as_str) != Some(line) {
            self.add(line);
        }
        saved
    }

    /// Merge `line` into the file in `path`, under a lock on a file beside it: one
    /// save at a time across every tde process, so the read, the merge and the write
    /// cannot interleave and two lines saved together are both kept.
    fn save(&mut self, path: &Path, line: &str) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        let now = Self::load(path);
        self.unreadable = now.unreadable;
        if !now.unreadable {
            self.lines = now.lines;
        }
        self.add(line);
        if self.unreadable {
            return Err(io::Error::other(
                "the history file does not read, so it is left as it is",
            ));
        }
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        let mut text = self.lines.join("\n");
        text.push('\n');
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// `line` as the newest, once in a row, within the cap.
    fn add(&mut self, line: &str) {
        if self.lines.last().map(String::as_str) != Some(line) {
            self.lines.push(line.to_owned());
        }
        let over = self.lines.len().saturating_sub(HISTORY_CAP);
        self.lines.drain(..over);
    }
}

/// What completion knows of the surface: its verbs, the words their arguments
/// take, and the targets.
#[derive(Debug, Clone)]
pub struct Ctx {
    /// The surface the line is typed on.
    pub surface: Surface,
    /// The portal's modes, as `:mode` takes them, with what each shows.
    pub modes: Vec<(String, String)>,
    /// The nav's lenses, with what each groups by.
    pub lenses: Vec<(String, String)>,
    /// Your actions (`actions:`), with what each runs, for `:run`.
    pub actions: Vec<(String, String)>,
    /// The targets.
    pub scope: Scope,
    /// Now, in seconds since the Unix epoch, for ages.
    pub now: i64,
    /// The row `:e` opens a file in: the cursor's row. `None` where `:e` is not
    /// typed, or there is no row.
    pub edit: Option<EditRow>,
    /// `$HOME`, what `~` stands for in a path.
    pub home: Option<PathBuf>,
    /// Where path completion reads directories from.
    pub files: files::Files,
    /// The last directory path completion read, shared by the frames of one line.
    pub listings: files::Listings,
}

/// The row `:e` opens a file in, by its name and directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditRow {
    /// Its name, for what the line says.
    pub name: String,
    /// Its directory; `None` for a host, or an agent with no working directory.
    pub dir: Option<PathBuf>,
}

impl Ctx {
    /// A context with no targets and no lenses, on `surface`.
    pub fn new(surface: Surface, now: i64) -> Self {
        Self {
            surface,
            modes: crate::mode::Mode::ALL
                .iter()
                .map(|m| (m.label().to_ascii_lowercase(), m.about().to_owned()))
                .collect(),
            lenses: Vec::new(),
            actions: Vec::new(),
            scope: Scope::default(),
            now,
            edit: None,
            home: files::home(),
            files: files::Files::Disk,
            listings: files::Listings::default(),
        }
    }
}

/// One completion row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cand {
    /// A verb.
    Verb(&'static Verb),
    /// A word an argument takes (a mode, a lens, a target group), with what it is.
    Word {
        /// The word.
        text: String,
        /// What it is.
        about: String,
    },
    /// A target the line acts on, or one `@name` completes to.
    Target(Box<TargetRow>),
    /// A path `:e` completes to: a directory ends in `/`.
    Path(files::Entry),
}

impl Cand {
    /// What `Tab` puts in the line for it.
    fn text(&self) -> String {
        match self {
            Self::Verb(v) => v.name.to_owned(),
            Self::Word { text, .. } => text.clone(),
            Self::Target(r) => format!("@{}", r.name()),
            Self::Path(p) => p.text.clone(),
        }
    }
}

/// What completion shows over the line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    /// The line over the rows: `@agents:blocked · the agents this sends to`.
    pub header: Option<String>,
    /// The rows, all of them; the view shows [`max_rows`].
    pub cands: Vec<Cand>,
    /// Whether the rows are what the line acts on (targets) rather than words `Tab`
    /// completes.
    pub acts_on: bool,
    /// The line under the rows: what `⏎` does.
    pub preview: Option<String>,
    /// `preview` in fewer words, for a window too narrow for it.
    pub preview_short: Option<String>,
    /// The count at the right of the line: `2 targets`.
    pub count: Option<String>,
    /// An error to show instead: the verb is unknown, a target names nothing.
    pub problem: Option<String>,
    /// Where the word `Tab` replaces starts, in bytes of the line.
    from: usize,
}

impl Completion {
    /// Whether there is anything to draw over the line.
    pub fn is_empty(&self) -> bool {
        self.header.is_none()
            && self.cands.is_empty()
            && self.preview.is_none()
            && self.problem.is_none()
    }
}

/// `n` targets, said as the preview does: the name of one, `both`, `all 3`.
fn whom(rows: &[TargetRow]) -> String {
    match rows {
        [one] => one.name().to_owned(),
        [_, _] => "both".to_owned(),
        many => format!("all {}", many.len()),
    }
}

/// What the send guard checks again right before a send to `rows`, said as the end
/// of the preview's sentence: `still blocked` for blocked agents, `still not
/// blocked` for the others (a working or idle agent), `unchanged` for a mix.
/// `None` when no row runs an agent: it is sent to as typed.
fn rechecked(rows: &[TargetRow]) -> Option<&'static str> {
    let blocked = rows.iter().filter(|r| r.guard.is_some()).count();
    let free = rows
        .iter()
        .filter(|r| r.guard.is_none() && r.agent_id.is_some())
        .count();
    match (blocked, free) {
        (0, 0) => None,
        (_, 0) => Some("still blocked"),
        (0, _) => Some("still not blocked"),
        _ => Some("unchanged"),
    }
}

/// What `⏎` does for a line that names its targets.
fn preview(verb: &Verb, rows: &[TargetRow], text: &str) -> Option<String> {
    let recheck = rechecked(rows);
    Some(match verb.name {
        "send" if text.is_empty() => return None,
        "send" if recheck.is_some() && rows.len() > 1 => format!(
            "send \"{text}\" to {}? ⏎ sends to each after the send guard checks it is {}",
            whom(rows),
            recheck.unwrap_or_default()
        ),
        "send" if recheck.is_some() => format!(
            "send \"{text}\" to {}? ⏎ sends it after the send guard checks it is {}",
            whom(rows),
            recheck.unwrap_or_default()
        ),
        "send" => format!("send \"{text}\" to {}? ⏎ sends it", whom(rows)),
        "kill" => format!("kill {}? ⏎ kills, and cannot be undone", whom(rows)),
        "rename" if text.is_empty() => return None,
        "rename" => format!("rename {} to {text}? ⏎ renames it", whom(rows)),
        "switch" => format!("switch to {}? ⏎ switches", whom(rows)),
        "yank" => format!("copy the path of {}? ⏎ copies", whom(rows)),
        _ => return None,
    })
}

/// [`preview`] in fewer words, where it has a long sentence to shorten: the send
/// guard's.
fn preview_short(verb: &Verb, rows: &[TargetRow], text: &str) -> Option<String> {
    (verb.name == "send" && rechecked(rows).is_some() && !text.is_empty()).then(|| {
        let again = if rows.len() > 1 { "each" } else { "it" };
        format!(
            "send \"{text}\" to {}? ⏎ sends · rechecks {again}",
            whom(rows)
        )
    })
}

/// The header over the target rows: the spec typed, and what it names.
fn header(verb: &Verb, specs: &[TargetSpec], surface: Surface) -> String {
    let spec = match specs {
        [] if surface == Surface::Cmd => TargetSpec::Focused.shown(),
        [] => TargetSpec::Selection.shown(),
        [one] => one.shown(),
        many => many
            .iter()
            .map(TargetSpec::shown)
            .collect::<Vec<_>>()
            .join(" "),
    };
    let what = match verb.name {
        "send" => "the agents this target sends to",
        "kill" => "the sessions this kills",
        "rename" => "the session this renames",
        "switch" => "where this switches to",
        "yank" => "the paths this copies",
        _ => "what this acts on",
    };
    format!("{spec} · {what}")
}

/// Where the last word of `text` starts: just past its last whitespace, which may be
/// more than one byte (a no-break space is two, an ideographic space three).
fn after_last_space(text: &str) -> Option<usize> {
    text.char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, c)| i + c.len_utf8())
}

/// Where the path of an `:e` line starts: past the verb and the space after it, and
/// past a quote opened there. The whole of it is the path being typed, spaces
/// (and no-break spaces) included: `:e my no` completes `my notes.md`, `:e "my no`
/// the same, as `Line::path` reads them.
fn path_from(text: &str) -> usize {
    let t = text.trim_start();
    let t = t.strip_prefix(':').unwrap_or(t).trim_start();
    let tail = t
        .find(char::is_whitespace)
        .map_or("", |i| t[i..].trim_start());
    let from = text.len() - tail.len();
    from + usize::from(tail.starts_with(['"', '\'']))
}

/// What to show over `text`, the line typed (with or without its `:`).
pub fn complete(text: &str, ctx: &Ctx) -> Completion {
    let lead = text.len() - text.trim_start().len();
    let body = &text[lead..];
    let colon = usize::from(body.starts_with(':'));
    let body = &body[colon..];
    let at = lead + colon;
    // The verb is still being typed.
    // Nothing typed yet: the one-line input alone. `Tab` lists the verbs.
    if text.trim().is_empty() {
        return Completion::default();
    }
    if !body.contains(char::is_whitespace) {
        let cands: Vec<Cand> = table::matching(ctx.surface, body)
            .into_iter()
            .map(Cand::Verb)
            .collect();
        let problem =
            (cands.is_empty() && !body.is_empty()).then(|| format!("unknown command :{body}"));
        // The verb replaces what is typed after the `:`, if one was typed.
        return Completion {
            cands,
            problem,
            from: at,
            ..Completion::default()
        };
    }
    let line = match parse(ctx.surface, text) {
        Ok(Some(l)) => l,
        Ok(None) => return Completion::default(),
        // A quote still open is the text being typed: complete what reads so far.
        Err(ParseError::Quote(_)) => match parse(ctx.surface, &format!("{text}\"")) {
            Ok(Some(l)) => l,
            _ => return Completion::default(),
        },
        Err(e) => {
            return Completion {
                problem: Some(e.to_string()),
                ..Completion::default()
            };
        }
    };
    // The word under the cursor: after the last space, unless the line ends in one.
    let word_from = after_last_space(text).unwrap_or(at);
    let word = &text[word_from..];
    let pick = |words: Vec<(String, String)>| -> Vec<Cand> {
        words
            .into_iter()
            .filter(|(w, _)| w.starts_with(word))
            .map(|(text, about)| Cand::Word { text, about })
            .collect()
    };
    let simple = |cands: Vec<Cand>| Completion {
        cands,
        from: word_from,
        ..Completion::default()
    };
    match line.verb.arg {
        Arg::Mode => simple(pick(ctx.modes.clone())),
        Arg::Lens => simple(pick(ctx.lenses.clone())),
        Arg::Action => simple(pick(ctx.actions.clone())),
        Arg::Group => simple(pick(
            Grouping::ALL
                .iter()
                .map(|g| (g.label().to_owned(), "group History".to_owned()))
                .collect(),
        )),
        Arg::Sort => simple(pick(
            Sort::ALL
                .iter()
                .map(|s| (s.label().to_owned(), "sort History".to_owned()))
                .collect(),
        )),
        a if a.takes_targets() => targets(&line, word, word_from, ctx),
        Arg::Path => {
            let from = path_from(text);
            paths(&text[from..], from, ctx)
        }
        _ => Completion::default(),
    }
}

/// Completion for `:e`: the entries of the directory the path typed so far names,
/// under the row's directory, that match what follows its last `/`.
fn paths(word: &str, from: usize, ctx: &Ctx) -> Completion {
    let problem = |p: String| Completion {
        problem: Some(p),
        ..Completion::default()
    };
    let Some(row) = &ctx.edit else {
        return problem("no row here to open a file in".to_owned());
    };
    let Some(dir) = &row.dir else {
        return problem(format!("{} has no directory", row.name));
    };
    let l = files::complete(word, dir, ctx.home.as_deref(), ctx.files, &ctx.listings);
    if let Some(p) = l.problem {
        return problem(p);
    }
    // No header: six rows, `N more` and the rules fill the line's ten. The count
    // says how many match, or that a huge directory was read only so far.
    let count = match l.entries.len() {
        _ if l.capped => format!("first {} read", files::READ_CAP),
        1 => "1 match".to_owned(),
        n => format!("{n} matches"),
    };
    Completion {
        count: Some(count),
        cands: l.entries.into_iter().map(Cand::Path).collect(),
        from,
        ..Completion::default()
    }
}

/// Completion for a verb that takes targets: the `@…` word being typed, or, once a
/// space ends the targets, the rows they name with what `⏎` would do.
fn targets(line: &Line, word: &str, from: usize, ctx: &Ctx) -> Completion {
    let (specs, text) = line.targets_and_text();
    if word.starts_with('@') && text.is_empty() {
        let mut cands: Vec<Cand> = GROUP_SPECS
            .iter()
            .filter(|g| g.starts_with(word))
            .filter_map(|g| {
                let s = TargetSpec::parse(g)?;
                let n = ctx.scope.of(&s).len();
                (n > 0).then(|| Cand::Word {
                    text: (*g).to_owned(),
                    about: format!("{} · {}", s.about(), plural(n, "target")),
                })
            })
            .collect();
        let named = &word[1..];
        cands.extend(
            ctx.scope
                .rows
                .iter()
                .filter(|r| r.name().starts_with(named))
                .cloned()
                .map(|r| Cand::Target(Box::new(r))),
        );
        return Completion {
            cands,
            from,
            ..Completion::default()
        };
    }
    match ctx.scope.resolve(&specs) {
        Ok(rows) => Completion {
            header: Some(header(line.verb, &specs, ctx.surface)),
            preview: preview(line.verb, &rows, &text),
            preview_short: preview_short(line.verb, &rows, &text),
            count: Some(plural(rows.len(), "target")),
            cands: rows
                .into_iter()
                .map(|r| Cand::Target(Box::new(r)))
                .collect(),
            acts_on: true,
            ..Completion::default()
        },
        Err(e) => Completion {
            problem: Some(e),
            ..Completion::default()
        },
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// What a key did to the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Still typing.
    Continue,
    /// `⏎`: run this line.
    Submit(String),
    /// `Esc`: cancelled.
    Cancel,
}

/// The line being typed, with its place in the history and in the completion rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineEdit {
    text: String,
    /// The history line shown, counted from the newest (0).
    back: Option<usize>,
    /// The line typed before `↑` went into the history.
    draft: String,
    /// The completion row `Tab` last put in the line.
    pick: Option<usize>,
}

impl LineEdit {
    /// An empty line.
    pub fn new() -> Self {
        Self::default()
    }

    /// A line that starts with `text`.
    pub fn with(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }

    /// The line as typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The completion row `Tab` picked, if any.
    pub const fn picked(&self) -> Option<usize> {
        self.pick
    }

    /// Add pasted text, on one line.
    pub fn paste(&mut self, text: &str) {
        let (clean, _) = crate::card::clean_paste(text);
        self.text.push_str(&clean);
        self.pick = None;
        self.back = None;
    }

    /// Take a key: edit the line, complete, walk the history, run or cancel.
    pub fn key(&mut self, key: Key, history: &History, ctx: &Ctx) -> Edit {
        match key {
            Key::Esc | Key::Ctrl('c') => return Edit::Cancel,
            Key::Enter => return Edit::Submit(self.text.trim().to_owned()),
            Key::Tab => self.tab(ctx, true),
            Key::BackTab => self.tab(ctx, false),
            Key::Up | Key::Ctrl('p') => self.walk(history, true, ctx.surface),
            Key::Down | Key::Ctrl('n') => self.walk(history, false, ctx.surface),
            Key::Backspace => {
                self.text.pop();
                self.typed();
            }
            Key::Ctrl('u') => {
                self.text.clear();
                self.typed();
            }
            Key::Ctrl('w') => {
                let t = self.text.trim_end();
                let cut = after_last_space(t).unwrap_or(0);
                self.text.truncate(cut);
                self.typed();
            }
            Key::Char(c) => {
                self.text.push(c);
                self.typed();
            }
            _ => {}
        }
        Edit::Continue
    }

    fn typed(&mut self) {
        self.pick = None;
        self.back = None;
    }

    /// `Tab`: put the next (or previous) completion row's word in the line. The rows
    /// are worked out from the line as it was before the first `Tab`, so pressing it
    /// again cycles rather than narrowing to the word just put in.
    fn tab(&mut self, ctx: &Ctx, forward: bool) {
        let base = match self.pick {
            Some(_) => self.draft.clone(),
            None if self.text.trim().is_empty() => ":".to_owned(),
            None => self.text.clone(),
        };
        let c = complete(&base, ctx);
        if c.acts_on || c.cands.is_empty() {
            return;
        }
        let n = c.cands.len();
        let next = match (self.pick, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        let mut word = c.cands[next].text();
        // A single candidate, or a verb, is done: a space to type what comes next.
        // Not after a path: a directory goes on, and `:e` takes one path.
        if (n == 1 || matches!(c.cands[next], Cand::Verb(_)))
            && !matches!(c.cands[next], Cand::Path(_))
        {
            word.push(' ');
        }
        let from = c.from.min(base.len());
        self.draft = base.clone();
        self.text = format!("{}{word}", &base[..from]);
        self.pick = (n > 1).then_some(next);
        if self.pick.is_none() {
            self.draft.clear();
        }
        self.back = None;
    }

    /// `↑` (older) and `↓` (newer) through the history; past the newest is the line
    /// that was being typed.
    /// A line comes back as `surface` types it: the portal's and the nav's prompt
    /// opened with `:` already, so the line's own `:` is left off there.
    fn walk(&mut self, history: &History, older: bool, surface: Surface) {
        let lines = history.lines();
        if lines.is_empty() {
            return;
        }
        let next = match (self.back, older) {
            (None, true) => {
                self.draft = self.text.clone();
                Some(0)
            }
            (None, false) => None,
            (Some(i), true) => Some((i + 1).min(lines.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        self.back = next;
        self.pick = None;
        self.text = match next {
            Some(i) => {
                let line = lines[lines.len() - 1 - i].as_str();
                match surface {
                    Surface::Cmd => line.to_owned(),
                    _ => line.trim_start_matches(':').to_owned(),
                }
            }
            None => std::mem::take(&mut self.draft),
        };
    }
}

/// What a command run from the line came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    /// Its output, short: the caller has opened a pane for anything long.
    pub output: Vec<String>,
    /// It failed, or skipped a target.
    pub problem: bool,
    /// The line closes after it (`:q`, a switch, a popup that takes over).
    pub close: bool,
}

impl Ran {
    /// One line of output.
    pub fn said(line: impl Into<String>, problem: bool) -> Self {
        Self {
            output: vec![line.into()],
            problem,
            close: false,
        }
    }
}

/// Carries out a line: `tde cmd`'s verbs, through the multiplexer.
pub trait Exec {
    /// Run `line` against `scope`.
    fn run_line(&mut self, line: &Line, scope: &Scope) -> Ran;
    /// Take in what its workers read since the last call (the targets, say) into
    /// `cmd`. Never waits. Returns whether anything changed, so the line redraws.
    fn pump(&mut self, cmd: &mut CmdLine) -> bool {
        let _ = cmd;
        false
    }
}

/// `tde cmd`'s state: the line, its history and completion, and what the last
/// command said.
#[derive(Debug, Clone)]
pub struct CmdLine {
    /// The line being typed.
    pub edit: LineEdit,
    /// The history.
    pub history: History,
    /// What completion knows.
    pub ctx: Ctx,
    /// What the last command said, until the next key types.
    pub said: crate::cmdline_view::Said,
    /// Since when the targets have been loading, while they are: the line takes
    /// keys at once and its target rows fill in when they arrive.
    pub loading: Option<std::time::Instant>,
}

impl CmdLine {
    /// An empty line on `ctx`, with `history`.
    pub fn new(ctx: Ctx, history: History) -> Self {
        Self {
            edit: LineEdit::new(),
            history,
            ctx,
            said: crate::cmdline_view::Said::default(),
            loading: None,
        }
    }

    /// What completion shows, with `spin` (the spinner's frame) where the targets
    /// go while they are still loading: on the line's right, and over it in place
    /// of the rows (or of "names nothing") once a target is typed.
    pub fn completion_spinning(&self, spin: &str) -> Completion {
        let mut comp = self.completion();
        if self.loading.is_none() {
            return comp;
        }
        if comp.count.is_none() {
            comp.count = Some(format!("sessions {spin}"));
        }
        let unread = |p: &str| p.contains("names nothing") || p.starts_with("no target");
        if comp.problem.as_deref().is_some_and(unread) {
            comp.problem = None;
        }
        // Past the verb, with no rows yet: the targets are what is missing.
        let past_verb = self.edit.text().trim_start().contains(char::is_whitespace);
        if past_verb && comp.cands.is_empty() && comp.problem.is_none() {
            comp.header = Some(format!("{spin} reading the sessions…"));
        }
        comp
    }

    /// What completion shows for the line as it stands.
    pub fn completion(&self) -> Completion {
        complete(self.edit.text(), &self.ctx)
    }

    /// Take a key. `false` when the line closes: `Esc`, `⏎` on an empty line, or a
    /// command that closes it.
    pub fn key(&mut self, key: Key, exec: &mut dyn Exec) -> bool {
        if matches!(key, Key::Char(_) | Key::Backspace | Key::Ctrl('u')) {
            self.said = crate::cmdline_view::Said::default();
        }
        match self.edit.key(key, &self.history, &self.ctx) {
            Edit::Continue => true,
            Edit::Cancel => false,
            Edit::Submit(line) if line.trim_start_matches(':').trim().is_empty() => false,
            Edit::Submit(text) => {
                let parsed = parse(self.ctx.surface, &text);
                // A line that reads goes into the history, run or not: `↑` brings it
                // back to fix.
                if !matches!(parsed, Err(ParseError::Unknown(_))) {
                    let _ = self.history.push(&text);
                }
                let ran = match parsed {
                    Ok(Some(line)) => exec.run_line(&line, &self.ctx.scope),
                    Ok(None) => return false,
                    Err(e) => Ran::said(e.to_string(), true),
                };
                self.edit = LineEdit::new();
                self.said = crate::cmdline_view::Said {
                    output: ran.output,
                    problem: ran.problem,
                };
                !ran.close
            }
        }
    }

    /// A paste, into the line.
    pub fn paste(&mut self, text: &str) {
        self.edit.paste(text);
    }
}

pub mod files;

#[cfg(test)]
mod tests;
