//! tmux's control-mode event source against a real, private tmux server.
//!
//! Every test starts its own server (`tmux -S <scratch socket> -f /dev/null`, the
//! socket under the test's own target directory, with no `$TMUX` or `$TMUX_PANE`, a
//! scratch home and `/bin/sh` as the shell) and kills it when done: a user's tmux
//! server, and the directory its sockets live in, are never read or touched. "User" clients are
//! real `tmux attach` processes on a pseudo-terminal. Without tmux 3.2 or later on
//! `PATH` the tests skip, unless `TDE_REQUIRE_TMUX=1` (set in CI).

#![cfg(unix)]

use std::io::Read as _;
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use tde_adapters::Adapter;
use tde_adapters::SystemRunner;
use tde_adapters::mux::events::Note;
use tde_adapters::mux::tmux_control::{CONTROL_OPTION, CONTROL_SESSION, Control, version_ok};
use tde_adapters::mux::{Env, Tmux};
use tde_core::{Detail, HostId, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn tmux_ok() -> bool {
    let v = Command::new("tmux").arg("-V").output();
    let ok = v.is_ok_and(|o| version_ok(&String::from_utf8_lossy(&o.stdout)));
    if !ok {
        assert!(
            std::env::var_os("TDE_REQUIRE_TMUX").is_none(),
            "TDE_REQUIRE_TMUX is set but tmux 3.2 or later is not on PATH"
        );
        eprintln!("skipping: no tmux 3.2 or later on PATH");
    }
    ok
}

fn scratch_home() -> PathBuf {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("tmux-control-home");
    std::fs::create_dir_all(&home).expect("scratch home");
    home
}

/// A private tmux server with a `user` session, killed on drop.
struct Server {
    name: String,
    socket: String,
    clients: Vec<Child>,
}

impl Server {
    fn start() -> Option<Self> {
        if !tmux_ok() {
            return None;
        }
        let name = format!(
            "ctl-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        // Short: a socket's path has to fit in ~100 bytes.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(&name);
        std::fs::create_dir_all(&dir).expect("socket dir");
        let socket = dir.join("s").to_str().expect("utf-8").to_owned();
        let _ = std::fs::remove_file(&socket);
        let s = Self {
            name,
            socket,
            clients: Vec::new(),
        };
        s.ok(&["new-session", "-d", "-s", "user", "-x", "100", "-y", "30"]);
        Some(s)
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new("tmux");
        c.args(["-S", &self.socket, "-f", "/dev/null"])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("TDE_SPAWN_PARENT")
            .env("HOME", scratch_home())
            .env("SHELL", "/bin/sh")
            .env("TERM", "xterm");
        c
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.cmd()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tmux")
    }

    /// `tmux <args>` that must succeed: its output.
    fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(
            o.status.success(),
            "tmux {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// A user's client attached to `session` on a 100x30 pseudo-terminal: its name.
    fn attach(&mut self, session: &str) -> String {
        let size = nix::pty::Winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pty = nix::pty::openpty(Some(&size), None).expect("openpty");
        let slave: OwnedFd = pty.slave;
        let child = self
            .cmd()
            .args(["attach-session", "-t", session])
            .stdin(Stdio::from(slave.as_fd().try_clone_to_owned().expect("fd")))
            .stdout(Stdio::from(slave.as_fd().try_clone_to_owned().expect("fd")))
            .stderr(Stdio::from(slave))
            .spawn()
            .expect("tmux attach");
        // Read the client's screen away, so it never blocks writing it.
        let mut master = std::fs::File::from(pty.master);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while master.read(&mut buf).is_ok_and(|n| n > 0) {}
        });
        self.clients.push(child);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let names = self.ok(&[
                "list-clients",
                "-F",
                "#{client_control_mode} #{session_name} #{client_name}",
            ]);
            if let Some(name) = names
                .lines()
                .filter_map(|l| l.strip_prefix(&format!("0 {session} ")))
                .next_back()
            {
                return name.to_owned();
            }
            assert!(Instant::now() < deadline, "the client did not attach");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn has_session(&self, name: &str) -> bool {
        self.run(&["has-session", "-t", &format!("={name}")])
            .status
            .success()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        for c in &mut self.clients {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = self.run(&["kill-server"]);
        let _ = std::fs::remove_file(&self.socket);
        if let Some(dir) = std::path::Path::new(&self.socket).parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// The next note within `within`, if any.
fn next(rx: &Receiver<Note>, within: Duration) -> Option<Note> {
    rx.recv_timeout(within).ok()
}

/// Wait for a [`Note::Changed`] within `within`.
fn changed_within(rx: &Receiver<Note>, within: Duration) -> Option<(String, Duration)> {
    let start = Instant::now();
    while let Some(n) = next(rx, within.saturating_sub(start.elapsed())) {
        if let Note::Changed(name) = n {
            return Some((name, start.elapsed()));
        }
    }
    None
}

fn drain(rx: &Receiver<Note>) {
    while next(rx, Duration::from_millis(300)).is_some() {}
}

#[test]
fn the_control_client_lives_in_a_marked_session_tde_hides() {
    let Some(server) = Server::start() else {
        return;
    };
    let (tx, _rx) = channel();
    let control = Control::connect(&server.socket, tx).expect("connect");
    assert!(server.has_session(CONTROL_SESSION));
    let mark = server.ok(&[
        "display-message",
        "-p",
        "-t",
        &format!("={CONTROL_SESSION}:"),
        &format!("#{{{CONTROL_OPTION}}}"),
    ]);
    assert_eq!(mark.trim(), "1");
    // The control client is in `_tde`, never in the user's session.
    let clients = server.ok(&[
        "list-clients",
        "-F",
        "#{client_control_mode} #{session_name}",
    ]);
    assert_eq!(clients.trim(), format!("1 {CONTROL_SESSION}"));

    let snapshot = Tmux::new(
        SystemRunner,
        HostId::new("host-a"),
        Profile::Personal,
        Env::default(),
    )
    .on_socket_path(&server.socket)
    .snapshot()
    .expect("snapshot");
    let sessions: Vec<&str> = snapshot
        .iter()
        .filter(|i| matches!(i.detail, Detail::Session { .. }))
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(sessions, ["user"], "tde hides its own session");

    drop(control);
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.has_session(CONTROL_SESSION) {
        assert!(Instant::now() < deadline, "`_tde` outlived its client");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn changes_are_reported_at_once_and_pane_changes_within_a_second() {
    let Some(server) = Server::start() else {
        return;
    };
    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    drain(&rx);

    // Session, window and focus: < 200 ms.
    for args in [
        &["new-session", "-d", "-s", "second"][..],
        &["new-window", "-d", "-t", "=second"],
        &["select-window", "-t", "=second:1"],
        &["rename-session", "-t", "=second", "renamed"],
    ] {
        server.ok(args);
        let (name, took) =
            changed_within(&rx, Duration::from_secs(1)).unwrap_or_else(|| panic!("{args:?}"));
        assert!(
            took < Duration::from_millis(200),
            "{args:?}: {name} took {took:?}"
        );
        drain(&rx);
    }

    // A pane in a session the client is not in: tmux's one-second subscription.
    server.ok(&["split-window", "-d", "-t", "=renamed:0"]);
    let (_, took) = changed_within(&rx, Duration::from_secs(3)).expect("split");
    assert!(took <= Duration::from_millis(1500), "split took {took:?}");
}

#[test]
fn the_control_client_changes_nothing_the_user_sees() {
    let Some(mut server) = Server::start() else {
        return;
    };
    // Sizes follow the smallest client, as eagerly as tmux can.
    server.ok(&["set-option", "-g", "window-size", "smallest"]);
    server.ok(&["set-option", "-wg", "aggressive-resize", "on"]);
    let user = server.attach("user");
    // Set once attached: tmux destroys an unattached session as soon as it is set.
    server.ok(&["set-option", "-t", "=user:", "destroy-unattached", "on"]);
    let look = |s: &Server| {
        s.ok(&[
            "display-message",
            "-p",
            "-t",
            "=user:",
            "#{window_width}x#{window_height} #{session_attached} #{window_active} #{pane_active} #{pane_id}",
        ])
    };
    std::thread::sleep(Duration::from_millis(300));
    let before = look(&server);

    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(look(&server), before, "size, attachment or focus changed");

    // Never read-only: keys sent from the command line still reach the user.
    let flags = server.ok(&[
        "list-clients",
        "-F",
        "#{client_control_mode} #{client_flags}",
    ]);
    let control = flags
        .lines()
        .find(|l| l.starts_with("1 "))
        .expect("control");
    assert!(!control.contains("read-only"), "{control}");
    server.ok(&["send-keys", "-t", "=user:", "true", "Enter"]);

    // A command run from the user's pane resolves to the user's client.
    let out = scratch_home().join(format!("{}-client", server.name));
    let _ = std::fs::remove_file(&out);
    server.ok(&[
        "send-keys",
        "-t",
        "=user:",
        &format!(
            "tmux display-message -p '#{{client_name}}' > {}",
            out.display()
        ),
        "Enter",
    ]);
    let deadline = Instant::now() + Duration::from_secs(5);
    let named = loop {
        if let Ok(s) = std::fs::read_to_string(&out)
            && !s.trim().is_empty()
        {
            break s;
        }
        assert!(Instant::now() < deadline, "the pane never answered");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(named.trim(), user);

    // `destroy-unattached` still destroys the user's session when its client goes;
    // then tde's session is the only one left and goes too, ending the client.
    for c in &mut server.clients {
        c.kill().expect("kill the user's client");
        let _ = c.wait();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let gone = loop {
        match next(&rx, Duration::from_millis(200)) {
            Some(Note::Gone(why)) => break why,
            Some(Note::Changed(_)) | None => {}
        }
        assert!(Instant::now() < deadline, "the control client kept running");
    };
    assert!(
        !server.has_session("user"),
        "the control client kept `user` alive"
    );
    assert!(!gone.is_empty());
}

#[test]
fn no_server_starts_no_server() {
    if !tmux_ok() {
        return;
    }
    let dir = scratch_home().join(format!("none-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("s");
    let (tx, _rx) = channel();
    let err = Control::connect(socket.to_str().expect("utf-8"), tx).expect_err("no server");
    assert!(err.contains("no tmux server"), "{err}");
    assert!(!socket.exists(), "a control client started a server");
}

#[test]
fn a_server_with_only_tdes_session_is_let_go() {
    let Some(server) = Server::start() else {
        return;
    };
    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    server.ok(&["kill-session", "-t", "=user"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(Note::Gone(_)) = next(&rx, Duration::from_millis(200)) {
            break;
        }
        assert!(Instant::now() < deadline, "tde kept the emptied server");
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.run(&["list-sessions"]).status.success() {
        assert!(Instant::now() < deadline, "the server still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A user whose session ends with `detach-on-destroy off` is moved to another
/// session by tmux: never into `_tde`, which sends it on.
#[test]
fn a_user_client_never_lands_in_tdes_session() {
    let Some(mut server) = Server::start() else {
        return;
    };
    server.ok(&["new-session", "-d", "-s", "work"]);
    let user = server.attach("user");
    let (tx, _rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    std::thread::sleep(Duration::from_millis(300));
    server.ok(&["set-option", "-g", "detach-on-destroy", "off"]);
    server.ok(&["kill-session", "-t", "=user"]);
    let session_of = |s: &Server| {
        s.ok(&["display-message", "-c", &user, "-p", "#{client_session}"])
            .trim()
            .to_owned()
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while session_of(&server) != "work" {
        assert!(
            Instant::now() < deadline,
            "the client is in {}",
            session_of(&server)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(server.has_session(CONTROL_SESSION));
}

/// A client detaching changes whether its session is attached: announced.
#[test]
fn a_detach_is_announced() {
    let Some(mut server) = Server::start() else {
        return;
    };
    let user = server.attach("user");
    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    std::thread::sleep(Duration::from_millis(300));
    drain(&rx);
    server.ok(&["detach-client", "-t", &user]);
    let (_, took) = changed_within(&rx, Duration::from_secs(2)).expect("a change");
    assert!(took < Duration::from_millis(200), "{took:?}");
}

/// A directory whose name carries a newline and a control-mode line: tmux writes a
/// subscription's value raw, so unsanitized it would forge an `%exit` (or a
/// `%client-session-changed`) in the stream. The client must stay up and keep
/// reporting changes.
#[test]
fn a_pane_path_cannot_forge_a_control_line() {
    let Some(server) = Server::start() else {
        return;
    };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{}-dir", server.name))
        .join("a\n%exit forged");
    std::fs::create_dir_all(&dir).expect("dir");
    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    std::thread::sleep(Duration::from_millis(300));
    drain(&rx);
    server.ok(&[
        "new-window",
        "-d",
        "-t",
        "=user:",
        "-c",
        dir.to_str().expect("utf-8"),
        "cat",
    ]);
    server.ok(&["set-option", "-p", "-t", "=user:1", "@tde-nav", "x\n%exit"]);
    // Two subscription rounds: any forged `%exit` would have ended the client.
    let deadline = Instant::now() + Duration::from_millis(2500);
    while let Some(n) = next(&rx, deadline.saturating_duration_since(Instant::now())) {
        assert!(!matches!(n, Note::Gone(_)), "forged: {n:?}");
    }
    // Still attached, and still reporting.
    server.ok(&["new-window", "-d", "-t", "=user:"]);
    assert!(changed_within(&rx, Duration::from_secs(2)).is_some());
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

/// tde's pane markers, set with `set-option`, change the tree at once (within a
/// subscription round), with no tmux notification of their own. Other changes may
/// land first (a slow runner renames the user's window after the drain), so wait
/// for the subscription's.
#[test]
fn a_pane_marker_is_a_change() {
    let Some(server) = Server::start() else {
        return;
    };
    let (tx, rx) = channel();
    let _control = Control::connect(&server.socket, tx).expect("connect");
    std::thread::sleep(Duration::from_millis(300));
    drain(&rx);
    for option in ["@tde-layout", "@tde-nav", "@tde-context", "@tde-cmd"] {
        server.ok(&["set-option", "-p", "-t", "=user:", option, "x"]);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut seen = Vec::new();
        loop {
            let Some((name, _)) =
                changed_within(&rx, deadline.saturating_duration_since(Instant::now()))
            else {
                panic!("{option} was not a change; saw {seen:?}");
            };
            if name == "%subscription-changed" {
                break;
            }
            seen.push(name);
        }
        drain(&rx);
    }
}
