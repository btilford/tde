//! Spawn lineage in `tde.db` ([`tde_core::spawn`]): what each session, pane and
//! agent was spawned from, one parent per child.
//!
//! A row tde records when it makes the child ([`WorktreeStore::record_spawn`] with
//! `inferred: false`) replaces one the daemon inferred before it; an inferred row
//! never replaces anything. Rows are kept across daemon restarts: a child of a tmux
//! server that has since restarted is told apart by its server pid, and a row whose
//! child is gone is simply not placed ([`tde_core::spawn::resolve`]).

use rusqlite::params;
use tde_core::MuxKind;
use tde_core::spawn::{NodeKind, Spawn, SpawnParent};

use crate::event::StoreError;
use crate::worktree::WorktreeStore;

impl WorktreeStore {
    /// Keep `spawn`. One parent per child: a row for the same child is kept, unless
    /// it was inferred and this one is not. Whether this one was written.
    pub fn record_spawn(&self, spawn: &Spawn) -> Result<bool, StoreError> {
        let n = self
            .conn
            .execute(
                "INSERT INTO lineage (host, mux, server_pid, child_kind, child_id,
                   parent_session, parent_pane, parent_agent, created_at, inferred,
                   parent_name)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (host, mux, server_pid, child_kind, child_id) DO UPDATE SET
                   parent_session = excluded.parent_session,
                   parent_pane = excluded.parent_pane,
                   parent_agent = excluded.parent_agent,
                   parent_name = excluded.parent_name,
                   created_at = excluded.created_at,
                   inferred = excluded.inferred
                 WHERE lineage.inferred = 1 AND excluded.inferred = 0",
                params![
                    spawn.host,
                    spawn.mux.map_or("", MuxKind::name),
                    spawn.server_pid.unwrap_or(0),
                    spawn.child.name(),
                    spawn.child_id,
                    spawn.parent.session,
                    spawn.parent.pane,
                    spawn.parent.agent,
                    spawn.created_at,
                    spawn.inferred,
                    spawn.parent.name,
                ],
            )
            .map_err(self.db())?;
        Ok(n > 0)
    }

    /// Whether a row for this child exists.
    pub fn has_spawn(
        &self,
        host: &str,
        mux: MuxKind,
        server_pid: Option<u32>,
        child: NodeKind,
        child_id: &str,
    ) -> Result<bool, StoreError> {
        self.conn
            .query_row(
                "SELECT count(*) FROM lineage WHERE host = ?1 AND mux = ?2
                   AND server_pid = ?3 AND child_kind = ?4 AND child_id = ?5",
                params![
                    host,
                    mux.name(),
                    server_pid.unwrap_or(0),
                    child.name(),
                    child_id
                ],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .map_err(self.db())
    }

    /// Every row of `host`, oldest first.
    pub fn spawns(&self, host: &str) -> Result<Vec<Spawn>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT host, mux, server_pid, child_kind, child_id, parent_session,
                        parent_pane, parent_agent, created_at, inferred, parent_name
                 FROM lineage WHERE host = ?1 ORDER BY created_at, child_id",
            )
            .map_err(self.db())?;
        let rows = stmt
            .query_map(params![host], |r| {
                let pid: i64 = r.get(2)?;
                Ok((
                    Spawn {
                        host: r.get(0)?,
                        mux: MuxKind::parse(&r.get::<_, String>(1)?),
                        server_pid: u32::try_from(pid).ok().filter(|p| *p != 0),
                        child: NodeKind::Session,
                        child_id: r.get(4)?,
                        parent: SpawnParent {
                            session: r.get(5)?,
                            pane: r.get(6)?,
                            agent: r.get(7)?,
                            name: r.get(10)?,
                        },
                        created_at: r.get(8)?,
                        inferred: r.get(9)?,
                    },
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(self.db())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(self.db())?;
        // A kind this tde does not know (a newer one wrote it) is left out.
        Ok(rows
            .into_iter()
            .filter_map(|(mut s, kind)| {
                s.child = NodeKind::parse(&kind)?;
                Some(s)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;

    use super::*;
    use crate::worktree::{DB_FILE, MIGRATIONS, SCHEMA_VERSION};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("tde-store-lineage-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir.join(DB_FILE)
    }

    fn spawn(child: &str, pid: Option<u32>, parent: Option<&str>, inferred: bool) -> Spawn {
        Spawn {
            host: "my-host".to_owned(),
            mux: Some(MuxKind::Tmux),
            server_pid: pid,
            child: NodeKind::Session,
            child_id: child.to_owned(),
            parent: SpawnParent {
                session: parent.map(str::to_owned),
                pane: parent.map(|_| "%1".to_owned()),
                agent: None,
                name: None,
            },
            created_at: 1_700_000_000,
            inferred,
        }
    }

    #[test]
    fn rows_round_trip_one_parent_per_child() -> Result<(), StoreError> {
        let s = WorktreeStore::open(&scratch("roundtrip"))?;
        assert!(s.record_spawn(&spawn("$2", Some(100), Some("$1"), false))?);
        // The same child again: the first row stands.
        assert!(!s.record_spawn(&spawn("$2", Some(100), Some("$9"), false))?);
        // An agent, which has no multiplexer or server.
        let agent = Spawn {
            mux: None,
            server_pid: None,
            child: NodeKind::Agent,
            child_id: "a1b2c3".to_owned(),
            parent: SpawnParent {
                agent: Some("parent-agent".to_owned()),
                ..SpawnParent::default()
            },
            ..spawn("", None, None, false)
        };
        s.record_spawn(&agent)?;
        let rows = s.spawns("my-host")?;
        assert_eq!(rows, [spawn("$2", Some(100), Some("$1"), false), agent]);
        assert!(s.spawns("other-host")?.is_empty());
        assert!(s.has_spawn("my-host", MuxKind::Tmux, Some(100), NodeKind::Session, "$2")?);
        assert!(!s.has_spawn("my-host", MuxKind::Tmux, Some(101), NodeKind::Session, "$2")?);
        Ok(())
    }

    #[test]
    fn a_recorded_row_replaces_an_inferred_one_never_the_reverse() -> Result<(), StoreError> {
        let s = WorktreeStore::open(&scratch("inferred"))?;
        assert!(s.record_spawn(&spawn("$2", Some(100), Some("$5"), true))?);
        assert!(s.record_spawn(&spawn("$2", Some(100), Some("$1"), false))?);
        assert!(!s.record_spawn(&spawn("$2", Some(100), Some("$7"), true))?);
        let rows = s.spawns("my-host")?;
        assert_eq!(rows, [spawn("$2", Some(100), Some("$1"), false)]);
        Ok(())
    }

    #[test]
    fn a_reused_id_on_a_new_server_is_another_child() -> Result<(), StoreError> {
        let s = WorktreeStore::open(&scratch("pids"))?;
        s.record_spawn(&spawn("$2", Some(100), Some("$1"), false))?;
        assert!(s.record_spawn(&spawn("$2", Some(200), None, true))?);
        assert_eq!(s.spawns("my-host")?.len(), 2);
        Ok(())
    }

    #[test]
    fn rows_survive_reopening() -> Result<(), StoreError> {
        let path = scratch("reopen");
        WorktreeStore::open(&path)?.record_spawn(&spawn("$2", Some(100), Some("$1"), false))?;
        let again = WorktreeStore::open(&path)?;
        assert_eq!(again.spawns("my-host")?.len(), 1);
        Ok(())
    }

    /// A database made while lineage had no parent name (version 3, the table
    /// without the column): its rows stay, and gain one.
    #[test]
    fn a_version_3_database_gains_the_parent_name() -> Result<(), StoreError> {
        let path = scratch("upgrade-3");
        let db = |source| StoreError::Db {
            path: path.clone(),
            source,
        };
        {
            let conn = Connection::open(&path).map_err(db)?;
            for sql in &MIGRATIONS[..3] {
                conn.execute_batch(sql).map_err(db)?;
            }
            conn.pragma_update(None, "user_version", 3).map_err(db)?;
            conn.execute(
                "INSERT INTO lineage (host, mux, server_pid, child_kind, child_id,
                   parent_session, created_at, inferred)
                 VALUES ('my-host', 'tmux', 100, 'session', '$2', '$1', 1, 0)",
                [],
            )
            .map_err(db)?;
        }
        let s = WorktreeStore::open(&path)?;
        let rows = s.spawns("my-host")?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].parent.name, None);
        let mut named = spawn("$3", Some(100), Some("$1"), false);
        named.parent.name = Some("web".to_owned());
        s.record_spawn(&named)?;
        let back = s.spawns("my-host")?;
        let got = back.iter().find(|r| r.child_id == "$3").expect("row");
        assert_eq!(got.parent.name.as_deref(), Some("web"));
        Ok(())
    }

    /// A database made by the tde before lineage: its records stay, and the
    /// lineage table is added.
    #[test]
    fn a_version_2_database_is_upgraded() -> Result<(), StoreError> {
        let path = scratch("upgrade");
        let db = |source| StoreError::Db {
            path: path.clone(),
            source,
        };
        {
            let conn = Connection::open(&path).map_err(db)?;
            for sql in &MIGRATIONS[..2] {
                conn.execute_batch(sql).map_err(db)?;
            }
            conn.pragma_update(None, "user_version", 2).map_err(db)?;
            conn.execute(
                "INSERT INTO links (host, path, work_item, created) VALUES ('my-host', '/path/to/project', 'API-1', 1)",
                [],
            )
            .map_err(db)?;
        }
        let s = WorktreeStore::open(&path)?;
        let v: u32 = s
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(db)?;
        assert_eq!(v, SCHEMA_VERSION);
        assert_eq!(SCHEMA_VERSION, 4);
        assert_eq!(
            s.links("my-host")?,
            [(Path::new("/path/to/project").to_owned(), "API-1".to_owned())]
        );
        s.record_spawn(&spawn("$2", Some(100), Some("$1"), false))?;
        assert_eq!(s.spawns("my-host")?.len(), 1);
        Ok(())
    }
}
