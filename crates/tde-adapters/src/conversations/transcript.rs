//! A whole conversation, for export (story tde-history-actions): every user and
//! assistant message, in order, read from the agent's own store.
//!
//! Nothing here writes to a store. The JSONL files are read as they are; Hermes and
//! opencode databases are opened read-only ([`super::sqlite::open_ro`]). Tool calls,
//! tool results and images have no text and are left out, as in the preview.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::claude::NOISE;
use super::sqlite::{col, columns, error, open_ro};
use super::text::{content_text, iso_seconds, str_field};
use super::{AgentKind, Stores, jsonl};
use crate::AdapterError;

/// One message of a transcript: its text whole, with its line breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// `user` or `assistant`.
    pub role: String,
    /// What was said.
    pub text: String,
    /// When, seconds since the Unix epoch, if the store says.
    pub at: Option<i64>,
}

fn turn(role: &str, text: &str, at: Option<i64>) -> Option<Turn> {
    let text = text.trim();
    (!text.is_empty()).then(|| Turn {
        role: role.to_owned(),
        text: text.to_owned(),
        at,
    })
}

/// The messages of conversation `id` of `agent`, oldest first. `file` is the
/// store file when the caller knows it (a pi session file); it is found by `id`
/// otherwise.
///
/// # Errors
/// [`AdapterError`] when the store or the conversation is not there, or cannot be
/// read.
pub fn read(
    stores: &Stores,
    agent: AgentKind,
    id: &str,
    file: Option<&Path>,
) -> Result<Vec<Turn>, AdapterError> {
    let name = agent.name();
    let missing = |what: &str| AdapterError::Parse {
        adapter: name.to_owned(),
        message: format!("{what} not found: {id}"),
    };
    match agent {
        AgentKind::Claude => {
            let path = file
                .filter(|f| f.is_file())
                .map(Path::to_path_buf)
                .or_else(|| find(&stores.claude, |stem| stem == id))
                .ok_or_else(|| missing("conversation"))?;
            jsonl_turns(&path, claude_line)
        }
        AgentKind::Pi => {
            let path = file
                .filter(|f| f.is_file())
                .map(Path::to_path_buf)
                .or_else(|| {
                    find(&stores.pi, |stem| {
                        stem == id || stem.split_once('_').is_some_and(|(_, i)| i == id)
                    })
                })
                .ok_or_else(|| missing("conversation"))?;
            jsonl_turns(&path, pi_line)
        }
        AgentKind::Hermes => hermes(&stores.hermes_db, id),
        AgentKind::Opencode => opencode(&stores.opencode_db, id),
    }
}

/// The JSONL file under `root` whose stem `is`.
fn find(root: &Path, is: impl Fn(&str) -> bool) -> Option<PathBuf> {
    jsonl::files(root, |_| true)
        .ok()?
        .into_iter()
        .find(|p| p.file_stem().is_some_and(|s| is(&s.to_string_lossy())))
}

fn jsonl_turns(path: &Path, line: fn(&Value) -> Option<Turn>) -> Result<Vec<Turn>, AdapterError> {
    let text = std::fs::read_to_string(path).map_err(|e| AdapterError::Parse {
        adapter: "conversations".to_owned(),
        message: format!("{}: {e}", path.display()),
    })?;
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| line(&v))
        .collect())
}

fn claude_line(v: &Value) -> Option<Turn> {
    if v.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || v.get("isMeta").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let role = v.get("type").and_then(Value::as_str)?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let text = content_text(v.get("message")?.get("content")?);
    if role == "user" && NOISE.iter().any(|n| text.trim_start().starts_with(n)) {
        return None;
    }
    turn(role, &text, str_field(v, "timestamp").and_then(iso_seconds))
}

fn pi_line(v: &Value) -> Option<Turn> {
    if v.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let msg = v.get("message")?;
    let role = msg.get("role").and_then(Value::as_str)?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    turn(
        role,
        &content_text(msg.get("content")?),
        str_field(v, "timestamp").and_then(iso_seconds),
    )
}

fn hermes(db: &Path, id: &str) -> Result<Vec<Turn>, AdapterError> {
    let err = |e: &rusqlite::Error| error("hermes", db, e);
    let conn = open_ro(db).map_err(|e| err(&e))?;
    let cols = columns(&conn, "messages").map_err(|e| err(&e))?;
    if !["session_id", "role", "content"]
        .iter()
        .all(|c| cols.contains(*c))
    {
        return Ok(Vec::new());
    }
    let active = if cols.contains("active") {
        " AND active = 1"
    } else {
        ""
    };
    let order = if cols.contains("timestamp") {
        "timestamp ASC, rowid ASC"
    } else {
        "rowid ASC"
    };
    let sql = format!(
        "SELECT role, content, {} FROM messages WHERE session_id = ?1{active}
         AND COALESCE(content, '') != '' AND role IN ('user', 'assistant') ORDER BY {order}",
        col(&cols, "timestamp")
    );
    let rows: Vec<(String, String, Option<f64>)> = conn
        .prepare(&sql)
        .and_then(|mut s| {
            s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .map_err(|e| err(&e))?;
    Ok(rows
        .iter()
        .filter_map(|(role, text, at)| turn(role, text, at.map(|f| f as i64)))
        .collect())
}

fn opencode(db: &Path, id: &str) -> Result<Vec<Turn>, AdapterError> {
    let err = |e: &rusqlite::Error| error("opencode", db, e);
    let conn = open_ro(db).map_err(|e| err(&e))?;
    let part = columns(&conn, "part").map_err(|e| err(&e))?;
    let order = if part.contains("time_created") {
        "p.time_created ASC, p.id ASC"
    } else {
        "p.rowid ASC"
    };
    let sql = format!(
        "SELECT json_extract(m.data, '$.role'), json_extract(p.data, '$.text')
         FROM part p JOIN message m ON m.id = p.message_id
         WHERE p.session_id = ?1 AND json_extract(p.data, '$.type') = 'text'
           AND COALESCE(json_extract(p.data, '$.synthetic'), 0) = 0
           AND COALESCE(json_extract(p.data, '$.text'), '') != ''
         ORDER BY {order}"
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
        .map_err(|e| err(&e))?;
    Ok(rows
        .iter()
        .filter(|(role, _)| matches!(role.as_str(), "user" | "assistant"))
        .filter_map(|(role, text)| turn(role, text, None))
        .collect())
}

/// What the markdown header says about the conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    /// The name shown.
    pub name: String,
    /// The agent program.
    pub agent: String,
    /// The agent's id for it.
    pub id: String,
    /// The project.
    pub project: Option<String>,
    /// The model that last answered.
    pub model: Option<String>,
    /// The directory it ran in.
    pub directory: Option<String>,
    /// The tags the user gave it.
    pub tags: Vec<String>,
    /// When it started, as text.
    pub started: Option<String>,
}

/// The conversation as markdown: a title, a short header, then each message under
/// its role. A message's own headings are pushed down so they cannot end the turn.
pub fn markdown(h: &Header, turns: &[Turn]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", one_line(&h.name));
    let mut line = |k: &str, v: &str| {
        let _ = writeln!(out, "- {k}: {v}");
    };
    line("agent", &h.agent);
    line("id", &format!("`{}`", h.id));
    if let Some(p) = &h.project {
        line("project", p);
    }
    if let Some(m) = &h.model {
        line("model", m);
    }
    if let Some(d) = &h.directory {
        line("directory", &format!("`{d}`"));
    }
    if let Some(s) = &h.started {
        line("started", s);
    }
    if !h.tags.is_empty() {
        line("tags", &h.tags.join(", "));
    }
    let _ = writeln!(out, "- messages: {}", turns.len());
    for t in turns {
        let _ = writeln!(out, "\n## {}\n", t.role);
        // The open code fence, as (character, length): a `#` line inside one is
        // code, not a heading, and stays as it is. A fence left open ends with
        // its message.
        let mut fence: Option<(char, usize)> = None;
        for l in t.text.lines() {
            let marker = fence_of(l);
            match (fence, marker) {
                (None, Some(f)) => fence = Some(f),
                (Some((c, n)), Some((c2, n2))) if c == c2 && n2 >= n && closes(l) => fence = None,
                _ => {}
            }
            // `#` at the start of a line outside a fence would open a heading of
            // its own.
            if fence.is_none() && marker.is_none() && l.starts_with('#') {
                let _ = writeln!(out, "\\{l}");
            } else {
                let _ = writeln!(out, "{l}");
            }
        }
        // A fence the message left open is closed here, so the rest of the export
        // is not code.
        if let Some((c, n)) = fence {
            let _ = writeln!(out, "{}", c.to_string().repeat(n));
        }
    }
    out
}

/// The fence a line starts: up to three spaces, then three or more backticks or
/// tildes, as `(character, length)`.
fn fence_of(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.chars().take_while(|x| *x == c).count();
    // A backtick fence's info string may not hold a backtick (CommonMark):
    // ```` ```foo` ```` is inline code, not a fence.
    let info = &t[n..];
    (n >= 3 && !(c == '`' && info.contains('`'))).then_some((c, n))
}

/// Whether a fence line can close a fence: only the fence, then spaces.
fn closes(line: &str) -> bool {
    let t = line.trim();
    t.chars().all(|c| c == '`') || t.chars().all(|c| c == '~')
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;
