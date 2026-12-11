//! Protocol round trips, with literal JSON on both sides.
#![allow(clippy::unwrap_used)]

use std::cell::RefCell;

use serde_json::{Value, json};

use super::*;
use tde_core::McpPushKind;
use tde_proto::ipc::{AgentPhase, CheckStatus, Record, Target};

/// Canned answers, and the arguments each read was called with.
#[derive(Default)]
struct Canned {
    calls: RefCell<Vec<String>>,
    pushed: RefCell<Vec<(String, Record)>>,
}

impl Pushes for Canned {
    fn push(&self, source: &str, record: Record) -> Result<(), String> {
        if matches!(&record, Record::Note(n) if n.text == "refuse me") {
            return Err("the daemon refused it".into());
        }
        self.pushed.borrow_mut().push((source.to_owned(), record));
        Ok(())
    }
}

impl Reads for Canned {
    fn snapshot(&self) -> Result<Value, String> {
        self.calls.borrow_mut().push("snapshot".into());
        Ok(json!({"items": [{"id": "project:demo"}]}))
    }
    fn needs_you(&self) -> Result<Value, String> {
        self.calls.borrow_mut().push("needs_you".into());
        Ok(json!({"agents": [{"agent": "claude", "phase": "blocked", "at": 1}]}))
    }
    fn work_item(&self, ticket: &str) -> Result<Value, String> {
        self.calls.borrow_mut().push(format!("work_item {ticket}"));
        Ok(json!({"item": {"id": ticket, "title": "Fix it"}}))
    }
    fn context(&self, pane: &str) -> Result<Value, String> {
        self.calls.borrow_mut().push(format!("context {pane}"));
        if pane == "tmux:%9" {
            Err("nothing known about tmux:%9".into())
        } else {
            Ok(json!({"pane": pane}))
        }
    }
}

fn server() -> Server<Canned> {
    Server::new(Canned::default(), "tde", "0.0.1")
}

/// Feed `input` through `serve` and parse each output line.
fn session(s: &mut Server<Canned>, input: &str) -> Vec<Value> {
    let mut out = Vec::new();
    s.serve(input.as_bytes(), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn one(s: &mut Server<Canned>, line: &str) -> Value {
    let mut r = session(s, &format!("{line}\n"));
    assert_eq!(r.len(), 1, "{r:?}");
    r.remove(0)
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;

fn initialized() -> Server<Canned> {
    let mut s = server();
    let _ = one(&mut s, INIT);
    let out = session(
        &mut s,
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
    );
    assert!(out.is_empty(), "a notification gets no reply: {out:?}");
    s
}

fn call(s: &mut Server<Canned>, name: &str, args: &str) -> Value {
    let r = one(
        s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
        ),
    );
    assert_eq!(r["id"], "c", "{r}");
    r["result"].clone()
}

#[test]
fn initialize_then_list_then_call_every_tool() {
    let mut s = server();
    assert_eq!(
        one(&mut s, INIT),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "tde", "version": "0.0.1"},
                "instructions": "Read-only tools over tde: what runs in the user's terminals \
                                 (snapshot), which agents wait on the user (needs_you), a \
                                 ticket by id (work_item) and what is known of a pane \
                                 (context).",
            }
        })
    );
    let out = session(
        &mut s,
        concat!(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
        ),
    );
    assert_eq!(out.len(), 1, "{out:?}");
    let names: Vec<&str> = out[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["snapshot", "needs_you", "work_item", "context"]);
    for t in out[0]["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
    }

    assert_eq!(
        call(&mut s, "snapshot", "{}"),
        json!({
            "content": [{"type": "text", "text": "{\n  \"items\": [\n    {\n      \"id\": \"project:demo\"\n    }\n  ]\n}"}],
            "structuredContent": {"items": [{"id": "project:demo"}]},
        })
    );
    let r = call(&mut s, "needs_you", "{}");
    assert_eq!(r["structuredContent"]["agents"][0]["phase"], "blocked");
    assert!(r.get("isError").is_none(), "{r}");
    let r = call(&mut s, "work_item", r#"{"id":"ABC-12"}"#);
    assert_eq!(
        r["structuredContent"],
        json!({"item": {"id": "ABC-12", "title": "Fix it"}})
    );
    let r = call(&mut s, "context", r#"{"pane":"tmux:%3"}"#);
    assert_eq!(r["structuredContent"], json!({"pane": "tmux:%3"}));
    assert_eq!(
        *s.reads.calls.borrow(),
        [
            "snapshot",
            "needs_you",
            "work_item ABC-12",
            "context tmux:%3"
        ]
    );
}

#[test]
fn the_version_is_the_clients_when_spoken_else_the_newest() {
    for v in PROTOCOL_VERSIONS {
        let mut s = server();
        let r = one(
            &mut s,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{v}"}}}}"#
            ),
        );
        assert_eq!(r["result"]["protocolVersion"], *v);
    }
    assert_eq!(
        PROTOCOL_VERSIONS,
        ["2025-11-25", "2025-06-18", "2024-11-05"]
    );
    let mut s = server();
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1900-01-01"}}"#,
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    // Twice is refused.
    let r = one(&mut s, INIT);
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
    // No version is bad params.
    let mut s = server();
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert_eq!(r["error"]["code"], INVALID_PARAMS, "{r}");
}

/// `2025-03-26` requires taking JSON-RPC batches, which this server refuses: it is
/// never claimed. A client asking for it is offered the newest version, and a batch
/// is still one invalid-request error.
#[test]
fn version_2025_03_26_is_not_claimed_and_batches_stay_refused() {
    let mut s = server();
    assert_eq!(
        one(
            &mut s,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#
        )["result"]["protocolVersion"],
        "2025-11-25"
    );
    assert_eq!(
        one(
            &mut s,
            r#"[{"jsonrpc":"2.0","id":2,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"}]"#
        ),
        json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {"code": -32600, "message": "not a JSON-RPC request object (batches are not taken)"},
        })
    );
}

#[test]
fn tools_wait_for_initialize_and_ping_does_not() {
    let mut s = server();
    assert_eq!(
        one(&mut s, r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#),
        json!({"jsonrpc": "2.0", "id": 7, "result": {}})
    );
    let r = one(&mut s, r#"{"jsonrpc":"2.0","id":8,"method":"tools/list"}"#);
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"snapshot"}}"#,
    );
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
    assert!(s.reads.calls.borrow().is_empty());
}

#[test]
fn unknown_methods_and_tools_are_json_rpc_errors() {
    let mut s = initialized();
    assert_eq!(
        one(
            &mut s,
            r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#
        ),
        json!({"jsonrpc": "2.0", "id": 3, "error": {"code": -32601, "message": "method not found: resources/list"}})
    );
    // The per-request versions' probe without its `_meta`: malformed (the spec:
    // a request missing a required field is -32602), so a client that speaks both
    // falls back to initialize on it.
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#,
    );
    assert_eq!(r["error"]["code"], INVALID_PARAMS, "{r}");
    assert_eq!(
        one(
            &mut s,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_everything","arguments":{}}}"#
        ),
        json!({"jsonrpc": "2.0", "id": 4, "error": {"code": -32602, "message": "unknown tool: delete_everything"}})
    );
    // An unknown notification is taken silently.
    assert!(
        session(
            &mut s,
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/whatever\"}\n"
        )
        .is_empty()
    );
}

#[test]
fn malformed_messages_are_protocol_errors() {
    let mut s = initialized();
    let cases = [
        ("{not json", Value::Null, PARSE_ERROR),
        ("[]", Value::Null, INVALID_REQUEST),
        (
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
            Value::Null,
            INVALID_REQUEST,
        ),
        ("17", Value::Null, INVALID_REQUEST),
        (
            r#"{"jsonrpc":"1.0","id":5,"method":"ping"}"#,
            json!(5),
            INVALID_REQUEST,
        ),
        (r#"{"jsonrpc":"2.0","id":5}"#, json!(5), INVALID_REQUEST),
        (
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            Value::Null,
            INVALID_REQUEST,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            Value::Null,
            INVALID_REQUEST,
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"ping","params":[]}"#,
            json!(5),
            INVALID_PARAMS,
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call"}"#,
            json!(5),
            INVALID_PARAMS,
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{}}"#,
            json!(5),
            INVALID_PARAMS,
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":3}}"#,
            json!(5),
            INVALID_PARAMS,
        ),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"snapshot","arguments":[]}}"#,
            json!(5),
            INVALID_PARAMS,
        ),
    ];
    for (line, id, code) in cases {
        let r = one(&mut s, line);
        assert_eq!(r["jsonrpc"], "2.0", "{line}: {r}");
        assert_eq!(r["id"], id, "{line}: {r}");
        assert_eq!(r["error"]["code"], code, "{line}: {r}");
        assert!(r["error"]["message"].is_string(), "{line}: {r}");
    }
    // A response from the client is not answered; a blank line is skipped.
    assert!(
        session(
            &mut s,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n\n  \r\n"
        )
        .is_empty()
    );
    assert!(s.reads.calls.borrow().is_empty());
}

#[test]
fn bad_tool_arguments_are_tool_errors_and_read_nothing() {
    let mut s = initialized();
    let cases = [
        ("work_item", "{}", "missing argument: id"),
        ("work_item", r#"{"id":7}"#, "id must be a string"),
        ("work_item", r#"{"id":"bad id"}"#, "not a ticket id"),
        ("work_item", r#"{"id":"-x"}"#, "not a ticket id"),
        (
            "work_item",
            r#"{"id":"A-1","cwd":"/"}"#,
            "unknown argument: cwd",
        ),
        ("context", "{}", "missing argument: pane"),
        ("context", r#"{"pane":"%3"}"#, "not a pane id"),
        ("context", r#"{"pane":"screen:1"}"#, "not a pane id"),
        ("context", r#"{"pane":"tmux:"}"#, "not a pane id"),
        ("context", r#"{"pane":"tmux:%3\u001b[2J"}"#, "not a pane id"),
        ("snapshot", r#"{"all":true}"#, "unknown argument: all"),
        ("needs_you", r#"{"x":1}"#, "unknown argument: x"),
    ];
    for (tool, args, why) in cases {
        let r = call(&mut s, tool, args);
        assert_eq!(r["isError"], true, "{tool} {args}: {r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(why), "{tool} {args}: {text}");
        assert_eq!(r["content"][0]["type"], "text");
    }
    assert!(s.reads.calls.borrow().is_empty(), "nothing was read");
    // Arguments may be left out for a tool that takes none.
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"snapshot"}}"#,
    );
    assert!(r["result"]["structuredContent"].is_object(), "{r}");
}

#[test]
fn a_failed_read_is_a_tool_error() {
    let mut s = initialized();
    assert_eq!(
        call(&mut s, "context", r#"{"pane":"tmux:%9"}"#),
        json!({
            "content": [{"type": "text", "text": "nothing known about tmux:%9"}],
            "isError": true,
        })
    );
}

#[test]
fn an_oversized_line_is_refused_and_the_next_served() {
    let mut s = initialized();
    let big = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"pad":"{}"}}}}"#,
        "x".repeat(MAX_LINE_BYTES)
    );
    let input = format!("{big}\n{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n");
    let out = session(&mut s, &input);
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[0]["id"], Value::Null);
    assert_eq!(out[0]["error"]["code"], INVALID_REQUEST);
    assert_eq!(out[1], json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
    // Exactly the cap is taken.
    let pad =
        MAX_LINE_BYTES - r#"{"jsonrpc":"2.0","id":3,"method":"ping","params":{"pad":""}}"#.len();
    let at_cap = format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"ping","params":{{"pad":"{}"}}}}"#,
        "x".repeat(pad)
    );
    assert_eq!(at_cap.len(), MAX_LINE_BYTES);
    assert_eq!(one(&mut s, &at_cap)["result"], json!({}));
}

#[test]
fn the_last_line_needs_no_newline_and_crlf_is_taken() {
    let mut s = server();
    let out = session(
        &mut s,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}",
    );
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(out[1]["id"], 2);
}

#[test]
fn the_tool_schemas_are_objects_with_their_required_arguments() {
    let tools = tools();
    let by = |n: &str| {
        tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(by("work_item")["inputSchema"]["required"], json!(["id"]));
    assert_eq!(by("context")["inputSchema"]["required"], json!(["pane"]));
    assert_eq!(by("snapshot")["inputSchema"]["properties"], json!({}));
    for t in tools.as_array().unwrap() {
        assert_eq!(
            t["inputSchema"]["additionalProperties"], false,
            "{}",
            t["name"]
        );
        assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
    }
}

// ── Push tools ─────────────────────────────────────────────────────────────────

const PUSH_TOOLS: [&str; 4] = ["post_status", "attach_link", "attach_check", "note"];

/// A server with the push tools of `kinds` on, in a tmux pane, `INIT`ialized.
fn pushing(kinds: &[McpPushKind]) -> Server<Canned> {
    let mut s =
        Server::new(Canned::default(), "tde", "0.0.1").with_push(kinds, Some("tmux:%3".into()));
    let _ = one(&mut s, INIT);
    s
}

fn listed(s: &mut Server<Canned>) -> Vec<Value> {
    let r = one(s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    r["result"]["tools"].as_array().unwrap().clone()
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools.iter().map(|t| t["name"].as_str().unwrap()).collect()
}

#[test]
fn by_default_no_push_tool_is_listed_and_every_call_is_refused() {
    let mut s = initialized();
    assert_eq!(
        names(&listed(&mut s)),
        ["snapshot", "needs_you", "work_item", "context"]
    );
    for tool in PUSH_TOOLS {
        let r = call(&mut s, tool, r#"{"text":"hi","phase":"idle"}"#);
        assert_eq!(r["isError"], true, "{tool}: {r}");
        assert!(
            r["content"][0]["text"].as_str().unwrap().contains("is off"),
            "{r}"
        );
    }
    assert!(s.reads.pushed.borrow().is_empty());
}

#[test]
fn allow_push_without_a_kind_lists_and_allows_nothing() {
    // `with_push` is given what the config allows: nothing.
    let mut s = pushing(&[]);
    assert_eq!(names(&listed(&mut s)).len(), 4);
    let r = call(&mut s, "note", r#"{"text":"hi"}"#);
    assert_eq!(r["isError"], true, "{r}");
    assert!(s.reads.pushed.borrow().is_empty());
}

#[test]
fn only_the_allowed_kinds_are_listed_and_callable() {
    let mut s = pushing(&[McpPushKind::Note, McpPushKind::Status]);
    let tools = listed(&mut s);
    assert_eq!(
        names(&tools),
        [
            "snapshot",
            "needs_you",
            "work_item",
            "context",
            "post_status",
            "note"
        ]
    );
    // The read tools keep their hint; a push tool claims none.
    for t in &tools {
        let push = PUSH_TOOLS.contains(&t["name"].as_str().unwrap());
        assert_eq!(t["annotations"]["readOnlyHint"], !push, "{t}");
        assert_eq!(t["inputSchema"]["additionalProperties"], false, "{t}");
    }
    // Unlisted, but called anyway: refused, nothing pushed.
    let r = call(
        &mut s,
        "attach_link",
        r#"{"target":{"type":"branch","name":"main"},"url":"https://example.com/"}"#,
    );
    assert_eq!(r["isError"], true, "{r}");
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("attach_link is off")
    );
    assert!(s.reads.pushed.borrow().is_empty());
    // A name that is no tool at all is still a protocol error.
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"work_item_push","arguments":{}}}"#,
    );
    assert_eq!(r["error"]["code"], INVALID_PARAMS, "{r}");
}

#[test]
fn each_allowed_kind_pushes_a_record_under_the_label() {
    let mut s = pushing(&McpPushKind::ALL);
    assert_eq!(names(&listed(&mut s)).len(), 8);
    let label = "mcp:test/tmux:%3";
    assert_eq!(s.source(), label);

    let r = call(
        &mut s,
        "post_status",
        r#"{"phase":"blocked","message":"may I?","session":"s1"}"#,
    );
    assert_eq!(
        r["structuredContent"],
        json!({"pushed": "post_status", "source": label})
    );
    call(
        &mut s,
        "attach_link",
        r#"{"target":{"type":"ticket","id":"ABC-1"},"url":"https://example.com/x","label":"PR"}"#,
    );
    call(
        &mut s,
        "attach_check",
        r#"{"name":"build","state":"failed","branch":"main"}"#,
    );
    call(&mut s, "note", r#"{"text":"half done"}"#);

    let pushed = s.reads.pushed.borrow();
    assert_eq!(pushed.len(), 4);
    assert!(pushed.iter().all(|(src, _)| src == label));
    let Record::AgentStatus(a) = &pushed[0].1 else {
        panic!("{:?}", pushed[0])
    };
    assert_eq!(
        (
            a.agent.as_str(),
            a.phase,
            a.message.as_deref(),
            a.pane.as_deref(),
            a.session.as_deref()
        ),
        (
            "test",
            AgentPhase::Blocked,
            Some("may I?"),
            Some("tmux:%3"),
            Some("s1")
        )
    );
    assert!(a.at > 1_700_000_000);
    let Record::Link(l) = &pushed[1].1 else {
        panic!()
    };
    assert_eq!(l.target, Target::Ticket { id: "ABC-1".into() });
    let Record::Check(c) = &pushed[2].1 else {
        panic!()
    };
    assert_eq!((c.name.as_str(), c.state), ("build", CheckStatus::Failed));
    assert!(c.at > 1_700_000_000);
    assert_eq!(pushed[3].1.kind(), tde_proto::ipc::PushKind::Note);
}

#[test]
fn the_agent_cannot_choose_its_source_or_what_it_is() {
    let mut s = pushing(&McpPushKind::ALL);
    for (tool, args) in [
        ("note", r#"{"text":"x","source":"ci"}"#),
        ("post_status", r#"{"phase":"idle","agent":"someone-else"}"#),
        ("post_status", r#"{"phase":"idle","pane":"tmux:%9"}"#),
        ("attach_check", r#"{"name":"b","state":"passed","at":1}"#),
    ] {
        let r = call(&mut s, tool, args);
        assert_eq!(r["isError"], true, "{tool} {args}: {r}");
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown argument")
        );
    }
    assert!(s.reads.pushed.borrow().is_empty());
}

#[test]
fn bad_arguments_are_tool_errors_and_push_nothing() {
    let mut s = pushing(&McpPushKind::ALL);
    for (tool, args, why) in [
        ("note", "{}", "missing argument: text"),
        ("note", r#"{"text":5}"#, "not a note"),
        (
            "post_status",
            r#"{"phase":"stalled"}"#,
            "not a agent_status",
        ),
        (
            "attach_check",
            r#"{"name":"b","state":"exploded"}"#,
            "not a check",
        ),
        (
            "attach_link",
            r#"{"target":{"type":"galaxy","id":"1"},"url":"https://example.com/"}"#,
            "not a link",
        ),
        (
            "note",
            r#"{"text":"x","target":{"type":"galaxy"}}"#,
            "not a note",
        ),
    ] {
        let r = call(&mut s, tool, args);
        assert_eq!(r["isError"], true, "{tool} {args}: {r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(why), "{tool} {args}: {text}");
    }
    assert!(s.reads.pushed.borrow().is_empty());
}

#[test]
fn a_refusal_by_the_daemon_is_shown_to_the_model() {
    let mut s = pushing(&McpPushKind::ALL);
    let r = call(&mut s, "note", r#"{"text":"refuse me"}"#);
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["content"][0]["text"], "the daemon refused it");
}

#[test]
fn the_label_is_a_valid_source_whatever_the_client_calls_itself() {
    use tde_daemon::validate::check_source;
    let label = push::source_label;
    assert_eq!(label(Some("claude"), Some("tmux:%3")), "mcp:claude/tmux:%3");
    assert_eq!(label(None, None), "mcp:unknown/none");
    assert_eq!(label(Some(""), Some("")), "mcp:unknown/none");
    assert_eq!(
        label(Some("Claude Code"), Some("rex:b 1")),
        "mcp:Claude_Code/rex:b_1"
    );
    assert_eq!(label(Some("é€\n$(x)"), None), "mcp:_____x_/none");
    // The same inputs, the same label.
    assert_eq!(label(Some("a"), Some("b")), label(Some("a"), Some("b")));
    let long = "a".repeat(500);
    for (agent, pane) in [
        (Some(long.as_str()), Some("tmux:%3")),
        (Some(long.as_str()), Some(long.as_str())),
        (Some("x"), Some(long.as_str())),
        (Some("\u{1f600}\u{1f600}\u{1f600}"), Some("zellij:12")),
        (Some("-"), Some("%")),
    ] {
        let l = label(agent, pane);
        assert!(l.len() <= 64, "{l}");
        check_source(&l).unwrap_or_else(|f| panic!("{l}: {f}"));
        assert!(l.starts_with("mcp:") && l.contains('/'), "{l}");
    }
    // The pane survives a long agent name: it is what tells two agents apart.
    assert!(label(Some(long.as_str()), Some("tmux:%3")).ends_with("/tmux:%3"));
    assert_eq!(label(Some(long.as_str()), Some(long.as_str())).len(), 64);
}

#[test]
fn a_cut_part_keeps_a_hash_of_the_whole_so_labels_do_not_collide() {
    use tde_daemon::validate::check_source;
    let label = push::source_label;
    let prefix = format!("tmux:%{}", "9".repeat(60));
    let (a, b) = (format!("{prefix}1"), format!("{prefix}2"));
    assert_eq!(a[..40], b[..40], "the same 40 bytes");
    let (la, lb) = (
        label(Some("claude"), Some(&a)),
        label(Some("claude"), Some(&b)),
    );
    assert_ne!(la, lb);
    // The same agents with the same long names are the same label, run to run.
    assert_eq!(la, label(Some("claude"), Some(&a)));
    // The hash is fixed: it must not change from one release to the next.
    assert_eq!(la, "mcp:claude/tmux:%999999999999999999999999999-874ad9");
    // The same for a long agent name.
    let (x, y) = ("x".repeat(80) + "1", "x".repeat(80) + "2");
    let (lx, ly) = (
        label(Some(&x), Some("tmux:%3")),
        label(Some(&y), Some("tmux:%3")),
    );
    assert_ne!(lx, ly);
    for l in [&la, &lb, &lx, &ly] {
        assert!(l.len() <= 64, "{l}");
        check_source(l).unwrap_or_else(|f| panic!("{l}: {f}"));
    }
    // Both parts cut: still in 64 bytes, still told apart.
    let (l1, l2) = (label(Some(&x), Some(&a)), label(Some(&y), Some(&b)));
    assert_ne!(l1, l2);
    assert!(l1.len() <= 64 && check_source(&l1).is_ok(), "{l1}");
    // A part that fits, even exactly, is not changed: no hash.
    let exact = "p".repeat(40);
    assert_eq!(
        label(Some("claude"), Some(&exact)),
        format!("mcp:claude/{exact}")
    );
}

#[test]
fn the_label_follows_the_client_that_initialized() {
    let mut s = Server::new(Canned::default(), "tde", "0.0.1").with_push(&McpPushKind::ALL, None);
    assert_eq!(s.source(), "mcp:unknown/none");
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"My Agent!"}}}"#,
    );
    assert_eq!(s.source(), "mcp:My_Agent_/none");
    assert!(
        r["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("mcp:My_Agent_/none")
    );
    // Without a pane, a status carries none.
    let _ = one(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    call(&mut s, "post_status", r#"{"phase":"done"}"#);
    let pushed = s.reads.pushed.borrow();
    let Record::AgentStatus(a) = &pushed[0].1 else {
        panic!()
    };
    assert_eq!((a.agent.as_str(), a.pane.as_deref()), ("My_Agent_", None));
}

// ── 2026-07-28: no handshake, the version on every request ─────────────────────

/// `_meta` of a 2026-07-28 request from a client named `name`.
fn meta_of(version: &str, name: &str) -> String {
    format!(
        r#"{{"io.modelcontextprotocol/protocolVersion":"{version}","io.modelcontextprotocol/clientInfo":{{"name":"{name}","version":"1"}},"io.modelcontextprotocol/clientCapabilities":{{}}}}"#
    )
}

/// What every 2026-07-28 result carries in `_meta`.
fn server_info() -> Value {
    json!({"io.modelcontextprotocol/serverInfo": {"name": "tde", "version": "0.0.1"}})
}

#[test]
fn modern_discover_then_list_then_call_with_no_initialize() {
    let mut s = server();
    let m = meta_of("2026-07-28", "test");
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":"discover-1","method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    let result = &r["result"];
    assert_eq!(r["id"], "discover-1", "{r}");
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(
        result["capabilities"],
        json!({"tools": {"listChanged": false}})
    );
    assert_eq!(result["_meta"], server_info());
    assert_eq!(
        (result["ttlMs"].clone(), result["cacheScope"].clone()),
        (json!(0), json!("private"))
    );
    assert!(
        result["instructions"]
            .as_str()
            .unwrap()
            .contains("needs_you")
    );
    assert!(result.get("protocolVersion").is_none(), "{r}");

    // No discovery needed: a fresh process takes tools/list straight away.
    let mut s = server();
    let r = one(
        &mut s,
        &format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{"_meta":{m}}}}}"#),
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    assert_eq!(r["result"]["_meta"], server_info());
    assert_eq!(r["result"]["ttlMs"], 0);
    assert_eq!(r["result"]["cacheScope"], "private");
    assert_eq!(
        names(r["result"]["tools"].as_array().unwrap()),
        ["snapshot", "needs_you", "work_item", "context"]
    );
    assert_eq!(
        r["result"]["tools"],
        tools(),
        "the same tools as every revision"
    );

    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"work_item","arguments":{{"id":"ABC-1"}},"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(
        r,
        json!({"jsonrpc": "2.0", "id": 3, "result": {
            "resultType": "complete",
            "_meta": server_info(),
            "content": [{"type": "text", "text": "{\n  \"item\": {\n    \"id\": \"ABC-1\",\n    \"title\": \"Fix it\"\n  }\n}"}],
            "structuredContent": {"item": {"id": "ABC-1", "title": "Fix it"}},
        }})
    );
    // A tool fault is a tool result here too.
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"context","arguments":{{"pane":"tmux:%9"}},"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(r["result"]["resultType"], "complete");
    assert_eq!(
        *s.reads.calls.borrow(),
        ["work_item ABC-1", "context tmux:%9"]
    );
}

#[test]
fn modern_unsupported_version_names_the_supported_ones() {
    let mut s = server();
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{"_meta":{}}}}}"#,
            meta_of("1900-01-01", "test")
        ),
    );
    assert_eq!(
        r,
        json!({"jsonrpc": "2.0", "id": 1, "error": {
            "code": -32022,
            "message": "Unsupported protocol version",
            "data": {"supported": ["2026-07-28"], "requested": "1900-01-01"},
        }})
    );
    // An initialization-based version on a request is not a per-request version.
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{{"_meta":{}}}}}"#,
            meta_of("2025-11-25", "test")
        ),
    );
    assert_eq!(r["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION, "{r}");
    assert_eq!(r["error"]["data"]["requested"], "2025-11-25");
    // The client retries with a version it was offered.
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{{"_meta":{}}}}}"#,
            meta_of("2026-07-28", "test")
        ),
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    assert!(s.reads.calls.borrow().is_empty());
}

#[test]
fn modern_requests_without_their_version_or_capabilities_are_invalid_params() {
    let mut s = server();
    let m = meta_of("2026-07-28", "test");
    let _ = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    // No `_meta` at all: nothing is remembered from the request before, so this is
    // a request of the handshake style, and no initialize has run.
    let r = one(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
    let cases = [
        // No version: every request carries its own, nothing is remembered.
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/clientInfo":{"name":"x"}}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":20260728,"io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        // No capabilities, or not an object.
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"snapshot","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":[]}}}"#,
    ];
    for line in cases {
        let r = one(&mut s, line);
        assert_eq!(r["error"]["code"], INVALID_PARAMS, "{line} -> {r}");
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("io.modelcontextprotocol/"),
            "{r}"
        );
    }
    // ping is gone in 2026-07-28; an unknown method stays an unknown method.
    for method in ["ping", "resources/list"] {
        let r = one(
            &mut s,
            &format!(r#"{{"jsonrpc":"2.0","id":3,"method":"{method}","params":{{"_meta":{m}}}}}"#),
        );
        assert_eq!(
            r["error"],
            json!({"code": -32601, "message": format!("method not found: {method}")}),
            "{r}"
        );
    }
    // A notification is taken without a reply, as before.
    assert!(session(&mut s, "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":2}}\n").is_empty());
    assert!(s.reads.calls.borrow().is_empty());
}

#[test]
fn legacy_then_modern_each_request_is_served_in_its_own_style() {
    // initialize first: a later per-request version is served statelessly, not
    // refused with the negotiated version.
    let mut s = initialized();
    let m = meta_of("2026-07-28", "test");
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(
        r["result"]["supportedVersions"],
        json!(["2026-07-28"]),
        "{r}"
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    let r = one(
        &mut s,
        &format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{"_meta":{m}}}}}"#),
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    assert_eq!(r["result"]["_meta"], server_info());
    assert_eq!(r["result"]["tools"], tools());
    // A per-request version this server does not speak names the per-request ones,
    // never the version initialize negotiated.
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{{"_meta":{}}}}}"#,
            meta_of("1900-01-01", "test")
        ),
    );
    assert_eq!(
        r["error"],
        json!({"code": -32022, "message": "Unsupported protocol version",
               "data": {"supported": ["2026-07-28"], "requested": "1900-01-01"}}),
        "{r}"
    );
    // The handshake session goes on as it was: legacy results, legacy shape.
    let r = one(&mut s, r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#);
    assert!(
        r["result"].get("resultType").is_none(),
        "legacy results unchanged: {r}"
    );
    assert_eq!(r["result"]["tools"], tools());
    let r = call(&mut s, "work_item", r#"{"id":"ABC-1"}"#);
    assert!(r.get("resultType").is_none(), "{r}");
    assert_eq!(r["structuredContent"]["item"]["id"], "ABC-1");
    assert_eq!(
        one(&mut s, r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#),
        json!({"jsonrpc": "2.0", "id": 5, "result": {}})
    );
    // A second initialize is still refused: the handshake runs once.
    let r = one(&mut s, INIT);
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
}

#[test]
fn modern_then_legacy_initialize_is_answered_by_the_handshake() {
    // Per-request first: a later initialize is answered as in a fresh process, and
    // both styles go on being served.
    let mut s = server();
    let m = meta_of("2026-07-28", "test");
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    // Without initialize, a request with no version of its own has none: refused.
    let r = one(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    assert_eq!(r["error"]["code"], INVALID_REQUEST, "{r}");
    let r = one(&mut s, INIT);
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18", "{r}");
    assert_eq!(
        r["result"]["serverInfo"],
        json!({"name": "tde", "version": "0.0.1"})
    );
    let r = one(&mut s, r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#);
    assert!(r["result"].get("resultType").is_none(), "{r}");
    assert_eq!(r["result"]["tools"], tools());
    let r = one(
        &mut s,
        &format!(r#"{{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{{"_meta":{m}}}}}"#),
    );
    assert_eq!(r["result"]["resultType"], "complete", "{r}");

    // An initialize that also carries a per-request version is still a handshake.
    let mut s = server();
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25","capabilities":{{}},"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25", "{r}");

    // Neither yet: a request of neither style decides nothing (ping answers,
    // server/discover without its `_meta` is invalid params), and either style can
    // still begin.
    let mut s = server();
    assert_eq!(
        one(&mut s, r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}})
    );
    for line in [
        r#"{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"server/discover"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"server/discover","params":{"_meta":{}}}"#,
    ] {
        let r = one(&mut s, line);
        assert_eq!(r["error"]["code"], INVALID_PARAMS, "{line} -> {r}");
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("io.modelcontextprotocol/protocolVersion"),
            "{r}"
        );
    }
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    assert_eq!(
        r["result"]["supportedVersions"],
        json!(["2026-07-28"]),
        "{r}"
    );
    assert!(s.reads.calls.borrow().is_empty());
}

#[test]
fn a_hostile_client_name_on_a_request_is_cleaned_like_initializes() {
    use tde_daemon::validate::check_source;
    let hostile = format!(
        "evil\u{7}\n\u{1b}[31m$(rm -rf ~)\u{0}{}",
        "x".repeat(100_000)
    );
    let meta = json!({
        META_PROTOCOL_VERSION: "2026-07-28",
        META_CLIENT_CAPABILITIES: {},
        META_CLIENT_INFO: {"name": hostile, "version": "1"},
    });
    let mut s = Server::new(Canned::default(), "tde", "0.0.1")
        .with_push(&McpPushKind::ALL, Some("tmux:%3".into()));
    for (id, (name, args)) in [
        ("note", json!({"text": "hi"})),
        ("post_status", json!({"phase": "done"})),
    ]
    .into_iter()
    .enumerate()
    {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                          "params": {"name": name, "arguments": args, "_meta": meta}});
        let r = one(&mut s, &line.to_string());
        assert_eq!(r["result"]["resultType"], "complete", "{r}");
        assert!(r["result"].get("isError").is_none(), "{r}");
    }
    let line = json!({"jsonrpc": "2.0", "id": 9, "method": "server/discover",
                      "params": {"_meta": meta}});
    let instructions = one(&mut s, &line.to_string())["result"]["instructions"]
        .as_str()
        .unwrap()
        .to_owned();

    // The same name through initialize, on a fresh process.
    let mut legacy = Server::new(Canned::default(), "tde", "0.0.1")
        .with_push(&McpPushKind::ALL, Some("tmux:%3".into()));
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                      "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                                 "clientInfo": {"name": hostile, "version": "1"}}});
    let _ = one(&mut legacy, &init.to_string());
    let expected = legacy.source();

    let pushed = s.reads.pushed.borrow();
    assert_eq!(pushed.len(), 2);
    for (source, _) in pushed.iter() {
        assert_eq!(*source, expected, "the same label as through initialize");
        assert!(source.len() <= 64, "{source}");
        check_source(source).unwrap_or_else(|f| panic!("{source}: {f}"));
        assert!(!source.chars().any(char::is_control), "{source:?}");
        assert!(source.ends_with("/tmux:%3"), "{source}");
    }
    let Record::AgentStatus(a) = &pushed[1].1 else {
        panic!("{:?}", pushed[1].1)
    };
    assert_eq!(a.agent, push::source_agent(Some(&hostile)));
    assert!(a.agent.len() <= 32, "{}", a.agent);
    assert!(!a.agent.chars().any(char::is_control), "{:?}", a.agent);
    assert!(instructions.contains(&expected), "{instructions}");
    assert!(
        !instructions.chars().any(char::is_control),
        "{instructions:?}"
    );
}

#[test]
fn modern_pushes_are_gated_and_labeled_by_the_requests_client() {
    let mut s = Server::new(Canned::default(), "tde", "0.0.1")
        .with_push(&[McpPushKind::Note], Some("tmux:%3".into()));
    let call = |s: &mut Server<Canned>, name: &str, args: &str, meta: &str| {
        one(
            s,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{args},"_meta":{meta}}}}}"#
            ),
        )["result"]
            .clone()
    };
    let m = meta_of("2026-07-28", "My Agent!");
    let r = one(
        &mut s,
        &format!(
            r#"{{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{{"_meta":{m}}}}}"#
        ),
    );
    assert!(
        r["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("mcp:My_Agent_/tmux:%3"),
        "{r}"
    );
    let r = one(
        &mut s,
        &format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{"_meta":{m}}}}}"#),
    );
    assert_eq!(
        names(r["result"]["tools"].as_array().unwrap()),
        ["snapshot", "needs_you", "work_item", "context", "note"]
    );

    let r = call(&mut s, "note", r#"{"text":"hi"}"#, &m);
    assert_eq!(
        r["structuredContent"],
        json!({"pushed": "note", "source": "mcp:My_Agent_/tmux:%3"}),
        "{r}"
    );
    assert_eq!(r["resultType"], "complete");
    // Off kinds are refused as under every revision.
    let r = call(&mut s, "post_status", r#"{"phase":"done"}"#, &m);
    assert_eq!(r["isError"], true, "{r}");
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("post_status is off")
    );
    // No clientInfo on the request: unknown, never the name of an earlier request.
    let bare = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
    let r = call(&mut s, "note", r#"{"text":"again"}"#, bare);
    assert_eq!(
        r["structuredContent"]["source"], "mcp:unknown/tmux:%3",
        "{r}"
    );
    let pushed = s.reads.pushed.borrow();
    let sources: Vec<&str> = pushed.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(sources, ["mcp:My_Agent_/tmux:%3", "mcp:unknown/tmux:%3"]);
}
