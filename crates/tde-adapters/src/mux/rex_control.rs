//! Rex's event source: the server's control API (`session.attach_all`), with
//! `rex events` as the fallback.
//!
//! - **Control API.** A WebSocket on the server's Unix socket (`GET /api/control`,
//!   subprotocol `rex.control.v1`): `hello`, the server's `welcome` (its API
//!   revision), then `session.attach_all` with scope `all`. The response is a snapshot
//!   with a `seq`; every event after it carries the next `seq`, with no gaps. A gap,
//!   a server that falls more than 8 MiB behind (it closes the connection), or a
//!   server that stops all end the source ([`Note::Gone`]): the daemon polls,
//!   connects again and reads in full. Used from API revision [`MIN_REVISION`],
//!   the one it was built and tested against.
//! - **`rex events`.** A server reached another way (a host label, a TCP or tailnet
//!   address), an older revision, an attach that gives no `seq` (no gap could be
//!   told), or a platform without Unix sockets: `rex events --json --all`, the same
//!   events with no `seq`. Why is in the source's description (`get pollers`).
//!
//! Every `rex` call is a client of its own and produces `client_*` events, tde's
//! reads included: those never trigger a read ([`classify`]), or tde would feed
//! itself. So does the hidden terminal `rex.exec.session` runs tde's `ps` on
//! another server in: every event of a block created with Rex's `exec` label is
//! ignored until it closes. A tree change also drops what the shared Rex cache holds of it
//! ([`super::rex_poll`]): the listings, or the block whose process, title or
//! directory changed, so the read it triggers asks Rex.
//!
//! The same events carry the agents' program status (OSC 7501), which `tde hook rex
//! events` reads from a `rex events` pipe: a [`Tap`] gets every event as that pipe
//! would print it, so the daemon reads one stream for both.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use serde_json::Value;

use super::events::{Note, Sink, Source};
use super::rex_poll::{RexCache, RexPoller};

/// The oldest control API revision tde speaks: the one it was built and tested
/// against. Older servers get `rex events`.
pub const MIN_REVISION: u64 = 37;

/// Gets every event, as one `rex events --json` line.
pub type Tap = Box<dyn Fn(&str) + Send + Sync>;

/// What one event means for the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Nothing tde shows: a client's own comings and goings (every `rex` call is a
    /// client), a bell, a program's status.
    Ignore,
    /// Sessions, windows, blocks, labels or focus changed: named by the event.
    Listing(String),
    /// A terminal block's process, title or directory changed, or its program
    /// exited.
    Block {
        /// The block.
        id: String,
        /// The event.
        name: String,
    },
}

/// The block events that change what tde shows of a block.
const BLOCK_EVENTS: &[&str] = &[
    "process_changed",
    "title_changed",
    "pwd_changed",
    "child_exited",
];

/// What `event` (a `rex events --json` line, or a control API event's payload)
/// means for the tree.
pub fn classify(event: &Value) -> Kind {
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind.starts_with("client_") || kind == "tailscale_status_changed" {
        return Kind::Ignore;
    }
    if kind != "session_event" {
        return Kind::Listing(kind.to_owned());
    }
    let inner = event.pointer("/payload/event").unwrap_or(&Value::Null);
    let name = inner
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name.starts_with("client_") {
        return Kind::Ignore;
    }
    if name != "block_event" {
        return Kind::Listing(name.to_owned());
    }
    let block = inner.get("payload").unwrap_or(&Value::Null);
    let what = block
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match block.get("block_id").and_then(Value::as_str) {
        Some(id) if BLOCK_EVENTS.contains(&what) => Kind::Block {
            id: id.to_owned(),
            name: what.to_owned(),
        },
        _ => Kind::Ignore,
    }
}

/// The label Rex gives the terminal `rex.exec.session` runs a command in: a block in
/// no window, which no listing shows. tde's own read of another server's processes
/// runs one ([`super::rex_poll::BATCH`]).
const EXEC_LABEL: &str = "exec";

/// The terminal flavor of a `rex.exec.session` block.
const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";

/// The `rex.exec.session` blocks open now: created with [`EXEC_LABEL`], in no
/// window, so nothing they do changes what tde shows. Without this, tde's own read
/// of another server would announce itself as a change, and every read would set
/// off another.
#[derive(Debug, Default)]
struct ExecBlocks(std::sync::Mutex<std::collections::HashSet<String>>);

impl ExecBlocks {
    /// Whether `event` is of an exec block: its creation, anything it does, or its
    /// close (which forgets it).
    fn ignores(&self, event: &Value) -> bool {
        let Some(inner) = event
            .pointer("/payload/event")
            .filter(|_| event.get("type").and_then(Value::as_str) == Some("session_event"))
        else {
            return false;
        };
        let name = inner
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let payload = inner.get("payload").unwrap_or(&Value::Null);
        let Some(id) = payload.get("block_id").and_then(Value::as_str) else {
            return false;
        };
        let field = |k: &str| payload.get(k).and_then(Value::as_str);
        let mut open = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if name == "block_created"
            && field("label") == Some(EXEC_LABEL)
            && field("flavor") == Some(SHELL_FLAVOR)
        {
            open.insert(id.to_owned());
            return true;
        }
        if name == "block_closed" {
            return open.remove(id);
        }
        open.contains(id)
    }

    /// Forget every exec block: a new connection sees none of the old one's close
    /// events, so a block still in the set would mute a block id forever.
    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// What a running source tells: [`Note`]s to the daemon, every line to the tap, and
/// tree changes to the shared Rex cache.
struct Handler {
    sink: Sink,
    tap: Option<Tap>,
    poll: RexPoller,
    exec: ExecBlocks,
}

impl Handler {
    /// The handler of `server`'s events (`None`: this machine's own server), with
    /// the shared Rex cache in `cache`.
    fn new(
        server: Option<&str>,
        cache: Option<&std::path::Path>,
        sink: Sink,
        tap: Option<Tap>,
    ) -> Self {
        let poll = RexPoller::new(cache.map(|d| RexCache::new(d, None)));
        let poll = match server {
            Some(s) => poll.for_server(s),
            None => poll,
        };
        Self {
            sink,
            tap,
            poll,
            exec: ExecBlocks::default(),
        }
    }

    /// A connection starts: what an earlier one knew of exec blocks is dropped.
    fn connected(&self) {
        self.exec.clear();
    }

    /// Pass on one event: to the tap, and as a change when it is one.
    fn handle(&self, event: &Value, line: &str) {
        if let Some(tap) = &self.tap {
            tap(line);
        }
        if self.exec.ignores(event) {
            return;
        }
        match classify(event) {
            Kind::Ignore => {}
            Kind::Listing(name) => {
                self.poll.changed();
                let _ = self.sink.send(Note::Changed(name));
            }
            Kind::Block { id, name } => {
                self.poll.blocks_changed(&[&id]);
                let _ = self.sink.send(Note::Changed(name));
            }
        }
    }

    /// The source ended, and why.
    fn gone(&self, why: String) {
        let _ = self.sink.send(Note::Gone(why));
    }
}

/// A running Rex event source. Dropping it closes the connection or ends the
/// `rex events` process.
pub struct Events {
    describe: String,
    stop: Stop,
}

/// How a running source is ended.
enum Stop {
    #[cfg(unix)]
    Socket(std::os::unix::net::UnixStream),
    Child(Child),
}

impl std::fmt::Debug for Events {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Events")
            .field("describe", &self.describe)
            .finish_non_exhaustive()
    }
}

impl Source for Events {
    fn describe(&self) -> &str {
        &self.describe
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        match &mut self.stop {
            #[cfg(unix)]
            Stop::Socket(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            Stop::Child(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// `rex` with `-S <server>` when one is named, never starting a server: the one
/// on `PATH`, or Rex's own ([`crate::runner::resolve`]).
fn rex(server: Option<&str>) -> Command {
    let mut cmd = Command::new(crate::runner::resolve("rex"));
    if let Some(s) = server {
        cmd.args(["-S", s]);
    }
    cmd.args(["--autostart=false", "--color", "never"]);
    cmd
}

/// Follow Rex `server` (`None`: this machine's own), sending what changes to
/// `sink` and every event to `tap`; `cache` is the shared Rex cache's directory
/// ([`super::Env::rex_cache`]). The control API where the server has it, else
/// `rex events`. Fails, starting nothing, when no server answers.
pub fn connect(
    server: Option<&str>,
    cache: Option<&std::path::Path>,
    sink: Sink,
    tap: Option<Tap>,
) -> Result<Events, String> {
    let handler = Handler::new(server, cache, sink, tap);
    #[cfg(unix)]
    {
        if let Some(path) = socket_path(server) {
            match control::connect(&path, handler) {
                Ok(events) => return Ok(events),
                Err(control::Failed::Refused(why)) => return Err(why),
                Err(control::Failed::Older(handler, why)) => {
                    return stream(server, *handler).map(|mut e| {
                        e.describe = format!("rex events ({why})");
                        e
                    });
                }
            }
        }
    }
    stream(server, handler)
}

/// [`connect`] through `rex events` only, whatever the server speaks.
pub fn connect_stream(
    server: Option<&str>,
    cache: Option<&std::path::Path>,
    sink: Sink,
    tap: Option<Tap>,
) -> Result<Events, String> {
    stream(server, Handler::new(server, cache, sink, tap))
}

/// The Unix socket of `server`: a path as given, else the endpoint `rex server
/// status` reports. `None` when it is not a Unix socket, or no server answers.
#[cfg(unix)]
fn socket_path(server: Option<&str>) -> Option<String> {
    if let Some(s) = server {
        if s.starts_with('/') {
            return Some(s.to_owned());
        }
        if let Some(p) = unix_url_path(s) {
            return Some(p);
        }
    }
    let out = rex(server)
        .args(["--timeout", "3s", "server", "status", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let status: Value = serde_json::from_slice(&out.stdout).ok()?;
    let endpoint = status.get("endpoint")?.as_str()?;
    endpoint
        .starts_with("unix://")
        .then(|| unix_url_path(endpoint))?
}

/// The socket of the local default Rex server, from the environment alone, with no
/// server asked: `$REX_RUNTIME_DIR/server.sock` when `rex_runtime` (that variable)
/// is set, else `$XDG_RUNTIME_DIR/rex/server.sock` from `xdg_runtime`. `None` when
/// neither is set, as on macOS, where only `rex server status` names it.
pub fn local_socket(rex_runtime: Option<&str>, xdg_runtime: Option<&str>) -> Option<String> {
    let dir = |d: Option<&str>| {
        d.filter(|d| !d.is_empty())
            .map(|d| d.trim_end_matches('/').to_owned())
    };
    if let Some(d) = dir(rex_runtime) {
        return Some(format!("{d}/server.sock"));
    }
    dir(xdg_runtime).map(|d| format!("{d}/rex/server.sock"))
}

/// The path of a `unix://` or `unix:` server address, percent-decoded: Rex sets
/// `$REX_SERVER` to a URL, so the space in macOS's `Application Support` arrives as
/// `%20`. A `%` not followed by two hex digits stays as it is. `None` when `s` is not
/// such an address, or decodes to bytes that are not UTF-8.
pub fn unix_url_path(s: &str) -> Option<String> {
    let p = s
        .strip_prefix("unix://")
        .or_else(|| s.strip_prefix("unix:"))?;
    let b = p.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            )
        {
            // Two hex digits are below 256.
            out.push(u8::try_from(hi * 16 + lo).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `rex events --json --all`, read line by line.
fn stream(server: Option<&str>, handler: Handler) -> Result<Events, String> {
    handler.connected();
    let mut child = rex(server)
        .args(["events", "--json", "--all"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("rex events: {}", crate::runner::explain("rex", e)))?;
    let stdout = child.stdout.take().ok_or("rex events: no output")?;
    // Read beside the output, so a server that says much there never blocks it.
    let stderr = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut why = String::new();
            let _ = std::io::Read::read_to_string(&mut e, &mut why);
            why
        })
    });
    std::thread::Builder::new()
        .name("rex-events".to_owned())
        .spawn(move || {
            let mut lines = BufReader::new(stdout);
            let mut buf = String::new();
            loop {
                buf.clear();
                match lines.read_line(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if let Ok(event) = serde_json::from_str::<Value>(buf.trim_end()) {
                    handler.handle(&event, buf.trim_end());
                }
            }
            let why = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
            let why = why.lines().next().unwrap_or("").trim().to_owned();
            handler.gone(if why.is_empty() {
                "rex events ended".to_owned()
            } else {
                format!("rex events: {why}")
            });
        })
        .map_err(|e| format!("rex events: {e}"))?;
    Ok(Events {
        describe: "rex events".to_owned(),
        stop: Stop::Child(child),
    })
}

#[cfg(unix)]
mod control {
    //! The control API over its WebSocket: just what one client that reads events
    //! needs (RFC 6455 text frames, ping, close; no extensions).

    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::{Events, Handler, MIN_REVISION, Stop};

    /// The subprotocol.
    const PROTOCOL: &str = "rex.control.v1";

    /// The largest message taken: well above Rex's own limit (1 MiB, its
    /// `welcome` says), so a server that raises it still gets through.
    const MAX_MESSAGE: usize = 16 << 20;

    /// How long connecting may take, up to the snapshot.
    const SETUP: Duration = Duration::from_secs(5);

    /// Why the control API could not be followed.
    pub(super) enum Failed {
        /// No server answers there: nothing else is tried.
        Refused(String),
        /// The server does not speak this control API: use `rex events`.
        Older(Box<Handler>, String),
    }

    /// Connect to the control API on the Unix socket `path`, attach to every
    /// session and follow its events on a thread of their own.
    pub(super) fn connect(path: &str, handler: Handler) -> Result<Events, Failed> {
        handler.connected();
        let refused = |e: io::Error| Failed::Refused(format!("rex: {path}: {e}"));
        let stream = UnixStream::connect(path).map_err(refused)?;
        stream.set_read_timeout(Some(SETUP)).map_err(refused)?;
        let mut ws = Ws {
            stream: stream.try_clone().map_err(refused)?,
        };
        let older = |handler: Handler, why: String| Failed::Older(Box::new(handler), why);
        if let Err(e) = ws.handshake() {
            return Err(older(handler, format!("no control API: {e}")));
        }
        let setup = (|| -> io::Result<Result<u64, String>> {
            ws.send(&json!({
                "type": "hello",
                "client": {
                    "kind": "cli",
                    "platform": std::env::consts::OS,
                    "name": "tde",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "api_revision": MIN_REVISION,
            }))?;
            let welcome = ws.message()?.unwrap_or(Value::Null);
            let revision = welcome
                .get("api_revision")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if welcome.get("type").and_then(Value::as_str) != Some("welcome")
                || revision < MIN_REVISION
            {
                return Ok(Err(format!("control API revision {revision}")));
            }
            ws.send(&json!({
                "type": "request",
                "id": "tde-attach",
                "method": "session.attach_all",
                "payload": {"event_scope": "all"},
            }))?;
            // Events may come before the snapshot: the tree is read in full once
            // connected, so only the tap needs them (an agent's status is in no
            // snapshot).
            loop {
                let Some(msg) = ws.message()? else {
                    return Ok(Err("closed before the snapshot".to_owned()));
                };
                if msg.get("type").and_then(Value::as_str) == Some("event")
                    && let Some(tap) = &handler.tap
                {
                    tap(&msg.get("payload").unwrap_or(&Value::Null).to_string());
                }
                if msg.get("id").and_then(Value::as_str) == Some("tde-attach") {
                    return Ok(attach_seq(&msg));
                }
            }
        })();
        let seq = match setup {
            Ok(Ok(seq)) => seq,
            Ok(Err(why)) => return Err(older(handler, why)),
            Err(e) => return Err(Failed::Refused(format!("rex control API: {e}"))),
        };
        let _ = ws.stream.set_read_timeout(None);
        std::thread::Builder::new()
            .name("rex-control".to_owned())
            .spawn(move || follow(&mut ws, seq, &handler))
            .map_err(|e| Failed::Refused(format!("rex control API: {e}")))?;
        Ok(Events {
            describe: "rex control api".to_owned(),
            stop: Stop::Socket(stream),
        })
    }

    /// The `seq` of `session.attach_all`'s response `msg`, which every later event
    /// counts from. A response with none would leave a gap untold, events lost
    /// without a word: the caller then uses `rex events`, and says why where the
    /// source is described (`tde daemon get pollers`).
    pub(super) fn attach_seq(msg: &Value) -> Result<u64, String> {
        if msg.get("error").is_some() || msg.get("type").and_then(Value::as_str) != Some("response")
        {
            return Err(format!("session.attach_all failed: {msg}"));
        }
        msg.get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| "session.attach_all gave no seq, so a gap could not be told".to_owned())
    }

    /// Read events until the connection ends or skips one.
    fn follow(ws: &mut Ws, mut seq: u64, handler: &Handler) {
        let why = loop {
            match ws.message() {
                Ok(Some(msg)) => {
                    if msg.get("type").and_then(Value::as_str) != Some("event") {
                        continue;
                    }
                    // An event without a number cannot be checked for a gap: taken.
                    if let Some(n) = msg.get("seq").and_then(Value::as_u64) {
                        if n <= seq {
                            continue; // in the snapshot already
                        }
                        if n != seq + 1 {
                            break format!("Rex skipped events {}..{}", seq + 1, n - 1);
                        }
                        seq = n;
                    }
                    let event = msg.get("payload").cloned().unwrap_or(Value::Null);
                    handler.handle(&event, &event.to_string());
                }
                Ok(None) => break "the Rex server closed the connection".to_owned(),
                Err(e) => break format!("rex control API: {e}"),
            }
        };
        handler.gone(why);
    }

    /// A WebSocket client on a Unix socket.
    struct Ws {
        stream: UnixStream,
    }

    impl Ws {
        /// The HTTP upgrade to the control API's subprotocol.
        fn handshake(&mut self) -> io::Result<()> {
            let key = base64(&random_bytes::<16>());
            write!(
                self.stream,
                "GET /api/control HTTP/1.1\r\nHost: rex\r\nConnection: Upgrade\r\n\
                 Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n\r\n"
            )?;
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if head.len() > 16 << 10 {
                    return Err(invalid("an answer too long"));
                }
                self.stream.read_exact(&mut byte)?;
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head);
            let status = head.lines().next().unwrap_or_default();
            if status.split(' ').nth(1) != Some("101") {
                return Err(invalid(&format!("answered `{status}`")));
            }
            let protocol = head.lines().find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("sec-websocket-protocol")
                    .then(|| value.trim().to_owned())
            });
            if protocol.as_deref() != Some(PROTOCOL) {
                return Err(invalid("not rex.control.v1"));
            }
            Ok(())
        }

        /// Send `msg` as one text frame.
        fn send(&mut self, msg: &Value) -> io::Result<()> {
            self.frame(0x1, msg.to_string().as_bytes())
        }

        /// One frame from this client: masked, as RFC 6455 requires.
        fn frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
            let mut out = vec![0x80 | opcode];
            let len = payload.len();
            if len < 126 {
                out.push(0x80 | u8::try_from(len).unwrap_or(0));
            } else if let Ok(l) = u16::try_from(len) {
                out.push(0x80 | 126);
                out.extend_from_slice(&l.to_be_bytes());
            } else {
                out.push(0x80 | 127);
                out.extend_from_slice(&(len as u64).to_be_bytes());
            }
            let mask = random_bytes::<4>();
            out.extend_from_slice(&mask);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            self.stream.write_all(&out)
        }

        /// The next message as JSON; `None` once the server closes. Answers pings.
        fn message(&mut self) -> io::Result<Option<Value>> {
            let mut data = Vec::new();
            loop {
                let mut head = [0u8; 2];
                match self.stream.read_exact(&mut head) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                    Err(e) => return Err(e),
                }
                let fin = head[0] & 0x80 != 0;
                if head[0] & 0x70 != 0 {
                    return Err(invalid("a frame with an extension"));
                }
                let opcode = head[0] & 0x0f;
                let len = match head[1] & 0x7f {
                    126 => {
                        let mut l = [0u8; 2];
                        self.stream.read_exact(&mut l)?;
                        usize::from(u16::from_be_bytes(l))
                    }
                    127 => {
                        let mut l = [0u8; 8];
                        self.stream.read_exact(&mut l)?;
                        usize::try_from(u64::from_be_bytes(l)).unwrap_or(usize::MAX)
                    }
                    n => usize::from(n),
                };
                if data.len().saturating_add(len) > MAX_MESSAGE {
                    return Err(invalid("a message too large"));
                }
                let mask = if head[1] & 0x80 == 0 {
                    None
                } else {
                    let mut m = [0u8; 4];
                    self.stream.read_exact(&mut m)?;
                    Some(m)
                };
                let mut payload = vec![0u8; len];
                self.stream.read_exact(&mut payload)?;
                if let Some(m) = mask {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= m[i % 4];
                    }
                }
                match opcode {
                    0x0 | 0x1 => {
                        data.extend_from_slice(&payload);
                        if fin {
                            return serde_json::from_slice(&data)
                                .map(Some)
                                .map_err(|e| invalid(&e.to_string()));
                        }
                    }
                    0x8 => {
                        let _ = self.frame(0x8, &[]);
                        return Ok(None);
                    }
                    0x9 => self.frame(0xA, &payload)?,
                    _ => {}
                }
            }
        }
    }

    /// A protocol error, as an I/O error.
    fn invalid(why: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
    }

    /// Bytes for the handshake key and the frame masks, from the standard
    /// library's per-process random hash keys. Not secret, and need not be: on a
    /// Unix socket a mask protects nothing; RFC 6455 only asks that it vary.
    fn random_bytes<const N: usize>() -> [u8; N] {
        use std::hash::{BuildHasher, Hasher};
        let mut out = [0u8; N];
        for chunk in out.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(u64::from(std::process::id()));
            let bytes = h.finish().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        out
    }

    /// `bytes` in standard base64 (RFC 4648), padded.
    fn base64(bytes: &[u8]) -> String {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(char::from(ABC[((n >> (18 - 6 * i)) & 63) as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_attach_without_seq_is_not_followed() {
            assert_eq!(
                attach_seq(&json!({"type": "response", "id": "tde-attach", "seq": 7})),
                Ok(7)
            );
            let why =
                attach_seq(&json!({"type": "response", "id": "tde-attach"})).expect_err("no seq");
            assert!(why.contains("no seq"), "{why}");
            let why = attach_seq(&json!({"type": "response", "error": {"message": "no"}}))
                .expect_err("an error");
            assert!(why.contains("failed"), "{why}");
        }

        #[test]
        fn base64_is_rfc_4648() {
            assert_eq!(base64(b""), "");
            assert_eq!(base64(b"f"), "Zg==");
            assert_eq!(base64(b"fo"), "Zm8=");
            assert_eq!(base64(b"foo"), "Zm9v");
            assert_eq!(base64(b"foobar"), "Zm9vYmFy");
            assert_eq!(base64(&[0u8; 16]).len(), 24);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn session_event(inner: Value) -> Value {
        json!({"type": "session_event", "payload": {"session_id": "session:s", "event": inner}})
    }

    /// The events of a `rex.exec.session` command (tde reading another server's
    /// processes) are ignored, from its block's creation to its close; a block
    /// made for a window is not.
    #[test]
    fn an_exec_blocks_events_are_ignored_until_it_closes() {
        let exec = ExecBlocks::default();
        let created = |id: &str, label: &str| {
            session_event(json!({"type": "block_created", "payload": {
                "block_id": id, "creator_name": "com.superlogical.terminal",
                "flavor": SHELL_FLAVOR, "label": label}}))
        };
        let changed = |id: &str| {
            session_event(json!({"type": "block_event", "payload": {
                "block_id": id, "name": "process_changed"}}))
        };
        let closed =
            |id: &str| session_event(json!({"type": "block_closed", "payload": {"block_id": id}}));
        assert!(exec.ignores(&created("block:x", EXEC_LABEL)));
        assert!(exec.ignores(&changed("block:x")));
        assert!(!exec.ignores(&changed("block:y")), "another block");
        assert!(exec.ignores(&closed("block:x")));
        assert!(!exec.ignores(&changed("block:x")), "forgotten once closed");
        assert!(!exec.ignores(&created("block:z", "shell")));
        assert!(!exec.ignores(&closed("block:z")));
        assert!(!exec.ignores(&json!({"type": "session_created"})));
    }

    /// A connection that starts again (the control API fell back to `rex events`)
    /// forgets the exec blocks of the one before: their close may never come.
    #[test]
    fn a_new_connection_forgets_the_exec_blocks() {
        let (tx, rx) = std::sync::mpsc::channel();
        let handler = Handler::new(None, None, tx, None);
        let created = session_event(json!({"type": "block_created", "payload": {
            "block_id": "block:x", "flavor": SHELL_FLAVOR, "label": EXEC_LABEL}}));
        let changed = session_event(json!({"type": "block_event", "payload": {
            "block_id": "block:x", "name": "process_changed"}}));
        handler.handle(&created, "");
        handler.handle(&changed, "");
        assert!(rx.try_recv().is_err(), "an exec block's events are ignored");
        handler.connected();
        handler.handle(&changed, "");
        assert!(rx.try_recv().is_ok(), "forgotten on a new connection");
    }

    #[test]
    fn a_unix_server_url_is_percent_decoded() {
        // As Rex sets `$REX_SERVER` on macOS.
        assert_eq!(
            unix_url_path("unix:///path/to/Application%20Support/rex/server.sock").as_deref(),
            Some("/path/to/Application Support/rex/server.sock")
        );
        assert_eq!(
            unix_url_path("unix:/path/to/a%2fb%41.sock").as_deref(),
            Some("/path/to/a/bA.sock")
        );
        // A `%` with no two hex digits after it is kept.
        assert_eq!(
            unix_url_path("unix:///path/100%/x%2").as_deref(),
            Some("/path/100%/x%2")
        );
        assert_eq!(
            unix_url_path("unix:///path/%C3%A9.sock").as_deref(),
            Some("/path/\u{e9}.sock")
        );
        // Bytes that are not UTF-8, and addresses that are not Unix sockets.
        assert_eq!(unix_url_path("unix:///path/%FF.sock"), None);
        assert_eq!(unix_url_path("my-host"), None);
        assert_eq!(unix_url_path("tcp://192.0.2.1:7000"), None);
    }

    #[test]
    fn the_local_socket_comes_from_the_runtime_dirs() {
        assert_eq!(
            local_socket(None, Some("/path/to/run/")).as_deref(),
            Some("/path/to/run/rex/server.sock")
        );
        assert_eq!(
            local_socket(Some("/path/to/rex-run"), Some("/path/to/run")).as_deref(),
            Some("/path/to/rex-run/server.sock")
        );
        assert_eq!(
            local_socket(Some(""), Some("/path/to/run")).as_deref(),
            Some("/path/to/run/rex/server.sock")
        );
        assert_eq!(local_socket(None, None), None);
        assert_eq!(local_socket(Some(""), Some("")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_server_url_names_its_decoded_socket_and_a_path_is_kept() {
        assert_eq!(
            socket_path(Some("unix:///path/to/Application%20Support/s.sock")).as_deref(),
            Some("/path/to/Application Support/s.sock")
        );
        // A bare path is a path: a `%` in it is the file's own.
        assert_eq!(
            socket_path(Some("/path/to/a%20b.sock")).as_deref(),
            Some("/path/to/a%20b.sock")
        );
    }

    #[test]
    fn tree_changes_read_and_clients_never_do() {
        assert_eq!(
            classify(&json!({"type": "session_created", "payload": {}})),
            Kind::Listing("session_created".into())
        );
        assert_eq!(
            classify(&session_event(json!({"type": "session_view_changed"}))),
            Kind::Listing("session_view_changed".into())
        );
        for ignored in [
            json!({"type": "client_joined"}),
            json!({"type": "client_left"}),
            json!({"type": "client_changed"}),
            json!({"type": "client_performed"}),
            json!({"type": "tailscale_status_changed"}),
            session_event(json!({"type": "client_connected"})),
            session_event(json!({"type": "client_disconnected"})),
            session_event(
                json!({"type": "block_event", "payload": {"block_id": "block:b", "name": "bell"}}),
            ),
            session_event(
                json!({"type": "block_event", "payload": {"block_id": "block:b", "name": "program_status_changed"}}),
            ),
        ] {
            assert_eq!(classify(&ignored), Kind::Ignore, "{ignored}");
        }
        assert_eq!(
            classify(&session_event(
                json!({"type": "block_event", "payload": {"block_id": "block:b", "name": "process_changed"}})
            )),
            Kind::Block {
                id: "block:b".into(),
                name: "process_changed".into()
            }
        );
    }
}
