//! `tde daemon --ensure` end to end: start, reuse, answer, on a scratch state dir.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tde_daemon::{Client, DaemonError, lock_path};
use tde_proto::ipc::{ErrorCode, Get, Reply};

/// Short paths: the socket's has to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("dm-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tde(dir: &Path, args: &[&str]) -> Output {
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    Command::new(env!("CARGO_BIN_EXE_tde"))
        .arg("--config")
        .arg(dir.join("config.yaml"))
        .args(args)
        .env("HOME", dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        // Nothing to find: no mux, no git, no agent.
        .env("PATH", &empty)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("ZELLIJ")
        .output()
        .unwrap()
}

/// Stops the daemon a test started, however the test ends.
struct Daemon(PathBuf);

impl Daemon {
    fn pid(&self) -> i32 {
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

#[test]
fn ensure_starts_one_daemon_and_reuses_it() {
    let dir = scratch("ensure");
    fs::write(dir.join("config.yaml"), "").unwrap();
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let daemon = Daemon(socket.clone());

    let o = tde(&dir, &["daemon", "--ensure"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(socket.exists());
    let first = daemon.pid();

    let o = tde(&dir, &["daemon", "--ensure"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(daemon.pid(), first, "the running daemon is reused");

    // A second daemon in the foreground refuses to start.
    let o = tde(&dir, &["daemon"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("already runs"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    let mut c = Client::connect(&socket, "test").unwrap();
    assert!(matches!(
        c.get(Get::NeedsYou).unwrap(),
        Reply::NeedsYou { agents } if agents.is_empty()
    ));
    assert!(matches!(
        c.get(Get::Snapshot).unwrap(),
        Reply::Snapshot { .. }
    ));
    // No agent has reported this pane: nothing is known about it.
    let code = |r: Result<Reply, DaemonError>| match r {
        Err(DaemonError::Failed(f)) => f.code,
        other => panic!("{other:?}"),
    };
    let ctx = |pane: &str| Get::Context { pane: pane.into() };
    assert_eq!(code(c.get(ctx("tmux:%1"))), ErrorCode::NotFound);
    assert_eq!(code(c.get(ctx("not-a-pane"))), ErrorCode::Refused);
    // No ticket sources: no ticket, and a bad id is refused, never rewritten.
    assert!(matches!(
        c.get(Get::WorkItem {
            ticket: "ABC-1".into()
        })
        .unwrap(),
        Reply::WorkItem { item: None }
    ));
    assert_eq!(
        code(c.get(Get::WorkItem {
            ticket: "bad id\n".into()
        })),
        ErrorCode::Refused
    );
}
