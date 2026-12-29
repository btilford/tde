//! `tde cmd`, the command line from any pane (decision 22, P4), and the CLI verbs
//! its commands map to: `tde send`, `tde kill`, `tde rename`, `tde switch` and
//! `tde yank`. A line and its CLI verb run the same code ([`Executor`]).
//!
//! `prefix :` runs `tde cmd --open` (see `tde keys export`): a one-line, full-width
//! pane along the bottom of the window, covering no pane. It grows to about ten
//! lines for completion and short output, and shrinks after; long output opens a
//! pane of its own. `Esc` closes it, and the pane goes with it.
//!
//! Targets are the pane that had focus (`@pane`, the default), or `@agents:blocked`,
//! `@agents`, `@sessions`, `@sessions:<name>`, `@<name>`. `:send` reads each agent
//! target again right before its send, and sends only while it is as it was when
//! the line was typed: still blocked on the same message since the same time, or
//! still not blocked (the cards' send guard).
//!
//! `:tmux <cmd>` runs `tmux` with the words as argv, never through a shell.

use std::collections::HashSet;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::fake::FAKE_NOW;
use tde_adapters::mux::{self, Env};
use tde_adapters::{Adapter, Fake, LocalHost, SystemRunner};
use tde_core::layout::Side;
use tde_core::{
    Attach, Config, EntityKind, Graph, ItemId, MuxActions, MuxKind, Profile, Switched, Target,
};
use tde_tui::card::BlockedOn;
use tde_tui::cmdline::{self, CmdLine, Ctx, Exec, History, Line, Ran, Scope, Surface, TargetRow};
use tde_tui::section::{Load, Section};
use tde_tui::{Entries, Look, NoMux, RecordingMux};

use crate::{nav, split, unix_now};

/// The tmux pane option that marks the pane `--open` made.
pub(crate) const MARK: &str = tde_core::marks::CMD;

/// The tmux pane option that marks a pane opened for long output.
const OUTPUT_MARK: &str = "@tde-cmd-output";

/// More lines of output than this open a pane of their own.
const LONG: usize = 6;

#[derive(Debug, Args)]
pub struct CmdArgs {
    /// Open the command line as a one-line pane along the bottom of this tmux window,
    /// covering no pane. What `prefix :` from `tde keys export` runs.
    #[arg(long, conflicts_with_all = ["fake", "line", "pane"])]
    open: bool,
    /// With --open: the tmux client that pressed the key (`#{client_name}`).
    #[arg(long, requires = "open", value_name = "NAME")]
    client: Option<String>,
    /// The pane that had focus, as the multiplexer names it (`%3`): `@pane`, and the
    /// target when a line names none. --open passes it.
    #[arg(long, value_name = "PANE")]
    pane: Option<String>,
    /// This terminal is the pane --open made: the line grows and shrinks it. Said
    /// by --open on the command line rather than read back from the pane's mark,
    /// which --open sets only after the pane, and the line in it, has started.
    #[arg(long, hide = true, conflicts_with_all = ["open", "fake", "line"])]
    sized: bool,
    /// Use the built-in sample data and a recording multiplexer.
    #[arg(long)]
    fake: bool,
    #[command(flatten)]
    delay: crate::stagger::FakeDelay,
    /// Print the verb table as markdown (`docs/command-line.md`) and exit.
    #[arg(long, conflicts_with_all = ["open", "line"])]
    verbs: bool,
    /// Run this line (`':send @agents:blocked "yes"'`) and print what it says,
    /// instead of opening the line to type.
    #[arg(value_name = "LINE")]
    line: Option<String>,
}

/// A target as the CLI verbs take it: `@agents:blocked`, or a session or agent
/// name with or without its `@`.
fn spec_word(word: &str) -> String {
    if word.starts_with('@') {
        word.to_owned()
    } else {
        format!("@{word}")
    }
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Who to send to: `@agents:blocked`, `@agents`, `@sessions:<name>`, or a
    /// session or agent name.
    #[arg(value_name = "TARGET")]
    target: String,
    /// What to type, then Enter. Words are joined with spaces.
    #[arg(value_name = "TEXT", required = true, num_args = 1..)]
    text: Vec<String>,
    /// Use the built-in sample data and a recording multiplexer.
    #[arg(long)]
    fake: bool,
}

#[derive(Debug, Args)]
pub struct TargetsArgs {
    /// The targets: `@sessions:<name>`, `@agents`, or session or agent names.
    #[arg(value_name = "TARGET", required = true, num_args = 1..)]
    targets: Vec<String>,
    /// Use the built-in sample data and a recording multiplexer.
    #[arg(long)]
    fake: bool,
}

#[derive(Debug, Args)]
pub struct RenameArgs {
    /// The session: its name, or `@sessions:<name>`.
    #[arg(value_name = "TARGET")]
    target: String,
    /// Its new name.
    #[arg(value_name = "NAME")]
    name: String,
    /// Use the built-in sample data and a recording multiplexer.
    #[arg(long)]
    fake: bool,
}

/// One of the CLI verbs a command maps to.
#[derive(Debug)]
pub enum Verb<'a> {
    /// `tde send`.
    Send(&'a SendArgs),
    /// `tde kill`.
    Kill(&'a TargetsArgs),
    /// `tde rename`.
    Rename(&'a RenameArgs),
    /// `tde switch`.
    Switch(&'a TargetsArgs),
    /// `tde yank`.
    Yank(&'a TargetsArgs),
}

/// Run a CLI verb as the line it maps to: `tde send @x yes` is `:send @x yes`.
pub fn verb(config_path: &Path, v: &Verb<'_>) -> Result<ExitCode> {
    let specs = |t: &[String]| -> Vec<String> { t.iter().map(|w| spec_word(w)).collect() };
    let (name, words, fake) = match v {
        Verb::Send(a) => ("send", vec![spec_word(&a.target), a.text.join(" ")], a.fake),
        Verb::Kill(a) => ("kill", specs(&a.targets), a.fake),
        Verb::Switch(a) => ("switch", specs(&a.targets), a.fake),
        Verb::Yank(a) => ("yank", specs(&a.targets), a.fake),
        Verb::Rename(a) => ("rename", vec![spec_word(&a.target), a.name.clone()], a.fake),
    };
    let verb = tde_core::cmdline::find(name).context("a verb of the table")?;
    let line = Line {
        verb,
        rest: words.join(" "),
        words,
    };
    let config = Config::load_from(config_path)?;
    let mut world = World::new(&config, config_path, fake, None)?;
    let scope = world.scope.clone();
    let ran = Executor {
        world: &mut world,
        interactive: false,
        reads: None,
    }
    .run_line(&line, &scope);
    if let Some(a) = world.attach.take() {
        return crate::attach::finish(Switched::Attach(a));
    }
    print_ran(&ran)
}

fn print_ran(ran: &Ran) -> Result<ExitCode> {
    let mut out = String::new();
    for l in &ran.output {
        out.push_str(l);
        out.push('\n');
    }
    if ran.problem {
        eprint!("{out}");
        return Ok(ExitCode::FAILURE);
    }
    crate::emit(&out)?;
    Ok(ExitCode::SUCCESS)
}

/// What a command acts on, and through what.
struct World {
    scope: Scope,
    mux: Box<dyn MuxActions>,
    read: Option<BlockedOn>,
    fake: bool,
    config_path: PathBuf,
    now: i64,
    kind: Option<MuxKind>,
    lenses: Vec<(String, String)>,
    /// The actions' names and commands, for `:run`'s completion.
    actions: Vec<(String, String)>,
    /// A switch with no client to move: how to attach the terminal, once the line
    /// has closed.
    attach: Option<Attach>,
    /// The targets are still being read ([`World::waiting`]): a line that acts on
    /// one says so instead of running.
    loading: bool,
}

/// What a worker reads for the line's targets: the panes and agents, the session
/// tde runs in, and which multiplexer.
#[derive(Debug, Clone, Default)]
struct WorldRead {
    items: Vec<tde_core::Item>,
    current: Option<ItemId>,
    kind: Option<MuxKind>,
    host: Option<tde_core::HostId>,
    /// What could not be read; the rest still loads.
    warnings: Vec<String>,
}

/// This machine's panes and agents, on any thread.
fn read_world(config: &Config) -> Result<WorldRead> {
    let mut warnings = Vec::new();
    let crate::LocalRead {
        mut items,
        current,
        mux,
        host,
    } = crate::read_local(config, Env::from_process(), true, &mut |w| warnings.push(w))?;
    match nav::statuses() {
        Ok(s) => {
            let s = nav::resumed(&items, &host, &s);
            nav::add_agents(&mut items, &host, &s, unix_now(), nav::timeouts(config));
        }
        Err(e) => warnings.push(format!("{e:#}")),
    }
    Ok(WorldRead {
        items,
        current,
        kind: mux,
        host: Some(host),
        warnings,
    })
}

/// The sample's panes and agents.
fn read_sample() -> Result<WorldRead> {
    Ok(WorldRead {
        items: Fake::sample().snapshot()?,
        ..WorldRead::default()
    })
}

impl World {
    fn new(config: &Config, config_path: &Path, fake: bool, pane: Option<&str>) -> Result<Self> {
        let mut w = Self::waiting(config, config_path, fake);
        let read = if fake {
            read_sample()?
        } else {
            read_world(config)?
        };
        for warning in &read.warnings {
            eprintln!("tde: {warning}");
        }
        w.take(read, pane)?;
        Ok(w)
    }

    /// The world before its targets are read: no rows, and a multiplexer that says
    /// the sessions are still loading. [`World::take`] fills it in.
    fn waiting(config: &Config, config_path: &Path, fake: bool) -> Self {
        let lenses = config
            .resolved_lenses()
            .map(|l| {
                l.all()
                    .iter()
                    .map(|l| {
                        (
                            l.name.clone(),
                            format!("by {}", tde_tui::nav::lens_label(l)),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let read: BlockedOn = if fake {
            Arc::new(|a: &ItemId| nav::fake_blocked_on(Fake::sample(), a, true))
        } else {
            Arc::new(nav::blocked_now)
        };
        let mux: Box<dyn MuxActions> = if fake {
            Box::new(RecordingMux::sample())
        } else {
            Box::new(tde_tui::portal_feed::Unanswered)
        };
        Self {
            scope: Scope::default(),
            mux,
            read: Some(read),
            fake,
            config_path: config_path.to_owned(),
            now: if fake { FAKE_NOW } else { unix_now() },
            kind: None,
            lenses,
            actions: crate::run_action::names(
                config,
                tde_core::custom_actions::binds::Surface::Portal,
            ),
            attach: None,
            loading: true,
        }
    }

    /// Take in the targets a worker read: the rows, the pane the line was opened
    /// from (`pane`), and the multiplexer to act through.
    fn take(&mut self, read: WorldRead, pane: Option<&str>) -> Result<()> {
        let WorldRead {
            items,
            current,
            kind,
            host,
            ..
        } = read;
        self.loading = false;
        if self.fake {
            let entries = Entries::build(&Graph::build(items)?);
            // The sample's shell pane: where the line was opened from.
            self.scope = Scope {
                rows: cmdline::rows_of(&entries.rows),
                selection: Vec::new(),
                focused: Some(TargetRow::pane(
                    ItemId::new("pane:host-a:%4"),
                    pane.unwrap_or("%4"),
                    "host-a",
                )),
            };
            return Ok(());
        }
        let host = match host {
            Some(h) => h,
            None => LocalHost::new(SystemRunner, Profile::Personal).host_id()?,
        };
        let cwd =
            std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
        self.mux = match kind {
            Some(k) => {
                let m = mux::local(
                    k,
                    SystemRunner,
                    host.clone(),
                    Profile::Personal,
                    Env::from_process(),
                );
                Box::new(crate::lineage::bridge(m, &items, cwd).with_current(current))
            }
            None => Box::new(NoMux),
        };
        self.kind = kind;
        let entries = Entries::build(&Graph::build(items)?);
        let rows = cmdline::rows_of(&entries.rows);
        let focused = pane.map(|p| {
            let id = ItemId::on_host(
                EntityKind::Pane,
                &host,
                &format!("{}/{p}", kind.map_or("tmux", MuxKind::name)),
            );
            // An agent's pane is that agent: it has a state and an ask to guard.
            entries
                .rows
                .iter()
                .find(|e| e.pane.as_ref() == Some(&id))
                .and_then(TargetRow::of)
                .unwrap_or_else(|| TargetRow::pane(id, p, host.as_str()))
        });
        self.scope = Scope {
            rows,
            selection: Vec::new(),
            focused,
        };
        Ok(())
    }

    /// `tde --config <path> <args>` run to its end, and what it printed.
    /// Start `tde ARGS` and leave it running after the line closes: `:keys`'s menu
    /// replays the chosen key in the pane the line was opened from, so the line's
    /// own pane must be gone by then. Its own process group, and no terminal, so
    /// closing the line's pane does not end it.
    fn tde_detached(&self, args: &[&str]) -> Result<(), String> {
        let argv = split::tde_argv(&self.config_path, args).map_err(|e| format!("{e:#}"))?;
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd.spawn()
            .map(drop)
            .map_err(|e| format!("tde {}: {e}", args.join(" ")))
    }

    fn tde(&self, args: &[&str]) -> Ran {
        let argv = match split::tde_argv(&self.config_path, args) {
            Ok(a) => a,
            Err(e) => return Ran::said(format!("{e:#}"), true),
        };
        match std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
        {
            Ok(o) => {
                let mut lines: Vec<String> = String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect();
                lines.extend(
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .map(str::to_owned),
                );
                Ran {
                    output: lines,
                    problem: !o.status.success(),
                    close: false,
                }
            }
            Err(e) => Ran::said(format!("tde {}: {e}", args.join(" ")), true),
        }
    }
}

/// Carries out `tde cmd`'s lines, and the CLI verbs they map to.
struct Executor<'a> {
    world: &'a mut World,
    /// The line is open in a terminal: `:yank` copies with OSC 52, long output
    /// opens a pane.
    interactive: bool,
    /// The interactive line's reads, on workers ([`Exec::pump`]).
    reads: Option<Reads>,
}

/// What the open line reads after its first frame.
struct Reads {
    /// The targets: the panes and agents.
    world: Section<WorldRead>,
    /// The pane the line was opened from, as `--pane` named it.
    pane: Option<String>,
    /// What could not be read, said once the line has closed.
    warnings: Vec<String>,
}

/// How long the targets may take before the line says so: they keep loading.
const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// The rows `line`'s targets name, and the text after them.
fn rows_of(line: &Line, scope: &Scope) -> Result<(Vec<TargetRow>, String), Ran> {
    let (specs, text) = line.targets_and_text();
    scope
        .resolve(&specs)
        .map(|r| (r, text))
        .map_err(|e| Ran::said(e, true))
}

impl Executor<'_> {
    /// Output too long for the line: in tmux, a pane of its own; otherwise its
    /// first lines and how many more.
    fn long(&self, mut ran: Ran, what: &str) -> Ran {
        if !self.interactive || ran.output.len() <= LONG {
            return ran;
        }
        let n = ran.output.len();
        if !self.world.fake && self.world.kind == Some(MuxKind::Tmux) {
            match open_output(&ran.output, what) {
                Ok(()) => {
                    return Ran::said(format!("{what}: {n} lines, in a new pane"), ran.problem);
                }
                Err(e) => ran
                    .output
                    .insert(0, format!("no pane for the output: {e:#}")),
            }
        }
        ran.output.truncate(LONG - 1);
        ran.output.push(format!(
            "… {} more lines (a new pane in tmux)",
            n - (LONG - 1)
        ));
        ran
    }

    fn send(&mut self, line: &Line, scope: &Scope) -> Ran {
        let (rows, text) = match rows_of(line, scope) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if text.is_empty() {
            return Ran::said("send: what to send, after the targets", true);
        }
        let w = &mut *self.world;
        let sent = cmdline::send_rows(&rows, &text, w.read.as_ref(), w.mux.as_mut());
        Ran::said(sent.line(), !sent.all_sent())
    }

    fn kill(&mut self, line: &Line, scope: &Scope) -> Ran {
        let (rows, _) = match rows_of(line, scope) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let mut seen = HashSet::new();
        let sessions: Vec<Target> = rows
            .into_iter()
            .filter_map(|r| r.session)
            .filter(|s| seen.insert(s.id.clone()))
            .collect();
        if sessions.is_empty() {
            return Ran::said("kill: no session there", true);
        }
        let mut done = Vec::new();
        let mut failed = Vec::new();
        for s in &sessions {
            match self.world.mux.kill(s) {
                Ok(()) => done.push(s.name.clone()),
                Err(e) => failed.push(format!("{}: {e}", s.name)),
            }
        }
        let mut said = Vec::new();
        if !done.is_empty() {
            said.push(format!("killed {}", done.join(", ")));
        }
        said.extend(failed.iter().map(|f| format!("not killed {f}")));
        Ran::said(said.join(" · "), !failed.is_empty())
    }

    fn rename(&mut self, line: &Line, scope: &Scope) -> Ran {
        let (rows, name) = match rows_of(line, scope) {
            Ok(r) => r,
            Err(e) => return e,
        };
        if name.is_empty() {
            return Ran::said("rename: the new name, after the target", true);
        }
        let Some(s) = rows.into_iter().find_map(|r| r.session) else {
            return Ran::said("rename: no session there", true);
        };
        match self.world.mux.rename(&s, &name) {
            Ok(()) => Ran::said(format!("renamed {} to {name}", s.name), false),
            Err(e) => Ran::said(format!("rename {}: {e}", s.name), true),
        }
    }

    fn switch(&mut self, line: &Line, scope: &Scope) -> Ran {
        let (rows, _) = match rows_of(line, scope) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let t = &rows[0].target;
        match self.world.mux.switch(t) {
            Ok(Switched::Done) => Ran {
                output: vec![format!("switched to {}", t.name)],
                problem: false,
                close: !self.world.fake,
            },
            // No client to move: the line closes and the terminal attaches. Nothing
            // is printed, so a script reads the attach command alone.
            Ok(Switched::Attach(a)) => {
                self.world.attach = Some(a);
                Ran {
                    output: Vec::new(),
                    problem: false,
                    close: true,
                }
            }
            Err(e) => Ran::said(format!("switch {}: {e}", t.name), true),
        }
    }

    fn yank(&self, line: &Line, scope: &Scope) -> Ran {
        let (rows, _) = match rows_of(line, scope) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let paths: Vec<String> = rows.iter().filter_map(|r| r.target.path.clone()).collect();
        if paths.is_empty() {
            return Ran::said("yank: no path there", true);
        }
        if !self.interactive {
            return Ran {
                output: paths,
                ..Ran::default()
            };
        }
        // OSC 52 reaches the local clipboard through ssh and tmux.
        let text = paths.join("\n");
        let mut out = io::stdout().lock();
        let copied = write!(
            out,
            "\x1b]52;c;{}\x07",
            tde_tui::run::base64(text.as_bytes())
        )
        .and_then(|()| out.flush());
        match copied {
            Ok(()) => Ran::said(format!("copied {}", paths.join(", ")), false),
            Err(e) => Ran::said(format!("yank: {e}"), true),
        }
    }

    /// `:mode` and `:lens`: open the portal or the nav on it, and close the line.
    fn open_surface(&self, line: &Line) -> Ran {
        let what = line.verb.name;
        let Some(arg) = line.words.first() else {
            return Ran::said(format!("{what}: which one (tab lists them)"), true);
        };
        if self.world.fake {
            let surface = if what == "mode" { "portal" } else { "nav" };
            return Ran::said(
                format!("would open the {surface} on {what} {arg} (sample data)"),
                false,
            );
        }
        let mut ran = if what == "mode" {
            self.world.tde(&["portal", "--float", "--mode", arg])
        } else {
            self.world.tde(&["nav", "--toggle", "--lens", arg])
        };
        ran.close = !ran.problem;
        ran
    }

    /// `:keys`: the key menu where `prefix a ?` opens it (`tde keys --menu --float`),
    /// and the line closes; the `tde keys` list where no float can open: a line
    /// run from a shell (`tde cmd LINE`), outside a multiplexer, or a float that
    /// did not start (its error first).
    fn keys(&self, line: &Line) -> Ran {
        let mut said = Vec::new();
        if self.interactive && self.world.fake {
            return Ran::said("would open the key menu in a float (sample data)", false);
        }
        if self.interactive && self.world.kind.is_some() {
            match self.world.tde_detached(&["keys", "--menu", "--float"]) {
                Ok(()) => {
                    return Ran {
                        close: true,
                        ..Ran::default()
                    };
                }
                Err(e) => said.push(e),
            }
        }
        let mut args = vec!["keys"];
        args.extend(line.words.iter().map(String::as_str));
        let mut ran = self.world.tde(&args);
        said.append(&mut ran.output);
        ran.output = said;
        self.long(ran, "tde keys")
    }

    fn tmux(&self, line: &Line) -> Ran {
        if line.words.is_empty() {
            return Ran::said("tmux: the command, as tmux takes it", true);
        }
        if self.world.fake {
            return Ran::said(
                format!("would run tmux with argv {:?} (sample data)", line.words),
                false,
            );
        }
        // Outside tmux `tmux` reaches the default server, which is not this
        // line's: another session's, or one the user did not mean.
        if Env::from_process().tmux.is_none() {
            return Ran::said(
                "tmux: not inside tmux ($TMUX is not set), so this would reach the default tmux server",
                true,
            );
        }
        let args: Vec<&str> = line.words.iter().map(String::as_str).collect();
        let ran = match split::Tmux::current().run(&args) {
            Ok(out) => Ran {
                output: out.lines().map(str::to_owned).collect(),
                ..Ran::default()
            },
            Err(e) => Ran::said(format!("{e:#}"), true),
        };
        self.long(ran, "tmux")
    }
}

impl Executor<'_> {
    /// `:run <name> [@target]`: `tde run` on the target, else the pane the line was
    /// opened from ([`crate::run_action::launch`]). The line closes once it opens.
    fn run_action(&mut self, line: &Line, scope: &Scope) -> Ran {
        let Some(name) = line.words.first() else {
            return Ran::said(
                "which action? :run <name> (tde run lists them)".to_owned(),
                true,
            );
        };
        let target = line
            .words
            .get(1)
            .cloned()
            .or_else(|| scope.focused.as_ref().map(|f| f.target.name.clone()))
            .unwrap_or_else(|| "@pane".to_owned());
        match crate::run_action::launch(&self.world.config_path, name, &target, self.world.fake) {
            Ok(said) if self.world.fake => Ran::said(said, false),
            Ok(_) => Ran {
                close: true,
                ..Ran::default()
            },
            Err(e) => Ran::said(e, true),
        }
    }
}

impl Exec for Executor<'_> {
    fn run_line(&mut self, line: &Line, scope: &Scope) -> Ran {
        // A verb that acts on a target, or on what the multiplexer is, waits for the
        // sessions: run now it would act on what is not known yet (`:keys` would
        // list keys here, and open the menu a moment later).
        if line.verb.waits && self.world.loading {
            return Ran::said(tde_core::MuxError::StillLoading.to_string(), true);
        }
        match line.verb.name {
            "q" => Ran {
                close: true,
                ..Ran::default()
            },
            "send" => self.send(line, scope),
            "kill" => self.kill(line, scope),
            "rename" => self.rename(line, scope),
            "switch" => self.switch(line, scope),
            "yank" => self.yank(line, scope),
            "mode" | "lens" => self.open_surface(line),
            "tmux" => self.tmux(line),
            "keys" => self.keys(line),
            "run" => self.run_action(line, scope),
            "new" | "cd" | "link" | "unlink" => {
                let mut args = vec![line.verb.name];
                args.extend(line.words.iter().map(String::as_str));
                if self.world.fake && line.verb.name == "new" {
                    return Ran::said(
                        format!("would run tde {} (sample data)", args.join(" ")),
                        false,
                    );
                }
                let ran = self.world.tde(&args);
                self.long(ran, &format!("tde {}", line.verb.name))
            }
            other => Ran::said(format!(":{other} is not a tde cmd command"), true),
        }
    }

    fn pump(&mut self, cmd: &mut CmdLine) -> bool {
        let Some(r) = self.reads.as_mut() else {
            return false;
        };
        let mut changed = false;
        if r.world.poll() {
            changed = true;
            cmd.loading = None;
            match r.world.load() {
                Load::Ready(read) | Load::Stale(read, _) => {
                    r.warnings.extend(read.warnings.iter().cloned());
                    if let Err(e) = self.world.take(read.clone(), r.pane.as_deref()) {
                        r.warnings.push(format!("{e:#}"));
                        cmd.said = tde_tui::cmdline_view::Said {
                            output: vec![format!("targets not read: {e:#}")],
                            problem: true,
                        };
                    }
                }
                Load::Failed(e) => {
                    self.world.loading = false;
                    self.world.mux = Box::new(NoMux);
                    cmd.said = tde_tui::cmdline_view::Said {
                        output: vec![format!("targets not read: {e}")],
                        problem: true,
                    };
                }
                Load::Loading { .. } => {}
            }
            cmd.ctx.scope = self.world.scope.clone();
        }
        changed
    }
}

/// Open `lines` in a new pane under the command line's, in the pager: output too
/// long to show in the line. The file is in tde's state directory, replaced each
/// time.
fn open_output(lines: &[String], what: &str) -> Result<()> {
    let dir = tde_store::state_dir()?;
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("cmd-output.txt");
    std::fs::write(&file, format!("{what}\n\n{}\n", lines.join("\n")))?;
    let env = Env::from_process();
    let tmux = split::Tmux::current();
    let window = tmux.window(None, env.tmux_pane.as_deref())?;
    let pager = std::env::var("PAGER")
        .ok()
        .filter(|p| !p.is_empty() && !p.contains(char::is_whitespace))
        .unwrap_or_else(|| "less".to_owned());
    let argv = vec![pager, file.display().to_string()];
    let at = split::Split {
        side: Side::Bottom,
        size: 15,
        detached: false,
    };
    tmux.open(&window, at, &argv, OUTPUT_MARK, "1").map(drop)
}

pub fn run(config_path: &Path, args: &CmdArgs) -> Result<ExitCode> {
    if args.verbs {
        crate::emit(&tde_core::cmdline::markdown())?;
        return Ok(ExitCode::SUCCESS);
    }
    let config = Config::load_from(config_path)?;
    if args.open {
        return open(args, config_path);
    }
    if let Some(text) = &args.line {
        let mut world = World::new(&config, config_path, args.fake, args.pane.as_deref())?;
        let scope = world.scope.clone();
        let ran = match cmdline::parse(Surface::Cmd, text) {
            Ok(Some(line)) => Executor {
                world: &mut world,
                interactive: false,
                reads: None,
            }
            .run_line(&line, &scope),
            Ok(None) => Ran::default(),
            Err(e) => Ran::said(e.to_string(), true),
        };
        if let Some(a) = world.attach.take() {
            return crate::attach::finish(Switched::Attach(a));
        }
        return print_ran(&ran);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde cmd: needs a terminal (stdin and stdout must be a tty), or a LINE to run");
        return Ok(ExitCode::FAILURE);
    }
    let look = Look::new(
        crate::terminal_theme(&config, crate::depth::init_quiet(None)),
        crate::terminal_glyphs(&config, crate::depth::init_quiet(None)),
    )
    .with_motion(config.ui.motion);
    // The line takes keys at once: its targets (the panes and agents) are read on a
    // worker and fill in its completion when they arrive.
    let mut world = World::waiting(&config, config_path, args.fake);
    let reader: Box<dyn Fn() -> Result<WorldRead, String> + Send + Sync> = if args.fake {
        let stagger = args.delay.stagger();
        Box::new(move || {
            stagger.wait(0);
            read_sample().map_err(|e| format!("{e:#}"))
        })
    } else {
        let config = config.clone();
        Box::new(move || read_world(&config).map_err(|e| format!("{e:#}")))
    };
    let mut targets = Section::new(
        tde_tui::portal_feed::Source::Sessions.what(),
        reader,
        READ_DEADLINE,
    );
    targets.start();
    let mut ctx = Ctx::new(Surface::Cmd, world.now);
    ctx.lenses = world.lenses.clone();
    ctx.actions = world.actions.clone();
    let history = if args.fake {
        History::in_memory(&[":lens status", ":send @api-refactor \"go on\""])
    } else {
        shared_history(false)
    };
    let mut cmd = CmdLine::new(ctx, history);
    cmd.loading = Some(std::time::Instant::now());
    // The pane `--open` made grows and shrinks with the line (`--sized`, this
    // process's `$TMUX_PANE`); any other terminal is left its own size.
    let own = args.sized.then(|| Env::from_process().tmux_pane).flatten();
    let mut resize = |h: usize| {
        if let Some(p) = &own {
            let rows = h.clamp(1, tde_tui::cmdline_view::MAX_HEIGHT).to_string();
            let _ = split::Tmux::current().run(&["resize-pane", "-t", p, "-y", &rows]);
        }
    };
    let mut exec = Executor {
        world: &mut world,
        interactive: true,
        reads: Some(Reads {
            world: targets,
            pane: args.pane.clone(),
            warnings: Vec::new(),
        }),
    };
    let ran = tde_tui::run_cmd(&mut cmd, &look, &mut exec, &mut resize).context("tde cmd");
    for w in exec.reads.take().map(|r| r.warnings).unwrap_or_default() {
        eprintln!("tde: {w}");
    }
    ran?;
    // The line has given the terminal back: attach it, when a switch had no client.
    match world.attach.take() {
        Some(a) => crate::attach::finish(Switched::Attach(a)),
        None => Ok(ExitCode::SUCCESS),
    }
}

/// `--open`: a one-line pane along the bottom of the user's tmux window, full width,
/// running `tde cmd` with the pane that had focus. One that is open already gets
/// the focus instead of a second.
fn open(args: &CmdArgs, config_path: &Path) -> Result<ExitCode> {
    const WHAT: &str = "tde cmd --open";
    let env = Env::from_process();
    if let Err(code) = split::require_tmux(WHAT, &env) {
        return Ok(code);
    }
    let tmux = split::Tmux::current();
    let window = tmux.window(args.client.as_deref(), env.tmux_pane.as_deref())?;
    if let Some(m) = tmux.marked(&window, MARK, "cmd")?.first() {
        tmux.run(&["select-pane", "-t", &m.id])?;
        return Ok(ExitCode::SUCCESS);
    }
    let focused = tmux
        .run(&["display-message", "-p", "-t", &window, "#{pane_id}"])?
        .trim()
        .to_owned();
    let argv = split::tde_argv(config_path, &["cmd", "--sized", "--pane", &focused])?;
    let at = split::Split {
        side: Side::Bottom,
        size: 1,
        detached: false,
    };
    let id = tmux.open(&window, at, &argv, MARK, "1")?;
    // `Esc` leaves no trace: the pane closes with the line, whatever the user's
    // `remain-on-exit`.
    tmux.run(&["set-option", "-p", "-t", &id, "remain-on-exit", "off"])?;
    Ok(ExitCode::SUCCESS)
}

/// The command line's history: `cmd-history` in tde's state directory, the one file
/// the portal's `:`, the nav's `:` and `tde cmd` all read and add to. With `fake` it
/// is kept in memory and never saved. A state directory that cannot be found is an
/// empty history, never an error that stops the surface.
pub(crate) fn shared_history(fake: bool) -> History {
    if fake {
        return History::in_memory(&[]);
    }
    tde_store::state_dir()
        .map(|d| History::load(&d.join(cmdline::HISTORY_FILE)))
        .unwrap_or_default()
}
