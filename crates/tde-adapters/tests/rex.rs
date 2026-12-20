//! The Rex adapter against a real Rex server.
//!
//! Every test runs its own server (`rex server run`) on a private Unix socket in a
//! fresh temp directory, with an empty config, its own state directory and
//! `--restore=false`, and the adapter reaches it only by that address (`rex -S`). A
//! user's running Rex server and app are never read or touched. Without `rex` on
//! `PATH` the tests skip, unless `TDE_REQUIRE_REX=1`.
//!
//! `switch` is covered only for what a private server can show: `session.select` is
//! an app client's action, no Rex app connects to a private server, and Rex has no
//! terminal client to attach instead, so the switch says to open the app and what to
//! run then.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tde_adapters::mux::{Env, Mux, NewSession, Rex};
use tde_adapters::{Adapter, AdapterError, CommandOutput, Runner};
use tde_core::{Detail, EntityKind, Graph, HostId, Item, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Variables that would point a command at the user's own multiplexer: Rex's
/// session, block, server and client, and tmux's and zellij's. Stripped from the
/// server and from every command the adapter runs, so nothing here inherits the
/// session the tests were started from.
const MUX_VARS: [&str; 10] = [
    "REX_SESSION",
    "REX_BLOCK",
    "REX_SERVER",
    "REX_CLIENT",
    "TMUX",
    "TMUX_PANE",
    "TMUX_TMPDIR",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

/// A command with [`MUX_VARS`] removed.
fn clean(program: &str) -> Command {
    let mut cmd = Command::new(program);
    for v in MUX_VARS {
        cmd.env_remove(v);
    }
    cmd
}

/// Runs real processes, like `SystemRunner`, without [`MUX_VARS`].
#[derive(Debug, Clone, Copy)]
struct CleanRunner;

impl Runner for CleanRunner {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
        let out = clean(program).args(args).output()?;
        Ok(CommandOutput {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn read(&self, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }
}

/// A private Rex server, stopped and removed on drop.
struct Server {
    child: Child,
    dir: PathBuf,
    address: String,
}

impl Server {
    /// A fresh, empty server, or `None` when rex is not installed.
    fn start() -> Option<Self> {
        Self::start_with("")
    }

    /// A fresh server whose `init.lua` is `config`.
    fn start_with(config: &str) -> Option<Self> {
        if clean("rex").arg("version").output().is_err() {
            assert!(
                std::env::var_os("TDE_REQUIRE_REX").is_none(),
                "TDE_REQUIRE_REX is set but rex is not on PATH"
            );
            eprintln!("skipping: rex is not on PATH");
            return None;
        }
        // Short, because a Unix socket path is limited to about 100 bytes.
        let dir = std::env::temp_dir().join(format!(
            "tde-rex-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("state")).expect("temp dir");
        std::fs::write(dir.join("init.lua"), config).expect("config");
        let socket = dir.join("rex.sock");
        let address = format!("unix://{}", socket.display());
        let mut cmd = clean("rex");
        cmd.args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn().expect("start rex server");
        let server = Self {
            child,
            dir,
            address,
        };
        server.wait_ready(&socket);
        Some(server)
    }

    fn wait_ready(&self, socket: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if socket.exists()
                && clean("rex")
                    .args(["--autostart=false", "-S", &self.address, "ls", "-q"])
                    .output()
                    .is_ok_and(|o| o.status.success())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("private rex server did not come up at {}", self.address);
    }

    fn adapter(&self) -> Rex<CleanRunner> {
        Rex::new(
            CleanRunner,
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

fn of_kind(items: &[Item], kind: EntityKind) -> Vec<&Item> {
    items.iter().filter(|i| i.kind() == kind).collect()
}

#[test]
fn lists_creates_renames_and_kills_sessions_on_a_private_server() {
    let Some(server) = Server::start() else {
        return;
    };
    let rex = server.adapter();
    assert!(rex.snapshot().expect("empty snapshot").is_empty());

    let cwd = std::env::temp_dir().canonicalize().expect("temp dir");
    let id = rex
        .create(&NewSession {
            name: "tde-api".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some(vec!["sleep".to_owned(), "600".to_owned()]),
        })
        .expect("create");

    // The foreground process can take a moment to replace the shell that starts it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let items = loop {
        let items = rex.snapshot().expect("snapshot");
        let running = of_kind(&items, EntityKind::Pane)
            .iter()
            .any(|p| matches!(&p.detail, Detail::Pane { command: Some(c), .. } if c == "sleep"));
        if running || Instant::now() > deadline {
            break items;
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let sessions = of_kind(&items, EntityKind::Session);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, id);
    assert_eq!(sessions[0].name, "tde-api");
    let window = of_kind(&items, EntityKind::Window)
        .into_iter()
        .find(|w| w.parents == [id.clone()])
        .expect("a window in the new session");
    let pane = of_kind(&items, EntityKind::Pane)
        .into_iter()
        .find(|p| p.parents == [window.id.clone()])
        .expect("a block in that window");
    let Detail::Pane {
        cwd: got, command, ..
    } = &pane.detail
    else {
        panic!("not a pane: {pane:?}");
    };
    let got = PathBuf::from(got.as_deref().expect("a cwd"));
    assert_eq!(got.canonicalize().expect("cwd exists"), cwd);
    assert_eq!(command.as_deref(), Some("sleep"));
    Graph::build(items.clone()).expect("a valid graph");

    assert_eq!(rex.rename(&id, "tde-web").expect("rename"), id);
    let names: Vec<String> = of_kind(&rex.snapshot().expect("snapshot"), EntityKind::Session)
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["tde-web"]);

    rex.kill(&id).expect("kill");
    assert!(rex.snapshot().expect("snapshot").is_empty());
}

/// The adapter reaches this server with `-S`, as another server: its processes are
/// read on the server's host, by one `ps` the block read runs there
/// (`rex.exec.session`), so the block's program carries when it started.
#[test]
fn a_block_on_another_server_carries_its_programs_start() {
    let Some(server) = Server::start() else {
        return;
    };
    let rex = server.adapter();
    let cwd = std::env::temp_dir().canonicalize().expect("temp dir");
    let since = unix_now();
    rex.create(&NewSession {
        name: "started".to_owned(),
        cwd: cwd.display().to_string(),
        command: Some(vec!["sleep".to_owned(), "600".to_owned()]),
    })
    .expect("create");
    let deadline = Instant::now() + Duration::from_secs(10);
    let started = loop {
        let items = rex.snapshot().expect("snapshot");
        let started = of_kind(&items, EntityKind::Pane)
            .iter()
            .find_map(|p| match &p.detail {
                Detail::Pane {
                    command: Some(c),
                    foreground_started: Some(t),
                    ..
                } if c == "sleep" => Some(*t),
                _ => None,
            });
        if started.is_some() || Instant::now() > deadline {
            break started;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let started = started.expect("sleep's start, read on the server's host");
    // `ps` ages in whole seconds, read a moment before the clock is.
    assert!(
        (since - 2..=unix_now() + 1).contains(&started),
        "{started} is not between {since} and now"
    );
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or_default())
        .unwrap_or_default()
}

impl Server {
    /// What a block shows, screen and scrollback.
    fn capture(&self, block: &str) -> String {
        let out = clean("rex")
            .args([
                "--autostart=false",
                "-S",
                &self.address,
                "capture",
                "-b",
                block,
            ])
            .output()
            .expect("rex capture");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

#[test]
fn send_types_text_into_a_block_and_presses_enter() {
    let Some(server) = Server::start() else {
        return;
    };
    let rex = server.adapter();
    let cwd = std::env::temp_dir().canonicalize().expect("temp dir");
    // `cat` prints each line it reads, so a line on screen twice was typed and sent.
    let id = rex
        .create(&NewSession {
            name: "typed".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some(vec!["cat".to_owned()]),
        })
        .expect("create");
    let deadline = Instant::now() + Duration::from_secs(10);
    let block = loop {
        let items = rex.snapshot().expect("snapshot");
        let running = of_kind(&items, EntityKind::Pane)
            .into_iter()
            .find(|p| matches!(&p.detail, Detail::Pane { command: Some(c), .. } if c == "cat"));
        if let Some(p) = running {
            break p.id.clone();
        }
        assert!(Instant::now() < deadline, "cat never started");
        std::thread::sleep(Duration::from_millis(100));
    };
    let text = "-n fix it; \"quoted\"";
    rex.send(&block, text).expect("send to the block");
    rex.send(&id, "via session").expect("send to the session");
    let raw = block.as_str().rsplit_once('/').expect("key").1.to_owned();
    let deadline = Instant::now() + Duration::from_secs(10);
    let screen = loop {
        let screen = server.capture(&raw);
        if screen.matches("via session").count() >= 2 || Instant::now() > deadline {
            break screen;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(screen.matches(text).count(), 2, "typed and sent:\n{screen}");
    assert_eq!(screen.matches("via session").count(), 2, "{screen}");
}

#[test]
fn bindings_come_from_the_server_keymap() {
    let config = concat!(
        "rex.bind(\"ctrl+h\", \"pane.focus\", { direction = \"left\" })\n",
        "rex.bind(\"ctrl+b>c\", \"client.tab.new\")\n",
    );
    let Some(server) = Server::start_with(config) else {
        return;
    };
    let rex = server.adapter();
    let all = rex.bindings().expect("bindings");
    let keys: Vec<(&str, &str)> = all
        .iter()
        .map(|b| (b.keys.as_str(), b.command.as_str()))
        .collect();
    assert!(keys.contains(&("ctrl+b>c", "client.tab.new")), "{keys:?}");
    assert_eq!(
        rex.root_keys().expect("root keys"),
        [("ctrl+h".to_owned(), "pane.focus direction=left".to_owned())]
    );
}

#[test]
fn capture_reads_a_blocks_screen_with_its_colors() {
    let Some(server) = Server::start() else {
        return;
    };
    let rex = server.adapter();
    let cwd = std::env::temp_dir().canonicalize().expect("temp dir");
    let id = rex
        .create(&NewSession {
            name: "captured".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some(vec![
                "sh".to_owned(),
                "-c".to_owned(),
                r"printf '\033[31mred-marker\033[0m plain\n'; sleep 600".to_owned(),
            ]),
        })
        .expect("create");
    let deadline = Instant::now() + Duration::from_secs(10);
    let block = loop {
        let items = rex.snapshot().expect("snapshot");
        if let Some(p) = of_kind(&items, EntityKind::Pane).into_iter().next() {
            break p.id.clone();
        }
        assert!(Instant::now() < deadline, "no block");
        std::thread::sleep(Duration::from_millis(100));
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let text = loop {
        let text = rex.capture(&block).expect("capture the block").text;
        if text.contains("red-marker") || Instant::now() > deadline {
            break text;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(text.contains("red-marker"), "{text:?}");
    assert!(text.contains('\u{1b}'), "colors kept: {text:?}");
    let by_session = rex.capture(&id).expect("capture the session").text;
    assert!(by_session.contains("red-marker"), "{by_session:?}");
}

#[test]
fn switch_with_no_rex_app_connected_says_what_to_run() {
    let Some(server) = Server::start() else {
        return;
    };
    let rex = server.adapter();
    let cwd = std::env::temp_dir().canonicalize().expect("temp dir");
    let id = rex
        .create(&NewSession {
            name: "tde-switch".to_owned(),
            cwd: cwd.display().to_string(),
            command: Some(vec!["sleep".to_owned(), "600".to_owned()]),
        })
        .expect("create");
    let err = rex.switch(&id).expect_err("no app to switch");
    let AdapterError::NoClient { command, .. } = &err else {
        panic!("{err}");
    };
    let session = id.as_str().rsplit_once("rex/").expect("a rex id").1;
    assert_eq!(
        command,
        &format!(
            "rex -S {} do session.select session_id={session}",
            server.address
        )
    );
}
