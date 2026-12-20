//! The IPC message set: the types of the push contract between the tde daemon and
//! its clients (surfaces, `tde push`, external producers, the MCP server).
//!
//! Types only: no transport lives here. The wire is newline-delimited JSON, one
//! message per line, at most [`MAX_LINE_BYTES`] long. Every client message is a
//! [`Request`]; every reply is a [`Response`]. A connection that sent `subscribe`
//! gets its response and then only [`Changed`] lines, which carry no payload and are
//! told apart from responses by `"type":"changed"`. Clients re-`get` on another
//! connection: a subscribed connection is one-way, and the daemon closes it if the
//! client sends anything more.
//!
//! # Versions
//!
//! A build speaks the versions in [`SUPPORTED`]. The first message on a connection
//! is `hello`, carrying the range the client speaks; the server picks the newest
//! version both speak ([`negotiate`]) and returns it as `ipc` in its reply, or fails
//! with code `version_mismatch`. Every later message on the connection, both ways,
//! carries the chosen version in `v`.
//!
//! Two shapes are frozen, so that peers of any two versions can always talk long
//! enough to find out whether they can:
//!
//! - the `hello` request, `{"v", "id", "op":"hello", "client", "ipc":{"min","max"}}`;
//! - the response [`Envelope`], `{"v", "id", "ok", "code", "error"}`: every version
//!   parses these five keys, with these types, from any response line.
//!
//! # Evolution
//!
//! What a client sends is strict. A [`Request`] with an unknown key anywhere, or an
//! enum value this version does not know, is rejected (code `invalid`), so a typo is
//! an error and never a silently absent field. A client therefore sends a new field
//! only when the negotiated version has it.
//!
//! What the daemon sends is lenient. [`Response`], [`Reply`], [`Changed`] and every
//! record in them ignore unknown keys, and the enums in them ([`Reply`],
//! [`ErrorCode`], [`AgentPhase`], [`CheckStatus`], [`Topic`], [`Target`], [`Mux`])
//! read an unknown value as their `Unknown` arm. So the daemon may add an optional
//! field or an enum value to what it sends without a new version, and an older
//! client keeps working. Anything else a reader of the previous version would
//! misread needs a new version: a new required field, a changed type or meaning, a
//! new field or value in a request.
//!
//! The records ([`CheckRecord`], [`LinkRecord`], [`AgentStatusRecord`],
//! [`NoteRecord`], [`Target`]) travel both ways: pushed in a request, returned in
//! replies. They are one type each, lenient as types; a request gets its strictness
//! from [`Request`]'s deserializer, which rejects anything it would not serialize
//! back. Two payloads are separate formats with their own version and schema, and
//! keep their own rule: [`Ticket`] (`work_item.schema.json`, also what ticket
//! sources print), strict both ways, where adding a field is a new IPC version; and
//! [`crate::Snapshot`], whose rule is [`crate::SNAPSHOT_VERSION`]'s: its top level is
//! closed, so a new key there is a new version, while its items ignore unknown keys,
//! so an optional field on an item is not.
//!
//! ## Version history
//!
//! - 1: the first.
//! - 2: `get work_item` may carry `cwd`, the directory the asking surface runs in,
//!   where the daemon runs the ticket sources for it. A request of version 1 with
//!   `cwd` is rejected as an unknown field.
//! - 3: `get panes` may carry `server`, the multiplexer server the asking surface is
//!   on (a tmux socket path, a Rex server), which the daemon reads for it with a
//!   poller of its own. It needs `mux`. A request of version 1 or 2 with `server` is
//!   rejected as an unknown field; without it, the daemon reads the server its own
//!   environment names, as before.
//! - 4: `get pollers`, what the daemon's multiplexer pollers hold now, answered as
//!   `panes` with `pollers`: unlike `get panes` it is not an ask, so it neither
//!   reads a server nor keeps a poller alive nor evicts one (`tde daemon status`). A
//!   request of version 3 or before with it is rejected as an unknown value.
//! - 5: `get panes` may carry `default_server`: the asking surface's environment
//!   names no server of `mux`, so it wants that multiplexer's default server, not
//!   the one the daemon's own environment names. A daemon that cannot read it
//!   refuses, rather than answer with another server's tree. The reply to `get
//!   pollers` carries `unserved`: the asks the daemon could not serve, whose
//!   surfaces read the multiplexer themselves. A request of version 4 or before with
//!   `default_server` is rejected as an unknown field.
//! - 6: `get work_items`, the open work items of every ticket source with a `list`
//!   command, answered as `work_items`: each item with the source that listed it,
//!   each failing source's error once (`failed`), cut to fit one line, with a
//!   warning saying how many were left out.
//!   The daemon runs the list commands for every surface, by the sources'
//!   `cache_ttl`, and says `changed: work_items` when the listing changed. A
//!   request of version 5 or before with it is rejected as an unknown value.
//!
//! Each type has a JSON Schema, committed under `schema/ipc/` (see [`schemas`]). The
//! request schema is closed (`unevaluatedProperties: false`); the others are open.
//! The schemas list the enum values this version knows; a response reader treats any
//! other value as unknown.
//!
//! # Numbers
//!
//! `id` and `seq` are unsigned 64-bit on the wire, but JSON readers that keep
//! numbers as doubles (JavaScript) lose precision above 2^53 − 1
//! ([`MAX_SAFE_INTEGER`]). Clients keep `id` at or below it; the daemon keeps `seq`
//! below it.
//!
//! A pushed value is data, never a command. Validation of the strings in a record
//! (ticket ids, control characters, limits) belongs to the daemon, which refuses
//! (code `refused`) and never rewrites; these types only describe the shape.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use tde_core::ticket::{ListedTicket, Ticket};
use tde_core::{MuxKind, State};

/// The newest IPC wire version this build speaks.
pub const IPC_VERSION: u32 = 6;

/// The oldest IPC wire version this build speaks.
pub const IPC_MIN_VERSION: u32 = 1;

/// The versions this build speaks.
pub const SUPPORTED: VersionRange = VersionRange {
    min: IPC_MIN_VERSION,
    max: IPC_VERSION,
};

/// The longest line, in bytes, either side accepts. A longer one is refused (code
/// `too_long`) and the connection closed.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

/// The largest integer a double holds exactly, 2^53 − 1: the bound for `id` and
/// `seq` that every JSON reader can keep.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

// ── Versions ───────────────────────────────────────────────────────────────────

/// An inclusive range of IPC versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VersionRange {
    /// The oldest version.
    pub min: u32,
    /// The newest version.
    pub max: u32,
}

impl VersionRange {
    /// The range `min..=max`.
    pub const fn new(min: u32, max: u32) -> Self {
        Self { min, max }
    }

    /// The range of one version.
    pub const fn single(v: u32) -> Self {
        Self { min: v, max: v }
    }

    /// Whether `v` is in the range.
    pub const fn contains(self, v: u32) -> bool {
        self.min <= v && v <= self.max
    }

    /// The newest version in both ranges, if they overlap. An empty range (`min` above
    /// `max`) overlaps nothing.
    pub fn common(self, other: Self) -> Option<u32> {
        let lo = self.min.max(other.min);
        let hi = self.max.min(other.max);
        (lo <= hi).then_some(hi)
    }
}

impl std::fmt::Display for VersionRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.min == self.max {
            write!(f, "{}", self.min)
        } else {
            write!(f, "{}..={}", self.min, self.max)
        }
    }
}

/// A peer speaking no version this build speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionMismatch {
    /// What the peer speaks.
    pub theirs: VersionRange,
}

impl std::fmt::Display for VersionMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unsupported IPC version {}: this build speaks {SUPPORTED}",
            self.theirs
        )
    }
}

impl std::error::Error for VersionMismatch {}

/// Refuse a message whose `v` is not a version this build speaks. After `hello`, the
/// daemon also requires `v` to be the negotiated version.
pub fn check_version(v: u32) -> Result<(), VersionMismatch> {
    if SUPPORTED.contains(v) {
        Ok(())
    } else {
        Err(VersionMismatch {
            theirs: VersionRange::single(v),
        })
    }
}

/// The version to speak with a client that sent `theirs` in `hello`: the newest both
/// speak.
pub fn negotiate(theirs: VersionRange) -> Result<u32, VersionMismatch> {
    theirs.common(SUPPORTED).ok_or(VersionMismatch { theirs })
}

// ── Requests ───────────────────────────────────────────────────────────────────

/// One client message: the envelope (`v`, `id`) and the operation (`op`).
///
/// `{"v":1,"id":7,"op":"push","source":"ci-watch","kind":"check","data":{...}}`
///
/// Deserializing is strict: an unknown key anywhere, or an enum value this version
/// does not know, is an error (see the module's evolution rule). The one exception
/// is the ticket of a `work_item` push, which [`Ticket`] checks itself.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[schemars(title = "tde ipc request")]
pub struct Request {
    /// The negotiated version; in `hello`, the `max` of `ipc`.
    pub v: u32,
    /// Echoed in the reply. Absent for a message that wants no correlation. At most
    /// 2^53 − 1.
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

    /// The kind of record this request pushes, if it is a `push`.
    pub fn push_kind(&self) -> Option<PushKind> {
        match &self.op {
            Op::Push { record, .. } => Some(record.kind()),
            _ => None,
        }
    }

    /// Read a request strictly from JSON: shape through serde, then a check that it
    /// serializes back to what was sent (an explicit `null` matching an absent key).
    /// That catches every key serde dropped, `flatten` included, and every value it
    /// read as something else.
    fn from_sent(sent: Value) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Wire {
            v: u32,
            #[serde(default)]
            id: Option<u64>,
            #[serde(flatten)]
            op: Op,
        }
        let Wire { v, id, op } = serde_json::from_value(sent.clone()).map_err(|e| e.to_string())?;
        let req = Self { v, id, op };
        if let Some(field) = req.op.unknown_value() {
            return Err(format!("unknown value in `{field}`"));
        }
        if let Some((field, since)) = req.op.newer_field()
            && v < since
        {
            return Err(format!(
                "unknown field `{field}` in version {v} (it is in version {since})"
            ));
        }
        if let Some((field, value, since)) = req.op.newer_value()
            && v < since
        {
            return Err(format!(
                "unknown value `{value}` in `{field}` in version {v} (it is in version {since})"
            ));
        }
        let mut back = serde_json::to_value(&req).map_err(|e| e.to_string())?;
        let mut sent = sent;
        if req.push_kind() == Some(PushKind::WorkItem) {
            // Ticket is strict on its own, and normalizes some values on the way in.
            for v in [&mut sent, &mut back] {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("data");
                }
            }
        }
        match first_difference(&sent, &back, "") {
            Some(e) => Err(e),
            None => Ok(req),
        }
    }
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::from_sent(Value::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// Where `sent` has something `read` does not: a key (unless its value is `null`)
/// or a different value. `read` may have more.
fn first_difference(sent: &Value, read: &Value, path: &str) -> Option<String> {
    let at = |key: &str| {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    };
    match (sent, read) {
        (Value::Object(s), Value::Object(r)) => s.iter().find_map(|(k, sv)| match r.get(k) {
            None if sv.is_null() => None,
            None => Some(format!("unknown field `{}`", at(k))),
            Some(rv) => first_difference(sv, rv, &at(k)),
        }),
        (Value::Array(s), Value::Array(r)) if s.len() == r.len() => s
            .iter()
            .zip(r)
            .enumerate()
            .find_map(|(i, (sv, rv))| first_difference(sv, rv, &format!("{path}[{i}]"))),
        _ if sent == read => None,
        _ => Some(format!("unsupported value at `{path}`")),
    }
}

/// The operation of a [`Request`], tagged by `op`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// The first message on every connection. Its shape is frozen.
    Hello {
        /// The producer or consumer's name, for logs and as a default `source`.
        client: String,
        /// The versions the client speaks.
        ipc: VersionRange,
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
        /// Seconds after which the daemon drops the record; absent keeps it until
        /// the source forgets it. The daemon lowers a value above its own cap to
        /// the cap rather than refusing it.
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

impl Op {
    /// A `hello` offering [`SUPPORTED`].
    pub fn hello(client: impl Into<String>) -> Self {
        Self::Hello {
            client: client.into(),
            ipc: SUPPORTED,
        }
    }

    /// The field holding an `Unknown` enum arm, which a request may not send: any
    /// value the enum does not name, `"unknown"` included. Keep it in step with the
    /// request-side fields of open enums.
    /// A field this request carries that a version before the one returned does
    /// not have, and that version: such a request is read only from that version on.
    fn newer_field(&self) -> Option<(&'static str, u32)> {
        match self {
            Self::Get {
                what: Get::WorkItem { cwd: Some(_), .. },
            } => Some(("cwd", 2)),
            Self::Get {
                what: Get::Panes {
                    server: Some(_), ..
                },
            } => Some(("server", 3)),
            Self::Get {
                what:
                    Get::Panes {
                        default_server: true,
                        ..
                    },
            } => Some(("default_server", 5)),
            _ => None,
        }
    }

    /// A value this request carries that a version before the one returned does
    /// not have, and that version: such a request is read only from that version on.
    fn newer_value(&self) -> Option<(&'static str, &'static str, u32)> {
        match self {
            Self::Get { what: Get::Pollers } => Some(("what", "pollers", 4)),
            Self::Get {
                what: Get::WorkItems,
            } => Some(("what", "work_items", 6)),
            _ => None,
        }
    }

    fn unknown_value(&self) -> Option<&'static str> {
        match self {
            Self::Get {
                what:
                    Get::Panes {
                        mux: Some(Mux::Unknown),
                        ..
                    },
            } => Some("mux"),
            Self::Subscribe { topics } if topics.contains(&Topic::Unknown) => Some("topics"),
            Self::Push { record, .. } => match record {
                Record::Check(c) if c.state == CheckStatus::Unknown => Some("data.state"),
                Record::Link(l) if l.target == Target::Unknown => Some("data.target"),
                Record::AgentStatus(a) if a.phase == AgentPhase::Unknown => Some("data.phase"),
                Record::Note(n) if n.target == Some(Target::Unknown) => Some("data.target"),
                _ => None,
            },
            _ => None,
        }
    }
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
        /// The absolute directory the asking surface runs in: the daemon runs the
        /// ticket sources there, as the surface would, and keeps their answers per
        /// directory. Absent, they run in the config file's directory. Version 2 on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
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
        mux: Option<Mux>,
        /// The server of `mux` to read, as [`MuxSession::server`] names it: tmux's
        /// socket path (absolute), or a Rex server (`rex -S`). Needs `mux`; zellij
        /// has none. Absent, the server the daemon's own environment names. The
        /// daemon keeps a poller per server asked for, dropped when nobody asks.
        /// Version 3 on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server: Option<String>,
        /// Set with no `server`: the asking surface's environment names no server of
        /// `mux`, so it wants the multiplexer's default server (Rex: `rex` with no
        /// `-S` and no `$REX_SERVER`), not the one the daemon's own environment
        /// names. A daemon whose environment names another server refuses, so the
        /// surface reads for itself and says why. Version 5 on.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        default_server: bool,
    },
    /// What every multiplexer poller holds now, and the pollers: a [`PanesReply`]
    /// with `pollers`. Not an ask: no server is read, no poller made, kept alive or
    /// evicted. Version 4 on.
    Pollers,
    /// The open work items of every ticket source with a `list` command. Version 6
    /// on.
    WorkItems,
}

/// One work item of a `work_items` reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListedItem {
    /// The `tickets.sources[].name` that listed it.
    pub source: String,
    /// The work item. An older copy when its source is in the reply's `failed`.
    pub item: ListedTicket,
}

// ── Push records ───────────────────────────────────────────────────────────────

/// The kinds of record a source can push. Only clients send it, so it is closed.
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
#[non_exhaustive]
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
    /// A target type this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// Where a check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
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
    /// A status this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// A CI or check status for a branch or a merge request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
pub struct LinkRecord {
    /// What it is attached to.
    pub target: Target,
    /// Where it goes. Shown, opened only on a user key, `http(s)` only.
    pub url: String,
    /// What to show instead of the url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Where an agent is: what the agent reports, the same phases the hooks write
/// (`tde_store::Phase`, without its payload).
///
/// It is not the [`State`] tde shows. The shown state also depends on time: a
/// working agent silent too long is `stalled`, an idle one `quiet`. The daemon
/// derives those; a producer never sends them. [`AgentPhase::state`] is the mapping
/// before time is taken into account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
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
    /// A phase this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

impl AgentPhase {
    /// The state to show for this phase, before time is taken into account: each
    /// phase is the state of its name, except `ended`, which is `quiet`. An unknown
    /// phase is `quiet` too: nothing to act on.
    pub const fn state(self) -> State {
        match self {
            Self::Working => State::Working,
            Self::Blocked => State::Blocked,
            Self::Idle => State::Idle,
            Self::Done => State::Done,
            Self::Error => State::Error,
            Self::Ended | Self::Unknown => State::Quiet,
        }
    }
}

/// An agent's status, for agents and daemons that are not tde's own hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
    /// Its working directory. From the daemon, converted lossily to UTF-8 (bytes
    /// that are not UTF-8 become U+FFFD), so it is for display and may not name the
    /// directory exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When, in seconds since the Unix epoch.
    pub at: i64,
}

/// A short line for the context sidebar or the status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
#[non_exhaustive]
pub enum Topic {
    /// Tickets, and links and notes attached to them, and the ticket sources' lists
    /// (version 6).
    WorkItems,
    /// Agent statuses.
    Agents,
    /// Checks.
    Checks,
    /// The pane tree of the multiplexers (`get panes`).
    Panes,
    /// A topic this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// A line of the feed after `subscribe`: something changed, no payload. The
/// subscriber re-`get`s. A gap in `seq` means a change was missed: re-read too.
///
/// `{"type":"changed","changed":"panes","seq":41}`. The `type` tells it from a
/// [`Response`] on the same connection, which has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename = "changed")]
#[schemars(title = "tde ipc changed", transform = changed_tag)]
pub struct Changed {
    /// The topic that changed.
    pub changed: Topic,
    /// Per topic, rising by one for each change. Below 2^53 − 1.
    pub seq: u64,
}

/// Add [`Changed`]'s `type` to its schema: schemars leaves out a struct's tag.
fn changed_tag(schema: &mut schemars::Schema) {
    if let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            "type".into(),
            serde_json::json!({ "const": "changed", "type": "string" }),
        );
    }
    if let Some(req) = schema.get_mut("required").and_then(Value::as_array_mut) {
        req.insert(0, "type".into());
    }
}

// ── Responses ──────────────────────────────────────────────────────────────────

/// Why a request failed, for programs: the `code` of a failed [`Response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// No version in common (`hello`), or a `v` other than the negotiated one.
    VersionMismatch,
    /// Not a request: not JSON, not `hello` first, an unknown op, key or value, a
    /// wrong type.
    Invalid,
    /// A line over [`MAX_LINE_BYTES`]. The daemon closes the connection after it.
    TooLong,
    /// What a `get` names does not exist, for example the pane of `get context`.
    NotFound,
    /// A well-formed request whose content the daemon refuses: a bad ticket id,
    /// control characters, a limit. It refuses, it never rewrites.
    Refused,
    /// The daemon failed.
    Internal,
    /// A code this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// A failed request: an [`ErrorCode`] for programs and a message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What kind of failure.
    pub code: ErrorCode,
    /// Why, readable.
    pub message: String,
}

impl Failure {
    /// A failure.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl From<VersionMismatch> for Failure {
    fn from(e: VersionMismatch) -> Self {
        Self::new(ErrorCode::VersionMismatch, e.to_string())
    }
}

/// One reply: the envelope (`v`, `id`, `ok`) and, by `ok`, either `result` or
/// `code` and `error`.
///
/// `{"v":1,"id":7,"ok":true,"result":{...}}`,
/// `{"v":1,"id":7,"ok":false,"code":"not_found","error":"no pane tmux:%9"}`.
///
/// It cannot hold both: a line with `ok` true and a `code` or `error`, or `ok` false
/// and a `result` or without `code` and `error`, does not parse. Unknown keys are
/// ignored.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// The negotiated version; in a failed `hello`, [`IPC_VERSION`].
    pub v: u32,
    /// The request's `id`, when it had one.
    pub id: Option<u64>,
    /// What the request returned, if anything, or why it failed.
    pub result: Result<Option<Reply>, Failure>,
}

impl Response {
    /// A success with no result.
    pub fn ok(id: Option<u64>) -> Self {
        Self {
            v: IPC_VERSION,
            id,
            result: Ok(None),
        }
    }

    /// A success carrying `result`.
    pub fn reply(id: Option<u64>, result: Reply) -> Self {
        Self {
            result: Ok(Some(result)),
            ..Self::ok(id)
        }
    }

    /// The reply to `hello`: the server's name and the version it chose.
    pub fn hello(id: Option<u64>, server: impl Into<String>, ipc: u32) -> Self {
        Self {
            v: ipc,
            ..Self::reply(
                id,
                Reply::Hello {
                    server: server.into(),
                    ipc,
                },
            )
        }
    }

    /// A failure.
    pub fn error(id: Option<u64>, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            result: Err(Failure::new(code, message)),
            ..Self::ok(id)
        }
    }

    /// Whether the request succeeded.
    pub const fn is_ok(&self) -> bool {
        self.result.is_ok()
    }
}

/// [`Response`] as the wire has it: every key optional, checked into a `Response`.
#[derive(Serialize, Deserialize)]
#[serde(bound(deserialize = "R: Deserialize<'de>"))]
struct WireResponse<R> {
    v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<R>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Serialize for Response {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (result, code, error) = match &self.result {
            Ok(r) => (r.as_ref(), None, None),
            Err(f) => (None, Some(f.code), Some(f.message.clone())),
        };
        WireResponse {
            v: self.v,
            id: self.id,
            ok: self.result.is_ok(),
            result,
            code,
            error,
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Response {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = WireResponse::<Reply>::deserialize(d)?;
        let result = match (w.ok, w.result, w.code, w.error) {
            (true, result, None, None) => Ok(result),
            (true, ..) => return Err(D::Error::custom("ok response with `code` or `error`")),
            (false, None, Some(code), Some(message)) => Err(Failure { code, message }),
            (false, Some(_), ..) => return Err(D::Error::custom("failed response with `result`")),
            (false, ..) => {
                return Err(D::Error::custom(
                    "failed response without `code` and `error`",
                ));
            }
        };
        Ok(Self {
            v: w.v,
            id: w.id,
            result,
        })
    }
}

/// The schema of [`Response`]: one shape for `ok` true, one for `ok` false.
#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)] // Only its schema is used.
enum ResponseSchema {
    /// A success.
    Ok {
        /// The negotiated version.
        v: u32,
        /// The request's `id`, when it had one.
        #[serde(default)]
        id: Option<u64>,
        /// True.
        #[schemars(extend("const" = true))]
        ok: bool,
        /// What the request returned, when it returns anything.
        #[serde(default)]
        result: Option<Reply>,
    },
    /// A failure.
    Err {
        /// The negotiated version; in a failed `hello`, the server's newest.
        v: u32,
        /// The request's `id`, when it had one.
        #[serde(default)]
        id: Option<u64>,
        /// False.
        #[schemars(extend("const" = false))]
        ok: bool,
        /// What kind of failure, for programs.
        code: ErrorCode,
        /// Why it failed, readable.
        error: String,
    },
}

impl JsonSchema for Response {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Response".into()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut s = ResponseSchema::json_schema(g);
        s.insert("title".into(), "tde ipc response".into());
        s.insert(
            "description".into(),
            "One reply: the envelope (`v`, `id`, `ok`) and, by `ok`, either `result` or \
             `code` and `error`. Unknown keys are ignored."
                .into(),
        );
        s
    }
}

/// The frozen part of every [`Response`], which every version parses from any
/// response line: enough to match a reply to its request and to read a failure,
/// version mismatch included, from a peer whose other keys it cannot read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "tde ipc response envelope")]
pub struct Envelope {
    /// The version the line is written in.
    pub v: u32,
    /// The request's `id`, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Whether the request succeeded.
    pub ok: bool,
    /// When `ok` is false, what kind of failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    /// When `ok` is false, why, readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a successful request returns, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Reply {
    /// To `hello`.
    Hello {
        /// The server's name and version, for logs.
        server: String,
        /// The version chosen: the newest both sides speak. Every later message on
        /// the connection carries it in `v`.
        ipc: u32,
    },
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
        /// Why `item` is an older copy (its source's last run failed), or why there
        /// is none (every source's error). Absent when the ticket is current, or
        /// none was fetched yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale: Option<String>,
        /// A ticket source runs for this id now: the answer may change, and
        /// `changed: work_items` says when it did. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pending: bool,
    },
    /// To `get work_items`.
    WorkItems {
        /// Each work item, with the source that listed it, in source order.
        items: Vec<ListedItem>,
        /// Whether any of the daemon's ticket sources has a `list` command. False:
        /// `items` is empty, and a client with list sources of its own runs them.
        #[serde(default)]
        lists: bool,
        /// The last error of each source whose last run failed, by source name:
        /// its items are an older copy, or missing. Absent when every list is
        /// current.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        failed: BTreeMap<String, String>,
        /// Entries the sources printed that were skipped, and why; and, when the
        /// listing would not fit in one line ([`MAX_LINE_BYTES`]), how many items
        /// were left out of `items` (the last ones).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
        /// A list command runs now: `changed: work_items` says when it lands.
        /// Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pending: bool,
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
    /// A reply type this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// The context of one pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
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

/// A multiplexer, as the wire names it: [`MuxKind`], plus `Unknown` for one a newer
/// daemon knows and this version does not. `MuxKind` itself stays closed, since the
/// adapters match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Mux {
    /// Rex.
    Rex,
    /// tmux.
    Tmux,
    /// zellij.
    Zellij,
    /// A multiplexer this version does not know, from a newer daemon. Never sent.
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

impl Mux {
    /// The multiplexer, if this version knows it.
    pub const fn kind(self) -> Option<MuxKind> {
        match self {
            Self::Rex => Some(MuxKind::Rex),
            Self::Tmux => Some(MuxKind::Tmux),
            Self::Zellij => Some(MuxKind::Zellij),
            Self::Unknown => None,
        }
    }
}

impl From<MuxKind> for Mux {
    fn from(k: MuxKind) -> Self {
        match k {
            MuxKind::Rex => Self::Rex,
            MuxKind::Tmux => Self::Tmux,
            MuxKind::Zellij => Self::Zellij,
        }
    }
}

/// The reply to `get panes`: every multiplexer server's sessions, windows and
/// panes. The daemon polls each server once, however many surfaces read this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PanesReply {
    /// When the tree was read, in seconds since the Unix epoch.
    pub at: i64,
    /// The sessions, across servers.
    pub sessions: Vec<MuxSession>,
    /// What the last read of a multiplexer skipped past (a session that could not be
    /// listed), one line each. The rest of the tree is still current.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The daemon's multiplexer pollers, one per server asked about: in the reply to
    /// `get pollers` (version 4 on) and to `get panes` without `mux`, for `tde
    /// daemon status`. Absent elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pollers: Vec<PollerRecord>,
    /// The asks the daemon could not serve lately, whose surfaces read the
    /// multiplexer themselves: in the reply to `get pollers`, version 5 on. Absent
    /// elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unserved: Vec<UnservedRecord>,
}

/// An ask for a multiplexer's panes the daemon could not serve: the surfaces that
/// made it read the multiplexer themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnservedRecord {
    /// The multiplexer.
    pub mux: Mux,
    /// The server asked for; absent for the multiplexer's default server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Why the daemon could not serve it, one line.
    pub why: String,
    /// Seconds since it was last asked.
    pub asked: u64,
    /// How many times it was asked since the daemon first could not serve it.
    pub count: u64,
}

/// One of the daemon's multiplexer pollers: what it reads and how often.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PollerRecord {
    /// The multiplexer.
    pub mux: Mux,
    /// The server it reads, as [`MuxSession::server`] names it; absent for one
    /// with a single server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Seconds since the daemon made it.
    pub age: u64,
    /// Seconds since its last read finished; absent before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    /// Seconds since a client last asked for it; absent if none has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<u64>,
    /// Milliseconds an answer stands now, its back-off included. While its event
    /// source is up: the safety re-read.
    pub every_ms: u64,
    /// Its event source, while it is up (`tmux control mode`, `rex control api`,
    /// `rex events`): the server is read on its events, and every `every_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<String>,
    /// Why its event source is down: it is polled every `every_ms` meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down: Option<String>,
    /// How many safety re-reads found a change no event announced.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub missed: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
const fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A multiplexer session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MuxSession {
    /// The multiplexer.
    pub mux: Mux,
    /// The session id, as the multiplexer names it.
    pub id: String,
    /// The session name.
    pub name: String,
    /// Its windows (Rex tabs).
    pub windows: Vec<MuxWindow>,
    /// Its tde item id (`session:<host>:<mux>/<key>`), what `tde jump` takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The server it is on, when the multiplexer runs more than one: tmux's socket
    /// path, or the Rex server `$REX_SERVER` names. Absent for this machine's
    /// default Rex server and for zellij.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Whether a client is attached.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attached: bool,
    /// When its server started, in seconds since the Unix epoch, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_started: Option<i64>,
    /// Its last activity, in seconds since the Unix epoch, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<i64>,
}

/// A window (Rex: tab) of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MuxWindow {
    /// The window id.
    pub id: String,
    /// The window name.
    pub name: String,
    /// Whether it is the session's current window.
    pub active: bool,
    /// Its panes (Rex: blocks).
    pub panes: Vec<MuxPane>,
    /// Its tde item id (`window:<host>:<mux>/<key>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Its index in the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

/// A pane (Rex: block) of a window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MuxPane {
    /// The pane id as the wire names it: `<mux>:<id>` (`tmux:%3`, `rex:<block>`),
    /// what `get context` takes.
    pub id: String,
    /// The title the program in it set, when it says more than the host or the
    /// directory; empty when none.
    pub title: String,
    /// The foreground process, when the multiplexer reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Its working directory, when known. Converted lossily to UTF-8 (bytes that are
    /// not UTF-8 become U+FFFD), so it is for display and may not name the directory
    /// exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether it is the window's current pane.
    pub active: bool,
    /// The agent running in it, folded from hooks and pushes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentStatusRecord>,
    /// Its tde item id (`pane:<host>:<mux>/<key>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The name tde shows for it: a Rex block's label, a tmux pane's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The tde surface that marked this pane as its own (`nav`, `<layout>/<surface>`):
    /// tde's chrome, never the user's work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chrome: Option<String>,
    /// Whether nothing runs in it but its own shell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idle: bool,
    /// When the program holding its terminal started, seconds since the Unix epoch,
    /// when the multiplexer can say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_started: Option<i64>,
}

// ── Schemas ────────────────────────────────────────────────────────────────────

/// Every IPC JSON Schema as `(file stem, schema)`; each is committed as
/// `schema/ipc/<stem>.schema.json`.
pub fn schemas() -> Vec<(&'static str, serde_json::Value)> {
    use schemars::schema_for;
    let v = serde_json::Value::from;
    vec![
        ("request", closed(v(schema_for!(Request)))),
        ("response", v(schema_for!(Response))),
        ("envelope", v(schema_for!(Envelope))),
        ("changed", v(schema_for!(Changed))),
        ("work_item", v(schema_for!(Ticket))),
        ("check", v(schema_for!(CheckRecord))),
        ("link", v(schema_for!(LinkRecord))),
        ("agent_status", v(schema_for!(AgentStatusRecord))),
        ("note", v(schema_for!(NoteRecord))),
        ("panes", v(schema_for!(PanesReply))),
    ]
}

/// The request schema, closed as [`Request`]'s deserializer is: no key beyond those
/// named, at the top (where `flatten` spreads them over `oneOf` branches, so only
/// `unevaluatedProperties` sees them all) and in each record.
fn closed(mut schema: Value) -> Value {
    schema["unevaluatedProperties"] = Value::Bool(false);
    if let Some(defs) = schema.get_mut("$defs").and_then(Value::as_object_mut) {
        for name in [
            "CheckRecord",
            "LinkRecord",
            "AgentStatusRecord",
            "NoteRecord",
        ] {
            if let Some(def) = defs.get_mut(name) {
                def["additionalProperties"] = Value::Bool(false);
            }
        }
        if let Some(branches) = defs
            .get_mut("Target")
            .and_then(|t| t.get_mut("oneOf"))
            .and_then(Value::as_array_mut)
        {
            for b in branches {
                b["additionalProperties"] = Value::Bool(false);
            }
        }
    }
    schema
}

#[cfg(test)]
mod tests;
