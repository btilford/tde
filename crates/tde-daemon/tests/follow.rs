//! The change feed that outlives the daemon, over real sockets in a scratch
//! directory.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tde_daemon::{Event, Provider, Retry, Server, follow};
use tde_proto::ipc::{ErrorCode, Failure, Get, Reply, Topic};

/// A short scratch directory: a socket path has to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("f-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Nothing;

impl Provider for Nothing {
    fn get(&self, _: &Get) -> Result<Reply, Failure> {
        Err(Failure::new(ErrorCode::NotFound, "not in this test"))
    }
}

fn serve(path: &Path) -> Arc<Server> {
    let server = Arc::new(Server::bind(path).unwrap());
    let s = Arc::clone(&server);
    std::thread::spawn(move || s.serve(Arc::new(Nothing)));
    server
}

const QUICK: Retry = Retry {
    first: Duration::from_millis(40),
    max: Duration::from_millis(160),
};

const TOPICS: [Topic; 2] = [Topic::Agents, Topic::Panes];

fn watch(sock: PathBuf) -> Receiver<Event> {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    follow(sock, "test", TOPICS.to_vec(), QUICK, move |e| {
        let _ = tx.lock().unwrap().send(e);
    })
    .unwrap();
    rx
}

fn next(rx: &Receiver<Event>) -> Event {
    rx.recv_timeout(Duration::from_secs(5)).expect("an event")
}

#[test]
fn a_change_is_reported_at_once() {
    let dir = scratch("change");
    let sock = dir.join("tde.sock");
    let server = serve(&sock);
    let rx = watch(sock);
    assert_eq!(next(&rx), Event::Live);
    let at = Instant::now();
    server.hub().notify(Topic::Panes);
    let Event::Changed(c) = next(&rx) else {
        panic!("a change");
    };
    assert_eq!((c.changed, c.seq), (Topic::Panes, 1));
    assert!(
        at.elapsed() < Duration::from_secs(1),
        "pushed, not found by a timer: {:?}",
        at.elapsed()
    );
}

#[test]
fn a_daemon_that_starts_later_is_found() {
    let dir = scratch("later");
    let sock = dir.join("rt").join("tde.sock");
    let rx = watch(sock.clone());
    // Nothing to follow: nothing reported, and no panic.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    let server = serve(&sock);
    assert_eq!(next(&rx), Event::Live, "found within the longest back-off");
    server.hub().notify(Topic::Agents);
    assert!(matches!(next(&rx), Event::Changed(_)));
}

/// A daemon that says hello, accepts the subscription, announces one change and
/// then goes away, `closes` times; after that it keeps the connection.
fn flaky(sock: &Path, closes: usize) {
    let listener = UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for (n, stream) in listener.incoming().enumerate() {
            let stream = stream.unwrap();
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream.try_clone().unwrap();
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            w.write_all(b"{\"v\":1,\"id\":1,\"ok\":true,\"result\":{\"type\":\"hello\",\"server\":\"fake\",\"ipc\":1}}\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            w.write_all(b"{\"v\":1,\"id\":2,\"ok\":true,\"result\":{\"type\":\"subscribed\",\"topics\":[\"agents\",\"panes\"]}}\n").unwrap();
            w.write_all(b"{\"type\":\"changed\",\"changed\":\"agents\",\"seq\":1}\n")
                .unwrap();
            if n < closes {
                drop((r, w, stream));
            } else {
                held.push(stream);
            }
        }
    });
}

#[test]
fn a_dropped_connection_is_reported_and_followed_again() {
    let dir = scratch("drop");
    let sock = dir.join("tde.sock");
    flaky(&sock, 1);
    let rx = watch(sock);
    assert_eq!(next(&rx), Event::Live);
    assert!(matches!(next(&rx), Event::Changed(_)));
    assert_eq!(next(&rx), Event::Lost, "the daemon went away");
    assert_eq!(next(&rx), Event::Live, "and came back, subscribed again");
    assert!(matches!(next(&rx), Event::Changed(_)));
    // Held now: nothing more.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn back_off_slows_a_daemon_that_closes_at_once() {
    let dir = scratch("flap");
    let sock = dir.join("tde.sock");
    flaky(&sock, usize::MAX);
    let rx = watch(sock);
    let started = Instant::now();
    let mut lives = 0;
    while started.elapsed() < Duration::from_secs(1) {
        if let Ok(Event::Live) = rx.recv_timeout(Duration::from_millis(50)) {
            lives += 1;
        }
    }
    // 40ms doubling to 160ms (a quarter more with jitter): about eight tries in a
    // second, not a busy loop.
    assert!(
        (3..=12).contains(&lives),
        "{lives} subscriptions in a second"
    );
}
