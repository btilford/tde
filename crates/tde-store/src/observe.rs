//! `tde observe`'s last list: what the last probe of a host found for a target,
//! kept so a down host still shows its sources (board SurfEmpty), greyed, with
//! their age.
//!
//! Principle 7 (show, do not store) covers observability data: tde never keeps a
//! log line or a metric. This keeps only tde's own discovery, the names a probe
//! found ([`Discovery`]): units, containers, a proxy's metrics port. The commands
//! are rebuilt from them each run, so a list on disk never holds one.
//!
//! One small JSON file per host and target, in `observe/` under the state directory,
//! written by rename so a reader never sees half of one. `tde observe --fresh`
//! deletes it before asking; deleting the directory forgets every host.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tde_core::observe::Discovery;

use crate::StoreError;

/// The directory under the state directory.
pub const DIR: &str = "observe";

/// What the file's name says for this machine (no `--host`). `%` then a word that
/// is not two hex digits: [`file_name`] never writes it for a host.
const LOCAL: &str = "%local";

/// A file's contents.
#[derive(Debug, Serialize, Deserialize)]
struct Doc {
    version: u32,
    /// The host, empty for this machine: checked on load, against a renamed file.
    host: String,
    target: String,
    /// When the probe answered, in seconds since the Unix epoch.
    at: i64,
    found: Discovery,
}

/// A name for a path part: letters, digits, `.`, `_` and `-` as they are, every
/// other byte as `%XX`, so `user@my-host:22` is a valid file name on every system
/// and two hosts never share one.
fn part(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The file's name for `host` (this machine for `None`) and `target`:
/// `<host>+<target>.json`. `+` never comes out of [`part`], so it parts them.
pub fn file_name(host: Option<&str>, target: &str) -> String {
    format!(
        "{}+{}.json",
        host.map_or_else(|| LOCAL.to_owned(), part),
        part(target)
    )
}

/// The file for `host` and `target` in a state directory.
pub fn path_in(state_dir: &Path, host: Option<&str>, target: &str) -> PathBuf {
    state_dir.join(DIR).join(file_name(host, target))
}

/// Keep what a probe of `host` found for `target`, made at `at`.
pub fn save(
    state_dir: &Path,
    host: Option<&str>,
    target: &str,
    found: &Discovery,
    at: i64,
) -> Result<(), StoreError> {
    let path = path_in(state_dir, host, target);
    let io_err = |source| StoreError::Io {
        path: path.clone(),
        source,
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io_err)?;
    }
    let text = serde_json::to_string_pretty(&Doc {
        version: 1,
        host: host.unwrap_or_default().to_owned(),
        target: target.to_owned(),
        at,
        found: found.clone(),
    })
    .map_err(|e| StoreError::Corrupt {
        path: path.clone(),
        message: e.to_string(),
    })?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, text + "\n").map_err(io_err)?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io_err(e)
    })
}

/// The last list for `host` and `target`, and when it was made: `None` when there
/// is none. A file that cannot be read as one is an error. Its names pass
/// [`Discovery::cleaned`] again, so an edited file brings no control character into
/// a command.
pub fn load(
    state_dir: &Path,
    host: Option<&str>,
    target: &str,
) -> Result<Option<(Discovery, i64)>, StoreError> {
    let path = path_in(state_dir, host, target);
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
    if doc.version != 1 {
        return Err(corrupt(format!(
            "version {} is not one this tde reads (1)",
            doc.version
        )));
    }
    if doc.host != host.unwrap_or_default() || doc.target != target {
        return Err(corrupt(format!(
            "holds the list of {:?} on {:?}",
            doc.target, doc.host
        )));
    }
    Ok(Some((doc.found.cleaned(), doc.at)))
}

/// Forget the list for `host` and `target`. Nothing to forget is not an error.
pub fn forget(state_dir: &Path, host: Option<&str>, target: &str) -> Result<(), StoreError> {
    let path = path_in(state_dir, host, target);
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
            }],
            ..Discovery::default()
        }
    }

    #[test]
    fn a_list_is_kept_per_host_and_target_and_forgotten() -> Result<(), StoreError> {
        let dir = scratch("keep");
        assert_eq!(load(&dir, Some("my-host"), "api")?, None);
        save(&dir, Some("my-host"), "api", &found(), 1_700_000_000)?;
        assert_eq!(
            load(&dir, Some("my-host"), "api")?,
            Some((found(), 1_700_000_000))
        );
        // Another target, another host, this machine: none of them.
        assert_eq!(load(&dir, Some("my-host"), "web")?, None);
        assert_eq!(load(&dir, Some("other-host"), "api")?, None);
        assert_eq!(load(&dir, None, "api")?, None);
        save(&dir, None, "api", &Discovery::default(), 1)?;
        assert_eq!(load(&dir, None, "api")?, Some((Discovery::default(), 1)));
        forget(&dir, Some("my-host"), "api")?;
        forget(&dir, Some("my-host"), "api")?;
        assert_eq!(load(&dir, Some("my-host"), "api")?, None);
        assert!(
            load(&dir, None, "api")?.is_some(),
            "only that one forgotten"
        );
        // No temporary file is left behind.
        let left: Vec<_> = fs::read_dir(dir.join(DIR))
            .map_err(|source| StoreError::Io {
                path: dir.clone(),
                source,
            })?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["%local+api.json"]);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn file_names_are_portable_and_never_shared() {
        assert_eq!(file_name(Some("my-host"), "api"), "my-host+api.json");
        assert_eq!(
            file_name(Some("user@my-host:22"), "api.v2"),
            "user%40my-host%3A22+api.v2.json"
        );
        assert_eq!(file_name(None, "api"), "%local+api.json");
        assert_ne!(file_name(Some("a"), "b-c"), file_name(Some("a-b"), "c"));
        for name in [
            file_name(Some("x/../../y"), "z"),
            file_name(Some("a\\b"), "c"),
        ] {
            assert!(!name.contains('/') && !name.contains('\\'), "{name}");
        }
    }

    #[test]
    fn an_edited_file_is_cleaned_or_refused() -> Result<(), StoreError> {
        let dir = scratch("edited");
        let mut bad = found();
        bad.units.push("x\u{1b}[2J.service".to_owned());
        save(&dir, Some("my-host"), "api", &bad, 5)?;
        let (got, _) = load(&dir, Some("my-host"), "api")?.expect("a list");
        assert_eq!(got.units, ["api.service"]);
        // A file renamed onto another host's name is not that host's list.
        fs::rename(
            path_in(&dir, Some("my-host"), "api"),
            path_in(&dir, Some("other"), "api"),
        )
        .map_err(|source| StoreError::Io {
            path: dir.clone(),
            source,
        })?;
        assert!(load(&dir, Some("other"), "api").is_err());
        fs::write(path_in(&dir, Some("my-host"), "web"), "nope").map_err(|source| {
            StoreError::Io {
                path: dir.clone(),
                source,
            }
        })?;
        assert!(load(&dir, Some("my-host"), "web").is_err());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
