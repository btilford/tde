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

/// The pane the sessions below claim to run in.
const FAKE_PANE: &str = "%7";

/// The source every push of these sessions is labeled with: the client is `e2e`.
const LABEL: &str = "mcp:e2e/tmux:%7";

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
        .env_remove("TDE_SOCKET")
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("PATH", &empty)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_PANE_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn run_with(mut c: Command, stdin: &str) -> (u32, Output) {
    let mut child = c.spawn().unwrap();
    let pid = child.id();
    // Written from its own thread while the output is read: a long session's
    // replies fill the stdout pipe before the last request is written, and a
    // writer that waits for both blocks both.
    let mut input = child.stdin.take().unwrap();
    let stdin = stdin.to_owned();
    let writer = std::thread::spawn(move || input.write_all(stdin.as_bytes()));
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    (pid, out)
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
    // The pane a push is labeled with: a fake, never the real one.
    c.current_dir(cwd).env("TMUX_PANE", FAKE_PANE);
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

// ── Push tools ─────────────────────────────────────────────────────────────────

/// A config that allows `kinds`, or (`None`) has no `mcp:` section at all.
fn with_push(dir: &Path, kinds: Option<&str>) {
    let text = kinds.map_or(String::new(), |k| {
        format!("mcp:\n  allow_push: true\n  push_kinds: {k}\n")
    });
    fs::write(dir.join("config.yaml"), text).unwrap();
}

fn tool_names(dir: &Path, flags: &[&str]) -> Vec<String> {
    let mut args = vec!["mcp"];
    args.extend_from_slice(flags);
    let input = format!(
        "{}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    );
    let mut c = tde(dir, &args);
    c.env("TMUX_PANE", FAKE_PANE);
    let (_, o) = run_with(c, &input);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out: Vec<Value> = String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    out[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// One call of each push tool.
fn all_pushes() -> Vec<(&'static str, Value)> {
    vec![
        ("post_status", json!({"phase": "working"})),
        (
            "attach_link",
            json!({"target": {"type": "pane", "id": "tmux:%7"}, "url": "https://example.com/pr/1"}),
        ),
        (
            "attach_check",
            json!({"name": "build", "state": "passed", "branch": "main"}),
        ),
        (
            "note",
            json!({"text": "halfway", "target": {"type": "pane", "id": "tmux:%7"}}),
        ),
    ]
}

/// How many records `source` has in the daemon at `socket`, by forgetting them.
fn forget(socket: &Path, source: &str) -> u64 {
    use tde_proto::ipc::{Op, Reply};
    let mut c = tde_daemon::Client::connect(socket, "mcp-test").unwrap();
    match c
        .call(Op::Forget {
            source: source.to_owned(),
            kind: None,
        })
        .unwrap()
    {
        Reply::Forgotten { removed } => u64::from(removed),
        other => panic!("{other:?}"),
    }
}

#[test]
fn by_default_no_push_tool_is_listed_and_a_call_pushes_nothing() {
    let dir = scratch("push-off");
    let socket = dir.join("rt").join("tde").join("tde.sock");
    // No `mcp:` section at all, then `allow_push` with no kind.
    for config in [None, Some("[]")] {
        with_push(&dir, config);
        assert_eq!(
            tool_names(&dir, &[]),
            ["snapshot", "needs_you", "work_item", "context"]
        );
        let (_, out) = session(
            &dir,
            &[],
            &dir,
            &[
                ("note", json!({"text": "hi"})),
                ("post_status", json!({"phase": "idle"})),
            ],
        );
        for r in &out[1..] {
            assert!(tool_error(r).contains("is off"), "{r}");
        }
    }
    fs::write(
        dir.join("config.yaml"),
        "mcp:\n  push_kinds: [note, status, link, check]\n",
    )
    .unwrap();
    assert_eq!(tool_names(&dir, &[]).len(), 4, "a kind without allow_push");
    assert!(!socket.exists(), "a refused push starts no daemon");
    assert!(!dir.join("state").exists(), "and queues nothing");
}

#[test]
fn only_the_allowed_kinds_are_offered() {
    let dir = scratch("push-some");
    with_push(&dir, Some("[note, check]"));
    assert_eq!(
        tool_names(&dir, &["--no-daemon"]),
        [
            "snapshot",
            "needs_you",
            "work_item",
            "context",
            "attach_check",
            "note"
        ]
    );
    let (_, out) = session(
        &dir,
        &["--no-daemon"],
        &dir,
        &[("post_status", json!({"phase": "idle"}))],
    );
    assert!(tool_error(&out[1]).contains("post_status is off"));
}

#[test]
fn every_allowed_kind_pushes_under_the_label_and_forget_clears_it() {
    let dir = scratch("push-on");
    with_push(&dir, Some("[status, link, check, note]"));
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let _daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    let (_, out) = session(&dir, &[], &dir, &all_pushes());
    for r in &out[1..] {
        assert_eq!(structured(r)["source"], LABEL, "{r}");
    }

    // Read back through the daemon's `get`: all of it is there, for the pane.
    let (_, out) = session(&dir, &[], &dir, &[("context", json!({"pane": "tmux:%7"}))]);
    let ctx = structured(&out[1]);
    assert_eq!(ctx["agent"]["agent"], "e2e");
    assert_eq!(ctx["agent"]["phase"], "working");
    assert_eq!(ctx["links"][0]["url"], "https://example.com/pr/1");
    assert_eq!(ctx["notes"][0]["text"], "halfway");

    // The source is exactly the label: another name has nothing, the label has the
    // four records, and once forgotten they are gone.
    assert_eq!(forget(&socket, "mcp:e2e/tmux:%8"), 0);
    assert_eq!(forget(&socket, LABEL), 4);
    let (_, out) = session(&dir, &[], &dir, &[("context", json!({"pane": "tmux:%7"}))]);
    assert!(
        tool_error(&out[1]).contains("nothing known about tmux:%7"),
        "{}",
        out[1]
    );
}

#[test]
fn a_push_the_daemon_refuses_is_a_tool_error_and_is_not_queued() {
    let dir = scratch("push-refused");
    with_push(&dir, Some("[link, note]"));
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let _daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (_, out) = session(
        &dir,
        &[],
        &dir,
        &[
            // A link is data: only http and https are taken, never opened or run.
            (
                "attach_link",
                json!({"target": {"type": "pane", "id": "tmux:%7"}, "url": "file:///etc/passwd"}),
            ),
            ("note", json!({"text": "x", "source": "ci-watch"})),
        ],
    );
    assert_eq!(out[1]["result"]["isError"], true, "{}", out[1]);
    assert!(tool_error(&out[2]).contains("unknown argument: source"));
    assert_eq!(forget(&socket, LABEL), 0);
}

#[test]
fn without_a_daemon_a_push_is_queued_for_the_one_that_runs_later() {
    let dir = scratch("push-queue");
    with_push(&dir, Some("[note]"));
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let (_, out) = session(
        &dir,
        &["--no-daemon"],
        &dir,
        &[(
            "note",
            json!({"text": "later", "target": {"type": "pane", "id": "tmux:%7"}}),
        )],
    );
    assert_eq!(structured(&out[1])["source"], LABEL);
    assert!(!socket.exists(), "--no-daemon starts no daemon");

    // The daemon takes the queue when it runs, and the note is the label's.
    let _daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let mut removed = 0;
    for _ in 0..100 {
        removed = forget(&socket, LABEL);
        if removed > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(removed, 1, "the queued note was taken under the label");
}

#[test]
fn one_session_pushes_on_one_connection_so_the_rate_limit_applies() {
    let dir = scratch("push-rate");
    with_push(&dir, Some("[note]"));
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let _daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    // More than the daemon's 50 a second, back to back, in one session.
    let calls: Vec<(&str, Value)> = (0..400)
        .map(|i| {
            (
                "note",
                json!({"text": format!("n{i}"), "target": {"type": "pane", "id": "tmux:%7"}}),
            )
        })
        .collect();
    let (_, out) = session(&dir, &[], &dir, &calls);
    let refused: Vec<&Value> = out[1..]
        .iter()
        .filter(|r| r["result"]["isError"] == true)
        .collect();
    assert!(
        !refused.is_empty(),
        "a connection per push never meets the limit"
    );
    for r in &refused {
        assert!(tool_error(r).contains("pushes a second"), "{r}");
    }
    assert!(forget(&socket, LABEL) > 0);
}

#[test]
fn a_session_pushes_again_after_its_daemon_is_restarted() {
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    let dir = scratch("push-restart");
    with_push(&dir, Some("[note]"));
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let daemon = Daemon(socket.clone());
    let o = tde(&dir, &["daemon", "--ensure"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let first = daemon.pid();

    let mut c = tde(&dir, &["mcp"]);
    c.current_dir(&dir).env("TMUX_PANE", FAKE_PANE);
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |v: Value| -> Value {
        writeln!(stdin, "{v}").unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let note = |id: u32, text: &str| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": "note",
            "arguments": {"text": text, "target": {"type": "pane", "id": "tmux:%7"}},
        }})
    };
    let init = ask(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"},
        }}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "tde");
    let r = ask(note(2, "before"));
    assert!(r["result"].get("isError").is_none(), "{r}");

    // The daemon goes away; the session's connection is now stale.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(first).unwrap()),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(first).unwrap()),
        None,
    )
    .is_ok()
    {
        assert!(Instant::now() < deadline, "the daemon did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }

    // The same session pushes again: a new connection, to a daemon it starts.
    let r = ask(note(3, "after"));
    assert!(r["result"].get("isError").is_none(), "{r}");
    assert_eq!(structured(&r)["source"], LABEL);
    let second = daemon.pid();
    assert_ne!(second, first, "a new daemon took the push");
    assert_eq!(
        forget(&socket, LABEL),
        1,
        "the push landed, once, in the new daemon"
    );
    drop(stdin);
    let _ = child.wait();
}

// ── 2026-07-28 ─────────────────────────────────────────────────────────────────

#[test]
fn a_2026_07_28_session_discovers_lists_and_calls_with_no_initialize() {
    let dir = scratch("modern");
    with_source(&dir);
    // The ticket source, and the note push.
    let mut config = fs::read_to_string(dir.join("config.yaml")).unwrap();
    config.push_str("mcp:\n  allow_push: true\n  push_kinds: [note]\n");
    fs::write(dir.join("config.yaml"), config).unwrap();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "e2e", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "name": "work_item", "arguments": {"id": "PROJ-2"}, "_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "note", "arguments": {"text": "hi"}, "_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list", "params": {"_meta": {
            "io.modelcontextprotocol/protocolVersion": "1900-01-01",
            "io.modelcontextprotocol/clientCapabilities": {}}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"}}}),
    ];
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let mut c = tde(&dir, &["mcp", "--no-daemon"]);
    c.current_dir(&dir).env("TMUX_PANE", FAKE_PANE);
    let (_, o) = run_with(c, &input);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let stdout = String::from_utf8(o.stdout).unwrap();
    let out: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out.len(), lines.len(), "{stdout}");
    for (i, r) in out.iter().enumerate() {
        assert_eq!(r["id"], i + 1, "in order: {r}");
    }
    let server_info = &out[0]["result"]["_meta"]["io.modelcontextprotocol/serverInfo"];
    assert_eq!(server_info["name"], "tde", "{}", out[0]);
    assert_eq!(out[0]["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(out[0]["result"]["resultType"], "complete");

    let names: Vec<&str> = out[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["snapshot", "needs_you", "work_item", "context", "note"]
    );

    assert_eq!(out[2]["result"]["resultType"], "complete");
    assert_eq!(structured(&out[2])["item"]["title"], "Counted PROJ-2");
    // The same label as an initialize session of the same client, in the same pane.
    assert_eq!(structured(&out[3])["source"], LABEL, "{}", out[3]);

    assert_eq!(out[4]["error"]["code"], -32022, "{}", out[4]);
    assert_eq!(
        out[4]["error"]["data"],
        json!({"supported": ["2026-07-28"], "requested": "1900-01-01"})
    );
    // Each request picks its style: an initialize after per-request traffic is
    // answered by the handshake, as in a fresh process.
    assert_eq!(
        out[5]["result"]["protocolVersion"], "2025-11-25",
        "{}",
        out[5]
    );
}
