//! The push tools: `post_status`, `attach_link`, `attach_check` and `note`.
//!
//! Off unless the config says so (`mcp.allow_push` and the kind in `mcp.push_kinds`).
//! The agent never chooses where a push comes from: every record is pushed under the
//! source label `mcp:<agent>/<pane>` ([`source_label`]), so the user can see it and
//! forget it. A pushed value is data: nothing here opens or runs it, and the daemon's
//! own validation applies to it as to any push.

use serde_json::{Map, Value, json};
use tde_core::McpPushKind;
use tde_daemon::validate::{MAX_SOURCE_BYTES, is_pane_id};
use tde_proto::ipc::{AgentPhase, CheckStatus, Record, Target};

/// Where the pushes go. An `Err` is the reason it failed, shown to the model.
pub trait Pushes {
    /// Push `record` from `source`. The source is a valid source name; the record is
    /// not yet checked by the daemon's rules (the implementation checks it).
    fn push(&self, source: &str, record: Record) -> Result<(), String>;
}

/// The tool that pushes `kind`.
pub const fn tool_name(kind: McpPushKind) -> &'static str {
    match kind {
        McpPushKind::Status => "post_status",
        McpPushKind::Link => "attach_link",
        McpPushKind::Check => "attach_check",
        McpPushKind::Note => "note",
    }
}

/// The kind a push tool pushes, `None` for any other name.
pub fn kind_of(tool: &str) -> Option<McpPushKind> {
    McpPushKind::ALL.into_iter().find(|k| tool_name(*k) == tool)
}

/// The most of the label the pane may take: the pane is what tells two agents of the
/// same program apart, so it is kept before the agent's name.
const MAX_PANE_BYTES: usize = 40;

/// What stands for an agent that did not name itself.
const UNKNOWN_AGENT: &str = "unknown";

/// What stands for an agent outside any multiplexer.
const NO_PANE: &str = "none";

/// The source of every push: `mcp:<agent>/<pane>`.
///
/// Each part is cut to the characters a source name allows (any other becomes `_`).
/// The whole is at most [`MAX_SOURCE_BYTES`]: the pane keeps up to 40 bytes, the agent
/// what remains. A part that has to be cut ends with a short hash of its whole value,
/// so two long panes (or agents) that share a prefix do not share a label; a part that
/// fits is never changed. The same inputs always give the same label.
pub fn source_label(agent: Option<&str>, pane: Option<&str>) -> String {
    let pane = clean(pane, NO_PANE, MAX_PANE_BYTES);
    // "mcp:" and "/" take 5 bytes.
    let agent_room = MAX_SOURCE_BYTES - 5 - pane.len();
    let agent = clean(agent, UNKNOWN_AGENT, agent_room);
    format!("mcp:{agent}/{pane}")
}

/// Bytes a cut part gives to its hash suffix: `-` and [`HASH_HEX`] hex digits.
const HASH_BYTES: usize = 7;

/// Hex digits of the hash a cut part ends with.
const HASH_HEX: usize = 6;

/// A short hash of `raw` that is the same on every run and machine: FNV-1a, 64 bits,
/// kept to [`HASH_HEX`] hex digits. It tells cut parts apart; it is not a secret.
fn short_hash(raw: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in raw.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:0width$x}", h & 0x00ff_ffff, width = HASH_HEX)
}

/// `raw` with every byte a source name does not allow replaced by `_`, kept to `max`
/// bytes; `fallback` when it is absent or empty. A part that does not fit is cut and
/// ends with `-` and a short hash of the whole of `raw`, so two values that share a
/// prefix keep different labels. A part that fits is unchanged.
fn clean(raw: Option<&str>, fallback: &str, max: usize) -> String {
    let raw = raw.unwrap_or("");
    let map = |c: char| {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '@' | '%') {
            c
        } else {
            '_'
        }
    };
    if raw.chars().count() <= max {
        let s: String = raw.chars().map(map).collect();
        return if s.is_empty() { fallback.to_owned() } else { s };
    }
    let keep = max.saturating_sub(HASH_BYTES);
    let head: String = raw.chars().map(map).take(keep).collect();
    format!("{head}-{}", short_hash(raw))
}

/// The push tools of `kinds`, as `tools/list` gives them. None is annotated
/// `readOnlyHint`: each changes what tde holds.
pub fn tools(kinds: &[McpPushKind]) -> Vec<Value> {
    let target = json!({
        "type": "object",
        "description": "What it is attached to: {\"type\":\"ticket\",\"id\":\"ABC-1\"}, \
                        {\"type\":\"branch\",\"name\":\"main\"} or \
                        {\"type\":\"pane\",\"id\":\"tmux:%3\"}.",
        "properties": {
            "type": {"type": "string", "enum": ["ticket", "branch", "pane"]},
            "id": {"type": "string"},
            "name": {"type": "string"},
        },
        "required": ["type"],
        "additionalProperties": false,
    });
    let note = "Shown to the user as pushed by this agent; the user can forget it.";
    let annotations = json!({"readOnlyHint": false, "destructiveHint": false});
    kinds
        .iter()
        .map(|kind| match kind {
            McpPushKind::Status => json!({
                "name": "post_status",
                "title": "Report this agent's status",
                "description": format!("Report where this agent is: working, blocked on the \
                    user, idle, done, failed or ended. {note}"),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "phase": {
                            "type": "string",
                            "enum": ["working", "blocked", "idle", "done", "error", "ended"],
                        },
                        "message": {
                            "type": "string",
                            "description": "The question when blocked, the failure when in error.",
                        },
                        "session": {"type": "string", "description": "This agent's session id."},
                    },
                    "required": ["phase"],
                    "additionalProperties": false,
                },
                "annotations": annotations,
            }),
            McpPushKind::Link => json!({
                "name": "attach_link",
                "title": "Attach a link",
                "description": format!("Attach an http or https link to a ticket, branch or \
                    pane. It is shown, never opened for the user. {note}"),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": target,
                        "url": {"type": "string", "description": "An http or https URL."},
                        "label": {"type": "string", "description": "Shown instead of the URL."},
                    },
                    "required": ["target", "url"],
                    "additionalProperties": false,
                },
                "annotations": annotations,
            }),
            McpPushKind::Check => json!({
                "name": "attach_check",
                "title": "Report a check",
                "description": format!("Report a check (a build, a test run) and where it \
                    stands. Reporting it again with the same name and branch replaces it. \
                    {note}"),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "For example build."},
                        "state": {
                            "type": "string",
                            "enum": ["pending", "running", "passed", "failed", "cancelled"],
                        },
                        "branch": {"type": "string"},
                        "change": {"type": "string", "description": "The merge or pull request."},
                        "url": {"type": "string", "description": "An http or https URL."},
                    },
                    "required": ["name", "state"],
                    "additionalProperties": false,
                },
                "annotations": annotations,
            }),
            McpPushKind::Note => json!({
                "name": "note",
                "title": "Leave a note",
                "description": format!("Leave one short line for the user's sidebar or status \
                    line, optionally about a ticket, branch or pane. {note}"),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "text": {"type": "string", "description": "One line."},
                        "target": target,
                    },
                    "required": ["text"],
                    "additionalProperties": false,
                },
                "annotations": annotations,
            }),
        })
        .collect()
}

/// What the agent is: from the client's own name, and from the environment it runs in.
pub struct Who<'a> {
    /// The client's name (`initialize`'s `clientInfo.name`, or the request's
    /// `_meta["io.modelcontextprotocol/clientInfo"].name`), sanitized.
    pub agent: &'a str,
    /// This agent's pane as `<mux>:<id>`, when it runs in one.
    pub pane: Option<&'a str>,
    /// Seconds since the Unix epoch.
    pub now: i64,
}

/// The record `tool` pushes for `args`, read as strictly as the daemon reads one: an
/// unknown argument, a wrong type or a value of an unknown kind is refused.
pub fn record(tool: McpPushKind, args: &Map<String, Value>, who: &Who) -> Result<Record, String> {
    let (allowed, required): (&[&str], &[&str]) = match tool {
        McpPushKind::Status => (&["phase", "message", "session"], &["phase"]),
        McpPushKind::Link => (&["target", "url", "label"], &["target", "url"]),
        McpPushKind::Check => (
            &["name", "state", "branch", "change", "url"],
            &["name", "state"],
        ),
        McpPushKind::Note => (&["text", "target"], &["text"]),
    };
    if let Some(k) = args.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unknown argument: {k}"));
    }
    if let Some(k) = required.iter().find(|k| !args.contains_key(**k)) {
        return Err(format!("missing argument: {k}"));
    }
    let mut data = args.clone();
    let kind = match tool {
        McpPushKind::Status => {
            data.insert("agent".into(), who.agent.into());
            if let Some(p) = who.pane.filter(|p| is_pane_id(p)) {
                data.insert("pane".into(), p.into());
            }
            data.insert("at".into(), who.now.into());
            "agent_status"
        }
        McpPushKind::Check => {
            data.insert("at".into(), who.now.into());
            "check"
        }
        McpPushKind::Link => "link",
        McpPushKind::Note => "note",
    };
    let record: Record = serde_json::from_value(json!({"kind": kind, "data": data}))
        .map_err(|e| format!("not a {kind} record: {e}"))?;
    // A value of a kind this version does not know reads as `Unknown`: never pushed.
    let unknown = match &record {
        Record::AgentStatus(a) => a.phase == AgentPhase::Unknown,
        Record::Check(c) => c.state == CheckStatus::Unknown,
        Record::Link(l) => l.target == Target::Unknown,
        Record::Note(n) => n.target == Some(Target::Unknown),
        Record::WorkItem(_) => false,
    };
    if unknown {
        return Err(format!("not a {kind} record: a value of an unknown kind"));
    }
    Ok(record)
}

/// The agent's name as a record carries it: the client's name cut to source-name
/// characters and 32 bytes, or `unknown`.
pub fn source_agent(client: Option<&str>) -> String {
    clean(client, UNKNOWN_AGENT, 32)
}
