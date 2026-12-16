//! `tde hook tde <event>`: an event an action can be `on` (`mr.opened`,
//! `pipeline.failed`, `plan.changed`), for a git-spice hook, a CI wrapper or a forge
//! tool to call where the tool has no hook of its own. Appended to the hook event
//! log with this pane and directory, as a [`Signal::Notice`].
//!
//! Unlike an agent's hook it fails: an event tde does not know is refused, so a
//! typo is seen once.

use std::process::ExitCode;

use tde_core::custom_actions::Event as ActionEvent;
use tde_store::{Event, EventLog, Panes, Signal, Source};

use crate::unix_now;

/// The agent name of tde's own events.
pub(crate) const AGENT: &str = "tde";

/// The events `tde hook tde` writes ([`ActionEvent::is_notice`]).
fn notice_events() -> impl Iterator<Item = ActionEvent> {
    ActionEvent::ALL.iter().copied().filter(|e| e.is_notice())
}

/// `tde hook tde <event>`: append the event with this pane and directory. An
/// unknown event is refused (exit 2), a log that cannot be written fails (exit 1).
pub(crate) fn run(event: &str) -> ExitCode {
    let wrote = tde_store::state_dir()
        .map_err(anyhow::Error::from)
        .and_then(|dir| {
            let cwd = std::env::current_dir()
                .ok()
                .map(|d| d.display().to_string());
            record_notice(
                &EventLog::new(&dir),
                event,
                Panes::from_env(|k| std::env::var(k).ok()),
                cwd,
                unix_now(),
            )
        });
    match wrote {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is::<UnknownEvent>() => {
            eprintln!("tde hook tde: {e}");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("tde hook tde {event}: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// An event `tde hook tde` does not write: its name, and the ones it does.
#[derive(Debug)]
struct UnknownEvent(String, String);

impl std::fmt::Display for UnknownEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} is not an event tde writes (one of {})",
            self.0, self.1
        )
    }
}

impl std::error::Error for UnknownEvent {}

/// Append the notice `event` from `pane`, in `cwd`, at `at`.
fn record_notice(
    log: &EventLog,
    event: &str,
    pane: Panes,
    cwd: Option<String>,
    at: i64,
) -> anyhow::Result<()> {
    let Some(e) = notice_events().find(|e| e.name() == event) else {
        let known: Vec<&str> = notice_events().map(ActionEvent::name).collect();
        return Err(UnknownEvent(event.to_owned(), known.join(", ")).into());
    };
    log.append(&Event {
        at,
        agent: AGENT.to_owned(),
        event: e.name().to_owned(),
        session: None,
        pane,
        cwd,
        signal: Signal::Notice {
            event: e.name().to_owned(),
        },
        source: Source::Hook,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tde_events_are_written_as_notices_and_unknown_ones_refused() {
        let dir =
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
                .join(format!("tde-cli-hook-notice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = EventLog::new(&dir);
        let pane = Panes {
            tmux: Some("%3".into()),
            ..Panes::default()
        };
        record_notice(&log, "mr.opened", pane, Some("/path/to/api".into()), 5).expect("write");
        let got = log.read_recent(1).expect("read");
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].signal,
            Signal::Notice {
                event: "mr.opened".into()
            }
        );
        assert_eq!(got[0].key(), "tmux:%3");
        assert_eq!(got[0].cwd.as_deref(), Some("/path/to/api"));
        for bad in ["agent.done", "mr.merged", ""] {
            let e = record_notice(&log, bad, Panes::default(), None, 6).expect_err(bad);
            assert!(e.is::<UnknownEvent>(), "{e}");
            assert!(
                e.to_string()
                    .contains("mr.opened, pipeline.failed, plan.changed")
            );
        }
        assert_eq!(log.read_recent(1).expect("read").len(), 1, "nothing more");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
