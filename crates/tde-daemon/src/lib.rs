//! The tde daemon: the local socket, its protocol, and a client for it.
//!
//! One `tde daemon` process per user owns a Unix socket. Surfaces, `tde push` and
//! other local programs connect to it; it serves the IPC contract of
//! [`tde_proto::ipc`]: newline-delimited JSON, `hello` first, then `get`, `push`,
//! `forget` and `subscribe`. Pushed records are kept per source ([`Pushes`]) after
//! [`validate`] checks them; a pushed value is data, never a command.
//!
//! # Where the socket lives
//!
//! `$XDG_RUNTIME_DIR/tde/tde.sock`, else `<state dir>/run/tde.sock`
//! ([`socket_path`]). The directory is 0700 and the socket 0600. Beside the socket,
//! `tde.lock` makes the daemon single-instance: whoever holds the lock owns the
//! socket, so a socket file found while holding it is stale and is rebound. The lock
//! file holds the daemon's pid, for people and tests.
//!
//! # Trust
//!
//! Only the user's own processes. The server checks the peer's uid on every accept
//! and drops any other; a client refuses a socket owned by another uid, and a peer
//! of another uid. No TCP.
//!
//! The daemon stays optional: every surface still works without one.

use std::path::{Path, PathBuf};

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod follow;
#[cfg(unix)]
mod hub;
#[cfg(unix)]
mod line;
#[cfg(unix)]
mod peer;
#[cfg(unix)]
mod push;
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod session;
pub mod validate;

#[cfg(unix)]
pub use client::{Client, Feed, ensure};
#[cfg(unix)]
pub use follow::{Event, Retry, follow};
#[cfg(unix)]
pub use hub::Hub;
#[cfg(unix)]
pub use push::{
    EXPIRE_EVERY, MAX_BYTES_PER_SOURCE, MAX_RECORDS_PER_SOURCE, MAX_SOURCES, Pushed, Pushes, topic,
};
#[cfg(unix)]
pub use server::{MAX_CONNECTIONS, Provider, Server};

use tde_proto::ipc::Failure;

/// The socket's file name.
pub const SOCKET_NAME: &str = "tde.sock";

/// The variable that names the socket outright ([`default_socket_path`]).
pub const SOCKET_VAR: &str = "TDE_SOCKET";

/// The lock file's name, beside the socket.
pub const LOCK_NAME: &str = "tde.lock";

/// The longest socket path the platforms take, in bytes (`sun_path` less its NUL:
/// 108 on Linux, 104 on macOS; the smaller).
pub const MAX_SOCKET_PATH: usize = 103;

/// The socket's path: under `runtime_dir` when it is an absolute path
/// (`$XDG_RUNTIME_DIR`), else under `state_dir`.
pub fn socket_path(runtime_dir: Option<&Path>, state_dir: &Path) -> PathBuf {
    match runtime_dir.filter(|d| d.is_absolute()) {
        Some(d) => d.join("tde").join(SOCKET_NAME),
        None => state_dir.join("run").join(SOCKET_NAME),
    }
}

/// The socket's path from the environment: `$TDE_SOCKET` when set (what a daemon
/// gives the panes it has opened, so they reach it and no other), else
/// [`socket_path`] with `$XDG_RUNTIME_DIR`.
pub fn default_socket_path(state_dir: &Path) -> PathBuf {
    if let Some(s) = std::env::var_os(SOCKET_VAR).filter(|s| !s.is_empty()) {
        return PathBuf::from(s);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    socket_path(runtime.as_deref(), state_dir)
}

/// The lock file of the socket at `socket`.
pub fn lock_path(socket: &Path) -> PathBuf {
    socket.with_file_name(LOCK_NAME)
}

/// What can go wrong binding, serving or talking to the daemon.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// Another daemon holds the lock.
    #[error("a tde daemon already runs at {}", .0.display())]
    AlreadyRunning(PathBuf),
    /// A path that is not safe to use: another user's, a symlink, not a socket.
    #[error("{}: {why}", path.display())]
    Unsafe {
        /// The path.
        path: PathBuf,
        /// Why it is refused.
        why: String,
    },
    /// The socket path is longer than a Unix socket address holds.
    #[error(
        "socket path is {len} bytes, more than the {MAX_SOCKET_PATH} a socket address holds: {}",
        path.display()
    )]
    PathTooLong {
        /// The path.
        path: PathBuf,
        /// Its length in bytes.
        len: usize,
    },
    /// An I/O error, and what was being done.
    #[error("{what}")]
    Io {
        /// What was being done.
        what: String,
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// A request that could not be written: the daemon never saw it, so sending it
    /// again on a new connection cannot apply it twice.
    #[error("writing to the daemon")]
    Unsent {
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// The daemon sent something this client cannot use.
    #[error("tde daemon: {0}")]
    Protocol(String),
    /// The daemon closed the connection.
    #[error("tde daemon: the daemon closed the connection")]
    Closed,
    /// The daemon refused or failed a request.
    #[error("tde daemon: {0}")]
    Failed(Failure),
}

#[cfg(unix)]
impl DaemonError {
    /// Whether this error is a request that could not be written: the daemon never
    /// saw it, so sending it again on a new connection cannot apply it twice.
    pub fn unsent(&self) -> bool {
        matches!(self, Self::Unsent { .. })
    }

    pub(crate) fn io(what: impl Into<String>) -> impl FnOnce(std::io::Error) -> Self {
        let what = what.into();
        move |source| Self::Io { what, source }
    }
}

/// The server's name in its `hello` reply.
pub fn server_name() -> String {
    format!("tde {}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_path_prefers_an_absolute_runtime_dir() {
        let state = Path::new("/state/tde");
        assert_eq!(
            socket_path(Some(Path::new("/run/user/1000")), state),
            Path::new("/run/user/1000/tde/tde.sock")
        );
        assert_eq!(
            socket_path(Some(Path::new("relative")), state),
            Path::new("/state/tde/run/tde.sock")
        );
        assert_eq!(
            socket_path(None, state),
            Path::new("/state/tde/run/tde.sock")
        );
    }

    #[test]
    fn the_lock_sits_beside_the_socket() {
        assert_eq!(
            lock_path(Path::new("/run/user/1000/tde/tde.sock")),
            Path::new("/run/user/1000/tde/tde.lock")
        );
    }
}
