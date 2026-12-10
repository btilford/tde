//! `tde mcp`: the read-only MCP server over stdio (protocol in `tde-mcp`).
//!
//! Every read asks the daemon first, through the process's one link to it
//! ([`crate::daemon_link`]: a short reply timeout, retried no sooner than 5 s after a
//! failure), and reads directly when none answers, as the surfaces do. It never
//! starts a daemon: an agent's MCP server is no place to leave one running from.
//! Start one with `tde daemon --ensure`.
//!
//! Direct reads see what the hooks reported, never what was pushed: pushed records
//! live in the daemon (or wait in its queue for the next one).
//!
//! The push tools are off unless `mcp.allow_push` and `mcp.push_kinds` in the config
//! allow them. A push, unlike a read, does start a daemon when none answers (as `tde
//! push` does): a record that only waits in a queue shows nowhere. With `--no-daemon`,
//! or when no daemon can be had, it is queued in the event log as `tde push
//! --no-daemon` queues it, and the daemon takes it when it runs.

use clap::Args;

/// `tde mcp`.
#[derive(Debug, Args)]
pub struct McpArgs {
    /// Never ask the daemon: read directly, as with none running, and queue pushes in
    /// the event log instead of sending them.
    #[arg(long)]
    no_daemon: bool,
}

#[cfg(not(unix))]
pub fn run(
    _config_path: &std::path::Path,
    args: &McpArgs,
) -> anyhow::Result<std::process::ExitCode> {
    let _ = args.no_daemon;
    anyhow::bail!("tde mcp needs a Unix system; Windows support is a later story")
}

#[cfg(unix)]
pub use unix::run;

#[cfg(unix)]
mod unix {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};
    use serde_json::Value;
    use tde_adapters::tickets::TicketWork;
    use tde_core::{Config, ProfileFilter};
    use tde_proto::ipc::{Failure, Get, Op, Record, Reply};

    use super::McpArgs;
    use crate::daemon_link;

    /// How long `work_item` waits for a ticket source the daemon runs for it.
    const PENDING_WAIT: Duration = Duration::from_secs(10);

    /// How often it asks again meanwhile.
    const PENDING_EVERY: Duration = Duration::from_millis(100);

    /// `tde mcp`: serve stdin and stdout until stdin ends.
    pub fn run(config_path: &Path, args: &McpArgs) -> Result<ExitCode> {
        let reads = Reads {
            config_path: config_path.to_owned(),
            daemon: !args.no_daemon,
        };
        // A config that cannot be read turns the push tools off, never on.
        let kinds = match Config::load_from(config_path) {
            Ok(c) => c.mcp.allowed_kinds(),
            Err(e) => {
                eprintln!("tde mcp: the push tools are off, the config is unreadable: {e}");
                Vec::new()
            }
        };
        let pane = tde_store::event::Panes::from_env(|k| std::env::var(k).ok()).key();
        let mut server =
            tde_mcp::Server::new(reads, "tde", env!("CARGO_PKG_VERSION")).with_push(&kinds, pane);
        server
            .serve(io::stdin().lock(), io::stdout().lock())
            .context("tde mcp: stdio")?;
        Ok(ExitCode::SUCCESS)
    }

    struct Reads {
        config_path: PathBuf,
        /// Ask the daemon first.
        daemon: bool,
    }

    /// What one ask of the daemon came to.
    enum Asked {
        /// Its answer, or the failure it reported.
        Answer(Result<Reply, Failure>),
        /// No daemon answered: read directly.
        Direct,
    }

    impl Reads {
        fn ask(&self, what: impl FnOnce(u32) -> Get) -> Asked {
            if !self.daemon {
                return Asked::Direct;
            }
            daemon_link::get_with(what).map_or(Asked::Direct, Asked::Answer)
        }

        /// The daemon's answer when it gives one that `fits`, else `direct`.
        fn read(
            &self,
            what: impl FnOnce(u32) -> Get,
            fits: impl Fn(&Reply) -> bool,
            direct: impl FnOnce() -> Result<Reply, Failure>,
        ) -> Result<Value, String> {
            let reply = match self.ask(what) {
                Asked::Answer(Ok(r)) if fits(&r) => Ok(r),
                Asked::Answer(Ok(other)) => {
                    eprintln!("tde mcp: an answer that does not fit the question: {other:?}");
                    daemon_link::forget();
                    direct()
                }
                Asked::Answer(Err(f)) => Err(f),
                Asked::Direct => direct(),
            };
            reply
                .map_err(|f| f.to_string())
                .and_then(|r| reply_value(&r))
        }

        fn config(&self) -> Result<Config, Failure> {
            Config::load_from(&self.config_path).map_err(internal)
        }
    }

    impl tde_mcp::Reads for Reads {
        fn snapshot(&self) -> Result<Value, String> {
            self.read(
                |_| Get::Snapshot,
                |r| matches!(r, Reply::Snapshot { .. }),
                || {
                    let snapshot =
                        crate::build_snapshot(&self.config_path, false, ProfileFilter::ALL)
                            .map_err(internal)?;
                    Ok(Reply::Snapshot { snapshot })
                },
            )
        }

        fn needs_you(&self) -> Result<Value, String> {
            self.read(
                |_| Get::NeedsYou,
                |r| matches!(r, Reply::NeedsYou { .. }),
                || crate::daemon::needs_you_reply(&self.config_path, vec![]),
            )
        }

        fn work_item(&self, ticket: &str) -> Result<Value, String> {
            // The sources run where this server runs (the agent's directory), as
            // `tde ticket show` would run them there.
            let cwd = std::env::current_dir().map_err(|e| format!("current directory: {e}"))?;
            let cwd_str = cwd.to_str().map(str::to_owned);
            let direct = || {
                let config = self.config()?;
                let setup = crate::ticket::setup(&config, &self.config_path, None);
                let tickets = TicketWork::new(setup).blocking();
                crate::daemon::work_item_reply(&tickets, ticket, None, &cwd, &[])
            };
            let fits = |r: &Reply| matches!(r, Reply::WorkItem { .. });
            let ask = |ipc: u32| Get::WorkItem {
                ticket: ticket.to_owned(),
                // A daemon of version 1 cannot be told: it runs them in its config
                // file's directory.
                cwd: cwd_str.clone().filter(|_| ipc >= 2),
            };
            // A ticket the daemon has not fetched yet is `pending`: ask again until
            // its source has run, or the wait is over (then say it is still pending).
            let deadline = Instant::now() + PENDING_WAIT;
            loop {
                let v = self.read(ask, fits, direct)?;
                let pending = v.get("pending").and_then(Value::as_bool) == Some(true);
                let waiting = pending && v.get("item").is_none();
                if !waiting || Instant::now() >= deadline {
                    return Ok(v);
                }
                std::thread::sleep(PENDING_EVERY);
            }
        }

        fn context(&self, pane: &str) -> Result<Value, String> {
            self.read(
                |_| Get::Context {
                    pane: pane.to_owned(),
                },
                |r| matches!(r, Reply::Context(_)),
                || crate::daemon::context_reply(pane, &[]),
            )
        }
    }

    impl tde_mcp::Pushes for Reads {
        fn push(&self, source: &str, record: Record) -> Result<(), String> {
            // The daemon checks again; checking here is the same check, without one.
            let checked =
                tde_daemon::validate::check_push(source, None, record).map_err(|f| f.message)?;
            let op = Op::Push {
                source: source.to_owned(),
                ttl: None,
                record: checked.record,
            };
            if self.daemon {
                match send(&self.config_path, op.clone()) {
                    Ok(()) => return Ok(()),
                    Err(Sent::Refused(why)) => return Err(why),
                    Err(Sent::Unreachable(why)) => {
                        eprintln!("tde mcp: no daemon takes the push ({why}); queueing it");
                    }
                }
            }
            crate::push::queue(op).map_err(|e| format!("could not queue the push: {e:#}"))
        }
    }

    /// Why a push did not reach the daemon.
    enum Sent {
        /// The daemon answered and refused it: not to be queued.
        Refused(String),
        /// No daemon answered, or the exchange failed.
        Unreachable(String),
    }

    fn send(config_path: &Path, op: Op) -> Result<(), Sent> {
        use tde_daemon::DaemonError;
        let mut client = crate::daemon::ensure(config_path, "tde mcp")
            .map_err(|e| Sent::Unreachable(format!("{e:#}")))?;
        match client.call(op) {
            Ok(Reply::Pushed { .. }) => Ok(()),
            Ok(other) => Err(Sent::Unreachable(format!("unexpected reply: {other:?}"))),
            Err(DaemonError::Failed(f)) => Err(Sent::Refused(f.message)),
            Err(e) => Err(Sent::Unreachable(e.to_string())),
        }
    }

    /// A reply as the tools give it: the snapshot itself (as `tde snapshot --json`
    /// prints it), else the reply's fields without the wire's `type` tag.
    fn reply_value(r: &Reply) -> Result<Value, String> {
        let mut v = match r {
            Reply::Snapshot { snapshot } => serde_json::to_value(snapshot),
            other => serde_json::to_value(other),
        }
        .map_err(|e| e.to_string())?;
        if let (false, Some(o)) = (matches!(r, Reply::Snapshot { .. }), v.as_object_mut()) {
            o.remove("type");
        }
        Ok(v)
    }

    fn internal(e: impl std::fmt::Display) -> Failure {
        Failure::new(tde_proto::ipc::ErrorCode::Internal, format!("{e:#}"))
    }
}
