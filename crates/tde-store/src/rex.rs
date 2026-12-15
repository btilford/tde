//! `rex events --json --all` lines (decision 25: in Rex, read `rex events` first and
//! use hooks only for the gaps).
//!
//! Verified against a private Rex server (`rex server run --restore=false` on its own
//! socket, Rex 0.0.1794604880), with a block emitting Program Status Protocol
//! (OSC 7501) reports. `tests/fixtures/rex-events.jsonl` holds that capture. A
//! terminal event arrives wrapped twice: a `session_event` around a `block_event`
//! that names the block. `rex events --json` alone does not include block events;
//! `--all` (or `-s <session>`) does.
//!
//! What tde reads:
//!
//! - `program_status_changed`: an OSC 7501 report. `payload.id` is the record id
//!   (`""` for the program's root record); `payload.record` holds `state`, `kind`,
//!   `app`, `effective_app` and `msg` (already base64-decoded). Only the root record
//!   is read: child records are a program's sub-tasks, not the agent. The app names
//!   the agent, normalized with [`crate::signal::agent_name`] (`claude-code` is
//!   `claude`, as its hooks say).
//! - `program_status_removed`: `ids` dropped, with a `reason`: `clear` (the program
//!   cleared it) or `child_exited` (Rex drops `working` and `blocked` when the
//!   process exits; `done` and `error` survive). The root record going away means the
//!   agent is no longer working or blocked: idle, and a finished turn stays done.
//! - `child_exited`: the program in the block exited, idle on 0 and error otherwise.
//! - `block_closed` (a session event, not a block event): the block is gone.
//!
//! Every other line is ignored, as Rex asks of clients ("ignore fields you don't
//! recognize"). The precedence itself lives in [`crate::Statuses::fold`].

use serde_json::Value;

use crate::event::{Event, Panes, Source};
use crate::signal::{BlockKind, Signal};

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The signal of one OSC 7501 root record, and the program that reported it.
fn program_status(record: &Value) -> Option<(Signal, Option<String>)> {
    let message = text(record, "msg");
    let signal = match record.get("state")?.as_str()? {
        "working" => Signal::Working,
        "blocked" => Signal::Blocked {
            kind: match record.get("kind").and_then(Value::as_str) {
                Some("permission") => BlockKind::Approval,
                Some("question") => BlockKind::Clarify,
                Some("auth") => BlockKind::Auth,
                _ => BlockKind::Input,
            },
            message,
        },
        "idle" => Signal::Idle,
        "done" => Signal::Done,
        "error" => Signal::Failed { message },
        _ => return None,
    };
    let app = text(record, "effective_app")
        .or_else(|| text(record, "app"))
        .map(|a| crate::signal::agent_name(&a));
    Some((signal, app))
}

/// The lock of the one writer of the agents' Rex events, in the state directory:
/// the daemon, from its own Rex stream, or a `tde hook rex events` pipe.
pub const EVENTS_LOCK: &str = "rex-events.lock";

/// One of the writers of the agents' Rex events ([`EVENTS_LOCK`]). Each writer
/// keeps reading its stream; only the one that holds the lock writes. A writer
/// takes the lock at the first line it sees free and holds it until it is dropped
/// or [`OneWriter::release`]d, so the other takes over at its next line. At a
/// handover a writer that is behind may write an event the other already wrote:
/// the same record again, which a reader folds to the same status.
#[derive(Debug)]
pub struct OneWriter {
    lock: std::path::PathBuf,
    held: Option<std::fs::File>,
}

impl OneWriter {
    /// The writer of the state directory `state`, holding nothing yet.
    pub fn new(state: &std::path::Path) -> Self {
        Self {
            lock: state.join(EVENTS_LOCK),
            held: None,
        }
    }

    /// Whether this writer may write now: it holds the lock, or just took it.
    pub fn may_write(&mut self) -> bool {
        if self.held.is_none() {
            self.held = tde_core::lock::take_at(&self.lock, std::time::Duration::ZERO).ok();
        }
        self.held.is_some()
    }

    /// Let the other writer take over.
    pub fn release(&mut self) {
        self.held = None;
    }

    /// Append the event in the `rex events --json` line `line` to `log`, seen at
    /// `at`, when it is one tde keeps and this writer may write.
    pub fn record(
        &mut self,
        log: &crate::event::EventLog,
        line: &str,
        at: i64,
    ) -> Result<(), crate::StoreError> {
        match parse_line(line, at) {
            Some(e) if self.may_write() => log.append(&e),
            _ => Ok(()),
        }
    }
}

/// The event in one `rex events --json` line, or `None` for one tde ignores.
pub fn parse_line(line: &str, at: i64) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "session_event" {
        return None;
    }
    let outer = v.get("payload")?;
    let session = outer.get("session_id").and_then(Value::as_str);
    let inner = outer.get("event")?;
    let (block, name, signal, app) = match inner.get("type")?.as_str()? {
        "block_closed" => (
            inner.pointer("/payload/block_id")?.as_str()?,
            "block_closed",
            Signal::SessionEnd,
            None,
        ),
        "block_event" => {
            let block = inner.pointer("/payload/block_id")?.as_str()?;
            let name = inner.pointer("/payload/name")?.as_str()?;
            let payload = inner.pointer("/payload/payload").unwrap_or(&Value::Null);
            let (signal, app) = match name {
                "program_status_changed" => {
                    if !payload
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                    {
                        return None;
                    }
                    program_status(payload.get("record")?)?
                }
                "program_status_removed" => {
                    let ids = payload.get("ids")?.as_array()?;
                    if !ids.iter().any(|i| i.as_str() == Some("")) {
                        return None;
                    }
                    (Signal::Idle, None)
                }
                "child_exited" => match payload.get("exit_code").and_then(Value::as_i64) {
                    Some(0) | None => (Signal::Idle, None),
                    Some(code) => (
                        Signal::Failed {
                            message: Some(format!("exit {code}")),
                        },
                        None,
                    ),
                },
                _ => return None,
            };
            (block, name, signal, app)
        }
        _ => return None,
    };
    Some(Event {
        at,
        agent: app.unwrap_or_else(|| "rex".to_owned()),
        event: name.to_owned(),
        session: session.map(str::to_owned),
        pane: Panes {
            rex: Some(block.to_owned()),
            ..Panes::default()
        },
        cwd: None,
        signal,
        source: Source::Rex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from a private Rex server; see the module docs.
    const CAPTURE: &str = include_str!("../tests/fixtures/rex-events.jsonl");

    #[test]
    fn one_writer_at_a_time_and_the_other_takes_over() {
        let dir = std::env::temp_dir().join(format!("tde-one-writer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let mut daemon = OneWriter::new(&dir);
        let mut hook = OneWriter::new(&dir);
        assert!(daemon.may_write());
        assert!(!hook.may_write());
        daemon.release();
        assert!(hook.may_write());
        assert!(!daemon.may_write());
        drop(hook);
        assert!(daemon.may_write());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn parsed() -> Vec<Event> {
        CAPTURE.lines().filter_map(|l| parse_line(l, 0)).collect()
    }

    #[test]
    fn the_captured_stream_maps_to_signals() {
        let got: Vec<(String, String, Signal)> = parsed()
            .into_iter()
            .map(|e| (e.key(), e.agent, e.signal))
            .collect();
        let probe = "rex:block:01a20100-631b-7291-9d37-f1f15ae5218b";
        let first: Vec<_> = got.iter().take(8).collect();
        let s = |sig: Signal| (probe.to_owned(), "claude".to_owned(), sig);
        assert_eq!(
            first,
            [
                &s(Signal::Working),
                &s(Signal::Blocked {
                    kind: BlockKind::Approval,
                    message: Some("Run cargo test?".into())
                }),
                &s(Signal::Blocked {
                    kind: BlockKind::Clarify,
                    message: None
                }),
                &s(Signal::Done),
                // The `sub/a` child record is skipped.
                &s(Signal::Failed {
                    message: Some("Turn failed".into())
                }),
                &s(Signal::Idle),
                &(probe.to_owned(), "rex".to_owned(), Signal::Idle), // removed: clear
                &(
                    probe.to_owned(),
                    "rex".to_owned(),
                    Signal::Failed {
                        message: Some("exit 3".into())
                    }
                ),
            ]
        );
        assert!(got.iter().all(|(k, _, _)| k.starts_with("rex:block:")));
        assert!(
            got.iter().any(|(_, a, s)| a == "pi" && *s == Signal::Done),
            "a done record from the second block"
        );
        assert!(
            got.iter().any(|(_, _, s)| *s == Signal::SessionEnd),
            "block_closed ends the block's status"
        );
    }

    #[test]
    fn done_survives_the_process_exiting() {
        // The `pi` block: done, then the process exits (child_exited, then the
        // working records removed with reason child_exited). Done stays.
        let events: Vec<Event> = parsed()
            .into_iter()
            .filter(|e| e.signal != Signal::SessionEnd)
            .collect();
        let st = crate::Statuses::fold(&events);
        let done = st
            .iter()
            .filter(|(_, s)| s.agent == "pi")
            .map(|(_, s)| s.state(0, crate::status::Timeouts::default()))
            .collect::<Vec<_>>();
        assert!(done.contains(&tde_core::State::Done), "{done:?}");
    }

    #[test]
    fn other_lines_are_ignored() {
        assert_eq!(
            parse_line(r#"{"type":"session_created","payload":{}}"#, 0),
            None
        );
        assert_eq!(parse_line("not json", 0), None);
        let bell = r#"{"type":"session_event","payload":{"session_id":"session:1","event":{"type":"block_event","payload":{"block_id":"block:1","name":"bell","payload":{}}}}}"#;
        assert_eq!(parse_line(bell, 0), None);
        let unknown = r#"{"type":"session_event","payload":{"session_id":"session:1","event":{"type":"block_event","payload":{"block_id":"block:1","name":"program_status_changed","payload":{"id":"","record":{"state":"paused"}}}}}}"#;
        assert_eq!(parse_line(unknown, 0), None, "an unknown state is ignored");
    }
}
