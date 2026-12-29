//! A remote host's items over ssh (story tde-hosts-snapshot).
//!
//! [`fetch`] asks a host for what `tde snapshot --json` prints there. A host without
//! `tde` answers with its tmux sessions instead, through plain ssh: slower to be
//! useful and thinner, but it needs nothing installed. Either way the host gets
//! [`BUDGET`] and no more: a host that does not answer is reported down, with why,
//! and never waited on.
//!
//! ssh never asks for a password or a host key (`BatchMode`), since nothing here
//! owns a terminal. `--` ends ssh's options before the host, so a name can never
//! be read as one (the config refuses a leading `-` too).
//!
//! Given a private directory ([`reuse_dir`]), ssh keeps one connection per host open
//! (`ControlMaster=auto`, `ControlPersist`): the next ask, of the same host, from
//! this process or another, is a command on a connection that is already there, not
//! a new handshake. Without one it connects each time, as it did.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tde_core::text::clean_line;
use tde_core::{Detail, EntityKind, HostId, Item, ItemId, Profile};
use tde_proto::{SNAPSHOT_VERSION, Snapshot};

use crate::runner::{CommandOutput, Runner};

/// How long one host may take, ssh's connect and the remote command together. The
/// caller gives its runner this as the timeout.
pub const BUDGET: Duration = Duration::from_secs(2);

/// How long ssh may take to connect, in seconds: the same budget.
const CONNECT_TIMEOUT: &str = "ConnectTimeout=2";

/// How long ssh keeps a connection open with no command on it, in seconds: long
/// enough for the next refresh or portal, short enough to leave nothing behind.
const PERSIST: &str = "ControlPersist=60";

/// The longest directory that leaves room for ssh's socket name (`%C`, 40
/// characters) under the 104 a unix socket path may hold.
const MAX_REUSE_DIR: usize = 60;

/// What a host would not say, as the empty state shows it.
const NO_ANSWER: &str = "no answer in 2 s";

/// The shell's exit status for a program it cannot find.
const NOT_FOUND: i32 = 127;

/// How a host's items were got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// `tde snapshot --json` on the host: everything it sees.
    Tde,
    /// Plain ssh and tmux, for a host with no `tde`: its sessions only.
    Tmux,
}

/// What asking a host came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The host answered.
    Up {
        /// Its items.
        snapshot: Snapshot,
        /// How they were got.
        via: Via,
    },
    /// The host could not be asked, or its answer could not be read: why, on one
    /// line without control characters.
    Down(String),
}

/// The directory ssh keeps its connections in, under tde's state directory `state`:
/// `<state>/ssh`, made private (`0700`) if it is not there. `None` when it cannot be
/// trusted, and ssh then connects each time: a directory that is not a plain
/// directory of ours (a link, group or world access, another owner), a path ssh
/// would misread in `ControlPath` (a `%` or white space) or that leaves no room for
/// a socket's name, or a system that is not unix.
pub fn reuse_dir(state: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let dir = state.join("ssh");
        let text = dir.to_str()?;
        if text.len() > MAX_REUSE_DIR || text.contains('%') || text.contains(char::is_whitespace) {
            return None;
        }
        if std::fs::symlink_metadata(&dir).is_err() {
            std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
        }
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        let ours = std::fs::metadata(state).ok()?.uid();
        (meta.is_dir() && meta.mode() & 0o077 == 0 && meta.uid() == ours).then_some(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = state;
        None
    }
}

/// The program and arguments that run `remote` on `host`, over the connections in
/// `reuse` ([`reuse_dir`]) when there is a directory for them. Public so a test can
/// name the command a fixture answers.
#[doc(hidden)]
pub fn ssh_command(host: &str, remote: &str, reuse: Option<&Path>) -> (String, Vec<String>) {
    ssh_argv(host, remote, reuse)
}

fn ssh_argv(host: &str, remote: &str, reuse: Option<&Path>) -> (String, Vec<String>) {
    let mut args = options(reuse);
    args.extend(["--", host, remote].map(str::to_owned));
    ("ssh".to_owned(), args)
}

/// The `-o` options every ssh and scp here starts with: no questions, a connect
/// budget, and the kept connection when there is a directory for it.
fn options(reuse: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = ["-o", "BatchMode=yes", "-o", CONNECT_TIMEOUT]
        .map(str::to_owned)
        .into();
    if let Some(dir) = reuse {
        args.extend(["-o", "ControlMaster=auto", "-o", PERSIST].map(str::to_owned));
        args.extend(["-o".to_owned(), format!("ControlPath={}/%C", dir.display())]);
    }
    args
}

/// The program and arguments that copy `local` to `dest` (a path under the home
/// directory) on `host`, over the same kept connection as the asks. `--` ends the
/// options, so neither the file nor the host can be read as one.
fn scp_argv(local: &Path, host: &str, dest: &str, reuse: Option<&Path>) -> (String, Vec<String>) {
    let mut args = vec!["-q".to_owned()];
    args.extend(options(reuse));
    args.extend(["--".to_owned(), local.display().to_string()]);
    args.push(format!("{host}:{dest}"));
    ("scp".to_owned(), args)
}

/// Copy the file `local` to `dest` under the home directory of `host`: `Err` is why
/// it could not be copied, on one line. A copy that scp itself refuses is an `Ok`
/// with its exit status and what it said, as for any command.
pub fn copy(
    runner: &dyn Runner,
    local: &Path,
    host: &str,
    dest: &str,
    reuse: Option<&Path>,
) -> Result<CommandOutput, String> {
    let (program, args) = scp_argv(local, host, dest, reuse);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    runner
        .run(&program, &args)
        .map_err(|e| clean_line(&format!("{program}: {e}")))
}

/// Run `remote` on `host`: `Err` is why it could not be asked, on one line.
pub fn ask(
    runner: &dyn Runner,
    host: &str,
    remote: &str,
    reuse: Option<&Path>,
) -> Result<CommandOutput, String> {
    let (program, args) = ssh_argv(host, remote, reuse);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    runner.run(&program, &args).map_err(|e| {
        if e.kind() == std::io::ErrorKind::TimedOut {
            NO_ANSWER.to_owned()
        } else {
            clean_line(&format!("{program}: {e}"))
        }
    })
}

/// The last line of `text` that is not blank, cleaned for one line.
fn last_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| clean_line(l.trim()))
}

/// Why a command that exited with `out.code` gave nothing: its last line of
/// standard error, else its exit status.
fn failure(program: &str, out: &CommandOutput) -> String {
    last_line(&out.stderr).unwrap_or_else(|| format!("{program} exited with {:?}", out.code))
}

/// Ask `host` (as ssh names it) for its items, which carry `profile` when it has
/// to make them up (the tmux way). `tde snapshot --json` first; a host that has no
/// `tde` is asked for its tmux sessions. `reuse` is where ssh keeps connections
/// ([`reuse_dir`]), if anywhere.
pub fn fetch(runner: &dyn Runner, host: &str, profile: Profile, reuse: Option<&Path>) -> Fetched {
    let out = match ask(runner, host, "tde snapshot --json", reuse) {
        Ok(out) => out,
        Err(why) => return Fetched::Down(why),
    };
    match out.code {
        Some(0) => match read_snapshot(&out.stdout) {
            Ok(snapshot) => Fetched::Up {
                snapshot,
                via: Via::Tde,
            },
            Err(why) => Fetched::Down(why),
        },
        Some(NOT_FOUND) => via_tmux(runner, host, profile, reuse),
        _ => Fetched::Down(failure("ssh", &out)),
    }
}

/// Read what `tde snapshot --json` printed. A version this tde does not read is
/// named, with both, before anything else is tried on it: the top level is closed,
/// so a newer host would otherwise fail on a key and say nothing useful.
fn read_snapshot(text: &str) -> Result<Snapshot, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| clean_line(&format!("the host's snapshot is not JSON: {e}")))?;
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(v) if v == u64::from(SNAPSHOT_VERSION) => {}
        Some(v) => {
            return Err(format!(
                "tde-proto version {v} on the host, {SNAPSHOT_VERSION} here: run `tde host install` again"
            ));
        }
        None => return Err("the host's snapshot has no version".to_owned()),
    }
    serde_json::from_value(value)
        .map_err(|e| clean_line(&format!("the host's snapshot cannot be read: {e}")))
}

/// The sessions of tmux on `host`, as items under the host. The format puts the
/// attached count first, so a name with a `:` in it stays whole.
fn via_tmux(runner: &dyn Runner, host: &str, profile: Profile, reuse: Option<&Path>) -> Fetched {
    let remote = "tmux list-sessions -F '#{session_attached}:#{session_name}'";
    let out = match ask(runner, host, remote, reuse) {
        Ok(out) => out,
        Err(why) => return Fetched::Down(why),
    };
    let text = format!("{}{}", out.stdout, out.stderr);
    match out.code {
        Some(0) => {}
        // tmux with no server running exits 1 and says so: the host is up, and
        // has no sessions.
        Some(1) if text.contains("no server running") || text.contains("No such file") => {
            return Fetched::Up {
                snapshot: Snapshot::new(vec![host_item(host, profile)]),
                via: Via::Tmux,
            };
        }
        Some(NOT_FOUND) => {
            return Fetched::Down("neither tde nor tmux is on the host".to_owned());
        }
        _ => return Fetched::Down(failure("tmux", &out)),
    }
    let id = HostId::new(host);
    let mut items = vec![host_item(host, profile)];
    for line in out.stdout.lines() {
        let Some((attached, name)) = line.split_once(':') else {
            continue;
        };
        let name = clean_line(name);
        if name.is_empty() {
            continue;
        }
        let item = Item::new(
            ItemId::on_host(EntityKind::Session, &id, &name),
            name,
            id.clone(),
            profile,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: attached.trim().parse::<u32>().is_ok_and(|n| n > 0),
                key: None,
                server_started: None,
            },
        );
        // No parent: a session is on its host by its `host`, and the graph has no
        // edge from a host to a session.
        items.push(item);
    }
    Fetched::Up {
        snapshot: Snapshot::new(items),
        via: Via::Tmux,
    }
}

/// The host as an item: not this machine.
fn host_item(host: &str, profile: Profile) -> Item {
    let id = HostId::new(host);
    Item::new(ItemId::host(&id), host, id, profile, Detail::host(false))
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;
    use crate::runner::FixtureRunner;

    const SNAP: &str = r#"{"version":1,"items":[{"id":"host:laptop","name":"laptop","host":"laptop","profile":"personal","kind":"host","local":true}]}"#;

    fn key(remote: &str) -> String {
        let (program, args) = ssh_argv("my-host", remote, None);
        std::iter::once(program)
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn snapshot_key() -> String {
        key("tde snapshot --json")
    }

    fn tmux_key() -> String {
        key("tmux list-sessions -F '#{session_attached}:#{session_name}'")
    }

    /// A runner that cannot start anything.
    struct Broken(io::ErrorKind);

    impl Runner for Broken {
        fn run(&self, program: &str, _args: &[&str]) -> io::Result<CommandOutput> {
            Err(io::Error::new(self.0, format!("{program} failed")))
        }

        fn read(&self, _path: &str) -> io::Result<String> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    #[test]
    fn ssh_ends_its_options_before_the_host_and_never_asks_a_question() {
        let (program, args) = ssh_argv("my-host", "tde snapshot --json", None);
        assert_eq!(program, "ssh");
        assert_eq!(
            args,
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=2",
                "--",
                "my-host",
                "tde snapshot --json"
            ]
        );
    }

    #[test]
    fn with_a_directory_ssh_keeps_one_connection_per_host() {
        let dir = Path::new("/state/ssh");
        let (_, args) = ssh_argv("my-host", "tde snapshot --json", Some(dir));
        assert_eq!(
            args,
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=2",
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPersist=60",
                "-o",
                "ControlPath=/state/ssh/%C",
                "--",
                "my-host",
                "tde snapshot --json"
            ],
            "the options come before `--`, the host and command after it"
        );
        // Without one, nothing about connections is asked of ssh.
        let (_, plain) = ssh_argv("my-host", "x", None);
        assert!(!plain.iter().any(|a| a.contains("Control")), "{plain:?}");
    }

    #[test]
    fn a_fetch_over_a_directory_runs_the_same_commands_over_the_kept_connection() {
        let dir = Path::new("/state/ssh");
        let key = |remote: &str| {
            let (p, a) = ssh_argv("my-host", remote, Some(dir));
            std::iter::once(p).chain(a).collect::<Vec<_>>().join(" ")
        };
        let runner =
            FixtureRunner::default().with(&key("tde snapshot --json"), CommandOutput::ok(SNAP));
        let got = fetch(&runner, "my-host", Profile::Personal, Some(dir));
        assert!(matches!(got, Fetched::Up { via: Via::Tde, .. }), "{got:?}");
    }

    #[cfg(unix)]
    mod reuse {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        use super::*;

        fn scratch(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("tde-reuse-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .expect("scratch");
            dir
        }

        #[test]
        fn the_directory_is_made_private_and_reused() {
            let state = scratch("make");
            let dir = reuse_dir(&state).expect("a directory");
            assert_eq!(dir, state.join("ssh"));
            let mode = std::fs::metadata(&dir).expect("made").permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            assert_eq!(reuse_dir(&state), Some(dir), "found again, not an error");
            let _ = std::fs::remove_dir_all(&state);
        }

        #[test]
        fn a_directory_others_can_reach_or_that_is_a_link_is_not_trusted() {
            let state = scratch("open");
            std::fs::DirBuilder::new()
                .mode(0o755)
                .create(state.join("ssh"))
                .expect("open dir");
            std::fs::set_permissions(state.join("ssh"), std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            assert_eq!(reuse_dir(&state), None, "group and world may reach it");
            std::fs::remove_dir(state.join("ssh")).expect("rm");
            let elsewhere = scratch("elsewhere");
            std::os::unix::fs::symlink(&elsewhere, state.join("ssh")).expect("link");
            assert_eq!(reuse_dir(&state), None, "a link to somewhere else");
            let _ = std::fs::remove_dir_all(&state);
            let _ = std::fs::remove_dir_all(&elsewhere);
        }

        #[test]
        fn a_path_ssh_would_misread_or_that_leaves_no_room_for_a_socket_gets_none() {
            let state = scratch("odd");
            for odd in ["with space", "with%percent"] {
                let under = state.join(odd);
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&under)
                    .expect("odd");
                assert_eq!(reuse_dir(&under), None, "{odd}");
            }
            let long = state.join("x".repeat(80));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&long)
                .expect("long");
            assert_eq!(reuse_dir(&long), None, "too long for a socket's name");
            // No state directory at all: nothing to put it in.
            assert_eq!(reuse_dir(&state.join("missing")), None);
            let _ = std::fs::remove_dir_all(&state);
        }
    }

    #[test]
    fn a_host_with_tde_gives_its_snapshot() {
        let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(SNAP));
        let Fetched::Up { snapshot, via } = fetch(&runner, "my-host", Profile::Personal, None)
        else {
            panic!("host should be up");
        };
        assert_eq!(via, Via::Tde);
        assert_eq!(snapshot.items.len(), 1);
    }

    #[test]
    fn a_host_that_does_not_answer_in_time_is_down_and_says_so() {
        let down = fetch(
            &Broken(io::ErrorKind::TimedOut),
            "my-host",
            Profile::Personal,
            None,
        );
        assert_eq!(down, Fetched::Down("no answer in 2 s".to_owned()));
    }

    #[test]
    fn a_host_ssh_cannot_reach_is_down_with_ssh_s_own_words() {
        let mut out = CommandOutput::failed(255, "");
        out.stderr = "ssh: connect to host my-host port 22: Connection refused\n".to_owned();
        let runner = FixtureRunner::default().with(&snapshot_key(), out);
        assert_eq!(
            fetch(&runner, "my-host", Profile::Personal, None),
            Fetched::Down("ssh: connect to host my-host port 22: Connection refused".to_owned())
        );
    }

    #[test]
    fn a_host_s_error_comes_back_on_one_line_without_control_characters() {
        let mut out = CommandOutput::failed(255, "");
        out.stderr = "denied\u{1b}[2J\n".to_owned();
        let runner = FixtureRunner::default().with(&snapshot_key(), out);
        let Fetched::Down(why) = fetch(&runner, "my-host", Profile::Personal, None) else {
            panic!("host should be down");
        };
        assert!(!why.contains('\u{1b}'), "{why:?}");
    }

    #[test]
    fn a_host_on_another_protocol_version_is_named_with_both() {
        let newer = r#"{"version":2,"items":[],"extra":true}"#;
        let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(newer));
        assert_eq!(
            fetch(&runner, "my-host", Profile::Personal, None),
            Fetched::Down(
                "tde-proto version 2 on the host, 1 here: run `tde host install` again".to_owned()
            )
        );
    }

    #[test]
    fn a_reply_that_is_not_a_snapshot_is_down_and_never_a_panic() {
        for text in ["", "not json", "{}", r#"{"version":1}"#] {
            let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(text));
            assert!(
                matches!(
                    fetch(&runner, "my-host", Profile::Personal, None),
                    Fetched::Down(_)
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_host_without_tde_gives_its_tmux_sessions_under_the_host() {
        let runner = FixtureRunner::default()
            .with(
                &snapshot_key(),
                CommandOutput::failed(127, "tde: not found"),
            )
            .with(&tmux_key(), CommandOutput::ok("1:work\n0:a:b\n"));
        let Fetched::Up { snapshot, via } = fetch(&runner, "my-host", Profile::Work, None) else {
            panic!("host should be up");
        };
        assert_eq!(via, Via::Tmux);
        let names: Vec<_> = snapshot.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["my-host", "work", "a:b"]);
        let work = &snapshot.items[1];
        assert!(matches!(
            work.detail,
            Detail::Session { attached: true, .. }
        ));
        assert!(work.parents.is_empty());
        assert_eq!(work.host, HostId::new("my-host"));
        tde_core::Graph::build(snapshot.items.clone()).expect("the items build a graph");
        assert_eq!(work.profile, Profile::Work);
    }

    #[test]
    fn a_host_with_no_tmux_server_is_up_with_no_sessions() {
        let runner = FixtureRunner::default()
            .with(&snapshot_key(), CommandOutput::failed(127, ""))
            .with(
                &tmux_key(),
                CommandOutput::failed(1, "no server running on /tmp/tmux-1000/default"),
            );
        let Fetched::Up { snapshot, .. } = fetch(&runner, "my-host", Profile::Personal, None)
        else {
            panic!("host should be up");
        };
        assert_eq!(snapshot.items.len(), 1);
    }

    #[test]
    fn a_host_with_neither_tde_nor_tmux_says_so() {
        let runner = FixtureRunner::default()
            .with(&snapshot_key(), CommandOutput::failed(127, ""))
            .with(&tmux_key(), CommandOutput::failed(127, ""));
        assert_eq!(
            fetch(&runner, "my-host", Profile::Personal, None),
            Fetched::Down("neither tde nor tmux is on the host".to_owned())
        );
    }

    #[test]
    fn a_tmux_line_with_no_name_is_left_out() {
        let runner = FixtureRunner::default()
            .with(&snapshot_key(), CommandOutput::failed(127, ""))
            .with(&tmux_key(), CommandOutput::ok("0:\nno colon\n0:ok\n"));
        let Fetched::Up { snapshot, .. } = fetch(&runner, "my-host", Profile::Personal, None)
        else {
            panic!("host should be up");
        };
        assert_eq!(snapshot.items.len(), 2);
    }
}
