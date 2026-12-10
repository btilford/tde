//! Protocol round trips, with literal JSON on both sides.
#![allow(clippy::unwrap_used)]

use std::cell::RefCell;

use serde_json::{Value, json};

use super::*;

/// Canned answers, and the arguments each read was called with.
#[derive(Default)]
struct Canned {
    calls: RefCell<Vec<String>>,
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
    // The per-request versions' probe: unknown here, so a client that speaks both
    // falls back to initialize.
    let r = one(
        &mut s,
        r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#,
    );
    assert_eq!(r["error"]["code"], METHOD_NOT_FOUND, "{r}");
    assert_eq!(
        one(
            &mut s,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"post_status","arguments":{}}}"#
        ),
        json!({"jsonrpc": "2.0", "id": 4, "error": {"code": -32602, "message": "unknown tool: post_status"}})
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
