//! `tde observe`'s last list: what the last probe of a host found, kept so a down
//! host still shows its sources (board SurfEmpty), greyed, with their age.
//!
//! Principle 7 (show, do not store) covers observability data: tde never keeps a
//! log line or a metric. This keeps only tde's own discovery, the names a probe
//! found ([`Discovery`]): units, containers, a proxy's metrics port. The commands
//! are rebuilt from them each run, so a list on disk never holds one.
//!
//! One small JSON file per host, in `observe/` under the state directory: a probe
//! finds every unit and container of a host whatever the target, so the list is
//! the host's, and the target picks from it when it is shown. The directory is
//! owner-only (0700) and each file 0600, as the event log is, and a file is
//! written whole by rename so a reader never sees half of one.
//! `tde observe --fresh` deletes the host's file before asking; deleting the
//! directory forgets every host. Files named `<host>+<target>.json`, by tde
//! builds that kept one list per target, are never read: they can be deleted.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tde_core::observe::Discovery;

use crate::StoreError;

/// The directory under the state directory.
pub const DIR: &str = "observe";

/// The version of the file this tde writes and reads. 1 was per host and target.
const VERSION: u32 = 2;

/// What the file's name says for this machine (no `--host`). `%` then a word that
/// is not two hex digits: [`file_name`] never writes it for a host.
const LOCAL: &str = "%local";

/// The longest name [`file_name`] writes before `.json`, in bytes: well under the
/// 255 most file systems allow.
const MAX_NAME: usize = 200;

/// How much of a long name is kept before its hash.
const KEEP_NAME: usize = 160;

/// A file's contents.
#[derive(Debug, Serialize, Deserialize)]
struct Doc {
    version: u32,
    /// The host, empty for this machine: checked on load, so a file renamed onto
    /// another host's name, or two names one file system folds together, is an
    /// error and never another host's list.
    host: String,
    /// When the probe answered, in seconds since the Unix epoch.
    at: i64,
    found: Discovery,
}

/// A name for a path part: lowercase letters, digits, `.`, `_` and `-` as they
/// are, every other byte as `%XX` (uppercase letters too). So `user@my-host:22` is
/// a valid file name on every system, two hosts never share one, and a file system
/// that ignores case (macOS, Windows) cannot fold `My-Host` onto `my-host`: `%` is
/// always followed by uppercase hex, which no bare part can spell.
fn part(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// FNV-1a, 64 bits: a short, stable name for a long host.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The file's name for `host` (this machine for `None`): `<host>.json`. A name
/// past [`MAX_NAME`] keeps its first [`KEEP_NAME`] bytes (never half of a `%XX`)
/// and then `~` and a hash of the whole host; `~` never comes out of [`part`].
/// The host in the file is checked on load, so a hash two hosts share is an error,
/// not the other host's list.
pub fn file_name(host: Option<&str>) -> String {
    let Some(host) = host else {
        return format!("{LOCAL}.json");
    };
    let mut name = part(host);
    if name.len() > MAX_NAME {
        let mut cut = KEEP_NAME;
        // Back off a `%XX` cut in half.
        while name[..cut].ends_with('%') || name[..cut - 1].ends_with('%') {
            cut -= 1;
        }
        name.truncate(cut);
        name.push_str(&format!("~{:016x}", fnv1a(host.as_bytes())));
    }
    format!("{name}.json")
}

/// The file for `host` in a state directory.
pub fn path_in(state_dir: &Path, host: Option<&str>) -> PathBuf {
    state_dir.join(DIR).join(file_name(host))
}

/// Keep what a probe of `host` found, made at `at`.
pub fn save(
    state_dir: &Path,
    host: Option<&str>,
    found: &Discovery,
    at: i64,
) -> Result<(), StoreError> {
    let path = path_in(state_dir, host);
    let io_err = |source| StoreError::Io {
        path: path.clone(),
        source,
    };
    let text = serde_json::to_string_pretty(&Doc {
        version: VERSION,
        host: host.unwrap_or_default().to_owned(),
        at,
        found: found.clone(),
    })
    .map_err(|e| StoreError::Corrupt {
        path: path.clone(),
        message: e.to_string(),
    })?;
    if let Some(dir) = path.parent() {
        crate::private::private_dir(dir).map_err(io_err)?;
        crate::private::tighten_dir(dir).map_err(io_err)?;
    }
    crate::private::write_private(&path, (text + "\n").as_bytes()).map_err(io_err)
}

/// The last list for `host`, and when it was made: `None` when there is none. A
/// file that cannot be read as one is an error. Its names pass
/// [`Discovery::cleaned`] again, so an edited file brings no control character into
/// a command.
pub fn load(state_dir: &Path, host: Option<&str>) -> Result<Option<(Discovery, i64)>, StoreError> {
    let path = path_in(state_dir, host);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(StoreError::Io { path, source }),
    };
    let corrupt = |message: String| StoreError::Corrupt {
        path: path.clone(),
        message,
    };
    let doc: Doc = serde_json::from_str(&text)
        .map_err(|e| corrupt(format!("not a list of tde observe: {e}")))?;
    if doc.version != VERSION {
        return Err(corrupt(format!(
            "version {} is not one this tde reads ({VERSION})",
            doc.version
        )));
    }
    if doc.host != host.unwrap_or_default() {
        return Err(corrupt(format!("holds the list of {:?}", doc.host)));
    }
    Ok(Some((doc.found.cleaned(), doc.at)))
}

/// Forget the list for `host`. Nothing to forget is not an error.
pub fn forget(state_dir: &Path, host: Option<&str>) -> Result<(), StoreError> {
    let path = path_in(state_dir, host);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StoreError::Io { path, source }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::observe::Container;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tde-store-observe-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn found() -> Discovery {
        Discovery {
            units: vec!["api.service".to_owned()],
            containers: vec![Container {
                name: "api-app".to_owned(),
                image: "app:1".to_owned(),
                coolify: true,
                service: "api".to_owned(),
                traefik_names: vec!["http-0-abc".to_owned()],
            }],
            ..Discovery::default()
        }
    }

    fn io(dir: &Path) -> impl Fn(io::Error) -> StoreError + '_ {
        move |source| StoreError::Io {
            path: dir.to_owned(),
            source,
        }
    }

    #[test]
    fn a_list_is_kept_per_host_and_forgotten() -> Result<(), StoreError> {
        let dir = scratch("keep");
        assert_eq!(load(&dir, Some("my-host"))?, None);
        save(&dir, Some("my-host"), &found(), 1_700_000_000)?;
        assert_eq!(load(&dir, Some("my-host"))?, Some((found(), 1_700_000_000)));
        // Another host, this machine: none of them.
        assert_eq!(load(&dir, Some("other-host"))?, None);
        assert_eq!(load(&dir, None)?, None);
        save(&dir, None, &Discovery::default(), 1)?;
        assert_eq!(load(&dir, None)?, Some((Discovery::default(), 1)));
        forget(&dir, Some("my-host"))?;
        forget(&dir, Some("my-host"))?;
        assert_eq!(load(&dir, Some("my-host"))?, None);
        assert!(load(&dir, None)?.is_some(), "only that one forgotten");
        // No temporary file is left behind.
        let left: Vec<_> = fs::read_dir(dir.join(DIR))
            .map_err(io(&dir))?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["%local.json"]);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_list_is_owner_only() -> Result<(), StoreError> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("modes");
        // A directory an earlier build left open is tightened.
        fs::create_dir_all(dir.join(DIR)).map_err(io(&dir))?;
        fs::set_permissions(dir.join(DIR), fs::Permissions::from_mode(0o755)).map_err(io(&dir))?;
        save(&dir, Some("my-host"), &found(), 5)?;
        let mode = |p: PathBuf| -> Result<u32, StoreError> {
            Ok(fs::metadata(&p).map_err(io(&dir))?.permissions().mode() & 0o777)
        };
        assert_eq!(mode(dir.join(DIR))?, 0o700);
        assert_eq!(mode(path_in(&dir, Some("my-host")))?, 0o600);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_list_kept_per_target_by_an_older_tde_is_not_read() -> Result<(), StoreError> {
        let dir = scratch("old");
        fs::create_dir_all(dir.join(DIR)).map_err(io(&dir))?;
        fs::write(
            dir.join(DIR).join("my-host+api.json"),
            r#"{"version":1,"host":"my-host","target":"api","at":1,"found":{}}"#,
        )
        .map_err(io(&dir))?;
        assert_eq!(load(&dir, Some("my-host"))?, None);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn file_names_are_portable_and_never_shared() {
        assert_eq!(file_name(Some("my-host")), "my-host.json");
        assert_eq!(
            file_name(Some("user@my-host:22")),
            "user%40my-host%3A22.json"
        );
        assert_eq!(file_name(None), "%local.json");
        // A file system that ignores case cannot fold two hosts together.
        assert_eq!(file_name(Some("My-Host")), "%4Dy-%48ost.json");
        assert_ne!(
            file_name(Some("My-Host")).to_lowercase(),
            file_name(Some("my-host")).to_lowercase()
        );
        for name in [file_name(Some("x/../../y")), file_name(Some("a\\b"))] {
            assert!(!name.contains('/') && !name.contains('\\'), "{name}");
        }
    }

    #[test]
    fn a_long_host_gets_a_short_name_with_its_hash() -> Result<(), StoreError> {
        let long = "A".repeat(300);
        let other = format!("{}B", "A".repeat(299));
        let (a, b) = (file_name(Some(&long)), file_name(Some(&other)));
        assert!(a.len() <= MAX_NAME + 30, "{}", a.len());
        assert_ne!(a, b, "the hash tells them apart");
        assert!(a.starts_with("%41%41") && a.contains('~'), "{a}");
        // Never half of a `%XX`.
        let stem = a.split('~').next().unwrap_or_default();
        assert_eq!(stem.len() % 3, 0, "{stem}");
        // Kept and read back under that name.
        let dir = scratch("long");
        save(&dir, Some(&long), &found(), 9)?;
        assert_eq!(load(&dir, Some(&long))?, Some((found(), 9)));
        assert_eq!(load(&dir, Some(&other))?, None);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn an_edited_file_is_cleaned_or_refused() -> Result<(), StoreError> {
        let dir = scratch("edited");
        let mut bad = found();
        bad.units.push("x\u{1b}[2J.service".to_owned());
        save(&dir, Some("my-host"), &bad, 5)?;
        let (got, _) = load(&dir, Some("my-host"))?.expect("a list");
        assert_eq!(got.units, ["api.service"]);
        // A file renamed onto another host's name is not that host's list.
        fs::rename(path_in(&dir, Some("my-host")), path_in(&dir, Some("other")))
            .map_err(io(&dir))?;
        assert!(load(&dir, Some("other")).is_err());
        fs::write(path_in(&dir, Some("my-host")), "nope").map_err(io(&dir))?;
        assert!(load(&dir, Some("my-host")).is_err());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
