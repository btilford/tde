//! Hermes: `~/.hermes/state.db`, opened read-only, as the primary source.
//!
//! `hermes sessions list` has no machine-readable output and its columns change
//! with the data, so tde reads the store (decision 13). The schema grows often, so
//! every query names its columns and a missing column reads as absent.
//!
//! - List: `sessions` where `archived = 0 AND hidden = 0`, `source` one of `cli`,
//!   `tui`, `telegram` and `oneshot` (so `cron` and `subagent` are hidden unless
//!   asked for), and not `end_reason = 'compression'`: only the tip of a
//!   compression chain shows. Newest by `COALESCE(last_activity_at, started_at)`.
//! - Preview: the newest five `messages` of the session that are `active`, from
//!   the user or the assistant, and not empty. A session with no title (most
//!   Telegram ones) is named by its first user message.
//! - Change check (decision 29): `max(COALESCE(last_activity_at, started_at))`,
//!   `count(*)` and the sum of `transcript_revision` over `sessions`. When they
//!   match the cache, the cached list is the answer; a session's preview is read
//!   again only when its activity, revision or message count moved.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::Cache;
use super::sqlite::{self, col, columns, open_ro};
use super::{AgentKind, Conversation, ConversationSource, Message, PREVIEW};
use crate::AdapterError;

/// The cache source name.
const SOURCE: &str = "hermes";

/// The channels shown by default.
const SOURCES: &str = "'cli','tui','telegram','oneshot'";

/// Hermes's conversations.
#[derive(Debug, Clone)]
pub struct Hermes {
    db: PathBuf,
    all: bool,
}

impl Hermes {
    /// The store `db`, normally `~/.hermes/state.db`.
    pub fn new(db: &Path) -> Self {
        Self {
            db: db.to_owned(),
            all: false,
        }
    }

    /// Also list `cron` and `subagent` sessions, hidden by default.
    #[must_use]
    pub const fn all_sources(mut self, all: bool) -> Self {
        self.all = all;
        self
    }

    fn err(&self, e: &rusqlite::Error) -> AdapterError {
        sqlite::error(SOURCE, &self.db, e)
    }

    fn read(&self, conn: &Connection, cache: &Cache) -> rusqlite::Result<Vec<Conversation>> {
        let cols = columns(conn, "sessions")?;
        if !cols.contains("id") {
            return Err(rusqlite::Error::InvalidColumnName("sessions.id".to_owned()));
        }
        let active = match (
            cols.contains("last_activity_at"),
            cols.contains("started_at"),
        ) {
            (true, true) => "COALESCE(last_activity_at, started_at)",
            (true, false) => "last_activity_at",
            (false, true) => "started_at",
            (false, false) => "NULL",
        };
        let revision = if cols.contains("transcript_revision") {
            "COALESCE(sum(transcript_revision), 0)"
        } else {
            "0"
        };
        let signature: String = conn.query_row(
            &format!("SELECT max({active}), count(*), {revision} FROM sessions"),
            [],
            |r| {
                Ok(format!(
                    "{:?}|{}|{}",
                    r.get::<_, Option<f64>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?
                ))
            },
        )?;
        let list_key = if self.all { "list:all" } else { "list" };
        if let Some((s, list)) = cache.entry::<Vec<Conversation>>(SOURCE, list_key)
            && s == signature
        {
            return Ok(list);
        }

        let mut filter = String::from("1 = 1");
        for flag in ["archived", "hidden"] {
            if cols.contains(flag) {
                filter.push_str(&format!(" AND COALESCE({flag}, 0) = 0"));
            }
        }
        if !self.all && cols.contains("source") {
            filter.push_str(&format!(" AND source IN ({SOURCES})"));
        }
        if cols.contains("end_reason") {
            filter.push_str(" AND COALESCE(end_reason, '') != 'compression'");
        }
        let sql = format!(
            "SELECT id, {source}, {title}, {cwd}, {root}, {branch}, {model}, {count},
                    {started}, {active}, {origin}, {profile}, {rev}
             FROM sessions WHERE {filter} ORDER BY {active} DESC LIMIT 500",
            source = col(&cols, "source"),
            title = col(&cols, "title"),
            cwd = col(&cols, "cwd"),
            root = col(&cols, "git_repo_root"),
            branch = col(&cols, "git_branch"),
            model = col(&cols, "model"),
            count = col(&cols, "message_count"),
            started = col(&cols, "started_at"),
            origin = col(&cols, "origin_json"),
            profile = col(&cols, "profile_name"),
            rev = col(&cols, "transcript_revision"),
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                let text = |i: usize| -> rusqlite::Result<Option<String>> {
                    Ok(r.get::<_, Option<String>>(i)?
                        .filter(|s| !s.trim().is_empty()))
                };
                let secs = |i: usize| -> rusqlite::Result<Option<i64>> {
                    Ok(r.get::<_, Option<f64>>(i)?.map(|f| f as i64))
                };
                let mut c = Conversation::new(AgentKind::Hermes, r.get::<_, String>(0)?);
                let source = text(1)?;
                c.title = text(2)?;
                c.cwd = text(3)?;
                c.git_root = text(4)?;
                c.git_branch = text(5)?;
                c.model = text(6)?;
                c.messages = r
                    .get::<_, Option<i64>>(7)?
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                c.started_at = secs(8)?;
                c.last_active = secs(9)?.or(c.started_at);
                c.channel = channel(
                    source.as_deref(),
                    text(10)?.as_deref(),
                    text(11)?.as_deref(),
                );
                let rev = r.get::<_, Option<i64>>(12)?.unwrap_or(0);
                Ok((c, rev))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let msg_cols = columns(conn, "messages")?;
        let mut keep: HashSet<String> = ["list", "list:all"].map(str::to_owned).into();
        let mut out = Vec::with_capacity(rows.len());
        for (mut c, rev) in rows {
            let key = format!("session:{}", c.id);
            let stamp = format!("{:?}|{rev}|{}", c.last_active, c.messages);
            let p = match cache.entry::<Preview>(SOURCE, &key) {
                Some((s, p)) if s == stamp => p,
                _ => {
                    let p = preview(conn, &msg_cols, &c.id, c.title.is_none());
                    cache.put_entry(SOURCE, &key, &stamp, &p);
                    p
                }
            };
            keep.insert(key);
            c.first_prompt = p.first_prompt;
            if c.messages == 0 {
                c.messages = u32::try_from(p.messages.len()).unwrap_or(u32::MAX);
            }
            c.preview = p.messages;
            out.push(c);
        }
        cache.put_entry(SOURCE, list_key, &signature, &out);
        cache.forget_entries(SOURCE, &keep);
        Ok(out)
    }
}

/// The channel shown for a session: its `source`, the Telegram chat name from
/// `origin_json`, and the profile when it is not `default`.
fn channel(source: Option<&str>, origin: Option<&str>, profile: Option<&str>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = source {
        parts.push(s.to_owned());
    }
    if let Some(chat) = origin.and_then(chat_name) {
        parts.push(chat);
    }
    if let Some(p) = profile.filter(|p| *p != "default") {
        parts.push(format!("profile {p}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The chat name in a session's `origin_json`, wherever this version puts it.
fn chat_name(origin: &str) -> Option<String> {
    let v: Value = serde_json::from_str(origin).ok()?;
    let s = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    s(&v, "chat_name")
        .or_else(|| s(&v, "chat_title"))
        .or_else(|| {
            v.get("chat")
                .and_then(|c| s(c, "name").or_else(|| s(c, "title")))
        })
}

/// A session's preview and, when it has no title, its first user message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Preview {
    messages: Vec<Message>,
    first_prompt: Option<String>,
}

fn preview(conn: &Connection, cols: &HashSet<String>, id: &str, want_first: bool) -> Preview {
    let mut p = Preview::default();
    if !["session_id", "role", "content"]
        .iter()
        .all(|c| cols.contains(*c))
    {
        return p;
    }
    let active = if cols.contains("active") {
        " AND active = 1"
    } else {
        ""
    };
    let ts = col(cols, "timestamp");
    let order = if cols.contains("timestamp") {
        "timestamp DESC, rowid DESC"
    } else {
        "rowid DESC"
    };
    let base =
        format!("FROM messages WHERE session_id = ?1{active} AND COALESCE(content, '') != ''");
    let rows: Vec<(String, String, Option<f64>)> = conn
        .prepare(&format!(
            "SELECT role, content, {ts} {base} AND role IN ('user', 'assistant')
             ORDER BY {order} LIMIT {PREVIEW}"
        ))
        .and_then(|mut s| {
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .unwrap_or_default();
    let mut c = Conversation::new(AgentKind::Hermes, id);
    for (role, text, at) in rows.iter().rev() {
        c.push(role, text, at.map(|f| f as i64));
    }
    p.messages = c.preview;
    if want_first {
        let order = order.replace("DESC", "ASC");
        p.first_prompt = conn
            .query_row(
                &format!("SELECT content {base} AND role = 'user' ORDER BY {order} LIMIT 1"),
                [id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .map(|t| super::text::one_line(&t, super::text::PREVIEW_CHARS));
    }
    p
}

impl ConversationSource for Hermes {
    fn agent(&self) -> AgentKind {
        AgentKind::Hermes
    }

    fn list(&self, cache: &Cache) -> Result<Vec<Conversation>, AdapterError> {
        if !self.db.is_file() {
            return Ok(Vec::new());
        }
        let conn = open_ro(&self.db).map_err(|e| self.err(&e))?;
        self.read(&conn, cache).map_err(|e| self.err(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_name_the_chat_and_a_non_default_profile() {
        assert_eq!(
            channel(Some("cli"), None, Some("default")).as_deref(),
            Some("cli")
        );
        assert_eq!(
            channel(
                Some("telegram"),
                Some(r#"{"platform":"telegram","chat_name":"Notes"}"#),
                Some("work")
            )
            .as_deref(),
            Some("telegram · Notes · profile work")
        );
        assert_eq!(
            channel(
                Some("telegram"),
                Some(r#"{"chat":{"title":"Group"}}"#),
                None
            )
            .as_deref(),
            Some("telegram · Group")
        );
        assert_eq!(channel(None, Some("not json"), None), None);
    }
}
