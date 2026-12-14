//! Writing a whole file that only this user can read, as the event log is kept
//! ([`crate::EventLog`]): the directory 0700, the file 0600.
//!
//! The bytes go to a new temporary file beside the target, opened with `O_EXCL`
//! (`create_new`) and owner-only mode, then renamed over it: a reader never sees
//! half a file, and a symlink planted at the temporary path is refused, never
//! followed.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Create `dir` and its parents; the ones it creates are owner-only (0700).
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Tighten `dir` to 0700, for a directory an earlier build left more open. Not
/// for a directory tde does not own alone (the state directory itself).
pub(crate) fn tighten_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// A name no other write in this process or another one uses at the same time.
fn unique() -> String {
    use std::hash::BuildHasher as _;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let r = std::collections::hash_map::RandomState::new().hash_one(seq);
    format!("{}-{r:016x}", std::process::id())
}

/// Write `bytes` as the whole of `path`, owner-only (0600), creating its directory
/// owner-only: to a temporary file beside it, opened `create_new`, then renamed
/// over it. The temporary file is removed when anything fails.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    private_dir(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", unique()));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
    if let Err(e) = written {
        // `create_new` failing leaves nothing of ours to remove: a file there
        // already is someone else's.
        if e.kind() != io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&tmp);
        }
        return Err(e);
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_whole_file_is_owner_only_and_leaves_no_temporary() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("tde-store-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("f.json");
        write_private(&path, b"one").expect("write");
        write_private(&path, b"two").expect("again");
        assert_eq!(fs::read_to_string(&path).expect("read"), "two");
        let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.join("sub")), 0o700);
        let names: Vec<_> = fs::read_dir(dir.join("sub"))
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["f.json"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
