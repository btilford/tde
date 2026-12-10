//! `tde mcp` end to end over stdin and stdout: against a scratch daemon, and with
//! none (direct reads).
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tde_daemon::lock_path;

/// Short paths: the socket's has to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("mcp-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A ticket source that logs who ran it, for which id and where.
const SOURCE: &str = r#"#!/bin/sh
printf '%s %s %s\n' "$PPID" "$1" "$(pwd)" >> "$FAKE_DIR/tickets.log"
printf '{"id": "%s", "title": "Counted %s"}\n' "$1" "$1"
"#;

/// A config with [`SOURCE`] as its one ticket source.
fn with_source(dir: &Path) {
    let p = dir.join("counted.sh");
    fs::write(&p, SOURCE).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        dir.join("config.yaml"),
        format!(
            "tickets:\n  sources:\n    - name: counted\n      command: {}\n      args: []\n      cache_ttl: 10m\n",
            p.display()
        ),
    )
    .unwrap();
}

/// The source runs so far, as (parent pid, id, directory).
fn runs(dir: &Path) -> Vec<(u32, String, PathBuf)> {
    fs::read_to_string(dir.join("tickets.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let mut f = l.splitn(3, ' ');
            (
                f.next().unwrap().parse().unwrap(),
                f.next().unwrap().to_owned(),
                PathBuf::from(f.next().unwrap()),
            )
        })
        .collect()
}

/// `tde` on the scratch environment of `dir`: no mux, no git, no agent.
fn tde(dir: &Path, args: &[&str]) -> Command {
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_tde"));
    c.arg("--config")
        .arg(dir.join("config.yaml"))
        .args(args)
        .env("HOME", dir)
        .env("FAKE_DIR", dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("PATH", &empty)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("ZELLIJ")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn run_with(mut c: Command, stdin: &str) -> (u32, Output) {
    let mut child = c.spawn().unwrap();
    let pid = child.id();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    (pid, child.wait_with_output().unwrap())
}

/// One MCP session: `initialize`, `notifications/initialized`, then one `tools/call`
/// per `(tool, arguments)`, ids from 2. The pid of `tde mcp`, and the responses by
/// id (1 is `initialize`'s).
fn session(dir: &Path, flags: &[&str], cwd: &Path, calls: &[(&str, Value)]) -> (u32, Vec<Value>) {
    let mut lines = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"},
        }}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (i, (tool, args)) in calls.iter().enumerate() {
        lines.push(
            json!({"jsonrpc": "2.0", "id": i + 2, "method": "tools/call", "params": {
                "name": tool, "arguments": args,
            }}),
        );
    }
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let mut args = vec!["mcp"];
    args.extend_from_slice(flags);
    let mut c = tde(dir, &args);
    c.current_dir(cwd);
    let (pid, o) = run_with(c, &input);
    let stdout = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // stdout is protocol only: every line one JSON-RPC response.
    let out: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out.len(), calls.len() + 1, "{stdout}");
    for (i, r) in out.iter().enumerate() {
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], i + 1, "in order: {r}");
    }
    assert_eq!(out[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(out[0]["result"]["serverInfo"]["name"], "tde");
    (pid, out)
}

/// Stops the daemon a test started, however the test ends.
struct Daemon(PathBuf);

impl Daemon {
    fn pid(&self) -> u32 {
        fs::read_to_string(lock_path(&self.0))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(s) = fs::read_to_string(lock_path(&self.0))
            && let Ok(pid) = s.trim().parse()
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
    }
}

fn structured(r: &Value) -> &Value {
    assert!(r["result"].get("isError").is_none(), "{r}");
    &r["result"]["structuredContent"]
}

fn tool_error(r: &Value) -> &str {
    assert_eq!(r["result"]["isError"], true, "{r}");
    r["result"]["content"][0]["text"].as_str().unwrap()
}

#[test]
fn with_no_daemon_every_tool_reads_directly_and_none_is_started() {
    let dir = scratch("direct");
    with_source(&dir);
    let here = dir.join("here");
    fs::create_dir_all(&here).unwrap();
    let socket = dir.join("rt").join("tde").join("tde.sock");

    let (pid, out) = session(
        &dir,
        &[],
        &here,
        &[
            ("snapshot", json!({})),
            ("needs_you", json!({})),
            ("work_item", json!({"id": "PROJ-1"})),
            ("context", json!({"pane": "tmux:%1"})),
            ("context", json!({"pane": "not-a-pane"})),
            ("work_item", json!({"id": "bad id"})),
        ],
    );
    let snap = structured(&out[1]);
    assert!(snap["items"].is_array(), "{snap}");
    assert_eq!(snap["version"], 1);
    assert_eq!(structured(&out[2]), &json!({"agents": []}));
    assert_eq!(structured(&out[3])["item"]["title"], "Counted PROJ-1");
    assert_eq!(
        runs(&dir),
        [(pid, "PROJ-1".to_owned(), here)],
        "the source ran in tde mcp itself, in its directory"
    );
    assert!(
        tool_error(&out[4]).contains("nothing known about tmux:%1"),
        "{}",
        out[4]
    );
    assert!(tool_error(&out[5]).contains("not a pane id"));
    assert!(tool_error(&out[6]).contains("not a ticket id"));
    assert!(!socket.exists(), "tde mcp starts no daemon");
}

#[test]
fn with_a_daemon_the_tools_answer_from_it() {
    let dir = scratch("daemon");
    with_source(&dir);
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // Records only the daemon holds: direct reads never see them.
    let (_, o) = run_with(
        tde(&dir, &["push", "note", "--source", "ci-watch"]),
        r#"{"text":"deploying","target":{"type":"pane","id":"tmux:%1"}}"#,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (_, o) = run_with(
        tde(&dir, &["push", "work_item", "--source", "sync"]),
        r#"{"id":"ABC-1","title":"From a script"}"#,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let here = dir.join("here");
    fs::create_dir_all(&here).unwrap();

    let (_, out) = session(
        &dir,
        &[],
        &here,
        &[
            ("context", json!({"pane": "tmux:%1"})),
            ("work_item", json!({"id": "ABC-1"})),
            // Not fetched yet: pending in the daemon until its source runs there.
            ("work_item", json!({"id": "PROJ-2"})),
            ("needs_you", json!({})),
            ("snapshot", json!({})),
            ("context", json!({"pane": "tmux:%9"})),
        ],
    );
    let ctx = structured(&out[1]);
    assert_eq!(ctx["pane"], "tmux:%1");
    assert_eq!(ctx["notes"][0]["text"], "deploying");
    assert!(ctx.get("type").is_none(), "no wire tag: {ctx}");
    assert_eq!(
        structured(&out[2])["item"]["title"],
        "From a script",
        "the pushed ticket"
    );
    assert_eq!(structured(&out[3])["item"]["title"], "Counted PROJ-2");
    // The daemon also asked its source about the pushed ABC-1 (the two merge).
    let runs = runs(&dir);
    assert!(
        runs.iter()
            .all(|(p, _, d)| *p == daemon.pid() && *d == here),
        "every source run in the daemon, in tde mcp's directory: {runs:?}"
    );
    assert_eq!(
        runs.iter().filter(|r| r.1 == "PROJ-2").count(),
        1,
        "PROJ-2 fetched once: {runs:?}"
    );
    assert_eq!(structured(&out[4]), &json!({"agents": []}));
    assert!(structured(&out[5])["items"].is_array());
    assert!(tool_error(&out[6]).contains("nothing known about tmux:%9"));

    // --no-daemon reads directly: the pushed note is not there.
    let (_, out) = session(
        &dir,
        &["--no-daemon"],
        &here,
        &[("context", json!({"pane": "tmux:%1"}))],
    );
    assert!(tool_error(&out[1]).contains("nothing known about tmux:%1"));
}

#[test]
fn protocol_errors_do_not_end_the_session() {
    let dir = scratch("proto");
    fs::write(dir.join("config.yaml"), "").unwrap();
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        "{oops",
        format_args!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"ping","params":{{"pad":"{}"}}}}"#,
            "x".repeat(300 * 1024)
        ),
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
    );
    let (_, o) = run_with(tde(&dir, &["mcp", "--no-daemon"]), &input);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out: Vec<Value> = String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out.len(), 4, "{out:?}");
    assert_eq!(out[0]["error"]["code"], -32600, "not initialized");
    assert_eq!(out[1]["error"]["code"], -32700);
    assert_eq!(out[2]["error"]["code"], -32600, "too long");
    assert_eq!(out[3], json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
}
