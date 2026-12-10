//! Ticket sources: the commands of `tickets.sources[]` (story tde-ticket-sources).
//!
//! [`run_source`] runs one source for one id: argv only, never a shell, the id one
//! whole argument, standard input closed, and the child killed when it outlives the
//! source's `timeout`. On Unix the child leads its own process group and the whole
//! group is killed, so a script that runs `curl` without `exec` leaves nothing behind.
//! On Windows only the child itself is killed: a grandchild it started keeps running
//! until it ends on its own. A process that left the group (`setsid`, a daemon) is not
//! killed either; whatever it holds, tde stops waiting at the timeout and reports it. It is the one place outside [`crate::runner::SystemRunner`] that
//! starts a process, because a [`crate::Runner`] has no timeout.
//!
//! [`TicketWork`] is the sidebar's [`WorkItemSource`] over those commands. It infers
//! the id for a pane ([`tde_core::ticket::Inference`]), runs the sources when an id is
//! first asked for (in a background thread, so the sidebar never waits on one),
//! caches the result per source and id for `cache_ttl`, and keeps showing the last
//! good copy, marked stale, when a later run fails. `r` ([`WorkItemSource::refresh`])
//! forgets the cached copy of the id shown.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tde_core::config::resolve_config_path;
use tde_core::ticket::{
    Clues, IdOrigin, Inference, SourceConfig, Ticket, TicketError, TicketsConfig,
};
use tde_core::worktree::{BranchTemplate, PathTemplate};
use tde_core::{Anchor, Locus, TicketId, WorkItem, WorkItemSource};

/// The most a source may print, in bytes. More is an error, not a truncated ticket.
pub const MAX_OUTPUT: u64 = 4 * 1024 * 1024;

/// How often a running source is checked for having exited.
const POLL: Duration = Duration::from_millis(10);

/// How long a source's output may stay open after it exited, held by something it
/// started, before that is killed.
const LEFTOVER_GRACE: Duration = Duration::from_millis(500);

/// How long the readers get to end after a leftover is killed, at least.
const REAP: Duration = Duration::from_millis(100);

/// Why a source gave no ticket.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The command could not be started.
    #[error("{program}: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// Why.
        #[source]
        source: io::Error,
    },
    /// The command ran longer than its timeout and was killed.
    #[error("{program}: no answer after {after:?}, killed")]
    Timeout {
        /// The program.
        program: String,
        /// The timeout.
        after: Duration,
    },
    /// The command exited non-zero.
    #[error("{program} exited with {code}{stderr}", code = code.map_or_else(|| "a signal".to_owned(), |c| c.to_string()), stderr = if stderr.is_empty() { String::new() } else { format!(": {stderr}") })]
    Failed {
        /// The program.
        program: String,
        /// Its exit code, `None` when killed by a signal.
        code: Option<i32>,
        /// Its standard error, trimmed and cut to one line.
        stderr: String,
    },
    /// It printed more than [`MAX_OUTPUT`].
    #[error("{program}: printed more than {MAX_OUTPUT} bytes")]
    TooLarge {
        /// The program.
        program: String,
    },
    /// It printed something that is not a valid ticket.
    #[error("{program}: {source}")]
    Invalid {
        /// The program.
        program: String,
        /// What is wrong with it.
        #[source]
        source: TicketError,
    },
}

/// The program a source runs: a name on `PATH` as is, a path resolved like other
/// config paths (`~`, relative to the config file).
pub fn program(source: &SourceConfig, config_path: &Path) -> PathBuf {
    let c = &source.command;
    if c.starts_with('~') || c.contains('/') || c.contains(std::path::MAIN_SEPARATOR) {
        resolve_config_path(c, config_path)
    } else {
        PathBuf::from(c)
    }
}

/// Read `r` to its end on a thread: the first [`MAX_OUTPUT`] bytes, and whether there
/// was more. The rest is read and dropped, so a source that prints too much is not
/// stopped by a closed pipe (SIGPIPE) and reported as failed: it is too large.
pub(crate) fn drain(r: Option<impl Read + Send + 'static>) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut more = false;
        if let Some(mut r) = r {
            let _ = (&mut r).take(MAX_OUTPUT).read_to_end(&mut buf);
            more = io::copy(&mut r, &mut io::sink()).is_ok_and(|n| n > 0);
        }
        (buf, more)
    })
}

/// Start `cmd` as the leader of a new process group (Unix), so a timeout can kill
/// everything it started.
pub(crate) fn spawn_grouped(cmd: &mut Command) -> io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    cmd.spawn()
}

/// Kill `child` and, on Unix, its whole process group.
pub(crate) fn kill_all(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Run `source` for `id` and read its ticket. Argv only: the program, the source's
/// args, the id as one argument (or in place of a whole `{id}` argument). No shell
/// ever sees the id.
pub fn run_source(
    source: &SourceConfig,
    config_path: &Path,
    id: &TicketId,
) -> Result<Ticket, FetchError> {
    let prog = program(source, config_path);
    let name = prog.display().to_string();
    let mut child = spawn_grouped(
        Command::new(&prog)
            .args(source.argv(id))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|e| FetchError::Spawn {
        program: name.clone(),
        source: e,
    })?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let timeout = source.timeout.0;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() >= timeout => {
                // The group's pipes close with it and the readers end. They are not
                // joined, so a grandchild that left the group cannot hold this up.
                kill_all(&mut child);
                return Err(FetchError::Timeout {
                    program: name,
                    after: timeout,
                });
            }
            Ok(None) => thread::sleep(POLL),
            Err(e) => {
                kill_all(&mut child);
                return Err(FetchError::Spawn {
                    program: name,
                    source: e,
                });
            }
        }
    };
    // The child is gone. Readers still blocked after a grace period mean something
    // it started holds the pipes: kill its group (still populated, so its id is not
    // reused) so the readers end, instead of waiting on a leftover process.
    let deadline = start + timeout;
    let done = || out.is_finished() && err.is_finished();
    let wait_until = |until: Instant| {
        while !done() && Instant::now() < until {
            thread::sleep(POLL);
        }
    };
    wait_until((Instant::now() + LEFTOVER_GRACE).min(deadline));
    #[cfg(unix)]
    if !done()
        && let Ok(pid) = i32::try_from(child.id())
    {
        use nix::sys::signal::{Signal, killpg};
        let _ = killpg(nix::unistd::Pid::from_raw(pid), Signal::SIGKILL);
    }
    // Something outside the group (`setsid`, a daemon) can still hold them. Wait
    // no longer than the timeout, then give up on the output: the readers finish
    // detached whenever it lets go, and are never joined.
    wait_until(deadline.max(Instant::now() + REAP));
    if !done() {
        return Err(FetchError::Timeout {
            program: name,
            after: timeout,
        });
    }
    let (stdout, too_large) = out.join().unwrap_or_default();
    let (stderr, _) = err.join().unwrap_or_default();
    if too_large {
        return Err(FetchError::TooLarge { program: name });
    }
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let line = stderr.trim().lines().next().unwrap_or_default();
        return Err(FetchError::Failed {
            program: name,
            code: status.code(),
            stderr: line.chars().take(200).collect(),
        });
    }
    Ticket::from_source(&String::from_utf8_lossy(&stdout), id, source).map_err(|e| {
        FetchError::Invalid {
            program: name,
            source: e,
        }
    })
}

/// The config a [`TicketWork`] reads.
#[derive(Debug, Clone)]
pub struct TicketSetup {
    /// `tickets`.
    pub tickets: TicketsConfig,
    /// The config file, for relative `command` paths.
    pub config_path: PathBuf,
    /// `worktree.path`.
    pub path: PathTemplate,
    /// `worktree.branch`.
    pub branch: Option<BranchTemplate>,
    /// The home directory.
    pub home: PathBuf,
    /// Stored links, by worktree directory: the worktree records' `work_item`.
    pub links: HashMap<PathBuf, String>,
    /// Only this source (`--source`), else every source in order.
    pub only: Option<String>,
}

impl TicketSetup {
    fn sources(&self) -> impl Iterator<Item = &SourceConfig> {
        self.tickets
            .sources
            .iter()
            .filter(|s| self.only.as_ref().is_none_or(|o| *o == s.name))
    }

    /// The ticket id for `clues`, and where it came from. `clues.link` is filled in
    /// from the stored links when unset: the link of the worktree's directory or of
    /// the nearest directory above it, since a pane can stand in a subdirectory of
    /// the checkout it links.
    pub fn infer(&self, clues: &Clues<'_>) -> Option<(TicketId, IdOrigin)> {
        let link = clues.link.or_else(|| {
            clues
                .worktree
                .and_then(|w| w.ancestors().find_map(|a| self.links.get(a)))
                .map(String::as_str)
        });
        let inference = Inference {
            path: &self.path,
            branch: self.branch.as_ref(),
            patterns: &self.tickets.id_patterns,
            home: &self.home,
        };
        inference.infer(&Clues { link, ..*clues }).ok().flatten()
    }

    /// Run the sources in order for `id`, now, until one gives a ticket: the ticket
    /// and its source's name, or every source's error. No sources is an empty error
    /// list.
    pub fn fetch(&self, id: &TicketId) -> Result<(Ticket, String), Vec<(String, FetchError)>> {
        let mut errors = Vec::new();
        for s in self.sources() {
            match run_source(s, &self.config_path, id) {
                Ok(t) => return Ok((t, s.name.clone())),
                Err(e) => errors.push((s.name.clone(), e)),
            }
        }
        Err(errors)
    }
}

/// One source's last answer for one id.
#[derive(Debug, Clone)]
struct Entry {
    /// The last good ticket.
    ticket: Option<Ticket>,
    /// The last run's error, `None` when it succeeded.
    error: Option<String>,
    /// When it last ran; `None` forces a run (`r`).
    ran: Option<Instant>,
}

#[derive(Debug, Default)]
struct State {
    cache: HashMap<(String, TicketId), Entry>,
    running: HashSet<TicketId>,
    last: Option<TicketId>,
    changed: bool,
}

#[derive(Debug)]
struct Shared {
    setup: TicketSetup,
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run every source in order for `id`, up to the first that gives a ticket, and
    /// record each answer.
    fn run(&self, id: &TicketId) {
        for s in self.setup.sources() {
            let got = run_source(s, &self.setup.config_path, id);
            let mut st = self.lock();
            let e = st
                .cache
                .entry((s.name.clone(), id.clone()))
                .or_insert(Entry {
                    ticket: None,
                    error: None,
                    ran: None,
                });
            e.ran = Some(Instant::now());
            let ok = match got {
                Ok(t) => {
                    e.ticket = Some(t);
                    e.error = None;
                    true
                }
                Err(err) => {
                    e.error = Some(err.to_string());
                    false
                }
            };
            drop(st);
            if ok {
                break;
            }
        }
        let mut st = self.lock();
        st.running.remove(id);
        st.changed = true;
    }

    /// Whether `id` is due a run. Sources are walked in run order: one never run,
    /// forced (`r`) or older than its TTL makes it due; one that answered stops the
    /// walk; one that failed recently is passed over to the next.
    fn due(&self, st: &State, id: &TicketId, now: Instant) -> bool {
        for s in self.setup.sources() {
            let Some(e) = st.cache.get(&(s.name.clone(), id.clone())) else {
                return true;
            };
            let Some(ran) = e.ran else { return true };
            if now.duration_since(ran) >= s.cache_ttl.0 {
                return true;
            }
            if e.error.is_none() {
                return false;
            }
        }
        false
    }

    /// What to show for `id` now.
    fn item(&self, st: &State, id: &TicketId, origin: IdOrigin) -> WorkItem {
        let entries: Vec<(&SourceConfig, &Entry)> = self
            .setup
            .sources()
            .filter_map(|s| st.cache.get(&(s.name.clone(), id.clone())).map(|e| (s, e)))
            .collect();
        let best = entries
            .iter()
            .find(|(_, e)| e.ticket.is_some() && e.error.is_none())
            .or_else(|| entries.iter().find(|(_, e)| e.ticket.is_some()));
        let mut w = if let Some((_, e)) = best {
            let mut w = e
                .ticket
                .as_ref()
                .map(Ticket::to_work_item)
                .unwrap_or_default();
            w.stale.clone_from(&e.error);
            w
        } else {
            let errors: Vec<String> = entries
                .iter()
                .filter_map(|(s, e)| e.error.as_ref().map(|m| format!("{}: {m}", s.name)))
                .collect();
            let mut w = WorkItem {
                title: id.as_str().to_owned(),
                ..WorkItem::default()
            };
            if st.running.contains(id) {
                w.meta.push("loading".to_owned());
            } else if self.setup.sources().next().is_none() {
                w.stale = Some("no ticket source configured".to_owned());
            } else if !errors.is_empty() {
                w.stale = Some(errors.join("; "));
            }
            w
        };
        w.id = Some(id.as_str().to_owned());
        w.origin = Some(origin.label().to_owned());
        w
    }
}

/// The sidebar's ticket source. See the module docs.
#[derive(Debug, Clone)]
pub struct TicketWork {
    shared: Arc<Shared>,
    background: bool,
    pin: Option<Pin>,
}

/// What a sidebar pinned with `--ticket`, `--branch` or `--worktree` shows, instead
/// of the focused pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    /// One ticket id, given on the command line: never stored as a link.
    Ticket(TicketId),
    /// Where a pane would be: a branch, a worktree, or both.
    At(Locus),
}

impl TicketWork {
    /// A source over `setup` that runs commands in the background.
    pub fn new(setup: TicketSetup) -> Self {
        Self {
            shared: Arc::new(Shared {
                setup,
                state: Mutex::new(State::default()),
            }),
            background: true,
            pin: None,
        }
    }

    /// Run commands in the calling thread instead, for tests and one-shot use.
    #[must_use]
    pub const fn blocking(mut self) -> Self {
        self.background = false;
        self
    }

    /// Show `pin` whatever has focus.
    #[must_use]
    pub fn pinned(mut self, pin: Option<Pin>) -> Self {
        self.pin = pin;
        self
    }

    /// The setup it reads.
    pub fn setup(&self) -> &TicketSetup {
        &self.shared.setup
    }

    /// The cached ticket for `id`, as the sources last gave it: a good one first,
    /// then one a later run failed to refresh. Starts a fetch when the cache entry is
    /// due, by the sources' `cache_ttl`, as the sidebar does; in the background
    /// unless [`Self::blocking`].
    pub fn cached(&self, id: &TicketId) -> Option<Ticket> {
        self.cached_at(id).map(|(t, _)| t)
    }

    /// [`Self::cached`], with when its source last ran: what a pushed ticket of the
    /// same id is compared with, newest wins. `None` for an entry forced to run again.
    pub fn cached_at(&self, id: &TicketId) -> Option<(Ticket, Option<Instant>)> {
        self.get(id.clone(), IdOrigin::Argument);
        let st = self.shared.lock();
        let entries: Vec<&Entry> = self
            .shared
            .setup
            .sources()
            .filter_map(|s| st.cache.get(&(s.name.clone(), id.clone())))
            .collect();
        entries
            .iter()
            .find(|e| e.ticket.is_some() && e.error.is_none())
            .or_else(|| entries.iter().find(|e| e.ticket.is_some()))
            .and_then(|e| e.ticket.clone().map(|t| (t, e.ran)))
    }

    fn get(&self, id: TicketId, origin: IdOrigin) -> WorkItem {
        let now = Instant::now();
        let mut st = self.shared.lock();
        st.last = Some(id.clone());
        let start = self.shared.due(&st, &id, now)
            && !st.running.contains(&id)
            && self.shared.setup.sources().next().is_some();
        if start {
            st.running.insert(id.clone());
            drop(st);
            if self.background {
                let shared = Arc::clone(&self.shared);
                let id = id.clone();
                thread::spawn(move || shared.run(&id));
            } else {
                self.shared.run(&id);
            }
            st = self.shared.lock();
            if !self.background {
                st.changed = false;
            }
        }
        self.shared.item(&st, &id, origin)
    }
}

impl WorkItemSource for TicketWork {
    fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
        None
    }

    fn locate(&self, _anchors: &[Anchor], locus: &Locus) -> Option<WorkItem> {
        let (id, origin) = match &self.pin {
            Some(Pin::Ticket(id)) => (id.clone(), IdOrigin::Argument),
            Some(Pin::At(at)) => self.shared.setup.infer(&clues(at))?,
            None => self.shared.setup.infer(&clues(locus))?,
        };
        Some(self.get(id, origin))
    }

    fn refresh(&self) {
        let mut st = self.shared.lock();
        let Some(id) = st.last.clone() else { return };
        for ((_, i), e) in &mut st.cache {
            if *i == id {
                e.ran = None;
            }
        }
        st.changed = true;
    }

    fn changed(&self) -> bool {
        std::mem::take(&mut self.shared.lock().changed)
    }
}

fn clues(at: &Locus) -> Clues<'_> {
    Clues {
        argument: None,
        link: None,
        branch: at.branch.as_deref(),
        worktree: at.worktree.as_deref(),
    }
}

#[cfg(test)]
mod tests;
