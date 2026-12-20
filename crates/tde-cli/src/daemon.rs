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

    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::{Condvar, Mutex, PoisonError, Weak};
    use std::time::Instant;

    use anyhow::{Context, Result};
    use tde_adapters::mux::events::{Note, Sink, Source};
    use tde_adapters::mux::poll::{MuxPoller, Tree, read_tree};
    use tde_adapters::mux::rex_control;
    use tde_adapters::mux::tmux::Tmux;
    use tde_adapters::mux::tmux_control::Control;
    use tde_adapters::mux::{self, Env, Rex};
    use tde_adapters::tickets::{Held, Listing, TicketWork};
    use tde_adapters::{AdapterError, BoundedRunner};
    use tde_core::{Config, HostId, MuxKind, Profile, ProfileFilter, TicketId};
    use tde_daemon::validate::{MAX_SERVER_BYTES, check_mux_server, is_pane_id, strip};
    use tde_daemon::{Client, DaemonError, Hub, Provider, Pushed, Pushes, Server};
    use tde_proto::ipc::{
        AgentPhase, AgentStatusRecord, ContextReply, ErrorCode, Failure, Get, ListedItem,
        MAX_LINE_BYTES, MuxSession, PanesReply, PollerRecord, Record, Reply, Target, Topic,
        UnservedRecord,
    };
    use tde_store::{EventLog, PUSH_QUEUE, Panes, Phase, Status};

    use super::{DaemonArgs, DaemonCommand};
    use crate::panes;

    /// How long `--ensure` waits for a new daemon to answer.
    const START_WAIT: Duration = Duration::from_secs(5);

    /// How often the event log is looked at when it cannot be watched (no
    /// inotify, FSEvents or ReadDirectoryChangesW for it).
    const WATCH_EVERY: Duration = Duration::from_secs(1);

    /// How often the event log is looked at while it is watched, in case the watch
    /// missed a change.
    const WATCH_SAFETY: Duration = Duration::from_secs(60);

    /// How often a multiplexer server is read while someone asks for it or follows
    /// `panes` and it has no event source up: the time to live of its poller.
    pub(crate) const PANES_EVERY: Duration = panes::DAEMON_EVERY;

    /// How long after an event the tree is read: one change sends a few at once (a
    /// split: the layout, the active pane, the subscription).
    const DEBOUNCE: Duration = Duration::from_millis(50);

    /// The longest a burst of events holds its read back: a stream that never
    /// pauses for [`DEBOUNCE`] (titles animating in several Rex blocks) is still
    /// read this often.
    const DEBOUNCE_MAX: Duration = Duration::from_millis(150);

    /// How long after a safety re-read finds a change an event may still announce
    /// it before the change counts as missed: tmux's once-a-second check, and a
    /// little more.
    const MISSED_GRACE: Duration = Duration::from_millis(1500);

    /// The first wait before an event source is connected again; it doubles up to
    /// [`RECONNECT_MAX`] while connecting fails.
    const RECONNECT_MIN: Duration = Duration::from_secs(1);
    /// The longest wait before an event source is connected again.
    const RECONNECT_MAX: Duration = Duration::from_secs(30);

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
        // It serves every client, and switches none.
        tde_adapters::mux::serve_no_client();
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
        // Read once: a change to `tickets.sources` or `daemon` takes a daemon
        // restart.
        let config = Config::load_from(config_path)?;
        let mut muxes = Muxes::new(
            hub.clone(),
            config.daemon.reread(),
            AgentTap::new(log.clone(), &state),
        );
        if config.nav.every_window {
            // The multiplexer this daemon was started in, only: a nav on another
            // one asking this daemon for its panes never makes it fill there. One
            // started outside tmux and Rex fills nothing.
            match tde_adapters::mux::detect(&Env::from_process(), None, &tde_adapters::SystemRunner)
            {
                Some(kind @ (MuxKind::Tmux | MuxKind::Rex)) => {
                    let filler = Filler::new(config_path, &state, &socket);
                    muxes.new_windows = Box::new(move |kind| filler.kick(kind));
                    muxes.fill = Some(kind);
                }
                other => eprintln!(
                    "tde daemon: nav.every_window: not started in tmux or Rex ({other:?}); no navs placed"
                ),
            }
        }
        let muxes = Arc::new(muxes);
        if let Some(kind) = muxes.fill {
            // Read from now on, so a window that appears with no nav open anywhere
            // still gets one.
            muxes.ask(kind, None);
        }
        {
            let hub = hub.clone();
            let pushes = pushes.clone();
            let muxes = Arc::clone(&muxes);
            std::thread::spawn(move || {
                watch_events(&log, &pushes, WATCH_SAFETY, || {
                    hub.notify(Topic::Agents);
                    muxes.refold();
                });
            });
        }
        {
            let muxes = Arc::clone(&muxes);
            std::thread::spawn(move || muxes.watch());
        }
        // The one ticket cache of every surface: each source runs here, once per id
        // and `cache_ttl`, and a run that changes what a surface shows is announced.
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
                default_server: false,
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
                "panes: none read yet; read on events, else every {}s, while asked for",
                PANES_EVERY.as_secs()
            );
        } else {
            let _ = writeln!(
                out,
                "panes: current as of {}s ago; read on events, else every {}s, while asked for",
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
            let how = match (&p.events, &p.down) {
                (Some(source), _) => format!("on {source} events, re-read every {}ms", p.every_ms),
                (None, Some(why)) => {
                    format!(
                        "polled every {}ms (warning: events down: {why})",
                        p.every_ms
                    )
                }
                (None, None) => format!("polled every {}ms", p.every_ms),
            };
            let missed = if p.missed > 0 {
                format!(", {} change(s) no event announced", p.missed)
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "  {mux}{on}: {read}, {how}{missed}{asked}, made {}s ago",
                p.age
            );
        }
        if !r.unserved.is_empty() {
            let _ = writeln!(
                out,
                "not served: {}, whose surfaces poll the multiplexer themselves",
                count(r.unserved.len(), "server")
            );
        }
        for u in &r.unserved {
            let mux = u.mux.kind().map_or("unknown", MuxKind::name);
            let on = u.server.as_deref().unwrap_or("default server");
            let _ = writeln!(
                out,
                "  {mux} ({on}): {}, asked {}s ago, {}",
                u.why,
                u.asked,
                count(usize::try_from(u.count).unwrap_or(usize::MAX), "time")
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
        /// ([`crate::lineage::Infer`]; none in tests).
        infer: InferFn,
        /// Told of new windows on this daemon's own server of [`Muxes::fill`]:
        /// where `nav.every_window` runs `tde nav --fill` ([`Filler`]; none in
        /// tests).
        new_windows: WindowsFn,
        /// With `nav.every_window`, the multiplexer this daemon was started in:
        /// its own server there is kept read even when nobody asks or follows
        /// (`nav.every_window` must see a window appear with no nav open anywhere),
        /// is never evicted, and is the only one whose new windows are told.
        fill: Option<MuxKind>,
        /// How long a poller may go unasked before it is no longer read and is
        /// dropped ([`PANES_IDLE`]; shorter in tests).
        idle: Duration,
        /// The most pollers kept ([`MAX_POLLERS`]; fewer in tests).
        max: usize,
        /// Held only to find, add or drop a poller, never across a read.
        pollers: Mutex<Vec<Arc<Watched>>>,
        /// Starts a server's event source ([`connect_source`]; none in tests unless
        /// a test gives one): `None` from it means the multiplexer has none.
        connect: Option<ConnectFn>,
        /// The safety re-read of a server whose event source is up: an event it
        /// missed costs at most this (`daemon.reread`).
        reread: Duration,
        /// Rung by an event source, so the watcher reads at once.
        wake: Arc<Wake>,
        /// The asks this daemon could not serve lately, whose surfaces read the
        /// multiplexer themselves: `tde daemon status` says so. Each kept for
        /// `idle` after its last ask, at most `max`.
        unserved: Mutex<Vec<Unserved>>,
    }

    /// An ask for a multiplexer's panes the daemon could not serve.
    #[derive(Debug, Clone)]
    struct Unserved {
        kind: MuxKind,
        /// As asked; `None` for the multiplexer's default server.
        server: Option<String>,
        why: String,
        last: Instant,
        count: u64,
    }

    /// How a poller's event source is started ([`connect_source`]); a test's
    /// stand-in. Shared by every poller's follow thread.
    type ConnectFn = Arc<ConnectFnInner>;

    /// The watcher's bell: an event source rings it, the watcher waits on it.
    #[derive(Default)]
    struct Wake {
        rung: Mutex<bool>,
        bell: Condvar,
    }

    impl Wake {
        fn ring(&self) {
            *lock(&self.rung) = true;
            self.bell.notify_all();
        }

        /// Wait until rung or `most` has passed.
        fn wait(&self, most: Duration) {
            let rung = lock(&self.rung);
            let (mut rung, _) = self
                .bell
                .wait_timeout_while(rung, most, |r| !*r)
                .unwrap_or_else(PoisonError::into_inner);
            *rung = false;
        }
    }

    /// Where a server's event source is.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    enum LinkState {
        /// None: the multiplexer has none (zellij), or none was tried yet. Polled.
        #[default]
        None,
        /// Down, and why: polled at [`PANES_EVERY`] while it is connected again.
        Down(String),
        /// Up, and what it is: read on its events and the safety re-read only.
        Up(String),
    }

    /// A poller's event source as the poller sees it: up or down, what came that is
    /// not read yet, and what the safety re-reads found.
    #[derive(Debug, Default)]
    struct Link {
        state: LinkState,
        /// The first event not read yet: the next read must start after it.
        dirty: Option<Instant>,
        /// The last event not read yet: the read waits until none came for
        /// [`DEBOUNCE`].
        last: Option<Instant>,
        /// The read an event asked for failed: read on the poller's own clock (its
        /// back-off) until one succeeds, rather than wait for the safety re-read.
        retry: bool,
        /// A safety re-read found a change no event had announced yet: an event
        /// may still be on its way (tmux checks titles and commands every second).
        /// Counted as missed once [`MISSED_GRACE`] passes with no event.
        unannounced: Option<Instant>,
        /// Safety re-reads that found a change no event announced.
        missed: u64,
    }

    /// Whether `now` has a window `before` did not: on the first read, any window.
    fn has_new_window(before: &[MuxSession], now: &[MuxSession]) -> bool {
        let ids = |sessions: &[MuxSession]| -> std::collections::HashSet<(String, String)> {
            sessions
                .iter()
                .flat_map(|s| s.windows.iter().map(|w| (s.id.clone(), w.id.clone())))
                .collect()
        };
        let before = ids(before);
        ids(now).iter().any(|w| !before.contains(w))
    }

    /// Runs `tde nav --fill <mux>` for `nav.every_window`, one run at a time: a
    /// kick while one runs runs it once more after, however many kicks came. A run
    /// that leaves a window without a nav (one Rex does not show yet, one too small
    /// to split) is run again on a timer, [`FILL_RETRY`] doubled after each such
    /// run up to [`FILL_RETRY_MAX`], until one leaves none: a window that only
    /// becomes shown is no new window, so no read would kick a fill for it.
    ///
    /// What a fill says (a window it could not give a nav) goes to the daemon's log
    /// once, not at every retry: a window too small to split would otherwise be
    /// logged every [`FILL_RETRY_MAX`] for as long as it stays small. A fill that
    /// leaves none forgets what was said, so a later failure is logged again.
    ///
    /// A fill killed at [`FILL_LIMIT`], or one that could not start, is not retried
    /// on the timer: one that always hangs would hold up every fill for that long
    /// at each retry. The next new window runs it again.
    struct Filler {
        /// Runs one fill, giving each line it says to the callback: whether it left
        /// a window to try again.
        run: RunFillFn,
        /// The first wait before a retry ([`FILL_RETRY`]; shorter in tests).
        retry: Duration,
        /// Where a line a fill says goes (the daemon's log; a stand-in in tests).
        log: Box<dyn Fn(&str) + Send + Sync>,
        /// The lines logged since the last fill that left no window.
        said: Mutex<Vec<String>>,
        fill: Mutex<FillState>,
    }

    type RunFillFn = Box<dyn Fn(MuxKind, &mut dyn FnMut(&str)) -> Fill + Send + Sync>;

    /// The most lines [`Filler::said`] keeps; past that it starts over.
    const SAID_MAX: usize = 256;

    /// What one fill did.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Fill {
        /// Every window has a nav or was seen.
        Done,
        /// A window was left without one, to be tried again.
        Left,
        /// It could not start, or ran past [`FILL_LIMIT`] and was killed: not
        /// tried again until a new window kicks it, and what it said stays said,
        /// so the same failure at each kick is logged once.
        Failed,
    }

    #[derive(Default)]
    struct FillState {
        running: bool,
        again: Vec<MuxKind>,
        /// Each multiplexer's retries, by [`panes::kind_index`].
        retries: [Retry; 3],
    }

    /// The retries of one multiplexer's fill.
    #[derive(Debug, Clone, Copy, Default)]
    struct Retry {
        /// The wait before the next retry, once a fill left a window; `None` after
        /// one that left none.
        next: Option<Duration>,
        /// Whether a retry is waiting to run.
        pending: bool,
    }

    /// The longest one `tde nav --fill` may run before it is killed.
    const FILL_LIMIT: Duration = Duration::from_secs(60);

    /// The first wait before a fill that left a window is run again.
    const FILL_RETRY: Duration = Duration::from_secs(5);

    /// The longest wait between such retries.
    const FILL_RETRY_MAX: Duration = Duration::from_secs(300);

    impl Filler {
        fn new(config_path: &Path, state: &Path, socket: &Path) -> Arc<Self> {
            let (config_path, state, socket) =
                (config_path.to_owned(), state.to_owned(), socket.to_owned());
            Self::with(
                Box::new(move |kind, say| run_fill(&config_path, &state, &socket, kind, say)),
                FILL_RETRY,
                Box::new(|line| eprintln!("{line}")),
            )
        }

        fn with(
            run: RunFillFn,
            retry: Duration,
            log: Box<dyn Fn(&str) + Send + Sync>,
        ) -> Arc<Self> {
            Arc::new(Self {
                run,
                retry,
                log,
                said: Mutex::new(Vec::new()),
                fill: Mutex::new(FillState::default()),
            })
        }

        /// Log `line` unless it was logged since the last fill that left none.
        fn say(&self, line: &str) {
            let mut said = lock(&self.said);
            if said.iter().any(|l| l == line) {
                return;
            }
            if said.len() >= SAID_MAX {
                said.clear();
            }
            said.push(line.to_owned());
            (self.log)(line);
        }

        fn kick(self: &Arc<Self>, kind: MuxKind) {
            {
                let mut st = lock(&self.fill);
                if !st.again.contains(&kind) {
                    st.again.push(kind);
                }
                if st.running {
                    return;
                }
                st.running = true;
            }
            let me = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("nav-fill".to_owned())
                .spawn(move || {
                    loop {
                        let next = {
                            let mut st = lock(&me.fill);
                            if st.again.is_empty() {
                                st.running = false;
                                return;
                            }
                            st.again.remove(0)
                        };
                        let fill = (me.run)(next, &mut |line| me.say(line));
                        if fill == Fill::Done {
                            lock(&me.said).clear();
                        }
                        me.after(next, fill);
                    }
                });
            if let Err(e) = spawned {
                // Not stuck on a run that never started: the next kick tries again.
                lock(&self.fill).running = false;
                eprintln!("tde daemon: nav --fill: {e}");
            }
        }

        /// After a fill of `kind`: none left (or it failed), the retries stop; else
        /// one is due after the wait, unless one is due already.
        fn after(self: &Arc<Self>, kind: MuxKind, fill: Fill) {
            let at = panes::kind_index(kind);
            let wait = {
                let mut st = lock(&self.fill);
                let retry = &mut st.retries[at];
                if fill != Fill::Left {
                    retry.next = None;
                    return;
                }
                if retry.pending {
                    return;
                }
                let wait = retry.next.unwrap_or(self.retry);
                retry.next = Some((wait * 2).min(FILL_RETRY_MAX.max(self.retry)));
                retry.pending = true;
                wait
            };
            let me = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("nav-fill-retry".to_owned())
                .spawn(move || {
                    std::thread::sleep(wait);
                    lock(&me.fill).retries[at].pending = false;
                    me.kick(kind);
                });
            if let Err(e) = spawned {
                lock(&self.fill).retries[at].pending = false;
                eprintln!("tde daemon: nav --fill: {e}");
            }
        }
    }

    /// Run `tde nav --fill` on `kind` with this daemon's state directory and
    /// socket, given to each fill and by it to the navs it opens: they talk to this
    /// daemon, never start another. Each line it prints to stderr, and each of its
    /// own failures, is given to `say`.
    fn run_fill(
        config_path: &Path,
        state: &Path,
        socket: &Path,
        kind: MuxKind,
        say: &mut dyn FnMut(&str),
    ) -> Fill {
        let mux = match kind {
            MuxKind::Tmux => "tmux",
            MuxKind::Rex => "rex",
            MuxKind::Zellij => return Fill::Done,
        };
        let argv = match crate::split::tde_argv(config_path, &["nav", "--fill", mux]) {
            Ok(a) => a,
            Err(e) => {
                say(&format!("tde daemon: nav --fill: {e:#}"));
                return Fill::Failed;
            }
        };
        let child = Command::new(&argv[0])
            .args(&argv[1..])
            .env("TDE_STATE_DIR", state)
            .env(tde_daemon::SOCKET_VAR, socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                say(&format!("tde daemon: nav --fill: {e}"));
                return Fill::Failed;
            }
        };
        // Read as it comes, so a fill that says much never blocks on a full pipe.
        let lines = child.stderr.take().map(|err| {
            std::thread::spawn(move || {
                use std::io::BufRead as _;
                std::io::BufReader::new(err)
                    .lines()
                    .map_while(Result::ok)
                    .collect::<Vec<String>>()
            })
        });
        let said = |say: &mut dyn FnMut(&str)| {
            for line in lines.and_then(|t| t.join().ok()).unwrap_or_default() {
                say(&line);
            }
        };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                // A run that failed outright (a bad config) is not tried again
                // until a window appears: only one that left a window is.
                Ok(Some(status)) => {
                    said(say);
                    return if status.code() == Some(i32::from(crate::nav::FILL_LEFT)) {
                        Fill::Left
                    } else {
                        Fill::Done
                    };
                }
                Ok(None) if start.elapsed() < FILL_LIMIT => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    said(say);
                    say(&format!(
                        "tde daemon: nav --fill {mux}: killed after {FILL_LIMIT:?}"
                    ));
                    return Fill::Failed;
                }
            }
        }
    }

    type ReadFn = Box<dyn Fn(MuxKind, Option<&str>) -> Result<Tree, AdapterError> + Send + Sync>;

    type InferFn = Box<dyn Fn(MuxKind, Option<&str>, &[MuxSession]) + Send + Sync>;

    /// Told that a read of this daemon's own server of a multiplexer found windows
    /// the read before did not (every window on the first read).
    type WindowsFn = Box<dyn Fn(MuxKind) + Send + Sync>;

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
        /// Its event source. Locked only to look or mark, never across a read; never
        /// while `view` is held.
        link: Mutex<Link>,
    }

    impl Watched {
        fn up(&self) -> bool {
            matches!(lock(&self.link).state, LinkState::Up(_))
        }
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
        fn new(hub: Hub, reread: Duration, tap: AgentTap) -> Self {
            let env = Env::from_process();
            let host = crate::lineage::local_host();
            let infer = crate::lineage::Infer::new(host.clone(), env.clone());
            let read_env = env.clone();
            let read = Box::new(move |kind, server: Option<&str>| {
                read_server(kind, server, host.as_ref(), &read_env)
            });
            let mut muxes = Self::with(hub, &env, read, fold_agents);
            muxes.infer = Box::new(move |kind, server, new| infer.sessions(kind, server, new));
            let cache = env.rex_cache.clone();
            let own_rex = muxes.own[panes::kind_index(MuxKind::Rex)].clone();
            let tap = Arc::new(tap);
            muxes.connect = Some(Arc::new(move |kind, server, sink| {
                // The agents' events come on the stream of the Rex server the hooks'
                // `rex events` pipe would read: this daemon's own.
                let tap = (kind == MuxKind::Rex && server == own_rex.as_deref()).then(|| tap.tap());
                connect_source(kind, server, cache.as_deref(), sink, tap)
            }));
            muxes.reread = reread;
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
                new_windows: Box::new(|_| {}),
                fill: None,
                idle: PANES_IDLE,
                max: MAX_POLLERS,
                pollers: Mutex::new(Vec::new()),
                connect: None,
                reread: tde_core::DaemonConfig::DEFAULT_REREAD,
                wake: Arc::new(Wake::default()),
                unserved: Mutex::new(Vec::new()),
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
                    // The server `nav.every_window` fills is kept, asked or not.
                    .filter(|(_, w)| !self.fills(w))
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
                link: Mutex::new(Link::default()),
            });
            pollers.push(Arc::clone(&w));
            self.start_link(&w);
            (w, None)
        }

        /// Start `w`'s event source in a thread of its own, if its multiplexer has
        /// one. The thread holds `w` weakly: when `w` is dropped, it stops it.
        fn start_link(&self, w: &Arc<Watched>) {
            let Some(connect) = self.connect.clone() else {
                return;
            };
            let weak = Arc::downgrade(w);
            let wake = Arc::clone(&self.wake);
            let _ = std::thread::Builder::new()
                .name("mux-events".to_owned())
                .spawn(move || follow(&weak, connect.as_ref(), &wake));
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

        /// Whether `w` is the server `nav.every_window` fills: this daemon's own,
        /// of the multiplexer it was started in.
        fn fills(&self, w: &Watched) -> bool {
            w.own && self.fill == Some(w.kind)
        }

        /// The pollers kept now.
        fn pollers(&self) -> Vec<Arc<Watched>> {
            lock(&self.pollers).clone()
        }

        /// Drop every poller nobody asked about in the last [`PANES_IDLE`], unless
        /// someone follows `panes`; return the ones kept.
        fn keep_wanted(&self, following: bool) -> Vec<Arc<Watched>> {
            let mut pollers = lock(&self.pollers);
            pollers.retain(|w| {
                self.fills(w)
                    || lock(&w.asked).is_some_and(|t| following || t.elapsed() < self.idle)
            });
            pollers.clone()
        }

        /// Keep each poller asked about in the last [`PANES_IDLE`], or asked about
        /// once and followed now, current, and announce `panes` when what it read
        /// changed. The others are dropped. A server whose event source is up is read
        /// when it reports a change, and every `reread`; any other is read every
        /// [`PANES_EVERY`].
        fn watch(&self) {
            loop {
                // Twice per interval, so a poll falls due at most half an interval
                // late; at once when an event source rings.
                self.wake.wait(PANES_EVERY / 2);
                for w in self.keep_wanted(self.hub.follows(Topic::Panes)) {
                    self.tend(&w);
                }
            }
        }

        /// Read `w` if it is due: on an event (once [`DEBOUNCE`] has passed, so a
        /// burst is one read), on the safety re-read, or as a poll when its event
        /// source is not up.
        fn tend(&self, w: &Watched) {
            let (up, dirty) = {
                let link = lock(&w.link);
                (matches!(link.state, LinkState::Up(_)), link.dirty)
            };
            if !up {
                self.refresh(w);
                return;
            }
            if let Some(first) = dirty {
                // A burst (a split is several events) is one read: wait until no
                // event came for the debounce.
                loop {
                    let last = lock(&w.link).last.unwrap_or(first);
                    let Some(left) = DEBOUNCE.checked_sub(last.elapsed()) else {
                        break;
                    };
                    let Some(cap) = DEBOUNCE_MAX.checked_sub(first.elapsed()) else {
                        break;
                    };
                    std::thread::sleep(left.min(cap));
                }
                {
                    let mut link = lock(&w.link);
                    link.dirty = None;
                    link.last = None;
                    // The change the safety re-read found was announced after all.
                    link.unannounced = None;
                }
                if self.read(w, Some(first)).failed {
                    lock(&w.link).retry = true;
                }
                return;
            }
            {
                let mut link = lock(&w.link);
                if link
                    .unannounced
                    .is_some_and(|t| t.elapsed() >= MISSED_GRACE)
                {
                    link.unannounced = None;
                    link.missed += 1;
                }
            }
            if lock(&w.link).retry {
                let o = self.read(w, None);
                if o.fresh && !o.failed {
                    lock(&w.link).retry = false;
                }
                return;
            }
            let due = lock(&w.view)
                .stored
                .is_none_or(|t| t.elapsed() >= self.reread);
            if due && self.read(w, Some(Instant::now())).moved {
                // The tree changed in a way an event announces, and none has yet.
                lock(&w.link).unannounced.get_or_insert_with(Instant::now);
            }
        }

        /// Read `w` if its last read is due, keep what it gave, and announce `panes`
        /// if that differs from before.
        fn refresh(&self, w: &Watched) {
            let _ = self.read(w, None);
        }

        /// Read `w`: with `since`, unless a read started after it; else if its last
        /// read is older than its time to live. Keep what it gave, and announce
        /// `panes` if that differs from before.
        fn read(&self, w: &Watched, since: Option<Instant>) -> ReadOutcome {
            // Held until the view is stored: a caller due for a read that waits here
            // finds this read's view once it gets in.
            let _refreshing = lock(&w.refreshing);
            let named = if w.own { None } else { w.server.as_deref() };
            let read = || (self.read)(w.kind, named);
            let polled = match since {
                Some(t) => w.poller.get_after(t, read),
                None => w.poller.get(read),
            };
            if !polled.fresh {
                return ReadOutcome::default();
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
                    if self.fills(w) && has_new_window(&last.sessions, &view.sessions) {
                        (self.new_windows)(w.kind);
                    }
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
            let outcome = ReadOutcome {
                fresh: true,
                moved: view.error.is_none() && evented(&last.sessions) != evented(&view.sessions),
                failed: view.error.is_some(),
            };
            view.stored = Some(Instant::now());
            *lock(&w.view) = view;
            if changed {
                self.hub.notify(Topic::Panes);
            }
            outcome
        }

        /// Put the agents in the panes of every view again, with no read of a
        /// multiplexer, and announce `panes` if one changed: the event log changed.
        fn refold(&self) {
            let mut changed = false;
            for w in self.pollers() {
                // As a read does: a read in flight folded the log before this
                // change and would store over this fold.
                let _refreshing = lock(&w.refreshing);
                let (stored, mut sessions) = {
                    let view = lock(&w.view);
                    (view.stored.is_some(), view.sessions.clone())
                };
                if !stored {
                    continue;
                }
                // Folded without the view held: it reads the event log.
                let before = sessions.clone();
                (self.fold)(&mut sessions);
                if sessions != before {
                    lock(&w.view).sessions = sessions;
                    changed = true;
                }
            }
            if changed {
                self.hub.notify(Topic::Panes);
            }
        }

        /// `w`'s view as served: while its event source is up and no change waits
        /// to be read, it is current now, whenever it was read.
        fn served(&self, w: &Watched) -> View {
            let current = {
                let link = lock(&w.link);
                matches!(link.state, LinkState::Up(_)) && link.dirty.is_none()
            };
            let mut view = lock(&w.view).clone();
            if current && view.stored.is_some() && view.error.is_none() {
                view.at = crate::unix_now();
            }
            view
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
            // An event source that is up keeps it current; past the safety re-read
            // (missed by a watcher that stopped), read it first.
            if w.up()
                && lock(&w.view)
                    .stored
                    .is_some_and(|t| t.elapsed() < self.reread)
            {
                return self.served(&w);
            }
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

        /// The reply to `get panes` for `kinds` on `server`: with neither `server`
        /// nor `default_server`, this daemon's own. What it cannot serve to a
        /// surface (a server it refuses, the default server when its own
        /// environment names another, a read that failed or found no sessions) the
        /// surface reads for itself: noted for `tde daemon status`.
        fn serve(
            &self,
            kinds: &[MuxKind],
            server: Option<&str>,
            default_server: bool,
        ) -> Result<PanesReply, Failure> {
            let one = match kinds {
                [kind] => Some(*kind),
                _ => None,
            };
            if server.is_some() || default_server {
                let Some(kind) = one else {
                    let field = if server.is_some() {
                        "`server`"
                    } else {
                        "`default_server`"
                    };
                    return Err(Failure::new(
                        ErrorCode::Refused,
                        format!("{field} names the server of one multiplexer: send `mux` too"),
                    ));
                };
                if let Some(s) = server {
                    check_mux_server(kind, s).inspect_err(|f| {
                        // Refused for what it holds: noted as `tde daemon status` can
                        // print it, with no control character and no longer than the
                        // longest server the daemon reads.
                        let shown: String =
                            strip(s, false).chars().take(MAX_SERVER_BYTES).collect();
                        self.note_unserved(kind, Some(&shown), &f.message);
                    })?;
                } else if let Some(own) = &self.own[panes::kind_index(kind)] {
                    let why = format!(
                        "this daemon reads the {kind} server its environment names ({own}), \
                         not the default one"
                    );
                    self.note_unserved(kind, None, &why);
                    return Err(Failure::new(ErrorCode::Refused, why));
                }
            }
            let reply = self.panes(kinds, server);
            if let Some(kind) = one {
                // As the surface takes it: a failure, or no sessions, and it reads
                // for itself.
                let asked = server.or_else(|| self.own[panes::kind_index(kind)].as_deref());
                match &reply {
                    Err(f) => {
                        self.note_unserved(kind, asked, &format!("its read failed: {}", f.message))
                    }
                    Ok(r) if !r.sessions.iter().any(|s| s.mux.kind() == Some(kind)) => {
                        self.note_unserved(kind, asked, "its read found no sessions");
                    }
                    Ok(_) => self.clear_unserved(kind, asked),
                }
            }
            reply
        }

        /// Note that an ask for `kind` on `server` was not served, and why.
        fn note_unserved(&self, kind: MuxKind, server: Option<&str>, why: &str) {
            let mut unserved = lock(&self.unserved);
            unserved.retain(|u| u.last.elapsed() < self.idle);
            let now = Instant::now();
            if let Some(u) = unserved
                .iter_mut()
                .find(|u| u.kind == kind && u.server.as_deref() == server)
            {
                u.why = why.to_owned();
                u.last = now;
                u.count += 1;
                return;
            }
            if unserved.len() >= self.max
                && let Some(oldest) = unserved
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, u)| u.last)
                    .map(|(i, _)| i)
            {
                unserved.swap_remove(oldest);
            }
            unserved.push(Unserved {
                kind,
                server: server.map(str::to_owned),
                why: why.to_owned(),
                last: now,
                count: 1,
            });
        }

        /// `kind` on `server` was served: its surfaces read from this daemon now.
        fn clear_unserved(&self, kind: MuxKind, server: Option<&str>) {
            lock(&self.unserved).retain(|u| !(u.kind == kind && u.server.as_deref() == server));
        }

        /// The asks not served in the last `idle`, as `tde daemon status` shows them.
        fn unserved_records(&self) -> Vec<UnservedRecord> {
            let mut unserved = lock(&self.unserved);
            unserved.retain(|u| u.last.elapsed() < self.idle);
            let mut out: Vec<UnservedRecord> = unserved
                .iter()
                .map(|u| UnservedRecord {
                    mux: u.kind.into(),
                    server: u.server.clone(),
                    why: u.why.clone(),
                    asked: u.last.elapsed().as_secs(),
                    count: u.count,
                })
                .collect();
            out.sort_by(|a, b| {
                (a.mux.kind().map(panes::kind_index), &a.server)
                    .cmp(&(b.mux.kind().map(panes::kind_index), &b.server))
            });
            out
        }

        /// The reply to `get panes` for `kinds` on `server` (`None`: this daemon's
        /// own). Asked for one multiplexer, a read that failed with nothing read
        /// before it is the request's failure; for all of them it is a warning, and
        /// the reply lists the pollers.
        fn panes(&self, kinds: &[MuxKind], server: Option<&str>) -> Result<PanesReply, Failure> {
            let mut reply = PanesReply {
                at: 0,
                unserved: Vec::new(),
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
                unserved: self.unserved_records(),
            };
            for w in pollers {
                let view = self.served(&w);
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
                .map(|w| {
                    let link = lock(&w.link);
                    let every = match link.state {
                        LinkState::Up(_) => self.reread,
                        _ => PANES_EVERY * w.poller.backoff(),
                    };
                    PollerRecord {
                        mux: w.kind.into(),
                        server: w.server.clone(),
                        age: secs(w.made.elapsed()),
                        read: w.poller.age().map(secs),
                        asked: lock(&w.asked).map(|t| secs(t.elapsed())),
                        every_ms: u64::try_from(every.as_millis()).unwrap_or(u64::MAX),
                        events: match &link.state {
                            LinkState::Up(what) => Some(what.clone()),
                            _ => None,
                        },
                        down: match &link.state {
                            LinkState::Down(why) => Some(why.clone()),
                            _ => None,
                        },
                        missed: link.missed,
                    }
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

    /// What one read of a poller found.
    #[derive(Debug, Clone, Copy, Default)]
    struct ReadOutcome {
        /// A read ran: not the last answer served again.
        fresh: bool,
        /// It differs in what the event sources announce ([`evented`]).
        moved: bool,
        /// The read failed, or timed out in part: the tree before stands.
        failed: bool,
    }

    /// `sessions` without what no event announces: a session's last activity (any
    /// output moves it, and the control client takes no output), the agents
    /// (folded from the event log, not the multiplexer) and when each pane's
    /// foreground program started (read from the processes, not the multiplexer).
    /// What is left changing with no event is a missed event.
    fn evented(sessions: &[MuxSession]) -> Vec<MuxSession> {
        let mut out = sessions.to_vec();
        for s in &mut out {
            s.changed_at = None;
            for p in s.windows.iter_mut().flat_map(|w| w.panes.iter_mut()) {
                p.agent = None;
                p.foreground_started = None;
            }
        }
        out
    }

    /// The event source of `kind` on `server`, started: tmux's control client
    /// ([`Control`]), Rex's control API or `rex events` ([`rex_control`], its events
    /// also to `tap`). `None`: the multiplexer has none (zellij), and is polled.
    fn connect_source(
        kind: MuxKind,
        server: Option<&str>,
        rex_cache: Option<&Path>,
        sink: Sink,
        tap: Option<rex_control::Tap>,
    ) -> Option<Result<Box<dyn Source>, String>> {
        match kind {
            MuxKind::Tmux => {
                let socket = server?;
                Some(Control::connect(socket, sink).map(|c| Box::new(c) as Box<dyn Source>))
            }
            MuxKind::Rex => Some(
                rex_control::connect(server, rex_cache, sink, tap)
                    .map(|e| Box::new(e) as Box<dyn Source>),
            ),
            MuxKind::Zellij => None,
        }
    }

    /// Where the daemon writes the agents' events from its own Rex server's stream,
    /// as `tde hook rex events` does from a `rex events` pipe, while it is the one
    /// writer ([`tde_store::rex::OneWriter`]).
    pub(crate) struct AgentTap {
        log: EventLog,
        writer: Mutex<tde_store::rex::OneWriter>,
    }

    impl AgentTap {
        fn new(log: EventLog, state: &Path) -> Self {
            Self {
                log,
                writer: Mutex::new(tde_store::rex::OneWriter::new(state)),
            }
        }

        /// Write the event in `line`, if it is one and this is the writer.
        fn line(&self, line: &str) {
            let _ = lock(&self.writer).record(&self.log, line, crate::unix_now());
        }

        /// A tap of this for one Rex event source: when the source ends (its tap is
        /// dropped with it), the daemon stops being the writer, so a hook pipe
        /// writes instead.
        fn tap(self: &Arc<Self>) -> rex_control::Tap {
            /// Lets go of the writer's lock when the source's tap is dropped.
            struct Release(Arc<AgentTap>);
            impl Drop for Release {
                fn drop(&mut self) {
                    lock(&self.0.writer).release();
                }
            }
            // Claimed as the stream starts: a hook pipe that starts later reads on
            // without writing.
            let _ = lock(&self.writer).may_write();
            let held = Release(Arc::clone(self));
            Box::new(move |line: &str| held.0.line(line))
        }
    }

    /// Keep `w`'s event source running while `w` lives: connect, mark `w` changed
    /// on each event (and on connecting: the full read), and when it drops, mark it
    /// down (polled) and connect again after a back-off.
    fn follow(weak: &Weak<Watched>, connect: &ConnectFnInner, wake: &Wake) {
        let set = |state: LinkState| {
            if let Some(w) = weak.upgrade() {
                let mut link = lock(&w.link);
                if matches!(state, LinkState::Up(_)) {
                    // The full read on connecting starts after now: a change left
                    // unread from before the source dropped was polled meanwhile,
                    // and a poll since must not stand in for this read.
                    let now = Instant::now();
                    link.dirty = Some(now);
                    link.last = Some(now);
                }
                link.state = state;
            }
            wake.ring();
        };
        let mut backoff = RECONNECT_MIN;
        loop {
            let Some((kind, server)) = weak.upgrade().map(|w| (w.kind, w.server.clone())) else {
                return;
            };
            let (tx, rx) = mpsc::channel();
            match connect(kind, server.as_deref(), tx) {
                None => return,
                Some(Err(why)) => set(LinkState::Down(why)),
                Some(Ok(source)) => {
                    backoff = RECONNECT_MIN;
                    set(LinkState::Up(source.describe().to_owned()));
                    let why = loop {
                        match rx.recv_timeout(Duration::from_secs(1)) {
                            Ok(Note::Changed(_)) => {
                                let Some(w) = weak.upgrade() else {
                                    return;
                                };
                                let now = Instant::now();
                                let mut link = lock(&w.link);
                                link.dirty.get_or_insert(now);
                                link.last = Some(now);
                                drop(link);
                                wake.ring();
                            }
                            Ok(Note::Gone(why)) => break why,
                            Err(RecvTimeoutError::Timeout) => {
                                if weak.strong_count() == 0 {
                                    return;
                                }
                            }
                            Err(RecvTimeoutError::Disconnected) => {
                                break "the event source ended".to_owned();
                            }
                        }
                    };
                    drop(source);
                    set(LinkState::Down(why));
                }
            }
            let until = Instant::now() + backoff;
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                if weak.strong_count() == 0 {
                    return;
                }
                std::thread::sleep(left.min(Duration::from_millis(250)));
            }
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    }

    /// [`ConnectFn`]'s function: the source of a multiplexer kind on a server
    /// (`None`: the daemon's own), sending to the sink; `None` when it has none.
    type ConnectFnInner = dyn Fn(MuxKind, Option<&str>, Sink) -> Option<Result<Box<dyn Source>, String>>
        + Send
        + Sync;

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

    /// Call `changed` (announce `agents`) whenever the event log's files change:
    /// their count, sizes or modification times. Hooks only append, so this sees
    /// every new event. Take the pushes `tde push --no-daemon` queued there on the
    /// same beat; those are announced by their own topics, not as `agents`.
    ///
    /// The directory is watched ([`notify`]: inotify, FSEvents, ReadDirectoryChangesW),
    /// not its files: a watch on a file follows its inode, and the next day's file
    /// is new. A watch event only says "look": the files' signature decides, so
    /// events merged or repeated by the platform cost one look. A look also runs
    /// every `safety`, in case a watch missed one; where the directory cannot be
    /// watched, every [`WATCH_EVERY`], as before.
    fn watch_events(log: &EventLog, pushes: &Pushes, safety: Duration, changed: impl Fn()) {
        let dir = log.dir();
        let mut last = events_signature(dir);
        let (tx, rx) = mpsc::channel();
        let watching = private_dir(dir).and_then(|()| {
            let mut w = notify::recommended_watcher(move |e| {
                let _ = tx.send(e);
            })
            .map_err(|e| e.to_string())?;
            notify::Watcher::watch(&mut w, dir, notify::RecursiveMode::NonRecursive)
                .map_err(|e| e.to_string())?;
            Ok(w)
        });
        let every = match &watching {
            Ok(_) => safety,
            Err(e) => {
                eprintln!(
                    "tde daemon: cannot watch {}: {e}; looking every {}s",
                    dir.display(),
                    WATCH_EVERY.as_secs()
                );
                WATCH_EVERY
            }
        };
        loop {
            if let Err(mpsc::RecvTimeoutError::Disconnected) = rx.recv_timeout(every) {
                // No watcher (it failed): look on the clock alone.
                std::thread::sleep(every);
            }
            // A write is often several events (modify, then metadata): one look.
            std::thread::sleep(DEBOUNCE);
            while rx.try_recv().is_ok() {}
            crate::push::take_queued(log, pushes, crate::unix_now());
            let now = events_signature(dir);
            if now != last {
                last = now;
                changed();
            }
        }
    }

    /// Make `dir` if missing, owner-only, as the event log makes it.
    fn private_dir(dir: &Path) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| e.to_string())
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
                Get::WorkItems => Ok(work_items_reply(&self.tickets)),
                Get::Context { pane } => context_reply(pane, &self.pushes.live()),
                Get::Panes {
                    mux,
                    server,
                    default_server,
                } => {
                    let kinds = match mux {
                        None => vec![MuxKind::Rex, MuxKind::Tmux, MuxKind::Zellij],
                        Some(m) => vec![m.kind().ok_or_else(|| {
                            Failure::new(
                                ErrorCode::Refused,
                                "a multiplexer this daemon does not know",
                            )
                        })?],
                    };
                    self.muxes
                        .serve(&kinds, server.as_deref(), *default_server)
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

    /// `get work_items`: the lists of `tickets`' sources, as held now. Never waits on
    /// a list command: a run that is due starts in the background, and `changed:
    /// work_items` says when it lands.
    pub(crate) fn work_items_reply(tickets: &TicketWork) -> Reply {
        work_items_of(tickets.listing_here())
    }

    /// The most a `work_items` reply may take on its line, leaving room for the
    /// envelope around it (`v`, `id`, `ok`) and the newline.
    const WORK_ITEMS_BUDGET: usize = tde_proto::ipc::MAX_LINE_BYTES - 1024;

    /// The most skipped-entry warnings a `work_items` reply carries; the rest are
    /// counted in one more.
    const WORK_ITEMS_WARNINGS: usize = 20;

    /// `l` as a `work_items` reply that fits one IPC line: each item with its
    /// source's error when that source's last run failed, at most
    /// [`WORK_ITEMS_WARNINGS`] skipped-entry warnings, and, when the items do not
    /// fit, the first ones that do, with a first warning saying how many were left
    /// out. A reply over the line limit is never sent: the daemon would answer
    /// `internal`, and every surface would run the lists itself.
    pub(crate) fn work_items_of(l: Listing) -> Reply {
        let mut warnings = l.warnings;
        if warnings.len() > WORK_ITEMS_WARNINGS {
            let more = warnings.len() - WORK_ITEMS_WARNINGS;
            warnings.truncate(WORK_ITEMS_WARNINGS);
            warnings.push(format!("and {more} more skipped entries"));
        }
        let items: Vec<ListedItem> = l
            .items
            .into_iter()
            .map(|(source, item)| ListedItem {
                stale: l.failed.get(&source).cloned(),
                source,
                item,
            })
            .collect();
        let reply = |items: Vec<ListedItem>, warnings: Vec<String>| Reply::WorkItems {
            items,
            stale: l.stale.clone(),
            warnings,
            pending: l.running,
        };
        let size = |r: &Reply| serde_json::to_vec(r).map_or(usize::MAX, |v| v.len());
        // What the reply takes without items, with room for a warning about them.
        let mut with_note = warnings.clone();
        with_note.push(format!(
            "{n} of {n} work items are left out: the listing is larger than the \
             daemon's {MAX_LINE_BYTES}-byte reply",
            n = items.len()
        ));
        let mut room = WORK_ITEMS_BUDGET.saturating_sub(size(&reply(Vec::new(), with_note)));
        let total = items.len();
        let mut kept = Vec::new();
        for item in items {
            // Each item costs its JSON and a comma.
            let cost = serde_json::to_vec(&item).map_or(usize::MAX, |v| v.len()) + 1;
            if cost > room {
                break;
            }
            room -= cost;
            kept.push(item);
        }
        if kept.len() < total {
            // First: the dashboard's status line shows the first warning.
            warnings.insert(
                0,
                format!(
                    "{} of {total} work items are left out: the listing is larger than the \
                 daemon's {MAX_LINE_BYTES}-byte reply",
                    total - kept.len()
                ),
            );
        }
        reply(kept, warnings)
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
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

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
                    Detail::pane(Some("/path/to/api"), Some("claude")),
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

        /// When a pane's foreground program started is read from the processes, and
        /// no event announces it: a read that differs only there missed no event.
        #[test]
        fn evented_ignores_when_the_foreground_started() {
            use tde_proto::ipc::{Mux, MuxPane, MuxWindow};
            let session = |started| MuxSession {
                mux: Mux::Tmux,
                id: "$1".into(),
                name: "api".into(),
                windows: vec![MuxWindow {
                    id: "@1".into(),
                    name: "agents".into(),
                    active: true,
                    panes: vec![MuxPane {
                        id: "tmux:%1".into(),
                        foreground_started: started,
                        ..MuxPane::default()
                    }],
                    item: None,
                    index: None,
                }],
                item: None,
                server: None,
                attached: false,
                server_started: None,
                changed_at: None,
            };
            assert_eq!(
                evented(&[session(Some(1_700_000_000))]),
                evented(&[session(Some(1_700_000_001))]),
            );
            assert_eq!(evented(&[session(None)]), evented(&[session(Some(7))]));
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

        /// `nav.every_window` runs `tde nav --fill` when a window appears: on the
        /// first read, then only when a read finds a window the one before did not.
        #[test]
        fn new_windows_are_told_once() {
            let mux = |windows: &[(&str, &str)]| -> Vec<MuxSession> {
                let mut out: Vec<MuxSession> = Vec::new();
                for (session, window) in windows {
                    let w: tde_proto::ipc::MuxWindow = serde_json::from_value(serde_json::json!({
                        "id": window, "name": "w", "active": false, "panes": [],
                    }))
                    .expect("window");
                    match out.iter_mut().find(|s| s.id == *session) {
                        Some(s) => s.windows.push(w),
                        None => out.push(
                            serde_json::from_value(serde_json::json!({
                                "mux": "tmux", "id": session, "name": session,
                                "windows": [w],
                            }))
                            .expect("session"),
                        ),
                    }
                }
                out
            };
            let a = mux(&[("$1", "@1")]);
            let ab = mux(&[("$1", "@1"), ("$1", "@2")]);
            assert!(has_new_window(&[], &a));
            assert!(!has_new_window(&a, &a));
            assert!(has_new_window(&a, &ab));
            // A window closed is no new one.
            assert!(!has_new_window(&ab, &a));
            // The same window id in another session is a window of its own.
            assert!(has_new_window(&a, &mux(&[("$2", "@1")])));
        }

        /// A read of one session holding one window, on whatever multiplexer and
        /// server it is asked for.
        fn windowed_read() -> ReadFn {
            use tde_core::{Detail, EntityKind, Item, ItemId};
            Box::new(|kind, _| {
                let host = HostId::new("host-a");
                let mux = kind.name();
                let session = ItemId::on_host(EntityKind::Session, &host, &format!("{mux}/s1"));
                Ok(Tree {
                    items: vec![
                        Item::new(
                            session.clone(),
                            "s1",
                            host.clone(),
                            Profile::Personal,
                            Detail::Session {
                                mux: mux.into(),
                                attached: false,
                                key: Some("$1".into()),
                                server_started: None,
                            },
                        ),
                        Item::new(
                            ItemId::on_host(EntityKind::Window, &host, &format!("{mux}/@1")),
                            "w",
                            host.clone(),
                            Profile::Personal,
                            Detail::Window { index: 0 },
                        )
                        .child_of(&session),
                    ],
                    ..Tree::default()
                })
            })
        }

        /// `nav.every_window` fills the multiplexer the daemon was started in only:
        /// a nav on another one asking for its own server's panes makes a poller
        /// that is neither told of new windows nor kept once nobody asks.
        #[test]
        fn only_the_multiplexer_it_was_started_in_is_filled() {
            let told = Arc::new(Mutex::new(Vec::new()));
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), windowed_read(), |_| {});
            muxes.idle = Duration::from_millis(100);
            muxes.fill = Some(MuxKind::Rex);
            {
                let told = Arc::clone(&told);
                muxes.new_windows = Box::new(move |kind| lock(&told).push(kind));
            }
            let tmux = muxes.view(MuxKind::Tmux, None);
            assert_eq!(tmux.sessions.len(), 1, "{tmux:?}");
            assert_eq!(tmux.sessions[0].windows.len(), 1, "{tmux:?}");
            muxes.view(MuxKind::Rex, None);
            assert_eq!(*lock(&told), [MuxKind::Rex]);
            std::thread::sleep(Duration::from_millis(200));
            let kept: Vec<MuxKind> = muxes.keep_wanted(false).iter().map(|w| w.kind).collect();
            assert_eq!(kept, [MuxKind::Rex]);
        }

        /// The server `nav.every_window` fills is never the one evicted, however
        /// long ago it was asked about.
        #[test]
        fn the_filled_server_is_never_evicted() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut muxes = Muxes::with(Hub::new(), &Env::default(), logged_read(&log), |_| {});
            muxes.max = 2;
            muxes.fill = Some(MuxKind::Tmux);
            muxes.view(MuxKind::Tmux, None);
            for n in 0..3 {
                std::thread::sleep(Duration::from_millis(5));
                muxes.view(MuxKind::Tmux, Some(&format!("/path/to/tmux-1000/s{n}")));
            }
            let pollers = muxes.pollers();
            assert_eq!(pollers.len(), 2);
            assert!(
                pollers.iter().any(|w| muxes.fills(w)),
                "the filled one was evicted"
            );
        }

        /// Whether `done` holds within a few seconds, asked every few ms.
        fn soon(done: impl Fn() -> bool) -> bool {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if done() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            done()
        }

        /// How long a test waits for something that must not happen: a run that
        /// would come several retries later.
        const QUIET: Duration = Duration::from_millis(300);

        /// A window that stays too small fails every retry: what the fill says
        /// about it is logged once, and again only after a fill that left none.
        #[test]
        fn a_window_that_keeps_failing_is_logged_once() {
            let runs = Arc::new(Mutex::new(0_usize));
            let logged = Arc::new(Mutex::new(Vec::<String>::new()));
            let filler = {
                let (runs, logged) = (Arc::clone(&runs), Arc::clone(&logged));
                Filler::with(
                    Box::new(move |_, say| {
                        let mut runs = lock(&runs);
                        *runs += 1;
                        // Runs 1-3 fail on @3, run 4 leaves none, run 5 fails again.
                        if *runs == 4 {
                            return Fill::Done;
                        }
                        say("tde nav --fill: @3: no space for a new pane");
                        if *runs < 4 { Fill::Left } else { Fill::Done }
                    }),
                    Duration::from_millis(10),
                    Box::new(move |line| lock(&logged).push(line.to_owned())),
                )
            };
            filler.kick(MuxKind::Tmux);
            assert!(soon(|| *lock(&runs) >= 4), "runs: {}", *lock(&runs));
            // Run 4 left none: no retry follows it.
            std::thread::sleep(QUIET);
            assert_eq!(*lock(&runs), 4);
            let once = lock(&logged).clone();
            assert_eq!(once.len(), 1, "{once:?}");
            filler.kick(MuxKind::Tmux);
            assert!(soon(|| lock(&logged).len() >= 2), "{:?}", lock(&logged));
            assert_eq!(*lock(&runs), 5);
            let twice = lock(&logged).clone();
            assert_eq!(twice.len(), 2, "{twice:?}");
        }

        /// A fill that left a window is run again on a timer, waiting longer each
        /// time, until one leaves none; then the timer stops.
        #[test]
        fn a_fill_that_left_a_window_is_tried_again() {
            let runs = Arc::new(Mutex::new(Vec::new()));
            let filler = {
                let runs = Arc::clone(&runs);
                Filler::with(
                    Box::new(move |kind, _| {
                        let mut runs = lock(&runs);
                        runs.push((kind, Instant::now()));
                        if runs.len() < 3 {
                            Fill::Left
                        } else {
                            Fill::Done
                        }
                    }),
                    Duration::from_millis(40),
                    Box::new(|_| {}),
                )
            };
            filler.kick(MuxKind::Rex);
            assert!(soon(|| lock(&runs).len() >= 3), "{:?}", lock(&runs));
            // The third left none: no fourth.
            std::thread::sleep(QUIET);
            let runs = lock(&runs).clone();
            assert_eq!(runs.len(), 3, "{runs:?}");
            assert!(runs.iter().all(|(k, _)| *k == MuxKind::Rex));
            // The second wait is twice the first.
            let first = runs[1].1 - runs[0].1;
            let second = runs[2].1 - runs[1].1;
            assert!(first >= Duration::from_millis(40), "{first:?}");
            assert!(second >= Duration::from_millis(80), "{second:?}");
        }

        /// A fill killed at its time limit (one that always hangs) is not run
        /// again on the timer, and what it says is logged once however many new
        /// windows kick it again.
        #[test]
        fn a_killed_fill_is_not_tried_again() {
            let runs = Arc::new(Mutex::new(0_usize));
            let logged = Arc::new(Mutex::new(Vec::<String>::new()));
            let filler = {
                let (runs, logged) = (Arc::clone(&runs), Arc::clone(&logged));
                Filler::with(
                    Box::new(move |_, say| {
                        *lock(&runs) += 1;
                        say("tde daemon: nav --fill rex: killed after 60s");
                        Fill::Failed
                    }),
                    Duration::from_millis(10),
                    Box::new(move |line| lock(&logged).push(line.to_owned())),
                )
            };
            filler.kick(MuxKind::Rex);
            assert!(soon(|| *lock(&runs) >= 1));
            // A retry would come after 10 ms, and more after it.
            std::thread::sleep(QUIET);
            assert_eq!(*lock(&runs), 1);
            // A new window runs it again; the same failure is not logged again.
            filler.kick(MuxKind::Rex);
            assert!(soon(|| *lock(&runs) >= 2));
            std::thread::sleep(QUIET);
            assert_eq!(*lock(&runs), 2);
            let logged = lock(&logged).clone();
            assert_eq!(logged.len(), 1, "{logged:?}");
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

        /// An append to the event log is announced at once, not on a one-second
        /// clock: the directory is watched.
        #[test]
        fn an_event_log_append_is_announced_at_once() {
            let state = std::env::temp_dir().join(format!("tde-watch-{}", std::process::id()));
            let _ = fs::remove_dir_all(&state);
            let log = EventLog::new(&state);
            let pushes = Pushes::new(Hub::new());
            let seen = Arc::new(AtomicUsize::new(0));
            {
                let (log, seen) = (log.clone(), Arc::clone(&seen));
                // A safety look far off: only the watch can see the append in time.
                std::thread::spawn(move || {
                    watch_events(&log, &pushes, Duration::from_secs(600), || {
                        seen.fetch_add(1, AtomicOrdering::SeqCst);
                    });
                });
            }
            std::thread::sleep(Duration::from_millis(300));
            let before = seen.load(AtomicOrdering::SeqCst);
            let start = Instant::now();
            fs::write(log.dir().join("2026-12-14.jsonl"), "{}\n").expect("append");
            while seen.load(AtomicOrdering::SeqCst) == before {
                assert!(start.elapsed() < Duration::from_secs(2), "never announced");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "{:?}",
                start.elapsed()
            );
            let _ = fs::remove_dir_all(&state);
        }

        /// A stand-in event source: the test sends its notes through the sink it
        /// was given.
        struct FakeSource;

        impl Source for FakeSource {
            fn describe(&self) -> &'static str {
                "fake events"
            }
        }

        /// An event source that connects (or fails while `fail` is set) and hands
        /// its sink to the test.
        fn fake_events(sink: &Arc<Mutex<Option<Sink>>>, fail: &Arc<Mutex<bool>>) -> ConnectFn {
            let sink = Arc::clone(sink);
            let fail = Arc::clone(fail);
            Arc::new(move |_, _, tx| {
                if *lock(&fail) {
                    return Some(Err("no fake server".to_owned()));
                }
                *lock(&sink) = Some(tx);
                Some(Ok(Box::new(FakeSource) as Box<dyn Source>))
            })
        }

        /// A read that counts itself and gives `sessions` sessions: a test changes
        /// the tree by changing that number.
        fn counted_read(reads: &Arc<AtomicUsize>, sessions: &Arc<AtomicUsize>) -> ReadFn {
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let (reads, sessions) = (Arc::clone(reads), Arc::clone(sessions));
            Box::new(move |_, _| {
                reads.fetch_add(1, AtomicOrdering::SeqCst);
                let host = HostId::new("host-a");
                let items = (0..sessions.load(AtomicOrdering::SeqCst))
                    .map(|n| {
                        Item::new(
                            ItemId::on_host(EntityKind::Session, &host, &format!("tmux/s{n}")),
                            format!("s{n}"),
                            host.clone(),
                            Profile::Personal,
                            Detail::Session {
                                mux: "tmux".into(),
                                attached: false,
                                key: Some(format!("${n}")),
                                server_started: None,
                            },
                        )
                    })
                    .collect();
                Ok(Tree {
                    items,
                    ..Tree::default()
                })
            })
        }

        /// Muxes on a fake event source, with its watcher running.
        struct Evented {
            muxes: Arc<Muxes>,
            sink: Arc<Mutex<Option<Sink>>>,
            fail: Arc<Mutex<bool>>,
            reads: Arc<AtomicUsize>,
            sessions: Arc<AtomicUsize>,
        }

        impl Evented {
            fn start(reread: Duration) -> Self {
                let sink = Arc::new(Mutex::new(None));
                let fail = Arc::new(Mutex::new(false));
                let reads = Arc::new(AtomicUsize::new(0));
                let sessions = Arc::new(AtomicUsize::new(1));
                let mut muxes = Muxes::with(
                    Hub::new(),
                    &Env::default(),
                    counted_read(&reads, &sessions),
                    |_| {},
                );
                muxes.connect = Some(fake_events(&sink, &fail));
                muxes.reread = reread;
                let muxes = Arc::new(muxes);
                {
                    let muxes = Arc::clone(&muxes);
                    std::thread::spawn(move || muxes.watch());
                }
                let e = Self {
                    muxes,
                    sink,
                    fail,
                    reads,
                    sessions,
                };
                e.muxes.view(MuxKind::Tmux, Some("/path/to/tmux-1000/a"));
                e.until("the source is up", |r| r.events.is_some());
                e
            }

            fn record(&self) -> PollerRecord {
                self.muxes.records().pop().expect("a poller")
            }

            /// Wait up to 5 seconds for `ok` of the poller's record.
            fn until(&self, what: &str, ok: impl Fn(&PollerRecord) -> bool) -> Duration {
                let start = Instant::now();
                while !ok(&self.record()) {
                    assert!(
                        start.elapsed() < Duration::from_secs(5),
                        "{what}: {:?}",
                        self.record()
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                start.elapsed()
            }

            fn note(&self, note: Note) {
                lock(&self.sink)
                    .as_ref()
                    .expect("connected")
                    .send(note)
                    .expect("the source listens");
            }

            fn reads(&self) -> usize {
                self.reads.load(AtomicOrdering::SeqCst)
            }

            fn sessions_held(&self) -> usize {
                self.muxes.held().sessions.len()
            }
        }

        /// With its event source up, an idle server is read once (the full read on
        /// connecting) and then not again until the safety re-read, however often a
        /// surface asks; and it is served as current.
        #[test]
        fn an_idle_server_with_events_is_not_polled() {
            let e = Evented::start(Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(300));
            let settled = e.reads();
            for _ in 0..20 {
                let v = e.muxes.view(MuxKind::Tmux, Some("/path/to/tmux-1000/a"));
                assert!(crate::unix_now() - v.at <= 1, "served as current: {v:?}");
                std::thread::sleep(Duration::from_millis(100));
            }
            assert_eq!(e.reads(), settled, "no read past the events in 2 seconds");
            assert!(settled <= 2, "{settled} reads");
            assert_eq!(e.record().every_ms, 60_000);
        }

        /// An event is read at once (after the debounce), and a burst is one read.
        #[test]
        fn an_event_is_read_within_200_ms() {
            let e = Evented::start(Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(300));
            let before = e.reads();
            e.sessions.store(2, AtomicOrdering::SeqCst);
            for _ in 0..5 {
                e.note(Note::Changed("%window-add".into()));
            }
            let start = Instant::now();
            while e.sessions_held() != 2 {
                assert!(start.elapsed() < Duration::from_secs(2), "never read");
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                start.elapsed() < Duration::from_millis(200),
                "{:?}",
                start.elapsed()
            );
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(e.reads(), before + 1, "a burst is one read");
            assert_eq!(e.record().missed, 0);
        }

        /// Events that never pause for the debounce (titles animating in several
        /// Rex blocks) still let a read through within [`DEBOUNCE_MAX`].
        #[test]
        fn an_endless_burst_is_still_read() {
            let e = Evented::start(Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(300));
            e.sessions.store(2, AtomicOrdering::SeqCst);
            let start = Instant::now();
            while e.sessions_held() != 2 {
                assert!(start.elapsed() < Duration::from_secs(2), "never read");
                e.note(Note::Changed("title_changed".into()));
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                start.elapsed() < Duration::from_millis(300),
                "{:?}",
                start.elapsed()
            );
        }

        /// The safety re-read finds a change no event announced, and counts it.
        #[test]
        fn the_safety_reread_counts_a_missed_change() {
            let e = Evented::start(Duration::from_millis(400));
            std::thread::sleep(Duration::from_millis(100));
            e.sessions.store(3, AtomicOrdering::SeqCst);
            let took = e.until("the re-read", |r| r.missed == 1);
            assert!(took < Duration::from_secs(3), "{took:?}");
            assert_eq!(e.sessions_held(), 3);
        }

        /// A change the safety re-read finds just before its event comes (a title
        /// tmux checks once a second) is not missed.
        #[test]
        fn a_late_event_is_not_missed() {
            let e = Evented::start(Duration::from_millis(400));
            std::thread::sleep(Duration::from_millis(100));
            e.sessions.store(3, AtomicOrdering::SeqCst);
            e.until("the re-read", |_| e.sessions_held() == 3);
            e.note(Note::Changed("%subscription-changed".into()));
            std::thread::sleep(MISSED_GRACE + Duration::from_millis(500));
            assert_eq!(e.record().missed, 0);
        }

        /// A source that drops is polled meanwhile, with a warning, and connected
        /// again after the back-off, with a full read.
        #[test]
        fn a_dropped_source_is_polled_until_it_reconnects() {
            let e = Evented::start(Duration::from_secs(60));
            *lock(&e.fail) = true;
            e.note(Note::Gone("the server went away".into()));
            e.until("down", |r| r.events.is_none() && r.down.is_some());
            let down = e.reads();
            std::thread::sleep(PANES_EVERY * 2 + Duration::from_millis(200));
            assert!(e.reads() > down, "polled while down");
            assert_eq!(e.record().every_ms, 1000);
            // Changed after the last poll: the full read on connecting finds it.
            e.sessions.store(4, AtomicOrdering::SeqCst);
            *lock(&e.fail) = false;
            e.until("up again", |r| r.events.is_some() && r.down.is_none());
            let start = Instant::now();
            while e.sessions_held() != 4 {
                // Nothing announced the change: only a full read on reconnecting,
                // or the poll before it, finds it.
                assert!(start.elapsed() < Duration::from_secs(3), "no full read");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// A poller dropped (idle, evicted) stops its event source.
        #[test]
        fn a_dropped_poller_stops_its_source() {
            let e = Evented::start(Duration::from_secs(60));
            let sink = lock(&e.sink).clone().expect("connected");
            lock(&e.muxes.pollers).clear();
            let start = Instant::now();
            while sink.send(Note::Changed("x".into())).is_ok() {
                assert!(start.elapsed() < Duration::from_secs(3), "still listening");
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        /// A read of Rex that answers one session, or none while `empty` is set,
        /// logging the server it was asked to read.
        fn rex_read(
            log: &Arc<Mutex<Vec<Option<String>>>>,
            empty: &Arc<std::sync::atomic::AtomicBool>,
        ) -> ReadFn {
            use tde_core::{Detail, EntityKind, Item, ItemId};
            let (log, empty) = (Arc::clone(log), Arc::clone(empty));
            Box::new(move |_, server: Option<&str>| {
                lock(&log).push(server.map(str::to_owned));
                if empty.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(Tree::default());
                }
                let host = HostId::new("host-a");
                Ok(Tree {
                    items: vec![Item::new(
                        ItemId::on_host(EntityKind::Session, &host, "rex/session:01"),
                        "work",
                        host.clone(),
                        Profile::Personal,
                        Detail::Session {
                            mux: "rex".into(),
                            attached: true,
                            key: None,
                            server_started: None,
                        },
                    )],
                    ..Tree::default()
                })
            })
        }

        /// A surface on this machine's default Rex server asks a daemon whose own
        /// environment names another: refused, said why, noted for `tde daemon
        /// status`, and nothing read. Never the other server's tree.
        #[test]
        fn the_default_server_is_refused_when_the_own_names_another() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let empty = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut muxes =
                Muxes::with(Hub::new(), &Env::default(), rex_read(&log, &empty), |_| {});
            muxes.own[panes::kind_index(MuxKind::Rex)] = Some("/path/to/rex.sock".into());
            for n in 1..=2 {
                let f = muxes
                    .serve(&[MuxKind::Rex], None, true)
                    .expect_err("refused");
                assert_eq!(f.code, ErrorCode::Refused);
                assert!(f.message.contains("/path/to/rex.sock"), "{}", f.message);
                let unserved = muxes.held().unserved;
                assert_eq!(unserved.len(), 1, "{unserved:?}");
                assert_eq!(unserved[0].mux, tde_proto::ipc::Mux::Rex);
                assert_eq!(unserved[0].server, None);
                assert_eq!(unserved[0].count, n);
                assert_eq!(unserved[0].why, f.message);
            }
            assert!(lock(&log).is_empty(), "read {:?}", lock(&log));
            // `default_server` without `mux` is refused as `server` is.
            let f = muxes
                .serve(&[MuxKind::Rex, MuxKind::Tmux], None, true)
                .expect_err("needs mux");
            assert_eq!(f.code, ErrorCode::Refused);
        }

        /// While the daemon's own environment names no Rex server, its own is the
        /// default: a surface asking for the default is served.
        #[test]
        fn the_default_server_is_served_when_it_is_the_own() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let empty = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut muxes =
                Muxes::with(Hub::new(), &Env::default(), rex_read(&log, &empty), |_| {});
            // As outside Rex: the test process's own `$REX_SERVER` (run from a Rex
            // pane) must not decide it.
            muxes.own[panes::kind_index(MuxKind::Rex)] = None;
            let reply = muxes.serve(&[MuxKind::Rex], None, true).expect("served");
            assert_eq!(reply.sessions.len(), 1);
            assert_eq!(*lock(&log), [None]);
            assert!(muxes.held().unserved.is_empty());
        }

        /// A daemon started from tmux serves a Rex surface by its server, a socket
        /// path with a space. A read that finds no sessions (the
        /// surface then reads Rex itself) is noted until one finds them.
        #[test]
        fn a_rex_server_is_served_or_noted_until_it_is() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let empty = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let env = Env {
                tmux: Some("/path/to/tmux-1000/default,1,0".into()),
                ..Env::default()
            };
            let mut muxes = Muxes::with(Hub::new(), &env, rex_read(&log, &empty), |_| {});
            muxes.own[panes::kind_index(MuxKind::Rex)] = None;
            let server = "/path/to/Application Support/rex.sock";

            let reply = muxes
                .serve(&[MuxKind::Rex], Some(server), false)
                .expect("ok");
            assert!(reply.sessions.is_empty());
            let unserved = muxes.held().unserved;
            assert_eq!(unserved.len(), 1, "{unserved:?}");
            assert_eq!(unserved[0].server.as_deref(), Some(server));
            assert!(unserved[0].why.contains("no sessions"), "{unserved:?}");

            empty.store(false, std::sync::atomic::Ordering::SeqCst);
            // Past the poller's time to live, so the next ask reads again.
            lock(&muxes.pollers).clear();
            let reply = muxes
                .serve(&[MuxKind::Rex], Some(server), false)
                .expect("ok");
            assert_eq!(reply.sessions.len(), 1);
            assert_eq!(reply.sessions[0].server.as_deref(), Some(server));
            assert!(muxes.held().unserved.is_empty(), "served now");
            assert!(lock(&log).iter().all(|s| s.as_deref() == Some(server)));
        }

        /// A server the daemon refuses is noted too: its surface reads for itself.
        #[test]
        fn a_refused_server_is_noted() {
            let log = Arc::new(Mutex::new(Vec::new()));
            let empty = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let muxes = Muxes::with(Hub::new(), &Env::default(), rex_read(&log, &empty), |_| {});
            let f = muxes
                .serve(&[MuxKind::Rex], Some("my host"), false)
                .expect_err("refused");
            assert_eq!(f.code, ErrorCode::Refused);
            let unserved = muxes.held().unserved;
            assert_eq!(unserved.len(), 1, "{unserved:?}");
            assert_eq!(unserved[0].server.as_deref(), Some("my host"));
            assert!(lock(&log).is_empty());
            // What `tde daemon status` prints of it holds no control character.
            muxes
                .serve(&[MuxKind::Rex], Some("/x\u{1b}]0;owned\u{7}"), false)
                .expect_err("refused");
            let unserved = muxes.held().unserved;
            assert!(
                unserved
                    .iter()
                    .any(|u| u.server.as_deref() == Some("/x]0;owned")),
                "{unserved:?}"
            );
        }

        /// `tde daemon status` lists what the daemon could not serve, and why.
        #[test]
        fn status_says_what_is_not_served() {
            let reply = PanesReply {
                at: 0,
                sessions: Vec::new(),
                warnings: Vec::new(),
                pollers: Vec::new(),
                unserved: vec![UnservedRecord {
                    mux: tde_proto::ipc::Mux::Rex,
                    server: None,
                    why: "this daemon reads the rex server its environment names (x), not the default one".into(),
                    asked: 3,
                    count: 14,
                }],
            };
            let text = status_text("tde 0.1.0", Path::new("/path/to/tde.sock"), &reply, 10);
            assert!(
                text.contains("not served: 1 server, whose surfaces poll the multiplexer themselves\n  rex (default server): this daemon reads the rex server its environment names (x), not the default one, asked 3s ago, 14 times\n"),
                "{text}"
            );
            let none = PanesReply {
                unserved: Vec::new(),
                ..reply
            };
            assert!(!status_text("tde", Path::new("/x"), &none, 10).contains("not served"));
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
        fn work_items_answer_every_listed_item_with_its_source() {
            use std::os::unix::fs::PermissionsExt as _;
            use tde_adapters::tickets::{NO_LIST, TicketSetup};
            use tde_core::ticket::{SourceConfig, TicketsConfig};

            let dir = std::env::temp_dir().join(format!("tde-daemon-lists-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch");
            let script = dir.join("list-tickets");
            std::fs::write(
                &script,
                "#!/bin/sh\necho '[{\"id\": \"DEMO-7\", \"size\": \"M\"}, 7]'\n",
            )
            .expect("script");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            let source = |list: Vec<String>| SourceConfig {
                name: "notes".into(),
                command: "show-ticket".into(),
                args: Vec::new(),
                list,
                cache_ttl: "5m".parse().expect("span"),
                timeout: "10s".parse().expect("span"),
                map: std::collections::BTreeMap::new(),
                hide: Vec::new(),
                layout: tde_core::ticket::LayoutConfig::default(),
            };
            let config = Config::default();
            let setup = |sources| TicketSetup {
                tickets: TicketsConfig {
                    sources,
                    id_patterns: Vec::new(),
                },
                config_path: dir.join("config.yaml"),
                path: config.worktree.path.clone(),
                branch: None,
                home: dir.clone(),
                links: std::collections::HashMap::new(),
                only: None,
            };
            let work =
                TicketWork::new(setup(vec![source(vec![script.display().to_string()])])).blocking();
            let Reply::WorkItems {
                items,
                stale,
                warnings,
                pending,
            } = work_items_reply(&work)
            else {
                panic!("not work_items")
            };
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].source, "notes");
            assert_eq!(items[0].item.ticket.id.as_str(), "DEMO-7");
            assert_eq!(items[0].item.size.as_deref(), Some("M"));
            assert_eq!(stale, None);
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(!pending);
            // No source lists: says so, so a surface with its own lists runs them.
            let none = TicketWork::new(setup(vec![source(Vec::new())])).blocking();
            let Reply::WorkItems { items, stale, .. } = work_items_reply(&none) else {
                panic!("not work_items")
            };
            assert!(items.is_empty());
            assert_eq!(stale.as_deref(), Some(NO_LIST));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_listing_too_large_for_one_line_is_cut_and_says_so() {
            use tde_core::ticket::ListedTicket;
            let item = |n: usize| -> ListedTicket {
                serde_json::from_value(serde_json::json!({
                    "ticket": {"id": format!("DEMO-{n}"), "description": "x".repeat(2000)}
                }))
                .expect("listed")
            };
            let l = Listing {
                items: (0..300)
                    .map(|n| (if n == 0 { "a" } else { "b" }.to_owned(), item(n)))
                    .collect(),
                failed: [("a".to_owned(), "exited with 3".to_owned())].into(),
                warnings: (0..50).map(|n| format!("entry {n} is skipped")).collect(),
                ..Listing::default()
            };
            let reply = work_items_of(l);
            let mut line = tde_proto::ipc::Response::reply(Some(u64::MAX >> 11), reply.clone());
            line.v = tde_proto::ipc::IPC_VERSION;
            let bytes = serde_json::to_vec(&line).expect("json").len() + 1;
            assert!(bytes <= MAX_LINE_BYTES, "{bytes} bytes");
            let Reply::WorkItems {
                items, warnings, ..
            } = reply
            else {
                panic!("not work_items")
            };
            assert!(items.len() > 100 && items.len() < 300, "{}", items.len());
            assert_eq!(items[0].stale.as_deref(), Some("exited with 3"));
            assert_eq!(items[1].stale, None, "only the failing source's items");
            assert_eq!(warnings.len(), WORK_ITEMS_WARNINGS + 2, "{warnings:?}");
            assert_eq!(
                warnings[WORK_ITEMS_WARNINGS + 1],
                "and 30 more skipped entries"
            );
            let last = &warnings[0];
            assert!(
                last.starts_with(&format!(
                    "{} of 300 work items are left out",
                    300 - items.len()
                )),
                "{last}"
            );
            // A listing that fits is answered whole, with no note.
            let Reply::WorkItems {
                items, warnings, ..
            } = work_items_of(Listing {
                items: vec![("a".to_owned(), item(1))],
                ..Listing::default()
            })
            else {
                panic!("not work_items")
            };
            assert_eq!(items.len(), 1);
            assert!(warnings.is_empty());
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
