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
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};
    use serde_json::Value;
    use tde_adapters::tickets::TicketWork;
    use tde_core::{Config, ProfileFilter};
    use tde_daemon::{Client, DaemonError};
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
            push_link: Mutex::new(None),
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
        /// The one connection this session's pushes share, made at the first push: the
        /// daemon's push rate limit is per connection, so a connection per push would
        /// never meet it.
        push_link: Mutex<Option<Client>>,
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
                match self.send(op.clone()) {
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
    #[derive(Debug, PartialEq, Eq)]
    enum Sent {
        /// The daemon answered and refused it, or may have applied it: not to be
        /// queued.
        Refused(String),
        /// No daemon could be had, or the request was never written: queue it.
        Unreachable(String),
    }

    /// What became of one try on a connection.
    #[derive(Debug, PartialEq, Eq)]
    enum Tried {
        Done,
        /// The request was never written to a connection made earlier, most likely
        /// because the daemon went away since: make a new one and try again.
        Stale,
        /// The daemon answered, and it was a refusal: the connection is good.
        Answered(Sent),
        /// The connection failed: drop it.
        Lost(Sent),
    }

    /// Judge the result of `call` on a connection that `reused` or was just made.
    fn judge(result: Result<Reply, DaemonError>, reused: bool) -> Tried {
        match result {
            Ok(Reply::Pushed { .. }) => Tried::Done,
            // Anything else is a daemon that answered: a refusal, never a queue.
            Ok(other) => Tried::Answered(Sent::Refused(format!(
                "the daemon sent an unexpected reply to the push: {other:?}"
            ))),
            Err(DaemonError::Failed(f)) => Tried::Answered(Sent::Refused(f.message)),
            Err(e) if e.unsent() && reused => Tried::Stale,
            Err(e) if e.unsent() => Tried::Lost(Sent::Unreachable(e.to_string())),
            // Written, then no answer: the daemon may have applied it, and a queued
            // copy would apply it twice.
            Err(e) => Tried::Lost(Sent::Refused(format!(
                "the push may have reached the daemon, but its answer did not come ({e}); \
                 not sent again"
            ))),
        }
    }

    impl Reads {
        /// Send `op` on the session's one connection, made (starting a daemon if none
        /// answers) at the first push and made again, once, when it has gone stale.
        fn send(&self, op: Op) -> Result<(), Sent> {
            let mut slot = self
                .push_link
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for _ in 0..2 {
                let reused = slot.is_some();
                if !reused {
                    let client = crate::daemon::ensure(&self.config_path, "tde mcp")
                        .map_err(|e| Sent::Unreachable(format!("{e:#}")))?;
                    *slot = Some(client);
                }
                let Some(client) = slot.as_mut() else {
                    break;
                };
                match judge(client.call(op.clone()), reused) {
                    Tried::Done => return Ok(()),
                    Tried::Answered(s) => return Err(s),
                    Tried::Lost(s) => {
                        *slot = None;
                        return Err(s);
                    }
                    Tried::Stale => *slot = None,
                }
            }
            Err(Sent::Unreachable(
                "no daemon connection could be kept".into(),
            ))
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

    #[cfg(test)]
    mod tests {
        use super::*;
        use tde_proto::ipc::ErrorCode;

        fn io(what: &str) -> DaemonError {
            DaemonError::Io {
                what: what.to_owned(),
                source: io::Error::from(io::ErrorKind::BrokenPipe),
            }
        }

        fn unwritten() -> DaemonError {
            DaemonError::Unsent {
                source: io::Error::from(io::ErrorKind::BrokenPipe),
            }
        }

        #[test]
        fn a_pushed_reply_is_done() {
            assert_eq!(judge(Ok(Reply::Pushed { accepted: 1 }), true), Tried::Done);
        }

        #[test]
        fn an_unexpected_reply_is_a_refusal_not_a_queue() {
            let t = judge(Ok(Reply::Forgotten { removed: 1 }), false);
            let Tried::Answered(Sent::Refused(why)) = t else {
                panic!("{t:?}");
            };
            assert!(why.contains("unexpected reply"), "{why}");
        }

        #[test]
        fn a_failure_the_daemon_reports_is_a_refusal() {
            let f = Failure::new(ErrorCode::Refused, "slow down");
            assert_eq!(
                judge(Err(DaemonError::Failed(f)), true),
                Tried::Answered(Sent::Refused("slow down".into()))
            );
        }

        #[test]
        fn an_error_after_the_write_is_a_refusal_that_says_it_may_have_landed() {
            for e in [DaemonError::Closed, io("reading from the daemon")] {
                let t = judge(Err(e), true);
                let Tried::Lost(Sent::Refused(why)) = t else {
                    panic!("{t:?}");
                };
                assert!(why.contains("may have reached"), "{why}");
            }
        }

        #[test]
        fn a_write_that_failed_retries_on_an_old_connection_and_queues_on_a_new_one() {
            assert_eq!(judge(Err(unwritten()), true), Tried::Stale);
            assert!(matches!(
                judge(Err(unwritten()), false),
                Tried::Lost(Sent::Unreachable(_))
            ));
        }
    }
}
