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

    /// Run and return standard output, failing on a spawn error or non-zero exit.
    fn stdout(&self, program: &str, args: &[&str]) -> Result<String, AdapterError> {
        let out = self
            .run(program, args)
            .map_err(|source| AdapterError::Spawn {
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
}

/// Runs real processes on this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
        let out = Command::new(program).args(args).output()?;
        Ok(CommandOutput {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn read(&self, path: &str) -> io::Result<String> {
        std::fs::read_to_string(path)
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

/// Answers from tables of canned outputs, keyed by the command line joined with
/// spaces, and canned files, keyed by path. An unknown command fails to start, as a
/// missing program would; an unknown file is not found.
#[derive(Debug, Clone, Default)]
pub struct FixtureRunner {
    outputs: HashMap<String, CommandOutput>,
    files: HashMap<String, String>,
    dirs: HashMap<String, Vec<DirEntry>>,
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
}

impl Runner for FixtureRunner {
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
