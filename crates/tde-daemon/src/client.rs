//! The connecting side: a checked connection, requests, and the change feed.

use std::fs;
use std::io::BufReader;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use tde_proto::ipc::{Changed, Get, MAX_SAFE_INTEGER, Op, Reply, Request, Response, Topic};

use crate::DaemonError;
use crate::line::{self, Line, read_line};
use crate::peer;

/// How often [`ensure`] tries the socket while a new daemon starts.
const RETRY_EVERY: Duration = Duration::from_millis(25);

/// How long a request waits for its reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// A connection to the daemon, after `hello`.
#[derive(Debug)]
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    ipc: u32,
    next_id: u64,
    server: String,
    /// Whether `hello` is done: from then on every reply carries `ipc` in `v`.
    greeted: bool,
}

/// What a failed write of a request says it was doing; see [`DaemonError::unsent`].
pub const WRITE_WHAT: &str = "writing to the daemon";

impl Client {
    /// Connect to the socket at `path` and say `hello` as `client`.
    ///
    /// Refuses a path that is not a socket, or is another user's, and a peer of
    /// another uid.
    pub fn connect(path: &Path, client: &str) -> Result<Self, DaemonError> {
        Self::connect_within(path, client, REPLY_TIMEOUT)
    }

    /// [`Client::connect`], waiting at most `timeout` for each reply (`hello`'s
    /// included) instead of 30 seconds: a surface that has its own way to read
    /// gives up on a wedged daemon fast. A reply that does not come in time fails
    /// its request with an I/O error.
    pub fn connect_within(
        path: &Path,
        client: &str,
        timeout: Duration,
    ) -> Result<Self, DaemonError> {
        let m = fs::symlink_metadata(path)
            .map_err(DaemonError::io(format!("reading {}", path.display())))?;
        if !m.file_type().is_socket() {
            return Err(DaemonError::Unsafe {
                path: path.into(),
                why: "not a socket".into(),
            });
        }
        peer::check_owner(path)?;
        let stream = UnixStream::connect(path)
            .map_err(DaemonError::io(format!("connecting to {}", path.display())))?;
        if !peer::is_own_peer(&stream) {
            return Err(DaemonError::Unsafe {
                path: path.into(),
                why: "the daemon runs as another user".into(),
            });
        }
        stream
            .set_read_timeout(Some(timeout))
            .map_err(DaemonError::io("setting a read timeout"))?;
        let writer = stream
            .try_clone()
            .map_err(DaemonError::io("cloning the socket"))?;
        let mut c = Self {
            reader: BufReader::new(stream),
            writer,
            ipc: tde_proto::ipc::IPC_VERSION,
            next_id: 1,
            server: String::new(),
            greeted: false,
        };
        match c.call(Op::hello(client))? {
            Reply::Hello { server, ipc } => {
                c.ipc = ipc;
                c.server = server;
                c.greeted = true;
                Ok(c)
            }
            other => Err(DaemonError::Protocol(format!(
                "unexpected reply to hello: {other:?}"
            ))),
        }
    }

    /// The daemon's name and version, from its `hello`.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The version both sides chose.
    pub const fn ipc(&self) -> u32 {
        self.ipc
    }

    /// Send `op` and wait for its reply.
    pub fn request(&mut self, op: Op) -> Result<Response, DaemonError> {
        let id = self.next_id;
        self.next_id = if id >= MAX_SAFE_INTEGER { 1 } else { id + 1 };
        let req = Request {
            v: self.ipc,
            id: Some(id),
            op,
        };
        let line = line::encode(&req)
            .map_err(|e| DaemonError::Protocol(format!("encoding a request: {e}")))?;
        line::send(&mut self.writer, &line).map_err(DaemonError::io(WRITE_WHAT))?;
        loop {
            let value = self.read_value()?;
            // A subscribed connection may interleave changes; this client does not
            // subscribe while it makes requests, so skip any it sees.
            if value.get("type").and_then(Value::as_str) == Some("changed") {
                continue;
            }
            let r: Response = serde_json::from_value(value)
                .map_err(|e| DaemonError::Protocol(format!("unreadable reply: {e}")))?;
            if self.greeted && r.v != self.ipc {
                return Err(DaemonError::Protocol(format!(
                    "a reply in version {} on a connection that chose {}",
                    r.v, self.ipc
                )));
            }
            if r.id == Some(id) || r.id.is_none() {
                return Ok(r);
            }
        }
    }

    /// Send `op` and return its result, or the daemon's failure as an error.
    pub fn call(&mut self, op: Op) -> Result<Reply, DaemonError> {
        match self.request(op)?.result {
            Ok(Some(r)) => Ok(r),
            Ok(None) => Err(DaemonError::Protocol("a reply without a result".into())),
            Err(f) => Err(DaemonError::Failed(f)),
        }
    }

    /// `get what`.
    pub fn get(&mut self, what: Get) -> Result<Reply, DaemonError> {
        self.call(Op::Get { what })
    }

    /// Follow `topics`: the connection becomes a [`Feed`].
    pub fn subscribe(mut self, topics: Vec<Topic>) -> Result<Feed, DaemonError> {
        match self.call(Op::Subscribe { topics })? {
            Reply::Subscribed { .. } => {}
            other => {
                return Err(DaemonError::Protocol(format!(
                    "unexpected reply to subscribe: {other:?}"
                )));
            }
        }
        self.reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(DaemonError::io("clearing the read timeout"))?;
        Ok(Feed { client: self })
    }

    fn read_value(&mut self) -> Result<Value, DaemonError> {
        let mut buf = Vec::new();
        match read_line(&mut self.reader, &mut buf)
            .map_err(DaemonError::io("reading from the daemon"))?
        {
            Line::Text => serde_json::from_slice(&buf)
                .map_err(|e| DaemonError::Protocol(format!("not JSON: {e}"))),
            Line::Eof => Err(DaemonError::Closed),
            Line::TooLong => Err(DaemonError::Protocol("a line too long".into())),
        }
    }
}

/// The change feed of a subscribed connection: one [`Changed`] per change, until
/// the daemon goes away.
#[derive(Debug)]
pub struct Feed {
    client: Client,
}

impl Iterator for Feed {
    type Item = Result<Changed, DaemonError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.client.read_value() {
            Ok(v) => Some(
                serde_json::from_value(v)
                    .map_err(|e| DaemonError::Protocol(format!("not a change: {e}"))),
            ),
            Err(DaemonError::Closed) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

/// A connection to the daemon at `path`, starting one if none answers: `start` is
/// called once, then the socket is retried until `wait` runs out.
pub fn ensure(
    path: &Path,
    client: &str,
    start: impl FnOnce() -> std::io::Result<()>,
    wait: Duration,
) -> Result<Client, DaemonError> {
    if let Ok(c) = Client::connect(path, client) {
        return Ok(c);
    }
    start().map_err(DaemonError::io("starting the daemon"))?;
    let deadline = Instant::now() + wait;
    loop {
        match Client::connect(path, client) {
            Ok(c) => return Ok(c),
            // A socket of the wrong kind or owner will not fix itself.
            Err(e @ DaemonError::Unsafe { .. }) => return Err(e),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => std::thread::sleep(RETRY_EVERY),
        }
    }
}
