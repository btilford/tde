//! The Rex adapter against a real Rex server.
//!
//! Every test runs its own server (`rex server run`) on a private Unix socket in a
//! fresh temp directory, with an empty config, its own state directory and
//! `--restore=false`, and the adapter reaches it only by that address (`rex -S`). A
//! user's running Rex server and app are never read or touched. Without `rex` on
//! `PATH` the tests skip, unless `TDE_REQUIRE_REX=1`.
//!
//! Not covered: `switch`, because `session.select` is a client action and a private
//! server has no Rex app connected.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tde_adapters::mux::{Env, Mux, NewSession, Rex};
use tde_adapters::{Adapter, SystemRunner};
use tde_core::{Detail, EntityKind, Graph, HostId, Item, Profile};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Variables that would point a `rex` command at the user's own server or client.
const REX_VARS: [&str; 4] = ["REX_SESSION", "REX_BLOCK", "REX_SERVER", "REX_CLIENT"];

/// A private Rex server, stopped and removed on drop.
struct Server {
    child: Child,
    dir: PathBuf,
    address: String,
}

impl Server {
    /// A fresh, empty server, or `None` when rex is not installed.
    fn start() -> Option<Self> {
        if Command::new("rex").arg("version").output().is_err() {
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
        std::fs::write(dir.join("init.lua"), "").expect("empty config");
        let socket = dir.join("rex.sock");
        let address = format!("unix://{}", socket.display());
        let mut cmd = Command::new("rex");
        cmd.args(["server", "run", "--listen", &address, "--restore=false"])
            .arg("--state-dir")
            .arg(dir.join("state"))
            .arg("--config")
            .arg(dir.join("init.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for v in REX_VARS {
            cmd.env_remove(v);
        }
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
                && Command::new("rex")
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
            command: Some("sleep 600".to_owned()),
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
    let Detail::Pane { cwd: got, command } = &pane.detail else {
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
