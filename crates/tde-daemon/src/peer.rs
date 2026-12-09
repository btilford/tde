//! Who is on the other end of a Unix socket, and who owns a path.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

use crate::DaemonError;

/// This process's effective uid.
pub(crate) fn own_uid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

/// The effective uid of the process at the other end of `s`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
    Ok(getsockopt(s, PeerCredentials)
        .map_err(io::Error::from)?
        .uid())
}

/// The effective uid of the process at the other end of `s`.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    let (uid, _) = nix::unistd::getpeereid(s).map_err(io::Error::from)?;
    Ok(uid.as_raw())
}

/// No way to read the peer here: every peer is refused.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
pub(crate) fn peer_uid(_: &UnixStream) -> io::Result<u32> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no peer credentials on this platform",
    ))
}

/// Whether the peer of `s` is this user.
pub(crate) fn is_own_peer(s: &UnixStream) -> bool {
    peer_uid(s).is_ok_and(|u| u == own_uid())
}

/// Refuse `path` unless this user owns it, read without following a symlink.
pub(crate) fn check_owner(path: &Path) -> Result<(), DaemonError> {
    let m = std::fs::symlink_metadata(path)
        .map_err(DaemonError::io(format!("reading {}", path.display())))?;
    if m.uid() == own_uid() {
        return Ok(());
    }
    Err(DaemonError::Unsafe {
        path: path.into(),
        why: format!("owned by uid {}, not this user", m.uid()),
    })
}
