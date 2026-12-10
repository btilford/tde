//! The daemon's change feed, for the surfaces that follow it (`tde nav`, `tde dash`,
//! `tde context`, `tde status --line --follow`).
//!
//! One thread per surface process subscribes to the daemon's socket and turns each
//! `changed` line into a wake of the process's event loop ([`tde_tui::wake`]). The
//! line carries no data: the woken surface re-reads through the paths it always had
//! (the daemon's `get`, or its own in-process reads), and `tde_tui` keeps its own
//! timers as a slow safety net while the feed is up and as the only clock while it
//! is not.
//!
//! The thread finds a daemon that starts later and a daemon that comes back, with
//! back-off ([`tde_daemon::Retry`]), and reports each time the feed comes up or drops
//! as a wake too: the change that happened while it was down is read at once.
//!
//! Windows has no daemon here yet: surfaces there never follow.

#[cfg(unix)]
pub(crate) use unix::start;

#[cfg(not(unix))]
pub(crate) fn start() {}

#[cfg(unix)]
mod unix {
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};

    use tde_daemon::{Event, Retry};
    use tde_proto::ipc::Topic;
    use tde_tui::wake::Wake;

    /// The topics a surface follows: every one the daemon announces, and those it
    /// will. Any change re-reads everything the surface shows, so a surface does not
    /// tell them apart.
    const TOPICS: [Topic; 4] = [Topic::Agents, Topic::Panes, Topic::WorkItems, Topic::Checks];

    /// Follow the daemon for the rest of the process, once: later calls do nothing.
    /// Without a socket the thread only waits and looks again; a surface is no worse
    /// off for it.
    pub(crate) fn start() {
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            let Ok(state) = tde_store::state_dir() else {
                return;
            };
            let path = tde_daemon::default_socket_path(&state);
            // No thread, no feed: the timers it would have loosened still run.
            let _ = follow_at(path, Wake::process(), Retry::default());
        });
    }

    /// [`start`] at `path`, waking `wake`, for tests.
    pub(crate) fn follow_at(path: PathBuf, wake: Arc<Wake>, retry: Retry) -> std::io::Result<()> {
        tde_daemon::follow(path, "tde surface", TOPICS.to_vec(), retry, move |event| {
            apply(&wake, event);
        })
    }

    /// What the feed's `event` does to the surfaces' wake.
    pub(super) fn apply(wake: &Wake, event: Event) {
        match event {
            Event::Live => wake.set_live(true),
            Event::Changed(_) => wake.notify(),
            Event::Lost => wake.set_live(false),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tde_daemon::{Event, Provider, Retry, Server};
    use tde_proto::ipc::{Changed, ErrorCode, Failure, Get, Reply, Topic};
    use tde_tui::wake::{Listener, Wake};

    use super::unix::{apply, follow_at};

    struct Nothing;

    impl Provider for Nothing {
        fn get(&self, _: &Get) -> Result<Reply, Failure> {
            Err(Failure::new(ErrorCode::NotFound, "not in this test"))
        }
    }

    const QUICK: Retry = Retry {
        first: Duration::from_millis(40),
        max: Duration::from_millis(160),
    };

    /// Whether `l` wakes within `within`.
    fn wakes(l: &mut Listener, within: Duration) -> bool {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if l.woke() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn the_feed_maps_to_the_wake() {
        let wake = Arc::new(Wake::new());
        let mut l = Listener::new(Arc::clone(&wake));
        apply(&wake, Event::Live);
        assert!(l.woke() && wake.live(), "up: read what was missed");
        apply(
            &wake,
            Event::Changed(Changed {
                changed: Topic::Agents,
                seq: 1,
            }),
        );
        assert!(l.woke() && wake.live(), "a change: read again");
        apply(&wake, Event::Lost);
        assert!(l.woke() && !wake.live(), "dropped: read, then the timers");
    }

    #[test]
    fn a_daemons_change_wakes_a_surface_at_once_and_a_late_daemon_is_found() {
        // Under the build's `target/tmp` (what `CARGO_TARGET_TMPDIR` is, which cargo
        // sets for integration tests only; this one is a unit test of a binary crate),
        // never the system temp dir, which is memory. Short and unique to this
        // process, so concurrent runs do not share a socket and the path stays well
        // under the ~104-byte limit of a unix socket address.
        let target = std::env::current_exe()
            .expect("the test's own path")
            .ancestors()
            .nth(3) // target/<profile>/deps/<exe>
            .expect("a path under target/")
            .to_owned();
        let dir = target
            .join("tmp")
            .join(format!("fw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sock = dir.join("tde.sock");
        assert!(
            sock.as_os_str().len() < 90,
            "socket path too long for a unix socket: {sock:?}"
        );
        let wake = Arc::new(Wake::new());
        let mut l = Listener::new(Arc::clone(&wake));
        follow_at(sock.clone(), Arc::clone(&wake), QUICK).expect("thread");

        // No daemon yet: a surface on its timers, and no wake.
        assert!(!wakes(&mut l, Duration::from_millis(300)));
        assert!(!wake.live());

        // The daemon starts: the surface finds it and follows.
        let server = Arc::new(Server::bind(&sock).expect("bind"));
        let s = Arc::clone(&server);
        std::thread::spawn(move || s.serve(Arc::new(Nothing)));
        assert!(wakes(&mut l, Duration::from_secs(5)), "found");
        assert!(wake.live());

        // A change wakes it well before any timer would.
        let at = Instant::now();
        server.hub().notify(Topic::Panes);
        assert!(wakes(&mut l, Duration::from_secs(2)), "a change wakes");
        assert!(at.elapsed() < Duration::from_secs(1), "{:?}", at.elapsed());
        assert!(wake.live());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
