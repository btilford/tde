//! The tmux adapter against a real tmux server.
//!
//! Every test starts its own server on a private socket (`tmux -L tde-test-<pid>-<n>`)
//! with no config file (`-f /dev/null`), and kills it when done, so a user's running
//! tmux is never read or touched. Without `tmux` on `PATH` the tests skip, unless
//! `TDE_REQUIRE_TMUX=1` (set in CI), where a missing tmux fails them.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use tde_adapters::mux::{Env, Mux, NewSession, Tmux};
use tde_adapters::{Adapter, SystemRunner};
use tde_core::{Detail, EntityKind, Graph, HostId, Item, ItemId, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A private tmux server, killed on drop.
struct Server {
    socket: String,
    path: Option<PathBuf>,
}

impl Server {
    /// A fresh server with one `seed` session, or `None` when tmux is not installed.
    fn start(cwd: &Path) -> Option<Self> {
        if Command::new("tmux").arg("-V").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
                "TDE_REQUIRE_TMUX is set but tmux is not on PATH"
            );
            eprintln!("skipping: tmux is not on PATH");
            return None;
        }
        let socket = format!(
            "tde-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let ok = Command::new("tmux")
            .args([
                "-L",
                &socket,
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                "seed",
                "-c",
            ])
            .arg(cwd)
            .env_remove("TMUX")
            .status()
            .expect("run tmux")
            .success();
        assert!(ok, "could not start a private tmux server");
        // tmux leaves the socket file behind after kill-server; remember it to remove.
        let path = Command::new("tmux")
            .args(["-L", &socket, "display-message", "-p", "#{socket_path}"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|p| p.contains(&socket))
            .map(PathBuf::from);
        Some(Self { socket, path })
    }

    fn adapter(&self, env: Env) -> Tmux<SystemRunner> {
        Tmux::new(SystemRunner, HostId::new("host-a"), Profile::Personal, env)
            .on_socket(&self.socket)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-L", &self.socket, "kill-server"])
            .status();
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn scratch() -> PathBuf {
    std::env::temp_dir().canonicalize().expect("temp dir")
}

fn by_kind(items: &[Item], kind: EntityKind) -> Vec<&Item> {
    items.iter().filter(|i| i.kind() == kind).collect()
}

#[test]
fn lists_creates_renames_and_kills_sessions_on_a_private_server() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());

    let id = tmux
        .create(&NewSession {
            name: "tde api".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some("sleep 600".to_owned()),
        })
        .expect("create");
    assert_eq!(id.as_str(), "session:host-a:tmux/tde api");

    let items = tmux.snapshot().expect("snapshot");
    let sessions: Vec<&str> = by_kind(&items, EntityKind::Session)
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(sessions, ["seed", "tde api"]);

    let window = by_kind(&items, EntityKind::Window)
        .into_iter()
        .find(|w| w.parents == [id.clone()])
        .expect("a window in the new session");
    let pane = by_kind(&items, EntityKind::Pane)
        .into_iter()
        .find(|p| p.parents == [window.id.clone()])
        .expect("a pane in that window");
    let Detail::Pane {
        cwd: pane_cwd,
        command,
    } = &pane.detail
    else {
        panic!("not a pane: {pane:?}");
    };
    let pane_cwd = PathBuf::from(pane_cwd.as_deref().expect("a cwd"));
    assert_eq!(pane_cwd.canonicalize().expect("cwd exists"), cwd);
    // Right after the fork the pane's command can still read `tmux`, so only its
    // presence is stable.
    assert!(command.is_some(), "a foreground command");
    Graph::build(items.clone()).expect("a valid graph");

    // The pane tde would run in resolves to its session.
    let pane_key = pane.id.as_str().rsplit_once('/').expect("key").1.to_owned();
    let inside = server.adapter(Env {
        tmux: Some("private,0,0".to_owned()),
        tmux_pane: Some(pane_key),
        ..Env::default()
    });
    assert_eq!(inside.current().expect("current"), Some(id.clone()));

    let renamed = tmux.rename(&id, "tde web").expect("rename");
    assert_eq!(renamed, ItemId::new("session:host-a:tmux/tde web"));
    tmux.kill(&renamed).expect("kill");

    let left: Vec<String> = by_kind(&tmux.snapshot().expect("snapshot"), EntityKind::Session)
        .iter()
        .map(|i| i.name.clone())
        .collect();
    assert_eq!(left, ["seed"]);
}

#[test]
fn a_server_with_no_sessions_left_is_an_empty_snapshot() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    tmux.kill(&ItemId::new("session:host-a:tmux/seed"))
        .expect("kill the last session");
    assert!(tmux.snapshot().expect("snapshot").is_empty());
}
