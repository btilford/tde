//! `tde daemon --ensure` end to end: start, reuse, answer, on a scratch state dir.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tde_daemon::{Client, DaemonError, lock_path};
use tde_proto::ipc::{ErrorCode, Get, Reply};

/// Short paths: the socket's has to fit in ~100 bytes.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("dm-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tde(dir: &Path, args: &[&str]) -> Output {
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    Command::new(env!("CARGO_BIN_EXE_tde"))
        .arg("--config")
        .arg(dir.join("config.yaml"))
        .args(args)
        .env("HOME", dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_SOCKET")
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        // Nothing to find: no mux, no git, no agent.
        .env("PATH", &empty)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("ZELLIJ")
        .output()
        .unwrap()
}

/// Stops the daemon a test started, however the test ends.
struct Daemon(PathBuf);

impl Daemon {
    fn pid(&self) -> i32 {
        fs::read_to_string(lock_path(&self.0))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(s) = fs::read_to_string(lock_path(&self.0))
            && let Ok(pid) = s.trim().parse()
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
    }
}

#[test]
fn ensure_starts_one_daemon_and_reuses_it() {
    let dir = scratch("ensure");
    fs::write(dir.join("config.yaml"), "").unwrap();
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let daemon = Daemon(socket.clone());

    let o = tde(&dir, &["daemon", "--ensure"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(socket.exists());
    let first = daemon.pid();

    let o = tde(&dir, &["daemon", "--ensure"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(daemon.pid(), first, "the running daemon is reused");

    // A second daemon in the foreground refuses to start.
    let o = tde(&dir, &["daemon"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("already runs"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    let mut c = Client::connect(&socket, "test").unwrap();
    assert!(matches!(
        c.get(Get::NeedsYou).unwrap(),
        Reply::NeedsYou { agents } if agents.is_empty()
    ));
    assert!(matches!(
        c.get(Get::Snapshot).unwrap(),
        Reply::Snapshot { .. }
    ));
    // No agent has reported this pane: nothing is known about it.
    let code = |r: Result<Reply, DaemonError>| match r {
        Err(DaemonError::Failed(f)) => f.code,
        other => panic!("{other:?}"),
    };
    let ctx = |pane: &str| Get::Context { pane: pane.into() };
    assert_eq!(code(c.get(ctx("tmux:%1"))), ErrorCode::NotFound);
    assert_eq!(code(c.get(ctx("not-a-pane"))), ErrorCode::Refused);
    // No ticket sources: no ticket, and a bad id is refused, never rewritten.
    assert!(matches!(
        c.get(Get::WorkItem {
            ticket: "ABC-1".into(),
            cwd: None,
        })
        .unwrap(),
        Reply::WorkItem { item: None, stale: Some(s), pending: false }
            if s == "no ticket source configured"
    ));
    assert_eq!(
        code(c.get(Get::WorkItem {
            ticket: "bad id\n".into(),
            cwd: None,
        })),
        ErrorCode::Refused
    );
}

// ── Pushes: `tde push` and what `get` answers with them ───────────────────────

/// `tde` with `stdin` piped in, on the same scratch environment as [`tde`].
fn tde_in(dir: &Path, args: &[&str], stdin: &str) -> Output {
    use std::io::Write as _;
    use std::process::Stdio;
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tde"))
        .arg("--config")
        .arg(dir.join("config.yaml"))
        .args(args)
        .env("HOME", dir)
        .env("TDE_STATE_DIR", dir.join("state"))
        .env_remove("TDE_SOCKET")
        .env("XDG_RUNTIME_DIR", dir.join("rt"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("PATH", &empty)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("REX_SESSION")
        .env_remove("REX_BLOCK")
        .env_remove("ZELLIJ")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn tde_push_starts_a_daemon_and_get_answers_with_what_was_pushed() {
    let dir = scratch("push");
    fs::write(dir.join("config.yaml"), "").unwrap();
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let _daemon = Daemon(socket.clone());

    let note = r#"{"text":"deploying \u001b[2Jnow","target":{"type":"pane","id":"tmux:%1"}}"#;
    let o = tde_in(
        &dir,
        &["push", "note", "--source", "ci-watch", "--ttl", "10m"],
        note,
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "pushed note from ci-watch, for 10m\n");
    assert!(socket.exists(), "the push started a daemon");

    let ticket = r#"{"id":"ABC-1","title":"From a script"}"#;
    let o = tde_in(&dir, &["push", "work_item", "--source", "sync"], ticket);
    assert!(o.status.success(), "{}", text(&o.stderr));

    let mut c = Client::connect(&socket, "test").unwrap();
    let Reply::Context(ctx) = c
        .get(Get::Context {
            pane: "tmux:%1".into(),
        })
        .unwrap()
    else {
        panic!("not a context")
    };
    assert_eq!(ctx.notes.len(), 1);
    assert_eq!(
        ctx.notes[0].text, "deploying [2Jnow",
        "control characters stripped"
    );
    let Reply::WorkItem { item: Some(t), .. } = c
        .get(Get::WorkItem {
            ticket: "ABC-1".into(),
            cwd: None,
        })
        .unwrap()
    else {
        panic!("no pushed ticket")
    };
    assert_eq!(t.title.as_deref(), Some("From a script"));

    // Refused, with the reason and a non-zero exit: nothing is kept.
    let link = r#"{"target":{"type":"branch","name":"main"},"url":"file:///etc/passwd"}"#;
    let o = tde_in(&dir, &["push", "link", "--source", "ci-watch"], link);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("refused"), "{}", text(&o.stderr));
    let o = tde_in(&dir, &["push", "note"], r#"{"text":"hi","colour":"red"}"#);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("colour"), "{}", text(&o.stderr));
    let o = tde_in(
        &dir,
        &["push", "note", "--source", "bad name"],
        r#"{"text":"hi"}"#,
    );
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn tde_push_no_daemon_queues_in_the_event_log_for_the_next_daemon() {
    let dir = scratch("pushq");
    fs::write(dir.join("config.yaml"), "").unwrap();
    let socket = dir.join("rt").join("tde").join("tde.sock");
    let _daemon = Daemon(socket.clone());

    let ticket = r#"{"id":"ABC-2","title":"Queued"}"#;
    let o = tde_in(
        &dir,
        &["push", "work_item", "--no-daemon", "--ttl", "1h"],
        ticket,
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(text(&o.stdout).starts_with("queued work_item from tde-push"));
    assert!(!socket.exists(), "--no-daemon starts none");
    let queue = dir.join("state").join("events").join("pushes.ndjson");
    assert!(fs::read_to_string(&queue).unwrap().contains("ABC-2"));

    let o = tde(&dir, &["daemon", "--ensure"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let mut c = Client::connect(&socket, "test").unwrap();
    let Reply::WorkItem { item: Some(t), .. } = c
        .get(Get::WorkItem {
            ticket: "ABC-2".into(),
            cwd: None,
        })
        .unwrap()
    else {
        panic!("the queued push was not taken")
    };
    assert_eq!(t.title.as_deref(), Some("Queued"));
    assert_eq!(fs::read_to_string(&queue).unwrap(), "", "taken once");

    // Queued while this daemon runs: taken within a beat of the watcher.
    let o = tde_in(
        &dir,
        &["push", "work_item", "--no-daemon"],
        r#"{"id":"ABC-3"}"#,
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let got = c
            .get(Get::WorkItem {
                ticket: "ABC-3".into(),
                cwd: None,
            })
            .unwrap();
        if matches!(got, Reply::WorkItem { item: Some(_), .. }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never taken");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// ── Mux state: one poller per server, shared by every surface ─────────────────

/// Stand-in `tmux`, `rex` and `hostname` on a private PATH. Every `tmux` and `rex`
/// run appends `<parent pid> <program> <first args>` to `log`, so a test counts
/// who ran what; tmux's are its command and the last part of the socket it was
/// pointed at (`-S`, `-L`, else `$TMUX`, else `default`). tmux answers one
/// session `api` (its name from `session-name`, or `name-<socket>`, when that
/// file exists) with one pane `%1`; Rex one session `work` with one terminal block.
/// With `down` present, tmux fails as a lost server.
struct Fake {
    dir: PathBuf,
    bin: PathBuf,
    log: PathBuf,
}

const FAKE_TMUX: &str = r#"#!/bin/sh
# The server: `-S <path>` or `-L <name>`, else the socket in $TMUX, else the default;
# logged by its last part.
sock=${TMUX%%,*}
case "$1" in -S|-L) sock=$2; shift 2 ;; esac
[ -n "$sock" ] || sock=default
sock=${sock##*/}
printf '%s tmux %s %s\n' "$PPID" "$1" "$sock" >> "$FAKE_DIR/calls.log"
if [ -e "$FAKE_DIR/down" ]; then echo "lost server" >&2; exit 1; fi
name=api
cwd=/path/to/api
# Builtins only: PATH holds nothing but these fakes.
[ -e "$FAKE_DIR/session-name" ] && read -r name < "$FAKE_DIR/session-name"
[ -e "$FAKE_DIR/name-$sock" ] && read -r name < "$FAKE_DIR/name-$sock"
[ -e "$FAKE_DIR/pane-cwd" ] && read -r cwd < "$FAKE_DIR/pane-cwd"
case "$*" in
  *list-sessions*) printf '$1|~|1|~|1700000000|~|1699990000|~||~|%s\n' "$name" ;;
  *list-windows*) echo '@1|~|0|~|$1|~|edit' ;;
  *@tde-layout*) echo "%1|~|@1|~||~||~||~||~|1|~|101|~|nvim|~|$cwd" ;;
  *'#{host}'*) echo '%1|~|my-host|~|my-host' ;;
  *'#{window_active}|~|#{pane_active}|~|#{window_id}'*) echo '1|~|1|~|@1|~|%1' ;;
  *'#{window_active}|~|#{pane_active}|~|#{pane_id}'*) echo '1|~|1|~|%1' ;;
  *session_name*) echo "$name" ;;
esac
"#;

const FAKE_REX: &str = r#"#!/bin/sh
# Another server: `-S <server>`, logged as the calls to the default one are.
case "$1" in -S) shift 2 ;; esac
printf '%s rex %s %s\n' "$PPID" "$1" "$2" >> "$FAKE_DIR/calls.log"
case "$1 $2" in
  'ls --json') echo '{"sessions":[{"session_id":"session:01","label":"work"}]}' ;;
  'window ls') echo '{"session_id":"session:01","active_window_id":"window:011","windows":[{"window_id":"window:011","label":"edit","focused_block_id":"block:011","layers":[{"blocks":[{"block_id":"block:011","label":"shell","creator_name":"com.superlogical.terminal"}]}]}]}' ;;
  'do -e') echo '{"block:011":{"process":{"foreground":{"name":"nvim","cwd":"/path/to/work"}},"title":{"title":""}}}' ;;
  *) echo '{}' ;;
esac
"#;

impl Fake {
    fn new(dir: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, body) in [
            ("tmux", FAKE_TMUX),
            ("rex", FAKE_REX),
            ("hostname", "#!/bin/sh\necho my-host\n"),
        ] {
            let p = bin.join(name);
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // tmux's default socket directory, made so both sides resolve it alike.
        let uid = nix::unistd::getuid().as_raw();
        fs::create_dir_all(dir.join("tmuxtmp").join(format!("tmux-{uid}"))).unwrap();
        fs::write(dir.join("config.yaml"), "").unwrap();
        Self {
            dir: dir.to_owned(),
            bin,
            log: dir.join("calls.log"),
        }
    }

    /// `tde <args>` in this sandbox: the fakes on PATH, every directory scratch.
    fn tde(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tde"));
        cmd.arg("--config")
            .arg(self.dir.join("config.yaml"))
            .args(args)
            .env("HOME", &self.dir)
            .env("TDE_STATE_DIR", self.dir.join("state"))
            .env_remove("TDE_SOCKET")
            .env("XDG_RUNTIME_DIR", self.dir.join("rt"))
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("TMUX_TMPDIR", self.dir.join("tmuxtmp"))
            .env("FAKE_DIR", &self.dir)
            .env("PATH", &self.bin);
        for v in [
            "TMUX",
            "TMUX_PANE",
            "REX_SESSION",
            "REX_BLOCK",
            "REX_CLIENT",
            "REX_SERVER",
            "ZELLIJ",
            "ZELLIJ_SESSION_NAME",
            "ZELLIJ_PANE_ID",
        ] {
            cmd.env_remove(v);
        }
        cmd
    }

    /// The same, as a surface inside the fake tmux's pane `%1`.
    fn surface(&self, args: &[&str]) -> Command {
        self.surface_on("default", args)
    }

    /// A tmux socket named `name` in the default socket directory, as the surfaces
    /// resolve it.
    fn tmux_socket(&self, name: &str) -> PathBuf {
        let uid = nix::unistd::getuid().as_raw();
        let dir = self.dir.join("tmuxtmp").join(format!("tmux-{uid}"));
        fs::canonicalize(&dir).unwrap_or(dir).join(name)
    }

    /// A surface inside pane `%1` of the fake tmux on socket `name`.
    fn surface_on(&self, name: &str, args: &[&str]) -> Command {
        let mut cmd = self.tde(args);
        cmd.env(
            "TMUX",
            format!("{},4242,0", self.tmux_socket(name).display()),
        )
        .env("TMUX_PANE", "%1");
        cmd
    }

    /// A surface inside the fake Rex's block `block:011` of `session:01`, on the
    /// Rex server `server` (`$REX_SERVER`), or with none the default one.
    fn rex_surface(&self, server: Option<&str>, args: &[&str]) -> Command {
        let mut cmd = self.tde(args);
        cmd.env("REX_SESSION", "session:01")
            .env("REX_BLOCK", "block:011");
        if let Some(s) = server {
            cmd.env("REX_SERVER", s);
        }
        cmd
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("rt").join("tde").join("tde.sock")
    }

    /// Start `tde daemon` in the foreground and wait for it to answer. The daemon
    /// is killed when the returned guard drops.
    fn daemon(&self) -> (Kill, Client) {
        self.daemon_with(&[])
    }

    /// [`Fake::daemon`], started with `env` set.
    fn daemon_with(&self, env: &[(&str, &str)]) -> (Kill, Client) {
        let kill = Kill(
            self.tde(&["daemon"])
                .envs(env.iter().copied())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Ok(c) = Client::connect(&self.socket(), "test") {
                return (kill, c);
            }
            assert!(std::time::Instant::now() < deadline, "no daemon answered");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The calls logged so far, as (parent pid, program, first args).
    fn calls(&self) -> Vec<(u32, String, String)> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, ' ');
                Some((
                    f.next()?.parse().ok()?,
                    f.next()?.to_owned(),
                    f.next().unwrap_or_default().to_owned(),
                ))
            })
            .collect()
    }
}

/// Kills a foreground daemon however the test ends.
struct Kill(std::process::Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn panes(c: &mut Client, mux: Option<tde_proto::ipc::Mux>) -> tde_proto::ipc::PanesReply {
    panes_on(c, mux, None)
}

fn panes_on(
    c: &mut Client,
    mux: Option<tde_proto::ipc::Mux>,
    server: Option<&Path>,
) -> tde_proto::ipc::PanesReply {
    let server = server.map(|s| s.display().to_string());
    match c
        .get(Get::Panes {
            mux,
            server,
            default_server: false,
        })
        .unwrap()
    {
        Reply::Panes(r) => r,
        other => panic!("{other:?}"),
    }
}

#[test]
fn get_panes_is_the_tree_of_every_multiplexer() {
    let dir = scratch("panes");
    let fake = Fake::new(&dir);
    let (_daemon, mut c) = fake.daemon();

    let r = panes(&mut c, None);
    let tmux = r
        .sessions
        .iter()
        .find(|s| s.mux == tde_proto::ipc::Mux::Tmux)
        .expect("a tmux session");
    assert_eq!((tmux.id.as_str(), tmux.name.as_str()), ("$1", "api"));
    let pane = &tmux.windows[0].panes[0];
    assert_eq!(pane.id, "tmux:%1");
    assert_eq!(pane.process.as_deref(), Some("nvim"));
    assert_eq!(pane.cwd.as_deref(), Some("/path/to/api"));
    assert!(tmux.windows[0].active && pane.active);
    // The item id names this machine, whatever it is called.
    assert!(
        pane.item
            .as_deref()
            .is_some_and(|i| i.starts_with("pane:") && i.ends_with(":tmux/%1")),
        "{pane:?}"
    );
    let rex = r
        .sessions
        .iter()
        .find(|s| s.mux == tde_proto::ipc::Mux::Rex)
        .expect("a rex session");
    let block = &rex.windows[0].panes[0];
    assert_eq!(block.id, "rex:block:011");
    assert_eq!(block.process.as_deref(), Some("nvim"));
    assert!(block.active);

    // One multiplexer only.
    let r = panes(&mut c, Some(tde_proto::ipc::Mux::Rex));
    assert!(r.sessions.iter().all(|s| s.mux == tde_proto::ipc::Mux::Rex));

    // `tde daemon status` shows the same.
    let o = fake.tde(&["daemon", "status"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("tmux (") && out.contains("1 session, 1 window, 1 pane"),
        "{out}"
    );
    assert!(out.contains("rex: 1 session"), "{out}");
}

#[test]
fn tde_daemon_status_without_a_daemon_says_so() {
    let dir = scratch("status-none");
    let fake = Fake::new(&dir);
    let o = fake.tde(&["daemon", "status"]).output().unwrap();
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("none answers"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// The load test: 1, 6 and 20 surfaces asking for panes as fast as a nav asks for
/// focus cost the multiplexers about the same, since the daemon reads each server
/// once per refresh, whoever asks. Rex is read with one batched script per refresh.
#[test]
fn n_surfaces_cost_about_one() {
    use std::time::{Duration, Instant};

    const WINDOW: Duration = Duration::from_secs(3);
    let dir = scratch("load");
    let fake = Fake::new(&dir);
    let (kill, mut c) = fake.daemon();
    let daemon = kill.0.id();
    // A first read, so the counts below are of refreshes only.
    panes(&mut c, None);

    let mut per_n = Vec::new();
    for n in [1_usize, 6, 20] {
        let before = fake.calls().len();
        let socket = fake.socket();
        std::thread::scope(|s| {
            for _ in 0..n {
                let socket = socket.clone();
                s.spawn(move || {
                    let mut c = Client::connect(&socket, "surface").unwrap();
                    let end = Instant::now() + WINDOW;
                    while Instant::now() < end {
                        for mux in [tde_proto::ipc::Mux::Tmux, tde_proto::ipc::Mux::Rex] {
                            let r = panes(&mut c, Some(mux));
                            assert_eq!(r.sessions.len(), 1, "{r:?}");
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                });
            }
        });
        let calls: Vec<_> = fake.calls().split_off(before);
        assert!(
            calls.iter().all(|(ppid, _, _)| *ppid == daemon),
            "only the daemon runs tmux and rex: {calls:?}"
        );
        let tmux = calls.iter().filter(|c| c.1 == "tmux").count();
        let rex = calls.iter().filter(|c| c.1 == "rex").count();
        let batches = calls
            .iter()
            .filter(|c| c.1 == "rex" && c.2 == "do -e")
            .count();
        let listings = calls
            .iter()
            .filter(|c| c.1 == "rex" && c.2 == "ls --json")
            .count();
        let per_block = calls
            .iter()
            .filter(|c| c.1 == "rex" && c.2 == "block call")
            .count();
        eprintln!(
            "{n} surfaces, {}s: tmux {tmux}, rex {rex} ({listings} listings, {batches} batches)",
            WINDOW.as_secs()
        );
        // One batch per refresh at most, never a call per block.
        assert!(
            batches <= listings,
            "{batches} batches, {listings} listings"
        );
        assert_eq!(per_block, 0);
        per_n.push((n, tmux, rex));
    }
    // A tmux refresh is five commands and the daemon refreshes once a second, so a
    // window of three seconds holds at most about four refreshes, however many ask.
    let (_, tmux_1, rex_1) = per_n[0];
    for &(n, tmux, rex) in &per_n {
        assert!(tmux <= 5 * 5, "{n} surfaces: {tmux} tmux runs");
        assert!(
            tmux <= tmux_1 + 2 * 5,
            "{n} surfaces: {tmux} tmux runs against {tmux_1} for one"
        );
        assert!(
            rex <= rex_1 + 2 * 3,
            "{n} surfaces: {rex} rex runs against {rex_1} for one"
        );
    }
}

/// Real surfaces: `tde status` in a tmux pane reads panes and focus from the daemon
/// and runs no tmux of its own; with no daemon it reads tmux itself (the fallback).
#[test]
fn a_surface_reads_the_daemon_and_falls_back_without_one() {
    let dir = scratch("surface");
    let fake = Fake::new(&dir);

    // No daemon: the surface reads tmux itself.
    let o = fake.surface(&["status", "--json"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let own: Vec<_> = fake.calls().into_iter().filter(|c| c.1 == "tmux").collect();
    assert!(!own.is_empty(), "the fallback reads tmux in-process");

    let (kill, _c) = fake.daemon();
    let daemon = kill.0.id();
    for n in [1, 6, 20] {
        let before = fake.calls().len();
        let surfaces: Vec<_> = (0..n)
            .map(|_| fake.surface(&["status", "--json"]).output())
            .collect();
        for o in surfaces {
            let o = o.unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let bar: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
            assert!(bar.is_object(), "{bar}");
        }
        let mine: Vec<_> = fake
            .calls()
            .split_off(before)
            .into_iter()
            .filter(|(ppid, _, _)| *ppid != daemon)
            .collect();
        assert!(mine.is_empty(), "{n} surfaces ran the mux: {mine:?}");
    }
}

/// A daemon started in tmux serves Rex surfaces too: each names its Rex server
/// (`$REX_SERVER`; here a socket path with a space), which the daemon reads with a
/// poller of its own. No surface runs `rex`.
#[test]
fn a_daemon_started_in_tmux_serves_rex_surfaces() {
    use tde_proto::ipc::Mux;

    let dir = scratch("tmux-rex");
    let fake = Fake::new(&dir);
    let tmux = format!("{},4242,0", fake.tmux_socket("default").display());
    let (kill, mut c) = fake.daemon_with(&[("TMUX", &tmux), ("TMUX_PANE", "%1")]);
    let daemon = kill.0.id();
    let server = "/path/to/Application Support/rex.sock";
    // Warm: the first ask makes the poller.
    let o = fake
        .rex_surface(Some(server), &["status", "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let before = fake.calls().len();
    for o in (0..6)
        .map(|_| {
            fake.rex_surface(Some(server), &["status", "--json"])
                .output()
        })
        .collect::<Vec<_>>()
    {
        let o = o.unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let mine: Vec<_> = fake
        .calls()
        .split_off(before)
        .into_iter()
        .filter(|(ppid, prog, _)| *ppid != daemon && prog == "rex")
        .collect();
    assert!(mine.is_empty(), "the Rex surfaces polled rex: {mine:?}");
    let held = pollers(&mut c);
    assert!(
        held.pollers
            .iter()
            .any(|p| p.mux == Mux::Rex && p.server.as_deref() == Some(server)),
        "{:?}",
        held.pollers
    );
    assert!(held.unserved.is_empty(), "{:?}", held.unserved);
}

/// A daemon that cannot serve a Rex surface says so: one whose own environment
/// names a Rex server, asked for this machine's default one, refuses; the surface
/// reads Rex itself, and `tde daemon status` names the server it did not serve
/// and why.
#[test]
fn a_rex_surface_the_daemon_cannot_serve_is_named_in_status() {
    let dir = scratch("rex-unserved");
    let fake = Fake::new(&dir);
    let (kill, _c) = fake.daemon_with(&[("REX_SERVER", "/path/to/other/rex.sock")]);
    let daemon = kill.0.id();
    let before = fake.calls().len();
    let o = fake
        .rex_surface(None, &["status", "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let mine: Vec<_> = fake
        .calls()
        .split_off(before)
        .into_iter()
        .filter(|(ppid, prog, _)| *ppid != daemon && prog == "rex")
        .collect();
    assert!(!mine.is_empty(), "the surface reads Rex itself");
    let o = fake.tde(&["daemon", "status"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("not served: 1 server, whose surfaces poll the multiplexer themselves"),
        "{out}"
    );
    assert!(
        out.contains(
            "  rex (default server): this daemon reads the rex server its environment names \
             (/path/to/other/rex.sock), not the default one"
        ),
        "{out}"
    );
}

/// Surfaces on two tmux servers (the daemon's own socket and another) are both
/// served by the daemon: it keeps a poller per server, reads the other with `tmux
/// -S`, and neither surface runs tmux while it answers. `tde daemon status` lists
/// both pollers.
#[test]
fn surfaces_on_two_tmux_sockets_are_served_by_the_daemon() {
    use tde_proto::ipc::Mux;

    let dir = scratch("two-sockets");
    let fake = Fake::new(&dir);
    fs::write(dir.join("name-other"), "beta").unwrap();
    let (kill, mut c) = fake.daemon();
    let daemon = kill.0.id();

    // Asked by name, each socket answers its own tree, labelled with its server.
    let own = fake.tmux_socket("default");
    let other = fake.tmux_socket("other");
    let r = panes_on(&mut c, Some(Mux::Tmux), Some(&own));
    assert_eq!(r.sessions[0].name, "api");
    assert_eq!(r.sessions[0].server.as_deref(), own.to_str());
    let r = panes_on(&mut c, Some(Mux::Tmux), Some(&other));
    assert_eq!(r.sessions[0].name, "beta");
    assert_eq!(r.sessions[0].server.as_deref(), other.to_str());
    // No server: the daemon's own, as before version 3.
    assert_eq!(panes(&mut c, Some(Mux::Tmux)).sessions[0].name, "api");

    let before = fake.calls().len();
    for _ in 0..3 {
        let runs: Vec<_> = ["default", "other", "default", "other"]
            .map(|sock| fake.surface_on(sock, &["status", "--json"]).output())
            .into_iter()
            .collect();
        for o in runs {
            let o = o.unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
    }
    let calls = fake.calls().split_off(before);
    let theirs: Vec<_> = calls
        .iter()
        .filter(|(ppid, _, _)| *ppid != daemon)
        .collect();
    assert!(theirs.is_empty(), "a surface ran the mux: {theirs:?}");
    // The daemon reads both servers: the other one named with `-S`.
    let all = fake.calls();
    let read = |sock: &str| {
        all.iter()
            .any(|(ppid, prog, args)| *ppid == daemon && prog == "tmux" && args.ends_with(sock))
    };
    assert!(read(" default") && read(" other"), "{all:?}");

    let o = fake.tde(&["daemon", "status"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    // The two sockets asked about. Status asks none, so it adds no poller of the
    // daemon's own Rex or zellij (before `get pollers` it asked them: 4).
    assert!(out.contains("pollers: 2 of at most 16"), "{out}");
    for line in [
        format!("tmux ({}): read", own.display()),
        format!("tmux ({}): read", other.display()),
    ] {
        assert!(out.contains(&line), "{line} in {out}");
    }
    let o = fake.tde(&["daemon", "status", "--json"]).output().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let pollers = json["pollers"].as_array().expect("pollers");
    assert_eq!(pollers.len(), 2, "{json}");
    assert!(
        pollers
            .iter()
            .all(|p| p["every_ms"].as_u64() >= Some(1000) && p["age"].is_u64()),
        "{json}"
    );
}

/// At most 16 pollers: a seventeenth server evicts the one asked about longest
/// ago, which is read anew when asked again.
#[test]
fn pollers_are_bounded_with_the_idlest_evicted() {
    use tde_proto::ipc::Mux;

    let dir = scratch("bound");
    let fake = Fake::new(&dir);
    let (_kill, mut c) = fake.daemon();
    let servers: Vec<PathBuf> = (0..17)
        .map(|n| fake.tmux_socket(&format!("s{n}")))
        .collect();
    for s in &servers {
        assert_eq!(panes_on(&mut c, Some(Mux::Tmux), Some(s)).sessions.len(), 1);
    }
    let pollers = panes(&mut c, None).pollers;
    assert_eq!(pollers.len(), 16, "{pollers:?}");
    let kept: Vec<String> = pollers.into_iter().filter_map(|p| p.server).collect();
    // `get panes` of every multiplexer asks the daemon's own three (Rex and zellij
    // unnamed here), so they push out the three asked about longest ago, after
    // `s0` went for `s16`.
    assert_eq!(kept.len(), 14, "{kept:?}");
    for gone in &servers[..4] {
        assert!(
            !kept.contains(&gone.display().to_string()),
            "{gone:?} in {kept:?}"
        );
    }
    for stays in &servers[4..] {
        assert!(
            kept.contains(&stays.display().to_string()),
            "{stays:?} not in {kept:?}"
        );
    }
    let reads = |fake: &Fake| fake.calls().iter().filter(|c| c.2.ends_with(" s0")).count();
    let before = reads(&fake);
    panes_on(&mut c, Some(Mux::Tmux), Some(&servers[0]));
    assert!(reads(&fake) > before, "an evicted server is read anew");
}

fn pollers(c: &mut Client) -> tde_proto::ipc::PanesReply {
    match c.get(Get::Pollers).unwrap() {
        Reply::Panes(r) => r,
        other => panic!("{other:?}"),
    }
}

/// `tde daemon status` (and `get pollers` under it) is not an ask: at the bound, any
/// number of them make no poller, read no server, refresh no `asked` and evict
/// nothing.
#[test]
fn daemon_status_does_not_ask() {
    use tde_proto::ipc::Mux;

    let dir = scratch("status-peek");
    let fake = Fake::new(&dir);
    let (_kill, mut c) = fake.daemon();
    assert!(c.ipc() >= 4, "{}", c.ipc());
    // A fresh daemon holds nothing, and status makes nothing.
    let o = fake.tde(&["daemon", "status"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("panes: none read yet"), "{out}");
    assert!(out.contains("pollers: 0 of at most 16"), "{out}");
    assert!(pollers(&mut c).pollers.is_empty());

    let servers: Vec<PathBuf> = (0..16)
        .map(|n| fake.tmux_socket(&format!("s{n}")))
        .collect();
    for s in &servers {
        assert_eq!(panes_on(&mut c, Some(Mux::Tmux), Some(s)).sessions.len(), 1);
    }
    let named = |r: &tde_proto::ipc::PanesReply| -> Vec<String> {
        r.pollers.iter().filter_map(|p| p.server.clone()).collect()
    };
    let before = pollers(&mut c);
    assert_eq!(
        before.pollers.len(),
        16,
        "at the bound: {:?}",
        before.pollers
    );
    assert_eq!(before.sessions.len(), 16, "what each holds");
    // Let every ask age, so a status that asked would show as a fresh one.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    for _ in 0..5 {
        for args in [&["daemon", "status"][..], &["daemon", "status", "--json"]] {
            let o = fake.tde(args).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            assert!(
                o.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let _ = pollers(&mut c);
    }
    let after = pollers(&mut c);
    assert_eq!(
        named(&after),
        named(&before),
        "nothing evicted, nothing made"
    );
    for p in &after.pollers {
        assert_eq!(p.mux, Mux::Tmux, "no poller of the daemon's own: {p:?}");
        assert!(p.asked >= Some(2), "status refreshed an ask: {p:?}");
    }
    // The daemon's own servers were never read: status asked none of them.
    let own: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|(_, prog, args)| prog == "rex" || args.ends_with(" default"))
        .collect();
    assert!(own.is_empty(), "{own:?}");
    // `get panes` of every multiplexer still asks, as before.
    let _ = panes(&mut c, None);
    assert!(pollers(&mut c).pollers.iter().any(|p| p.mux == Mux::Rex));
}

/// Two spellings of one tmux socket path share one poller; each asker finds the
/// sessions under its own spelling. A Rex server name is never rewritten.
#[test]
fn two_spellings_of_one_socket_share_a_poller() {
    use tde_proto::ipc::Mux;

    let dir = scratch("spellings");
    let fake = Fake::new(&dir);
    let (_kill, mut c) = fake.daemon();
    let plain = fake.tmux_socket("norm");
    // The path exists (a socket in real life; a file is enough to resolve it).
    fs::write(&plain, "").unwrap();
    let parent = plain.parent().unwrap();
    let dotted = parent.join(".").join("norm");
    let up = parent
        .join("..")
        .join(parent.file_name().unwrap())
        .join("norm");
    let link = dir.join("tmux-link");
    std::os::unix::fs::symlink(parent, &link).unwrap();
    let linked = link.join("norm");
    // Messages name the spelling by number: the paths carry the uid.
    for (n, spelling) in [&plain, &dotted, &up, &linked].into_iter().enumerate() {
        let r = panes_on(&mut c, Some(Mux::Tmux), Some(spelling));
        assert_eq!(r.sessions.len(), 1, "spelling {n}");
        assert_eq!(
            r.sessions[0].server.as_deref(),
            spelling.to_str(),
            "spelling {n} labelled as asked"
        );
    }
    let tmux: Vec<_> = pollers(&mut c)
        .pollers
        .into_iter()
        .filter(|p| p.mux == Mux::Tmux)
        .collect();
    assert_eq!(tmux.len(), 1, "one slot");
    assert_eq!(tmux[0].server.as_deref(), plain.to_str());

    // A path that does not exist is kept as given: two spellings, two pollers.
    let ghost = fake.tmux_socket("ghost");
    let ghost_up = parent
        .join("..")
        .join(parent.file_name().unwrap())
        .join("ghost");
    panes_on(&mut c, Some(Mux::Tmux), Some(&ghost));
    panes_on(&mut c, Some(Mux::Tmux), Some(&ghost_up));
    let n = pollers(&mut c)
        .pollers
        .iter()
        .filter(|p| p.mux == Mux::Tmux)
        .count();
    assert_eq!(n, 3);

    // Rex server names are names, never paths: as given.
    for name in ["my-host", "./my-host"] {
        let _ = c.get(Get::Panes {
            mux: Some(Mux::Rex),
            server: Some(name.to_owned()),
            default_server: false,
        });
    }
    let rex: Vec<_> = pollers(&mut c)
        .pollers
        .into_iter()
        .filter(|p| p.mux == Mux::Rex)
        .filter_map(|p| p.server)
        .collect();
    assert_eq!(rex, ["./my-host", "my-host"]);
}

/// What the daemon refuses of `server`: one without `mux`, one zellij cannot have,
/// and one that is not a socket path or a Rex server. A surface sending none of
/// these is still answered.
#[test]
fn a_bad_server_is_refused() {
    use tde_proto::ipc::Mux;

    let dir = scratch("bad-server");
    let fake = Fake::new(&dir);
    let (_kill, mut c) = fake.daemon();
    for (mux, server) in [
        (None, "/path/to/tmux-1000/x"),
        (Some(Mux::Zellij), "x"),
        (Some(Mux::Tmux), "relative"),
        (Some(Mux::Tmux), "/path/to/a\nb"),
        (Some(Mux::Rex), "--autostart=true"),
        (Some(Mux::Rex), "my host"),
    ] {
        match c.get(Get::Panes {
            mux,
            server: Some(server.to_owned()),
            default_server: false,
        }) {
            Err(DaemonError::Failed(f)) => {
                assert_eq!(f.code, ErrorCode::Refused, "{mux:?} {server:?}");
            }
            other => panic!("{mux:?} {server:?}: {other:?}"),
        }
    }
    assert_eq!(panes(&mut c, Some(Mux::Tmux)).sessions.len(), 1);
    // Nothing reached tmux or rex with those values.
    assert!(
        fake.calls()
            .iter()
            .all(|(_, _, a)| !a.contains("relative") && !a.contains("autostart")),
        "{:?}",
        fake.calls()
    );
}

/// A version 2 client cannot name a server: it gets the daemon's own, as before,
/// and a `server` it sends is refused as a field its version does not have.
#[test]
fn a_v2_client_gets_the_daemons_own_server() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let dir = scratch("panes-v2");
    let fake = Fake::new(&dir);
    fs::write(dir.join("name-other"), "beta").unwrap();
    let (_kill, _c) = fake.daemon();

    let stream = UnixStream::connect(fake.socket()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut ask = |line: &str| -> serde_json::Value {
        writeln!(writer, "{line}").unwrap();
        let mut got = String::new();
        reader.read_line(&mut got).unwrap();
        serde_json::from_str(&got).unwrap()
    };
    let hello = ask(r#"{"v":2,"id":1,"op":"hello","client":"v2-test","ipc":{"min":1,"max":2}}"#);
    assert_eq!(hello["result"]["ipc"], 2, "{hello}");

    let r = ask(r#"{"v":2,"id":2,"op":"get","what":"panes","mux":"tmux"}"#);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["v"], 2, "{r}");
    assert_eq!(r["result"]["sessions"][0]["name"], "api", "{r}");
    assert_eq!(
        r["result"]["sessions"][0]["server"].as_str(),
        fake.tmux_socket("default").to_str(),
        "{r}"
    );
    assert!(r["result"].get("pollers").is_none(), "{r}");

    let other = fake.tmux_socket("other");
    let r = ask(&format!(
        r#"{{"v":2,"id":3,"op":"get","what":"panes","mux":"tmux","server":{}}}"#,
        serde_json::Value::from(other.display().to_string())
    ));
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["code"], "invalid", "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("unknown field `server` in version 2"),
        "{r}"
    );
    // Never read: nobody ran tmux on the other socket.
    assert!(
        fake.calls().iter().all(|c| !c.2.ends_with(" other")),
        "{:?}",
        fake.calls()
    );
}

/// `subscribe` to `panes` gets `changed: panes` when the tree changes, and the
/// daemon backs off a failing tmux and recovers on its own.
#[test]
fn panes_changes_are_announced_and_a_failing_mux_recovers() {
    use std::time::{Duration, Instant};

    let dir = scratch("changed");
    let fake = Fake::new(&dir);
    let (_daemon, mut c) = fake.daemon();
    assert_eq!(
        panes(&mut c, Some(tde_proto::ipc::Mux::Tmux)).sessions[0].name,
        "api"
    );

    let feed = Client::connect(&fake.socket(), "feed")
        .unwrap()
        .subscribe(vec![tde_proto::ipc::Topic::Panes])
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for ch in feed {
            if tx.send(ch).is_err() {
                return;
            }
        }
    });
    fs::write(dir.join("session-name"), "renamed").unwrap();
    let ch = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("a change")
        .unwrap();
    assert_eq!(ch.changed, tde_proto::ipc::Topic::Panes);
    assert_eq!(
        panes(&mut c, Some(tde_proto::ipc::Mux::Tmux)).sessions[0].name,
        "renamed"
    );

    // tmux goes down: the last tree stands, with a warning, and tmux is asked less
    // and less often.
    fs::write(dir.join("down"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let r = panes(&mut c, Some(tde_proto::ipc::Mux::Tmux));
        if r.warnings.iter().any(|w| w.contains("lost server")) {
            assert_eq!(r.sessions[0].name, "renamed", "the read before stands");
            break;
        }
        assert!(Instant::now() < deadline, "no warning: {r:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let before = fake.calls().len();
    std::thread::sleep(Duration::from_secs(4));
    let down: usize = fake
        .calls()
        .split_off(before)
        .iter()
        .filter(|c| c.1 == "tmux")
        .count();
    // Up, a second's refresh runs five commands; down, each read is one failed
    // command, every 2, 4, 8 seconds.
    assert!(down <= 3, "{down} tmux runs in 4s while down");

    fs::remove_file(dir.join("down")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let r = panes(&mut c, Some(tde_proto::ipc::Mux::Tmux));
        if r.warnings.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "never recovered: {r:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ── Ticket sources: run once, in the daemon ──────────────────────────────────

/// A ticket source that logs who ran it (`$PPID`), the id and where it ran, then
/// prints a ticket. Builtins only: PATH holds nothing but the fakes.
const COUNTED_SOURCE: &str = r#"#!/bin/sh
printf '%s %s %s\n' "$PPID" "$1" "$(pwd)" >> "$FAKE_DIR/tickets.log"
printf '{"id": "%s", "title": "Counted %s"}\n' "$1" "$1"
"#;

/// A ticket source that prints the settings it was given: two by name, and whether
/// the whole map arrived as JSON in `TDE_SETTINGS`. Builtins only.
const SETTINGS_SOURCE: &str = r#"#!/bin/sh
case "$TDE_SETTINGS" in
  *'"team":"core"'*) whole=whole ;;
  *) whole=missing ;;
esac
printf '{"id": "%s", "title": "team=%s project=%s %s"}\n' "$1" "$TDE_SETTING_TEAM" "$TDE_SETTING_PROJECT" "$whole"
"#;

/// A ticket source that never answers: it starts a grandchild in its process group
/// (no `exec`), writes its pid, and waits on it, as a script running curl would.
const HANGING_SOURCE: &str = r#"#!/bin/sh
printf '%s %s %s\n' "$PPID" "$1" "$(pwd)" >> "$FAKE_DIR/tickets.log"
( while :; do :; done ) &
echo $! > "$FAKE_DIR/grandchild.pid"
wait
"#;

impl Fake {
    /// The config with `sources` (YAML list items) under `tickets.sources`, and the
    /// worktree path template a pane's directory names its ticket by.
    fn with_tickets(&self, sources: &[(&str, &str, &str)]) {
        use std::fmt::Write as _;
        use std::os::unix::fs::PermissionsExt;
        let mut yaml = format!(
            "worktree:\n  path: {}/wt/{{ticket}}/{{repo}}\ntickets:\n  id_patterns: ['(?P<id>[A-Z]+-\\d+)']\n  sources:\n",
            self.dir.display()
        );
        for (name, body, extra) in sources {
            let p = self.dir.join(format!("{name}.sh"));
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            let _ = write!(
                yaml,
                "    - name: {name}\n      command: {}\n{extra}",
                p.display()
            );
        }
        fs::write(self.dir.join("config.yaml"), yaml).unwrap();
    }

    /// The source runs logged so far, as (parent pid, id).
    fn ticket_runs(&self) -> Vec<(u32, String)> {
        self.ticket_runs_in()
            .into_iter()
            .map(|(p, id, _)| (p, id))
            .collect()
    }

    /// The source runs logged so far, as (parent pid, id, directory it ran in).
    fn ticket_runs_in(&self) -> Vec<(u32, String, PathBuf)> {
        fs::read_to_string(self.dir.join("tickets.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, ' ');
                Some((
                    f.next()?.parse().ok()?,
                    f.next()?.to_owned(),
                    PathBuf::from(f.next()?),
                ))
            })
            .collect()
    }
}

fn work_item(c: &mut Client, id: &str) -> (Option<String>, Option<String>, bool) {
    work_item_in(c, id, None)
}

/// `get work_item` for `id`, run in `cwd` when given.
fn work_item_in(
    c: &mut Client,
    id: &str,
    cwd: Option<&Path>,
) -> (Option<String>, Option<String>, bool) {
    let what = Get::WorkItem {
        ticket: id.into(),
        cwd: cwd.map(|p| p.display().to_string()),
    };
    match c.get(what).unwrap() {
        Reply::WorkItem {
            item,
            stale,
            pending,
        } => (item.and_then(|t| t.title), stale, pending),
        other => panic!("{other:?}"),
    }
}

/// The work item title `tde status --json` shows for the fake pane.
fn status_work(o: &Output) -> serde_json::Value {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let bar: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    bar["work"].clone()
}

/// The load test for ticket sources: with a daemon, 1, 6 and 20 surfaces showing the
/// same ticket, and clients asking it directly, run its source once per
/// `cache_ttl`, in the daemon, in the surfaces' directory; without one each surface
/// runs it itself, as before.
#[test]
fn ticket_sources_run_once_in_the_daemon_for_every_surface() {
    let dir = scratch("tickets");
    let fake = Fake::new(&dir);
    fake.with_tickets(&[(
        "counted",
        COUNTED_SOURCE,
        "      args: []\n      cache_ttl: 10m\n      timeout: 5s\n",
    )]);
    let wt = dir.join("wt").join("PROJ-123").join("api");
    fs::create_dir_all(&wt).unwrap();
    fs::write(dir.join("pane-cwd"), wt.display().to_string()).unwrap();
    // Where the surfaces run.
    let here = dir.join("here");
    fs::create_dir_all(&here).unwrap();
    let surface = || {
        let mut c = fake.surface(&["status", "--json"]);
        c.current_dir(&here)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        c
    };

    // No daemon: each surface runs the source itself, where it runs.
    for _ in 0..2 {
        let work = status_work(&surface().output().unwrap());
        assert_eq!(work, "Counted PROJ-123");
    }
    let own = fake.ticket_runs_in();
    assert_eq!(
        own.len(),
        2,
        "one run per surface without a daemon: {own:?}"
    );
    assert!(own.iter().all(|(_, _, cwd)| *cwd == here), "{own:?}");

    let (kill, mut c) = fake.daemon();
    let daemon = kill.0.id();
    for n in [1_usize, 6, 20] {
        let surfaces: Vec<_> = (0..n).map(|_| surface().spawn().unwrap()).collect();
        for o in surfaces {
            let work = status_work(&o.wait_with_output().unwrap());
            assert_eq!(work, "Counted PROJ-123");
        }
        for _ in 0..n {
            assert_eq!(
                work_item_in(&mut c, "PROJ-123", Some(&here)).0.as_deref(),
                Some("Counted PROJ-123")
            );
        }
        let since: Vec<_> = fake.ticket_runs_in().split_off(own.len());
        eprintln!("{n} surfaces + {n} gets: {} source runs", since.len());
        assert_eq!(
            since,
            [(daemon, "PROJ-123".to_owned(), here.clone())],
            "{n} surfaces: one run, in the daemon, where the surfaces run"
        );
    }
}

/// The daemon runs a source where the asking surface runs, as the surface would
/// have, and keeps its answers per directory; a version 1 client, which cannot say
/// where it runs, gets the config file's directory, never the daemon's `/`.
#[test]
fn a_source_runs_in_the_surfaces_directory_through_the_daemon() {
    let dir = scratch("tkt-cwd");
    let fake = Fake::new(&dir);
    fake.with_tickets(&[(
        "counted",
        COUNTED_SOURCE,
        "      args: []\n      cache_ttl: 10m\n",
    )]);
    let wt = dir.join("wt").join("PROJ-7").join("api");
    fs::create_dir_all(&wt).unwrap();
    fs::write(dir.join("pane-cwd"), wt.display().to_string()).unwrap();
    let (kill, mut c) = fake.daemon();
    let daemon = kill.0.id();

    let mut ran_in = Vec::new();
    for name in ["one", "two"] {
        let here = dir.join(name);
        fs::create_dir_all(&here).unwrap();
        let o = fake
            .surface(&["status", "--json"])
            .current_dir(&here)
            .output()
            .unwrap();
        assert_eq!(status_work(&o), "Counted PROJ-7");
        ran_in.push(here);
    }
    let runs = fake.ticket_runs_in();
    assert_eq!(
        runs,
        ran_in
            .iter()
            .map(|d| (daemon, "PROJ-7".to_owned(), d.clone()))
            .collect::<Vec<_>>(),
        "one run per directory, each in the surface's"
    );

    // A client that names no directory: the config file's.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while work_item(&mut c, "PROJ-7").0.is_none() {
        assert!(std::time::Instant::now() < deadline, "never fetched");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let last = fake.ticket_runs_in().pop().unwrap();
    assert_eq!(last.2, dir, "the config file's directory");
    // A directory that is not absolute is refused, never rewritten.
    let r = c.get(Get::WorkItem {
        ticket: "PROJ-7".into(),
        cwd: Some("relative/dir".into()),
    });
    assert!(
        matches!(r, Err(DaemonError::Failed(ref f)) if f.code == ErrorCode::Refused),
        "{r:?}"
    );
}

/// A source's `settings` reach its command when the daemon runs it, as they do when
/// a surface runs it itself: `TDE_SETTING_<KEY>` per key and the map as JSON.
#[test]
fn a_sources_settings_reach_its_command_through_the_daemon() {
    let dir = scratch("tkt-settings");
    let fake = Fake::new(&dir);
    fake.with_tickets(&[(
        "settings",
        SETTINGS_SOURCE,
        "      args: []\n      cache_ttl: 10m\n      settings: {team: core, project: 12345}\n",
    )]);
    let (_kill, mut c) = fake.daemon();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let title = loop {
        if let Some(t) = work_item(&mut c, "PROJ-7").0 {
            break t;
        }
        assert!(std::time::Instant::now() < deadline, "never fetched");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(title, "team=core project=12345 whole");
}

/// A client that chose version 1 in `hello` gets version 1 answers from the current
/// daemon: `get work_item` without `cwd` is answered (from the config file's
/// directory), every response says `v: 1`, the reply holds only the fields version 1
/// had, and a `cwd` is refused as the unknown field it is in that version.
#[test]
fn a_v1_client_gets_v1_answers_from_the_current_daemon() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    let dir = scratch("tkt-v1");
    let fake = Fake::new(&dir);
    fake.with_tickets(&[(
        "counted",
        COUNTED_SOURCE,
        "      args: []\n      cache_ttl: 10m\n",
    )]);
    let (_kill, _c) = fake.daemon();

    let stream = UnixStream::connect(fake.socket()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut ask = |line: &str| -> serde_json::Value {
        writeln!(writer, "{line}").unwrap();
        let mut got = String::new();
        reader.read_line(&mut got).unwrap();
        serde_json::from_str(&got).unwrap()
    };

    let hello = ask(r#"{"v":1,"id":1,"op":"hello","client":"v1-test","ipc":{"min":1,"max":1}}"#);
    assert_eq!(hello["ok"], true, "{hello}");
    assert_eq!(hello["v"], 1, "{hello}");

    // No `cwd` in the request: asked until the source's answer is in.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut id = 2;
    let answer = loop {
        let r = ask(&format!(
            r#"{{"v":1,"id":{id},"op":"get","what":"work_item","ticket":"PROJ-7"}}"#
        ));
        assert_eq!(r["v"], 1, "{r}");
        assert_eq!(r["ok"], true, "{r}");
        if r["result"]["item"].is_object() {
            break r;
        }
        assert!(Instant::now() < deadline, "never fetched: {r}");
        std::thread::sleep(Duration::from_millis(50));
        id += 1;
    };
    assert_eq!(answer["result"]["type"], "work_item", "{answer}");
    assert_eq!(answer["result"]["item"]["title"], "Counted PROJ-7");
    // Only what version 1 had: no `cwd` echoed, nothing else added since.
    let mut keys: Vec<_> = answer["result"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert!(
        keys.iter()
            .all(|k| ["type", "item", "stale", "pending"].contains(&k.as_str())),
        "{keys:?}"
    );
    assert!(answer["result"].get("cwd").is_none(), "{answer}");
    // And the daemon ran it where a client that cannot say where it runs is run: the
    // config file's directory.
    assert_eq!(fake.ticket_runs_in().pop().unwrap().2, dir);

    // `cwd` is a version 2 field: refused on this connection, which stays usable.
    let r = ask(
        r#"{"v":1,"id":900,"op":"get","what":"work_item","ticket":"PROJ-7","cwd":"/path/to/dir"}"#,
    );
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["v"], 1, "{r}");
    let r = ask(r#"{"v":1,"id":901,"op":"get","what":"needs_you"}"#);
    assert_eq!(r["ok"], true, "{r}");
}

/// A surface whose config has sources, talking to a daemon started with none (a
/// config changed since, or another `--config`), runs them itself.
#[test]
fn a_surface_with_sources_runs_them_when_the_daemon_has_none() {
    let dir = scratch("tkt-cfg");
    let fake = Fake::new(&dir);
    let (kill, _c) = fake.daemon();
    let daemon = kill.0.id();
    // The daemon read the empty config when it started.
    fake.with_tickets(&[(
        "counted",
        COUNTED_SOURCE,
        "      args: []\n      cache_ttl: 10m\n",
    )]);
    let wt = dir.join("wt").join("PROJ-8").join("api");
    fs::create_dir_all(&wt).unwrap();
    fs::write(dir.join("pane-cwd"), wt.display().to_string()).unwrap();
    let o = fake.surface(&["status", "--json"]).output().unwrap();
    assert_eq!(status_work(&o), "Counted PROJ-8");
    let runs = fake.ticket_runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_ne!(runs[0].0, daemon, "run by the surface, not the daemon");
}

/// A source that hangs in the daemon is killed at its timeout, with what it started,
/// and reported as the ticket's error; `get` never waits on it, and the run that
/// ends is announced as `changed: work_items`.
#[test]
fn a_hanging_source_in_the_daemon_is_killed_and_reported() {
    use std::time::{Duration, Instant};

    let dir = scratch("tkt-hang");
    let fake = Fake::new(&dir);
    fake.with_tickets(&[(
        "hangs",
        HANGING_SOURCE,
        "      args: []\n      timeout: 1s\n",
    )]);
    let (kill, mut c) = fake.daemon();
    let daemon = kill.0.id();
    let feed = Client::connect(&fake.socket(), "feed")
        .unwrap()
        .subscribe(vec![tde_proto::ipc::Topic::WorkItems])
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for ch in feed {
            if tx.send(ch).is_err() {
                return;
            }
        }
    });

    let asked = Instant::now();
    let (item, stale, pending) = work_item(&mut c, "PROJ-9");
    assert!(asked.elapsed() < Duration::from_millis(500), "get waited");
    assert_eq!((item, stale, pending), (None, None, true));

    let ch = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the run's end is announced")
        .unwrap();
    assert_eq!(ch.changed, tde_proto::ipc::Topic::WorkItems);
    let (item, stale, pending) = work_item(&mut c, "PROJ-9");
    assert_eq!((item, pending), (None, false));
    let stale = stale.expect("the timeout is reported");
    assert!(
        stale.contains("hangs") && stale.contains("killed"),
        "{stale}"
    );
    assert_eq!(fake.ticket_runs(), [(daemon, "PROJ-9".to_owned())]);

    let pid: i32 = fs::read_to_string(dir.join("grandchild.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
        if Instant::now() > deadline {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
            panic!("grandchild {pid} survived the source's timeout");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Pushed and fetched copies of one ticket merge in the daemon, newest wins, both
/// ways: a push after the fetch shows, and a fetch after the push shows again.
#[test]
fn pushed_and_fetched_tickets_merge_newest_wins_through_the_daemon() {
    use std::time::{Duration, Instant};

    let dir = scratch("tkt-merge");
    let fake = Fake::new(&dir);
    // Due again two seconds after each fetch, so a fetch follows the push.
    fake.with_tickets(&[(
        "counted",
        COUNTED_SOURCE,
        "      args: []\n      cache_ttl: 2s\n",
    )]);
    let (_kill, mut c) = fake.daemon();
    let until = |c: &mut Client, title: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let got = work_item(c, "PROJ-5").0;
            if got.as_deref() == Some(title) {
                return;
            }
            assert!(Instant::now() < deadline, "never {title}: {got:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    until(&mut c, "Counted PROJ-5");
    // No run in flight: one that ended after the push would be newer than it.
    let deadline = Instant::now() + Duration::from_secs(10);
    while work_item(&mut c, "PROJ-5").2 {
        assert!(Instant::now() < deadline, "a run never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    let o = tde_in(
        &dir,
        &["push", "work_item", "--source", "sync"],
        r#"{"id":"PROJ-5","title":"Pushed later"}"#,
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(
        work_item(&mut c, "PROJ-5").0.as_deref(),
        Some("Pushed later"),
        "the push is newer than the fetch"
    );
    until(&mut c, "Counted PROJ-5");
}
