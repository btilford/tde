//! The listening side: binding the socket safely, and serving connections.

use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use tde_proto::ipc::{Changed, ErrorCode, Failure, Get, MAX_LINE_BYTES, Reply, Response};

use crate::hub::Hub;
use crate::line::{self, Line, read_line};
use crate::peer;
use crate::push::{EXPIRE_EVERY, Pushes};
use crate::session::{Session, Step};
use crate::{DaemonError, MAX_SOCKET_PATH, lock_path};

/// The most connections served at once; one more is refused and closed.
pub const MAX_CONNECTIONS: usize = 64;

/// How long a new connection has to send `hello`.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a connection may sit between requests before it is closed. A client
/// reconnects when it needs the daemon again.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How often a feed checks that its subscriber is still there.
const FEED_CHECK: Duration = Duration::from_secs(1);

/// The pause after a failed accept.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// What answers `get`. The daemon owns the socket and the protocol; the provider
/// owns the data.
pub trait Provider: Send + Sync + 'static {
    /// The reply to `get what`. A failure is sent as the request's error.
    fn get(&self, what: &Get) -> Result<Reply, Failure>;
}

/// A bound socket, with the lock that makes it this process's.
#[derive(Debug)]
pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    // Held for the life of the server: the lock is what makes it the only one.
    _lock: File,
    hub: Hub,
    pushes: Pushes,
}

impl Server {
    /// Bind the socket at `path`: make its directory (0700, this user's), take the
    /// lock beside it, remove a stale socket, bind, and make the socket 0600.
    ///
    /// Fails with [`DaemonError::AlreadyRunning`] when another daemon holds the lock.
    pub fn bind(path: &Path) -> Result<Self, DaemonError> {
        let len = path.as_os_str().len();
        if len > MAX_SOCKET_PATH {
            return Err(DaemonError::PathTooLong {
                path: path.to_owned(),
                len,
            });
        }
        let dir = path.parent().ok_or_else(|| DaemonError::Unsafe {
            path: path.to_owned(),
            why: "no parent directory".into(),
        })?;
        private_dir(dir)?;

        let lock_file = lock_path(path);
        let mut lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
            .open(&lock_file)
            .map_err(DaemonError::io(format!("opening {}", lock_file.display())))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(DaemonError::AlreadyRunning(path.into())),
            Err(TryLockError::Error(e)) => {
                return Err(DaemonError::io(format!("locking {}", lock_file.display()))(
                    e,
                ));
            }
        }
        // The pid, for people and tests. Not trusted by anything.
        lock.set_len(0)
            .and_then(|()| writeln!(lock, "{}", std::process::id()))
            .map_err(DaemonError::io(format!("writing {}", lock_file.display())))?;

        // Holding the lock, any socket here is stale.
        match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_socket() => fs::remove_file(path).map_err(
                DaemonError::io(format!("removing stale {}", path.display())),
            )?,
            Ok(_) => {
                return Err(DaemonError::Unsafe {
                    path: path.into(),
                    why: "exists and is not a socket".into(),
                });
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(DaemonError::io(format!("reading {}", path.display()))(e)),
        }
        let listener = UnixListener::bind(path)
            .map_err(DaemonError::io(format!("binding {}", path.display())))?;
        fs::set_permissions(path, Permissions::from_mode(0o600))
            .map_err(DaemonError::io(format!("chmod {}", path.display())))?;
        let hub = Hub::new();
        Ok(Self {
            listener,
            path: path.into(),
            _lock: lock,
            pushes: Pushes::new(hub.clone()),
            hub,
        })
    }

    /// The socket's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The hub to announce changes on.
    pub fn hub(&self) -> Hub {
        self.hub.clone()
    }

    /// The pushed records, for the provider to answer `get` with.
    pub fn pushes(&self) -> Pushes {
        self.pushes.clone()
    }

    /// Serve connections until the listener fails: one thread per connection, the
    /// peer's uid checked before anything is read. Pushed records past their time
    /// to live are dropped every [`EXPIRE_EVERY`].
    pub fn serve(&self, provider: Arc<dyn Provider>) -> Result<(), DaemonError> {
        let pushes = self.pushes.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(EXPIRE_EVERY);
                pushes.expire();
            }
        });
        let open = Arc::new(AtomicUsize::new(0));
        for stream in self.listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    // Out of descriptors, an aborted connection: wait and go on. One
                    // bad accept must not take the daemon down.
                    eprintln!("tde daemon: accepting a connection: {e}");
                    std::thread::sleep(ACCEPT_BACKOFF);
                    continue;
                }
            };
            if !peer::is_own_peer(&stream) {
                // Another user, or a peer that cannot be read: not a word to it.
                continue;
            }
            let Some(slot) = Slot::take(&open) else {
                let r = Response::error(None, ErrorCode::Refused, "too many connections");
                let _ = write_line(&mut BufWriter::new(&stream), &r);
                continue;
            };
            let provider = Arc::clone(&provider);
            let hub = self.hub.clone();
            let pushes = self.pushes.clone();
            std::thread::spawn(move || {
                // Freed however the thread ends, a panic included.
                let _slot = slot;
                let _ = serve_connection(&stream, provider.as_ref(), &hub, &pushes);
            });
        }
        Ok(())
    }
}

/// One of the [`MAX_CONNECTIONS`] connection slots, given back on drop.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(open: &Arc<AtomicUsize>) -> Option<Self> {
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(Arc::clone(open)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Still holding the lock, so the socket is ours to remove.
        let _ = fs::remove_file(&self.path);
    }
}

/// Make `dir` (and its parents) and check it is a real directory of this user's,
/// then make it 0700.
fn private_dir(dir: &Path) -> Result<(), DaemonError> {
    fs::create_dir_all(dir).map_err(DaemonError::io(format!("creating {}", dir.display())))?;
    let m =
        fs::symlink_metadata(dir).map_err(DaemonError::io(format!("reading {}", dir.display())))?;
    if !m.file_type().is_dir() {
        return Err(DaemonError::Unsafe {
            path: dir.into(),
            why: "not a directory (a symlink is refused)".into(),
        });
    }
    peer::check_owner(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))
        .map_err(DaemonError::io(format!("chmod {}", dir.display())))
}

/// One connection: answer lines until it closes, fails, idles out, or subscribes;
/// a subscribed connection then gets the feed until it goes away.
fn serve_connection(
    stream: &UnixStream,
    provider: &dyn Provider,
    hub: &Hub,
    pushes: &Pushes,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(stream);
    let mut session = Session::default();
    let mut buf = Vec::new();
    // `hello` comes at once; after it a client may sit between requests, not forever.
    stream.set_read_timeout(Some(HELLO_TIMEOUT))?;
    loop {
        match read_line(&mut reader, &mut buf)? {
            Line::Eof => return Ok(()),
            Line::TooLong => {
                let r = session.error(None, ErrorCode::TooLong, "line too long");
                return write_line(&mut writer, &r);
            }
            Line::Text if buf.iter().all(u8::is_ascii_whitespace) => {}
            Line::Text => match session.on_line(&buf, provider, pushes) {
                Step::Reply(r) => {
                    write_reply(&mut writer, &session, &r)?;
                    stream.set_read_timeout(Some(IDLE_TIMEOUT))?;
                }
                Step::Close(r) => return write_reply(&mut writer, &session, &r),
                Step::Subscribe(r, topics) => {
                    // Follow before answering, so no change after the answer is missed.
                    let _following = hub.following(&topics);
                    let feed = hub.subscribe(topics);
                    write_reply(&mut writer, &session, &r)?;
                    return serve_feed(stream, &mut writer, &feed);
                }
            },
        }
    }
}

/// The feed of a subscribed connection, until the client goes away. The connection
/// is one-way now: a reader thread watches it, and its end, or anything the client
/// sends, ends the feed. So a client that left gives its slot back even when nothing
/// it follows ever changes, and one that sends a request gets the connection closed
/// rather than an answer it would wait for.
fn serve_feed(
    stream: &UnixStream,
    writer: &mut BufWriter<&UnixStream>,
    feed: &Receiver<Changed>,
) -> io::Result<()> {
    let gone = Arc::new(AtomicBool::new(false));
    let mut watch = stream.try_clone()?;
    watch.set_read_timeout(None)?;
    let flag = Arc::clone(&gone);
    std::thread::spawn(move || {
        // One byte, its end, or an error: any of them ends the feed.
        let _ = watch.read(&mut [0u8; 1]);
        flag.store(true, Ordering::SeqCst);
    });
    let result = loop {
        if gone.load(Ordering::SeqCst) {
            break Ok(());
        }
        match feed.recv_timeout(FEED_CHECK) {
            Ok(changed) => {
                if let Err(e) = write_line(writer, &changed) {
                    break Err(e);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        }
    };
    // Ends the watcher's read too, if the client is still there.
    let _ = stream.shutdown(Shutdown::Both);
    result
}

/// Write a response, unless it is over the line cap: then its failure instead, so
/// the client is never sent a line it must refuse.
fn write_reply<W: Write>(w: &mut W, session: &Session, r: &Response) -> io::Result<()> {
    let mut line = line::encode(r)?;
    // Without its newline.
    let len = line.len() - 1;
    if len > MAX_LINE_BYTES {
        let f = session.error(
            r.id,
            ErrorCode::Internal,
            format!("the reply is {len} bytes, over the {MAX_LINE_BYTES}-byte line limit"),
        );
        line = line::encode(&f)?;
    }
    line::send(w, &line)
}

fn write_line<W: Write>(w: &mut W, value: &impl serde::Serialize) -> io::Result<()> {
    line::send(w, &line::encode(value)?)
}
