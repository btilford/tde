//! `tde hook <agent> <event>`: one status event from an agent or shell (decision 25).
//!
//! Reads the payload on stdin, decodes it ([`tde_store::signal::from_hook`]), and
//! appends the event with the panes from `$REX_BLOCK`, `$TMUX_PANE` and
//! `$ZELLIJ_PANE_ID`. A hook must never break the agent that runs it, so this always
//! exits 0: problems go to stderr, which agents log rather than act on.
//!
//! `tde hook tde <event>` writes an event an action can be `on` (`mr.opened`,
//! `pipeline.failed`, `plan.changed`), for a git-spice hook, a CI wrapper or a forge
//! tool to call where the tool has no hook of its own. It is the one form that
//! fails: an event tde does not know is refused, so a typo is seen once.
//!
//! `tde hook rex events` is the other entry: it reads `rex events --json` lines until
//! EOF, so `rex events --json --all | tde hook rex events` streams Rex's own
//! status into the same log.

use std::ffi::OsStr;
use std::io::{self, BufRead as _, IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde_json::Value;
use tde_core::Config;
use tde_core::custom_actions::Event as ActionEvent;
use tde_store::{Event, EventLog, Panes, Signal, Source, rex, signal};

use crate::unix_now;

#[derive(Debug, Args)]
pub struct HookArgs {
    /// The agent: claude, opencode, pi, hermes, shell, or rex. `tde` for an
    /// event an action can be on: `tde hook tde mr.opened`.
    agent: String,
    /// The agent's event name, for example Stop or on_stream_start. `viewed` marks
    /// the agent's result as seen.
    event: String,
}

/// `config` is the global `--config` / `TDE_CONFIG`, read only to decide whether a
/// snapshot is wanted.
pub fn run(args: &HookArgs, config: Option<&Path>) -> ExitCode {
    if args.agent == TDE {
        return notice(&args.event);
    }
    if let Err(e) = record(args, config) {
        eprintln!("tde hook {} {}: {e:#}", args.agent, args.event);
    }
    ExitCode::SUCCESS
}

fn record(args: &HookArgs, config: Option<&Path>) -> anyhow::Result<()> {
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
    let session = record_one(
        &log,
        &args.agent,
        &args.event,
        &text,
        Panes::from_env(|k| std::env::var(k).ok()),
        unix_now(),
        config,
    )?;
    // An agent started in a session tde (or a launcher) spawned inherits
    // `TDE_SPAWN_PARENT`: its hooks say which agent spawned it.
    if let Some(session) = session {
        let raw = std::env::var(tde_core::spawn::SPAWN_PARENT_ENV).ok();
        let tmux = std::env::var("TMUX").ok();
        crate::lineage::record_agent(&session, raw.as_deref(), tmux.as_deref());
    }
    Ok(())
}

/// The agent name of tde's own events.
const TDE: &str = "tde";

/// The events `tde hook tde` writes: those an action can be `on` that no agent's
/// hook reports (`agent.done` is an agent's finished turn).
fn notice_events() -> impl Iterator<Item = ActionEvent> {
    ActionEvent::ALL
        .into_iter()
        .filter(|e| *e != ActionEvent::AgentDone)
}

/// `tde hook tde <event>`: append the event with this pane and directory. An
/// unknown event is refused (exit 2), a log that cannot be written fails (exit 1).
fn notice(event: &str) -> ExitCode {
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
    let Some(e) = ActionEvent::from_name(event).filter(|e| *e != ActionEvent::AgentDone) else {
        let known: Vec<&str> = notice_events().map(ActionEvent::name).collect();
        return Err(UnknownEvent(event.to_owned(), known.join(", ")).into());
    };
    log.append(&Event {
        at,
        agent: TDE.to_owned(),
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

/// Decode and append one event, and return the agent session it names, for its
/// lineage: none for Hermes, whose hooks run in its gateway's environment, and
/// none for an event tde ignores, which writes nothing and is not an error. When
/// the signal is `Done`, spawns a background snapshot for the matching worktree.
fn record_one(
    log: &EventLog,
    agent: &str,
    event: &str,
    payload: &str,
    pane: Panes,
    at: i64,
    config: Option<&Path>,
) -> anyhow::Result<Option<String>> {
    let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    let Some(h) = signal::from_hook(agent, event, &payload) else {
        return Ok(None);
    };
    // Hermes hooks run in the gateway: any pane variable there is the gateway's,
    // and so is any `TDE_SPAWN_PARENT`.
    let in_gateway = agent == "hermes";
    let lineage = h.session.clone().filter(|_| !in_gateway);
    let pane = if in_gateway { Panes::default() } else { pane };
    // At `done`, snapshot the worktree in the background: the agent is never
    // blocked, and a snapshot that fails cannot break it.
    let snapshot_cwd = (h.signal == Signal::Done).then(|| h.cwd.clone()).flatten();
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
    if let Some(dir) = snapshot_cwd {
        spawn_snapshot(&dir, config);
    }
    Ok(lineage)
}

/// Spawn a background `tde worktree snapshot` in the session's cwd, where it finds
/// its worktree. Only when a vault inbox is configured, by `TDE_SNAPSHOT_DIR` or
/// `worktree.snapshot_dir`: without one there is nothing to write, so no process
/// starts on every turn.
fn spawn_snapshot(dir: &str, config: Option<&Path>) {
    let config = config
        .map(Path::to_owned)
        .or_else(|| Config::default_path().ok());
    if !snapshot_wanted(
        std::env::var_os("TDE_SNAPSHOT_DIR").as_deref(),
        config.as_deref(),
    ) {
        return;
    }
    // This process is `tde hook`, so its own executable is the tde to run.
    let Ok(tde) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(tde);
    if let Some(path) = config {
        cmd.arg("--config").arg(path);
    }
    // Fire and forget: the child is not waited for.
    let _ = cmd
        .args(["worktree", "snapshot", "--sink", "vault"])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Whether a snapshot has somewhere to go: `env` (`TDE_SNAPSHOT_DIR`) is set, or the
/// config at `config` sets `worktree.snapshot_dir`. A config that does not load
/// means no: a hook never fails, and never acts on a config it cannot read.
fn snapshot_wanted(env: Option<&OsStr>, config: Option<&Path>) -> bool {
    if env.is_some_and(|d| !d.is_empty()) {
        return true;
    }
    let Some(path) = config.map(PathBuf::from) else {
        return false;
    };
    Config::load_from(&path).is_ok_and(|c| c.worktree.snapshot_dir(&path).is_some())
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
    fn an_event_names_its_agent_session_for_lineage_except_from_hermes() {
        let dir = std::env::temp_dir().join(format!("tde-cli-hook-lineage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = EventLog::new(&dir);
        let payload = r#"{"session_id":"child"}"#;
        let claude = record_one(&log, "claude", "Stop", payload, Panes::default(), 1, None);
        assert_eq!(claude.expect("record").as_deref(), Some("child"));
        let hermes = record_one(
            &log,
            "hermes",
            "on_stream_start",
            payload,
            Panes::default(),
            2,
            None,
        );
        assert_eq!(hermes.expect("record"), None);
        let ignored = record_one(
            &log,
            "claude",
            "PreCompact",
            payload,
            Panes::default(),
            3,
            None,
        );
        assert_eq!(ignored.expect("ignored"), None);
        let _ = std::fs::remove_dir_all(&dir);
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
        record_one(&log, "claude", "PreCompact", "{}", pane.clone(), 1, None).expect("ignored");
        assert!(log.read_recent(1).expect("read").is_empty());
        record_one(
            &log,
            "hermes",
            "on_stream_start",
            r#"{"session_id":"s"}"#,
            pane,
            2,
            None,
        )
        .expect("record");
        record_one(
            &log,
            "claude",
            "Stop",
            "not json",
            Panes::default(),
            3,
            None,
        )
        .expect("record");
        let got = log.read_recent(1).expect("read");
        assert_eq!(got.len(), 2);
        assert!(got[0].pane.is_empty());
        assert_eq!(got[0].key(), "hermes:s");
        assert_eq!(got[1].signal, Signal::Done);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_is_wanted_only_when_env_or_config_names_a_dir() {
        let dir = std::env::temp_dir().join(format!("tde-cli-hook-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let none = dir.join("none.yaml");
        let set = dir.join("set.yaml");
        std::fs::write(&set, "worktree:\n  snapshot_dir: inbox\n").expect("write");
        let bad = dir.join("bad.yaml");
        std::fs::write(&bad, "worktree:\n  snapshot_dir: [\n").expect("write");

        assert!(snapshot_wanted(Some(OsStr::new("/path/to/inbox")), None));
        assert!(!snapshot_wanted(Some(OsStr::new("")), Some(&none)));
        assert!(!snapshot_wanted(None, None));
        assert!(
            !snapshot_wanted(None, Some(&none)),
            "missing file: defaults"
        );
        assert!(snapshot_wanted(None, Some(&set)));
        assert!(!snapshot_wanted(None, Some(&bad)), "config error: no spawn");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tde_events_are_written_as_notices_and_unknown_ones_refused() {
        let dir = std::env::temp_dir().join(format!("tde-cli-hook-notice-{}", std::process::id()));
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
