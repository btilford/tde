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
use tde_core::{
    Attach, Detail, EntityKind, Graph, HostId, Item, ItemId, MuxActions, Profile, Switched, Target,
};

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
            .env_remove("TMUX_PANE")
            .env_remove("TDE_SPAWN_PARENT")
            .env_remove("TDE_SOCKET")
            .envs(scratch_home())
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

    /// What a switch outside a client answers for tmux target `session` here: an
    /// attach on this private socket, never the default server.
    fn attach(&self, session: &str) -> Switched {
        let a = Attach::new(["tmux", "-L", &self.socket, "attach-session", "-t", session]);
        assert!(a.argv[2].starts_with("tde-test-"), "a private socket");
        Switched::Attach(a)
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

/// The environment a private server hands its panes: a scratch home, config and
/// tde state, never the user's, whatever a pane runs.
fn scratch_home() -> Vec<(&'static str, PathBuf)> {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("tmux-home");
    let vars = [
        ("HOME", home.clone()),
        ("TDE_STATE_DIR", home.join("state")),
        ("XDG_CONFIG_HOME", home.join("config")),
        ("XDG_STATE_HOME", home.join("xdg-state")),
        ("XDG_DATA_HOME", home.join("data")),
        ("XDG_RUNTIME_DIR", home.join("run")),
    ];
    for (_, dir) in &vars {
        std::fs::create_dir_all(dir).expect("scratch home");
    }
    vars.into()
}

fn scratch() -> PathBuf {
    std::env::temp_dir().canonicalize().expect("temp dir")
}

fn by_kind(items: &[Item], kind: EntityKind) -> Vec<&Item> {
    items.iter().filter(|i| i.kind() == kind).collect()
}

/// The reported cwd of the first pane in `session`'s first window, if any yet.
fn new_session_pane_cwd(items: &[Item], session: &ItemId) -> Option<String> {
    let window = by_kind(items, EntityKind::Window)
        .into_iter()
        .find(|w| w.parents == [session.clone()])?;
    let pane = by_kind(items, EntityKind::Pane)
        .into_iter()
        .find(|p| p.parents == [window.id.clone()])?;
    match &pane.detail {
        Detail::Pane { cwd, .. } => cwd.clone(),
        _ => None,
    }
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
            command: Some(vec!["sleep".to_owned(), "600".to_owned()]),
        })
        .expect("create");
    assert_eq!(id.as_str(), "session:host-a:tmux/tde api");

    // Right after the fork tmux has not always set the pane's current path yet (it
    // can be absent or the server's own directory), so poll until it reports the
    // session's directory, and fail with the last value seen.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let items = loop {
        let items = tmux.snapshot().expect("snapshot");
        let seen = new_session_pane_cwd(&items, &id);
        let ready = seen
            .as_deref()
            .and_then(|p| Path::new(p).canonicalize().ok())
            .is_some_and(|p| p == cwd);
        if ready {
            break items;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pane cwd never became {cwd:?}; last seen {seen:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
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
    let Detail::Pane { command, .. } = &pane.detail else {
        panic!("not a pane: {pane:?}");
    };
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

    /// Wait up to five seconds for `pane`'s screen to show `text`. Lines the pane
    /// wrapped are joined (`-J`), so a long path reads whole.
    fn wait_for_screen(&self, pane: &str, text: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let screen = self.tmux(&["capture-pane", "-p", "-J", "-t", pane]);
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
            command: Some(vec!["cat".to_owned()]),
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
    // Not inside a tmux client, so the session is made and the answer is how to
    // attach to it, on this private server.
    let s = bridge.switch(&project).expect("created");
    assert_eq!(s, server.attach("=web"));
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

#[test]
fn a_saved_conversation_resumes_in_a_new_pane_in_its_directory() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    // A conversation whose resume command is a stub, never a real agent: it prints
    // where it runs and stays up.
    let dir = cwd.join(format!("tde-resume-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    // The path the pane's `pwd` prints: macOS's temp directory is under a link
    // (`/var` is `/private/var`).
    let dir = std::fs::canonicalize(&dir).expect("real path");
    let conversation = Item::new(
        ItemId::new("conversation:host-a:claude/u-1"),
        "auth middleware",
        HostId::new("host-a"),
        Profile::Personal,
        Detail::Conversation {
            program: "claude".to_owned(),
            session: Some("u-1".to_owned()),
            cwd: Some(dir.display().to_string()),
            project: None,
            model: None,
            channel: None,
            messages: None,
            started_at: None,
            last: Vec::new(),
            resume: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "echo resumed in $(pwd); exec sleep 600".to_owned(),
            ],
            pane: None,
        },
    );
    let mut items = server.adapter(Env::default()).snapshot().expect("snapshot");
    items.push(conversation);
    // seed runs in the conversation's checkout, as the snapshot's linking puts a
    // session under the checkout of its directory: the resume opens there.
    let path = dir.display().to_string();
    let checkout = ItemId::on_host(EntityKind::Worktree, &HostId::new("host-a"), &path);
    for s in items
        .iter_mut()
        .filter(|i| i.kind() == EntityKind::Session && i.name == "seed")
    {
        s.parents.push(checkout.clone());
    }
    items.push(Item::new(
        checkout,
        "checkout",
        HostId::new("host-a"),
        Profile::Personal,
        Detail::Worktree {
            path,
            branch: None,
            ahead: 0,
            behind: 0,
            changed: 0,
        },
    ));
    let launched = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = launched.clone();
    let mut bridge = MuxBridge::new(Box::new(server.adapter(Env::default())), &items, "/")
        .with_current(Some(ItemId::new("session:host-a:tmux/seed")))
        .on_launch(move |l| seen.borrow_mut().push(l.pane.clone()));
    // No tmux client here: the pane is opened and made current in seed, and the
    // answer is to attach to seed.
    let s = bridge
        .switch(&Target {
            id: ItemId::new("conversation:host-a:claude/u-1"),
            name: "auth middleware".to_owned(),
            path: Some(dir.display().to_string()),
        })
        .expect("opened");
    let seed = server.tmux(&["display-message", "-p", "-t", "=seed:", "#{session_id}"]);
    assert_eq!(s, server.attach(seed.trim()));

    let panes = launched.borrow();
    let pane = panes.first().expect("a pane was opened").as_str();
    let key = pane.rsplit_once('/').expect("key").1;
    let screen = server.wait_for_screen(key, "resumed in");
    assert!(
        screen.contains(&format!("resumed in {}", dir.display())),
        "{screen}"
    );
    // In the checkout's session, as a second window.
    let windows = server.tmux(&["list-windows", "-t", "=seed", "-F", "#{window_index}"]);
    assert_eq!(windows.lines().count(), 2, "{windows}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `program` on `PATH`, as an absolute path.
fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

#[test]
fn commands_reach_the_program_as_is_even_when_the_default_shell_is_fish() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let Some(fish) = on_path("fish") else {
        eprintln!("skipping: fish is not on PATH");
        return;
    };
    // fish reads `\'` inside single quotes as an escape, so POSIX quoting run
    // through it ends early. tde must never hand tmux a command line to quote.
    server.tmux(&[
        "set-option",
        "-g",
        "default-shell",
        &fish.display().to_string(),
    ]);
    // A directory whose name tmux would expand as a format (`#(...)` runs a
    // command, `#{...}` substitutes) unless tde escapes it.
    let dir = cwd.join(format!("tde-fish-{}-#(true)#{{host}}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let pwned = |n: u8| dir.join(format!("pwned{n}"));
    let nasty = format!(
        "x\\'; touch {}; # \"q\" $(touch {}) `touch {}`",
        pwned(1).display(),
        pwned(2).display(),
        pwned(3).display()
    );
    let argv = |tag: &str| {
        vec![
            "sh".to_owned(),
            "-c".to_owned(),
            format!("printf '{tag}:%s|%s\\n' \"$1\" \"$(pwd)\"; exec sleep 600"),
            "sh".to_owned(),
            nasty.clone(),
        ]
    };
    let tmux = server.adapter(Env::default());
    let session = tmux
        .create(&NewSession {
            name: "fishy".to_owned(),
            cwd: dir.display().to_string(),
            command: Some(argv("created")),
        })
        .expect("create");
    let pane = tmux
        .open_pane(Some(&session), &dir.display().to_string(), &argv("opened"))
        .expect("open pane");
    let pane_key = pane.as_str().rsplit_once('/').expect("key").1.to_owned();

    for (target, tag) in [("=fishy:0", "created"), (pane_key.as_str(), "opened")] {
        let expected = format!("{tag}:{nasty}|{}", dir.display());
        let screen = server.wait_for_screen(target, &format!("{tag}:"));
        // The line may wrap: compare with the screen's line breaks removed.
        let flat: String = screen.lines().collect();
        assert!(flat.contains(&expected), "{tag}: {expected}\n{screen}");
    }
    for n in 1..=3 {
        assert!(!pwned(n).exists(), "an argument ran as a command ({n})");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_project_startup_command_runs_once_when_its_session_is_created() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let dir = cwd.join(format!("tde-startup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let marker = dir.join("ran");
    // A plain shell: a user's zsh with no config asks first-run questions and would
    // read the typed command as the answer.
    server.tmux(&["set-option", "-g", "default-shell", "/bin/sh"]);
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, "/").with_startups(
        [(
            ("web".to_owned(), dir.display().to_string()),
            format!("echo ran >> {}", marker.display()),
        )]
        .into(),
    );
    let project = Target {
        id: ItemId::new("project:example.com/team/web"),
        name: "web".to_owned(),
        path: Some(dir.display().to_string()),
    };
    // No tmux client here, so the session is made and typed into, and the answer
    // is how to attach to it.
    let s = bridge.switch(&project).expect("created");
    assert_eq!(s, server.attach("=web"));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let ran = || std::fs::read_to_string(&marker).unwrap_or_default();
    while ran().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        !ran().is_empty(),
        "the startup command ran in the new session"
    );

    // The session exists now: switching again types nothing.
    let _ = bridge.switch(&project);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let runs = ran();
    assert_eq!(runs.lines().count(), 1, "ran once, not again: {runs:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_sesh_sessions_on_one_directory_each_start_their_own_session_and_command() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let dir = cwd.join(format!("tde-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let marker = |n: &str| dir.join(format!("ran-{n}"));
    let sesh = dir.join("sesh.toml");
    std::fs::write(
        &sesh,
        format!(
            "[[session]]\nname = \"notes\"\npath = \"{d}\"\nstartup_command = \"echo notes >> {a}\"\n\
             [[session]]\nname = \"reviews\"\npath = \"{d}\"\nstartup_command = \"echo reviews >> {b}\"\n",
            d = dir.display(),
            a = marker("notes").display(),
            b = marker("reviews").display(),
        ),
    )
    .expect("sesh");
    let config = tde_core::ProjectsConfig {
        sesh_path: Some(sesh.display().to_string()),
        zoxide: tde_core::ZoxideMode::Off,
        ..tde_core::ProjectsConfig::default()
    };
    let found = tde_adapters::projects::discover(
        &SystemRunner,
        &tde_adapters::projects::Sources {
            host: &HostId::new("host-a"),
            profile: Profile::Personal,
            config: &config,
            config_path: &dir.join("config.yaml"),
            home: None,
        },
    );
    assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    let graph = Graph::build(found.items).expect("graph");
    // The portal's target for a project row: its name and its clone's directory.
    let target = |name: &str| {
        let p = graph
            .items()
            .find(|i| i.kind() == EntityKind::Project && i.name == name)
            .unwrap_or_else(|| panic!("no project {name}"));
        let path = graph.clones(&p.id).iter().find_map(|c| match &c.detail {
            Detail::Worktree { path, .. } => Some(path.clone()),
            _ => None,
        });
        Target {
            id: p.id.clone(),
            name: name.to_owned(),
            path,
        }
    };
    server.tmux(&["set-option", "-g", "default-shell", "/bin/sh"]);
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(Box::new(tmux), &items, "/").with_startups(found.startups);
    for name in ["notes", "reviews"] {
        // No tmux client here, so the session is made and the answer is to attach.
        let s = bridge.switch(&target(name)).expect("created");
        assert_eq!(s, server.attach(&format!("={name}")));
    }
    // Both sessions start in the shared directory: the markers are absolute paths,
    // so they alone would not catch a session started somewhere else. A `|`, not
    // a tab, separates the fields: older tmux prints a tab in a format as `_`.
    let sessions = server.tmux(&["list-sessions", "-F", "#{session_name}|#{session_path}"]);
    let shared = dir.canonicalize().expect("dir");
    for name in ["notes", "reviews"] {
        let path = sessions
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name}|")))
            .unwrap_or_else(|| panic!("{name}: {sessions}"));
        assert_eq!(
            Path::new(path).canonicalize().expect("session path"),
            shared,
            "{name} starts in the shared directory"
        );
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let ran = |n: &str| std::fs::read_to_string(marker(n)).unwrap_or_default();
    while (ran("notes").is_empty() || ran("reviews").is_empty())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(ran("notes"), "notes\n", "notes ran its own command");
    assert_eq!(ran("reviews"), "reviews\n", "reviews ran its own command");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn capture_reads_a_panes_screen_with_its_colors_on_a_private_server() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    let id = tmux
        .create(&NewSession {
            name: "tde-capture".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some(vec![
                "sh".to_owned(),
                "-c".to_owned(),
                r"printf '\033[31mred-marker\033[0m plain\n'; sleep 600".to_owned(),
            ]),
        })
        .expect("create");
    let mut text = String::new();
    for _ in 0..100 {
        text = tmux.capture(&id).expect("capture").text;
        if text.contains("red-marker") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert!(
        text.contains("red-marker") && text.contains(" plain"),
        "{text:?}"
    );
    assert!(text.contains("\u{1b}[31m"), "colors kept: {text:?}");
    let items = tmux.snapshot().expect("snapshot");
    let pane = by_kind(&items, EntityKind::Pane)
        .into_iter()
        .find(|p| {
            items
                .iter()
                .any(|w| p.parents.contains(&w.id) && w.parents.contains(&id))
        })
        .expect("the session's pane");
    let by_pane = tmux.capture(&pane.id).expect("capture the pane").text;
    assert!(by_pane.contains("red-marker"), "{by_pane:?}");
}

#[test]
fn outside_a_client_a_pane_is_made_current_and_its_session_attached_on_the_private_socket() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    // seed gets a second window, which becomes current; the target is the pane of
    // the first.
    let first = server.tmux(&["display-message", "-p", "-t", "=seed:", "#{pane_id}"]);
    let first = first.trim().to_owned();
    server.tmux(&["new-window", "-t", "=seed:", "sleep", "600"]);
    let active = || server.tmux(&["display-message", "-p", "-t", "=seed:", "#{pane_id}"]);
    assert_ne!(active().trim(), first, "the new window is current");

    // No $TMUX: this process is not a tmux client.
    let tmux = server.adapter(Env::default());
    let s = tmux
        .switch(&ItemId::new(format!("pane:host-a:tmux/{first}")))
        .expect("attach");
    let seed = server.tmux(&["display-message", "-p", "-t", "=seed:", "#{session_id}"]);
    assert_eq!(s, server.attach(seed.trim()));
    assert_eq!(active().trim(), first, "the pane's window is current now");

    let s = tmux
        .switch(&ItemId::new("session:host-a:tmux/seed"))
        .expect("attach");
    assert_eq!(s, server.attach("=seed"));
    let err = tmux
        .switch(&ItemId::new("session:host-a:tmux/nope"))
        .expect_err("no such session");
    assert!(err.to_string().contains("can't find session"), "{err}");
}

/// Run `args` on `server`'s socket.
fn tmux_on(server: &Server, args: &[&str]) {
    let ok = Command::new("tmux")
        .args(["-L", &server.socket])
        .args(args)
        .env_remove("TMUX")
        .status()
        .expect("run tmux")
        .success();
    assert!(ok, "tmux {args:?}");
}

/// Whether each session of `want` has an idle pane, once that settles.
fn idle_by_session(server: &Server, want: &[(&'static str, bool)]) -> Vec<(&'static str, bool)> {
    let mut got = Vec::new();
    for _ in 0..100 {
        let items = server.adapter(Env::default()).snapshot().expect("snapshot");
        got = want
            .iter()
            .map(|(name, _)| {
                let session = items
                    .iter()
                    .find(|i| i.kind() == EntityKind::Session && i.name == *name)
                    .expect("session");
                let idle = items.iter().any(|p| {
                    matches!(p.detail, Detail::Pane { idle: true, .. })
                        && items
                            .iter()
                            .any(|w| p.parents.contains(&w.id) && w.parents.contains(&session.id))
                });
                (*name, idle)
            })
            .collect();
        if got == want {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    got
}

/// A pane is idle when only its own shell runs in it: a plain shell, under a
/// one-word `default-command` (tmux records it bare) or one tmux quotes. One with a
/// job in front, or started with a command of its own, is not; nor is one made
/// before `default-command` changed (rows stay rather than vanish).
#[test]
fn a_pane_is_idle_only_when_its_own_shell_holds_the_terminal_on_a_private_server() {
    let Some(server) = Server::start(&scratch()) else {
        return;
    };
    tmux_on(&server, &["set", "-g", "default-command", "/bin/sh"]);
    tmux_on(&server, &["new-session", "-d", "-s", "bare"]);
    tmux_on(&server, &["new-session", "-d", "-s", "job"]);
    tmux_on(
        &server,
        &[
            "new-session",
            "-d",
            "-s",
            "own",
            "/bin/sh -c 'exec /bin/sh'",
        ],
    );
    tmux_on(&server, &["send-keys", "-t", "job", "sleep 60", "Enter"]);
    let want = [("bare", true), ("job", false), ("own", false)];
    assert_eq!(idle_by_session(&server, &want), want);
    // The server's start, the same on every session.
    let items = server.adapter(Env::default()).snapshot().expect("snapshot");
    let started: std::collections::HashSet<Option<i64>> = by_kind(&items, EntityKind::Session)
        .iter()
        .map(|s| match &s.detail {
            Detail::Session { server_started, .. } => *server_started,
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(started.iter().all(Option::is_some));

    let Some(quoted) = Server::start(&scratch()) else {
        return;
    };
    tmux_on(&quoted, &["set", "-g", "default-command", "exec /bin/sh"]);
    tmux_on(&quoted, &["new-session", "-d", "-s", "quoted"]);
    let want = [("quoted", true)];
    assert_eq!(idle_by_session(&quoted, &want), want);
    // Changed since: the pane made before counts as started with its own command.
    tmux_on(
        &quoted,
        &["set", "-g", "default-command", "/bin/zsh-or-other"],
    );
    let want = [("quoted", false)];
    assert_eq!(idle_by_session(&quoted, &want), want);
}

/// `kill_pane` closes one pane and leaves the session and its other panes.
#[test]
fn a_pane_is_closed_and_its_session_stays_on_a_private_server() {
    let Some(server) = Server::start(&scratch()) else {
        return;
    };
    tmux_on(&server, &["split-window", "-d", "-t", "seed"]);
    let tmux = server.adapter(Env::default());
    let panes = |items: &[Item]| -> Vec<ItemId> {
        by_kind(items, EntityKind::Pane)
            .iter()
            .map(|p| p.id.clone())
            .collect()
    };
    let before = panes(&tmux.snapshot().expect("snapshot"));
    assert_eq!(before.len(), 2, "{before:?}");
    tmux.kill_pane(&before[1]).expect("closed");
    let items = tmux.snapshot().expect("snapshot");
    assert_eq!(panes(&items), [before[0].clone()]);
    assert_eq!(by_kind(&items, EntityKind::Session).len(), 1);
    // A session is not a pane.
    let session = by_kind(&items, EntityKind::Session)[0].id.clone();
    assert!(tmux.kill_pane(&session).is_err());
}

/// A long-lived surface takes in each snapshot: once a session is renamed outside
/// tde and another made under its old name, killing the row by that name kills the
/// new one, never the renamed one its startup pin pointed at. And a name the
/// bridge killed is usable again once a session has it.
#[test]
fn a_refreshed_bridge_kills_the_session_that_has_the_name_now_on_a_private_server() {
    let Some(server) = Server::start(&scratch()) else {
        return;
    };
    let items = server.adapter(Env::default()).snapshot().expect("snapshot");
    let row = by_kind(&items, EntityKind::Session)[0].id.clone();
    let mut bridge = MuxBridge::new(Box::new(server.adapter(Env::default())), &items, "/");
    tmux_on(&server, &["rename-session", "-t", "seed", "old"]);
    tmux_on(&server, &["new-session", "-d", "-s", "seed"]);
    let now = server.adapter(Env::default()).snapshot().expect("snapshot");
    bridge.refresh(&now);
    let seed = Target {
        id: row,
        name: "seed".to_owned(),
        path: None,
    };
    bridge.kill(&seed).expect("killed");
    let names = |items: &[Item]| -> Vec<String> {
        by_kind(items, EntityKind::Session)
            .iter()
            .map(|s| s.name.clone())
            .collect()
    };
    let left = server.adapter(Env::default()).snapshot().expect("snapshot");
    assert_eq!(names(&left), ["old"]);
    // Made again under the name it killed: usable after the next snapshot.
    tmux_on(&server, &["new-session", "-d", "-s", "seed"]);
    bridge.refresh(&server.adapter(Env::default()).snapshot().expect("snapshot"));
    bridge.kill(&seed).expect("the new seed is not refused");
}

/// A close the nav asked about carries the session's `$N`, taken when it asked:
/// it kills that session, even once another has its name.
#[test]
fn killing_by_the_sessions_own_id_kills_that_one_on_a_private_server() {
    let Some(server) = Server::start(&scratch()) else {
        return;
    };
    let items = server.adapter(Env::default()).snapshot().expect("snapshot");
    let seed = by_kind(&items, EntityKind::Session)[0];
    let Detail::Session { key: Some(key), .. } = &seed.detail else {
        panic!("tmux gives its id: {:?}", seed.detail);
    };
    let pin = ItemId::on_host(EntityKind::Session, &seed.host, &format!("tmux/{key}"));
    let mut bridge = MuxBridge::new(Box::new(server.adapter(Env::default())), &items, "/");
    tmux_on(&server, &["rename-session", "-t", "seed", "old"]);
    tmux_on(&server, &["new-session", "-d", "-s", "seed"]);
    bridge.refresh(&server.adapter(Env::default()).snapshot().expect("snapshot"));
    bridge
        .kill(&Target {
            id: pin,
            name: "seed".to_owned(),
            path: None,
        })
        .expect("killed");
    let left = server.adapter(Env::default()).snapshot().expect("snapshot");
    let names: Vec<&str> = by_kind(&left, EntityKind::Session)
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["seed"], "the one asked about (now `old`) is gone");
}

/// A session tde creates from a pane carries `TDE_SPAWN_PARENT` in its session
/// environment, where the daemon reads it back; a raw `tmux new-session` that
/// left the creating client's `TMUX_PANE` there is placed by that pane; one with
/// neither says nothing. The server pid and the session's `$N` are what a lineage
/// row keeps.
#[test]
fn spawn_lineage_reads_back_from_the_session_environment_on_a_private_server() {
    use tde_core::spawn::SpawnParent;
    let dir = scratch();
    let Some(server) = Server::start(&dir) else {
        return;
    };
    let cwd = dir.to_str().expect("utf-8").to_owned();
    // As if run from pane %9 of session $0 of some tmux.
    let from_pane = Env {
        tmux: Some("/path/to/socket,1,0".to_owned()),
        tmux_pane: Some("%9".to_owned()),
        ..Env::default()
    };
    let t = server.adapter(from_pane);
    let id = t
        .create(&NewSession {
            name: "child".to_owned(),
            cwd: cwd.clone(),
            command: None,
        })
        .expect("create");
    let key = t.session_key(&id).expect("a $N id");
    assert!(key.starts_with('$'), "not a $N id");
    assert_eq!(
        t.spawned_from(&key),
        Some(SpawnParent {
            session: Some("$0".to_owned()),
            pane: Some("%9".to_owned()),
            agent: None,
            // `$0` is this server's first session: its name, read while it is there.
            name: Some("seed".to_owned()),
        })
    );
    let pid = server.tmux(&["display-message", "-p", "#{pid}"]);
    assert_eq!(t.server_pid(), pid.trim().parse().ok());
    let row = tde_adapters::mux::spawn_record(&t, &id, 7).expect("a row");
    assert_eq!(row.child_id, key);
    assert_eq!(row.server_pid, t.server_pid());
    assert_eq!(row.parent.pane.as_deref(), Some("%9"));

    let new_id = |args: &[&str]| {
        let mut full = vec!["new-session", "-d", "-P", "-F", "#{session_id}"];
        full.extend_from_slice(args);
        let id = server.tmux(&full).trim().to_owned();
        assert!(id.starts_with('$'), "not a session id: {id:?}");
        id
    };
    let raw = new_id(&["-s", "raw", "-e", "TMUX_PANE=%0"]);
    let outside = server.adapter(Env::default());
    assert_eq!(
        outside.spawned_from(&raw),
        Some(SpawnParent {
            pane: Some("%0".to_owned()),
            name: Some("seed".to_owned()),
            ..SpawnParent::default()
        })
    );
    // A creating pane that has ended: placed by its id, with no name to read.
    let late = new_id(&["-s", "late", "-e", "TMUX_PANE=%999"]);
    assert_eq!(
        outside.spawned_from(&late),
        Some(SpawnParent {
            pane: Some("%999".to_owned()),
            ..SpawnParent::default()
        })
    );
    let plain = new_id(&["-s", "plain"]);
    assert_eq!(outside.spawned_from(&plain), None);
    // Created outside any multiplexer: no `-e`, so nothing to read back.
    let id = outside
        .create(&NewSession {
            name: "top".to_owned(),
            cwd,
            command: None,
        })
        .expect("create");
    let key = outside.session_key(&id).expect("a $N id");
    assert_eq!(outside.spawned_from(&key), None);
}

/// Sessions made by hand inside one another, with tmux copying both variables
/// into each new session (`update-environment "TDE_SPAWN_PARENT TMUX_PANE"`): A,
/// then B made by tde from A's pane, then C made raw from B's pane. C's copy of
/// `TDE_SPAWN_PARENT` is B's own (it names A), so the creating pane must win and
/// place C under B, not one level too high under A. When both name the same pane
/// the variable is kept, for the agent it names.
#[test]
fn the_creating_pane_wins_over_a_copied_parent_variable_on_a_private_server() {
    use tde_core::spawn::SpawnParent;
    let dir = scratch();
    let Some(server) = Server::start(&dir) else {
        return;
    };
    let cwd = dir.to_str().expect("utf-8").to_owned();
    // A is the server's first session, `seed` ($0); B is made by tde from its pane.
    let a_pane = server
        .tmux(&["display-message", "-p", "-t", "=seed:", "#{pane_id}"])
        .trim()
        .to_owned();
    let in_a = Env {
        tmux: Some("/path/to/socket,1,0".to_owned()),
        tmux_pane: Some(a_pane.clone()),
        ..Env::default()
    };
    let b = server
        .adapter(in_a)
        .create(&NewSession {
            name: "b".to_owned(),
            cwd,
            command: None,
        })
        .expect("create b");
    let outside = server.adapter(Env::default());
    assert_eq!(b.as_str(), "session:host-a:tmux/b");
    let b_value = server.tmux(&["show-environment", "-t", "=b", "TDE_SPAWN_PARENT"]);
    let b_value = b_value.trim().to_owned();
    assert!(b_value.contains(&a_pane), "B names A's pane: {b_value}");
    let b_pane = server
        .tmux(&["display-message", "-p", "-t", "=b:", "#{pane_id}"])
        .trim()
        .to_owned();
    // C: made raw from B's pane, both variables copied in.
    let c = server
        .tmux(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_id}",
            "-s",
            "c",
            "-e",
            &format!("TMUX_PANE={b_pane}"),
            "-e",
            &b_value,
        ])
        .trim()
        .to_owned();
    assert_eq!(
        outside.spawned_from(&c),
        Some(SpawnParent {
            pane: Some(b_pane.clone()),
            name: Some("b".to_owned()),
            ..SpawnParent::default()
        }),
        "C is B's child, not A's"
    );
    // A launcher that sets the variable from the pane it runs in: same pane, so
    // the variable's agent is kept.
    let named = format!(r#"TDE_SPAWN_PARENT={{"pane":"{b_pane}","agent":"parent-agent"}}"#);
    let d = server
        .tmux(&[
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{session_id}",
            "-s",
            "d",
            "-e",
            &format!("TMUX_PANE={b_pane}"),
            "-e",
            &named,
        ])
        .trim()
        .to_owned();
    let p = outside.spawned_from(&d).expect("placed");
    assert_eq!(p.pane.as_deref(), Some(b_pane.as_str()));
    assert_eq!(p.agent.as_deref(), Some("parent-agent"));
}

/// `spawned_from` takes a `$N` id only: an empty or name target would be read by
/// tmux as some other session.
#[test]
fn spawned_from_refuses_anything_but_a_session_id_on_a_private_server() {
    let dir = scratch();
    let Some(server) = Server::start(&dir) else {
        return;
    };
    server.tmux(&["new-session", "-d", "-s", "raw", "-e", "TMUX_PANE=%4"]);
    let t = server.adapter(Env::default());
    assert_eq!(t.spawned_from(""), None);
    assert_eq!(t.spawned_from("raw"), None);
}

#[test]
fn a_window_renamed_by_its_pane_or_its_id_keeps_a_hostile_name_whole_on_a_private_server() {
    let cwd = scratch();
    let Some(server) = Server::start(&cwd) else {
        return;
    };
    let tmux = server.adapter(Env::default());
    let items = tmux.snapshot().expect("snapshot");
    let mut bridge = MuxBridge::new(
        Box::new(server.adapter(Env::default())),
        &items,
        cwd.display().to_string(),
    );
    let ids = server.tmux(&[
        "display-message",
        "-p",
        "-t",
        "=seed:",
        "#{window_id} #{pane_id}",
    ]);
    let (window, pane) = ids.trim().split_once(' ').expect("ids");
    let name_now = || server.tmux(&["display-message", "-p", "-t", window, "#{window_name}"]);
    let target = |kind: &str, key: &str| Target {
        id: ItemId::new(format!("{kind}:host-a:tmux/{key}")),
        name: "seed".to_owned(),
        path: None,
    };
    // Each name reaches tmux as one argument: no shell reads it, and tmux does
    // not read it as a target, a flag or a format.
    for name in [
        "a;b $(touch pwned) `id`",
        "#{session_name} #W",
        "x -t =other",
    ] {
        bridge
            .rename(&target("pane", pane), name)
            .expect("by its pane");
        assert_eq!(
            name_now().trim_end_matches('\n'),
            name,
            "renamed through %N"
        );
    }
    bridge
        .rename(&target("window", window), "logs")
        .expect("by its id");
    assert_eq!(name_now().trim_end_matches('\n'), "logs");
    assert!(!cwd.join("pwned").exists(), "no shell ran the name");
    for bad in ["-x", "two\nlines", ""] {
        bridge
            .rename(&target("pane", pane), bad)
            .expect_err("refused before tmux sees it");
    }
    assert_eq!(name_now().trim_end_matches('\n'), "logs", "unchanged");
    // The rename shows in the next snapshot, read from tmux.
    let snap = tmux.snapshot().expect("snapshot");
    let w = snap
        .iter()
        .find(|i| i.id.as_str() == format!("window:host-a:tmux/{window}"))
        .expect("the window");
    assert_eq!(w.name, "logs");
    // A session's new name is not read as a format either.
    let seed = ItemId::new("session:host-a:tmux/seed");
    let kept = tmux.rename(&seed, "#{pane_id}").expect("session");
    assert_eq!(kept, ItemId::new("session:host-a:tmux/#{pane_id}"));
}
