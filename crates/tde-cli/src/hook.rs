//! `tde hook <agent> <event>`: one status event from an agent or shell (decision 25).
//!
//! Reads the payload on stdin, decodes it ([`tde_store::signal::from_hook`]), and
//! appends the event with the panes from `$REX_BLOCK`, `$TMUX_PANE` and
//! `$ZELLIJ_PANE_ID`. A hook must never break the agent that runs it, so this always
//! exits 0: problems go to stderr, which agents log rather than act on.
//!
//! `tde hook rex events` is the other entry: it reads `rex events --json` lines until
//! EOF, so `rex events --json -s <session> | tde hook rex events` streams Rex's own
//! status into the same log.

use std::io::{self, BufRead as _, IsTerminal as _, Read as _};
use std::process::ExitCode;

use clap::Args;
use serde_json::Value;
use tde_store::{Event, EventLog, Panes, Source, rex, signal};

use crate::unix_now;

#[derive(Debug, Args)]
pub struct HookArgs {
    /// The agent: claude, opencode, pi, hermes, shell, or rex.
    agent: String,
    /// The agent's event name, for example Stop or on_stream_start. `viewed` marks
    /// the agent's result as seen.
    event: String,
}

pub fn run(args: &HookArgs) -> ExitCode {
    if let Err(e) = record(args) {
        eprintln!("tde hook {} {}: {e:#}", args.agent, args.event);
    }
    ExitCode::SUCCESS
}

fn record(args: &HookArgs) -> anyhow::Result<()> {
    let log = EventLog::new(&tde_store::state_dir()?);
    if args.agent == "rex" {
        return rex_stream(&log);
    }
    let mut text = String::new();
    // A hook always pipes a payload; at a terminal there is none to wait for.
    if !io::stdin().is_terminal() {
        io::stdin().read_to_string(&mut text)?;
    }
    record_one(
        &log,
        &args.agent,
        &args.event,
        &text,
        Panes::from_env(|k| std::env::var(k).ok()),
        unix_now(),
    )
}

/// Decode and append one event. An event tde ignores writes nothing and is not an
/// error.
fn record_one(
    log: &EventLog,
    agent: &str,
    event: &str,
    payload: &str,
    pane: Panes,
    at: i64,
) -> anyhow::Result<()> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let Some(h) = signal::from_hook(agent, event, &payload) else {
        return Ok(());
    };
    // Hermes hooks run in the gateway: any pane variable there is the gateway's.
    let pane = if agent == "hermes" {
        Panes::default()
    } else {
        pane
    };
    log.append(&Event {
        at,
        agent: agent.to_owned(),
        event: event.to_owned(),
        session: h.session,
        pane,
        cwd: h.cwd,
        signal: h.signal,
        source: Source::Hook,
    })?;
    Ok(())
}

fn rex_stream(log: &EventLog) -> anyhow::Result<()> {
    for line in io::stdin().lock().lines() {
        if let Some(e) = rex::parse_line(&line?, unix_now()) {
            log.append(&e)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tde_store::Signal;

    use super::*;

    #[test]
    fn hermes_events_drop_the_gateway_pane_and_ignored_events_write_nothing() {
        let dir = std::env::temp_dir().join(format!("tde-cli-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = EventLog::new(&dir);
        let pane = Panes {
            tmux: Some("%1".into()),
            ..Panes::default()
        };
        record_one(&log, "claude", "PreToolUse", "{}", pane.clone(), 1).expect("ignored");
        assert!(log.read_recent(1).expect("read").is_empty());
        record_one(
            &log,
            "hermes",
            "on_stream_start",
            r#"{"session_id":"s"}"#,
            pane,
            2,
        )
        .expect("record");
        record_one(&log, "claude", "Stop", "not json", Panes::default(), 3).expect("record");
        let got = log.read_recent(1).expect("read");
        assert_eq!(got.len(), 2);
        assert!(got[0].pane.is_empty());
        assert_eq!(got[0].key(), "hermes:s");
        assert_eq!(got[1].signal, Signal::Done);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
