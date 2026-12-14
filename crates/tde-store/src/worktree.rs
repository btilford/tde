//! Worktree records: the source of truth for every worktree tde manages (decision 9).
//!
//! One SQLite database, `~/.local/state/tde/tde.db` (decision 8), created and
//! migrated by tde: `PRAGMA user_version` holds the schema version, and opening a
//! database moves it forward one migration at a time. A database newer than this tde
//! is refused rather than guessed at.
//!
//! The same database keeps spawn lineage ([`crate::lineage`]).
//!
//! A record holds what git does not: the feature a worktree belongs to, the host it
//! lives on, its base branch, the work item it tracks, when it was created, whether
//! tde made it or adopted it, and the state of each setup step. Git state (dirty,
//! ahead and behind) is never stored: it is read fresh from the worktree.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

use crate::event::{StoreError, state_dir};

/// The database file, under [`state_dir`].
pub const DB_FILE: &str = "tde.db";

/// Migrations, in order. Entry `n` takes the schema from version `n` to `n + 1`.
pub(crate) const MIGRATIONS: &[&str] = &[
    // 1: worktrees and their setup steps.
    "CREATE TABLE worktrees (
        id INTEGER PRIMARY KEY,
        feature TEXT NOT NULL,
        repo TEXT NOT NULL,
        host TEXT NOT NULL,
        path TEXT NOT NULL,
        repo_path TEXT,
        branch TEXT,
        base TEXT,
        work_item TEXT,
        created INTEGER NOT NULL,
        origin TEXT NOT NULL,
        UNIQUE (host, path)
    );
    CREATE INDEX worktrees_feature ON worktrees (feature);
    CREATE TABLE worktree_steps (
        worktree INTEGER NOT NULL REFERENCES worktrees (id) ON DELETE CASCADE,
        step TEXT NOT NULL,
        state TEXT NOT NULL,
        updated INTEGER NOT NULL,
        detail TEXT,
        PRIMARY KEY (worktree, step)
    );",
    // 2: links from a checkout to a work item (`tde link`), for any checkout,
    // recorded or not: a repo's main checkout has no worktree record.
    "CREATE TABLE links (
        host TEXT NOT NULL,
        path TEXT NOT NULL,
        work_item TEXT NOT NULL,
        created INTEGER NOT NULL,
        PRIMARY KEY (host, path)
    );",
    // 3: spawn lineage (`crate::lineage`): one parent per child. `server_pid` is
    // the tmux server the child is on, 0 when none (another multiplexer, an agent):
    // a reused `$N` or `%N` on a newer server is another child.
    "CREATE TABLE lineage (
        host TEXT NOT NULL,
        mux TEXT NOT NULL,
        server_pid INTEGER NOT NULL,
        child_kind TEXT NOT NULL,
        child_id TEXT NOT NULL,
        parent_session TEXT,
        parent_pane TEXT,
        parent_agent TEXT,
        created_at INTEGER NOT NULL,
        inferred INTEGER NOT NULL,
        PRIMARY KEY (host, mux, server_pid, child_kind, child_id)
    );",
    // 4: the parent session's name, so a parent that has ended is named by more
    // than its id.
    "ALTER TABLE lineage ADD COLUMN parent_name TEXT;",
];

/// The schema version this tde writes.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// How a record came to exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// `tde worktree new` made the worktree.
    Tde,
    /// `tde worktree adopt` imported a worktree that already existed.
    Adopted,
}

impl Origin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tde => "tde",
            Self::Adopted => "adopted",
        }
    }

    fn parse(s: &str) -> Self {
        if s == "tde" { Self::Tde } else { Self::Adopted }
    }
}

/// Where a setup step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    /// Not started.
    Pending,
    /// In progress.
    Running,
    /// Finished.
    Done,
    /// Finished with an error.
    Failed,
    /// Not run, on purpose.
    Skipped,
}

impl StepState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

/// One setup step of a worktree (copy ignored files, ports, dependencies ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// The step's name.
    pub name: String,
    /// Where it stands.
    pub state: StepState,
    /// When the state last changed, unix seconds.
    pub updated: i64,
    /// A short note: the error of a failed step, say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A worktree to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorktree {
    /// The feature (work item) it belongs to.
    pub feature: String,
    /// The repo name.
    pub repo: String,
    /// The host it lives on.
    pub host: String,
    /// Its directory.
    pub path: PathBuf,
    /// The repo's main checkout, where `git worktree list` finds it again.
    pub repo_path: Option<PathBuf>,
    /// The branch checked out, `None` when detached.
    pub branch: Option<String>,
    /// The branch it was cut from.
    pub base: Option<String>,
    /// A link to the work item: a story, issue, handoff or plan.
    pub work_item: Option<String>,
    /// When it was created, unix seconds.
    pub created: i64,
    /// How the record came to exist.
    pub origin: Origin,
}

/// A recorded worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// The record's id.
    pub id: i64,
    /// The feature (work item) it belongs to.
    pub feature: String,
    /// The repo name.
    pub repo: String,
    /// The host it lives on.
    pub host: String,
    /// Its directory.
    pub path: PathBuf,
    /// The repo's main checkout.
    pub repo_path: Option<PathBuf>,
    /// The branch checked out, `None` when detached.
    pub branch: Option<String>,
    /// The branch it was cut from.
    pub base: Option<String>,
    /// A link to the work item.
    pub work_item: Option<String>,
    /// When it was created, unix seconds.
    pub created: i64,
    /// How the record came to exist.
    pub origin: Origin,
    /// Its setup steps, by name.
    pub steps: Vec<Step>,
}

/// What [`WorktreeStore::insert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inserted {
    /// A new record, with this id.
    New(i64),
    /// A record for that host and path already existed; it is unchanged.
    Exists(i64),
}

/// The worktree records.
#[derive(Debug)]
pub struct WorktreeStore {
    pub(crate) conn: Connection,
    path: PathBuf,
}

fn utf8(path: &Path) -> Result<&str, StoreError> {
    path.to_str().ok_or_else(|| StoreError::NotUtf8 {
        path: path.to_owned(),
    })
}

impl WorktreeStore {
    /// Open the database in [`state_dir`], creating it (and the directory) if needed.
    pub fn open_default() -> Result<Self, StoreError> {
        let dir = state_dir()?;
        std::fs::create_dir_all(&dir).map_err(|source| StoreError::Io {
            path: dir.clone(),
            source,
        })?;
        Self::open(&dir.join(DB_FILE))
    }

    /// Open the database at `path`, creating and migrating it as needed.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = |source| StoreError::Db {
            path: path.to_owned(),
            source,
        };
        let mut conn = Connection::open(path).map_err(db)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db)?;
        conn.pragma_update(None, "foreign_keys", true).map_err(db)?;
        migrate(&mut conn, path)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
        })
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn db(&self) -> impl FnOnce(rusqlite::Error) -> StoreError + '_ {
        move |source| StoreError::Db {
            path: self.path.clone(),
            source,
        }
    }

    /// Record a worktree. A record for the same host and path is left as it is.
    pub fn insert(&self, w: &NewWorktree) -> Result<Inserted, StoreError> {
        let path = utf8(&w.path)?;
        let repo_path = w.repo_path.as_deref().map(utf8).transpose()?;
        let changed = self
            .conn
            .execute(
                "INSERT INTO worktrees
                   (feature, repo, host, path, repo_path, branch, base, work_item, created, origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT (host, path) DO NOTHING",
                params![
                    w.feature,
                    w.repo,
                    w.host,
                    path,
                    repo_path,
                    w.branch,
                    w.base,
                    w.work_item,
                    w.created,
                    w.origin.as_str()
                ],
            )
            .map_err(self.db())?;
        if changed == 1 {
            return Ok(Inserted::New(self.conn.last_insert_rowid()));
        }
        let id = self
            .conn
            .query_row(
                "SELECT id FROM worktrees WHERE host = ?1 AND path = ?2",
                params![w.host, path],
                |r| r.get(0),
            )
            .map_err(self.db())?;
        Ok(Inserted::Exists(id))
    }

    /// One record by id.
    pub fn get(&self, id: i64) -> Result<Option<Worktree>, StoreError> {
        let row = self
            .conn
            .query_row(
                &format!("{SELECT} WHERE id = ?1"),
                params![id],
                row_to_worktree,
            )
            .optional()
            .map_err(self.db())?;
        row.map(|w| self.with_steps(w)).transpose()
    }

    /// Every record, or those of one feature, by feature, repo and path.
    pub fn list(&self, feature: Option<&str>) -> Result<Vec<Worktree>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SELECT} WHERE ?1 IS NULL OR feature = ?1 ORDER BY feature, repo, path"
            ))
            .map_err(self.db())?;
        let rows = stmt
            .query_map(params![feature], row_to_worktree)
            .map_err(self.db())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(self.db())?;
        rows.into_iter().map(|w| self.with_steps(w)).collect()
    }

    fn with_steps(&self, mut w: Worktree) -> Result<Worktree, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT step, state, updated, detail FROM worktree_steps
                 WHERE worktree = ?1 ORDER BY step",
            )
            .map_err(self.db())?;
        w.steps = stmt
            .query_map(params![w.id], |r| {
                Ok(Step {
                    name: r.get(0)?,
                    state: StepState::parse(&r.get::<_, String>(1)?),
                    updated: r.get(2)?,
                    detail: r.get(3)?,
                })
            })
            .map_err(self.db())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(self.db())?;
        Ok(w)
    }

    /// Set the state of one setup step, adding the step if it is new.
    pub fn set_step(
        &self,
        id: i64,
        step: &str,
        state: StepState,
        detail: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        self.conn
            .execute(
                "INSERT INTO worktree_steps (worktree, step, state, updated, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (worktree, step)
                 DO UPDATE SET state = excluded.state, updated = excluded.updated,
                               detail = excluded.detail",
                params![id, step, state.as_str(), now, detail],
            )
            .map_err(self.db())?;
        Ok(())
    }

    /// Move a record to a new path (the worktree was moved).
    pub fn set_path(&self, id: i64, path: &Path) -> Result<(), StoreError> {
        let path = utf8(path)?;
        self.conn
            .execute(
                "UPDATE worktrees SET path = ?2 WHERE id = ?1",
                params![id, path],
            )
            .map_err(self.db())?;
        Ok(())
    }

    /// Set the branch a record names (`None`: detached).
    pub fn set_branch(&self, id: i64, branch: Option<&str>) -> Result<(), StoreError> {
        self.conn
            .execute(
                "UPDATE worktrees SET branch = ?2 WHERE id = ?1",
                params![id, branch],
            )
            .map_err(self.db())?;
        Ok(())
    }

    /// Link the checkout at `path` on `host` to `work_item` (`tde link`), replacing
    /// a link it had. Any checkout, recorded or not.
    pub fn set_link(
        &self,
        host: &str,
        path: &Path,
        work_item: &str,
        created: i64,
    ) -> Result<(), StoreError> {
        let path = utf8(path)?;
        self.conn
            .execute(
                "INSERT INTO links (host, path, work_item, created) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (host, path) DO UPDATE SET work_item = ?3, created = ?4",
                params![host, path, work_item, created],
            )
            .map_err(self.db())?;
        Ok(())
    }

    /// Drop the link of the checkout at `path` on `host`. Whether there was one.
    pub fn remove_link(&self, host: &str, path: &Path) -> Result<bool, StoreError> {
        let path = utf8(path)?;
        let n = self
            .conn
            .execute(
                "DELETE FROM links WHERE host = ?1 AND path = ?2",
                params![host, path],
            )
            .map_err(self.db())?;
        Ok(n > 0)
    }

    /// The links on `host`, as (checkout, work item).
    pub fn links(&self, host: &str) -> Result<Vec<(PathBuf, String)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, work_item FROM links WHERE host = ?1 ORDER BY path")
            .map_err(self.db())?;
        let rows = stmt
            .query_map(params![host], |r| {
                Ok((
                    PathBuf::from(r.get::<_, String>(0)?),
                    r.get::<_, String>(1)?,
                ))
            })
            .map_err(self.db())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(self.db())
    }

    /// Run `f` in one write transaction (`BEGIN IMMEDIATE`): committed when it
    /// returns `Ok`, rolled back when it returns `Err`.
    pub fn atomic<T, E: From<StoreError>>(
        &self,
        f: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<T, E> {
        self.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(self.db())?;
        match f(self) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT").map_err(self.db())?;
                Ok(v)
            }
            Err(e) => {
                // The error that matters is `e`; a failed rollback leaves the
                // transaction to end with the connection.
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Delete a record and its steps. The worktree's files are not touched.
    pub fn remove(&self, id: i64) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM worktrees WHERE id = ?1", params![id])
            .map_err(self.db())?;
        Ok(())
    }
}

const SELECT: &str = "SELECT id, feature, repo, host, path, repo_path, branch, base, work_item,
                             created, origin FROM worktrees";

fn row_to_worktree(r: &rusqlite::Row<'_>) -> rusqlite::Result<Worktree> {
    Ok(Worktree {
        id: r.get(0)?,
        feature: r.get(1)?,
        repo: r.get(2)?,
        host: r.get(3)?,
        path: PathBuf::from(r.get::<_, String>(4)?),
        repo_path: r.get::<_, Option<String>>(5)?.map(PathBuf::from),
        branch: r.get(6)?,
        base: r.get(7)?,
        work_item: r.get(8)?,
        created: r.get(9)?,
        origin: Origin::parse(&r.get::<_, String>(10)?),
        steps: Vec::new(),
    })
}

/// Bring the schema up to [`SCHEMA_VERSION`], one migration per transaction.
fn migrate(conn: &mut Connection, path: &Path) -> Result<(), StoreError> {
    let db = |source| StoreError::Db {
        path: path.to_owned(),
        source,
    };
    let found: u32 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(db)?;
    if found > SCHEMA_VERSION {
        return Err(StoreError::Schema {
            path: path.to_owned(),
            found,
            supported: SCHEMA_VERSION,
        });
    }
    for (from, sql) in (found..).zip(MIGRATIONS.iter().skip(found as usize)) {
        let tx = conn.transaction().map_err(db)?;
        tx.execute_batch(sql).map_err(db)?;
        tx.pragma_update(None, "user_version", from + 1)
            .map_err(db)?;
        tx.commit().map_err(db)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_per_checkout_replaced_and_removed() {
        let dir = std::env::temp_dir().join(format!("tde-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let s = WorktreeStore::open(&dir.join(DB_FILE)).expect("open");
        let api = Path::new("/path/to/src/api");
        s.set_link("host-a", api, "API-142", 1).expect("link");
        s.set_link("host-a", Path::new("/path/to/src/web"), "WEB-7", 2)
            .expect("link");
        s.set_link("host-b", api, "OTHER-1", 3).expect("link");
        s.set_link("host-a", api, "API-150", 4).expect("relink");
        assert_eq!(
            s.links("host-a").expect("links"),
            [
                (api.to_owned(), "API-150".to_owned()),
                (PathBuf::from("/path/to/src/web"), "WEB-7".to_owned()),
            ]
        );
        assert!(s.remove_link("host-a", api).expect("unlink"));
        assert!(
            !s.remove_link("host-a", api).expect("again"),
            "nothing left"
        );
        assert_eq!(s.links("host-b").expect("links").len(), 1, "another host's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("tde-store-worktree-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn new(feature: &str, repo: &str, path: &str) -> NewWorktree {
        NewWorktree {
            feature: feature.to_owned(),
            repo: repo.to_owned(),
            host: "my-host".to_owned(),
            path: PathBuf::from(path),
            repo_path: Some(PathBuf::from(format!("/path/to/{repo}"))),
            branch: Some(format!("feat/{feature}")),
            base: Some("master".to_owned()),
            work_item: Some("Roadmap/Stories/example".to_owned()),
            created: 1_700_000_000,
            origin: Origin::Tde,
        }
    }

    #[test]
    fn a_new_database_is_at_the_current_schema() -> Result<(), StoreError> {
        let path = scratch("fresh").join(DB_FILE);
        let store = WorktreeStore::open(&path)?;
        let v: u32 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(store.db())?;
        assert_eq!(v, SCHEMA_VERSION);
        drop(store);
        // Opening again runs no migration and keeps the data.
        WorktreeStore::open(&path)?;
        Ok(())
    }

    #[test]
    fn a_newer_database_is_refused() -> Result<(), StoreError> {
        let path = scratch("newer").join(DB_FILE);
        let conn = Connection::open(&path).map_err(|source| StoreError::Db {
            path: path.clone(),
            source,
        })?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .map_err(|source| StoreError::Db {
                path: path.clone(),
                source,
            })?;
        drop(conn);
        let err = WorktreeStore::open(&path).expect_err("newer schema");
        assert!(matches!(err, StoreError::Schema { found, .. } if found == SCHEMA_VERSION + 1));
        assert!(err.to_string().contains("newer"), "{err}");
        Ok(())
    }

    #[test]
    fn records_round_trip_and_filter_by_feature() -> Result<(), StoreError> {
        let store = WorktreeStore::open(&scratch("roundtrip").join(DB_FILE))?;
        let a = new("api-refactor", "api", "/path/to/worktrees/api-refactor/api");
        let Inserted::New(id) = store.insert(&a)? else {
            panic!("expected a new record");
        };
        store.insert(&new(
            "api-refactor",
            "web",
            "/path/to/worktrees/api-refactor/web",
        ))?;
        store.insert(&new("docs", "site", "/path/to/worktrees/docs/site"))?;

        let all = store.list(None)?;
        assert_eq!(all.len(), 3);
        let one = store.list(Some("api-refactor"))?;
        assert_eq!(
            one.iter().map(|w| w.repo.as_str()).collect::<Vec<_>>(),
            ["api", "web"]
        );
        let got = store.get(id)?.expect("record");
        assert_eq!(got.feature, a.feature);
        assert_eq!(got.path, a.path);
        assert_eq!(got.repo_path, a.repo_path);
        assert_eq!(got.branch, a.branch);
        assert_eq!(got.base, a.base);
        assert_eq!(got.work_item, a.work_item);
        assert_eq!(got.created, a.created);
        assert_eq!(got.origin, Origin::Tde);
        assert!(got.steps.is_empty());
        Ok(())
    }

    #[test]
    fn the_same_host_and_path_is_recorded_once() -> Result<(), StoreError> {
        let store = WorktreeStore::open(&scratch("dupe").join(DB_FILE))?;
        let a = new("f", "api", "/path/to/worktrees/f/api");
        let Inserted::New(id) = store.insert(&a)? else {
            panic!("expected a new record");
        };
        let again = NewWorktree {
            feature: "other".to_owned(),
            ..a.clone()
        };
        assert_eq!(store.insert(&again)?, Inserted::Exists(id));
        assert_eq!(store.get(id)?.expect("record").feature, "f");
        // Another host may have the same path.
        let elsewhere = NewWorktree {
            host: "other-host".to_owned(),
            ..a
        };
        assert!(matches!(store.insert(&elsewhere)?, Inserted::New(_)));
        Ok(())
    }

    #[test]
    fn steps_are_set_updated_and_removed_with_the_record() -> Result<(), StoreError> {
        let store = WorktreeStore::open(&scratch("steps").join(DB_FILE))?;
        let Inserted::New(id) = store.insert(&new("f", "api", "/path/to/w/f/api"))? else {
            panic!("expected a new record");
        };
        store.set_step(id, "ports", StepState::Running, None, 10)?;
        store.set_step(id, "deps", StepState::Failed, Some("exit 1"), 11)?;
        store.set_step(id, "ports", StepState::Done, None, 12)?;
        let steps = store.get(id)?.expect("record").steps;
        assert_eq!(
            steps,
            vec![
                Step {
                    name: "deps".to_owned(),
                    state: StepState::Failed,
                    updated: 11,
                    detail: Some("exit 1".to_owned()),
                },
                Step {
                    name: "ports".to_owned(),
                    state: StepState::Done,
                    updated: 12,
                    detail: None,
                },
            ]
        );
        store.remove(id)?;
        assert_eq!(store.get(id)?, None);
        let left: i64 = store
            .conn
            .query_row("SELECT count(*) FROM worktree_steps", [], |r| r.get(0))
            .map_err(store.db())?;
        assert_eq!(left, 0, "steps go with their record");
        Ok(())
    }

    #[test]
    fn path_and_branch_can_be_repaired() -> Result<(), StoreError> {
        let store = WorktreeStore::open(&scratch("repair").join(DB_FILE))?;
        let Inserted::New(id) = store.insert(&new("f", "api", "/path/to/w/f/api"))? else {
            panic!("expected a new record");
        };
        store.set_path(id, Path::new("/path/to/w/f/api-moved"))?;
        store.set_branch(id, None)?;
        let got = store.get(id)?.expect("record");
        assert_eq!(got.path, PathBuf::from("/path/to/w/f/api-moved"));
        assert_eq!(got.branch, None);
        Ok(())
    }

    #[test]
    fn atomic_rolls_back_on_error_and_commits_on_ok() -> Result<(), StoreError> {
        let store = WorktreeStore::open(&scratch("atomic").join(DB_FILE))?;
        let a = new("f", "api", "/path/to/w/f/api");
        let b = new("f", "web", "/path/to/w/f/web");
        let Inserted::New(ida) = store.insert(&a)? else {
            panic!("expected a new record");
        };
        store.insert(&b)?;
        // Moving both to one path fails on the second write: nothing is kept.
        let res: Result<(), StoreError> = store.atomic(|s| {
            s.set_path(ida, Path::new("/path/to/w/f/moved"))?;
            s.set_path(ida + 1, Path::new("/path/to/w/f/moved"))
        });
        assert!(matches!(res, Err(StoreError::Db { .. })), "{res:?}");
        assert_eq!(store.get(ida)?.expect("record").path, a.path, "rolled back");
        store.atomic(|s| s.set_path(ida, Path::new("/path/to/w/f/moved")))?;
        assert_eq!(
            store.get(ida)?.expect("record").path,
            PathBuf::from("/path/to/w/f/moved")
        );
        Ok(())
    }
}
