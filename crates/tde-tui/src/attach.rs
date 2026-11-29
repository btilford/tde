//! Attaching this terminal to a multiplexer, when a switch had no client to move.
//!
//! Outside tmux or zellij a switch answers [`Switched::Attach`](tde_core::Switched)
//! with the command that attaches a terminal to the target. Whoever holds the
//! terminal runs it, through an [`Attacher`]:
//!
//! - a TUI closes first and gives the terminal back (raw mode off, the alternate
//!   screen left), then replaces itself with the attach, so tde does not stay
//!   underneath it;
//! - the CLI does the same from a terminal, and from a script, where there is no
//!   terminal to attach, prints the command and fails ([`hand_over`]).
//!
//! The attacher is a seam: tests record what would run, and never attach for real.

use std::io::{self, IsTerminal as _, Write};
use std::process::Command;

use tde_core::Attach;

/// Runs an attach in place of this process.
pub trait Attacher {
    /// Run `attach`, its argv as given and never through a shell. On unix the
    /// process becomes it, so this returns only when that failed, with why.
    fn attach(&mut self, attach: &Attach) -> io::Error;
}

/// The real attacher: the process is replaced on unix. Elsewhere, where it cannot
/// be, the attach runs as a child and tde exits with its status when it ends.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessAttacher;

impl Attacher for ProcessAttacher {
    fn attach(&mut self, attach: &Attach) -> io::Error {
        let Some((program, args)) = attach.argv.split_first() else {
            return io::Error::new(io::ErrorKind::InvalidInput, "an empty attach command");
        };
        if let Some(note) = &attach.note {
            eprintln!("tde: {note}");
        }
        let mut cmd = Command::new(program);
        cmd.args(args);
        let err = replace_with(&mut cmd);
        io::Error::new(err.kind(), format!("{}: {err}", attach.line()))
    }
}

/// Become `cmd`: returns only when it could not start.
#[cfg(unix)]
fn replace_with(cmd: &mut Command) -> io::Error {
    std::os::unix::process::CommandExt::exec(cmd)
}

/// Run `cmd` to its end and exit with its status: returns only when it could not
/// start.
#[cfg(not(unix))]
fn replace_with(cmd: &mut Command) -> io::Error {
    match cmd.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

/// Whether this process has a terminal to attach: standard input and output both.
pub fn has_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// What became of an attach that did not take the process over.
#[derive(Debug)]
pub enum NotAttached {
    /// No terminal: the command was printed for the caller to run.
    Printed,
    /// The attach could not start.
    Failed(io::Error),
}

/// Attach from the CLI. With a terminal (`tty`), run `attach` through `attacher`,
/// which does not return when it works. Without one, a script called tde: attaching
/// would hang it or fail, so the command goes to `out` alone on its line, for the
/// script to use, and why to `err`. Either way the caller exits non-zero when this
/// returns.
pub fn hand_over(
    attach: &Attach,
    tty: bool,
    attacher: &mut dyn Attacher,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> NotAttached {
    if tty {
        return NotAttached::Failed(attacher.attach(attach));
    }
    let mut said = || -> io::Result<()> {
        writeln!(
            err,
            "tde: not inside the multiplexer and not in a terminal, so nothing to switch; \
             to attach, run:"
        )?;
        if let Some(note) = &attach.note {
            writeln!(err, "tde: {note}")?;
        }
        writeln!(out, "{}", attach.line())?;
        out.flush()
    };
    match said() {
        Ok(()) => NotAttached::Printed,
        Err(e) => NotAttached::Failed(e),
    }
}

/// An [`Attacher`] that records what it was asked to run, for tests and `--fake`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecordingAttacher {
    /// Every attach, in order.
    pub ran: Vec<Attach>,
}

impl Attacher for RecordingAttacher {
    fn attach(&mut self, attach: &Attach) -> io::Error {
        self.ran.push(attach.clone());
        io::Error::other("recorded, not run")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attach() -> Attach {
        Attach::new(["tmux", "-L", "tde-test", "attach-session", "-t", "=my api"])
    }

    #[test]
    fn from_a_terminal_the_attach_runs() {
        let mut rec = RecordingAttacher::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let r = hand_over(&attach(), true, &mut rec, &mut out, &mut err);
        assert!(matches!(r, NotAttached::Failed(_)), "{r:?}");
        assert_eq!(rec.ran, [attach()]);
        assert!(out.is_empty() && err.is_empty());
    }

    #[test]
    fn from_a_script_the_command_is_printed_and_nothing_runs() {
        let mut rec = RecordingAttacher::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let a = attach().with_note("zellij attaches to session api as a whole");
        let r = hand_over(&a, false, &mut rec, &mut out, &mut err);
        assert!(matches!(r, NotAttached::Printed), "{r:?}");
        assert!(rec.ran.is_empty(), "never attaches without a terminal");
        assert_eq!(
            String::from_utf8(out).expect("utf-8"),
            "tmux -L tde-test attach-session -t '=my api'\n"
        );
        let err = String::from_utf8(err).expect("utf-8");
        assert!(err.contains("to attach, run"), "{err}");
        assert!(err.contains("as a whole"), "{err}");
    }

    #[test]
    fn an_empty_attach_is_refused() {
        let e = ProcessAttacher.attach(&Attach::new(Vec::<String>::new()));
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
}
