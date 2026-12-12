//! `tde hook <agent> <event>`: one status event from an agent or shell (decision 25).
//!
//! Reads the payload on stdin, decodes it ([`tde_store::signal::from_hook`]), and
//! appends the event with the panes from `$REX_BLOCK`, `$TMUX_PANE` and
//! `$ZELLIJ_PANE_ID`. A hook must never break the agent that runs it, so this always
//! exits 0: problems go to stderr, which agents log rather than act on.
//!
//! `tde hook rex events` is the other entry: it reads `rex events --json` lines until
//! EOF, so `rex events --json --all | tde hook rex events` streams Rex's own
//! status into the same log.

use std::io::{self, BufRead as _, IsTerminal as _, Read as _};
use std::process::ExitCode;

use clap::Args;
use serde_json::Value;
use tde_store::{Event, EventLog, Panes, Signal, Source, rex, signal};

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
    // A hook always pipes a payload; at a terminal there is none to wait for.
    let text = if io::stdin().is_terminal() {
        String::new()
    } else {
        read_capped(io::stdin().lock())?
    };
    record_one(
        &log,
        &args.agent,
        &args.event,
        &text,
        Panes::from_env(|k| std::env::var(k).ok()),
        unix_now(),
    )
}

/// The largest payload tde parses. Status needs a few small fields; anything bigger
/// is some event's full tool output or history, so it is read no further and the
/// event is decoded from its name alone.
const PAYLOAD_MAX: u64 = 1 << 20;

/// Up to [`PAYLOAD_MAX`] bytes of `r`. Over the cap: empty, so nothing past it is
/// parsed. The rest is left unread; the agent sees a closed pipe, which hooks ignore.
fn read_capped(r: impl io::Read) -> io::Result<String> {
    let mut buf = Vec::new();
    r.take(PAYLOAD_MAX + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > PAYLOAD_MAX {
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Decode and append one event. An event tde ignores writes nothing and is not an
/// error. When the signal is `Done`, spawns a background snapshot for the
/// matching worktree.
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
        session: h.session.clone(),
        pane: pane.clone(),
        cwd: h.cwd.clone(),
        signal: h.signal.clone(),
        source: Source::Hook,
    })?;

    // At `done`, trigger a background snapshot for the matching worktree.
    // This runs `tde worktree snapshot` asynchronously so the agent is never
    // blocked. Errors are silently dropped — the agent must not break.
    if h.signal == Signal::Done {
        spawn_snapshot(&h.cwd, &pane);
    }

    Ok(())
}

/// Spawn a background `tde worktree snapshot` for this hook's worktree.
fn spawn_snapshot(cwd: &Option<String>, _pane: &Panes) {
    // Find the tde binary and spawn `tde worktree snapshot` in the session's
    // cwd so the snapshot resolver can match the worktree to the directory.
    let snap_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("tde")))
        .or_else(|| {
            std::env::var("PATH").ok().and_then(|path_var| {
                std::env::split_paths(&path_var)
                    .map(|p| p.join("tde"))
                    .find(|p| p.exists())
            })
        });

    if let Some(ref snap_bin) = snap_bin {
        let mut builder = std::process::Command::new(snap_bin);
        builder
            .args(["worktree", "snapshot", "--sink", "vault"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());

        // Set the working directory to the session's cwd so the snapshot
        // resolver can match the worktree by directory.
        if let Some(dir) = cwd {
            builder.current_dir(dir);
        }

        // Drop the child immediately — the background process is fire-and-forget.
        // We don't wait for it so the agent is never blocked.
        let _ = builder.spawn();
    }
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
    fn payloads_over_the_cap_are_not_parsed() {
        let small = br#"{"session_id":"s"}"#;
        assert_eq!(
            read_capped(&small[..]).expect("read"),
            r#"{"session_id":"s"}"#
        );
        let max = usize::try_from(PAYLOAD_MAX).expect("fits");
        let exact = vec![b' '; max];
        assert_eq!(read_capped(&exact[..]).expect("read").len(), max);
        let big = vec![b' '; max + 10];
        assert!(read_capped(&big[..]).expect("read").is_empty());
    }

    #[test]
    fn hermes_events_drop_the_gateway_pane_and_ignored_events_write_nothing() {
        let dir = std::env::temp_dir().join(format!("tde-cli-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = EventLog::new(&dir);
        let pane = Panes {
            tmux: Some("%1".into()),
            ..Panes::default()
        };
        record_one(&log, "claude", "PreCompact", "{}", pane.clone(), 1).expect("ignored");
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
