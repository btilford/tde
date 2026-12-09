//! `tde daemon`: run the local socket, or with `--ensure` start one in the background.
//!
//! The socket, its lock and the protocol live in `tde-daemon`; this is the data
//! behind `get`, read the way the surfaces read it, and the change watcher.
//! Pushes, ticket caching and mux state come with their own stories.

use clap::Args;

/// `tde daemon`.
#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// Start a daemon in the background unless one already answers, wait until it
    /// does, then exit.
    #[arg(long)]
    ensure: bool,
    /// Set by `--ensure` for the daemon it starts: leave the caller's session and
    /// terminal first.
    #[arg(long, hide = true, conflicts_with = "ensure")]
    detached: bool,
}

#[cfg(not(unix))]
pub fn run(
    _config_path: &std::path::Path,
    args: &DaemonArgs,
) -> anyhow::Result<std::process::ExitCode> {
    let _ = (args.ensure, args.detached);
    anyhow::bail!("tde daemon needs a Unix socket; Windows support is a later story")
}

#[cfg(unix)]
pub use unix::run;

#[cfg(unix)]
mod unix {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use anyhow::{Context, Result};
    use tde_adapters::tickets::TicketWork;
    use tde_core::ProfileFilter;
    use tde_core::{Config, TicketId};
    use tde_daemon::{DaemonError, Hub, Provider, Server};
    use tde_proto::ipc::{
        AgentPhase, AgentStatusRecord, ContextReply, ErrorCode, Failure, Get, Reply, Topic,
    };
    use tde_store::{Panes, Phase, Status};

    use super::DaemonArgs;

    /// How long `--ensure` waits for a new daemon to answer.
    const START_WAIT: Duration = Duration::from_secs(5);

    /// How often the watcher looks at the event log.
    const WATCH_EVERY: Duration = Duration::from_secs(1);

    /// `tde daemon [--ensure]`.
    pub fn run(config_path: &Path, args: &DaemonArgs) -> Result<ExitCode> {
        let state = tde_store::state_dir()?;
        let socket = tde_daemon::default_socket_path(&state);
        if args.ensure {
            let client = tde_daemon::ensure(
                &socket,
                "tde daemon --ensure",
                || start(config_path, &state),
                START_WAIT,
            )
            .with_context(|| {
                format!(
                    "no daemon answers at {}; its log is {}",
                    socket.display(),
                    log_path(&state).display()
                )
            })?;
            eprintln!(
                "tde daemon: {} answers at {}",
                client.server(),
                socket.display()
            );
            return Ok(ExitCode::SUCCESS);
        }
        if args.detached {
            // A new session: no controlling terminal, out of the caller's job control.
            nix::unistd::setsid().context("setsid")?;
        }
        let server = match Server::bind(&socket) {
            Ok(s) => s,
            Err(e @ DaemonError::AlreadyRunning(_)) => {
                eprintln!("tde daemon: {e}");
                return Ok(ExitCode::FAILURE);
            }
            Err(e) => return Err(e.into()),
        };
        eprintln!("tde daemon: listening on {}", server.path().display());
        let hub = server.hub();
        std::thread::spawn(move || watch_events(&state, &hub));
        // Read once: a change to `tickets.sources` takes a daemon restart.
        let config = Config::load_from(config_path)?;
        let tickets = TicketWork::new(crate::ticket::setup(&config, config_path, None));
        server.serve(Arc::new(Local {
            config_path: config_path.to_owned(),
            tickets,
        }))?;
        Ok(ExitCode::SUCCESS)
    }

    fn log_path(state: &Path) -> PathBuf {
        state.join("daemon.log")
    }

    /// Start `tde daemon --detached`: it starts its own session (no controlling
    /// terminal), runs from `/`, and writes to the log in the state dir.
    fn start(config_path: &Path, state: &Path) -> std::io::Result<()> {
        fs::create_dir_all(state)?;
        // It runs from `/`, so relative paths are made absolute first: the config, and
        // the state dir it finds the socket by.
        let config_path = std::path::absolute(config_path)?;
        let state = std::path::absolute(state)?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log_path(&state))?;
        Command::new(std::env::current_exe()?)
            .arg("--config")
            .arg(config_path)
            .args(["daemon", "--detached"])
            .env("TDE_STATE_DIR", &state)
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .map(drop)
    }

    /// Announce `agents` whenever the event log's files change: their count, sizes
    /// or modification times. Hooks only append, so this sees every new event.
    fn watch_events(state: &Path, hub: &Hub) {
        let dir = state.join("events");
        let mut last = events_signature(&dir);
        loop {
            std::thread::sleep(WATCH_EVERY);
            let now = events_signature(&dir);
            if now != last {
                last = now;
                hub.notify(Topic::Agents);
            }
        }
    }

    fn events_signature(dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
        let mut sig: Vec<_> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((e.path(), m.len(), m.modified().ok()))
            })
            .collect();
        sig.sort();
        sig
    }

    /// The data behind `get`, read fresh each time, as the surfaces read it.
    struct Local {
        config_path: PathBuf,
        /// The ticket cache, shared by every connection.
        tickets: TicketWork,
    }

    impl Provider for Local {
        fn get(&self, what: &Get) -> Result<Reply, Failure> {
            match what {
                Get::Snapshot => {
                    let snapshot =
                        crate::build_snapshot(&self.config_path, false, ProfileFilter::ALL)
                            .map_err(internal)?;
                    Ok(Reply::Snapshot { snapshot })
                }
                Get::NeedsYou => {
                    let config = self.config()?;
                    let t = crate::nav::timeouts(&config);
                    let now = crate::unix_now();
                    let agents = crate::nav::statuses()
                        .map_err(internal)?
                        .iter()
                        .filter(|(_, s)| s.phase != Phase::Ended)
                        .filter(|(_, s)| s.attention(now, t).needs_you())
                        .map(|(_, s)| record(s))
                        .collect();
                    Ok(Reply::NeedsYou { agents })
                }
                Get::WorkItem { ticket } => {
                    let id = TicketId::new(ticket)
                        .map_err(|e| Failure::new(ErrorCode::Refused, e.to_string()))?;
                    // From the cache the sidebar uses: never waits on a source command,
                    // and runs one only when the entry is due by its `cache_ttl`. A
                    // ticket not fetched yet is absent; ask again.
                    Ok(Reply::WorkItem {
                        item: self.tickets.cached(&id).map(Box::new),
                    })
                }
                Get::Context { pane } => {
                    if !is_pane_id(pane) {
                        return Err(Failure::new(
                            ErrorCode::Refused,
                            format!("not a pane id: {pane:?}; expected rex:, tmux: or zellij:<id>"),
                        ));
                    }
                    let statuses = crate::nav::statuses().map_err(internal)?;
                    // Until the daemon owns the mux state, a pane is known by the agents
                    // that report it.
                    let agent = statuses
                        .iter()
                        .map(|(_, s)| s)
                        .filter(|s| every_pane_id(&s.pane).iter().any(|p| p == pane))
                        .max_by_key(|s| s.last)
                        .map(record)
                        .ok_or_else(|| {
                            Failure::new(ErrorCode::NotFound, format!("nothing known about {pane}"))
                        })?;
                    // The work item, checks, links and notes arrive with pushes.
                    Ok(Reply::Context(Box::new(ContextReply {
                        pane: pane.clone(),
                        work_item: None,
                        agent: Some(agent),
                        checks: vec![],
                        links: vec![],
                        notes: vec![],
                    })))
                }
                Get::Panes { .. } => Err(Failure::new(
                    ErrorCode::Refused,
                    "this daemon does not serve panes yet",
                )),
            }
        }
    }

    impl Local {
        fn config(&self) -> Result<Config, Failure> {
            Config::load_from(&self.config_path).map_err(internal)
        }
    }

    fn internal(e: impl std::fmt::Display) -> Failure {
        Failure::new(ErrorCode::Internal, format!("{e:#}"))
    }

    /// Whether `pane` names a pane as the wire does: `<mux>:<id>`.
    fn is_pane_id(pane: &str) -> bool {
        pane.split_once(':').is_some_and(|(mux, id)| {
            matches!(mux, "rex" | "tmux" | "zellij")
                && !id.is_empty()
                && !id.chars().any(char::is_control)
        })
    }

    /// Every pane an agent reported, as the wire names them (`rex:<block>`,
    /// `tmux:<%N>`, `zellij:<id>`): any of them finds it. [`Panes::key`] picks the
    /// innermost, the one shown.
    fn every_pane_id(p: &Panes) -> Vec<String> {
        [("rex", &p.rex), ("tmux", &p.tmux), ("zellij", &p.zellij)]
            .into_iter()
            .filter_map(|(mux, id)| id.as_ref().map(|id| format!("{mux}:{id}")))
            .collect()
    }

    fn record(s: &Status) -> AgentStatusRecord {
        AgentStatusRecord {
            agent: s.agent.clone(),
            phase: match s.phase {
                Phase::Working => AgentPhase::Working,
                Phase::Blocked { .. } => AgentPhase::Blocked,
                Phase::Idle => AgentPhase::Idle,
                Phase::Done => AgentPhase::Done,
                Phase::Error { .. } => AgentPhase::Error,
                Phase::Ended => AgentPhase::Ended,
            },
            message: s.message(),
            session: s.session.clone(),
            pane: s.pane.key(),
            cwd: s.cwd.clone(),
            at: s.last,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_pane_id_names_the_mux() {
            let p = Panes {
                rex: None,
                tmux: Some("%3".into()),
                zellij: Some("2".into()),
            };
            assert_eq!(every_pane_id(&p), ["tmux:%3", "zellij:2"]);
            assert!(every_pane_id(&Panes::default()).is_empty());
        }

        #[test]
        fn pane_ids_are_checked() {
            for ok in ["tmux:%3", "rex:block-1", "zellij:2"] {
                assert!(is_pane_id(ok), "{ok}");
            }
            for bad in ["", "tmux:", "%3", "screen:1", "tmux:%3\u{1b}[2J"] {
                assert!(!is_pane_id(bad), "{bad:?}");
            }
        }
    }
}
