//! `tde daemon`: run the local socket, or with `--ensure` start one in the background.
//!
//! The socket, its lock and the protocol live in `tde-daemon`; this is the data
//! behind `get`, read the way the surfaces read it, and the change watchers. The
//! multiplexers are read here once for every surface: one [`MuxPoller`] per server,
//! announced as `panes` when what it read changes. Pushed records (`tde push`, or any
//! producer on the socket) are kept by the server; `get` answers merge them in, and
//! pushes queued in the event log while no daemon ran are taken here.
//!
//! [`MuxPoller`]: tde_adapters::mux::poll::MuxPoller

use clap::{Args, Subcommand};

/// `tde daemon`.
#[derive(Debug, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    command: Option<DaemonCommand>,
    /// Start a daemon in the background unless one already answers, wait until it
    /// does, then exit.
    #[arg(long)]
    ensure: bool,
    /// Set by `--ensure` for the daemon it starts: leave the caller's session and
    /// terminal first.
    #[arg(long, hide = true, conflicts_with = "ensure")]
    detached: bool,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Ask the running daemon what it holds: the multiplexer servers it reads, how
    /// long ago, and their sessions, windows and panes. Exits 1 when none answers.
    Status {
        /// Print the `get panes` reply as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[cfg(not(unix))]
pub fn run(
    _config_path: &std::path::Path,
    args: &DaemonArgs,
) -> anyhow::Result<std::process::ExitCode> {
    let _ = (args.ensure, args.detached, &args.command);
    anyhow::bail!("tde daemon needs a Unix socket; Windows support is a later story")
}

#[cfg(unix)]
pub use unix::run;
#[cfg(unix)]
pub(crate) use unix::{context_reply, ensure, needs_you_reply, work_item_reply};

#[cfg(unix)]
mod unix {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use std::sync::{Mutex, PoisonError};
    use std::time::Instant;

    use anyhow::{Context, Result};
    use tde_adapters::mux::poll::{MuxPoller, Tree, read_tree};
    use tde_adapters::mux::tmux::Tmux;
    use tde_adapters::mux::{self, Env, Rex};
    use tde_adapters::tickets::{Held, TicketWork};
    use tde_adapters::{AdapterError, BoundedRunner, LocalHost, SystemRunner};
    use tde_core::{Config, HostId, MuxKind, Profile, ProfileFilter, TicketId};
    use tde_daemon::validate::{check_mux_server, is_pane_id};
    use tde_daemon::{Client, DaemonError, Hub, Provider, Pushed, Pushes, Server};
    use tde_proto::ipc::{
        AgentPhase, AgentStatusRecord, ContextReply, ErrorCode, Failure, Get, MuxSession,
        PanesReply, PollerRecord, Record, Reply, Target, Topic,
    };
    use tde_store::{EventLog, PUSH_QUEUE, Panes, Phase, Status};

    use super::{DaemonArgs, DaemonCommand};
    use crate::panes;

    /// How long `--ensure` waits for a new daemon to answer.
    const START_WAIT: Duration = Duration::from_secs(5);

    /// How often the watcher looks at the event log.
    const WATCH_EVERY: Duration = Duration::from_secs(1);

    /// How often a multiplexer server is read while someone asks for it or follows
    /// `panes`: the time to live of its poller.
    pub(crate) const PANES_EVERY: Duration = panes::DAEMON_EVERY;

    /// A multiplexer nobody asked about for this long, and nobody follows, is no
    /// longer read.
    const PANES_IDLE: Duration = Duration::from_secs(30);

    /// The most multiplexer pollers the daemon keeps, one per server asked about.
    const MAX_POLLERS: usize = 16;

    /// How long one read of a multiplexer server may take, all its commands together.
    const PANES_BUDGET: Duration = Duration::from_secs(4);

    /// `tde daemon [--ensure]`, `tde daemon status`.
    pub fn run(config_path: &Path, args: &DaemonArgs) -> Result<ExitCode> {
        let state = tde_store::state_dir()?;
        let socket = tde_daemon::default_socket_path(&state);
        if let Some(DaemonCommand::Status { json }) = &args.command {
            return status(&socket, *json);
        }
        if args.ensure {
            let client = ensure(config_path, "tde daemon --ensure")?;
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
        let pushes = server.pushes();
        let log = EventLog::new(&state);
        crate::push::take_queued(&log, &pushes, crate::unix_now());
        let muxes = Arc::new(Muxes::new(hub.clone()));
        {
            let hub = hub.clone();
            let pushes = pushes.clone();
            std::thread::spawn(move || watch_events(&log, &hub, &pushes));
        }
        {
            let muxes = Arc::clone(&muxes);
            std::thread::spawn(move || muxes.watch());
        }
        // Read once: a change to `tickets.sources` takes a daemon restart. The one
        // ticket cache of every surface: each source runs here, once per id and
        // `cache_ttl`, and a run that changes what a surface shows is announced.
        let config = Config::load_from(config_path)?;
        // Where a source runs for a client that does not say where it runs: the
        // config file's directory, never the daemon's own (`/`).
        let config_dir = std::path::absolute(config_path)?
            .parent()
            .map_or_else(|| PathBuf::from("/"), Path::to_owned);
        let tickets = {
            let hub = hub.clone();
            TicketWork::new(crate::ticket::setup(&config, config_path, None))
                .on_change(move || hub.notify(Topic::WorkItems))
        };
        server.serve(Arc::new(Local {
            config_path: config_path.to_owned(),
            config_dir,
            tickets,
            muxes,
            pushes,
        }))?;
        Ok(ExitCode::SUCCESS)
    }

    /// A connection to the daemon of this state dir, as `client`, starting one in the
    /// background if none answers.
    pub(crate) fn ensure(config_path: &Path, client: &str) -> Result<Client> {
        let state = tde_store::state_dir()?;
        let socket = tde_daemon::default_socket_path(&state);
        tde_daemon::ensure(&socket, client, || start(config_path, &state), START_WAIT).with_context(
            || {
                format!(
                    "no daemon answers at {}; its log is {}",
                    socket.display(),
                    log_path(&state).display()
                )
            },
        )
    }

    /// `tde daemon status`: what the running daemon holds of the multiplexers.
    fn status(socket: &Path, json: bool) -> Result<ExitCode> {
        let mut client = match Client::connect(socket, "tde daemon status") {
            Ok(c) => c,
            Err(e) => {
                eprintln!("tde daemon: none answers at {}: {e}", socket.display());
                return Ok(ExitCode::FAILURE);
            }
        };
        // `get pollers` reads what the daemon holds without asking for it: status
        // must not keep a poller alive, read it, or evict another. A daemon before
        // version 4 has only `get panes`, which asks for its own servers.
        let peek = client.ipc() >= 4;
        let what = if peek {
            Get::Pollers
        } else {
            Get::Panes {
                mux: None,
                server: None,
            }
        };
        let reply = match client.get(what)? {
            Reply::Panes(r) => r,
            other => anyhow::bail!("tde daemon: unexpected reply to get panes: {other:?}"),
        };
        if !peek {
            eprintln!(
                "tde daemon: the daemon speaks IPC version {}, before `get pollers`: this \
                 status read its servers and counts as an ask (restart it to update)",
                client.ipc()
            );
        }
        if json {
            crate::emit(&format!("{}\n", serde_json::to_string_pretty(&reply)?))?;
            return Ok(ExitCode::SUCCESS);
        }
        crate::emit(&status_text(
            client.server(),
            socket,
            &reply,
            crate::unix_now(),
        ))?;
        Ok(ExitCode::SUCCESS)
    }

    /// `tde daemon status`'s lines.
    pub(super) fn status_text(server: &str, socket: &Path, r: &PanesReply, now: i64) -> String {
        use std::fmt::Write as _;
        let mut out = format!("{server} at {}\n", socket.display());
        if r.at == 0 {
            let _ = writeln!(
                out,
                "panes: none read yet, re-read every {}s while asked for",
                PANES_EVERY.as_secs()
            );
        } else {
            let _ = writeln!(
                out,
                "panes: read {}s ago, re-read every {}s while asked for",
                (now - r.at).max(0),
                PANES_EVERY.as_secs()
            );
        }
        let mut servers: Vec<(String, Option<String>)> = r
            .sessions
            .iter()
            .map(|s| (mux_name(s), s.server.clone()))
            .collect();
        servers.dedup();
        if servers.is_empty() {
            out.push_str("  no sessions\n");
        }
        for (mux, server) in servers {
            let of: Vec<&MuxSession> = r
                .sessions
                .iter()
                .filter(|s| mux_name(s) == mux && s.server == server)
                .collect();
            let windows: usize = of.iter().map(|s| s.windows.len()).sum();
            let panes: usize = of
                .iter()
                .flat_map(|s| &s.windows)
                .map(|w| w.panes.len())
                .sum();
            let agents = of
                .iter()
                .flat_map(|s| &s.windows)
                .flat_map(|w| &w.panes)
                .filter(|p| p.agent.is_some())
                .count();
            let on = server.map(|s| format!(" ({s})")).unwrap_or_default();
            let _ = writeln!(
                out,
                "  {mux}{on}: {}, {}, {}, {}",
                count(of.len(), "session"),
                count(windows, "window"),
                count(panes, "pane"),
                count(agents, "agent"),
            );
        }
        for w in &r.warnings {
            let _ = writeln!(out, "  warning: {w}");
        }
        let _ = writeln!(
            out,
            "pollers: {} of at most {MAX_POLLERS}, each dropped {}s after its last ask",
            r.pollers.len(),
            PANES_IDLE.as_secs()
        );
        for p in &r.pollers {
            let mux = p.mux.kind().map_or("unknown", MuxKind::name);
            let on = p
                .server
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            let read = p
                .read
                .map_or_else(|| "never read".to_owned(), |s| format!("read {s}s ago"));
            let asked = p
                .asked
                .map_or_else(String::new, |s| format!(", asked {s}s ago"));
            let _ = writeln!(
                out,
                "  {mux}{on}: {read}, every {}ms{asked}, made {}s ago",
                p.every_ms, p.age
            );
        }
        out
    }

    fn mux_name(s: &MuxSession) -> String {
        s.mux.kind().map_or("unknown", MuxKind::name).to_owned()
    }

    fn count(n: usize, what: &str) -> String {
        if n == 1 {
            format!("1 {what}")
        } else {
            format!("{n} {what}s")
        }
    }

    /// The daemon's multiplexer pollers: one per (multiplexer, server) a client asked
    /// about, made on the first ask and dropped once nobody asks for [`PANES_IDLE`]
    /// and nobody follows `panes`. A request that names no server gets the one this
    /// daemon's environment names (tmux: `$TMUX`, else the default socket; Rex:
    /// `$REX_SERVER`, else the local one), as before version 3. At most
    /// [`MAX_POLLERS`]: a new one past that evicts the one asked about longest ago.
    struct Muxes {
        hub: Hub,
        /// The server of each multiplexer this daemon's environment names, as
        /// [`panes::server_of`] gives it, indexed by [`panes::kind_index`].
        own: [Option<String>; 3],
        /// Reads one multiplexer's server ([`read_server`]; a stand-in in tests):
        /// the one named, or with `None` the one this daemon's environment names.
        read: ReadFn,
        /// Puts the agents in their panes ([`fold_agents`]; none in tests).
        fold: fn(&mut [MuxSession]),
        /// Told the sessions a read found that the read before did not: where
        /// spawn lineage infers a parent for one tde did not make
        /// ([`crate::lineage::infer`]; none in tests).
        infer: InferFn,
        /// How long a poller may go unasked before it is no longer read and is
        /// dropped ([`PANES_IDLE`]; shorter in tests).
        idle: Duration,
        /// The most pollers kept ([`MAX_POLLERS`]; fewer in tests).
        max: usize,
        /// Held only to find, add or drop a poller, never across a read.
        pollers: Mutex<Vec<Arc<Watched>>>,
    }

    type ReadFn = Box<dyn Fn(MuxKind, Option<&str>) -> Result<Tree, AdapterError> + Send + Sync>;

    type InferFn = Box<dyn Fn(MuxKind, Option<&str>, &[MuxSession]) + Send + Sync>;

    struct Watched {
        kind: MuxKind,
        /// The server it reads, as [`MuxSession::server`] names it: spelled as the
        /// client that made it spelled it.
        server: Option<String>,
        /// What it is found by: `server` as [`server_key`] gives it, so two
        /// spellings of one tmux socket share this poller.
        key: Option<String>,
        /// Whether that is the server this daemon's environment names, read without
        /// naming it.
        own: bool,
        /// When it was made.
        made: Instant,
        poller: MuxPoller,
        /// When a client last asked for it. Set when it is made, so a new poller is
        /// never the idlest.
        asked: Mutex<Option<Instant>>,
        /// Held across a read and the storing of its view ([`Muxes::refresh`]): a
        /// caller due for a read waits here for the one in flight and then finds
        /// its view stored. A caller with a recent view never takes it.
        refreshing: Mutex<()>,
        /// What the last read gave, as the wire sends it. Locked only to store or
        /// clone it, never across a read.
        view: Mutex<View>,
    }

    #[derive(Debug, Clone, Default, PartialEq)]
    struct View {
        sessions: Vec<MuxSession>,
        warnings: Vec<String>,
        /// Why the last read failed; the sessions are then the read before.
        error: Option<String>,
        /// When it was read, seconds since the Unix epoch; 0 before the first read.
        at: i64,
        /// When it was stored; `None` before the first read.
        stored: Option<Instant>,
    }

    impl Muxes {
        fn new(hub: Hub) -> Self {
            let env = Env::from_process();
            let host = LocalHost::new(SystemRunner, Profile::Personal)
                .host_id()
                .ok();
            let read_env = env.clone();
            let read = Box::new(move |kind, server: Option<&str>| {
                read_server(kind, server, host.as_ref(), &read_env)
            });
            let infer_env = env.clone();
            let mut muxes = Self::with(hub, &env, read, fold_agents);
            muxes.infer = Box::new(move |kind, server, new| {
                crate::lineage::infer(kind, server, new, &infer_env);
            });
            muxes
        }

        fn with(hub: Hub, env: &Env, read: ReadFn, fold: fn(&mut [MuxSession])) -> Self {
            Self {
                hub,
                own: [MuxKind::Rex, MuxKind::Tmux, MuxKind::Zellij]
                    .map(|kind| panes::server_of(kind, env)),
                read,
                fold,
                infer: Box::new(|_, _, _| {}),
                idle: PANES_IDLE,
                max: MAX_POLLERS,
                pollers: Mutex::new(Vec::new()),
            }
        }

        /// The poller of `kind` on `server` (`None`: this daemon's own), made if
        /// there is none, marked asked now; and when it was asked before this.
        fn ask(&self, kind: MuxKind, server: Option<&str>) -> (Arc<Watched>, Option<Instant>) {
            let own = self.own[panes::kind_index(kind)].as_deref();
            let server = server.or(own);
            let key = server_key(kind, server);
            let own_key = server_key(kind, own);
            let mut pollers = lock(&self.pollers);
            let now = Instant::now();
            if let Some(w) = pollers.iter().find(|w| w.kind == kind && w.key == key) {
                let before = lock(&w.asked).replace(now);
                return (Arc::clone(w), before);
            }
            if pollers.len() >= self.max
                && let Some(idlest) = pollers
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, w)| lock(&w.asked).unwrap_or(w.made))
                    .map(|(i, _)| i)
            {
                pollers.swap_remove(idlest);
            }
            let w = Arc::new(Watched {
                kind,
                server: server.map(str::to_owned),
                own: key == own_key,
                key,
                made: now,
                poller: MuxPoller::new(PANES_EVERY),
                asked: Mutex::new(Some(now)),
                refreshing: Mutex::new(()),
                view: Mutex::new(View::default()),
            });
            pollers.push(Arc::clone(&w));
            (w, None)
        }

        /// The poller of this daemon's own server of `kind`, which must have been
        /// asked for, without asking.
        #[cfg(test)]
        fn watched(&self, kind: MuxKind) -> Arc<Watched> {
            let own = server_key(kind, self.own[panes::kind_index(kind)].as_deref());
            self.pollers()
                .into_iter()
                .find(|w| w.kind == kind && w.key == own)
                .expect("asked for")
        }

        /// The pollers kept now.
        fn pollers(&self) -> Vec<Arc<Watched>> {
            lock(&self.pollers).clone()
        }

        /// Drop every poller nobody asked about in the last [`PANES_IDLE`], unless
        /// someone follows `panes`; return the ones kept.
        fn keep_wanted(&self, following: bool) -> Vec<Arc<Watched>> {
            let mut pollers = lock(&self.pollers);
            pollers
                .retain(|w| lock(&w.asked).is_some_and(|t| following || t.elapsed() < self.idle));
            pollers.clone()
        }

        /// Re-read, every [`PANES_EVERY`], each poller asked about in the last
        /// [`PANES_IDLE`], or asked about once and followed now, and announce `panes`
        /// when what it read changed. The others are dropped.
        fn watch(&self) {
            loop {
                // Twice per interval, so a read falls due at most half an interval late.
                std::thread::sleep(PANES_EVERY / 2);
                for w in self.keep_wanted(self.hub.follows(Topic::Panes)) {
                    self.refresh(&w);
                }
            }
        }

        /// Read `w` if its last read is due, keep what it gave, and announce `panes`
        /// if that differs from before.
        fn refresh(&self, w: &Watched) {
            // Held until the view is stored: a caller due for a read that waits here
            // finds this read's view once it gets in.
            let _refreshing = lock(&w.refreshing);
            let named = if w.own { None } else { w.server.as_deref() };
            let polled = w.poller.get(|| (self.read)(w.kind, named));
            if !polled.fresh {
                return;
            }
            let last = lock(&w.view).clone();
            let mut view = View {
                at: polled.at,
                ..View::default()
            };
            // A part of the tree that timed out (a zellij session) is the read
            // failing, as it is for a surface reading on its own.
            let timed_out = |e: &AdapterError| matches!(e, AdapterError::Spawn { source, .. } if source.kind() == std::io::ErrorKind::TimedOut);
            let partial = polled
                .answer
                .as_ref()
                .ok()
                .and_then(|t| t.warnings.iter().find(|e| timed_out(e)))
                .map(|e| format!("{}: {e}", w.kind));
            match &polled.answer {
                Ok(_) if partial.is_some() => {
                    view.sessions = last.sessions.clone();
                    view.at = last.at;
                    view.error = partial;
                }
                Ok(tree) => {
                    view.sessions = panes::to_wire(w.kind, w.server.as_deref(), tree);
                    (self.fold)(&mut view.sessions);
                    // The first read a session is in: before the daemon restarted
                    // counts as never, and a kept row makes that harmless.
                    let new: Vec<MuxSession> = view
                        .sessions
                        .iter()
                        .filter(|s| !last.sessions.iter().any(|l| l.id == s.id))
                        .cloned()
                        .collect();
                    (self.infer)(w.kind, named, &new);
                    view.warnings = tree
                        .warnings
                        .iter()
                        .map(|e| format!("{}: {e}", w.kind))
                        .collect();
                }
                // Not installed: no sessions, and nothing to say.
                Err(e) if panes::missing(e) => {}
                Err(e) => {
                    // The read before stands, and says when it was read.
                    view.sessions = last.sessions.clone();
                    view.at = last.at;
                    view.error = Some(format!("{}: {e}", w.kind));
                }
            }
            let changed = (&last.sessions, &last.warnings, &last.error)
                != (&view.sessions, &view.warnings, &view.error);
            view.stored = Some(Instant::now());
            *lock(&w.view) = view;
            if changed {
                self.hub.notify(Topic::Panes);
            }
        }

        /// What `kind` on `server` (`None`: this daemon's own) holds now for a
        /// surface. While someone asks, the watcher keeps it current, so it is
        /// answered at once, even while a read runs: a slow multiplexer must not make
        /// the surfaces wait past their timeout and read it themselves. Only a view
        /// never read, or left alone since nobody asked for [`PANES_IDLE`], is read
        /// first.
        fn view(&self, kind: MuxKind, server: Option<&str>) -> View {
            // Whether it was asked about lately is judged against the ask before this
            // one: the watcher stops reading a multiplexer nobody asks about, so what
            // it stored then ages even while it is still "recent" by the clock.
            let (w, before) = self.ask(kind, server);
            let kept_current = before.is_some_and(|t| t.elapsed() < self.idle);
            {
                let view = lock(&w.view);
                // Not asked for a while, a view is served only if a follower kept it
                // as fresh as a poller keeps one.
                let fresh = |t: Instant| kept_current || t.elapsed() < 2 * PANES_EVERY;
                if view
                    .stored
                    .is_some_and(|t| t.elapsed() < self.idle && fresh(t))
                {
                    return view.clone();
                }
            }
            self.refresh(&w);
            lock(&w.view).clone()
        }

        /// The reply to `get panes` for `kinds` on `server` (`None`: this daemon's
        /// own). Asked for one multiplexer, a read that failed with nothing read
        /// before it is the request's failure; for all of them it is a warning, and
        /// the reply lists the pollers.
        fn panes(&self, kinds: &[MuxKind], server: Option<&str>) -> Result<PanesReply, Failure> {
            let mut reply = PanesReply {
                at: 0,
                sessions: Vec::new(),
                warnings: Vec::new(),
                pollers: Vec::new(),
            };
            for &kind in kinds {
                let mut view = self.view(kind, server);
                if let Some(asked) = server {
                    // The poller may have been made under another spelling of this
                    // server: the asker finds its sessions under its own.
                    for s in &mut view.sessions {
                        s.server = Some(asked.to_owned());
                    }
                }
                if let Some(e) = &view.error {
                    if kinds.len() == 1 && view.sessions.is_empty() {
                        return Err(Failure::new(ErrorCode::Internal, e.clone()));
                    }
                    reply
                        .warnings
                        .push(format!("{e} (showing the read before)"));
                }
                reply.at = reply.at.max(view.at);
                reply.sessions.extend(view.sessions);
                reply.warnings.extend(view.warnings);
            }
            if kinds.len() > 1 {
                reply.pollers = self.records();
            }
            Ok(reply)
        }

        /// `get pollers`: what every poller holds now, and the pollers, for `tde daemon
        /// status`. Not an ask: no poller is made, read, marked asked or evicted.
        fn held(&self) -> PanesReply {
            let mut pollers = self.pollers();
            pollers.sort_by(|a, b| {
                (panes::kind_index(a.kind), &a.server).cmp(&(panes::kind_index(b.kind), &b.server))
            });
            let mut reply = PanesReply {
                at: 0,
                sessions: Vec::new(),
                warnings: Vec::new(),
                pollers: self.records(),
            };
            for w in pollers {
                let view = lock(&w.view).clone();
                if let Some(e) = view.error {
                    reply
                        .warnings
                        .push(format!("{e} (showing the read before)"));
                }
                reply.at = reply.at.max(view.at);
                reply.sessions.extend(view.sessions);
                reply.warnings.extend(view.warnings);
            }
            reply
        }

        /// Every poller, as `tde daemon status` shows it: by multiplexer, then server.
        fn records(&self) -> Vec<PollerRecord> {
            let secs = |d: Duration| d.as_secs();
            let mut out: Vec<PollerRecord> = self
                .pollers()
                .iter()
                .map(|w| PollerRecord {
                    mux: w.kind.into(),
                    server: w.server.clone(),
                    age: secs(w.made.elapsed()),
                    read: w.poller.age().map(secs),
                    asked: lock(&w.asked).map(|t| secs(t.elapsed())),
                    every_ms: u64::try_from((PANES_EVERY * w.poller.backoff()).as_millis())
                        .unwrap_or(u64::MAX),
                })
                .collect();
            out.sort_by(|a, b| {
                (a.mux.kind().map(panes::kind_index), &a.server)
                    .cmp(&(b.mux.kind().map(panes::kind_index), &b.server))
            });
            out
        }
    }

    /// One read of `kind`'s server as `host`, within [`PANES_BUDGET`]: the one
    /// named (`tmux -S <path>`, `rex -S <server>`, as an argument, never through a
    /// shell), or with `None` the one `env` names.
    fn read_server(
        kind: MuxKind,
        server: Option<&str>,
        host: Option<&HostId>,
        env: &Env,
    ) -> Result<Tree, AdapterError> {
        let host = host.cloned().ok_or_else(|| AdapterError::Parse {
            adapter: "host".to_owned(),
            message: "this machine's host name could not be read".to_owned(),
        })?;
        let runner = BoundedRunner::within(PANES_BUDGET);
        let env = env.clone();
        let m: Box<dyn mux::Mux> = match (kind, server) {
            (MuxKind::Tmux, Some(path)) => {
                Box::new(Tmux::new(runner, host, Profile::Personal, env).on_socket_path(path))
            }
            (MuxKind::Rex, Some(server)) => {
                Box::new(Rex::new(runner, host, Profile::Personal, env).on_server(server))
            }
            _ => mux::local(kind, runner, host, Profile::Personal, env),
        };
        read_tree(m.as_ref(), true)
    }

    /// What a poller of `kind` on `server` is found by. A tmux server is a socket
    /// path: one that exists is canonical, so `/a/./b`, `/a/c/../b` and a link to `/a/b`
    /// share a poller. Anything else (a Rex server, a path that does not exist yet) is
    /// as given.
    fn server_key(kind: MuxKind, server: Option<&str>) -> Option<String> {
        let server = server?;
        if kind == MuxKind::Tmux
            && let Ok(path) = std::fs::canonicalize(server)
            && let Some(path) = path.to_str()
        {
            return Some(path.to_owned());
        }
        Some(server.to_owned())
    }

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Put each live agent in the pane it reported, the newest when two did.
    fn fold_agents(sessions: &mut [MuxSession]) {
        let Ok(statuses) = crate::nav::statuses() else {
            return;
        };
        let live: Vec<(Vec<String>, &Status)> = statuses
            .iter()
            .map(|(_, s)| s)
            .filter(|s| s.phase != Phase::Ended)
            .map(|s| (every_pane_id(&s.pane), s))
            .collect();
        for p in sessions
            .iter_mut()
            .flat_map(|s| &mut s.windows)
            .flat_map(|w| &mut w.panes)
        {
            p.agent = live
                .iter()
                .filter(|(ids, _)| ids.contains(&p.id))
                .map(|(_, s)| *s)
                .max_by_key(|s| s.last)
                .map(record);
        }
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
    /// or modification times. Hooks only append, so this sees every new event. Take
    /// the pushes `tde push --no-daemon` queued there on the same beat; those are
    /// announced by their own topics, not as `agents`.
    fn watch_events(log: &EventLog, hub: &Hub, pushes: &Pushes) {
        let dir = log.dir();
        let mut last = events_signature(dir);
        loop {
            std::thread::sleep(WATCH_EVERY);
            crate::push::take_queued(log, pushes, crate::unix_now());
            let now = events_signature(dir);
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
            .filter(|e| e.file_name() != PUSH_QUEUE)
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((e.path(), m.len(), m.modified().ok()))
            })
            .collect();
        sig.sort();
        sig
    }

    /// The data behind `get`, read fresh each time, as the surfaces read it, but for
    /// the multiplexers, which are read once for every surface.
    struct Local {
        config_path: PathBuf,
        /// Where ticket sources run for a client that names no directory.
        config_dir: PathBuf,
        /// The ticket cache, shared by every connection.
        tickets: TicketWork,
        /// The multiplexer pollers, shared by every connection.
        muxes: Arc<Muxes>,
        /// What producers pushed, kept by the server.
        pushes: Pushes,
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
                Get::NeedsYou => needs_you_reply(&self.config_path, self.pushed_agents()),
                Get::WorkItem { ticket, cwd } => work_item_reply(
                    &self.tickets,
                    ticket,
                    cwd.as_deref(),
                    &self.config_dir,
                    &self.pushes.live(),
                ),
                Get::Context { pane } => context_reply(pane, &self.pushes.live()),
                Get::Panes { mux, server } => {
                    let kinds = match mux {
                        None => vec![MuxKind::Rex, MuxKind::Tmux, MuxKind::Zellij],
                        Some(m) => vec![m.kind().ok_or_else(|| {
                            Failure::new(
                                ErrorCode::Refused,
                                "a multiplexer this daemon does not know",
                            )
                        })?],
                    };
                    if let Some(s) = server {
                        let [kind] = kinds[..] else {
                            return Err(Failure::new(
                                ErrorCode::Refused,
                                "`server` names the server of one multiplexer: send `mux` too",
                            ));
                        };
                        check_mux_server(kind, s)?;
                    }
                    self.muxes
                        .panes(&kinds, server.as_deref())
                        .map(Reply::Panes)
                }
                Get::Pollers => Ok(Reply::Panes(self.muxes.held())),
            }
        }
    }

    impl Local {
        /// The pushed agent statuses, the newest per agent, session and pane. A time
        /// later than now was taken as now when it was pushed.
        fn pushed_agents(&self) -> Vec<AgentStatusRecord> {
            self.pushes
                .live()
                .into_iter()
                .filter_map(|p| match p.record {
                    Record::AgentStatus(a) => Some(a),
                    _ => None,
                })
                .collect()
        }
    }

    /// `get needs_you`: the agents the hooks report waiting on the user, and those in
    /// `pushed` (see [`needs_you_agents`]). What the daemon answers, and what `tde mcp`
    /// reads with no daemon (nothing pushed).
    pub(crate) fn needs_you_reply(
        config_path: &Path,
        pushed: Vec<AgentStatusRecord>,
    ) -> Result<Reply, Failure> {
        let config = Config::load_from(config_path).map_err(internal)?;
        let t = crate::nav::timeouts(&config);
        let now = crate::unix_now();
        let statuses = crate::nav::statuses().map_err(internal)?;
        let agents = needs_you_agents(&statuses, pushed, now, t);
        Ok(Reply::NeedsYou { agents })
    }

    /// `get work_item`: `ticket` from `tickets`, its sources run in `cwd` (checked,
    /// never rewritten), else in `default_dir`, merged with a copy in `pushed`.
    pub(crate) fn work_item_reply(
        tickets: &TicketWork,
        ticket: &str,
        cwd: Option<&str>,
        default_dir: &Path,
        pushed: &[Pushed],
    ) -> Result<Reply, Failure> {
        let id =
            TicketId::new(ticket).map_err(|e| Failure::new(ErrorCode::Refused, e.to_string()))?;
        let cwd = match cwd {
            Some(c) => work_dir(c)?,
            None => default_dir.to_owned(),
        };
        // The daemon's one ticket cache never waits on a source command, and runs one
        // only when the entry is due by its `cache_ttl`. A ticket not fetched yet is
        // absent and `pending`; `changed: work_items` says when it lands. A blocking
        // cache (`tde mcp` with no daemon) runs the sources now. A pushed ticket of
        // the same id merges with it: the newest wins.
        let (held, ran) = tickets.held_in(&id, Some(&cwd));
        let pushed = pushed.iter().rev().find_map(|p| match &p.record {
            Record::WorkItem(t) if t.id == id => Some((t.clone(), p.at)),
            _ => None,
        });
        let pending = held.running;
        let (item, stale) = newest(held, ran, pushed);
        Ok(Reply::WorkItem {
            item,
            stale,
            pending,
        })
    }

    /// `get context`: what the hooks and `pushed` say of `pane` (checked as a pane
    /// id, never rewritten).
    pub(crate) fn context_reply(pane: &str, pushed: &[Pushed]) -> Result<Reply, Failure> {
        if !is_pane_id(pane) {
            return Err(Failure::new(
                ErrorCode::Refused,
                format!("not a pane id: {pane:?}; expected rex:, tmux: or zellij:<id>"),
            ));
        }
        let statuses = crate::nav::statuses().map_err(internal)?;
        // Until the daemon owns the mux state, a pane is known by the agents that
        // report it, and by what producers pushed about it.
        let hooked = statuses
            .iter()
            .map(|(_, s)| s)
            .filter(|s| every_pane_id(&s.pane).iter().any(|p| p == pane))
            .max_by_key(|s| s.last)
            .map(record);
        let ctx = pane_context(pane, hooked, pushed).ok_or_else(|| {
            Failure::new(ErrorCode::NotFound, format!("nothing known about {pane}"))
        })?;
        Ok(Reply::Context(Box::new(ctx)))
    }

    /// Whether the agent a hook reported (`s`) is the one `a` was pushed for: the
    /// same agent, in the same session or the same pane.
    fn same_agent(s: &Status, a: &AgentStatusRecord) -> bool {
        s.agent == a.agent
            && (a.session.is_some() && a.session == s.session
                || a.pane
                    .as_ref()
                    .is_some_and(|p| every_pane_id(&s.pane).contains(p)))
    }

    /// The agents waiting on the user: those the hooks reported, and those pushed as
    /// blocked or failed. An agent both hooked and pushed counts once, by whichever
    /// report is newer.
    fn needs_you_agents(
        statuses: &tde_store::Statuses,
        pushed: Vec<AgentStatusRecord>,
        now: i64,
        t: tde_store::Timeouts,
    ) -> Vec<AgentStatusRecord> {
        let mut hooked: Vec<&Status> = waiting_on_you(statuses, now, t);
        let mut agents = Vec::new();
        for a in pushed {
            let waiting = matches!(a.phase, AgentPhase::Blocked | AgentPhase::Error);
            let newer_than_hooks = statuses
                .iter()
                .map(|(_, s)| s)
                .filter(|s| same_agent(s, &a))
                .all(|s| s.last < a.at);
            if newer_than_hooks {
                // The push is the latest word: a hooked report of it is superseded.
                hooked.retain(|s| !same_agent(s, &a));
                if waiting {
                    agents.push(a);
                }
            }
            // Otherwise the hook's report stands and the push is the same agent again.
        }
        let mut all: Vec<AgentStatusRecord> = hooked.into_iter().map(record).collect();
        all.extend(agents);
        all
    }

    /// The longest `cwd` taken, in bytes.
    const MAX_CWD: usize = 4096;

    /// A client's `cwd`, checked: an absolute path, of no control character, at most
    /// [`MAX_CWD`] bytes. Refused, never rewritten. Whether it exists is the
    /// source's run to find out: a missing one is its error.
    fn work_dir(cwd: &str) -> Result<PathBuf, Failure> {
        let refuse = |why: &str| Failure::new(ErrorCode::Refused, format!("cwd: {why}"));
        if cwd.len() > MAX_CWD {
            return Err(refuse("longer than 4096 bytes"));
        }
        if cwd.chars().any(char::is_control) {
            return Err(refuse("a control character"));
        }
        let p = PathBuf::from(cwd);
        if !p.is_absolute() {
            return Err(refuse("not an absolute path"));
        }
        Ok(p)
    }

    /// The fetched ticket or the pushed one, whichever is newer, and why what is
    /// shown is stale: the fetch's reason, when the fetch is what is shown (or
    /// nothing is). A fetched entry with no run time (forced to run again) is older
    /// than any push.
    fn newest(
        fetched: Held,
        ran: Option<Instant>,
        pushed: Option<(Box<tde_core::ticket::Ticket>, Instant)>,
    ) -> (Option<Box<tde_core::ticket::Ticket>>, Option<String>) {
        match (fetched.ticket, ran, pushed) {
            (Some(f), Some(ran), Some((_, at))) if ran > at => (Some(Box::new(f)), fetched.stale),
            (_, _, Some((p, _))) => (Some(p), None),
            (f, _, None) => (f.map(Box::new), fetched.stale),
        }
    }

    /// The context of `pane`: the agent a hook reported in it (else the newest one
    /// pushed for it), and the links and notes pushed for it. `None` when nothing is
    /// known about it.
    fn pane_context(
        pane: &str,
        hooked: Option<AgentStatusRecord>,
        pushed: &[Pushed],
    ) -> Option<ContextReply> {
        let here = |t: &Target| matches!(t, Target::Pane { id } if id == pane);
        let mut agent = hooked;
        let mut links = Vec::new();
        let mut notes = Vec::new();
        // Oldest first: a later push of an agent for the pane replaces an earlier one.
        for p in pushed {
            match &p.record {
                Record::AgentStatus(a) if a.pane.as_deref() == Some(pane) => {
                    if agent.as_ref().is_none_or(|h| h.at <= a.at) {
                        agent = Some(a.clone());
                    }
                }
                Record::Link(l) if here(&l.target) => links.push(l.clone()),
                Record::Note(n) if n.target.as_ref().is_some_and(here) => notes.push(n.clone()),
                _ => {}
            }
        }
        if agent.is_none() && links.is_empty() && notes.is_empty() {
            return None;
        }
        Some(ContextReply {
            pane: pane.to_owned(),
            work_item: None,
            agent,
            // Checks name a branch or change, not a pane: they join the context
            // once the daemon knows a pane's branch.
            checks: vec![],
            links,
            notes,
        })
    }

    /// The statuses of the agents waiting on you at `now`: the one verdict every
    /// surface counts `? N need you` by ([`tde_core::Attention::needs_you`]).
    pub(crate) fn waiting_on_you(
        statuses: &tde_store::Statuses,
        now: i64,
        t: tde_store::Timeouts,
    ) -> Vec<&Status> {
        statuses
            .iter()
            .map(|(_, s)| s)
            .filter(|s| s.phase != Phase::Ended)
            .filter(|s| s.attention(now, t).needs_you())
            .collect()
    }

    fn internal(e: impl std::fmt::Display) -> Failure {
        Failure::new(ErrorCode::Internal, format!("{e:#}"))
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

        /// Agents in every state, each in a pane of its own: the daemon's `get
        /// needs_you`, the nav's count, the status line's and the dashboard's are one
        /// number, because each asks [`tde_core::Attention::needs_you`] of the same
        /// verdict ([`tde_store::Statuses::attention`]).
        #[test]
        fn need_you_is_one_number_on_every_surface() {
            use tde_core::{Detail, EntityKind, Graph, Item, ItemId, Lenses, NoWork};
            use tde_store::{BlockKind, Event, Signal, Source, Statuses, Timeouts};
            use tde_tui::Dash;
            use tde_tui::nav::NavData;

            let now = 1_700_000_000;
            let host = HostId::new("host-a");
            let event = |n: usize, signal: Signal| Event {
                at: now - 30,
                agent: "claude".into(),
                event: "test".into(),
                session: Some(format!("s{n}")),
                pane: Panes {
                    tmux: Some(format!("%{n}")),
                    ..Panes::default()
                },
                cwd: None,
                signal,
                source: Source::Hook,
            };
            let blocked = |kind| Signal::Blocked {
                kind,
                message: Some("may I?".into()),
            };
            let events = [
                event(1, blocked(BlockKind::Approval)),
                event(2, blocked(BlockKind::Sudo)),
                event(3, Signal::Failed { message: None }),
                event(4, Signal::Working),
                event(5, Signal::Done),
                event(6, Signal::Idle),
                event(7, Signal::SessionEnd),
            ];
            let statuses = Statuses::fold(&events);
            let t = Timeouts::default();
            let want = waiting_on_you(&statuses, now, t).len();
            assert_eq!(want, 3, "two blocked and one failed, none of the rest");

            // The nav's input: a pane for each, the agent added over it, and the
            // verdict of the same statuses.
            let session = ItemId::on_host(EntityKind::Session, &host, "tmux/api");
            let window = ItemId::on_host(EntityKind::Window, &host, "tmux/@1");
            let mut items = vec![
                Item::new(
                    session.clone(),
                    "api",
                    host.clone(),
                    Profile::Personal,
                    Detail::Session {
                        mux: "tmux".into(),
                        attached: true,
                        key: None,
                        server_started: None,
                    },
                ),
                Item::new(
                    window.clone(),
                    "agents",
                    host.clone(),
                    Profile::Personal,
                    Detail::Window { index: 0 },
                )
                .child_of(&session),
            ];
            items.extend((1..=7).map(|n| {
                Item::new(
                    ItemId::on_host(EntityKind::Pane, &host, &format!("tmux/%{n}")),
                    format!("%{n}"),
                    host.clone(),
                    Profile::Personal,
                    Detail::Pane {
                        cwd: Some("/path/to/api".into()),
                        command: Some("claude".into()),
                        chrome: None,
                        title: None,
                        idle: false,
                    },
                )
                .child_of(&window)
            }));
            crate::nav::add_agents(&mut items, &host, &statuses, now, t);
            let data = NavData {
                graph: Graph::build(items).expect("graph"),
                attention: statuses.attention(&host, now, t),
                ..NavData::default()
            };

            let from_status = crate::status::need_you(&Config::default(), data.clone(), now)
                .expect("status count");
            assert_eq!(from_status, want, "the status line");

            let mut nav =
                tde_tui::nav::Nav::new(Lenses::default(), tde_core::lens::NAV_DEFAULT_LENS, now);
            nav.set_data(data.clone());
            assert_eq!(nav.need_you(), want, "the nav");

            let mut dash = Dash::new(Lenses::default(), "work-item", now);
            dash.set_data(&data, &NoWork, None, now);
            let agents_needing = dash
                .model()
                .decisions
                .iter()
                .filter(|d| d.id.as_str().starts_with("agent:"))
                .count();
            assert_eq!(agents_needing, want, "the dashboard");
        }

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

        /// Callers arriving while a read runs wait for it and get its view, never
        /// the empty one from before it was stored.
        #[test]
        fn every_caller_sees_the_read_it_waited_for() {
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let read: ReadFn = Box::new(|_, _| {
                std::thread::sleep(Duration::from_millis(100));
                let host = HostId::new("host-a");
                let session = Item::new(
                    ItemId::on_host(EntityKind::Session, &host, "tmux/api"),
                    "api",
                    host.clone(),
                    Profile::Personal,
                    Detail::Session {
                        mux: "tmux".into(),
                        attached: false,
                        key: Some("$1".into()),
                        server_started: None,
                    },
                );
                Ok(Tree {
                    items: vec![session],
                    ..Tree::default()
                })
            });
            // A slow fold widens the gap between the read and its view being stored.
            let fold = |_: &mut [MuxSession]| std::thread::sleep(Duration::from_millis(100));
            let muxes = Muxes::with(Hub::new(), &Env::default(), read, fold);
            std::thread::scope(|s| {
                for _ in 0..16 {
                    s.spawn(|| {
                        let v = muxes.view(MuxKind::Tmux, None);
                        assert_eq!(v.sessions.len(), 1, "{v:?}");
                        assert!(v.at > 0, "{v:?}");
                    });
                }
            });
        }

        /// Spawn lineage infers a parent once per session: on the first read it is
        /// in, never again while the daemon runs.
        #[test]
        fn only_sessions_new_to_a_read_are_inferred() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicUsize, Ordering};
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let session = |name: &str, key: &str| {
                let host = HostId::new("host-a");
                Item::new(
                    ItemId::on_host(EntityKind::Session, &host, &format!("tmux/{name}")),
                    name,
                    host.clone(),
                    Profile::Personal,
                    Detail::Session {
                        mux: "tmux".into(),
                        attached: false,
                        key: Some(key.into()),
                        server_started: None,
                    },
                )
            };
            let reads = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&reads);
            let read: ReadFn = Box::new(move |_, _| {
                let mut items = vec![session("api", "$1")];
                if counted.fetch_add(1, Ordering::SeqCst) > 0 {
                    items.push(session("web", "$2"));
                }
                Ok(Tree {
                    items,
                    ..Tree::default()
                })
            });
            let seen = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
            let told = Arc::clone(&seen);
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), read, |_| {});
            muxes.infer = Box::new(move |kind, server, new| {
                assert_eq!((kind, server), (MuxKind::Tmux, None));
                lock(&told).push(new.iter().map(|s| s.id.clone()).collect());
            });
            muxes.view(MuxKind::Tmux, None);
            std::thread::sleep(PANES_EVERY + Duration::from_millis(100));
            muxes.refresh(&muxes.watched(MuxKind::Tmux));
            std::thread::sleep(PANES_EVERY + Duration::from_millis(100));
            muxes.refresh(&muxes.watched(MuxKind::Tmux));
            assert_eq!(reads.load(Ordering::SeqCst), 3);
            assert_eq!(
                *lock(&seen),
                [vec!["$1".to_owned()], vec!["$2".to_owned()], Vec::new()]
            );
        }

        /// A mux read slower than a surface waits (2 s) must not hold up a `get
        /// panes` that has a recent tree to answer with.
        #[test]
        fn a_recent_tree_is_answered_while_a_slow_read_runs() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicUsize, Ordering};
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let reads = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&reads);
            let read: ReadFn = Box::new(move |_, _| {
                if counted.fetch_add(1, Ordering::SeqCst) > 0 {
                    std::thread::sleep(Duration::from_secs(3));
                }
                let host = HostId::new("host-a");
                Ok(Tree {
                    items: vec![Item::new(
                        ItemId::on_host(EntityKind::Session, &host, "tmux/api"),
                        "api",
                        host.clone(),
                        Profile::Personal,
                        Detail::Session {
                            mux: "tmux".into(),
                            attached: false,
                            key: Some("$1".into()),
                            server_started: None,
                        },
                    )],
                    ..Tree::default()
                })
            });
            let muxes = Muxes::with(Hub::new(), &Env::default(), read, |_| {});
            assert_eq!(muxes.view(MuxKind::Tmux, None).sessions.len(), 1);
            // Past the poller's interval: the next refresh reads, slowly.
            std::thread::sleep(PANES_EVERY + Duration::from_millis(100));
            std::thread::scope(|s| {
                s.spawn(|| muxes.refresh(&muxes.watched(MuxKind::Tmux)));
                std::thread::sleep(Duration::from_millis(200));
                assert_eq!(reads.load(Ordering::SeqCst), 2, "the slow read runs");
                let started = Instant::now();
                let v = muxes.view(MuxKind::Tmux, None);
                let took = started.elapsed();
                assert_eq!(v.sessions.len(), 1, "{v:?}");
                assert!(took < Duration::from_millis(500), "waited {took:?}");
                let reply = muxes.panes(&[MuxKind::Tmux], None).expect("panes");
                assert_eq!(reply.sessions.len(), 1);
                assert!(started.elapsed() < Duration::from_millis(500));
            });
        }

        /// A read that logs which server it was asked to read, answering one tmux
        /// session named after it.
        fn logged_read(log: &Arc<Mutex<Vec<Option<String>>>>) -> ReadFn {
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let log = Arc::clone(log);
            Box::new(move |_, server: Option<&str>| {
                lock(&log).push(server.map(str::to_owned));
                let host = HostId::new("host-a");
                let name = server.map_or("own", |s| s.rsplit('/').next().unwrap_or(s));
                Ok(Tree {
                    items: vec![Item::new(
                        ItemId::on_host(EntityKind::Session, &host, &format!("tmux/{name}")),
                        name,
                        host.clone(),
                        Profile::Personal,
                        Detail::Session {
                            mux: "tmux".into(),
                            attached: false,
                            key: Some("$1".into()),
                            server_started: None,
                        },
                    )],
                    ..Tree::default()
                })
            })
        }

        /// One poller per (multiplexer, server): each reads its own server, named to
        /// the adapter, and labels its sessions with it; the daemon's own server is
        /// read without naming it, whether a client names it or not.
        #[test]
        fn a_poller_per_server_reads_that_server() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let env = Env {
                tmux: Some("/path/to/tmux-1000/default,1,0".into()),
                ..Env::default()
            };
            let muxes = Muxes::with(Hub::new(), &env, logged_read(&log), |_| {});
            let own = panes::server_of(MuxKind::Tmux, &env);
            assert!(own.is_some());

            let a = muxes.view(MuxKind::Tmux, Some("/path/to/tmux-1000/a"));
            let b = muxes.view(MuxKind::Tmux, Some("/path/to/tmux-1000/b"));
            let mine = muxes.view(MuxKind::Tmux, None);
            let named_own = muxes.view(MuxKind::Tmux, own.as_deref());
            assert_eq!(
                *lock(&log),
                [
                    Some("/path/to/tmux-1000/a".to_owned()),
                    Some("/path/to/tmux-1000/b".to_owned()),
                    None
                ],
                "one read each; the own server is not named, and asked twice is read once"
            );
            assert_eq!(a.sessions[0].name, "a");
            assert_eq!(
                a.sessions[0].server.as_deref(),
                Some("/path/to/tmux-1000/a")
            );
            assert_eq!(
                b.sessions[0].server.as_deref(),
                Some("/path/to/tmux-1000/b")
            );
            assert_eq!(mine.sessions[0].server, own);
            assert_eq!(named_own, mine);

            let records = muxes.records();
            assert_eq!(records.len(), 3, "{records:?}");
            assert!(records.iter().all(|r| r.mux == tde_proto::ipc::Mux::Tmux));
            assert!(
                records
                    .iter()
                    .all(|r| r.read.is_some() && r.asked.is_some())
            );
            assert!(
                records
                    .iter()
                    .all(|r| r.every_ms == 1000 * PANES_EVERY.as_secs())
            );
            // All multiplexers asked: the reply lists the pollers; one asked: not.
            let all = muxes
                .panes(&[MuxKind::Rex, MuxKind::Tmux, MuxKind::Zellij], None)
                .expect("panes");
            assert_eq!(all.pollers.len(), 5, "{:?}", all.pollers);
            let one = muxes.panes(&[MuxKind::Tmux], None).expect("panes");
            assert!(one.pollers.is_empty());
        }

        /// Past the bound, a new poller evicts the one asked about longest ago.
        #[test]
        fn pollers_are_bounded_and_the_idlest_is_evicted() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), logged_read(&log), |_| {});
            muxes.max = 3;
            assert_eq!(MAX_POLLERS, 16);
            let server = |n: u32| format!("/path/to/tmux-1000/s{n}");
            for n in 0..3 {
                muxes.view(MuxKind::Tmux, Some(&server(n)));
                std::thread::sleep(Duration::from_millis(5));
            }
            // s0 asked again: s1 is now the idlest.
            muxes.view(MuxKind::Tmux, Some(&server(0)));
            std::thread::sleep(Duration::from_millis(5));
            muxes.view(MuxKind::Tmux, Some(&server(3)));
            let kept: Vec<_> = muxes
                .records()
                .into_iter()
                .filter_map(|r| r.server)
                .collect();
            assert_eq!(kept, [server(0), server(2), server(3)]);
            // s1 again: made anew (read again), evicting s2.
            let reads = lock(&log).len();
            muxes.view(MuxKind::Tmux, Some(&server(1)));
            assert_eq!(lock(&log).len(), reads + 1);
            let kept: Vec<_> = muxes
                .records()
                .into_iter()
                .filter_map(|r| r.server)
                .collect();
            assert_eq!(kept, [server(0), server(1), server(3)]);
        }

        /// A poller nobody asked about for the idle time is dropped, unless someone
        /// follows `panes`.
        #[test]
        fn an_idle_poller_is_dropped_unless_followed() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), logged_read(&log), |_| {});
            muxes.idle = Duration::from_millis(200);
            muxes.view(MuxKind::Tmux, Some("/path/to/tmux-1000/a"));
            assert_eq!(muxes.keep_wanted(false).len(), 1, "asked lately");
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(muxes.keep_wanted(true).len(), 1, "followed");
            assert!(muxes.keep_wanted(false).is_empty(), "idle and not followed");
            assert!(muxes.records().is_empty());
        }

        /// After no asks for the idle time, the first answer is read first: it does not
        /// serve the tree stored before the watcher stopped.
        #[test]
        fn the_first_ask_after_idle_reads_instead_of_serving_an_old_tree() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicUsize, Ordering};
            let reads = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&reads);
            let read: ReadFn = Box::new(move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(Tree::default())
            });
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), read, |_| {});
            muxes.idle = Duration::from_secs(3);
            muxes.view(MuxKind::Tmux, None);
            assert_eq!(reads.load(Ordering::SeqCst), 1, "the first ask reads");
            muxes.view(MuxKind::Tmux, None);
            assert_eq!(reads.load(Ordering::SeqCst), 1, "a recent ask is answered");
            // The watcher's last read, just before it would stop: the stored view is
            // newer than the idle time, yet the last ask is older than it.
            std::thread::sleep(PANES_EVERY + Duration::from_millis(100));
            muxes.refresh(&muxes.watched(MuxKind::Tmux));
            assert_eq!(reads.load(Ordering::SeqCst), 2, "the watcher read");
            std::thread::sleep(Duration::from_millis(2100));
            muxes.view(MuxKind::Tmux, None);
            assert_eq!(
                reads.load(Ordering::SeqCst),
                3,
                "after idle, the first answer reads first"
            );
        }

        #[test]
        fn a_clients_cwd_is_checked_never_rewritten() {
            assert_eq!(
                work_dir("/path/to/project").ok(),
                Some(PathBuf::from("/path/to/project"))
            );
            for bad in [
                "relative",
                "",
                "/path/to\n/x",
                &format!("/{}", "a".repeat(5000)),
            ] {
                let f = work_dir(bad).expect_err(bad);
                assert_eq!(f.code, ErrorCode::Refused, "{bad:?}");
            }
        }

        #[test]
        fn a_pushed_ticket_and_a_fetched_one_merge_newest_wins() {
            use tde_core::ticket::Ticket;
            let t = |title: &str| -> Ticket {
                serde_json::from_value(serde_json::json!({"id": "ABC-1", "title": title}))
                    .expect("ticket")
            };
            let held = |title: &str, stale: Option<&str>| Held {
                ticket: Some(t(title)),
                stale: stale.map(str::to_owned),
                running: false,
            };
            let early = Instant::now();
            let late = early + Duration::from_secs(5);
            let title = |x: (Option<Box<Ticket>>, Option<String>)| x.0.and_then(|t| t.title);
            let got = newest(
                held("fetched", None),
                Some(late),
                Some((Box::new(t("pushed")), early)),
            );
            assert_eq!(title(got).as_deref(), Some("fetched"));
            let got = newest(
                held("fetched", None),
                Some(early),
                Some((Box::new(t("pushed")), late)),
            );
            assert_eq!(title(got).as_deref(), Some("pushed"));
            let got = newest(
                held("fetched", None),
                None,
                Some((Box::new(t("pushed")), early)),
            );
            assert_eq!(
                title(got).as_deref(),
                Some("pushed"),
                "a forced re-run is older"
            );
            assert_eq!(
                title(newest(held("fetched", None), None, None)).as_deref(),
                Some("fetched")
            );
            let (item, stale) = newest(Held::default(), None, None);
            assert!(item.is_none() && stale.is_none());
            // The stale mark goes with the fetched copy: a newer push is current.
            let (_, stale) = newest(
                held("fetched", Some("s: exited with 3")),
                Some(late),
                Some((Box::new(t("pushed")), early)),
            );
            assert_eq!(stale.as_deref(), Some("s: exited with 3"));
            let (item, stale) = newest(
                held("fetched", Some("s: exited with 3")),
                Some(early),
                Some((Box::new(t("pushed")), late)),
            );
            assert_eq!(item.and_then(|t| t.title).as_deref(), Some("pushed"));
            assert_eq!(stale, None);
            // No ticket at all: why not travels with the empty answer.
            let none = Held {
                stale: Some("s: no answer".to_owned()),
                ..Held::default()
            };
            assert_eq!(newest(none, None, None).1.as_deref(), Some("s: no answer"));
        }

        #[test]
        fn a_panes_context_has_what_was_pushed_for_it() {
            use tde_proto::ipc::{LinkRecord, NoteRecord};
            let agent = |at, phase| AgentStatusRecord {
                agent: "bot".into(),
                phase,
                message: None,
                session: None,
                pane: Some("tmux:%3".into()),
                cwd: None,
                at,
            };
            let pushed = |record| Pushed {
                source: "ci".into(),
                record,
                at: Instant::now(),
            };
            let here = Target::Pane {
                id: "tmux:%3".into(),
            };
            let all = [
                pushed(Record::Note(NoteRecord {
                    text: "deploying".into(),
                    target: Some(here.clone()),
                })),
                pushed(Record::Note(NoteRecord {
                    text: "elsewhere".into(),
                    target: None,
                })),
                pushed(Record::Link(LinkRecord {
                    target: here,
                    url: "https://example.com/run/1".into(),
                    label: None,
                })),
                pushed(Record::AgentStatus(agent(10, AgentPhase::Blocked))),
            ];
            let ctx = pane_context("tmux:%3", None, &all).expect("known");
            assert_eq!(ctx.notes.len(), 1);
            assert_eq!(ctx.links.len(), 1);
            assert_eq!(ctx.agent.map(|a| a.phase), Some(AgentPhase::Blocked));
            // A hook's newer report beats an older push.
            let ctx =
                pane_context("tmux:%3", Some(agent(20, AgentPhase::Working)), &all).expect("known");
            assert_eq!(ctx.agent.map(|a| a.phase), Some(AgentPhase::Working));
            assert!(pane_context("tmux:%9", None, &all).is_none());
        }

        fn pushed_agent(at: i64, phase: AgentPhase) -> AgentStatusRecord {
            AgentStatusRecord {
                agent: "claude".into(),
                phase,
                message: None,
                session: Some("s1".into()),
                pane: Some("tmux:%1".into()),
                cwd: None,
                at,
            }
        }

        fn hooked_blocked(now: i64) -> tde_store::Statuses {
            use tde_store::{BlockKind, Event, Signal, Source, Statuses};
            Statuses::fold(&[Event {
                at: now - 30,
                agent: "claude".into(),
                event: "test".into(),
                session: Some("s1".into()),
                pane: Panes {
                    tmux: Some("%1".into()),
                    ..Panes::default()
                },
                cwd: None,
                signal: Signal::Blocked {
                    kind: BlockKind::Approval,
                    message: None,
                },
                source: Source::Hook,
            }])
        }

        #[test]
        fn an_agent_both_hooked_and_pushed_needs_you_once() {
            let now = 1_700_000_000;
            let t = tde_store::Timeouts::default();
            let statuses = hooked_blocked(now);
            assert_eq!(waiting_on_you(&statuses, now, t).len(), 1);
            // The same agent pushed as blocked too, older or newer than the hook.
            for at in [now - 100, now - 10] {
                let pushed = vec![pushed_agent(at, AgentPhase::Blocked)];
                let got = needs_you_agents(&statuses, pushed, now, t);
                assert_eq!(got.len(), 1, "pushed at {at}: {got:?}");
            }
            // Pushed newer and no longer waiting: it has moved on, and so has the count.
            let moved = vec![pushed_agent(now - 10, AgentPhase::Working)];
            assert!(needs_you_agents(&statuses, moved, now, t).is_empty());
            // A different agent pushed is another one.
            let mut other = pushed_agent(now - 10, AgentPhase::Blocked);
            other.session = Some("s2".into());
            other.pane = Some("tmux:%2".into());
            let got = needs_you_agents(&statuses, vec![other], now, t);
            assert_eq!(got.len(), 2);
        }

        /// A push dated far ahead is stored as now, so a hook's report made after
        /// the push wins, however much later it is read.
        #[test]
        fn a_pushed_time_in_the_future_never_outranks_a_later_hook_report() {
            let now = crate::unix_now();
            let pushes = Pushes::new(Hub::new());
            let far = pushed_agent(now + 86_400, AgentPhase::Working);
            pushes
                .push("ci", None, Record::AgentStatus(far))
                .expect("push");
            let live = pushes.live();
            let kept = live.iter().find_map(|p| match &p.record {
                Record::AgentStatus(a) => Some(a.at),
                _ => None,
            });
            assert!(kept.is_some_and(|at| at <= crate::unix_now()), "{kept:?}");

            // The hook reports after the push, and the daemon reads later still.
            let hooked_at = crate::unix_now() + 1;
            let ctx = pane_context(
                "tmux:%1",
                Some(pushed_agent(hooked_at, AgentPhase::Idle)),
                &live,
            )
            .expect("known");
            assert_eq!(ctx.agent.map(|a| a.phase), Some(AgentPhase::Idle));

            // `needs_you`: the hooked agent is blocked after the push, the push is not
            // newer, so the hook's report stands and the agent counts once.
            let statuses = hooked_blocked(hooked_at + 30);
            let t = tde_store::Timeouts::default();
            let pushed: Vec<_> = live
                .into_iter()
                .filter_map(|p| match p.record {
                    Record::AgentStatus(a) => Some(a),
                    _ => None,
                })
                .collect();
            let got = needs_you_agents(&statuses, pushed, hooked_at + 60, t);
            assert_eq!(got.len(), 1, "{got:?}");
            assert_eq!(got[0].phase, AgentPhase::Blocked);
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
