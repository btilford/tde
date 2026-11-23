//! opencode: its database, `opencode.db`, opened read-only, with
//! `opencode session list --format json` as the fallback.
//!
//! Decision 13 prefers an agent's CLI, but opencode's lists only the sessions of
//! the project of the directory it runs in (checked against opencode 1.19), so a
//! portal opened in one project would show nothing from the others, and a cache
//! keyed on the store would hand one project's list to another. The database holds
//! every project: tde reads its `session` table (top-level, unarchived sessions)
//! and asks the CLI only when the database has no `session` table it can read.
//!
//! The CLI prints a JSON array of `{id, title, updated, created, projectId,
//! directory}` (times in milliseconds), top-level sessions only, newest first, and
//! nothing at all when there are none.
//!
//! The model, the preview and the first prompt come from the `message` and `part`
//! tables. Text lives in `part.data` as `{"type":"text","text":…}`, the role in
//! `message.data` as `{"role":…}`.
//!
//! The change check (decision 29) is the `stat` of `opencode.db` and its
//! write-ahead log: while they are unchanged the cached list answers. A machine
//! with no database has no opencode conversations, and opencode is never started
//! there.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::cache::Cache;
use super::sqlite::{self, col, columns, open_ro};
use super::{AgentKind, Conversation, ConversationSource, Message, PREVIEW};
use crate::{AdapterError, Runner};

/// The cache source name for per-session details.
const SOURCE: &str = "opencode";

/// opencode's conversations.
#[derive(Debug, Clone)]
pub struct Opencode<R> {
    runner: R,
    db: PathBuf,
}

impl<R: Runner> Opencode<R> {
    /// Ask `opencode` through `runner`; read `db` (normally
    /// `~/.local/share/opencode/opencode.db`) as the fallback and for previews.
    pub fn new(runner: R, db: &Path) -> Self {
        Self {
            runner,
            db: db.to_owned(),
        }
    }

    /// What the CLI lists: `Ok(None)` when opencode is not installed, `Err` when it
    /// ran and failed or printed something else.
    fn ask_cli(&self) -> Result<Option<Vec<Conversation>>, AdapterError> {
        let args = ["session", "list", "--format", "json"];
        match self.runner.stdout("opencode", &args) {
            Ok(out) => parse_list(&out).map(Some),
            Err(AdapterError::Spawn { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

/// The JSON `opencode session list --format json` prints. Empty output is no
/// sessions.
pub fn parse_list(out: &str) -> Result<Vec<Conversation>, AdapterError> {
    #[derive(Deserialize)]
    struct Listed {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        created: Option<i64>,
        #[serde(default)]
        updated: Option<i64>,
        #[serde(default)]
        directory: Option<String>,
    }
    if out.trim().is_empty() {
        return Ok(Vec::new());
    }
    let listed: Vec<Listed> = serde_json::from_str(out).map_err(|e| AdapterError::Parse {
        adapter: SOURCE.to_owned(),
        message: format!("session list: {e}"),
    })?;
    Ok(listed
        .into_iter()
        .map(|l| {
            let mut c = Conversation::new(AgentKind::Opencode, l.id);
            c.title = l.title.filter(|t| !t.is_empty());
            c.cwd = l.directory.filter(|d| !d.is_empty());
            c.started_at = l.created.map(|ms| ms / 1000);
            c.last_active = l.updated.or(l.created).map(|ms| ms / 1000);
            c
        })
        .collect())
}

/// The top-level, unarchived sessions in the database, newest first.
/// `None` when the database has no `session` table with an `id`.
fn from_db(conn: &Connection) -> rusqlite::Result<Option<Vec<Conversation>>> {
    let cols = columns(conn, "session")?;
    if !cols.contains("id") {
        return Ok(None);
    }
    let mut filter = String::from("1 = 1");
    if cols.contains("parent_id") {
        filter.push_str(" AND parent_id IS NULL");
    }
    if cols.contains("time_archived") {
        filter.push_str(" AND time_archived IS NULL");
    }
    let sql = format!(
        "SELECT id, {title}, {dir}, {created}, {updated} FROM session WHERE {filter}
         ORDER BY {updated} DESC LIMIT 500",
        title = col(&cols, "title"),
        dir = col(&cols, "directory"),
        created = col(&cols, "time_created"),
        updated = col(&cols, "time_updated"),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let mut c = Conversation::new(AgentKind::Opencode, r.get::<_, String>(0)?);
        c.title = r.get::<_, Option<String>>(1)?.filter(|t| !t.is_empty());
        c.cwd = r.get::<_, Option<String>>(2)?.filter(|d| !d.is_empty());
        let created = r.get::<_, Option<i64>>(3)?;
        c.started_at = created.map(|ms| ms / 1000);
        c.last_active = r.get::<_, Option<i64>>(4)?.or(created).map(|ms| ms / 1000);
        Ok(c)
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map(Some)
}

/// What the database adds to a listed session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Details {
    model: Option<String>,
    messages: u32,
    preview: Vec<Message>,
    first_prompt: Option<String>,
}

/// The model, message count and preview of session `id`. Each part is optional:
/// a table or column this version lacks leaves that part empty.
fn details(conn: &Connection, id: &str) -> Details {
    let mut d = Details::default();
    let message = columns(conn, "message").unwrap_or_default();
    let part = columns(conn, "part").unwrap_or_default();
    let has = |cols: &HashSet<String>, names: &[&str]| names.iter().all(|n| cols.contains(*n));
    if has(&message, &["session_id", "data"]) {
        d.messages = conn
            .query_row(
                "SELECT count(*) FROM message WHERE session_id = ?1",
                [id],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let order = col(&message, "time_created");
        d.model = conn
            .query_row(
                &format!(
                    "SELECT json_extract(data, '$.modelID') FROM message
                     WHERE session_id = ?1 AND json_extract(data, '$.role') = 'assistant'
                       AND json_extract(data, '$.modelID') IS NOT NULL
                     ORDER BY {order} DESC LIMIT 1"
                ),
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten();
    }
    if has(&message, &["id", "data"]) && has(&part, &["message_id", "session_id", "data"]) {
        let order = if part.contains("time_created") {
            "p.time_created DESC, p.id DESC"
        } else {
            "p.rowid DESC"
        };
        let sql = format!(
            "SELECT json_extract(m.data, '$.role'), json_extract(p.data, '$.text')
             FROM part p JOIN message m ON m.id = p.message_id
             WHERE p.session_id = ?1 AND json_extract(p.data, '$.type') = 'text'
               AND COALESCE(json_extract(p.data, '$.synthetic'), 0) = 0
               AND COALESCE(json_extract(p.data, '$.text'), '') != ''
             ORDER BY {order} LIMIT {PREVIEW}"
        );
        let rows: Vec<(String, String)> = conn
            .prepare(&sql)
            .and_then(|mut s| {
                s.query_map([id], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?
                .collect()
            })
            .unwrap_or_default();
        let mut c = Conversation::new(AgentKind::Opencode, id);
        for (role, text) in rows.iter().rev() {
            c.push(role, text, None);
        }
        d.preview = c.preview;
        d.first_prompt = conn
            .query_row(
                &format!(
                    "SELECT json_extract(p.data, '$.text')
                     FROM part p JOIN message m ON m.id = p.message_id
                     WHERE p.session_id = ?1 AND json_extract(m.data, '$.role') = 'user'
                       AND json_extract(p.data, '$.type') = 'text'
                       AND COALESCE(json_extract(p.data, '$.synthetic'), 0) = 0
                       AND COALESCE(json_extract(p.data, '$.text'), '') != ''
                     ORDER BY {} LIMIT 1",
                    order.replace("DESC", "ASC")
                ),
                [id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .map(|t| super::text::one_line(&t, super::text::PREVIEW_CHARS));
    }
    d
}

impl<R: Runner + Send + Sync> ConversationSource for Opencode<R> {
    fn agent(&self) -> AgentKind {
        AgentKind::Opencode
    }

    fn list(&self, cache: &Cache) -> Result<Vec<Conversation>, AdapterError> {
        if !self.db.is_file() {
            return Ok(Vec::new());
        }
        let signature = signature(&self.db);
        if let Some((s, list)) = cache.entry::<Vec<Conversation>>(SOURCE, LIST)
            && s == signature
        {
            return Ok(list);
        }
        let conn = open_ro(&self.db).map_err(|e| sqlite::error(SOURCE, &self.db, &e))?;
        // Every project from the database; the CLI only when the database has no
        // session table this version can read.
        let (mut found, every_project) = match from_db(&conn) {
            Ok(Some(found)) => (found, true),
            Ok(None) | Err(_) => (self.ask_cli()?.unwrap_or_default(), false),
        };
        let mut keep = HashSet::from([LIST.to_owned()]);
        for c in &mut found {
            keep.insert(c.id.clone());
            let stamp = c.last_active.unwrap_or_default().to_string();
            let d = match cache.entry::<Details>(SOURCE, &c.id) {
                Some((s, d)) if s == stamp => d,
                _ => {
                    let d = details(&conn, &c.id);
                    cache.put_entry(SOURCE, &c.id, &stamp, &d);
                    d
                }
            };
            c.model = d.model;
            c.messages = d.messages;
            c.first_prompt = d.first_prompt;
            c.preview = d.preview;
        }
        cache.forget_entries(SOURCE, &keep);
        // The CLI's list is one project's, the one of the directory tde runs in: it
        // must not answer for another directory, so only the database's is kept.
        if every_project {
            cache.put_entry(SOURCE, LIST, &signature, &found);
        }
        Ok(found)
    }
}

/// The cache key of the whole list.
const LIST: &str = "list";

/// The size and mtime of the database and its write-ahead log: any write opencode
/// makes moves one of them.
fn signature(db: &Path) -> String {
    let stat = |p: &Path| {
        std::fs::metadata(p).ok().map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("{}@{mtime}", m.len())
        })
    };
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    format!("{:?}|{:?}", stat(db), stat(Path::new(&wal)))
}
