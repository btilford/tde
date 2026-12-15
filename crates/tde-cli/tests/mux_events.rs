//! The daemon on a real, private tmux server: it follows the server by events
//! (control mode), and a subscriber hears of a change within 200 ms.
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
        fs::write(self.dir.join("config.yaml"), "").unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tde"));
        cmd.arg("--config")
            .arg(self.dir.join("config.yaml"))
            .arg("daemon")
            .env("HOME", &self.dir)
            .env("TDE_STATE_DIR", self.dir.join("state"))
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
fn a_tmux_change_reaches_a_subscriber_within_200_ms() {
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
        assert!(took < Duration::from_millis(200), "{args:?} took {took:?}");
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
