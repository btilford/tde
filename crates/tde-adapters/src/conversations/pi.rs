//! pi: `~/.pi/agent/sessions/--<cwd-slug>--/<timestamp>_<uuid>.jsonl` (pi's
//! `docs/session-format.md`, version 3).
//!
//! The first line is the header, `{"type":"session","id":…,"cwd":…}`. tde reads:
//!
//! - `message` entries whose `message.role` is `user` or `assistant`: the text
//!   blocks of `message.content` and, for the assistant, `message.model`. Tool
//!   results, system and custom messages are skipped.
//! - `model_change` (`modelId`): the selected model.
//! - `session_info` (`name`): the display name, set with `/name`.
//!
//! Entries form a tree (branches live in one file); the preview is simply the
//! newest entries written.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::cache::Cache;
use super::text::{content_text, iso_seconds, str_field};
use super::{AgentKind, Conversation, ConversationSource, SessionName, jsonl};
use crate::AdapterError;

/// pi's conversations.
#[derive(Debug, Clone)]
pub struct Pi {
    root: PathBuf,
}

impl Pi {
    /// The store at `root`, normally `~/.pi/agent/sessions`.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }
}

impl Pi {
    /// The name the user gave session `id` with `/name`: the last `session_info`
    /// in its file, `<timestamp>_<id>.jsonl`. `None` when it has none, or its file
    /// is not in the store.
    pub fn session_name(&self, id: &str, cache: &Cache) -> Option<SessionName> {
        let path = jsonl::find_once(&self.root, id, |stem| {
            stem == id || stem.split_once('_').is_some_and(|(_, i)| i == id)
        })?;
        let c = jsonl::read(&path, cache, &init, fold).ok()?;
        SessionName::new(&c.title.filter(|_| c.title_fixed)?, true)
    }
}

impl ConversationSource for Pi {
    fn agent(&self) -> AgentKind {
        AgentKind::Pi
    }

    fn list(&self, cache: &Cache) -> Result<Vec<Conversation>, AdapterError> {
        jsonl::list(AgentKind::Pi, &self.root, cache, |_| true, &init, fold)
    }
}

/// The id from the file name, `<timestamp>_<id>.jsonl`, until the header says.
fn init(path: &Path) -> Conversation {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = stem.split_once('_').map_or(stem.as_str(), |(_, id)| id);
    let mut c = Conversation::new(AgentKind::Pi, id);
    c.file = Some(path.to_string_lossy().into_owned());
    c
}

fn fold(c: &mut Conversation, v: &Value) {
    let at = str_field(v, "timestamp").and_then(iso_seconds);
    match v.get("type").and_then(Value::as_str) {
        Some("session") => {
            if let Some(id) = str_field(v, "id") {
                c.id = id.to_owned();
            }
            if let Some(cwd) = str_field(v, "cwd") {
                c.cwd = Some(cwd.to_owned());
            }
            if let Some(at) = at {
                c.touch(at);
            }
        }
        Some("message") => {
            let Some(msg) = v.get("message") else {
                return;
            };
            let role = msg.get("role").and_then(Value::as_str).unwrap_or_default();
            if !matches!(role, "user" | "assistant") {
                return;
            }
            if role == "assistant"
                && let Some(m) = str_field(msg, "model")
            {
                c.model = Some(m.to_owned());
            }
            let text = msg.get("content").map(content_text).unwrap_or_default();
            c.push(role, &text, at);
        }
        Some("model_change") => {
            if let Some(m) = str_field(v, "modelId") {
                c.model = Some(m.to_owned());
            }
        }
        Some("session_info") => {
            if let Some(n) = str_field(v, "name") {
                c.title = Some(n.to_owned());
                c.title_fixed = true;
            }
        }
        _ => {}
    }
}
