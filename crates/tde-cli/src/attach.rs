//! The end of a switch from the CLI (`tde switch`, `tde jump`, `tde conversation
//! resume`, `tde new`): inside a client there is nothing left to do; outside one the
//! terminal attaches to the target, and a script with no terminal is given the
//! command to run instead, so nothing ever waits on an attach that cannot happen.

use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Result, anyhow};
use tde_core::Switched;
use tde_tui::attach::{self, Attacher, NotAttached, ProcessAttacher};

/// Finish `switched` for this process: attach its terminal, or, with none, print
/// the attach command and fail.
pub fn finish(switched: Switched) -> Result<ExitCode> {
    finish_with(
        switched,
        attach::has_terminal(),
        &mut ProcessAttacher,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

/// [`finish`], with the terminal check, the attacher and the output given.
pub fn finish_with(
    switched: Switched,
    tty: bool,
    attacher: &mut dyn Attacher,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<ExitCode> {
    let Switched::Attach(a) = switched else {
        return Ok(ExitCode::SUCCESS);
    };
    match attach::hand_over(&a, tty, attacher, out, err) {
        NotAttached::Printed => Ok(ExitCode::FAILURE),
        NotAttached::Failed(e) => Err(anyhow!("attaching with `{}`: {e}", a.line())),
    }
}

#[cfg(test)]
mod tests {
    use tde_core::Attach;
    use tde_tui::attach::RecordingAttacher;

    use super::*;

    fn attach() -> Switched {
        Switched::Attach(Attach::new(["tmux", "attach-session", "-t", "=api"]))
    }

    #[test]
    fn inside_a_client_there_is_nothing_left_to_do() {
        let mut rec = RecordingAttacher::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = finish_with(Switched::Done, true, &mut rec, &mut out, &mut err).expect("ok");
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(rec.ran.is_empty() && out.is_empty() && err.is_empty());
    }

    #[test]
    fn from_a_terminal_outside_the_terminal_attaches() {
        let mut rec = RecordingAttacher::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        // The recorder returns, as a failed attach would: that is an error.
        let e = finish_with(attach(), true, &mut rec, &mut out, &mut err).expect_err("recorded");
        assert!(e.to_string().contains("tmux attach-session -t =api"), "{e}");
        assert_eq!(rec.ran.len(), 1);
        assert_eq!(rec.ran[0].argv, ["tmux", "attach-session", "-t", "=api"]);
    }

    #[test]
    fn from_a_script_the_command_is_printed_and_it_fails() {
        let mut rec = RecordingAttacher::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = finish_with(attach(), false, &mut rec, &mut out, &mut err).expect("printed");
        assert_eq!(code, ExitCode::FAILURE);
        assert!(rec.ran.is_empty(), "never attaches without a terminal");
        assert_eq!(out, b"tmux attach-session -t =api\n");
        assert!(!err.is_empty());
    }
}
