//! Claude Code: `~/.claude/projects/<cwd-slug>/<uuid>.jsonl`, one file for each
//! session, named by the id `claude --resume` takes.
//!
//! Each line is a JSON object with a `type`. tde reads:
//!
//! - `user` and `assistant` lines: `message.content` (a string, or blocks of which
//!   only `text` ones count), `message.model`, `cwd`, `gitBranch` and `timestamp`.
//!   Sidechain lines (subagents), meta lines and command echoes are skipped.
//! - `summary` (`summary`) and `custom-title` (`customTitle`): the title. A custom
//!   title wins over a summary.
//!
//! Subagent transcripts (`agent-*.jsonl`) are not conversations of their own.
//!
//! `/rename` appends a `custom-title` line (and an `agent-name` line with the same
//! name) to the session's file; the last one is the session's name
//! ([`Claude::session_name`]). Claude Code also writes `ai-title` (`aiTitle`) lines
//! on its own, before and after a rename: the title it generated, which a session
//! with no name of the user's is called by.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::cache::Cache;
use super::text::{content_text, iso_seconds, str_field};
use super::{AgentKind, Conversation, ConversationSource, SessionName, jsonl};
use crate::AdapterError;

/// User text that is tde-invisible plumbing rather than something typed.
pub(crate) const NOISE: [&str; 6] = [
    "<command-",
    "<local-command",
    "<system-reminder",
    "<bash-",
    "<task-notification",
    "Caveat: ",
];

/// Claude Code's conversations.
#[derive(Debug, Clone)]
pub struct Claude {
    root: PathBuf,
}

impl Claude {
    /// The store at `root`, normally `~/.claude/projects`.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }
}

impl Claude {
    /// Session `id`'s name: the last `custom-title` in its file (set by the user,
    /// and it wins even over an `ai-title` written after it), else the last
    /// `ai-title` (generated). `None` when it has neither, or its file is not in the
    /// store.
    ///
    /// The file's tail is looked at first: a `custom-title` there is the answer.
    /// Otherwise the file is read through `cache`, from where the last read stopped.
    pub fn session_name(&self, id: &str, cache: &Cache) -> Option<SessionName> {
        let path = jsonl::find_named(&self.root, id)?;
        // A subagent's line is not the session's, as in `fold`.
        if let Some(n) = jsonl::last_in_tail(&path, "custom-title", |v| {
            if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            str_field(v, "customTitle").map(str::to_owned)
        }) {
            return SessionName::new(&n, true);
        }
        let c = jsonl::read(&path, cache, &init, fold).ok()?;
        match (c.title.filter(|_| c.title_fixed), c.generated_title) {
            (Some(t), _) => SessionName::new(&t, true),
            (None, Some(g)) => SessionName::new(&g, false),
            (None, None) => None,
        }
    }
}

impl ConversationSource for Claude {
    fn agent(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn list(&self, cache: &Cache) -> Result<Vec<Conversation>, AdapterError> {
        jsonl::list(
            AgentKind::Claude,
            &self.root,
            cache,
            |name| !name.starts_with("agent-"),
            &init,
            fold,
        )
    }
}

fn init(path: &Path) -> Conversation {
    let id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut c = Conversation::new(AgentKind::Claude, id);
    c.file = Some(path.to_string_lossy().into_owned());
    c
}

fn fold(c: &mut Conversation, v: &Value) {
    if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return;
    }
    match v.get("type").and_then(Value::as_str) {
        Some("custom-title") => {
            if let Some(t) = str_field(v, "customTitle") {
                c.title = Some(t.to_owned());
                c.title_fixed = true;
            }
        }
        Some("ai-title") => {
            if let Some(t) = str_field(v, "aiTitle") {
                c.generated_title = Some(t.to_owned());
            }
        }
        Some("summary") => {
            if !c.title_fixed
                && let Some(s) = str_field(v, "summary")
            {
                c.title = Some(s.to_owned());
            }
        }
        Some(role @ ("user" | "assistant")) => message(c, role, v),
        _ => {}
    }
}

fn message(c: &mut Conversation, role: &str, v: &Value) {
    if let Some(cwd) = str_field(v, "cwd") {
        c.cwd = Some(cwd.to_owned());
    }
    if let Some(b) = str_field(v, "gitBranch") {
        c.git_branch = Some(b.to_owned());
    }
    let at = str_field(v, "timestamp").and_then(iso_seconds);
    if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(msg) = v.get("message") else {
        return;
    };
    if role == "assistant"
        && let Some(m) = str_field(msg, "model").filter(|m| !m.starts_with('<'))
    {
        c.model = Some(m.to_owned());
    }
    let text = msg.get("content").map(content_text).unwrap_or_default();
    let trimmed = text.trim_start();
    if role == "user" && NOISE.iter().any(|n| trimmed.starts_with(n)) {
        return;
    }
    c.push(role, &text, at);
}
