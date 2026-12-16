//! tmux's event source: one control-mode client per server, in a session of tde's
//! own.
//!
//! `tmux -C` prints a line for every change to the server's tree (`%sessions-changed`,
//! `%window-add`, `%layout-change`, `%session-window-changed`, ...), a few
//! milliseconds after it. Pane title, command and directory have no notification;
//! a format subscription (`refresh-client -B`) over the whole server covers them, on
//! tmux's one-second subscription timer. Every line that may change the tree is a
//! [`Note::Changed`]; the daemon re-reads the tree.
//!
//! The client must change nothing the user sees:
//!
//! - **Its own session.** Attached to a user's session it would keep it alive
//!   (`destroy-unattached`), and a command run from that session's panes without
//!   `-c` would resolve to it instead of the user's client. So it attaches to
//!   [`CONTROL_SESSION`] (`_tde`), created detached, marked with [`CONTROL_OPTION`]
//!   (`@tde-control 1`), which every tde surface hides. `_tde` is destroyed when the
//!   client leaves (`destroy-unattached on`), and killed when it is the only session
//!   left, so tde never keeps a server running that the user emptied.
//! - **No size.** `-f ignore-size,no-output`: it never resizes a window and is sent
//!   no pane output. Never `read-only`: on tmux 3.7 and later a read-only client
//!   makes `send-keys` from the command line fail.
//! - **No focus.** It runs no command that selects a window or pane.
//! - **Never where you land.** With `detach-on-destroy off` (or `next`, `previous`)
//!   tmux moves a client whose session ends to another session, and `prefix (` and
//!   `)` cycle through every session: either can bring a user's client to `_tde`. A
//!   client that is not a control client and lands there is sent on to the next
//!   session at once ([`Line::Landed`]).
//!
//! tmux before [`MIN_VERSION`] (3.2: subscriptions, `attach -f`) has no source;
//! the daemon polls it as before.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use super::events::{Note, Sink, Source};

/// The session tde's control client attaches to.
pub const CONTROL_SESSION: &str = "_tde";

/// [`CONTROL_OPTION`] as a literal, for `concat!` in this crate's tmux formats.
macro_rules! control_option {
    () => {
        "@tde-control"
    };
}
pub(crate) use control_option;

/// The user option that marks [`CONTROL_SESSION`], `1` on it. Surfaces hide a
/// session by it, and by the name when the option is not set.
pub const CONTROL_OPTION: &str = control_option!();

/// The oldest tmux with an event source: format subscriptions and `attach -f`.
pub const MIN_VERSION: (u32, u32) = (3, 2);

/// The command `_tde`'s one pane runs: it waits on its terminal, which nobody
/// types into, and uses no shell configuration.
const IDLE_COMMAND: &str = "cat";

/// The whole server in one format, subscribed to: every session, window and pane,
/// which are active, each pane's command, title and directory, and the pane options
/// tde marks its own panes with (`@tde-layout`, `@tde-nav`, `@tde-context`,
/// `@tde-cmd`). tmux sends it again when it differs, checked once a second.
///
/// tmux writes a subscription's value raw, on one line of the control stream. Every
/// free-text field (names, title, command, directory, options) is passed through
/// `s/[^ -~]/?/`, which turns control characters (newline among them) and anything
/// outside printable ASCII into `?`: a directory named `a<newline>%exit` would
/// otherwise put a forged `%exit` or `%client-session-changed` line in the stream.
/// The value is only compared, never read, so the substitution loses nothing. (A
/// `[[:cntrl:]]` class would not do: a colon in the pattern ends the modifier.)
const TREE: &str = concat!(
    "#{S:#{session_id}=#{s/[^ -~]/?/:session_name}",
    "#{W:@#{window_id}#{?window_active,*,}=#{s/[^ -~]/?/:window_name}",
    "#{P:#{pane_id}#{?pane_active,*,}:#{s/[^ -~]/?/:pane_current_command}",
    ":#{s/[^ -~]/?/:pane_title}:#{s/[^ -~]/?/:pane_current_path}",
    ":#{s/[^ -~]/?/:@tde-layout}#{s/[^ -~]/?/:@tde-nav}",
    "#{s/[^ -~]/?/:@tde-context}#{s/[^ -~]/?/:@tde-cmd};}}|}",
);

/// Whether a session is tde's own: marked with [`CONTROL_OPTION`], or named
/// [`CONTROL_SESSION`].
pub fn is_control_session(name: &str, mark: &str) -> bool {
    mark == "1" || name == CONTROL_SESSION
}

/// Whether `tmux -V`'s answer (`tmux 3.2a`, `tmux next-3.6`, `tmux master`) is a
/// tmux with an event source. A build that names no version (`master`, OpenBSD's
/// own `openbsd-7.6`) is taken as recent.
pub fn version_ok(v: &str) -> bool {
    let v = v.trim();
    let Some(rest) = v.strip_prefix("tmux ") else {
        return false;
    };
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if rest.starts_with("openbsd") || rest.starts_with("master") {
        return true;
    }
    let mut parts = digits.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= MIN_VERSION,
        (Some(Ok(major)), None) => major > MIN_VERSION.0,
        _ => false,
    }
}

/// What a control-mode line means for the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A notification that may change the tree, by its name (`%window-add`).
    Changed(String),
    /// The client is leaving (`%exit`, with tmux's reason).
    Exit(String),
    /// Another client came to `_tde` (`%client-session-changed`): by name.
    Landed(String),
    /// Anything else: a command's reply, output, or a notification of no interest.
    Other,
}

/// The notifications that may change what tde shows of the tree. Pane output,
/// pastes, messages and other clients detaching do not.
const TREE_NOTES: &[&str] = &[
    "%sessions-changed",
    "%session-renamed",
    "%session-window-changed",
    "%window-add",
    "%window-close",
    "%window-renamed",
    "%window-pane-changed",
    "%unlinked-window-add",
    "%unlinked-window-close",
    "%unlinked-window-renamed",
    "%layout-change",
    "%client-session-changed",
    "%client-detached",
    "%pane-mode-changed",
    "%subscription-changed",
];

/// Read one line outside a command's reply.
pub fn classify(line: &str) -> Line {
    let name = line.split(' ').next().unwrap_or_default();
    if name == "%exit" {
        return Line::Exit(
            line.strip_prefix("%exit")
                .unwrap_or_default()
                .trim()
                .to_owned(),
        );
    }
    if name == "%client-session-changed"
        && let Some(rest) = line.strip_prefix("%client-session-changed ")
        // `<client> <session id> <name>`: a client's name has no spaces, a
        // session's may.
        && let Some((client, session)) = rest
            .split_once(' ')
            .and_then(|(client, tail)| Some((client, tail.split_once(' ')?.1)))
        && session == CONTROL_SESSION
    {
        return Line::Landed(client.to_owned());
    }
    if TREE_NOTES.contains(&name) {
        return Line::Changed(name.to_owned());
    }
    Line::Other
}

/// Send `client`, which came to `_tde`, on to the next session, unless it is a
/// control client (tde's own, or another tde's). Run beside the reader: it asks tmux.
fn send_away(socket: &str, client: &str) {
    let control = tmux(
        socket,
        &[
            "display-message",
            "-c",
            client,
            "-p",
            "#{client_control_mode}",
        ],
    );
    if control.is_ok_and(|mode| mode.trim() == "0") {
        let _ = tmux(socket, &["switch-client", "-c", client, "-n"]);
    }
}

/// A running control client. Dropping it ends the client, and tmux destroys `_tde`.
pub struct Control {
    child: Child,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

impl std::fmt::Debug for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Control")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl Source for Control {
    fn describe(&self) -> &'static str {
        "tmux control mode"
    }
}

/// `tmux -S <socket> <args>`, with no `$TMUX` or `$TMUX_PANE`: as arguments,
/// never through a shell. Standard output on success, standard error on failure.
fn tmux(socket: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("tmux")
        .arg("-S")
        .arg(socket)
        .args(args)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("tmux: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "tmux: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Whether every session on the server is tde's own; `None` when it cannot be read.
fn only_control_left(socket: &str) -> Option<bool> {
    let out = tmux(
        socket,
        &[
            "list-sessions",
            "-F",
            &format!("#{{{CONTROL_OPTION}}}|~|#{{session_name}}"),
        ],
    )
    .ok()?;
    Some(out.lines().filter(|l| !l.is_empty()).all(|l| {
        let (mark, name) = l.split_once("|~|").unwrap_or((l, ""));
        is_control_session(name, mark)
    }))
}

impl Control {
    /// Start the control client of the tmux server at `socket`, sending what it
    /// reports to `sink`; [`Note::Gone`] when it ends. Fails, starting nothing, when
    /// tmux is older than [`MIN_VERSION`] or the server is not running or holds no
    /// session of the user's: a control client never starts or keeps a server.
    pub fn connect(socket: &str, sink: Sink) -> Result<Self, String> {
        // Named with its server, though `-V` ignores it: so every call names the
        // server it is for.
        let version = Command::new("tmux")
            .arg("-S")
            .arg(socket)
            .arg("-V")
            .output()
            .map_err(|e| format!("tmux: {e}"))?;
        let version = String::from_utf8_lossy(&version.stdout);
        if !version_ok(&version) {
            return Err(format!(
                "{} has no control-mode events (3.2 or later has)",
                version.trim()
            ));
        }
        match only_control_left(socket) {
            None => return Err("no tmux server running".to_owned()),
            Some(true) => {
                // tde's session alone keeps a server the user emptied: let it go.
                let _ = tmux(socket, &["kill-session", "-t", &exact()]);
                return Err("no sessions on the tmux server".to_owned());
            }
            Some(false) => {}
        }
        if tmux(socket, &["has-session", "-t", &exact()]).is_err() {
            // Another daemon on this server may have made it meanwhile: then the
            // session is there either way. A server that died since the look above
            // is started again by this, as `_tde` alone; the client lets it go
            // once attached (it looks at the server then).
            let made = tmux(
                socket,
                &[
                    "new-session",
                    "-d",
                    "-s",
                    CONTROL_SESSION,
                    "-x",
                    "80",
                    "-y",
                    "24",
                    IDLE_COMMAND,
                ],
            );
            if let Err(e) = made
                && tmux(socket, &["has-session", "-t", &exact()]).is_err()
            {
                return Err(e);
            }
        }
        tmux(
            socket,
            &["set-option", "-t", &exact_pane(), CONTROL_OPTION, "1"],
        )?;
        let mut child = Command::new("tmux")
            .arg("-S")
            .arg(socket)
            .args([
                "-C",
                "attach-session",
                "-t",
                &exact(),
                "-f",
                "ignore-size,no-output",
            ])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("tmux -C: {e}"))?;
        let stdout = child.stdout.take().ok_or("tmux -C: no output")?;
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let control = Self {
            child,
            stdin: Arc::clone(&stdin),
        };
        // Destroyed when this client leaves; it goes when its session does, never
        // to a session of the user's (the user's own `detach-on-destroy` may say
        // otherwise); the whole tree, subscribed.
        control.send(&format!(
            "set-option -t {t} destroy-unattached on ; set-option -t {t} detach-on-destroy on ; \
             refresh-client -B 'tree::{TREE}'",
            t = exact_pane()
        ))?;
        let socket = socket.to_owned();
        std::thread::Builder::new()
            .name("tmux-control".to_owned())
            .spawn(move || read_lines(stdout, &socket, &stdin, &sink))
            .map_err(|e| format!("tmux -C: {e}"))?;
        Ok(control)
    }

    /// Send one command line.
    fn send(&self, line: &str) -> Result<(), String> {
        send(&self.stdin, line)
    }
}

/// Write one command line to the control client's input, unless it is closed.
fn send(stdin: &Mutex<Option<ChildStdin>>, line: &str) -> Result<(), String> {
    let mut stdin = stdin.lock().unwrap_or_else(PoisonError::into_inner);
    let s = stdin.as_mut().ok_or("tmux -C: closed")?;
    s.write_all(format!("{line}\n").as_bytes())
        .and_then(|()| s.flush())
        .map_err(|e| format!("tmux -C: {e}"))
}

/// `_tde`, matched exactly, where tmux takes a session.
fn exact() -> String {
    format!("={CONTROL_SESSION}")
}

/// `_tde`, matched exactly, where tmux takes a pane (`set-option -t`).
fn exact_pane() -> String {
    format!("={CONTROL_SESSION}:")
}

/// Read the client's lines until it ends, telling `sink`.
fn read_lines(
    stdout: std::process::ChildStdout,
    socket: &str,
    stdin: &Mutex<Option<ChildStdin>>,
    sink: &Sink,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut in_reply = false;
    // Whether the server was looked at once this client was attached: a session
    // closed while it attached sent it no `%sessions-changed`.
    let mut looked = false;
    let why = loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break "the tmux control client ended".to_owned(),
            Ok(_) => {}
            Err(e) => break format!("tmux -C: {e}"),
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        // A command's reply is between `%begin` and `%end` or `%error`; no
        // notification comes inside one.
        if line.starts_with("%begin ") {
            in_reply = true;
            continue;
        }
        if in_reply {
            in_reply = !(line.starts_with("%end ") || line.starts_with("%error "));
            if !in_reply && !looked {
                // The first reply is the attach's: from here every change is told.
                looked = true;
                if only_control_left(socket) == Some(true) {
                    let _ = send(stdin, &format!("kill-session -t {}", exact()));
                }
            }
            continue;
        }
        match classify(line) {
            Line::Exit(reason) => {
                break if reason.is_empty() {
                    "the tmux control client was detached".to_owned()
                } else {
                    format!("the tmux control client was detached: {reason}")
                };
            }
            Line::Changed(name) => {
                if name == "%sessions-changed" && only_control_left(socket) == Some(true) {
                    // The user closed their last session: tde's must not keep the
                    // server running. tmux then detaches this client.
                    let _ = send(stdin, &format!("kill-session -t {}", exact()));
                }
                let _ = sink.send(Note::Changed(name));
            }
            Line::Landed(client) => {
                let socket = socket.to_owned();
                let _ = std::thread::Builder::new()
                    .name("tmux-send-away".to_owned())
                    .spawn(move || send_away(&socket, &client));
            }
            Line::Other => {}
        }
    };
    let _ = sink.send(Note::Gone(why));
}

impl Drop for Control {
    fn drop(&mut self) {
        // Closing its input ends the client; tmux then destroys `_tde`.
        self.stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_from_3_2_have_events() {
        for v in [
            "tmux 3.2",
            "tmux 3.2a",
            "tmux 3.8\n",
            "tmux next-3.9",
            "tmux master",
            "tmux openbsd-7.6",
            "tmux 4.0",
        ] {
            assert!(version_ok(v), "{v}");
        }
        for v in ["tmux 3.1c", "tmux 2.9a", "tmux 3", "", "screen 4.9", "tmux"] {
            assert!(!version_ok(v), "{v}");
        }
    }

    #[test]
    fn tree_notifications_change_and_the_rest_do_not() {
        assert_eq!(
            classify("%window-add @3"),
            Line::Changed("%window-add".into())
        );
        assert_eq!(
            classify("%subscription-changed tree $0 - - - : x"),
            Line::Changed("%subscription-changed".into())
        );
        assert_eq!(
            classify("%client-session-changed /dev/pts/3 $1 work"),
            Line::Changed("%client-session-changed".into())
        );
        assert_eq!(
            classify("%client-session-changed /dev/pts/3 $2 _tde"),
            Line::Landed("/dev/pts/3".to_owned())
        );
        assert_eq!(classify("%output %1 hi"), Line::Other);
        // Attached counts change: the tree says whether a session is attached.
        assert_eq!(
            classify("%client-detached /dev/pts/3"),
            Line::Changed("%client-detached".to_owned())
        );
        assert_eq!(
            classify("%client-session-changed /dev/pts/3 $4 x _tde"),
            Line::Changed("%client-session-changed".to_owned())
        );
        assert_eq!(classify("%exit"), Line::Exit(String::new()));
        assert_eq!(
            classify("%exit server exited"),
            Line::Exit("server exited".into())
        );
    }

    #[test]
    fn every_free_text_field_of_the_tree_is_sanitized() {
        for field in [
            "session_name",
            "window_name",
            "pane_current_command",
            "pane_title",
            "pane_current_path",
            "@tde-layout",
            "@tde-nav",
            "@tde-context",
            "@tde-cmd",
        ] {
            assert!(
                TREE.contains(&format!("#{{s/[^ -~]/?/:{field}}}")),
                "{field} is not sanitized"
            );
            assert!(!TREE.contains(&format!("#{{{field}}}")), "{field} is raw");
        }
    }

    #[test]
    fn the_control_session_is_known_by_its_mark_or_its_name() {
        assert!(is_control_session("_tde", ""));
        assert!(is_control_session("renamed", "1"));
        assert!(!is_control_session("work", ""));
        assert!(!is_control_session("work", "0"));
    }
}
