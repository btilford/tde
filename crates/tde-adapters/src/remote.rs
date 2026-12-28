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

/// The program and arguments that run `remote` on `host`.
fn ssh_argv(host: &str, remote: &str) -> (String, Vec<String>) {
    (
        "ssh".to_owned(),
        [
            "-o",
            "BatchMode=yes",
            "-o",
            CONNECT_TIMEOUT,
            "--",
            host,
            remote,
        ]
        .map(str::to_owned)
        .to_vec(),
    )
}

/// Run `remote` on `host`: `Err` is why it could not be asked, on one line.
fn ask(runner: &dyn Runner, host: &str, remote: &str) -> Result<CommandOutput, String> {
    let (program, args) = ssh_argv(host, remote);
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
/// `tde` is asked for its tmux sessions.
pub fn fetch(runner: &dyn Runner, host: &str, profile: Profile) -> Fetched {
    let out = match ask(runner, host, "tde snapshot --json") {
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
        Some(NOT_FOUND) => via_tmux(runner, host, profile),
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
                "tde-proto version {v} on the host, {SNAPSHOT_VERSION} here"
            ));
        }
        None => return Err("the host's snapshot has no version".to_owned()),
    }
    serde_json::from_value(value)
        .map_err(|e| clean_line(&format!("the host's snapshot cannot be read: {e}")))
}

/// The sessions of tmux on `host`, as items under the host. The format puts the
/// attached count first, so a name with a `:` in it stays whole.
fn via_tmux(runner: &dyn Runner, host: &str, profile: Profile) -> Fetched {
    let remote = "tmux list-sessions -F '#{session_attached}:#{session_name}'";
    let out = match ask(runner, host, remote) {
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
        let (program, args) = ssh_argv("my-host", remote);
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
        let (program, args) = ssh_argv("my-host", "tde snapshot --json");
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
    fn a_host_with_tde_gives_its_snapshot() {
        let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(SNAP));
        let Fetched::Up { snapshot, via } = fetch(&runner, "my-host", Profile::Personal) else {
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
        );
        assert_eq!(down, Fetched::Down("no answer in 2 s".to_owned()));
    }

    #[test]
    fn a_host_ssh_cannot_reach_is_down_with_ssh_s_own_words() {
        let mut out = CommandOutput::failed(255, "");
        out.stderr = "ssh: connect to host my-host port 22: Connection refused\n".to_owned();
        let runner = FixtureRunner::default().with(&snapshot_key(), out);
        assert_eq!(
            fetch(&runner, "my-host", Profile::Personal),
            Fetched::Down("ssh: connect to host my-host port 22: Connection refused".to_owned())
        );
    }

    #[test]
    fn a_host_s_error_comes_back_on_one_line_without_control_characters() {
        let mut out = CommandOutput::failed(255, "");
        out.stderr = "denied\u{1b}[2J\n".to_owned();
        let runner = FixtureRunner::default().with(&snapshot_key(), out);
        let Fetched::Down(why) = fetch(&runner, "my-host", Profile::Personal) else {
            panic!("host should be down");
        };
        assert!(!why.contains('\u{1b}'), "{why:?}");
    }

    #[test]
    fn a_host_on_another_protocol_version_is_named_with_both() {
        let newer = r#"{"version":2,"items":[],"extra":true}"#;
        let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(newer));
        assert_eq!(
            fetch(&runner, "my-host", Profile::Personal),
            Fetched::Down("tde-proto version 2 on the host, 1 here".to_owned())
        );
    }

    #[test]
    fn a_reply_that_is_not_a_snapshot_is_down_and_never_a_panic() {
        for text in ["", "not json", "{}", r#"{"version":1}"#] {
            let runner = FixtureRunner::default().with(&snapshot_key(), CommandOutput::ok(text));
            assert!(
                matches!(
                    fetch(&runner, "my-host", Profile::Personal),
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
        let Fetched::Up { snapshot, via } = fetch(&runner, "my-host", Profile::Work) else {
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
        let Fetched::Up { snapshot, .. } = fetch(&runner, "my-host", Profile::Personal) else {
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
            fetch(&runner, "my-host", Profile::Personal),
            Fetched::Down("neither tde nor tmux is on the host".to_owned())
        );
    }

    #[test]
    fn a_tmux_line_with_no_name_is_left_out() {
        let runner = FixtureRunner::default()
            .with(&snapshot_key(), CommandOutput::failed(127, ""))
            .with(&tmux_key(), CommandOutput::ok("0:\nno colon\n0:ok\n"));
        let Fetched::Up { snapshot, .. } = fetch(&runner, "my-host", Profile::Personal) else {
            panic!("host should be up");
        };
        assert_eq!(snapshot.items.len(), 2);
    }
}
