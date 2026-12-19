//! The daemon over a real socket, in a scratch directory.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tde_daemon::{Client, DaemonError, MAX_CONNECTIONS, Provider, Server, lock_path};
use tde_proto::ipc::{
    AgentPhase, AgentStatusRecord, ErrorCode, Failure, Get, MAX_LINE_BYTES, Reply, Topic,
};

/// A short scratch directory: a socket path has to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Agents;

impl Provider for Agents {
    fn get(&self, what: &Get) -> Result<Reply, Failure> {
        match what {
            Get::NeedsYou => Ok(Reply::NeedsYou {
                agents: vec![AgentStatusRecord {
                    agent: "claude".into(),
                    phase: AgentPhase::Blocked,
                    message: Some("may I?".into()),
                    session: None,
                    pane: Some("tmux:%3".into()),
                    cwd: None,
                    at: 1,
                }],
            }),
            Get::WorkItem { ticket, .. } if ticket == "BIG-1" => Ok(Reply::NeedsYou {
                agents: vec![AgentStatusRecord {
                    agent: "x".repeat(MAX_LINE_BYTES),
                    phase: AgentPhase::Idle,
                    message: None,
                    session: None,
                    pane: None,
                    cwd: None,
                    at: 1,
                }],
            }),
            Get::Panes { .. } => panic!("a provider bug"),
            _ => Err(Failure::new(ErrorCode::NotFound, "not in this test")),
        }
    }
}

/// Bind and serve in the background; the server lives as long as the test.
fn serve(path: &Path) -> Arc<Server> {
    let server = Arc::new(Server::bind(path).unwrap());
    let s = Arc::clone(&server);
    std::thread::spawn(move || s.serve(Arc::new(Agents)));
    server
}

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn binds_private_and_answers_hello_and_get() {
    let dir = scratch("bind");
    let sock = dir.join("rt").join("tde.sock");
    let _server = serve(&sock);
    assert_eq!(mode(&dir.join("rt")), 0o700);
    assert_eq!(mode(&sock), 0o600);
    let pid = fs::read_to_string(lock_path(&sock)).unwrap();
    assert_eq!(pid.trim(), std::process::id().to_string());

    let mut c = Client::connect(&sock, "test").unwrap();
    assert_eq!(c.ipc(), 5, "the newest both speak");
    assert!(c.server().starts_with("tde "), "{}", c.server());
    let Reply::NeedsYou { agents } = c.get(Get::NeedsYou).unwrap() else {
        panic!("not needs_you")
    };
    assert_eq!(agents[0].pane.as_deref(), Some("tmux:%3"));

    match c.get(Get::Snapshot) {
        Err(DaemonError::Failed(f)) => assert_eq!(f.code, ErrorCode::NotFound),
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_daemon_per_socket() {
    let dir = scratch("single");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    match Server::bind(&sock) {
        Err(DaemonError::AlreadyRunning(p)) => assert_eq!(p, sock),
        other => panic!("{other:?}"),
    }
    // The first one still answers.
    Client::connect(&sock, "test").unwrap();
}

#[test]
fn a_stale_socket_is_rebound_and_a_stray_file_refused() {
    let dir = scratch("stale");
    let sock = dir.join("tde.sock");
    // A socket left behind by a daemon that died: nobody listens, nobody locks.
    drop(UnixListener::bind(&sock).unwrap());
    assert!(Client::connect(&sock, "test").is_err());
    let _server = serve(&sock);
    Client::connect(&sock, "test").unwrap();

    let dir = scratch("stray");
    let sock = dir.join("tde.sock");
    fs::write(&sock, "not a socket").unwrap();
    assert!(matches!(
        Server::bind(&sock),
        Err(DaemonError::Unsafe { .. })
    ));
    assert_eq!(
        fs::read_to_string(&sock).unwrap(),
        "not a socket",
        "left alone"
    );
}

#[test]
fn the_socket_is_removed_when_the_server_goes() {
    let dir = scratch("drop");
    let sock = dir.join("tde.sock");
    drop(Server::bind(&sock).unwrap());
    assert!(!sock.exists());
    // And the lock is free again.
    drop(Server::bind(&sock).unwrap());
}

#[test]
fn a_symlinked_directory_is_refused() {
    let dir = scratch("symlink");
    fs::create_dir(dir.join("real")).unwrap();
    std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
    assert!(matches!(
        Server::bind(&dir.join("link").join("tde.sock")),
        Err(DaemonError::Unsafe { .. })
    ));
}

#[test]
fn a_path_too_long_for_a_socket_is_refused() {
    let long = PathBuf::from(format!("/{}/tde.sock", "x".repeat(120)));
    assert!(matches!(
        Server::bind(&long),
        Err(DaemonError::PathTooLong { .. })
    ));
}

#[test]
fn subscribers_hear_changes_with_a_rising_seq() {
    let dir = scratch("feed");
    let sock = dir.join("tde.sock");
    let server = serve(&sock);
    let mut feed = Client::connect(&sock, "test")
        .unwrap()
        .subscribe(vec![Topic::Agents])
        .unwrap();
    let hub = server.hub();
    hub.notify(Topic::Panes);
    hub.notify(Topic::Agents);
    hub.notify(Topic::Agents);
    let a = feed.next().unwrap().unwrap();
    let b = feed.next().unwrap().unwrap();
    assert_eq!((a.changed, a.seq), (Topic::Agents, 1));
    assert_eq!((b.changed, b.seq), (Topic::Agents, 2));
}

/// Raw lines, for what the client never sends.
fn raw(sock: &Path) -> (BufReader<UnixStream>, UnixStream) {
    let s = UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    (BufReader::new(s.try_clone().unwrap()), s)
}

fn reply(r: &mut BufReader<UnixStream>) -> serde_json::Value {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn closed(r: &mut BufReader<UnixStream>) -> bool {
    let mut line = String::new();
    r.read_line(&mut line).unwrap_or(0) == 0
}

#[test]
fn a_line_over_the_cap_is_refused_and_the_connection_closed() {
    let dir = scratch("long");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    let (mut r, mut w) = raw(&sock);
    w.write_all(
        b"{\"v\":1,\"id\":1,\"op\":\"hello\",\"client\":\"t\",\"ipc\":{\"min\":1,\"max\":1}}\n",
    )
    .unwrap();
    assert_eq!(reply(&mut r)["ok"], true);
    let mut long = vec![b' '; MAX_LINE_BYTES + 10];
    long.push(b'\n');
    // The daemon may close before reading it all.
    let _ = w.write_all(&long);
    let got = reply(&mut r);
    assert_eq!(got["code"], "too_long", "{got}");
    assert!(closed(&mut r));
}

#[test]
fn a_subscribed_connection_is_closed_if_the_client_sends_more() {
    let dir = scratch("oneway");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    let (mut r, mut w) = raw(&sock);
    w.write_all(
        b"{\"v\":1,\"id\":1,\"op\":\"hello\",\"client\":\"t\",\"ipc\":{\"min\":1,\"max\":1}}\n",
    )
    .unwrap();
    assert_eq!(reply(&mut r)["ok"], true);
    w.write_all(b"{\"v\":1,\"id\":2,\"op\":\"subscribe\",\"topics\":[\"agents\"]}\n")
        .unwrap();
    assert_eq!(reply(&mut r)["result"]["type"], "subscribed");
    w.write_all(b"{\"v\":1,\"id\":3,\"op\":\"get\",\"what\":\"needs_you\"}\n")
        .unwrap();
    assert!(closed(&mut r), "closed, not left waiting");
}

#[test]
fn no_hello_no_service() {
    let dir = scratch("nohello");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    let (mut r, mut w) = raw(&sock);
    w.write_all(b"{\"v\":1,\"id\":4,\"op\":\"get\",\"what\":\"needs_you\"}\n")
        .unwrap();
    let got = reply(&mut r);
    assert_eq!(got["ok"], false);
    assert_eq!(got["code"], "invalid");
    assert_eq!(got["id"], 4);
    assert!(closed(&mut r));
}

#[test]
fn a_reply_over_the_line_cap_is_sent_as_a_failure() {
    let dir = scratch("bigreply");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    let mut c = Client::connect(&sock, "test").unwrap();
    match c.get(Get::WorkItem {
        ticket: "BIG-1".into(),
        cwd: None,
    }) {
        Err(DaemonError::Failed(f)) => assert_eq!(f.code, ErrorCode::Internal, "{f}"),
        other => panic!("{other:?}"),
    }
    // The connection is still in step.
    assert!(matches!(
        c.get(Get::NeedsYou).unwrap(),
        Reply::NeedsYou { .. }
    ));
}

#[test]
fn subscribers_that_leave_give_their_slots_back() {
    let dir = scratch("slots");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    // Nothing is ever announced on `checks`: only the end of the connection can
    // free these.
    let feeds: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| {
            Client::connect(&sock, "test")
                .unwrap()
                .subscribe(vec![Topic::Checks])
                .unwrap()
        })
        .collect();
    assert!(
        Client::connect(&sock, "test").is_err(),
        "every slot is taken"
    );
    drop(feeds);
    std::thread::sleep(Duration::from_millis(1500));
    Client::connect(&sock, "test").unwrap();
}

#[test]
fn a_provider_panic_gives_its_slot_back() {
    let dir = scratch("panic");
    let sock = dir.join("tde.sock");
    let _server = serve(&sock);
    for _ in 0..=MAX_CONNECTIONS {
        let mut c = Client::connect(&sock, "test").unwrap();
        assert!(
            c.get(Get::Panes {
                mux: None,
                server: None,
                default_server: false,
            })
            .is_err()
        );
    }
    std::thread::sleep(Duration::from_millis(200));
    Client::connect(&sock, "test").unwrap();
}

/// A daemon that accepts and never answers: a client with a short timeout gives up
/// in about that time, `hello` included, rather than the default 30 seconds.
#[test]
fn a_wedged_daemon_fails_a_short_timeout_fast() {
    let dir = scratch("wedged");
    let sock = dir.join("tde.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let held = std::thread::spawn(move || {
        // Accept, read nothing, answer nothing; keep it open past the client's wait.
        let (s, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_secs(3));
        drop(s);
    });
    let started = std::time::Instant::now();
    let got = Client::connect_within(&sock, "test", Duration::from_millis(300));
    assert!(got.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    held.join().unwrap();
}

#[test]
fn pushes_are_kept_announced_and_forgotten_over_the_socket() {
    use tde_proto::ipc::{CheckRecord, CheckStatus, Op, PushKind, Record};
    let dir = scratch("push");
    let sock = dir.join("tde.sock");
    let server = serve(&sock);
    let mut feed = Client::connect(&sock, "test")
        .unwrap()
        .subscribe(vec![Topic::Checks])
        .unwrap();
    let mut c = Client::connect(&sock, "ci-watch").unwrap();
    let build = |state| {
        Record::Check(CheckRecord {
            name: "build".into(),
            state,
            branch: Some("main".into()),
            change: None,
            url: Some("https://example.com/ci/1".into()),
            at: 1,
        })
    };
    let push = |record| Op::Push {
        source: "ci-watch".into(),
        ttl: Some(600),
        record,
    };
    assert_eq!(
        c.call(push(build(CheckStatus::Running))).unwrap(),
        Reply::Pushed { accepted: 1 }
    );
    assert_eq!(
        c.call(push(build(CheckStatus::Passed))).unwrap(),
        Reply::Pushed { accepted: 1 }
    );
    let live = server.pushes().live();
    assert_eq!(live.len(), 1, "a re-push replaces the source's own record");
    assert_eq!(live[0].record, build(CheckStatus::Passed));
    for seq in 1..=2 {
        let ch = feed.next().unwrap().unwrap();
        assert_eq!((ch.changed, ch.seq), (Topic::Checks, seq));
    }

    // A url tde would not open is refused, and nothing changes.
    let bad = Record::Check(CheckRecord {
        url: Some("javascript:alert(1)".into()),
        ..match build(CheckStatus::Failed) {
            Record::Check(c) => c,
            _ => unreachable!(),
        }
    });
    match c.call(push(bad)) {
        Err(DaemonError::Failed(f)) => assert_eq!(f.code, ErrorCode::Refused),
        other => panic!("{other:?}"),
    }
    assert_eq!(server.pushes().live()[0].record, build(CheckStatus::Passed));

    assert_eq!(
        c.call(Op::Forget {
            source: "ci-watch".into(),
            kind: Some(PushKind::Check),
        })
        .unwrap(),
        Reply::Forgotten { removed: 1 }
    );
    assert!(server.pushes().live().is_empty());
    let ch = feed.next().unwrap().unwrap();
    assert_eq!((ch.changed, ch.seq), (Topic::Checks, 3));
}
