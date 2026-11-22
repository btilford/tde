//! `tde hook rex events` against a real Rex server.
//!
//! The test runs its own server (`rex server run`) on a private Unix socket in a
//! fresh temp directory, with an empty config, its own state directory and
//! `--restore=false`, and reaches it only by that address (`rex -S`). A user's
//! running Rex server and app are never read or touched. Without `rex` on `PATH` the
//! test skips, unless `TDE_REQUIRE_REX=1`.
//!
//! A block runs a script that reports Program Status Protocol (OSC 7501) states;
//! `rex events --json --all` is piped into `tde hook rex events`, and the event log
//! must hold those states, keyed on the block.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Variables that would point a command at the user's own multiplexer.
const MUX_VARS: [&str; 10] = [
    "REX_SESSION",
    "REX_BLOCK",
    "REX_SERVER",
    "REX_CLIENT",
    "TMUX",
    "TMUX_PANE",
    "TMUX_TMPDIR",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

fn clean(program: &str) -> Command {
    let mut cmd = Command::new(program);
    for v in MUX_VARS {
        cmd.env_remove(v);
    }
    cmd
}

/// A private Rex server, stopped and removed on drop.
struct Server {
    child: Child,
    dir: PathBuf,
    address: String,
}

impl Server {
    fn start() -> Option<Self> {
        if clean("rex").arg("version").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_REX").is_none(),
                "TDE_REQUIRE_REX is set but rex is not on PATH"
            );
            eprintln!("skipping: rex is not on PATH");
            return None;
        }
        // Short, because a Unix socket path is limited to about 100 bytes.
        let dir = std::env::temp_dir().join(format!("tde-rexev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).expect("temp dir");
        std::fs::write(dir.join("init.lua"), "").expect("empty config");
        let socket = dir.join("rex.sock");
        let address = format!("unix://{}", socket.display());
        let child = clean("rex")
            .args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start rex server");
        let server = Self {
            child,
            dir,
            address,
        };
        server.wait_ready(&socket);
        Some(server)
    }

    fn rex(&self) -> Command {
        let mut cmd = clean("rex");
        cmd.args(["--autostart=false", "-S", &self.address]);
        cmd
    }

    fn wait_ready(&self, socket: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if socket.exists()
                && self
                    .rex()
                    .args(["ls", "-q"])
                    .output()
                    .is_ok_and(|o| o.status.success())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("private rex server did not come up at {}", self.address);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Reports four OSC 7501 states, then exits 3.
const EMIT: &str = r#"#!/bin/sh
s() { printf '\033]7501;%s\033\\' "$1"; sleep 0.3; }
sleep 1
s "state=working:app=claude-code"
s "state=blocked:kind=permission:app=claude-code:msg=$(printf 'Run tests?' | base64)"
s "state=working:app=claude-code"
s "state=done:app=claude-code"
exit 3
"#;

fn read_log(state: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(state.join("events")) else {
        return String::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect()
}

#[test]
fn rex_program_status_reaches_the_event_log() {
    let Some(server) = Server::start() else {
        return;
    };
    let script = server.dir.join("emit.sh");
    std::fs::write(&script, EMIT).expect("script");
    let chmod = Command::new("chmod")
        .arg("+x")
        .arg(&script)
        .status()
        .expect("chmod");
    assert!(chmod.success());
    let state = server.dir.join("tde-state");

    let mut events = server
        .rex()
        .args(["events", "--json", "--all"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("rex events");
    let hook = clean(env!("CARGO_BIN_EXE_tde"))
        .args(["hook", "rex", "events"])
        .env("TDE_STATE_DIR", &state)
        .stdin(Stdio::from(events.stdout.take().expect("stdout")))
        .stderr(Stdio::piped())
        .spawn()
        .expect("tde hook rex events");
    // Let the stream subscribe before the block starts.
    std::thread::sleep(Duration::from_millis(500));

    let out = server
        .rex()
        .args(["new", "probe", "--json", "--keep-open", "-c"])
        .arg(&server.dir)
        .arg("--")
        .arg(&script)
        .output()
        .expect("rex new");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let created: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    let block = created
        .pointer("/initial_windows/0/block_ids/0")
        .and_then(serde_json::Value::as_str)
        .expect("block id")
        .to_owned();

    let deadline = Instant::now() + Duration::from_secs(15);
    let log = loop {
        let log = read_log(&state);
        if log.contains(r#""event":"child_exited""#) || Instant::now() > deadline {
            break log;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = events.kill();
    let _ = events.wait();
    let hooked = hook.wait_with_output().expect("hook exits at EOF");
    assert!(hooked.status.success());

    let signals: Vec<String> = log
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("event json"))
        .inspect(|e| {
            assert_eq!(e["pane"]["rex"], block.as_str(), "keyed on the block");
            assert_eq!(e["source"], "rex");
        })
        .map(|e| e["signal"]["type"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(
        signals,
        ["working", "blocked", "working", "done", "failed"],
        "{log}"
    );
    assert!(
        log.contains(r#""kind":"approval","message":"Run tests?""#),
        "{log}"
    );
    assert!(
        log.contains(r#""agent":"claude""#),
        "app claude-code is logged as claude: {log}"
    );
}
