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
//! From inside Rex, a row of a host that runs Rex opens on that host's Rex server
//! (`rex -S <label> do session.select …`), where `<label>` is the host's entry in
//! `rex hosts`: the config's name for it, else its ssh target. A session, window or
//! pane opens that way. A tmux session of a host opens in a new window of this Rex
//! running the same ssh command (`rex run --shell=none`). zellij says it cannot yet.
//! Over ssh and tmux only a session opens: a window, pane or agent of a
//! host says to open its session.
//!
//! What a host sends is data from another machine. The session's name goes into a
//! command the host's shell reads and into a tmux window title, so only a plain name
//! (letters, digits and `_ - + = , @ %`) is opened: any other is refused, not quoted,
//! as the shell may not read POSIX quoting. tmux runs ssh directly, with no shell,
//! the ssh target follows `--`, and the title is built from the validated name with
//! tmux's format characters escaped.

use tde_adapters::mux::Env;
use tde_adapters::mux::place::{tmux_argv, tmux_literal};
use tde_adapters::mux::{Mux as _, Rex};
use tde_adapters::{BoundedRunner, Runner};
use tde_core::hosts::{Hosts, ssh_target};
use tde_core::text::clean_line;
use tde_core::{Attach, HostId, ItemId, MuxError, Profile, Switched, Target, shell_line};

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

/// How long Rex may take to say which hosts it knows, or to select a session.
const REX_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Rex, as opening a host's row needs it.
pub(crate) trait RexReach {
    /// The labels `rex hosts` lists.
    fn labels(&self) -> Result<Vec<String>, String>;
    /// Select the row `id` of `host` on the Rex server `label`.
    fn select(&self, host: &str, label: &str, id: &ItemId) -> Result<(), String>;
    /// Run `argv` in a new window of the Rex this runs in (`rex run`).
    fn run(&self, argv: &[String]) -> Result<(), String>;
}

/// [`RexReach`] through the `rex` CLI, each call bounded by [`REX_BUDGET`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveRex;

impl RexReach for LiveRex {
    fn labels(&self) -> Result<Vec<String>, String> {
        tde_adapters::mux::rex::host_labels(&BoundedRunner::new(REX_BUDGET))
            .map_err(|e| clean_line(&e.to_string()))
    }

    fn select(&self, host: &str, label: &str, id: &ItemId) -> Result<(), String> {
        Rex::new(
            BoundedRunner::new(REX_BUDGET),
            HostId::new(host),
            Profile::Personal,
            Env::default(),
        )
        .on_server(label)
        .switch(id)
        .map(drop)
        .map_err(|e| clean_line(&e.to_string()))
    }

    fn run(&self, argv: &[String]) -> Result<(), String> {
        let args = rex_run_args(argv);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        BoundedRunner::new(REX_BUDGET)
            .stdout("rex", &args)
            .map(drop)
            .map_err(|e| clean_line(&e.to_string()))
    }
}

/// The `rex run` arguments for `argv`: `--shell=none` runs it as it is, with no
/// shell to read it, and nothing after `--` is read as an option.
fn rex_run_args(argv: &[String]) -> Vec<String> {
    ["run", "--shell=none", "--"]
        .iter()
        .map(|a| (*a).to_owned())
        .chain(argv.iter().cloned())
        .collect()
}

/// What Enter on a row of another host does.
pub(crate) struct Opener {
    hosts: Hosts,
    rex: Box<dyn RexReach>,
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
    pub(crate) fn new(hosts: Hosts, rex: Box<dyn RexReach>) -> Self {
        Self {
            hosts,
            rex,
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
        let row = Row { host, kind, key };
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
        if env.rex_session.is_some() {
            return self.open_in_rex(row);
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

impl Opener {
    /// A row of a host that runs Rex, opened on that host's Rex server.
    fn open_in_rex(&self, row: &Row<'_>) -> Result<Switched, MuxError> {
        let Row { host, kind, key } = *row;
        let unsupported = |why: String| MuxError::Unsupported(why);
        // A tmux session of a host opens as it does in tmux, over ssh, but in a new
        // window of this Rex.
        if let (true, Some(session)) = (kind == "session", tmux_session(key)) {
            return self
                .rex
                .run(&ssh_argv(&self.hosts, host, session))
                .map(|()| Switched::Done)
                .map_err(|e| MuxError::Failed(format!("rex run: {e}")));
        }
        if kind == "session" && key.starts_with("tmux/") {
            return Err(unsupported(format!(
                "{host}: this tmux session's name has characters a shell could read as more, so it is not opened"
            )));
        }
        if !rex_key(kind, key) {
            return Err(unsupported(if key.starts_with("rex/") {
                format!("{host}: only a session, window or pane of its Rex opens from here")
            } else {
                format!("{host}: this is not a Rex session: opening it from Rex is not built yet")
            }));
        }
        let labels = self
            .rex
            .labels()
            .map_err(|e| MuxError::Failed(format!("rex hosts: {e}")))?;
        let target = ssh_target(&self.hosts, host);
        let label = [host, target, target.rsplit('@').next().unwrap_or(target)]
            .into_iter()
            .find(|c| labels.iter().any(|l| l == c))
            .ok_or_else(|| {
                unsupported(format!(
                    "{host} is not in `rex hosts`: add it to Rex, or open it from a shell"
                ))
            })?;
        let id = ItemId::new(format!("{kind}:{host}:{key}"));
        self.rex
            .select(host, label, &id)
            .map(|()| Switched::Done)
            .map_err(|e| MuxError::Failed(format!("rex {label}: {e}")))
    }
}

/// Whether `key` (`rex/<session>[/<window or block>]`) is one Rex can select on a
/// server: each part is a Rex id of the kind it stands for (`session:`, `window:`,
/// `block:`, then letters, digits and `_ . -`). The ids go to `rex` as arguments,
/// some of them bare (`rex window focus <id>`), so a part that does not start as an
/// id does, such as one that starts with `-`, would be read as an option.
fn rex_key(kind: &str, key: &str) -> bool {
    let Some(rest) = key.strip_prefix("rex/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let id = |part: &str, prefix: &str| {
        part.strip_prefix(prefix).is_some_and(|tail| {
            !tail.is_empty()
                && tail
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        })
    };
    match (kind, parts.as_slice()) {
        ("session", [s]) => id(s, "session:"),
        ("window", [s, w]) => id(s, "session:") && id(w, "window:"),
        ("pane", [s, b]) => id(s, "session:") && id(b, "block:"),
        _ => false,
    }
}

/// A row of a host, as its id and name say.
struct Row<'a> {
    host: &'a str,
    /// The id's entity kind (`session`).
    kind: &'a str,
    /// The id's key (`tmux/<name>`).
    key: &'a str,
}

/// How a session of a host opens, or why it does not.
fn plan(hosts: &Hosts, row: &Row<'_>, env: &Env) -> Result<Plan, String> {
    let Row { host, kind, key } = *row;
    if kind != "session" {
        return Err(format!(
            "only a session of {host} opens from here so far: open its session"
        ));
    }
    let session = tmux_session(key).ok_or_else(|| {
        format!("{host}: this session is not one of its tmux: opening it is not built yet")
    })?;
    if env.zellij.is_some() {
        return Err(format!(
            "opening a session of {host} from zellij is not built yet"
        ));
    }
    let ssh = ssh_argv(hosts, host, session);
    if env.tmux.is_none() {
        return Ok(Plan::Attach(ssh));
    }
    // The window's title is built from what was validated, never from the row's
    // free text: tmux expands formats (`#(...)`) in `-n`, so `#` is doubled, and a
    // `;` would end the command, so it is dropped. The host's name is the config's
    // and may hold either.
    let title = tmux_literal(&format!("{host}:{session}")).replace(';', "_");
    // The ssh command goes as separate arguments, so tmux runs it with no shell: the
    // user's default shell may not be POSIX.
    let mut args = vec!["new-window".to_owned(), "-n".to_owned(), title];
    args.extend(tmux_argv(&ssh));
    Ok(Plan::Window(args))
}

/// The command that attaches the tmux session `session` (already validated) of
/// `host` over ssh, creating it when it is not there.
fn ssh_argv(hosts: &Hosts, host: &str, session: &str) -> Vec<String> {
    let remote = shell_line(&["tmux", "new-session", "-A", "-s", session].map(str::to_owned));
    ["ssh", "-t", "--", ssh_target(hosts, host), remote.as_str()]
        .map(str::to_owned)
        .to_vec()
}

/// The name of a tmux session from a host's id key (`tmux/<name>`). The name is sent
/// to the host's shell, which may not read POSIX quoting (fish), so only a plain one
/// goes: letters, digits and `_ - + = , @ %`, none of which any shell, or tmux's
/// formats, give a meaning to. Any other name is refused, not quoted.
fn tmux_session(key: &str) -> Option<&str> {
    let name = key.strip_prefix("tmux/")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-+=,@%".contains(c);
    (!name.is_empty() && name.chars().all(plain)).then_some(name)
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
            // Each argument on its own, between `|`s, so a word with spaces is one.
            self.ran.borrow_mut().push(
                std::iter::once(program)
                    .chain(args.iter().copied())
                    .collect::<Vec<_>>()
                    .join("|"),
            );
            Ok(self.out.clone())
        }

        fn read(&self, _: &str) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    /// Rex as the tests have it: these `rex hosts` labels, and what was selected.
    #[derive(Clone, Default)]
    struct FakeRex {
        labels: Vec<String>,
        labels_fail: bool,
        select_fail: bool,
        calls: std::rc::Rc<RefCell<Vec<String>>>,
    }

    impl RexReach for FakeRex {
        fn labels(&self) -> Result<Vec<String>, String> {
            self.calls.borrow_mut().push("labels".to_owned());
            if self.labels_fail {
                return Err("no rex".to_owned());
            }
            Ok(self.labels.clone())
        }

        fn select(&self, host: &str, label: &str, id: &ItemId) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("{host}|{label}|{id}"));
            if self.select_fail {
                return Err("no app client".to_owned());
            }
            Ok(())
        }

        fn run(&self, argv: &[String]) -> Result<(), String> {
            self.calls
                .borrow_mut()
                .push(format!("run|{}", argv.join("|")));
            if self.select_fail {
                return Err("no app client".to_owned());
            }
            Ok(())
        }
    }

    fn no_rex() -> Box<dyn RexReach> {
        Box::new(FakeRex::default())
    }

    fn in_rex() -> Env {
        Env {
            rex_session: Some("session:01a2".to_owned()),
            ..Env::default()
        }
    }

    /// Open `id` from inside Rex, with `rex` as Rex, as the config's host `box`
    /// (ssh target `deploy@box.example`).
    fn open_in_rex(id: &str, rex: &FakeRex) -> Result<Switched, MuxError> {
        let mut warnings = Vec::new();
        Opener::new(hosts(), Box::new(rex.clone()))
            .open(
                &row(id),
                |_| Some(Reach::Up),
                &in_rex(),
                &local(),
                &Recorder::ok(),
                &mut warnings,
            )
            .expect("handled")
    }

    fn rex_with(labels: &[&str]) -> FakeRex {
        FakeRex {
            labels: labels.iter().map(|l| (*l).to_owned()).collect(),
            ..FakeRex::default()
        }
    }

    const RS: &str = "session:01a2-0001";

    #[test]
    fn from_rex_a_session_window_or_pane_opens_on_the_hosts_rex_server() {
        for (id, want) in [
            (
                format!("session:box:rex/{RS}"),
                format!("session:box:rex/{RS}"),
            ),
            (
                format!("window:box:rex/{RS}/window:01a2-0012"),
                format!("window:box:rex/{RS}/window:01a2-0012"),
            ),
            (
                format!("pane:box:rex/{RS}/block:01a2-0121"),
                format!("pane:box:rex/{RS}/block:01a2-0121"),
            ),
        ] {
            let rex = rex_with(&["box"]);
            assert_eq!(open_in_rex(&id, &rex).expect("opened"), Switched::Done);
            assert_eq!(
                *rex.calls.borrow(),
                ["labels".to_owned(), format!("box|box|{want}")]
            );
        }
    }

    #[test]
    fn the_rex_label_is_the_config_name_then_the_ssh_target_then_its_host_part() {
        let id = format!("session:box:rex/{RS}");
        for (labels, label) in [
            (vec!["box", "deploy@box.example"], "box"),
            (
                vec!["deploy@box.example", "box.example"],
                "deploy@box.example",
            ),
            (vec!["other", "box.example"], "box.example"),
        ] {
            let rex = rex_with(&labels);
            assert_eq!(open_in_rex(&id, &rex).expect("opened"), Switched::Done);
            assert_eq!(rex.calls.borrow()[1], format!("box|{label}|{id}"));
        }
    }

    #[test]
    fn a_host_rex_does_not_list_says_so_and_selects_nothing() {
        let rex = rex_with(&["other"]);
        let e = open_in_rex(&format!("session:box:rex/{RS}"), &rex)
            .expect_err("unlisted")
            .to_string();
        assert!(e.contains("not in `rex hosts`"), "{e}");
        assert_eq!(*rex.calls.borrow(), ["labels"]);
    }

    #[test]
    fn rex_that_fails_to_list_or_to_select_says_so() {
        let id = format!("session:box:rex/{RS}");
        let mut rex = rex_with(&["box"]);
        rex.labels_fail = true;
        let e = open_in_rex(&id, &rex).expect_err("labels").to_string();
        assert!(e.contains("rex hosts: no rex"), "{e}");
        let mut rex = rex_with(&["box"]);
        rex.select_fail = true;
        let e = open_in_rex(&id, &rex).expect_err("select").to_string();
        assert!(e.contains("rex box: no app client"), "{e}");
    }

    #[test]
    fn from_rex_only_a_rex_row_of_the_expected_shape_opens_and_rex_is_not_asked_otherwise() {
        for id in [
            // A tmux window or pane, an agent.
            "pane:box:tmux/%3".to_owned(),
            "window:box:tmux/work:1".to_owned(),
            format!("agent:box:rex/{RS}/block:01a2-0121"),
            // Shapes a host could send: extra parts, an empty part, odd characters.
            format!("session:box:rex/{RS}/extra"),
            "session:box:rex/".to_owned(),
            "window:box:rex/s".to_owned(),
            "session:box:rex/a b".to_owned(),
            "session:box:rex/a=b".to_owned(),
            "session:box:rex/a;b".to_owned(),
            "session:box:rex/$(x)".to_owned(),
            "pane:box:rex/s//b".to_owned(),
            // A part that would be read as an option, or is not the id of its kind.
            format!("window:box:rex/{RS}/-Sx"),
            "pane:box:rex/-x/b".to_owned(),
            format!("pane:box:rex/{RS}/-x"),
            format!("pane:box:rex/{RS}/window:01a2-0012"),
            format!("window:box:rex/{RS}/block:01a2-0121"),
            "session:box:rex/-s".to_owned(),
            "session:box:rex/session:".to_owned(),
        ] {
            let rex = rex_with(&["box"]);
            assert!(open_in_rex(&id, &rex).is_err(), "{id}");
            assert!(rex.calls.borrow().is_empty(), "{id}: asked Rex");
        }
    }

    #[test]
    fn from_rex_a_tmux_session_of_a_host_opens_over_ssh_in_a_new_rex_window() {
        // The host need not run Rex, so `rex hosts` is not asked.
        let rex = rex_with(&[]);
        assert_eq!(
            open_in_rex("session:box:tmux/work", &rex).expect("opened"),
            Switched::Done
        );
        assert_eq!(
            *rex.calls.borrow(),
            ["run|ssh|-t|--|deploy@box.example|tmux new-session -A -s work"]
        );
    }

    #[test]
    fn rex_runs_the_command_as_it_is_with_no_shell_and_no_option_after_the_dashes() {
        let argv = ["ssh", "-t", "--", "h", "tmux new-session -A -s w"].map(str::to_owned);
        assert_eq!(
            rex_run_args(&argv).join("|"),
            "run|--shell=none|--|ssh|-t|--|h|tmux new-session -A -s w"
        );
    }

    #[test]
    fn from_rex_a_tmux_name_a_shell_could_read_as_more_is_refused_and_a_failed_run_says_so() {
        for name in ["a b", "a;b", "$(x)", "a'b", "-x y", ""] {
            let rex = rex_with(&["box"]);
            let id = format!("session:box:tmux/{name}");
            let e = open_in_rex(&id, &rex).expect_err("refused").to_string();
            assert!(e.contains("tmux session"), "{id}: {e}");
            assert!(rex.calls.borrow().is_empty(), "{id}: ran");
        }
        let rex = FakeRex {
            select_fail: true,
            ..FakeRex::default()
        };
        let e = open_in_rex("session:box:tmux/work", &rex)
            .expect_err("failed")
            .to_string();
        assert!(e.contains("rex run") && e.contains("no app client"), "{e}");
    }

    #[test]
    fn a_down_host_is_down_from_rex_too() {
        let rex = rex_with(&["box"]);
        let mut warnings = Vec::new();
        let got = Opener::new(hosts(), Box::new(rex.clone()))
            .open(
                &row(&format!("session:box:rex/{RS}")),
                |_| Some(Reach::Down("no answer in 2 s".to_owned())),
                &in_rex(),
                &local(),
                &Recorder::ok(),
                &mut warnings,
            )
            .expect("handled");
        assert!(got.expect_err("down").to_string().contains("is down"));
        assert!(rex.calls.borrow().is_empty());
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
        let r =
            Opener::new(hosts(), no_rex()).open(t, |_| reach, env, &local(), runner, &mut warnings);
        (r, warnings)
    }

    #[test]
    fn a_row_of_this_machine_or_of_no_configured_host_is_not_handled_here() {
        // Even when the config names a host as this machine is named.
        let mut named_alike = hosts();
        named_alike.insert("laptop".to_owned(), HostDef::default());
        let mut warnings = Vec::new();
        let r = Recorder::ok();
        let got = Opener::new(named_alike, no_rex()).open(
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
        let mut opener = Opener::new(hosts(), no_rex());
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
            "tmux|new-window|-n|box:work|ssh|-t|--|deploy@box.example|tmux new-session -A -s work"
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
    fn a_name_the_hosts_shell_or_tmux_could_read_as_more_is_refused() {
        let r = Recorder::ok();
        for key in [
            "tmux/",
            "tmux/a.b",
            "tmux/a:b",
            "tmux/a\u{1b}b",
            "rex/abc",
            "tmux/it's",
            "tmux/$(x)",
            "tmux/a b",
            "tmux/#(touch /tmp/x)",
            "tmux/a;",
            "tmux/a\\b",
            "tmux/a\"b",
        ] {
            for env in [Env::default(), in_tmux()] {
                let (got, _) = open(
                    &row(&format!("session:box:{key}")),
                    Some(Reach::Up),
                    &env,
                    &r,
                );
                assert!(got.expect("handled").is_err(), "{key}");
            }
        }
        assert!(r.ran.borrow().is_empty(), "nothing ran for any");
    }

    #[test]
    fn the_window_title_escapes_tmux_formats_and_runs_ssh_without_a_shell() {
        let mut h = Hosts::new();
        h.insert("a#(b);".to_owned(), HostDef::default());
        let r = Recorder::ok();
        let mut warnings = Vec::new();
        let got = Opener::new(h, no_rex())
            .open(
                &row("session:a#(b);:tmux/work"),
                |_| Some(Reach::Up),
                &in_tmux(),
                &local(),
                &r,
                &mut warnings,
            )
            .expect("handled");
        assert_eq!(got.expect("opened"), Switched::Done);
        // `#` doubled, `;` gone; ssh and its words are separate arguments.
        assert_eq!(
            r.ran.borrow()[0],
            "tmux|new-window|-n|a##(b)_:work|ssh|-t|--|a#(b);|tmux new-session -A -s work"
        );
    }

    #[test]
    fn only_a_session_opens_and_rex_and_zellij_say_they_cannot_yet() {
        let r = Recorder::ok();
        let (got, _) = open(&row("pane:box:tmux/%3"), Some(Reach::Up), &in_tmux(), &r);
        assert!(got.expect("handled").is_err());
        let env = Env {
            zellij: Some("0".to_owned()),
            ..Env::default()
        };
        let (got, _) = open(&row("session:box:tmux/work"), Some(Reach::Up), &env, &r);
        let e = got.expect("handled").expect_err("not built").to_string();
        assert!(e.contains("not built yet"), "{e}");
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
