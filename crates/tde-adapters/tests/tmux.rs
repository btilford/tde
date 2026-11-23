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

use tde_adapters::mux::{Env, KeyTable, Mux, MuxBridge, NewSession, Tmux};
use tde_adapters::{Adapter, SystemRunner};
use tde_core::{Detail, EntityKind, Graph, HostId, Item, ItemId, MuxActions, Profile, Target};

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

impl Server {
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .args(["-L", &self.socket])
            .args(args)
            .env_remove("TMUX")
            .output()
            .expect("run tmux");
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Wait up to five seconds for `pane`'s screen to show `text`.
    fn wait_for_screen(&self, pane: &str, text: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let screen = self.tmux(&["capture-pane", "-p", "-t", pane]);
            if screen.contains(text) || std::time::Instant::now() > deadline {
                return screen;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[test]
fn send_types_text_literally_and_presses_enter() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    // `cat` prints each line it reads, so a line on screen twice was typed and sent.
    let id = tmux
        .create(&NewSession {
            name: "typed".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some("cat".to_owned()),
        })
        .expect("create");
    let text = "-n C-c Enter; \"quoted\"";
    tmux.send(&id, text).expect("send");
    let screen = server.wait_for_screen("=typed:", &format!("{text}\n{text}"));
    assert_eq!(
        screen.matches(text).count(),
        2,
        "typed as is and submitted:\n{screen}"
    );
}

#[test]
fn bindings_are_the_live_root_and_prefix_tables_and_run() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    server.tmux(&["bind-key", "-n", "F12", "new-window", "-d", "-n", "via-key"]);
    let tmux = server.adapter(Env::default());
    let all = tmux.bindings().expect("bindings");
    assert!(
        all.iter()
            .any(|b| b.table == KeyTable::Prefix && b.keys == "C-b c" && b.command == "new-window"),
        "the default prefix table: {all:?}"
    );
    let root = tmux.root_keys().expect("root keys");
    assert!(
        root.contains(&("F12".to_owned(), "new-window -d -n via-key".to_owned())),
        "{root:?}"
    );
    assert!(
        root.iter().all(|(k, _)| !k.starts_with("Mouse")),
        "no mouse events: {root:?}"
    );
    let f12 = all.iter().find(|b| b.keys == "F12").expect("F12");
    tmux.run_binding(f12).expect("run");
    let windows = server.tmux(&["list-windows", "-a", "-F", "#{window_name}"]);
    assert!(windows.lines().any(|w| w == "via-key"), "{windows}");
}

#[test]
fn the_bridge_carries_out_portal_actions() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, cwd.display().to_string());
    let project = Target {
        id: ItemId::new("project:example.com/team/web"),
        name: "web".to_owned(),
        path: Some(cwd.display().to_string()),
    };
    // Not inside a tmux client, so the session is made but cannot be switched to.
    let err = bridge.switch(&project).expect_err("no client to switch");
    assert!(err.to_string().starts_with("created web, but"), "{err}");
    let sessions = server.tmux(&["list-sessions", "-F", "#{session_name}"]);
    assert_eq!(sessions.lines().collect::<Vec<_>>(), ["seed", "web"]);

    let web = Target {
        id: ItemId::new("session:host-a:tmux/web"),
        name: "web".to_owned(),
        path: None,
    };
    bridge.rename(&web, "site").expect("rename");
    bridge
        .kill(&Target {
            id: ItemId::new("session:host-a:tmux/site"),
            name: "site".to_owned(),
            path: None,
        })
        .expect("kill");
    let sessions = server.tmux(&["list-sessions", "-F", "#{session_name}"]);
    assert_eq!(sessions.lines().collect::<Vec<_>>(), ["seed"]);
}

/// A bridge row for `name`, as the portal holds it.
fn row(name: &str) -> Target {
    Target {
        id: ItemId::new(format!("session:host-a:tmux/{name}")),
        name: name.to_owned(),
        path: None,
    }
}

#[test]
fn a_stale_row_never_kills_the_session_that_took_its_name() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "api",
        "-c",
        &cwd.display().to_string(),
    ]);
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, cwd.display().to_string());

    // Outside tde: `api` moves away and another session takes its name.
    server.tmux(&["rename-session", "-t", "=api", "old-api"]);
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "api",
        "-c",
        &cwd.display().to_string(),
    ]);

    bridge.kill(&row("api")).expect("kill the row's session");
    let names = server.tmux(&["list-sessions", "-F", "#{session_name}"]);
    let mut names: Vec<&str> = names.lines().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["api", "seed"],
        "the new `api` survives, `old-api` died"
    );

    // The session is gone: a second action says so and does not reach the new `api`.
    let err = bridge.kill(&row("api")).expect_err("killed row");
    assert!(err.to_string().contains("was killed"), "{err}");
}

#[test]
fn a_vanished_session_is_gone_never_the_name() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "api",
        "-c",
        &cwd.display().to_string(),
    ]);
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, cwd.display().to_string());

    // Killed outside tde, then the name is reused by a new session.
    server.tmux(&["kill-session", "-t", "=api"]);
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "api",
        "-c",
        &cwd.display().to_string(),
    ]);

    for err in [
        bridge.kill(&row("api")).expect_err("gone"),
        bridge.send(&row("api"), "x").expect_err("gone"),
        bridge.rename(&row("api"), "z").expect_err("gone"),
    ] {
        assert!(err.to_string().contains("session gone"), "{err}");
    }
    let names = server.tmux(&["list-sessions", "-F", "#{session_name}"]);
    let mut names: Vec<&str> = names.lines().collect();
    names.sort_unstable();
    assert_eq!(names, ["api", "seed"], "the new `api` is untouched");
}

#[test]
fn rename_back_keeps_the_row_on_the_same_session() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "a",
        "-c",
        &cwd.display().to_string(),
    ]);
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, cwd.display().to_string());
    let id_of = |name: &str| {
        let sessions = server.tmux(&["list-sessions", "-F", "#{session_name} #{session_id}"]);
        sessions
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")))
            .unwrap_or_default()
            .to_owned()
    };
    let a = id_of("a");
    assert!(a.starts_with('$'), "{a:?}");

    bridge.rename(&row("a"), "b").expect("a to b");
    bridge.rename(&row("a"), "a").expect("b back to a");
    // Another session takes the now free name `b`; the row must not move to it.
    server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "b",
        "-c",
        &cwd.display().to_string(),
    ]);
    let x = id_of("b");
    assert_ne!(a, x);
    bridge.rename(&row("a"), "c").expect("a to c");
    assert_eq!(id_of("c"), a, "the row's own session was renamed");
    assert_eq!(id_of("b"), x, "the other session kept its name");
    bridge.kill(&row("a")).expect("kill");
    let names = server.tmux(&["list-sessions", "-F", "#{session_name}"]);
    let mut names: Vec<&str> = names.lines().collect();
    names.sort_unstable();
    assert_eq!(names, ["b", "seed"]);
}

#[test]
fn focus_follows_the_active_pane_on_a_private_server() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    let pane_of = |items: &[Item]| -> Vec<String> {
        by_kind(items, EntityKind::Pane)
            .iter()
            .map(|p| p.id.as_str().rsplit_once('/').expect("key").1.to_owned())
            .collect()
    };
    let own = pane_of(&tmux.snapshot().expect("snapshot"))
        .pop()
        .expect("the seed pane");
    // A second pane next to the one tde runs in; split-window focuses it.
    let ok = Command::new("tmux")
        .args(["-L", &server.socket, "split-window", "-d", "-t", &own])
        .status()
        .expect("split")
        .success();
    assert!(ok, "split-window");
    let panes = pane_of(&tmux.snapshot().expect("snapshot"));
    let other = panes
        .iter()
        .find(|p| **p != own)
        .expect("the new pane")
        .clone();
    let inside = server.adapter(Env {
        tmux: Some("private,0,0".to_owned()),
        tmux_pane: Some(own.clone()),
        ..Env::default()
    });
    let id = |p: &str| ItemId::new(format!("pane:host-a:tmux/{p}"));
    // `-d` left focus where it was: on tde's own pane.
    assert_eq!(inside.focused().expect("focused"), Some(id(&own)));
    let ok = Command::new("tmux")
        .args(["-L", &server.socket, "select-pane", "-t", &other])
        .status()
        .expect("select")
        .success();
    assert!(ok, "select-pane");
    assert_eq!(inside.focused().expect("focused"), Some(id(&other)));
    assert_eq!(inside.own_pane(), Some(id(&own)));
}
