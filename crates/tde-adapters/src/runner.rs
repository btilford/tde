//! The one seam for an adapter's inputs: running commands and reading files.
//! Adapters take a `&dyn Runner` (or a generic one), so tests inject fixtures and
//! nothing else in an adapter touches a process or the file system.

use std::collections::HashMap;
use std::io;
use std::process::Command;

use crate::AdapterError;

/// What a command printed and how it ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// The exit code, `None` when killed by a signal.
    pub code: Option<i32>,
    /// Standard output, lossily decoded as UTF-8.
    pub stdout: String,
    /// Standard error, lossily decoded as UTF-8.
    pub stderr: String,
}

impl CommandOutput {
    /// A successful run that printed `stdout`.
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    /// A failed run with this exit code and standard error.
    pub fn failed(code: i32, stderr: impl Into<String>) -> Self {
        Self {
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }

    /// Whether the command exited 0.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// One entry of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The file name.
    pub name: String,
    /// Whether it is a directory. A symbolic link is not: a scan never follows one,
    /// so a link can neither loop it nor lead it out of its root.
    pub dir: bool,
}

/// Runs a program with arguments and captures its output. A non-zero exit is an
/// `Ok` output, not an error; see [`Runner::stdout`] for the usual "must succeed".
pub trait Runner {
    /// Run `program` with `args`. `Err` only when it could not be started.
    fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput>;

    /// Read a whole file as UTF-8.
    fn read(&self, path: &str) -> io::Result<String>;

    /// The entries of a directory, in no particular order. A runner that cannot list
    /// directories says so, and a scan then finds nothing.
    fn list_dir(&self, path: &str) -> io::Result<Vec<DirEntry>> {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this runner cannot list directories",
        ))
    }

    /// `path` with every symbolic link in it resolved, as git reports a checkout's
    /// directory. A runner that cannot tell gives `path` back as it is.
    fn real_path(&self, path: &str) -> io::Result<String> {
        Ok(path.to_owned())
    }

    /// [`Runner::run`] with these environment variables added, and standard input
    /// closed. A runner that has no environment of its own (fixtures) ignores them.
    fn run_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> io::Result<CommandOutput> {
        let _ = env;
        self.run(program, args)
    }

    /// [`Runner::stdout`] with these environment variables added.
    fn stdout_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<String, AdapterError> {
        must_succeed(program, self.run_env(program, args, env))
    }

    /// [`Runner::run`] in the directory `dir`, for a program that reads the repo it
    /// runs in (`gh stack`). A runner that cannot change directory says so.
    fn run_in(&self, dir: &str, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        let _ = (dir, program, args);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this runner cannot run in another directory",
        ))
    }

    /// Run and return standard output, failing on a spawn error or non-zero exit.
    fn stdout(&self, program: &str, args: &[&str]) -> Result<String, AdapterError> {
        must_succeed(program, self.run(program, args))
    }

    /// The machine's host name, as `hostname` prints it. This default runs
    /// `hostname`, so fixtures answer for it; the real runners ask the system
    /// ([`system_hostname`]) and need no program on `PATH`.
    fn hostname(&self) -> Result<String, AdapterError> {
        self.stdout("hostname", &[])
    }
}

/// The host name from the system: `gethostname(3)` on Unix, where macOS has no
/// file to read it from and a `PATH` without `/bin` has no `hostname` either; the
/// `hostname` program elsewhere.
pub fn system_hostname() -> Result<String, AdapterError> {
    #[cfg(unix)]
    {
        nix::unistd::gethostname()
            .map(|name| name.to_string_lossy().into_owned())
            .map_err(|e| AdapterError::Spawn {
                program: "gethostname".to_owned(),
                source: io::Error::from(e),
            })
    }
    #[cfg(not(unix))]
    {
        must_succeed("hostname", SystemRunner.run("hostname", &[]))
    }
}

/// The standard output of a run that started and exited 0; else the error.
fn must_succeed(program: &str, out: io::Result<CommandOutput>) -> Result<String, AdapterError> {
    let out = out.map_err(|source| AdapterError::Spawn {
        program: program.to_owned(),
        source,
    })?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(AdapterError::Failed {
            program: program.to_owned(),
            code: out.code,
            stderr: out.stderr.trim().to_owned(),
        })
    }
}

/// Why `rex` could not be run, when it is on neither `PATH` nor `$REX_BIN_DIR`.
const REX_MISSING: &str = "rex is not on PATH, and $REX_BIN_DIR names no rex. Rex puts \
    its CLI on PATH only inside its terminals: a Rex key binding runs on the server, \
    with the server's PATH, so its config has to add the CLI's directory";

/// The `rex` in `$REX_BIN_DIR`, where Rex keeps its CLI, if there is one.
fn rex_in_bin_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("REX_BIN_DIR").filter(|d| !d.is_empty())?;
    let rex = std::path::Path::new(&dir).join("rex");
    rex.is_file().then_some(rex)
}

/// The first file named `name` (on Windows, also `name.exe`) in a directory of
/// `path_var`, a `PATH`-style list. The one lookup tde does by hand: `tde doctor`,
/// `tde configure` and the rex fallback below all use it.
pub fn find_on_path(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    std::env::split_paths(path_var?).find_map(|d| {
        let p = d.join(name);
        if p.is_file() {
            return Some(p);
        }
        let exe = d.join(format!("{name}.exe"));
        (cfg!(windows) && exe.is_file()).then_some(exe)
    })
}

/// Whether `name` is a file in a directory on this process's `PATH`.
pub fn on_path(name: &str) -> bool {
    find_on_path(name, std::env::var_os("PATH").as_deref()).is_some()
}

/// What to start for `program`: itself, except `rex` when it is not on `PATH`
/// and `$REX_BIN_DIR` has one, where Rex keeps its CLI.
pub fn resolve(program: &str) -> std::ffi::OsString {
    if program == "rex"
        && !on_path("rex")
        && let Some(rex) = rex_in_bin_dir()
    {
        return rex.into_os_string();
    }
    program.into()
}

/// `e` from starting `program`, saying why rex may be missing when it was not
/// found.
pub fn explain(program: &str, e: io::Error) -> io::Error {
    if program == "rex" && e.kind() == io::ErrorKind::NotFound {
        io::Error::new(io::ErrorKind::NotFound, REX_MISSING)
    } else {
        e
    }
}

/// Run `program` ([`resolve`]d) with what `build` adds to its command, and wait for
/// its output; a missing rex is [`explain`]ed.
pub fn output_of(program: &str, build: impl Fn(&mut Command)) -> io::Result<std::process::Output> {
    let mut cmd = Command::new(resolve(program));
    build(&mut cmd);
    cmd.output().map_err(|e| explain(program, e))
}

/// Runs real processes on this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        self.run_env(program, args, &[])
    }

    fn run_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> io::Result<CommandOutput> {
        let out = output_of(program, |c| {
            c.args(args)
                .envs(env.iter().copied())
                .stdin(std::process::Stdio::null());
        })?;
        Ok(CommandOutput {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn read(&self, path: &str) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn hostname(&self) -> Result<String, AdapterError> {
        system_hostname()
    }

    fn real_path(&self, path: &str) -> io::Result<String> {
        real_path(path)
    }

    fn list_dir(&self, path: &str) -> io::Result<Vec<DirEntry>> {
        std::fs::read_dir(path)?
            .map(|e| {
                let e = e?;
                Ok(DirEntry {
                    name: e.file_name().to_string_lossy().into_owned(),
                    // `file_type` does not follow a link.
                    dir: e.file_type()?.is_dir(),
                })
            })
            .collect()
    }
}

/// The most of a file [`BoundedRunner::read`] returns.
pub const READ_CAP: u64 = 64 * 1024;

/// Runs real processes like [`SystemRunner`], for a surface that must not hang: a
/// command that outlives `timeout` is killed with everything it started (its own
/// process group, as for ticket sources), and a file read is bounded.
///
/// [`Runner::read`] here only returns a regular file, reached through links, and at
/// most [`READ_CAP`] bytes of it, decoded lossily. A FIFO, a device or a directory is
/// refused, so a README that is `/dev/zero` or a named pipe cannot hang or fill memory.
#[derive(Debug, Clone)]
pub struct BoundedRunner {
    timeout: std::time::Duration,
    /// One deadline shared by every command run, when set: each gets what is left.
    deadline: Option<std::time::Instant>,
    /// Stops the command in flight from another thread, when set.
    cancel: Option<Cancel>,
}

/// A way to stop a [`BoundedRunner`]'s command from another thread: a surface that
/// closes while its worker still waits on a slow host kills the command (and what
/// it started) on its way out, rather than leaving it to run to its budget after
/// tde has exited.
#[derive(Debug, Clone, Default)]
pub struct Cancel(std::sync::Arc<std::sync::Mutex<Cancelling>>);

#[derive(Debug, Default)]
struct Cancelling {
    cancelled: bool,
    /// The command in flight, the leader of its own process group: cleared, under
    /// the lock, as it is reaped, so a cancel never signals a reused pid.
    pid: Option<u32>,
}

impl Cancel {
    /// A cancel nothing has asked for yet.
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Cancelling> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stop the command in flight now, with everything it started, and every one
    /// after it before it starts. Returns at once; the runner reports
    /// [`io::ErrorKind::Interrupted`].
    pub fn cancel(&self) {
        let mut s = self.state();
        s.cancelled = true;
        #[cfg(unix)]
        if let Some(pid) = s.pid.and_then(|p| i32::try_from(p).ok()) {
            use nix::sys::signal::{Signal, killpg};
            use nix::unistd::Pid;
            let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
        }
        // Elsewhere the runner's own loop sees the flag within a tick and kills it.
    }

    /// Whether [`Cancel::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }
}

/// A [`Cancel`] that cancels when dropped: held by a surface, it stops the command
/// in flight on every way out, an error's included.
#[derive(Debug)]
pub struct CancelOnDrop(pub Cancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn interrupted(program: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, format!("{program}: cancelled"))
}

impl BoundedRunner {
    /// A runner that gives every command `timeout`.
    pub const fn new(timeout: std::time::Duration) -> Self {
        Self {
            timeout,
            deadline: None,
            cancel: None,
        }
    }

    /// This runner, its commands stopped by `cancel` too.
    #[must_use]
    pub fn cancelled_by(mut self, cancel: Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// A runner whose commands share one budget: `budget` from now, for all of them
    /// together, so a surface that runs several stays bounded as a whole.
    pub fn within(budget: std::time::Duration) -> Self {
        Self {
            timeout: budget,
            deadline: std::time::Instant::now().checked_add(budget),
            cancel: None,
        }
    }

    /// How long the next command may take.
    fn limit(&self) -> std::time::Duration {
        self.deadline.map_or(self.timeout, |d| {
            d.saturating_duration_since(std::time::Instant::now())
                .min(self.timeout)
        })
    }
}

impl Runner for BoundedRunner {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        self.bounded(None, program, args)
    }

    fn run_in(&self, dir: &str, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        self.bounded(Some(dir), program, args)
    }

    fn hostname(&self) -> Result<String, AdapterError> {
        system_hostname()
    }

    fn read(&self, path: &str) -> io::Result<String> {
        bounded_read(path)
    }

    fn list_dir(&self, path: &str) -> io::Result<Vec<DirEntry>> {
        SystemRunner.list_dir(path)
    }

    fn real_path(&self, path: &str) -> io::Result<String> {
        real_path(path)
    }
}

impl BoundedRunner {
    /// Run `program` within the time left, in `dir` when given.
    fn bounded(
        &self,
        dir: Option<&str>,
        program: &str,
        args: &[&str],
    ) -> io::Result<CommandOutput> {
        use std::process::Stdio;
        use std::time::Instant;
        let limit = self.limit();
        if limit.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program}: no time left"),
            ));
        }
        let mut cmd = Command::new(resolve(program));
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        if self.cancel.as_ref().is_some_and(Cancel::is_cancelled) {
            return Err(interrupted(program));
        }
        let mut child = crate::tickets::spawn_grouped(&mut cmd).map_err(|e| explain(program, e))?;
        if let Some(c) = &self.cancel {
            let mut s = c.state();
            if s.cancelled {
                drop(s);
                crate::tickets::kill_all(&mut child);
                return Err(interrupted(program));
            }
            s.pid = Some(child.id());
        }
        let out = crate::tickets::drain(child.stdout.take());
        let err = crate::tickets::drain(child.stderr.take());
        let start = Instant::now();
        let status = loop {
            match self.reap(&mut child)? {
                Reaped::Exited(s) => break s,
                Reaped::Cancelled => {
                    crate::tickets::kill_all(&mut child);
                    return Err(interrupted(program));
                }
                Reaped::Running if start.elapsed() >= limit => {
                    self.forget();
                    crate::tickets::kill_all(&mut child);
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{program} took longer than {:?}", limit),
                    ));
                }
                Reaped::Running => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        // Not joined past the timeout: something the command started may hold the pipes.
        while !(out.is_finished() && err.is_finished()) {
            if self.cancel.as_ref().is_some_and(Cancel::is_cancelled) {
                crate::tickets::kill_all(&mut child);
                return Err(interrupted(program));
            }
            if start.elapsed() >= limit {
                crate::tickets::kill_all(&mut child);
                return Err(io::Error::new(io::ErrorKind::TimedOut, program.to_owned()));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (stdout, _) = out.join().unwrap_or_default();
        let (stderr, _) = err.join().unwrap_or_default();
        Ok(CommandOutput {
            code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

/// Where a command stands, from [`BoundedRunner::reap`].
enum Reaped {
    Exited(std::process::ExitStatus),
    Running,
    Cancelled,
}

impl BoundedRunner {
    /// Whether `child` has ended, reaped under the cancel's lock, so the pid a
    /// cancel would signal is cleared in the same step as it stops being the
    /// child's.
    fn reap(&self, child: &mut std::process::Child) -> io::Result<Reaped> {
        let Some(c) = &self.cancel else {
            return Ok(child.try_wait()?.map_or(Reaped::Running, Reaped::Exited));
        };
        let mut s = c.state();
        if s.cancelled {
            s.pid = None;
            return Ok(Reaped::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                s.pid = None;
                Ok(Reaped::Exited(status))
            }
            Ok(None) => Ok(Reaped::Running),
            Err(e) => {
                s.pid = None;
                Err(e)
            }
        }
    }

    /// The command in flight is about to be killed and reaped here: a cancel must
    /// not signal its pid after.
    fn forget(&self) {
        if let Some(c) = &self.cancel {
            c.state().pid = None;
        }
    }
}

/// [`BoundedRunner`]'s read: a regular file only, at most [`READ_CAP`] bytes.
fn bounded_read(path: &str) -> io::Result<String> {
    use std::io::Read as _;
    let not_regular = || io::Error::new(io::ErrorKind::InvalidInput, "not a regular file");
    // Checked before opening: opening a FIFO blocks until something writes to it.
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_regular());
    }
    // Non-blocking, so a file swapped for a FIFO since the check still cannot
    // block the open; a regular file reads as usual.
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits());
    }
    let file = open.open(path)?;
    // And after, on the open file, in case it was swapped in between.
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    let mut buf = Vec::new();
    file.take(READ_CAP).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// [`Runner::real_path`] on this machine. Only on Unix: Windows' canonical form
/// (`\\?\C:\…`) is not the one git or a user writes, so the path stays as it is.
fn real_path(path: &str) -> io::Result<String> {
    #[cfg(unix)]
    {
        std::fs::canonicalize(path).map(|p| p.to_string_lossy().into_owned())
    }
    #[cfg(not(unix))]
    {
        Ok(path.to_owned())
    }
}

/// Answers from tables of canned outputs, keyed by the command line joined with
/// spaces, and canned files, keyed by path. An unknown command fails to start, as a
/// missing program would; an unknown file is not found.
#[derive(Debug, Clone, Default)]
pub struct FixtureRunner {
    outputs: HashMap<String, CommandOutput>,
    files: HashMap<String, String>,
    dirs: HashMap<String, Vec<DirEntry>>,
    links: HashMap<String, String>,
}

impl FixtureRunner {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `command_line` (for example `"tmux list-sessions -F #S"`) with `output`.
    #[must_use]
    pub fn with(mut self, command_line: &str, output: CommandOutput) -> Self {
        self.outputs.insert(command_line.to_owned(), output);
        self
    }

    /// Answer reads of `path` with `contents`.
    #[must_use]
    pub fn with_file(mut self, path: &str, contents: &str) -> Self {
        self.files.insert(path.to_owned(), contents.to_owned());
        self
    }
}

impl FixtureRunner {
    /// Answer listings of `path` with these entries: a name ending in `/` is a
    /// directory (`"api/"`), any other a file.
    #[must_use]
    pub fn with_dir(mut self, path: &str, entries: &[&str]) -> Self {
        let list = entries
            .iter()
            .map(|n| DirEntry {
                name: n.trim_end_matches('/').to_owned(),
                dir: n.ends_with('/'),
            })
            .collect();
        self.dirs.insert(path.to_owned(), list);
        self
    }

    /// Make `path` a symbolic link to `real`: [`Runner::real_path`] of it, or of
    /// anything under it, is under `real`.
    #[must_use]
    pub fn with_link(mut self, path: &str, real: &str) -> Self {
        self.links.insert(path.to_owned(), real.to_owned());
        self
    }
}

impl Runner for FixtureRunner {
    /// Answered from the fixture for `in <dir>: <program> <args>`.
    fn run_in(&self, dir: &str, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        self.run(&format!("in {dir}: {program}"), args)
    }

    fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        let key = std::iter::once(program)
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ");
        self.outputs.get(&key).cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no fixture for `{key}`"))
        })
    }

    fn read(&self, path: &str) -> io::Result<String> {
        self.files.get(path).cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no fixture file `{path}`"))
        })
    }

    fn list_dir(&self, path: &str) -> io::Result<Vec<DirEntry>> {
        self.dirs.get(path).cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no fixture dir `{path}`"))
        })
    }

    fn real_path(&self, path: &str) -> io::Result<String> {
        // The deepest link the path is in, so nested links resolve one way.
        let hit = self
            .links
            .iter()
            .filter_map(|(link, real)| {
                let rest = path.strip_prefix(link.as_str())?;
                (rest.is_empty() || rest.starts_with('/')).then_some((link.len(), real, rest))
            })
            .max_by_key(|(len, ..)| *len);
        Ok(hit.map_or_else(
            || path.to_owned(),
            |(_, real, rest)| format!("{real}{rest}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_system_names_the_host_with_no_program_on_path() {
        let name = system_hostname().expect("gethostname");
        assert!(!name.trim().is_empty());
        assert_eq!(SystemRunner.hostname().expect("hostname"), name);
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tde-bounded-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("dir");
        d
    }

    const T: std::time::Duration = std::time::Duration::from_millis(300);

    #[cfg(unix)]
    #[test]
    fn a_slow_command_is_killed_at_the_timeout() {
        let start = std::time::Instant::now();
        let err = BoundedRunner::new(T)
            .run("sh", &["-c", "sleep 30"])
            .expect_err("timeout");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        let ok = BoundedRunner::new(T)
            .run("sh", &["-c", "echo hi"])
            .expect("ok");
        assert_eq!(ok.stdout, "hi\n");
    }

    #[cfg(unix)]
    #[test]
    fn commands_within_one_budget_share_it() {
        // Two sleeps of 30s under one 300ms budget: the first uses it all, the second
        // is refused without starting, and the pair ends well inside two budgets.
        let start = std::time::Instant::now();
        let r = BoundedRunner::within(T);
        let first = r.run("sh", &["-c", "sleep 30"]).expect_err("timeout");
        assert_eq!(first.kind(), io::ErrorKind::TimedOut);
        let second = r.run("sh", &["-c", "sleep 30"]).expect_err("no time left");
        assert_eq!(second.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < T * 2, "{:?}", start.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn what_a_slow_command_started_is_killed_with_it() {
        let d = tmp("group");
        let marker = d.join("late");
        let script = format!("(sleep 1; touch {}) & sleep 30", marker.display());
        assert!(BoundedRunner::new(T).run("sh", &["-c", &script]).is_err());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild survived");
    }

    /// A surface that closes cancels its worker's command: it and what it started
    /// are killed at once, from the closing thread, long before the budget.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_command_is_killed_with_what_it_started() {
        let d = tmp("cancel");
        let pid_file = d.join("pid");
        let marker = d.join("late");
        let script = format!(
            "echo $$ > {}; (sleep 1; touch {}) & sleep 30",
            pid_file.display(),
            marker.display()
        );
        let cancel = Cancel::new();
        let runner =
            BoundedRunner::new(std::time::Duration::from_secs(60)).cancelled_by(cancel.clone());
        let start = std::time::Instant::now();
        let worker = std::thread::spawn(move || runner.run("sh", &["-c", &script]));
        while std::fs::read_to_string(&pid_file).map_or(true, |p| p.trim().is_empty())
            && start.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("a pid");
        drop(CancelOnDrop(cancel.clone()));
        let err = worker.join().expect("join").expect_err("cancelled");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        // Reaped, and its group with it: nothing left to signal.
        let gone = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None);
        assert!(gone.is_err(), "the command survived");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild survived");
        // A cancelled runner starts nothing more.
        let again = BoundedRunner::new(T).cancelled_by(cancel);
        assert_eq!(
            again
                .run("sh", &["-c", "echo hi"])
                .expect_err("cancelled")
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_not_waited_on() {
        let d = tmp("fifo");
        let fifo = d.join("README.md");
        let ok = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "mkfifo");
        let err = BoundedRunner::new(T)
            .read(fifo.to_str().expect("utf8"))
            .expect_err("fifo");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_device_is_refused_and_a_link_to_a_file_is_followed() {
        let d = tmp("links");
        std::os::unix::fs::symlink("/dev/zero", d.join("zero")).expect("link");
        assert!(
            BoundedRunner::new(T)
                .read(d.join("zero").to_str().expect("utf8"))
                .is_err()
        );
        std::fs::write(d.join("real"), "hello").expect("file");
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).expect("link");
        assert_eq!(
            BoundedRunner::new(T)
                .read(d.join("link").to_str().expect("utf8"))
                .expect("read"),
            "hello"
        );
        assert!(
            BoundedRunner::new(T)
                .read(d.to_str().expect("utf8"))
                .is_err(),
            "a directory"
        );
    }

    #[test]
    fn a_big_file_is_cut_and_bad_utf8_is_lossy() {
        let d = tmp("big");
        let mut bytes = vec![b'a'; usize::try_from(READ_CAP).expect("cap") * 4];
        bytes[0] = 0xff;
        std::fs::write(d.join("big"), &bytes).expect("file");
        let text = BoundedRunner::new(T)
            .read(d.join("big").to_str().expect("utf8"))
            .expect("read");
        assert!(
            text.len() <= usize::try_from(READ_CAP).expect("cap") + 4,
            "{}",
            text.len()
        );
        assert!(text.starts_with('\u{fffd}'));
    }

    #[test]
    fn fixture_answers_by_command_line() {
        let r = FixtureRunner::new().with("echo hi", CommandOutput::ok("hi\n"));
        assert_eq!(r.stdout("echo", &["hi"]).expect("ok"), "hi\n");
    }

    #[test]
    fn unknown_fixture_is_a_spawn_error() {
        let err = FixtureRunner::new()
            .stdout("tmux", &["ls"])
            .expect_err("missing");
        assert!(matches!(err, AdapterError::Spawn { .. }), "{err}");
    }

    #[test]
    fn non_zero_exit_is_a_failure_with_stderr() {
        let r = FixtureRunner::new().with("tmux ls", CommandOutput::failed(1, "no server\n"));
        let err = r.stdout("tmux", &["ls"]).expect_err("failed");
        assert_eq!(err.to_string(), "tmux exited with 1: no server");
    }
}
