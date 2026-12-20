//! A surface's one connection to the daemon, shared by everything in the process
//! that asks it something (`get panes`, `get work_item`).
//!
//! Connected on first use, within a short reply timeout so a wedged daemon is given
//! up on fast; dropped when it fails, and tried again no sooner than [`RETRY`] later.
//! While there is none, the caller reads for itself: every caller has its own way.

#[cfg(unix)]
pub(crate) use unix::{forget, get_when, get_with};

#[cfg(unix)]
mod unix {
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use tde_daemon::{Client, DaemonError};
    use tde_proto::ipc::{Get, Reply};

    /// How long after a failed connect a surface tries the socket again.
    const RETRY: Duration = Duration::from_secs(5);

    /// How long a surface waits for the daemon's answer before reading for itself.
    /// The connection is held meanwhile, so a wedged daemon must not hold it long.
    const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

    struct Link {
        client: Option<Client>,
        tried: Option<Instant>,
    }

    static LINK: Mutex<Link> = Mutex::new(Link {
        client: None,
        tried: None,
    });

    /// A question made by `what` for the version the connection chose (a field
    /// newer than it is left out), asked of the daemon: `None` when none answers
    /// (not connected, or tried too lately to try again), else its reply or its
    /// failure. A connection that broke or answered out of turn is dropped and
    /// `None` returned; a failure the daemon reported keeps it.
    pub(crate) fn get_with(
        what: impl FnOnce(u32) -> Get,
    ) -> Option<Result<Reply, tde_proto::ipc::Failure>> {
        get_when(|v| Some(what(v)))
    }

    /// [`get_with`] for a question the connection's version may not have: `what`
    /// gives `None` for such a version, and the daemon is not asked (`None`).
    pub(crate) fn get_when(
        what: impl FnOnce(u32) -> Option<Get>,
    ) -> Option<Result<Reply, tde_proto::ipc::Failure>> {
        let mut link = LINK.lock().unwrap_or_else(PoisonError::into_inner);
        if link.client.is_none() {
            if link.tried.is_some_and(|t| t.elapsed() < RETRY) {
                return None;
            }
            link.tried = Some(Instant::now());
            let socket = tde_daemon::default_socket_path(&tde_store::state_dir().ok()?);
            link.client = Client::connect_within(&socket, "tde surface", REPLY_TIMEOUT).ok();
        }
        let client = link.client.as_mut()?;
        let what = what(client.ipc())?;
        match client.get(what) {
            Ok(reply) => Some(Ok(reply)),
            Err(DaemonError::Failed(f)) => Some(Err(f)),
            Err(_) => {
                // Gone or confused: drop the connection and read in-process until it
                // answers again.
                link.client = None;
                None
            }
        }
    }

    /// Drop the connection, after a reply that did not fit the question: the next
    /// question connects again.
    pub(crate) fn forget() {
        LINK.lock().unwrap_or_else(PoisonError::into_inner).client = None;
    }
}
