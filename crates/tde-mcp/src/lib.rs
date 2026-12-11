//! The tde MCP server: four read tools over stdio, and four push tools when the
//! config allows them (`tde mcp`).
//!
//! An [MCP](https://modelcontextprotocol.io) client (a coding agent) starts the
//! server as a child process and speaks JSON-RPC 2.0 to it, one message per line on
//! stdin and stdout. This crate is the protocol and the tools; what the tools read
//! comes from a [`Reads`] implementation (in `tde-cli`: the daemon when one answers,
//! direct reads when none does).
//!
//! # Protocol
//!
//! Two styles, and one process serves either: the first request that is an
//! `initialize`, or that carries a per-request version, decides which, for the rest
//! of the process (the spec's "dual-era" server, the era scoped to the stdio process).
//!
//! The initialization-based MCP versions ([`PROTOCOL_VERSIONS`], newest first):
//! `initialize` negotiates the version (the client's when this server speaks it, else
//! the newest), `notifications/initialized` is taken, `ping` answers `{}`, and
//! `tools/list` and `tools/call` work once `initialize` is done. No batches (a JSON
//! array is an invalid request), so `2025-03-26` is not spoken: it is the one version
//! that requires taking batches, and a client asking for it is offered the newest.
//! `server/discover` without a per-request version is an unknown method: a client
//! that speaks both falls back to `initialize` on it, as the spec tells it to.
//!
//! The per-request versions ([`MODERN_PROTOCOL_VERSIONS`], `2026-07-28`): no
//! handshake. Every request carries its version in
//! `params._meta["io.modelcontextprotocol/protocolVersion"]` and its capabilities in
//! `params._meta["io.modelcontextprotocol/clientCapabilities"]`, and is answered on
//! its own: `server/discover`, `tools/list` and `tools/call`. A version this server
//! does not speak is [`UNSUPPORTED_PROTOCOL_VERSION`] with the versions it does; a
//! request without its version or capabilities is [`INVALID_PARAMS`]. Every result
//! carries `resultType` and the server's `serverInfo` in `_meta`; the discovery and
//! list results carry `ttlMs: 0` and `cacheScope: "private"` (they depend on the
//! user's config). `ping` is gone in this revision, and is an unknown method.
//!
//! Mixing the styles in one process is refused with
//! [`UNSUPPORTED_PROTOCOL_VERSION`], naming the versions the process speaks: an
//! `initialize` after a per-request one, or a per-request version after `initialize`.
//!
//! A protocol fault (unparsable JSON, an unknown method or tool, params of the
//! wrong shape) is a JSON-RPC error. A fault of the tool (a bad pane or ticket id,
//! nothing known, the read failed) is a tool result with `isError: true`, so the
//! model sees it.
//!
//! # Read-only, unless the config says otherwise
//!
//! The four read tools read; none pushes, starts or changes anything. Each is
//! annotated `readOnlyHint: true`.
//!
//! The push tools ([`push`]: `post_status`, `attach_link`, `attach_check`, `note`) are
//! off. [`Server::with_push`] turns on the kinds the user's config allows; only those
//! are listed, and a call to any other is refused as a tool error. Every push is
//! labeled with a source the agent cannot choose ([`push::source_label`]): the agent
//! part is the client's name, from `initialize`'s `clientInfo` or, per request, from
//! `_meta["io.modelcontextprotocol/clientInfo"]`; `unknown` when it gives none.
//!
//! # Limits
//!
//! A line longer than [`MAX_LINE_BYTES`] is answered with an invalid-request error
//! and skipped to its end; the server keeps serving. stdout carries protocol only.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value, json};
use tde_core::McpPushKind;
use tde_core::names::TicketId;
use tde_daemon::validate::is_pane_id;

pub mod push;

pub use push::Pushes;

/// The MCP versions this server speaks, newest first: the initialization-based ones
/// but `2025-03-26`, whose JSON-RPC batches (a MUST there) this server does not take.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2024-11-05"];

/// The MCP versions with no handshake, the version on every request, that this server
/// speaks, newest first.
pub const MODERN_PROTOCOL_VERSIONS: &[&str] = &["2026-07-28"];

/// Where a per-request version is: a key of `params._meta`.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// The client's capabilities on a per-request version: a key of `params._meta`.
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// The client's name and version on a per-request version: a key of `params._meta`.
pub const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// The server's name and version, on every result of a per-request version: a key of
/// `result._meta`.
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// The longest line taken, in bytes: the IPC socket's cap.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

/// JSON-RPC: the line is not JSON.
pub const PARSE_ERROR: i64 = -32700;
/// JSON-RPC: not a request object.
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC: no such method.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC: params of the wrong shape, or an unknown tool.
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC: the server failed.
pub const INTERNAL_ERROR: i64 = -32603;
/// MCP (2026-07-28): a protocol version this session does not speak. Its `data` is
/// `{"supported": [...], "requested": "..."}`.
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// Where the tools read from. Each answer is a JSON object, as `get` answers it on
/// the daemon's socket; an `Err` is the reason the read failed, shown to the model.
///
/// The arguments are already checked: `pane` is a pane id, `ticket` a ticket id.
pub trait Reads {
    /// Every item tde shows (`get snapshot`).
    fn snapshot(&self) -> Result<Value, String>;
    /// The agents waiting on the user (`get needs_you`): `{"agents": [...]}`.
    fn needs_you(&self) -> Result<Value, String>;
    /// One ticket by id (`get work_item`): `{"item"?, "stale"?, "pending"?}`.
    fn work_item(&self, ticket: &str) -> Result<Value, String>;
    /// What tde knows of one pane (`get context`).
    fn context(&self, pane: &str) -> Result<Value, String>;
}

/// The four tools, as `tools/list` gives them.
pub fn tools() -> Value {
    let none = json!({"type": "object", "properties": {}, "additionalProperties": false});
    let read_only = json!({"readOnlyHint": true});
    json!([
        {
            "name": "snapshot",
            "title": "tde snapshot",
            "description": "Every item tde shows: projects, worktrees, sessions, agents and \
                            conversations, with their state.",
            "inputSchema": none,
            "annotations": read_only,
        },
        {
            "name": "needs_you",
            "title": "Agents waiting on the user",
            "description": "The coding agents that wait on the user: blocked on a question \
                            or a permission, or failed. Returns {\"agents\": [...]}.",
            "inputSchema": none,
            "annotations": read_only,
        },
        {
            "name": "work_item",
            "title": "Ticket by id",
            "description": "One ticket by id, from tde's ticket sources (and any pushed \
                            copy, newest wins). Returns {\"item\"?, \"stale\"?, \
                            \"pending\"?}: no item when no source has it; stale says why \
                            an item is old or missing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "The ticket id, for example ABC-123.",
                        "minLength": 1,
                        "maxLength": tde_core::names::TICKET_ID_MAX,
                        "pattern": "^[A-Za-z0-9][A-Za-z0-9._-]*$",
                    }
                },
                "required": ["id"],
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
        {
            "name": "context",
            "title": "Pane context",
            "description": "What tde knows of one multiplexer pane: the agent in it, its \
                            work item, checks, links and notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {
                        "type": "string",
                        "description": "The pane id as <mux>:<id>, for example tmux:%3, \
                                        zellij:1 or rex:<block>.",
                        "pattern": "^(rex|tmux|zellij):.+$",
                    }
                },
                "required": ["pane"],
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
    ])
}

/// One MCP session over a pair of streams.
#[derive(Debug)]
pub struct Server<R> {
    reads: R,
    name: String,
    version: String,
    era: Era,
    /// The push tools on, in the order they are listed.
    push_kinds: Vec<McpPushKind>,
    /// The pane this agent runs in, as `<mux>:<id>`.
    pane: Option<String>,
    /// The client's name from `initialize`, as the source label shows it.
    client: Option<String>,
}

impl<R: Reads + Pushes> Server<R> {
    /// A server named `name` at `version` (its `serverInfo`), reading from `reads`.
    pub fn new(reads: R, name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            reads,
            name: name.into(),
            version: version.into(),
            era: Era::Undecided,
            push_kinds: Vec::new(),
            pane: None,
            client: None,
        }
    }

    /// Turn on the push tools of `kinds` (listed in their usual order, each once).
    /// `pane` is where this agent runs, as `<mux>:<id>`, when it runs in one; it goes
    /// in the source label of every push.
    #[must_use]
    pub fn with_push(mut self, kinds: &[McpPushKind], pane: Option<String>) -> Self {
        self.push_kinds = McpPushKind::ALL
            .into_iter()
            .filter(|k| kinds.contains(k))
            .collect();
        self.pane = pane;
        self
    }

    /// The source of every push this session makes.
    pub fn source(&self) -> String {
        push::source_label(self.client.as_deref(), self.pane.as_deref())
    }

    /// Serve `input` until it ends, writing each response as one line to `output`.
    /// Fails only when reading or writing fails.
    pub fn serve(&mut self, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        let mut buf = Vec::new();
        loop {
            let reply = match read_line(&mut input, &mut buf)? {
                Line::Eof => return Ok(()),
                Line::TooLong => Some(error(
                    &Value::Null,
                    INVALID_REQUEST,
                    &format!("a line longer than {MAX_LINE_BYTES} bytes"),
                )),
                Line::Text => self.handle(&buf),
            };
            if let Some(reply) = reply {
                let mut line = serde_json::to_vec(&reply).map_err(io::Error::other)?;
                line.push(b'\n');
                output.write_all(&line)?;
                output.flush()?;
            }
        }
    }

    /// The response to one line, `None` for a notification or a response (which get
    /// none). A blank line is skipped.
    pub fn handle(&mut self, line: &[u8]) -> Option<Value> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        let msg: Value = match serde_json::from_slice(line) {
            Ok(v) => v,
            Err(e) => return Some(error(&Value::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
        };
        let Some(obj) = msg.as_object() else {
            return Some(error(
                &Value::Null,
                INVALID_REQUEST,
                "not a JSON-RPC request object (batches are not taken)",
            ));
        };
        let id = obj.get("id");
        if let Some(id) = id
            && !(id.is_string() || id.is_i64() || id.is_u64())
        {
            return Some(error(
                &Value::Null,
                INVALID_REQUEST,
                "id must be a string or an integer",
            ));
        }
        let reply_id = id.cloned().unwrap_or(Value::Null);
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return id.map(|_| error(&reply_id, INVALID_REQUEST, "jsonrpc must be \"2.0\""));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response to a request of ours: this server sends none, so none is
            // awaited.
            if obj.contains_key("result") || obj.contains_key("error") {
                return None;
            }
            return Some(error(&reply_id, INVALID_REQUEST, "no method"));
        };
        let params = obj.get("params");
        let Some(id) = id else {
            // A notification: `notifications/initialized`, `notifications/cancelled`
            // and any other are taken without a reply.
            return None;
        };
        if params.is_some_and(|p| !p.is_object()) {
            return Some(error(id, INVALID_PARAMS, "params must be an object"));
        }
        let params = params.and_then(Value::as_object);
        Some(match self.call(method, params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => e.to_response(id),
        })
    }

    fn call(
        &mut self,
        method: &str,
        params: Option<&Map<String, Value>>,
    ) -> Result<Value, RpcError> {
        let per_request = meta(params).and_then(|m| m.get(META_PROTOCOL_VERSION));
        match (self.era, per_request) {
            (Era::Modern, _) => return self.modern_call(method, params),
            (Era::Undecided, Some(_)) => {
                self.era = Era::Modern;
                return self.modern_call(method, params);
            }
            // A per-request version in a session that `initialize` began: the styles
            // do not mix.
            (Era::Legacy(spoken), Some(asked)) => {
                return Err(unsupported(&[spoken], &version_text(asked)));
            }
            (Era::Legacy(_) | Era::Undecided, None) => {}
        }
        match method {
            "initialize" => self.initialize(params).map_err(RpcError::from),
            "ping" => Ok(json!({})),
            "tools/list" | "tools/call" if self.era == Era::Undecided => Err(RpcError::from((
                INVALID_REQUEST,
                "not initialized: send initialize first".to_owned(),
            ))),
            "tools/list" => Ok(json!({"tools": self.tool_list()})),
            "tools/call" => self
                .tool_call(params, self.client.as_deref())
                .map_err(RpcError::from),
            other => Err(RpcError::from((
                METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            ))),
        }
    }

    /// One request of a session that speaks the per-request versions.
    fn modern_call(
        &self,
        method: &str,
        params: Option<&Map<String, Value>>,
    ) -> Result<Value, RpcError> {
        if method == "initialize" {
            // The other style: refused, naming the versions this session speaks, as the
            // spec asks of an error to `initialize`.
            let asked = params
                .and_then(|p| p.get("protocolVersion"))
                .map(version_text)
                .unwrap_or_default();
            return Err(unsupported(MODERN_PROTOCOL_VERSIONS, &asked));
        }
        let meta = meta(params);
        let asked = meta.and_then(|m| m.get(META_PROTOCOL_VERSION)).ok_or((
            INVALID_PARAMS,
            format!("params._meta[\"{META_PROTOCOL_VERSION}\"] is required on every request"),
        ))?;
        let asked = asked.as_str().ok_or((
            INVALID_PARAMS,
            format!("params._meta[\"{META_PROTOCOL_VERSION}\"] must be a string"),
        ))?;
        if !MODERN_PROTOCOL_VERSIONS.contains(&asked) {
            return Err(unsupported(MODERN_PROTOCOL_VERSIONS, asked));
        }
        if !meta
            .and_then(|m| m.get(META_CLIENT_CAPABILITIES))
            .is_some_and(Value::is_object)
        {
            return Err(RpcError::from((
                INVALID_PARAMS,
                format!(
                    "params._meta[\"{META_CLIENT_CAPABILITIES}\"] is required on every request, \
                     an object"
                ),
            )));
        }
        // Per request: never remembered from an earlier one.
        let client = meta
            .and_then(|m| m.get(META_CLIENT_INFO))
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str);
        let mut result = match method {
            "server/discover" => json!({
                "supportedVersions": MODERN_PROTOCOL_VERSIONS,
                "capabilities": {"tools": {"listChanged": false}},
                "instructions": self.instructions(client),
            }),
            "tools/list" => json!({"tools": self.tool_list()}),
            "tools/call" => self.tool_call(params, client)?,
            other => {
                return Err(RpcError::from((
                    METHOD_NOT_FOUND,
                    format!("method not found: {other}"),
                )));
            }
        };
        result["resultType"] = "complete".into();
        result["_meta"] = json!({
            META_SERVER_INFO: {"name": self.name, "version": self.version},
        });
        if method != "tools/call" {
            // What is listed follows the user's config: nothing to share, and fresh
            // only now.
            result["ttlMs"] = 0.into();
            result["cacheScope"] = "private".into();
        }
        Ok(result)
    }

    /// The tools on: the read tools, then the push tools allowed.
    fn tool_list(&self) -> Value {
        let mut list = tools();
        if let Some(list) = list.as_array_mut() {
            list.extend(push::tools(&self.push_kinds));
        }
        list
    }

    /// What the server tells the model, for a client named `client`.
    fn instructions(&self, client: Option<&str>) -> String {
        let instructions = "Read-only tools over tde: what runs in the user's terminals \
                            (snapshot), which agents wait on the user (needs_you), a \
                            ticket by id (work_item) and what is known of a pane \
                            (context).";
        if self.push_kinds.is_empty() {
            return instructions.to_owned();
        }
        let names: Vec<&str> = self
            .push_kinds
            .iter()
            .map(|k| push::tool_name(*k))
            .collect();
        format!(
            "{instructions} The user also allows these tools, which push to tde under \
             the source {}: {}. What they push is shown to the user, who can forget it.",
            push::source_label(client, self.pane.as_deref()),
            names.join(", ")
        )
    }

    fn initialize(&mut self, params: Option<&Map<String, Value>>) -> Result<Value, Fault> {
        if self.era != Era::Undecided {
            return Err((INVALID_REQUEST, "already initialized".to_owned()));
        }
        let asked = params
            .and_then(|p| p.get("protocolVersion"))
            .and_then(Value::as_str)
            .ok_or((
                INVALID_PARAMS,
                "initialize: protocolVersion must be a string".to_owned(),
            ))?;
        // The client's version when this server speaks it, else the newest: the
        // client then decides whether it can speak that.
        let version = PROTOCOL_VERSIONS
            .iter()
            .find(|v| **v == asked)
            .unwrap_or(&PROTOCOL_VERSIONS[0]);
        self.era = Era::Legacy(version);
        self.client = params
            .and_then(|p| p.get("clientInfo"))
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": self.name, "version": self.version},
            "instructions": self.instructions(self.client.as_deref()),
        }))
    }

    /// One `tools/call`, from the client named `client` (the agent part of a push's
    /// source label).
    fn tool_call(
        &self,
        params: Option<&Map<String, Value>>,
        client: Option<&str>,
    ) -> Result<Value, Fault> {
        let params = params.ok_or((INVALID_PARAMS, "tools/call: no params".to_owned()))?;
        let name = params.get("name").and_then(Value::as_str).ok_or((
            INVALID_PARAMS,
            "tools/call: name must be a string".to_owned(),
        ))?;
        let args = match params.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => {
                return Err((
                    INVALID_PARAMS,
                    "tools/call: arguments must be an object".to_owned(),
                ));
            }
        };
        if let Some(kind) = push::kind_of(name) {
            return Ok(self.push_call(kind, &args, client));
        }
        let read = match name {
            "snapshot" => no_args(&args).and_then(|()| self.reads.snapshot()),
            "needs_you" => no_args(&args).and_then(|()| self.reads.needs_you()),
            "work_item" => ticket_arg(&args).and_then(|id| self.reads.work_item(&id)),
            "context" => pane_arg(&args).and_then(|pane| self.reads.context(&pane)),
            other => return Err((INVALID_PARAMS, format!("unknown tool: {other}"))),
        };
        Ok(match read {
            Ok(value) => tool_result(value),
            Err(why) => tool_error(&why),
        })
    }
}

impl<R: Reads + Pushes> Server<R> {
    /// One call of a push tool from the client named `client`: refused unless its kind
    /// is on.
    fn push_call(
        &self,
        kind: McpPushKind,
        args: &Map<String, Value>,
        client: Option<&str>,
    ) -> Value {
        let tool = push::tool_name(kind);
        if !self.push_kinds.contains(&kind) {
            return tool_error(&format!(
                "{tool} is off: the user has not allowed it (mcp.allow_push and mcp.push_kinds \
                 in tde's config)"
            ));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let who = push::Who {
            agent: &push::source_agent(client),
            pane: self.pane.as_deref(),
            now,
        };
        let source = push::source_label(client, self.pane.as_deref());
        match push::record(kind, args, &who).and_then(|r| self.reads.push(&source, r)) {
            Ok(()) => tool_result(json!({"pushed": tool, "source": source})),
            Err(why) => tool_error(&why),
        }
    }
}

/// A tool result that says the call failed, for the model to read.
fn tool_error(why: &str) -> Value {
    json!({"content": [{"type": "text", "text": why}], "isError": true})
}

/// A JSON-RPC error code and message.
type Fault = (i64, String);

/// Which style this session speaks: decided by the first `initialize` or per-request
/// version, for the rest of the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Era {
    /// Neither yet.
    Undecided,
    /// `initialize` negotiated this version.
    Legacy(&'static str),
    /// Every request carries its version.
    Modern,
}

/// A JSON-RPC error, with the `data` some carry.
#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl From<Fault> for RpcError {
    fn from((code, message): Fault) -> Self {
        Self {
            code,
            message,
            data: None,
        }
    }
}

impl RpcError {
    fn to_response(&self, id: &Value) -> Value {
        let mut r = error(id, self.code, &self.message);
        if let Some(data) = &self.data {
            r["error"]["data"] = data.clone();
        }
        r
    }
}

/// [`UNSUPPORTED_PROTOCOL_VERSION`]: `requested` is not spoken here, `supported` is.
fn unsupported(supported: &[&str], requested: &str) -> RpcError {
    RpcError {
        code: UNSUPPORTED_PROTOCOL_VERSION,
        message: "Unsupported protocol version".to_owned(),
        data: Some(json!({"supported": supported, "requested": requested})),
    }
}

/// A version as the client sent it, as text: a string as is, any other value as JSON.
fn version_text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// `params._meta`, when it is an object.
fn meta(params: Option<&Map<String, Value>>) -> Option<&Map<String, Value>> {
    params
        .and_then(|p| p.get("_meta"))
        .and_then(Value::as_object)
}

/// A successful tool result: the value as JSON text, and as structured content when
/// it is an object.
fn tool_result(value: Value) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|e| e.to_string());
    let mut r = json!({"content": [{"type": "text", "text": text}]});
    if value.is_object() {
        r["structuredContent"] = value;
    }
    r
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn no_args(args: &Map<String, Value>) -> Result<(), String> {
    match args.keys().next() {
        None => Ok(()),
        Some(k) => Err(format!("unknown argument: {k}; this tool takes none")),
    }
}

/// The one string argument `key` and nothing else.
fn only_string<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    if let Some(k) = args.keys().find(|k| *k != key) {
        return Err(format!("unknown argument: {k}"));
    }
    match args.get(key) {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("missing argument: {key}")),
    }
}

/// `id`, checked as a ticket id: refused, never rewritten.
fn ticket_arg(args: &Map<String, Value>) -> Result<String, String> {
    let raw = only_string(args, "id")?;
    TicketId::new(raw)
        .map(|id| id.as_str().to_owned())
        .map_err(|e| format!("not a ticket id: {e}"))
}

/// `pane`, checked as the daemon checks it.
fn pane_arg(args: &Map<String, Value>) -> Result<String, String> {
    let raw = only_string(args, "pane")?;
    if is_pane_id(raw) {
        Ok(raw.to_owned())
    } else {
        Err(format!(
            "not a pane id: {raw:?}; expected rex:, tmux: or zellij:<id>"
        ))
    }
}

enum Line {
    Text,
    TooLong,
    Eof,
}

/// Read one line into `buf`, without its end. A line over [`MAX_LINE_BYTES`] is
/// read to its end and dropped. The last line may lack its newline.
fn read_line(r: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<Line> {
    buf.clear();
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(match (any, too_long) {
                (false, _) => Line::Eof,
                (true, true) => Line::TooLong,
                (true, false) => Line::Text,
            });
        }
        any = true;
        let (part, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        if !too_long {
            if buf.len() + part.len() > MAX_LINE_BYTES {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(part);
            }
        }
        let used = done.unwrap_or(chunk.len());
        r.consume(used);
        if done.is_some() {
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(if too_long { Line::TooLong } else { Line::Text });
        }
    }
}

#[cfg(test)]
mod tests;
