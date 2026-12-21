//! The daemon on a real, private tmux server: it follows the server by events
//! (control mode), and a subscriber hears of a change at once (the target is
//! 200 ms; see [`EVENT_LATENCY`]).
//!
//! Scratch everything: a private tmux server on a socket under the test's own
//! directory (`-f /dev/null`, no `$TMUX`), and a foreground `tde daemon` with its
//! own state dir, runtime dir and config, killed when the test ends. Without tmux
//! 3.2 or later on `PATH` the test skips, unless `TDE_REQUIRE_TMUX=1`.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tde_daemon::Client;
use tde_proto::ipc::{Get, Mux, PanesReply, Reply, Topic};

/// The bound a change must reach a subscriber within. The target is 200 ms, but a
/// wall-clock assert that tight fails on a loaded machine (a parallel build). The
/// bound only has to tell the event path from the other one: with an event source
/// the daemon re-reads every 60 s (the tmux test checks it), so 1 s still proves
/// the change came by event.
const EVENT_LATENCY: Duration = Duration::from_secs(1);

/// Short: the sockets' paths have to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("me-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tmux_ok() -> bool {
    let ok = Command::new("tmux").arg("-V").output().is_ok_and(|o| {
        tde_adapters::mux::tmux_control::version_ok(&String::from_utf8_lossy(&o.stdout))
    });
    if !ok {
        assert!(
            std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
            "TDE_REQUIRE_TMUX is set but tmux 3.2 or later is not on PATH"
        );
        eprintln!("skipping: no tmux 3.2 or later on PATH");
    }
    ok
}

/// Everything that runs here, killed on drop.
struct Sandbox {
    dir: PathBuf,
    tmux: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    fn tmux(&self, args: &[&str]) -> String {
        let o = Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux)
            .args(["-f", "/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("TDE_SPAWN_PARENT")
            .env("HOME", &self.dir)
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "tmux {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn start_daemon(&mut self) -> Client {
        self.start_daemon_with(&[])
    }

    fn start_daemon_with(&mut self, env: &[(&str, &str)]) -> Client {
        fs::write(self.dir.join("config.yaml"), "").unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tde"));
        cmd.arg("--config")
            .arg(self.dir.join("config.yaml"))
            .arg("daemon")
            .env("HOME", &self.dir)
            .env("TDE_STATE_DIR", self.dir.join("state"))
            .env_remove("TDE_SOCKET")
            .env("XDG_RUNTIME_DIR", self.dir.join("rt"))
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("TMUX_TMPDIR", self.dir.join("tmuxtmp"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for v in [
            "TMUX",
            "TMUX_PANE",
            "TDE_SPAWN_PARENT",
            "REX_SESSION",
            "REX_BLOCK",
            "REX_CLIENT",
            "REX_SERVER",
            "ZELLIJ",
            "ZELLIJ_SESSION_NAME",
            "ZELLIJ_PANE_ID",
        ] {
            cmd.env_remove(v);
        }
        cmd.envs(env.iter().copied());
        self.daemon = Some(cmd.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(c) = Client::connect(&self.socket(), "test") {
                return c;
            }
            assert!(Instant::now() < deadline, "no daemon answered");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("rt").join("tde").join("tde.sock")
    }
}

impl Sandbox {
    /// End the daemon: its locks go with it.
    fn stop_daemon(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(d) = &mut self.daemon {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux)
            .arg("kill-server")
            .output();
    }
}

fn panes(c: &mut Client, server: &Path) -> PanesReply {
    match c
        .get(Get::Panes {
            mux: Some(Mux::Tmux),
            server: Some(server.display().to_string()),
            default_server: false,
        })
        .unwrap()
    {
        Reply::Panes(p) => p,
        other => panic!("{other:?}"),
    }
}

fn pollers(c: &mut Client) -> PanesReply {
    match c.get(Get::Pollers).unwrap() {
        Reply::Panes(p) => p,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_tmux_change_reaches_a_subscriber_at_once() {
    if !tmux_ok() {
        return;
    }
    let dir = scratch("tmux");
    let mut sb = Sandbox {
        tmux: dir.join("t.sock"),
        dir,
        daemon: None,
    };
    sb.tmux(&["new-session", "-d", "-s", "user"]);
    let server = sb.tmux.clone();
    let mut c = sb.start_daemon();
    assert_eq!(panes(&mut c, &server).sessions.len(), 1, "tde hides `_tde`");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = pollers(&mut c);
        if p.pollers.iter().any(|p| p.events.is_some()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no event source: {:?}",
            p.pollers
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let feed = Client::connect(&sb.socket(), "feed")
        .unwrap()
        .subscribe(vec![Topic::Panes])
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for ch in feed {
            if tx.send(ch).is_err() {
                return;
            }
        }
    });
    // Let the full read on connecting settle.
    std::thread::sleep(Duration::from_millis(500));
    while rx.try_recv().is_ok() {}

    for (args, want) in [
        (&["new-session", "-d", "-s", "second"][..], 2),
        (&["kill-session", "-t", "=second"][..], 1),
    ] {
        let start = Instant::now();
        sb.tmux(args);
        let ch = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("a change")
            .unwrap();
        let took = start.elapsed();
        assert_eq!(ch.changed, Topic::Panes);
        assert!(took < EVENT_LATENCY, "{args:?} took {took:?}");
        assert_eq!(panes(&mut c, &server).sessions.len(), want);
        while rx.try_recv().is_ok() {}
    }

    // Idle: nothing more is announced, and the server is served as current.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(rx.try_recv().is_err(), "an idle server announced a change");
    let p = pollers(&mut c);
    let record = p.pollers.iter().find(|p| p.events.is_some()).unwrap();
    assert_eq!(record.every_ms, 60_000, "{record:?}");
    assert_eq!(record.missed, 0, "{record:?}");
}

/// What a resumed agent needs from tmux: the pane's command names the agent, and
/// the start of the program holding its terminal moves forward when a new one
/// takes the pane over (`claude --resume` after the old one was killed). The nav
/// turns that into the agent's row (`nav::resumed`, unit-tested).
#[test]
fn a_program_that_takes_a_pane_over_is_read_with_its_own_start() {
    if !tmux_ok() {
        return;
    }
    let dir = scratch("resume");
    let mut sb = Sandbox {
        tmux: dir.join("t.sock"),
        dir: dir.clone(),
        daemon: None,
    };
    // A program called `claude` that waits on the terminal: the shell, linked under
    // that name (`sleep` would not do: where coreutils is one multi-call binary,
    // it fails under a name it does not know).
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let sh = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v sh"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    std::os::unix::fs::symlink(sh.trim(), bin.join("claude")).unwrap();
    let claude = format!("exec {} -c 'read line'", bin.join("claude").display());
    sb.tmux(&["new-session", "-d", "-s", "work", "sh", "-c", &claude]);
    let server = sb.tmux.clone();
    let mut c = sb.start_daemon();
    // Before the daemon's first read of the server, there is no pane to see.
    let read = |c: &mut Client| {
        let reply = panes(c, &server);
        reply
            .sessions
            .iter()
            .flat_map(|s| &s.windows)
            .flat_map(|w| &w.panes)
            .next()
            .map_or((None, None), |p| (p.process.clone(), p.foreground_started))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let first = loop {
        if let (Some(p), Some(t)) = read(&mut c) {
            assert_eq!(p, "claude");
            break t;
        }
        assert!(
            Instant::now() < deadline,
            "no start read for the pane: {:?}",
            panes(&mut c, &server)
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    // The agent is killed; a new one takes the pane over a couple of seconds on.
    std::thread::sleep(Duration::from_millis(2500));
    // A killed agent leaves its shell, and the user types the agent again: the
    // command changes, which is what tmux announces.
    let again = format!("sleep 1; {claude}");
    sb.tmux(&["respawn-pane", "-k", "-t", "work", &again]);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let (Some(p), Some(t)) = read(&mut c)
            && p == "claude"
            && t > first
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the new program's start was not read: first {first}, now {:?}",
            read(&mut c)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A private Rex server, killed on drop.
struct RexServer {
    child: Child,
    address: String,
}

impl RexServer {
    fn start(dir: &Path) -> Option<Self> {
        if Command::new("rex").arg("version").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_REX").is_none(),
                "TDE_REQUIRE_REX is set but rex is not on PATH"
            );
            eprintln!("skipping: rex is not on PATH");
            return None;
        }
        fs::create_dir_all(dir.join("rex-state")).unwrap();
        fs::write(dir.join("init.lua"), "").unwrap();
        let socket = dir.join("r.sock");
        let address = format!("unix://{}", socket.display());
        let child = Command::new("rex")
            .args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("rex-state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .env("HOME", dir)
            .env_remove("REX_SERVER")
            .env_remove("REX_SESSION")
            .env_remove("REX_BLOCK")
            .env_remove("REX_CLIENT")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Self { child, address };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(socket.exists() && server.rex(&["ls", "-q"]).status.success()) {
            assert!(Instant::now() < deadline, "no private rex server");
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }

    fn rex(&self, args: &[&str]) -> std::process::Output {
        Command::new("rex")
            .args(["--autostart=false", "-S", &self.address])
            .args(args)
            .env_remove("REX_SERVER")
            .env_remove("REX_SESSION")
            .env_remove("REX_BLOCK")
            .env_remove("REX_CLIENT")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

impl Drop for RexServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_rex_change_reaches_a_subscriber_at_once_and_one_writer_records_agents() {
    let dir = scratch("rex");
    let Some(rex) = RexServer::start(&dir) else {
        return;
    };
    let mut sb = Sandbox {
        tmux: dir.join("unused.sock"),
        dir: dir.clone(),
        daemon: None,
    };
    // The daemon's own Rex server: the one the hooks' pipe would read.
    let mut c = sb.start_daemon_with(&[("REX_SERVER", &rex.address)]);
    let rex_panes = |c: &mut Client| match c
        .get(Get::Panes {
            mux: Some(Mux::Rex),
            server: None,
            default_server: false,
        })
        .unwrap()
    {
        Reply::Panes(p) => p,
        other => panic!("{other:?}"),
    };
    assert!(rex_panes(&mut c).sessions.is_empty());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = pollers(&mut c);
        if let Some(e) = p.pollers.iter().find_map(|p| p.events.clone()) {
            assert_eq!(e, "rex control api");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no event source: {:?}",
            p.pollers
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let feed = Client::connect(&sb.socket(), "feed")
        .unwrap()
        .subscribe(vec![Topic::Panes])
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for ch in feed {
            if tx.send(ch).is_err() {
                return;
            }
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    while rx.try_recv().is_ok() {}

    assert!(
        rex.rex(&["new", "demo", "--", "sleep", "600"])
            .status
            .success()
    );
    let start = Instant::now();
    rx.recv_timeout(Duration::from_secs(2))
        .expect("a change")
        .unwrap();
    // Measured from `rex new`'s return: the session exists by then.
    assert!(start.elapsed() < EVENT_LATENCY, "{:?}", start.elapsed());
    let deadline = Instant::now() + Duration::from_secs(5);
    while rex_panes(&mut c).sessions.len() != 1 {
        assert!(Instant::now() < deadline, "the session never showed");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The daemon is the one writer of the agents' events now, from its own stream:
    // a hook pipe reads on but writes nothing, so no event is recorded twice.
    let status = r#"{"type":"session_event","payload":{"session_id":"session:s","event":{"type":"block_event","payload":{"block_id":"block:b","creator_name":"com.superlogical.terminal","name":"program_status_changed","payload":{"id":"","record":{"state":"working","app":"claude-code","effective_app":"claude-code","msg":"Editing files","updated_at":"2026-11-21T19:05:33.512617595-07:00"},"reason":"report"}}}}}"#;
    let events = |dir: &Path| -> usize {
        fs::read_dir(dir.join("state").join("events"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .map(|e| {
                fs::read_to_string(e.path())
                    .unwrap_or_default()
                    .lines()
                    .count()
            })
            .sum()
    };
    let before = events(&dir);
    let mut hook = Command::new(env!("CARGO_BIN_EXE_tde"))
        .args(["hook", "rex", "events"])
        .env("HOME", &dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_SOCKET")
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut stdin = hook.stdin.take().unwrap();
        writeln!(stdin, "{status}").unwrap();
    }
    let o = hook.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        events(&dir),
        before,
        "the hook pipe wrote beside the daemon"
    );

    // Without a daemon the pipe is the writer.
    sb.stop_daemon();
    let mut hook = Command::new(env!("CARGO_BIN_EXE_tde"))
        .args(["hook", "rex", "events"])
        .env("HOME", &dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_SOCKET")
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut stdin = hook.stdin.take().unwrap();
        writeln!(stdin, "{status}").unwrap();
    }
    assert!(hook.wait().unwrap().success());
    assert_eq!(events(&dir), before + 1);
}
