//! The IPC message set: the types of the push contract between the tde daemon and
//! its clients (surfaces, `tde push`, external producers, the MCP server).
//!
//! Types only: no transport lives here. The wire is newline-delimited JSON, one
//! message per line, at most [`MAX_LINE_BYTES`] long. Every client message is a
//! [`Request`]; every reply is a [`Response`]; a connection that sent `subscribe`
//! then receives [`Changed`] lines, which carry no payload. Clients re-`get`.
//!
//! The version is [`IPC_VERSION`]. Bump it on any change a reader of the previous
//! version would misread; adding an optional field is not one. Each type has a JSON
//! Schema, committed under `schema/ipc/` (see [`schemas`]).
//!
//! A pushed value is data, never a command. Validation of the strings in a record
//! (ticket ids, control characters, limits) belongs to the daemon, which refuses and
//! never rewrites; these types only describe the shape.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tde_core::MuxKind;
use tde_core::ticket::Ticket;

/// The IPC wire version, sent in every message's `v`.
pub const IPC_VERSION: u32 = 1;

/// The longest line, in bytes, either side accepts. A longer one is refused and the
/// connection closed.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

/// A peer speaking another major version than ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionMismatch {
    /// What the peer sent.
    pub theirs: u32,
}

impl std::fmt::Display for VersionMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unsupported IPC version {}: this build speaks {IPC_VERSION}",
            self.theirs
        )
    }
}

impl std::error::Error for VersionMismatch {}

/// Refuse a message whose `v` is not [`IPC_VERSION`].
pub fn check_version(v: u32) -> Result<(), VersionMismatch> {
    if v == IPC_VERSION {
        Ok(())
    } else {
        Err(VersionMismatch { theirs: v })
    }
}

// ── Requests ───────────────────────────────────────────────────────────────────

/// One client message: the envelope (`v`, `id`) and the operation (`op`).
///
/// `{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"check","data":{...}}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "tde ipc request")]
pub struct Request {
    /// [`IPC_VERSION`].
    pub v: u32,
    /// Echoed in the reply. Absent for a message that wants no correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// What is asked.
    #[serde(flatten)]
    pub op: Op,
}

impl Request {
    /// A request of the current version.
    pub fn new(id: u64, op: Op) -> Self {
        Self {
            v: IPC_VERSION,
            id: Some(id),
            op,
        }
    }
}

impl Request {
    /// The kind of record this request pushes, if it is a `push`.
    pub fn op_kind(&self) -> Option<PushKind> {
        match &self.op {
            Op::Push { record, .. } => Some(record.kind()),
            _ => None,
        }
    }
}

/// The operation of a [`Request`], tagged by `op`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// The first message on every connection.
    Hello {
        /// The producer or consumer's name, for logs and as a default `source`.
        client: String,
    },
    /// Read state.
    Get {
        /// What to read.
        #[serde(flatten)]
        what: Get,
    },
    /// Add or replace what a source reports.
    Push {
        /// The producer's name. A source replaces its own records, never another's.
        source: String,
        /// Seconds after which the daemon drops the record. Capped by the daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl: Option<u64>,
        /// The record, by kind.
        #[serde(flatten)]
        record: Record,
    },
    /// Drop what a source pushed.
    Forget {
        /// The producer's name.
        source: String,
        /// Only this kind; absent drops all of the source's records.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<PushKind>,
    },
    /// Turn the connection into a feed of [`Changed`] lines.
    Subscribe {
        /// The topics to follow.
        topics: Vec<Topic>,
    },
}

/// What a `get` reads, tagged by `what`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Get {
    /// The whole [`crate::Snapshot`].
    Snapshot,
    /// One ticket, by id.
    WorkItem {
        /// The ticket id. Not `id`: that is the envelope's correlation id.
        ticket: String,
    },
    /// What needs the user.
    NeedsYou,
    /// The context of one pane: its work item, checks, links and notes.
    Context {
        /// The pane id, as the multiplexer names it (for example `tmux:%3`).
        pane: String,
    },
    /// The pane tree of every multiplexer server (see [`PanesReply`]).
    Panes {
        /// Only this multiplexer; absent reads all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mux: Option<MuxKind>,
    },
}

// ── Push records ───────────────────────────────────────────────────────────────

/// The kinds of record a source can push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// A ticket.
    WorkItem,
    /// A CI or check status.
    Check,
    /// A link attached to something.
    Link,
    /// An agent's status.
    AgentStatus,
    /// A short line for the sidebar or status line.
    Note,
}

/// A pushed record: `kind` names the type of `data`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Record {
    /// A ticket, in the format a ticket source prints, keyed by its id. It merges
    /// with a fetched one by id, newest wins.
    WorkItem(Box<Ticket>),
    /// A check.
    Check(CheckRecord),
    /// A link.
    Link(LinkRecord),
    /// An agent's status.
    AgentStatus(AgentStatusRecord),
    /// A note.
    Note(NoteRecord),
}

impl Record {
    /// This record's kind.
    pub const fn kind(&self) -> PushKind {
        match self {
            Self::WorkItem(_) => PushKind::WorkItem,
            Self::Check(_) => PushKind::Check,
            Self::Link(_) => PushKind::Link,
            Self::AgentStatus(_) => PushKind::AgentStatus,
            Self::Note(_) => PushKind::Note,
        }
    }
}

/// What a link, check or note is attached to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    /// A ticket.
    Ticket {
        /// The ticket id.
        id: String,
    },
    /// A branch.
    Branch {
        /// The branch name.
        name: String,
    },
    /// A pane.
    Pane {
        /// The pane id, as the multiplexer names it.
        id: String,
    },
}

/// Where a check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Not started.
    Pending,
    /// Running.
    Running,
    /// Passed.
    Passed,
    /// Failed.
    Failed,
    /// Cancelled or skipped.
    Cancelled,
}

/// A CI or check status for a branch or a merge request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckRecord {
    /// The check's name, for example `build`.
    pub name: String,
    /// Where it stands.
    pub state: CheckStatus,
    /// The branch it ran for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The merge or pull request it ran for, as its forge numbers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    /// Where to read more. Shown, opened only on a user key, `http(s)` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// When, in seconds since the Unix epoch.
    pub at: i64,
}

/// A link attached to a ticket, branch or pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkRecord {
    /// What it is attached to.
    pub target: Target,
    /// Where it goes. Shown, opened only on a user key, `http(s)` only.
    pub url: String,
    /// What to show instead of the url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Where an agent is. The same states the hooks write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentPhase {
    /// A turn is running.
    Working,
    /// Waiting on the user.
    Blocked,
    /// Alive, waiting for a prompt.
    Idle,
    /// The last turn finished.
    Done,
    /// The last turn failed.
    Error,
    /// The session closed.
    Ended,
}

/// An agent's status, for agents and daemons that are not tde's own hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentStatusRecord {
    /// The agent program, for example `claude`.
    pub agent: String,
    /// Its phase.
    pub phase: AgentPhase,
    /// What it says: the question when blocked, the failure when in error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The agent's own session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The pane it runs in, as the multiplexer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    /// Its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When, in seconds since the Unix epoch.
    pub at: i64,
}

/// A short line for the context sidebar or the status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteRecord {
    /// The line. One line: the daemon strips control characters.
    pub text: String,
    /// What it concerns; absent for a general note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

// ── Topics and the change feed ─────────────────────────────────────────────────

/// A feed a connection can follow.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    /// Tickets, and links and notes attached to them.
    WorkItems,
    /// Agent statuses.
    Agents,
    /// Checks.
    Checks,
    /// The pane tree of the multiplexers (`get panes`).
    Panes,
}

/// A line of the feed after `subscribe`: something changed, no payload. The
/// subscriber re-`get`s. A gap in `seq` means a change was missed: re-read too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "tde ipc changed")]
pub struct Changed {
    /// The topic that changed.
    pub changed: Topic,
    /// Per topic, rising by one for each change.
    pub seq: u64,
}

// ── Responses ──────────────────────────────────────────────────────────────────

/// One reply: the envelope, `ok`, and either `result` or `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "tde ipc response")]
pub struct Response {
    /// [`IPC_VERSION`].
    pub v: u32,
    /// The request's `id`, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Whether the request succeeded.
    pub ok: bool,
    /// The server's name and version, in the reply to `hello`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// What the request returned, when it returns anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Reply>,
    /// Why it failed, readable, when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    /// A success with no result.
    pub fn ok(id: Option<u64>) -> Self {
        Self {
            v: IPC_VERSION,
            id,
            ok: true,
            server: None,
            result: None,
            error: None,
        }
    }

    /// A success carrying `result`.
    pub fn reply(id: Option<u64>, result: Reply) -> Self {
        Self {
            result: Some(result),
            ..Self::ok(id)
        }
    }

    /// The reply to `hello`.
    pub fn hello(id: Option<u64>, server: impl Into<String>) -> Self {
        Self {
            server: Some(server.into()),
            ..Self::ok(id)
        }
    }

    /// A failure.
    pub fn error(id: Option<u64>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            ..Self::ok(id)
        }
    }
}

/// What a successful request returns, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// To `get snapshot`.
    Snapshot {
        /// The snapshot.
        snapshot: crate::Snapshot,
    },
    /// To `get work_item`.
    WorkItem {
        /// The ticket; absent when none has that id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<Box<Ticket>>,
    },
    /// To `get needs_you`.
    NeedsYou {
        /// The agents that wait on the user.
        agents: Vec<AgentStatusRecord>,
    },
    /// To `get context`.
    Context(Box<ContextReply>),
    /// To `get panes`.
    Panes(PanesReply),
    /// To `push`.
    Pushed {
        /// How many records were taken.
        accepted: u32,
    },
    /// To `forget`.
    Forgotten {
        /// How many records were dropped.
        removed: u32,
    },
    /// To `subscribe`: the connection is now a feed.
    Subscribed {
        /// The topics followed.
        topics: Vec<Topic>,
    },
}

/// The context of one pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextReply {
    /// The pane asked about.
    pub pane: String,
    /// Its work item, found through the pane, session or worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item: Option<Ticket>,
    /// The agent running in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentStatusRecord>,
    /// Checks for its branch or change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRecord>,
    /// Links attached to it, its branch or its ticket.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkRecord>,
    /// Notes about it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<NoteRecord>,
}

// ── Mux state (`get panes`) ────────────────────────────────────────────────────

/// The reply to `get panes`: every multiplexer server's sessions, windows and
/// panes. The daemon polls each server once, however many surfaces read this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PanesReply {
    /// When the tree was read, in seconds since the Unix epoch.
    pub at: i64,
    /// The sessions, across servers.
    pub sessions: Vec<MuxSession>,
}

/// A multiplexer session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MuxSession {
    /// The multiplexer.
    pub mux: MuxKind,
    /// The session id, as the multiplexer names it.
    pub id: String,
    /// The session name.
    pub name: String,
    /// Its windows (Rex tabs).
    pub windows: Vec<MuxWindow>,
}

/// A window (Rex: tab) of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MuxWindow {
    /// The window id.
    pub id: String,
    /// The window name.
    pub name: String,
    /// Whether it is the session's current window.
    pub active: bool,
    /// Its panes (Rex: blocks).
    pub panes: Vec<MuxPane>,
}

/// A pane (Rex: block) of a window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MuxPane {
    /// The pane id, as the multiplexer names it.
    pub id: String,
    /// The pane title.
    pub title: String,
    /// The foreground process, when the multiplexer reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Its working directory, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether it is the window's current pane.
    pub active: bool,
    /// The agent running in it, folded from hooks and pushes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentStatusRecord>,
}

// ── Schemas ────────────────────────────────────────────────────────────────────

/// Every IPC JSON Schema as `(file stem, schema)`; each is committed as
/// `schema/ipc/<stem>.schema.json`.
pub fn schemas() -> Vec<(&'static str, serde_json::Value)> {
    use schemars::schema_for;
    let v = serde_json::Value::from;
    vec![
        ("request", v(schema_for!(Request))),
        ("response", v(schema_for!(Response))),
        ("changed", v(schema_for!(Changed))),
        ("work_item", v(schema_for!(Ticket))),
        ("check", v(schema_for!(CheckRecord))),
        ("link", v(schema_for!(LinkRecord))),
        ("agent_status", v(schema_for!(AgentStatusRecord))),
        ("note", v(schema_for!(NoteRecord))),
        ("panes", v(schema_for!(PanesReply))),
    ]
}

#[cfg(test)]
mod tests;
