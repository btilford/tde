//! Enter on a row of a remote host (story tde-hosts-open-remote, decision 28).
//!
//! A host that is down says so and nothing hangs: its state is already known from
//! the feed, so no ssh is run to find out. One that is still loading says that. A
//! session of an up host opens through ssh and the host's own tmux
//! (`ssh -t -- <host> tmux new-session -A -s <name>`):
//!
//! - inside tmux, in a new window of this tmux named `<host>:<name>`, with a
//!   warning, said once while the portal runs, that tmux is now nested;
//! - outside a multiplexer, by handing the terminal that command
//!   ([`Switched::Attach`]), as a local switch does.
//!
//! Rex and zellij say they cannot yet. Only a session opens so far: a window, pane
//! or agent of a host says to open its session.
//!
//! What a host sends is data from another machine. The session's name goes into a
//! command the host's shell reads, so it is quoted word by word, the ssh target
//! follows `--`, and a name tmux itself cannot hold is refused.

use tde_adapters::Runner;
use tde_adapters::mux::Env;
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::text::{clean_line, is_clean};
use tde_core::{Attach, HostId, MuxError, Switched, Target, shell_line};

/// Whether a host of the config can be reached now, as the feed knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reach {
    /// It answered.
    Up,
    /// It did not: why.
    Down(String),
    /// It has not answered yet.
    Loading,
}

/// What Enter on a row of another host does.
#[derive(Debug)]
pub(crate) struct Opener {
    hosts: Hosts,
    /// The nested-tmux warning was given.
    warned: bool,
}

/// How a session of a host opens here.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// A new window of this tmux, with these `tmux` arguments.
    Window(Vec<String>),
    /// This terminal runs the command itself.
    Attach(Vec<String>),
}

impl Opener {
    pub(crate) const fn new(hosts: Hosts) -> Self {
        Self {
            hosts,
            warned: false,
        }
    }

    /// Open `target`, when it is a row of one of the config's hosts (never this
    /// machine): `None` for any other row, which the multiplexer handles. `reach`
    /// says how a host stands; a warning for the user goes to `warnings`.
    pub(crate) fn open(
        &mut self,
        target: &Target,
        reach: impl FnOnce(&str) -> Option<Reach>,
        env: &Env,
        local: &HostId,
        runner: &dyn Runner,
        warnings: &mut Vec<String>,
    ) -> Option<Result<Switched, MuxError>> {
        let mut parts = target.id.as_str().splitn(3, ':');
        let (kind, host, key) = (parts.next()?, parts.next()?, parts.next()?);
        if host == local.as_str() || !self.hosts.contains_key(host) {
            return None;
        }
        let row = Row {
            host,
            kind,
            key,
            name: &target.name,
        };
        Some(self.open_row(&row, reach(host), env, runner, warnings))
    }

    fn open_row(
        &mut self,
        row: &Row<'_>,
        reach: Option<Reach>,
        env: &Env,
        runner: &dyn Runner,
        warnings: &mut Vec<String>,
    ) -> Result<Switched, MuxError> {
        let host = row.host;
        match reach {
            Some(Reach::Up) => {}
            Some(Reach::Down(why)) => {
                return Err(MuxError::Unsupported(format!(
                    "host {host} is down: {}",
                    clean_line(&why)
                )));
            }
            Some(Reach::Loading) | None => {
                return Err(MuxError::Unsupported(format!(
                    "host {host} has not answered yet: try again in a moment"
                )));
            }
        }
        let plan = plan(&self.hosts, row, env).map_err(MuxError::Unsupported)?;
        match plan {
            Plan::Attach(argv) => Ok(Switched::Attach(Attach::new(argv))),
            Plan::Window(args) => {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                let out = runner
                    .run("tmux", &args)
                    .map_err(|e| MuxError::Failed(clean_line(&format!("tmux: {e}"))))?;
                if !out.success() {
                    return Err(MuxError::Failed(clean_line(&format!(
                        "tmux: {}",
                        out.stderr.trim()
                    ))));
                }
                if !self.warned {
                    self.warned = true;
                    warnings.push(format!(
                        "{host} opened in a new window: tmux is nested, so press your prefix key twice to reach the tmux on {host}"
                    ));
                }
                Ok(Switched::Done)
            }
        }
    }
}

/// A row of a host, as its id and name say.
struct Row<'a> {
    host: &'a str,
    /// The id's entity kind (`session`).
    kind: &'a str,
    /// The id's key (`tmux/<name>`).
    key: &'a str,
    /// The row's name as shown.
    name: &'a str,
}

/// How a session of a host opens, or why it does not.
fn plan(hosts: &Hosts, row: &Row<'_>, env: &Env) -> Result<Plan, String> {
    let Row {
        host,
        kind,
        key,
        name,
    } = *row;
    if kind != "session" {
        return Err(format!(
            "only a session of {host} opens from here so far: open its session"
        ));
    }
    let session = tmux_session(key).ok_or_else(|| {
        format!("{host}: this session is not one of its tmux: opening it is not built yet")
    })?;
    if env.rex_session.is_some() {
        return Err(format!(
            "opening a session of {host} from Rex is not built yet"
        ));
    }
    if env.zellij.is_some() {
        return Err(format!(
            "opening a session of {host} from zellij is not built yet"
        ));
    }
    let remote = shell_line(&["tmux", "new-session", "-A", "-s", session].map(str::to_owned));
    let ssh = ["ssh", "-t", "--", ssh_target(hosts, host), remote.as_str()]
        .map(str::to_owned)
        .to_vec();
    if env.tmux.is_none() {
        return Ok(Plan::Attach(ssh));
    }
    let title = clean_line(&format!("{host}:{name}"));
    Ok(Plan::Window(vec![
        "new-window".to_owned(),
        "-n".to_owned(),
        title,
        shell_line(&ssh),
    ]))
}

/// The name of a tmux session from a host's id key (`tmux/<name>`): one tmux can
/// hold, which has no `.` or `:` (tmux turns them into `_`) and no control character.
fn tmux_session(key: &str) -> Option<&str> {
    let name = key.strip_prefix("tmux/")?;
    (!name.is_empty() && is_clean(name) && !name.contains(['.', ':'])).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io;

    use tde_adapters::CommandOutput;
    use tde_core::ItemId;
    use tde_core::hosts::HostDef;

    use super::*;

    /// Records the commands it is asked to run, and answers with `out`.
    struct Recorder {
        ran: RefCell<Vec<String>>,
        out: CommandOutput,
    }

    impl Recorder {
        fn ok() -> Self {
            Self {
                ran: RefCell::default(),
                out: CommandOutput::ok(""),
            }
        }
    }

    impl Runner for Recorder {
        fn run(&self, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
            self.ran.borrow_mut().push(
                std::iter::once(program)
                    .chain(args.iter().copied())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            Ok(self.out.clone())
        }

        fn read(&self, _: &str) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    fn hosts() -> Hosts {
        let mut h = Hosts::new();
        h.insert(
            "box".to_owned(),
            HostDef {
                ssh: Some("deploy@box.example".to_owned()),
                ..HostDef::default()
            },
        );
        h
    }

    fn row(id: &str) -> Target {
        Target {
            id: ItemId::new(id),
            name: "work".to_owned(),
            path: None,
        }
    }

    fn in_tmux() -> Env {
        Env {
            tmux: Some("/tmp/tmux-1000/default,1,0".to_owned()),
            ..Env::default()
        }
    }

    fn local() -> HostId {
        HostId::new("laptop")
    }

    fn open(
        t: &Target,
        reach: Option<Reach>,
        env: &Env,
        runner: &Recorder,
    ) -> (Option<Result<Switched, MuxError>>, Vec<String>) {
        let mut warnings = Vec::new();
        let r = Opener::new(hosts()).open(t, |_| reach, env, &local(), runner, &mut warnings);
        (r, warnings)
    }

    #[test]
    fn a_row_of_this_machine_or_of_no_configured_host_is_not_handled_here() {
        // Even when the config names a host as this machine is named.
        let mut named_alike = hosts();
        named_alike.insert("laptop".to_owned(), HostDef::default());
        let mut warnings = Vec::new();
        let r = Recorder::ok();
        let got = Opener::new(named_alike).open(
            &row("session:laptop:tmux/work"),
            |_| Some(Reach::Up),
            &in_tmux(),
            &local(),
            &r,
            &mut warnings,
        );
        assert!(got.is_none(), "this machine's rows are the multiplexer's");
        let r = Recorder::ok();
        for id in [
            "session:laptop:tmux/work",
            "session:other:tmux/work",
            "project:x",
        ] {
            let (got, _) = open(&row(id), Some(Reach::Up), &in_tmux(), &r);
            assert!(got.is_none(), "{id}");
        }
        assert!(r.ran.borrow().is_empty());
    }

    #[test]
    fn a_host_that_is_down_says_why_and_runs_nothing() {
        let r = Recorder::ok();
        let (got, _) = open(
            &row("session:box:tmux/work"),
            Some(Reach::Down("no answer in 2 s".to_owned())),
            &in_tmux(),
            &r,
        );
        let e = got.expect("handled").expect_err("down");
        assert_eq!(e.to_string(), "host box is down: no answer in 2 s");
        assert!(r.ran.borrow().is_empty(), "no ssh, no tmux");
    }

    #[test]
    fn a_host_that_has_not_answered_says_so_and_runs_nothing() {
        let r = Recorder::ok();
        for reach in [Some(Reach::Loading), None] {
            let (got, _) = open(&row("session:box:tmux/work"), reach, &in_tmux(), &r);
            let e = got.expect("handled").expect_err("loading").to_string();
            assert!(e.contains("has not answered yet"), "{e}");
        }
        assert!(r.ran.borrow().is_empty());
    }

    #[test]
    fn a_session_opens_in_a_new_tmux_window_over_ssh_and_warns_once() {
        let r = Recorder::ok();
        let mut opener = Opener::new(hosts());
        let mut warnings = Vec::new();
        for _ in 0..2 {
            let got = opener
                .open(
                    &row("session:box:tmux/work"),
                    |_| Some(Reach::Up),
                    &in_tmux(),
                    &local(),
                    &r,
                    &mut warnings,
                )
                .expect("handled");
            assert_eq!(got.expect("opened"), Switched::Done);
        }
        assert_eq!(
            r.ran.borrow()[0],
            "tmux new-window -n box:work ssh -t -- deploy@box.example 'tmux new-session -A -s work'"
        );
        assert_eq!(r.ran.borrow().len(), 2, "both opens ran tmux");
        assert_eq!(warnings.len(), 1, "said once: {warnings:?}");
        assert!(warnings[0].contains("nested"));
    }

    #[test]
    fn outside_a_multiplexer_the_terminal_is_given_the_ssh_command() {
        let r = Recorder::ok();
        let (got, warnings) = open(
            &row("session:box:tmux/work"),
            Some(Reach::Up),
            &Env::default(),
            &r,
        );
        let Switched::Attach(a) = got.expect("handled").expect("attach") else {
            panic!("an attach");
        };
        assert_eq!(
            a.argv,
            [
                "ssh",
                "-t",
                "--",
                "deploy@box.example",
                "tmux new-session -A -s work"
            ]
        );
        assert!(r.ran.borrow().is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn a_name_is_quoted_for_the_hosts_shell_and_the_target_follows_dashes() {
        let r = Recorder::ok();
        let (got, _) = open(
            &row("session:box:tmux/it's $(x)"),
            Some(Reach::Up),
            &Env::default(),
            &r,
        );
        let Switched::Attach(a) = got.expect("handled").expect("attach") else {
            panic!("an attach");
        };
        assert_eq!(a.argv[..4], ["ssh", "-t", "--", "deploy@box.example"]);
        assert_eq!(
            a.argv[4], r"tmux new-session -A -s 'it'\''s $(x)'",
            "one word the host's shell reads back as the name"
        );
    }

    #[test]
    fn a_name_tmux_cannot_hold_is_refused() {
        let r = Recorder::ok();
        for key in ["tmux/", "tmux/a.b", "tmux/a:b", "tmux/a\u{1b}b", "rex/abc"] {
            let (got, _) = open(
                &row(&format!("session:box:{key}")),
                Some(Reach::Up),
                &Env::default(),
                &r,
            );
            assert!(got.expect("handled").is_err(), "{key}");
        }
        assert!(r.ran.borrow().is_empty());
    }

    #[test]
    fn only_a_session_opens_and_rex_and_zellij_say_they_cannot_yet() {
        let r = Recorder::ok();
        let (got, _) = open(&row("pane:box:tmux/%3"), Some(Reach::Up), &in_tmux(), &r);
        assert!(got.expect("handled").is_err());
        for env in [
            Env {
                rex_session: Some("s".to_owned()),
                ..Env::default()
            },
            Env {
                zellij: Some("0".to_owned()),
                ..Env::default()
            },
        ] {
            let (got, _) = open(&row("session:box:tmux/work"), Some(Reach::Up), &env, &r);
            let e = got.expect("handled").expect_err("not built").to_string();
            assert!(e.contains("not built yet"), "{e}");
        }
        assert!(r.ran.borrow().is_empty());
    }

    #[test]
    fn a_tmux_that_fails_says_so_and_does_not_warn() {
        let r = Recorder {
            ran: RefCell::default(),
            out: CommandOutput {
                code: Some(1),
                stdout: String::new(),
                stderr: "no server running\n".to_owned(),
            },
        };
        let (got, warnings) = open(
            &row("session:box:tmux/work"),
            Some(Reach::Up),
            &in_tmux(),
            &r,
        );
        let e = got.expect("handled").expect_err("failed").to_string();
        assert!(e.contains("no server running"), "{e}");
        assert!(warnings.is_empty());
    }
}
