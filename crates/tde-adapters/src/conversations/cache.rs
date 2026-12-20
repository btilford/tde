//! The metadata cache, `meta.db` under the XDG cache dir (decision 29).
//!
//! One row for each conversation file (path, mtime, size, agent, cwd, title, last
//! activity, and the byte offset its last read stopped at), plus keyed entries for
//! the SQLite stores: a store's change signature, and each session's preview under
//! the stamp it was read at. Everything in it is derived from the agents' stores, so
//! it can be deleted at any time; a missing or unreadable cache only means a slower
//! first read. A cache from another version of tde is dropped and rebuilt.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension as _, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use super::{AgentKind, Conversation};

/// The schema version, in `PRAGMA user_version`. Bump it to rebuild old caches.
const VERSION: i32 = 3;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (
    path        TEXT PRIMARY KEY,
    agent       TEXT NOT NULL,
    mtime       INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    offset      INTEGER NOT NULL,
    head        BLOB NOT NULL,
    cwd         TEXT,
    title       TEXT,
    last_active INTEGER,
    data        TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS entries (
    source TEXT NOT NULL,
    key    TEXT NOT NULL,
    stamp  TEXT NOT NULL,
    data   TEXT NOT NULL,
    PRIMARY KEY (source, key)
);
";

/// Why the cache could not be opened.
#[derive(Debug, Error)]
pub enum CacheError {
    /// The directory could not be made.
    #[error("{path}: {source}")]
    Io {
        /// The path.
        path: PathBuf,
        /// Why.
        #[source]
        source: io::Error,
    },
    /// SQLite refused it.
    #[error("{path}: {source}")]
    Sqlite {
        /// The path.
        path: PathBuf,
        /// Why.
        #[source]
        source: rusqlite::Error,
    },
}

/// What the cache knows about one conversation file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// Its modification time when read, in milliseconds since the Unix epoch.
    pub mtime: i64,
    /// Its size when read.
    pub size: u64,
    /// Where reading stopped: the end of the last complete line.
    pub offset: u64,
    /// Its first bytes, to notice a file rewritten rather than appended to.
    pub head: Vec<u8>,
    /// What the lines up to `offset` said.
    pub conversation: Conversation,
}

/// The metadata cache. [`Cache::none`] caches nothing.
#[derive(Debug)]
pub struct Cache {
    conn: Option<Mutex<Connection>>,
    path: Option<PathBuf>,
}

impl Cache {
    /// A cache that remembers nothing: every read starts from scratch.
    pub const fn none() -> Self {
        Self {
            conn: None,
            path: None,
        }
    }

    /// Open (or create) the cache at `path`.
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        let sqlite = |source| CacheError::Sqlite {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| CacheError::Io {
                path: dir.to_owned(),
                source,
            })?;
        }
        let conn = Connection::open(path).map_err(sqlite)?;
        conn.busy_timeout(std::time::Duration::from_millis(500))
            .map_err(sqlite)?;
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sqlite)?;
        if version != VERSION {
            conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS files; DROP TABLE IF EXISTS entries; PRAGMA user_version = {VERSION};"
            ))
            .map_err(sqlite)?;
        }
        conn.execute_batch(SCHEMA).map_err(sqlite)?;
        Ok(Self {
            conn: Some(Mutex::new(conn)),
            path: Some(path.to_owned()),
        })
    }

    /// Where it lives, if on disk.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        let conn = self.conn.as_ref()?;
        let conn = conn.lock().unwrap_or_else(PoisonError::into_inner);
        f(&conn).ok()
    }

    /// The row of the file at `path`.
    pub fn file(&self, path: &str) -> Option<FileRow> {
        self.with(|c| {
            c.query_row(
                "SELECT mtime, size, offset, head, data FROM files WHERE path = ?1",
                [path],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()
        })
        .flatten()
        .and_then(|(mtime, size, offset, head, data)| {
            Some(FileRow {
                mtime,
                size: u64::try_from(size).ok()?,
                offset: u64::try_from(offset).ok()?,
                head,
                conversation: serde_json::from_str(&data).ok()?,
            })
        })
    }

    /// Remember the file at `path`. Whether it was written: a failed write costs
    /// only a full read next time, the cache being derived.
    pub fn put_file(&self, path: &str, row: &FileRow) -> bool {
        let Ok(data) = serde_json::to_string(&row.conversation) else {
            return false;
        };
        let c = &row.conversation;
        self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO files
                 (path, agent, mtime, size, offset, head, cwd, title, last_active, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    path,
                    c.agent.name(),
                    row.mtime,
                    i64::try_from(row.size).unwrap_or(i64::MAX),
                    i64::try_from(row.offset).unwrap_or(i64::MAX),
                    row.head,
                    c.cwd,
                    c.title,
                    c.last_active,
                    data
                ],
            )
        })
        .is_some()
    }

    /// Forget `agent`'s files that are not in `keep` (deleted since).
    pub fn forget_files(&self, agent: AgentKind, keep: &HashSet<String>) {
        let Some(known) = self.with(|c| {
            let mut stmt = c.prepare("SELECT path FROM files WHERE agent = ?1")?;
            stmt.query_map([agent.name()], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        }) else {
            return;
        };
        for path in known.iter().filter(|p| !keep.contains(*p)) {
            self.with(|c| c.execute("DELETE FROM files WHERE path = ?1", [path]));
        }
    }

    /// The entry `key` of `source`: the stamp it was stored under and its value.
    pub fn entry<T: DeserializeOwned>(&self, source: &str, key: &str) -> Option<(String, T)> {
        let (stamp, data) = self
            .with(|c| {
                c.query_row(
                    "SELECT stamp, data FROM entries WHERE source = ?1 AND key = ?2",
                    [source, key],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
            })
            .flatten()?;
        Some((stamp, serde_json::from_str(&data).ok()?))
    }

    /// Store `value` as entry `key` of `source`, under `stamp`. Failures are
    /// ignored, as for [`Cache::put_file`].
    pub fn put_entry<T: Serialize>(&self, source: &str, key: &str, stamp: &str, value: &T) {
        let Ok(data) = serde_json::to_string(value) else {
            return;
        };
        self.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO entries (source, key, stamp, data) VALUES (?1, ?2, ?3, ?4)",
                params![source, key, stamp, data],
            )
        });
    }

    /// Forget the entries of `source` whose key is not in `keep`.
    pub fn forget_entries(&self, source: &str, keep: &HashSet<String>) {
        let Some(known) = self.with(|c| {
            let mut stmt = c.prepare("SELECT key FROM entries WHERE source = ?1")?;
            stmt.query_map([source], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        }) else {
            return;
        };
        for key in known.iter().filter(|k| !keep.contains(*k)) {
            self.with(|c| {
                c.execute(
                    "DELETE FROM entries WHERE source = ?1 AND key = ?2",
                    [source, key.as_str()],
                )
            });
        }
    }
}

/// Delete the cache at `path`, with its SQLite side files. Whether there was one.
pub fn delete(path: &Path) -> io::Result<bool> {
    let mut found = false;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        match std::fs::remove_file(PathBuf::from(p)) {
            Ok(()) => found = true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tde-meta-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("tde").join("meta.db")
    }

    #[test]
    fn files_and_entries_round_trip_and_survive_a_reopen() {
        let path = scratch("round-trip");
        let mut conv = Conversation::new(AgentKind::Claude, "u");
        conv.title = Some("t".into());
        let row = FileRow {
            mtime: 5,
            size: 10,
            offset: 8,
            head: b"{\"a\"".to_vec(),
            conversation: conv,
        };
        {
            let cache = Cache::open(&path).expect("open");
            assert_eq!(cache.file("/f"), None);
            cache.put_file("/f", &row);
            cache.put_entry("hermes", "s1", "stamp", &vec![1, 2]);
        }
        let cache = Cache::open(&path).expect("reopen");
        assert_eq!(cache.file("/f"), Some(row));
        assert_eq!(
            cache.entry::<Vec<i32>>("hermes", "s1"),
            Some(("stamp".to_owned(), vec![1, 2]))
        );
        cache.forget_files(AgentKind::Claude, &HashSet::new());
        assert_eq!(cache.file("/f"), None);
        cache.forget_entries("hermes", &HashSet::new());
        assert_eq!(cache.entry::<Vec<i32>>("hermes", "s1"), None);

        drop(cache);
        assert!(delete(&path).expect("delete"));
        assert!(!path.exists());
        assert!(!delete(&path).expect("delete again"));
    }

    #[test]
    fn another_version_is_dropped() {
        let path = scratch("version");
        {
            let cache = Cache::open(&path).expect("open");
            cache.put_entry("x", "k", "s", &1);
            let conn = Connection::open(&path).expect("raw");
            conn.execute_batch("PRAGMA user_version = 99")
                .expect("bump");
        }
        let cache = Cache::open(&path).expect("reopen");
        assert_eq!(cache.entry::<i32>("x", "k"), None);
    }

    #[test]
    fn none_remembers_nothing() {
        let cache = Cache::none();
        cache.put_entry("x", "k", "s", &1);
        assert_eq!(cache.entry::<i32>("x", "k"), None);
        assert_eq!(cache.path(), None);
    }
}
