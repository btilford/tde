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
//!
//! With a [`Remote`] ([`TicketWork::remote`]: the daemon, in a surface) it asks that
//! first and runs nothing itself while the remote answers: the daemon holds the one
//! [`TicketWork`] that runs the commands, by the same rules, for every surface. When
//! the remote does not answer, the sources run here as above.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tde_core::config::resolve_config_path;
use tde_core::ticket::{
    Clues, IdOrigin, Inference, ListedTicket, SourceConfig, Ticket, TicketError, TicketsConfig,
    WriteRequest, read_list,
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

/// How often a one-shot surface asks the remote again while a source runs there.
const REMOTE_POLL: Duration = Duration::from_millis(50);

/// How long past the sources' timeouts a one-shot surface waits on the remote.
const REMOTE_SLACK: Duration = Duration::from_secs(1);

/// The least time between two runs of a source that failed, whatever its
/// `cache_ttl`: a failing source asked for again and again (a `cache_ttl` of 0, a
/// surface re-reading on every change) runs at most this often.
pub const FAILURE_FLOOR: Duration = Duration::from_secs(5);

/// The reason a ticket shows when no source is configured. A surface whose daemon
/// answers with it, while it has sources of its own (another `--config`), runs
/// them itself.
pub const NO_SOURCE: &str = "no ticket source configured";

/// Why a source gave no ticket.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The directory it was to run in is missing or is not a directory.
    #[error("cwd {}: {why}", cwd.display())]
    Cwd {
        /// The directory.
        cwd: PathBuf,
        /// What is wrong with it.
        why: String,
    },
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
    /// A write was asked of a source that has no `write` command.
    #[error("{name}: has no write command, so it is read-only")]
    ReadOnly {
        /// The source's name.
        name: String,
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
    resolve(&source.command, config_path)
}

/// A program as config names it: a name on `PATH` as is, a path resolved like other
/// config paths.
fn resolve(c: &str, config_path: &Path) -> PathBuf {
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
/// ever sees the id. It runs in this process's directory.
pub fn run_source(
    source: &SourceConfig,
    config_path: &Path,
    id: &TicketId,
) -> Result<Ticket, FetchError> {
    run_source_in(source, config_path, id, None)
}

/// [`run_source`] in `cwd`, when given: the directory of the surface it runs for,
/// as the daemon runs it, since a source may read where it runs (`gh issue view`
/// finds its repository there).
pub fn run_source_in(
    source: &SourceConfig,
    config_path: &Path,
    id: &TicketId,
    cwd: Option<&Path>,
) -> Result<Ticket, FetchError> {
    if let Some(dir) = cwd {
        // Checked first: a spawn that fails in a missing directory says only that
        // the program was not found, which names the wrong thing.
        let why = match std::fs::metadata(dir) {
            Ok(m) if m.is_dir() => None,
            Ok(_) => Some("not a directory".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some("no such directory".to_owned()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = why {
            return Err(FetchError::Cwd {
                cwd: dir.to_owned(),
                why,
            });
        }
    }
    let stdout = run_argv(
        &program(source, config_path),
        &source.argv(id),
        source.timeout.0,
        cwd,
        &source.env(),
        None,
    )?;
    Ticket::from_source(&String::from_utf8_lossy(&stdout.1), id, source).map_err(|e| {
        FetchError::Invalid {
            program: stdout.0,
            source: e,
        }
    })
}

/// Run `source`'s list command, in this process's directory, and read its work
/// items: the ones that are valid, and why each other one was skipped. A source
/// with no `list` lists nothing.
pub fn run_list(
    source: &SourceConfig,
    config_path: &Path,
) -> Result<(Vec<ListedTicket>, Vec<String>), FetchError> {
    let Some((prog, args)) = source.list.split_first() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let (name, stdout) = run_argv(
        &resolve(prog, config_path),
        args,
        source.timeout.0,
        None,
        &source.env(),
        None,
    )?;
    read_list(&String::from_utf8_lossy(&stdout), source).map_err(|e| FetchError::Invalid {
        program: name,
        source: e,
    })
}

/// Run `source`'s write command with `request` as one JSON document on its standard
/// input, in this process's directory, and read the updated ticket it prints. A source
/// with no `write` is read-only: [`FetchError::ReadOnly`]. The ticket it prints must be
/// the one asked about.
pub fn run_write(
    source: &SourceConfig,
    config_path: &Path,
    request: &WriteRequest,
) -> Result<Ticket, FetchError> {
    let Some((prog, args)) = source.write.split_first() else {
        return Err(FetchError::ReadOnly {
            name: source.name.clone(),
        });
    };
    let id = TicketId::new(request.id()).map_err(|e| FetchError::Invalid {
        program: prog.clone(),
        source: TicketError::Invalid(e.to_string()),
    })?;
    let body = serde_json::to_vec(request).map_err(|e| FetchError::Invalid {
        program: prog.clone(),
        source: TicketError::Invalid(e.to_string()),
    })?;
    let (name, stdout) = run_argv(
        &resolve(prog, config_path),
        args,
        source.timeout.0,
        None,
        &source.env(),
        Some(body),
    )?;
    Ticket::from_source(&String::from_utf8_lossy(&stdout), &id, source).map_err(|e| {
        FetchError::Invalid {
            program: name,
            source: e,
        }
    })
}

/// Run `prog` with `args` (argv only, standard input closed or, with `stdin`, fed that
/// and then closed, in `cwd` when given, with `env` added to its environment),
/// as the leader of its own process group, killed with the group after `timeout`:
/// its name and its standard output, at most [`MAX_OUTPUT`] bytes.
fn run_argv(
    prog: &Path,
    args: &[String],
    timeout: Duration,
    cwd: Option<&Path>,
    env: &[(String, String)],
    stdin: Option<Vec<u8>>,
) -> Result<(String, Vec<u8>), FetchError> {
    let name = prog.display().to_string();
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = spawn_grouped(&mut cmd).map_err(|e| FetchError::Spawn {
        program: name.clone(),
        source: e,
    })?;
    // Fed on a thread, so a command that never reads cannot hold this up past the
    // timeout; the pipe closes when it has all been written, or the command ends.
    if let (Some(body), Some(mut pipe)) = (stdin, child.stdin.take()) {
        thread::spawn(move || {
            use std::io::Write as _;
            let _ = pipe.write_all(&body);
        });
    }
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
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
    Ok((name, stdout))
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

/// What is held of one ticket id: the ticket to show, why it is stale or missing,
/// and whether a source runs for it now. What a daemon answers `get work_item` with,
/// and what a surface shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// The ticket: the last good one, else one a later run failed to refresh.
    pub ticket: Option<Ticket>,
    /// Why `ticket` is an older copy (the last run's error), or why there is none
    /// (every source's error, or no source configured).
    pub stale: Option<String>,
    /// A source runs for this id now.
    pub running: bool,
}

impl Held {
    /// What a surface shows for it: the ticket, else a placeholder titled by the id
    /// (`loading` while a source runs, the errors when none gave a ticket).
    pub fn to_work_item(&self, id: &TicketId, origin: IdOrigin) -> WorkItem {
        let mut w = if let Some(t) = &self.ticket {
            t.to_work_item()
        } else {
            let mut w = WorkItem {
                title: id.as_str().to_owned(),
                ..WorkItem::default()
            };
            if self.running {
                w.meta.push("loading".to_owned());
            }
            w
        };
        w.stale.clone_from(&self.stale);
        w.id = Some(id.as_str().to_owned());
        w.origin = Some(origin.label().to_owned());
        w
    }

    /// What a surface would show of it, for telling whether that changed: `running`
    /// shows only while there is no ticket.
    fn shown(&self) -> (&Option<Ticket>, &Option<String>, bool) {
        (
            &self.ticket,
            &self.stale,
            self.ticket.is_none() && self.running,
        )
    }
}

/// Somewhere else that holds the tickets and runs their sources: the daemon, for a
/// surface. Asked before anything runs here.
pub trait Remote: Send + Sync + std::fmt::Debug {
    /// What the remote holds of `id`, without waiting on a source. `None` when it
    /// does not answer: the sources then run here.
    fn ask(&self, id: &TicketId) -> Option<Held>;

    /// What the remote holds of the sources' lists, without waiting on one. `None`
    /// when it does not answer (or cannot: an older daemon): the lists then run here.
    fn list(&self) -> Option<Listing> {
        None
    }
}

/// The open work items of every source with a `list` command: what the dashboard
/// adds to the graph, and what a daemon answers `get work_items` with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// Each work item and the source that listed it, in source order. An id that
    /// an earlier source listed is left out.
    pub items: Vec<(String, ListedTicket)>,
    /// Whether any source has a `list` command. A surface whose daemon answers
    /// false, while it has list sources of its own, runs them itself.
    pub lists: bool,
    /// The last error of each source whose last run failed, by source name: its
    /// items in `items` are an older copy, the other sources' are not.
    pub failed: BTreeMap<String, String>,
    /// Entries the sources printed that were skipped, and why.
    pub warnings: Vec<String>,
    /// A list command runs now.
    pub running: bool,
}

impl Listing {
    /// Why some items are an older copy, or missing: each failed source's last
    /// error, `source: error`, joined. `None` when every list is current.
    pub fn stale(&self) -> Option<String> {
        (!self.failed.is_empty()).then(|| {
            self.failed
                .iter()
                .map(|(s, e)| format!("{s}: {e}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    /// The same listing as if no list command ran now: what says whether a run
    /// changed anything.
    fn settled(mut self) -> Self {
        self.running = false;
        self
    }
}

/// One source's last list.
#[derive(Debug, Clone, Default)]
struct ListEntry {
    /// The last good list, and its warnings.
    items: Option<(Vec<ListedTicket>, Vec<String>)>,
    /// The last run's error, `None` when it succeeded.
    error: Option<String>,
    /// When it last ran; `None` forces a run.
    ran: Option<Instant>,
}

/// Called when what is held of an id changed after a run.
type OnChange = Box<dyn Fn() + Send + Sync>;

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

/// What the cache is kept by, besides the source: the id, and the directory the
/// sources run in (`None`: this process's).
type Key = (TicketId, Option<PathBuf>);

#[derive(Debug, Default)]
struct State {
    cache: HashMap<(String, Key), Entry>,
    running: HashSet<Key>,
    /// Keys whose `loading` placeholder was handed out during the run in flight.
    shown_loading: HashSet<Key>,
    last: Option<Key>,
    changed: bool,
    /// The sources' lists, by source name.
    lists: HashMap<String, ListEntry>,
    /// A run of the list commands is in flight.
    list_running: bool,
}

struct Shared {
    setup: TicketSetup,
    state: Mutex<State>,
    on_change: OnceLock<OnChange>,
    /// [`FAILURE_FLOOR`]; shorter in tests.
    failure_floor: Duration,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("setup", &self.setup)
            .field("state", &self.state)
            .field("on_change", &self.on_change.get().is_some())
            .field("failure_floor", &self.failure_floor)
            .finish()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run every source in order for `key`, up to the first that gives a ticket, and
    /// record each answer. Announced ([`TicketWork::on_change`]) when what a surface
    /// shows changed from before the run, or when a `loading` placeholder was handed
    /// out meanwhile and is now replaced, even by the same failure as before.
    fn run(&self, key: &Key) {
        let before = self.held_as(&self.lock(), key, false);
        let (id, cwd) = key;
        for s in self.setup.sources() {
            let got = run_source_in(s, &self.setup.config_path, id, cwd.as_deref());
            let mut st = self.lock();
            let e = st
                .cache
                .entry((s.name.clone(), key.clone()))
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
        st.running.remove(key);
        let placeholder = st.shown_loading.remove(key);
        st.changed = true;
        let after = self.held(&st, key);
        drop(st);
        let replaced = placeholder && after.ticket.is_none();
        if (before.shown() != after.shown() || replaced)
            && let Some(f) = self.on_change.get()
        {
            f();
        }
    }

    /// Whether `key` is due a run. Sources are walked in run order: one never run,
    /// forced (`r`) or older than its TTL makes it due; one that answered stops the
    /// walk; one that failed recently, within its TTL and never sooner than the
    /// failure floor, is passed over to the next.
    fn due(&self, st: &State, key: &Key, now: Instant) -> bool {
        for s in self.setup.sources() {
            let Some(e) = st.cache.get(&(s.name.clone(), key.clone())) else {
                return true;
            };
            let Some(ran) = e.ran else { return true };
            let wait = if e.error.is_some() {
                s.cache_ttl.0.max(self.failure_floor)
            } else {
                s.cache_ttl.0
            };
            if now.duration_since(ran) >= wait {
                return true;
            }
            if e.error.is_none() {
                return false;
            }
        }
        false
    }

    /// What is held of `key` now.
    fn held(&self, st: &State, key: &Key) -> Held {
        self.held_as(st, key, st.running.contains(key))
    }

    /// What is held of `key`, as if a run were in flight or not.
    fn held_as(&self, st: &State, key: &Key, running: bool) -> Held {
        let entries: Vec<(&SourceConfig, &Entry)> = self
            .setup
            .sources()
            .filter_map(|s| st.cache.get(&(s.name.clone(), key.clone())).map(|e| (s, e)))
            .collect();
        let best = entries
            .iter()
            .find(|(_, e)| e.ticket.is_some() && e.error.is_none())
            .or_else(|| entries.iter().find(|(_, e)| e.ticket.is_some()));
        if let Some((_, e)) = best {
            return Held {
                ticket: e.ticket.clone(),
                stale: e.error.clone(),
                running,
            };
        }
        let errors: Vec<String> = entries
            .iter()
            .filter_map(|(s, e)| e.error.as_ref().map(|m| format!("{}: {m}", s.name)))
            .collect();
        let stale = if running {
            None
        } else if self.setup.sources().next().is_none() {
            Some(NO_SOURCE.to_owned())
        } else if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        Held {
            ticket: None,
            stale,
            running,
        }
    }

    /// The sources that list.
    fn listers(&self) -> impl Iterator<Item = &SourceConfig> {
        self.setup.sources().filter(|s| !s.list.is_empty())
    }

    /// Whether a list is due: one never run, forced, or older than its source's
    /// TTL (never sooner than the failure floor after a failure).
    fn list_due(&self, st: &State, now: Instant) -> bool {
        self.listers().any(|s| self.list_due_one(st, s, now))
    }

    /// Whether `s`'s list is due at `now`.
    fn list_due_one(&self, st: &State, s: &SourceConfig, now: Instant) -> bool {
        let Some(e) = st.lists.get(&s.name) else {
            return true;
        };
        let Some(ran) = e.ran else { return true };
        let wait = if e.error.is_some() {
            s.cache_ttl.0.max(self.failure_floor)
        } else {
            s.cache_ttl.0
        };
        now.duration_since(ran) >= wait
    }

    /// Run every due list command, in order, and record each answer. Announced
    /// when the listing changed.
    fn run_lists(&self) {
        /// Clears `list_running` however the run ends, a panicking list included, so
        /// a later call can start one again.
        struct Done<'a>(&'a Shared);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.lock().list_running = false;
            }
        }
        let done = Done(self);
        let before = self.listing(&self.lock()).settled();
        for s in self.listers() {
            if !self.list_due_one(&self.lock(), s, Instant::now()) {
                continue;
            }
            let got = run_list(s, &self.setup.config_path);
            let mut st = self.lock();
            let e = st.lists.entry(s.name.clone()).or_default();
            e.ran = Some(Instant::now());
            match got {
                Ok(list) => {
                    e.items = Some(list);
                    e.error = None;
                }
                Err(err) => e.error = Some(err.to_string()),
            }
        }
        drop(done);
        let mut st = self.lock();
        st.changed = true;
        let after = self.listing(&st).settled();
        drop(st);
        if before != after
            && let Some(f) = self.on_change.get()
        {
            f();
        }
    }

    /// The listing as held now: every source's last good list, the first source to
    /// list an id winning, and the errors of those whose last run failed.
    fn listing(&self, st: &State) -> Listing {
        if self.listers().next().is_none() {
            return Listing::default();
        }
        let mut seen = HashSet::new();
        let mut out = Listing {
            lists: true,
            running: st.list_running,
            ..Listing::default()
        };
        for s in self.listers() {
            let Some(e) = st.lists.get(&s.name) else {
                continue;
            };
            if let Some(err) = &e.error {
                out.failed.insert(s.name.clone(), err.clone());
            }
            let Some((items, warnings)) = &e.items else {
                continue;
            };
            out.warnings
                .extend(warnings.iter().map(|w| format!("{}: {w}", s.name)));
            for t in items {
                if seen.insert(t.ticket.id.clone()) {
                    out.items.push((s.name.clone(), t.clone()));
                } else {
                    out.warnings.push(format!(
                        "{}: `{}` is skipped: an earlier source lists it",
                        s.name,
                        t.ticket.id.as_str()
                    ));
                }
            }
        }
        out
    }

    /// When the ticket [`Self::held`] gives for `key` was fetched: `None` for an
    /// entry forced to run again, or for none.
    fn ran(&self, st: &State, key: &Key) -> Option<Instant> {
        let entries: Vec<&Entry> = self
            .setup
            .sources()
            .filter_map(|s| st.cache.get(&(s.name.clone(), key.clone())))
            .collect();
        entries
            .iter()
            .find(|e| e.ticket.is_some() && e.error.is_none())
            .or_else(|| entries.iter().find(|e| e.ticket.is_some()))
            .and_then(|e| e.ran)
    }
}

/// The sidebar's ticket source. See the module docs.
#[derive(Debug, Clone)]
pub struct TicketWork {
    shared: Arc<Shared>,
    background: bool,
    pin: Option<Pin>,
    remote: Option<Arc<dyn Remote>>,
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
                on_change: OnceLock::new(),
                failure_floor: FAILURE_FLOOR,
            }),
            background: true,
            pin: None,
            remote: None,
        }
    }

    /// Ask `remote` first, and run the sources here only when it does not answer.
    #[must_use]
    pub fn remote(mut self, remote: Arc<dyn Remote>) -> Self {
        self.remote = Some(remote);
        self
    }

    /// Call `f` after a run when what is held of its id changed: a ticket arrived or
    /// changed, an error appeared or cleared, or a `loading` placeholder handed out
    /// during the run is replaced (by anything, the same failure as before
    /// included). A run that gives what was held before, with nobody shown
    /// `loading`, is quiet. Set once, before it is shared; a second call is ignored.
    #[must_use]
    pub fn on_change(self, f: impl Fn() + Send + Sync + 'static) -> Self {
        let _ = self.shared.on_change.set(Box::new(f));
        self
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
        let (held, ran) = self.held_at(id);
        held.ticket.map(|t| (t, ran))
    }

    /// What is held of `id` here, with when its ticket was fetched; starts a run
    /// when one is due, as [`Self::cached`] does. Never asks the remote.
    pub fn held_at(&self, id: &TicketId) -> (Held, Option<Instant>) {
        self.held_in(id, None)
    }

    /// [`Self::held_at`], with the sources run in `cwd` (when given) and their
    /// answers kept for that directory: what a daemon answers a surface with.
    pub fn held_in(&self, id: &TicketId, cwd: Option<&Path>) -> (Held, Option<Instant>) {
        let key = (id.clone(), cwd.map(Path::to_owned));
        self.start(&key);
        let mut st = self.shared.lock();
        let held = self.shared.held(&st, &key);
        if held.ticket.is_none() && held.running {
            st.shown_loading.insert(key.clone());
        }
        (held, self.shared.ran(&st, &key))
    }

    /// The open work items of the sources' list commands: the remote's when it
    /// answers, else the ones held here, starting a run when one is due (in the
    /// background unless [`Self::blocking`]).
    pub fn listing(&self) -> Listing {
        if let Some(remote) = &self.remote
            && let Some(l) = remote.list()
            && (l.lists || self.shared.listers().next().is_none())
        {
            return l;
        }
        self.listing_here()
    }

    /// [`Self::listing`], never asking the remote: what a daemon answers with.
    pub fn listing_here(&self) -> Listing {
        let start = {
            let mut st = self.shared.lock();
            let start = !st.list_running && self.shared.list_due(&st, Instant::now());
            if start {
                st.list_running = true;
            }
            start
        };
        if start {
            if self.background {
                let shared = Arc::clone(&self.shared);
                thread::spawn(move || shared.run_lists());
            } else {
                self.shared.run_lists();
                self.shared.lock().changed = false;
            }
        }
        self.shared.listing(&self.shared.lock())
    }

    /// The least time between two runs of a failed source, for tests.
    #[cfg(test)]
    fn failure_floor(mut self, floor: Duration) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.failure_floor = floor;
        }
        self
    }

    /// Start a run for `key` when one is due and none runs: in the background, or
    /// here and now when [`Self::blocking`].
    fn start(&self, key: &Key) {
        let now = Instant::now();
        let mut st = self.shared.lock();
        st.last = Some(key.clone());
        let start = self.shared.due(&st, key, now)
            && !st.running.contains(key)
            && self.shared.setup.sources().next().is_some();
        if !start {
            return;
        }
        st.running.insert(key.clone());
        drop(st);
        if self.background {
            let shared = Arc::clone(&self.shared);
            let key = key.clone();
            thread::spawn(move || shared.run(&key));
        } else {
            self.shared.run(key);
            self.shared.lock().changed = false;
        }
    }

    fn get(&self, id: TicketId, origin: IdOrigin) -> WorkItem {
        if let Some(held) = self.ask_remote(&id) {
            self.shared.lock().last = Some((id.clone(), None));
            return held.to_work_item(&id, origin);
        }
        self.held_at(&id).0.to_work_item(&id, origin)
    }

    /// What the remote holds of `id`, `None` when there is none, it does not
    /// answer, or it has no source while this setup has some (a daemon started with
    /// another config). When [`Self::blocking`], a run in flight there is waited
    /// for, up to the sources' timeouts together: a one-shot surface shows the
    /// ticket, not `loading`.
    fn ask_remote(&self, id: &TicketId) -> Option<Held> {
        let remote = self.remote.as_ref()?;
        let mut held = remote.ask(id)?;
        if held.ticket.is_none()
            && held.stale.as_deref() == Some(NO_SOURCE)
            && self.shared.setup.sources().next().is_some()
        {
            return None;
        }
        if self.background || !held.running {
            return Some(held);
        }
        let budget: Duration = self.shared.setup.sources().map(|s| s.timeout.0).sum();
        let deadline = Instant::now() + budget + REMOTE_SLACK;
        while held.running && Instant::now() < deadline {
            thread::sleep(REMOTE_POLL);
            match remote.ask(id) {
                Some(h) => held = h,
                // Gone mid-wait: what it said last stands.
                None => break,
            }
        }
        Some(held)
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
        let Some(key) = st.last.clone() else { return };
        for ((_, k), e) in &mut st.cache {
            if *k == key {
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

mod listed;
pub use listed::{ListedWork, add_work_items, work_item_id};

#[cfg(test)]
mod tests;
