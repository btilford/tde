//! Rex's event source against a real, private Rex server.
//!
//! Every test starts its own server (`rex server run --listen unix://<scratch>/s.sock
//! --state-dir <scratch> --restore=false` with an empty config), with no `REX_*`,
//! `TMUX*` or `ZELLIJ*` variables, and kills it when done: a user's Rex server is
//! never read or touched. Without `rex` on `PATH` the tests skip, unless
//! `TDE_REQUIRE_REX=1`.

#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tde_adapters::mux::events::{Note, Source};
use tde_adapters::mux::rex_control::{Events, Tap, connect, connect_stream};
use tde_adapters::mux::{Env, Rex};
use tde_adapters::{Adapter, SystemRunner};
use tde_core::{HostId, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const MUX_VARS: [&str; 9] = [
    "REX_SESSION",
    "REX_BLOCK",
    "REX_SERVER",
    "REX_CLIENT",
    "TMUX",
    "TMUX_PANE",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "TDE_SPAWN_PARENT",
];

fn clean(program: &str) -> Command {
    let mut cmd = Command::new(program);
    for v in MUX_VARS {
        cmd.env_remove(v);
    }
    cmd
}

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
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "rc-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).expect("scratch");
        std::fs::write(dir.join("init.lua"), "").expect("config");
        let socket = dir.join("s.sock");
        let address = format!("unix://{}", socket.display());
        let child = clean("rex")
            .args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .env("HOME", &dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start rex server");
        let server = Self {
            child,
            dir,
            address,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(socket.exists() && server.rex(&["ls", "-q"]).status.success()) {
            assert!(Instant::now() < deadline, "no private rex server");
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(server)
    }

    fn rex(&self, args: &[&str]) -> std::process::Output {
        clean("rex")
            .args(["--autostart=false", "-S", &self.address])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("rex")
    }

    fn adapter(&self) -> Rex<SystemRunner> {
        Rex::new(
            SystemRunner,
            HostId::new("host-a"),
            Profile::Personal,
            Env::default(),
        )
        .on_server(&self.address)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn changed_within(rx: &Receiver<Note>, within: Duration) -> Option<(String, Duration)> {
    let start = Instant::now();
    match rx.recv_timeout(within) {
        Ok(Note::Changed(name)) => Some((name, start.elapsed())),
        Ok(Note::Gone(why)) => panic!("gone: {why}"),
        Err(_) => None,
    }
}

/// Drop what is pending, and what a just-started program still reports, until
/// nothing has come for `quiet`.
fn settle(rx: &Receiver<Note>, quiet: Duration) {
    while rx.recv_timeout(quiet).is_ok() {}
}

fn tapped() -> (Tap, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let got = Arc::clone(&lines);
    let tap: Tap = Box::new(move |l: &str| got.lock().expect("lines").push(l.to_owned()));
    (tap, lines)
}

/// The scenario both sources pass: a new session within 200 ms, tde's own reads
/// silent, the tap seeing every event, and an end when the server stops.
fn follows_changes_and_ignores_tdes_reads(
    mut server: Server,
    open: impl Fn(&str, Sink, Tap) -> Result<Events, String>,
    describe: &str,
) {
    let (tx, rx) = channel();
    let (tap, lines) = tapped();
    let events = open(&server.address, tx, tap).expect("connect");
    assert!(
        events.describe().starts_with(describe),
        "{}",
        events.describe()
    );
    // The stream may start just after connecting returns.
    std::thread::sleep(Duration::from_millis(300));
    settle(&rx, Duration::from_millis(200));

    let start = Instant::now();
    assert!(
        server
            .rex(&["new", "demo", "--", "sleep", "600"])
            .status
            .success()
    );
    let (name, _) = changed_within(&rx, Duration::from_secs(2)).expect("a change");
    let took = start.elapsed();
    assert!(
        took < Duration::from_millis(1000),
        "{name} after {took:?}, `rex new` included"
    );
    // The program starting in it reports itself last (through the login shell's
    // environment, so not at once): wait for it, then for quiet.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !lines
        .lock()
        .expect("lines")
        .iter()
        .any(|l| l.contains("process_changed") && l.contains("\"argv0\":\"sleep\""))
    {
        assert!(Instant::now() < deadline, "sleep never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    settle(&rx, Duration::from_millis(500));
    assert!(
        lines
            .lock()
            .expect("lines")
            .iter()
            .any(|l| l.contains("session_created")),
        "the tap sees every event"
    );

    // tde's reads, listings and the batched block script, are clients: no change.
    let snapshot = server.adapter().snapshot().expect("snapshot");
    assert!(!snapshot.is_empty());
    assert!(server.rex(&["ls", "--json"]).status.success());
    if let Some((name, _)) = changed_within(&rx, Duration::from_millis(700)) {
        let l = lines.lock().expect("lines");
        panic!(
            "tde's own read was announced as {name}: {:#?}",
            &l[l.len().saturating_sub(4)..]
        );
    }

    // A window: < 200 ms from the command's return.
    assert!(
        server
            .rex(&["window", "new", "-s", "demo"])
            .status
            .success()
            || server.rex(&["split", "-s", "demo"]).status.success()
    );
    let (_, took) = changed_within(&rx, Duration::from_secs(1)).expect("a window");
    assert!(took < Duration::from_millis(200), "{took:?}");

    // The server stops: the source ends.
    let _ = server.child.kill();
    let _ = server.child.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Note::Gone(_)) => break,
            Ok(Note::Changed(_)) | Err(_) => {}
        }
        assert!(Instant::now() < deadline, "no end after the server stopped");
    }
    drop(events);
}

type Sink = tde_adapters::mux::events::Sink;

#[test]
fn the_control_api_follows_a_private_server() {
    let Some(server) = Server::start() else {
        return;
    };
    follows_changes_and_ignores_tdes_reads(
        server,
        |a, tx, tap| connect(Some(a), None, tx, Some(tap)),
        "rex control api",
    );
}

#[test]
fn rex_events_follows_a_private_server() {
    let Some(server) = Server::start() else {
        return;
    };
    follows_changes_and_ignores_tdes_reads(
        server,
        |a, tx, tap| connect_stream(Some(a), None, tx, Some(tap)),
        "rex events",
    );
}

#[test]
fn no_server_is_an_error_and_starts_none() {
    if clean("rex").arg("version").output().is_err() {
        return;
    }
    let dir =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rc-none-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let socket = dir.join("s.sock");
    let (tx, _rx) = channel();
    let err = connect(
        Some(&format!("unix://{}", socket.display())),
        None,
        tx,
        None,
    )
    .expect_err("no server");
    assert!(!err.is_empty());
    assert!(!socket.exists(), "a server was started");
}
