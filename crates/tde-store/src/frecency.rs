//! Frecency: how often and how recently each item was opened (decision 26).
//!
//! One JSON file, `frecency.json` in the state directory, one per machine. The
//! portal loads it at start and records a visit when something is opened. Several
//! portals can be open at once, so a visit locks the file, re-reads it, adds the
//! visit and writes it back by rename: one portal never overwrites another's visits.
//! The lock is an advisory lock on a sidecar file, released by the OS when the
//! process exits, so a crash leaves nothing stale.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::StoreError;

/// The file's name in the state directory.
pub const FILE: &str = "frecency.json";

/// How many items the file keeps. Past it the least recently opened go.
pub const KEEP: usize = 2000;

/// How long a visit waits for another tde before it gives up.
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// One item's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visit {
    /// How many times it was opened.
    pub count: u32,
    /// When it was last opened, in seconds since the Unix epoch.
    pub last: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Doc {
    version: u32,
    visits: BTreeMap<String, Visit>,
}

/// The frecency file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrecencyStore {
    path: PathBuf,
    visits: BTreeMap<String, Visit>,
}

impl FrecencyStore {
    /// The file in a state directory.
    pub fn path_in(state_dir: &Path) -> PathBuf {
        state_dir.join(FILE)
    }

    /// Read the file at `path`. A missing file is no history. A file that cannot be
    /// parsed is an error, and is left as it is: a visit never replaces it.
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            path: path.to_owned(),
            visits: read(path)?,
        })
    }

    /// The file this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every item with its count and last visit, by id.
    pub fn visits(&self) -> impl Iterator<Item = (&str, Visit)> {
        self.visits.iter().map(|(id, v)| (id.as_str(), *v))
    }

    /// Record that `id` was opened at `at`, and save. Visits other tdes saved since
    /// this one loaded are kept.
    pub fn visit(&mut self, id: &str, at: i64) -> Result<(), StoreError> {
        let io_err = |source| StoreError::Io {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let _lock = Lock::take(&self.path)?;
        let mut visits = read(&self.path)?;
        let v = visits
            .entry(id.to_owned())
            .or_insert(Visit { count: 0, last: at });
        v.count = v.count.saturating_add(1);
        v.last = v.last.max(at);
        prune(&mut visits, KEEP);
        let text = serde_json::to_string_pretty(&Doc {
            version: 1,
            visits: visits.clone(),
        })
        .map_err(|e| StoreError::Corrupt {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        let tmp = self
            .path
            .with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&tmp, text + "\n").map_err(io_err)?;
        fs::rename(&tmp, &self.path).map_err(io_err)?;
        self.visits = visits;
        Ok(())
    }
}

fn read(path: &Path) -> Result<BTreeMap<String, Visit>, StoreError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(StoreError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let doc: Doc = serde_json::from_str(&text).map_err(|e| StoreError::Corrupt {
        path: path.to_owned(),
        message: format!("not a frecency file: {e}"),
    })?;
    if doc.version > 1 {
        return Err(StoreError::Corrupt {
            path: path.to_owned(),
            message: format!(
                "version {} is newer than this tde supports (1)",
                doc.version
            ),
        });
    }
    Ok(doc.visits)
}

/// Drop the least recently opened until `keep` remain.
fn prune(visits: &mut BTreeMap<String, Visit>, keep: usize) {
    if visits.len() <= keep {
        return;
    }
    let mut by_age: Vec<(i64, String)> = visits.iter().map(|(k, v)| (v.last, k.clone())).collect();
    by_age.sort();
    for (_, id) in by_age.into_iter().take(visits.len() - keep) {
        visits.remove(&id);
    }
}

struct Lock {
    _file: fs::File,
}

impl Lock {
    fn take(state: &Path) -> Result<Self, StoreError> {
        let io_err = |source| StoreError::Io {
            path: state.to_owned(),
            source,
        };
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(state.with_extension("json.lock"))
            .map_err(io_err)?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(fs::TryLockError::WouldBlock) => {
                    if Instant::now() > deadline {
                        return Err(StoreError::Locked {
                            path: state.to_owned(),
                        });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(fs::TryLockError::Error(e)) => return Err(io_err(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-frecency-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir.join(FILE)
    }

    #[test]
    fn a_missing_file_is_no_history() {
        let path = scratch("missing");
        let s = FrecencyStore::load(&path).expect("load");
        assert_eq!(s.visits().count(), 0);
        assert!(!path.exists(), "loading writes nothing");
    }

    #[test]
    fn a_visit_is_saved_and_read_back() {
        let path = scratch("roundtrip");
        let mut s = FrecencyStore::load(&path).expect("load");
        s.visit("project:example.com/team/api", 1_000)
            .expect("visit");
        s.visit("project:example.com/team/api", 2_000)
            .expect("visit");
        s.visit("session:host-a:tmux/api", 1_500).expect("visit");
        let again = FrecencyStore::load(&path).expect("reload");
        let all: Vec<_> = again.visits().collect();
        assert_eq!(
            all,
            [
                (
                    "project:example.com/team/api",
                    Visit {
                        count: 2,
                        last: 2_000
                    }
                ),
                (
                    "session:host-a:tmux/api",
                    Visit {
                        count: 1,
                        last: 1_500
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_visit_keeps_what_another_portal_saved_since_loading() {
        let path = scratch("merge");
        let mut one = FrecencyStore::load(&path).expect("load");
        let mut two = FrecencyStore::load(&path).expect("load");
        one.visit("a", 10).expect("visit");
        two.visit("b", 20).expect("visit");
        let all = FrecencyStore::load(&path).expect("reload");
        assert_eq!(
            all.visits().map(|(id, _)| id).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(two.visits().count(), 2, "and it sees them too");
    }

    #[test]
    fn a_corrupt_file_is_an_error_and_a_visit_never_replaces_it() {
        let path = scratch("corrupt");
        fs::write(&path, "{ not json").expect("write");
        assert!(matches!(
            FrecencyStore::load(&path),
            Err(StoreError::Corrupt { .. })
        ));
        let mut s = FrecencyStore {
            path: path.clone(),
            visits: BTreeMap::new(),
        };
        assert!(s.visit("a", 1).is_err());
        assert_eq!(fs::read_to_string(&path).expect("read"), "{ not json");
    }

    #[test]
    fn a_newer_version_is_refused() {
        let path = scratch("newer");
        fs::write(&path, r#"{"version": 9, "visits": {}}"#).expect("write");
        let err = FrecencyStore::load(&path).expect_err("newer");
        assert!(err.to_string().contains("newer"), "{err}");
    }

    #[test]
    fn the_least_recent_go_when_there_are_too_many() {
        let mut v: BTreeMap<String, Visit> = (0..10)
            .map(|i| (format!("i{i}"), Visit { count: 1, last: i }))
            .collect();
        prune(&mut v, 4);
        assert_eq!(
            v.keys().map(String::as_str).collect::<Vec<_>>(),
            ["i6", "i7", "i8", "i9"]
        );
    }

    #[test]
    fn concurrent_visits_all_land() {
        let path = scratch("threads");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut s = FrecencyStore::load(&path).expect("load");
                    for n in 0..5 {
                        s.visit("shared", i * 10 + n).expect("visit");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("thread");
        }
        let all = FrecencyStore::load(&path).expect("reload");
        let (_, v) = all
            .visits()
            .find(|(id, _)| *id == "shared")
            .expect("shared");
        assert_eq!(v.count, 40, "no visit was lost");
    }
}
