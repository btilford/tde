//! The advisory lock tde's state files share (bookmarks, History state): a lock
//! file beside the state file, held while the state file is read and rewritten.
//! The kernel drops it when the process ends, crash included, so there is nothing
//! stale to clean up, and the lock file itself is never deleted.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a writer waits for another tde before it gives up.
pub const WAIT: Duration = Duration::from_secs(5);

/// Why the lock was not taken.
#[derive(Debug)]
pub enum LockError {
    /// Another tde held it for the whole wait.
    Busy,
    /// The lock file could not be opened.
    Io(io::Error),
}

/// Take the lock for the state file `state` (its lock file is `state` with a
/// `.lock` suffix on the extension), waiting up to `wait`. The lock holds as long
/// as the returned file does.
///
/// # Errors
/// [`LockError::Busy`] when another process held it for the whole wait.
pub fn take(state: &Path, wait: Duration) -> Result<File, LockError> {
    take_at(&state.with_extension("yaml.lock"), wait)
}

/// Take the lock held by the lock file `lock` itself, waiting up to `wait` (zero:
/// one try). The lock holds as long as the returned file does.
///
/// # Errors
/// [`LockError::Busy`] when another process held it for the whole wait.
pub fn take_at(lock: &Path, wait: Duration) -> Result<File, LockError> {
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir).map_err(LockError::Io)?;
    }
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)
        .map_err(LockError::Io)?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() > deadline {
                    return Err(LockError::Busy);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::Error(e)) => return Err(LockError::Io(e)),
        }
    }
}
