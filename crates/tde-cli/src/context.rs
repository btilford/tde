//! `tde context`: the context sidebar (surface P2, decisions 43, 43a).
//!
//! Follows focus by asking the multiplexer for its focused pane every tick (tmux
//! `list-panes`, Rex `window ls`), through the live bridge; it installs no
//! multiplexer hooks. Work items come from a [`WorkItemSource`]: the fake adapter's
//! with `--fake`, none yet on a real machine (the vault source is its own story).
//! Agent todo lists come from the event log, folded by [`tde_store::Todos`].
//!
//! `--toggle` is what `prefix a c` runs (`tde keys export`): it closes the sidebar
//! in the client's tmux window, or opens one on the right (in a layout's sidebar
//! slot, when a layout with one is applied there), as `tde nav --toggle` does.

use std::collections::HashSet;
use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result};
use clap::Args;
use serde_json::Value;
use tde_adapters::fake::{FAKE_NOW, FAKE_TODO_HOOKS, FAKE_TODO_PANE};
use tde_adapters::mux::{self, Env};
use tde_adapters::tickets::Pin;
use tde_adapters::{Adapter, BoundedRunner, Fake, FakeWork, LocalHost, Runner as _, SystemRunner};
use tde_core::{
    Config, EntityKind, Graph, HostId, ItemId, Locus, MuxKind, NoWork, Profile, ProfileFilter,
    TicketId,
};
use tde_store::{Event, EventLog, Panes, Source, Todos, signal};
use tde_tui::context::PaneKey;
use tde_tui::context_driver::{ContextSnap, ContextSource, TodoLists, Work};
use tde_tui::{ContextDriver, Follow, Look, Showing, Sidebar, Tab};

use crate::split;
use crate::stagger::{FakeDelay, Stagger};
use crate::{ProfileArg, local_with, unix_now};

/// The tmux pane option that marks a pane as running the sidebar, for `--toggle`.
pub(crate) const MARK: &str = tde_core::marks::CONTEXT;

#[derive(Debug, Args)]
pub struct ContextArgs {
    /// Close the sidebar in this tmux window, or open it if there is none. What the
    /// `prefix a c` bind from `tde keys export` runs.
    #[arg(
        long,
        conflicts_with_all = ["fake", "full", "ticket", "branch", "worktree", "tab", "follow"]
    )]
    toggle: bool,
    /// With --toggle: the tmux client that pressed the key (`#{client_name}`).
    #[arg(long, value_name = "NAME", requires = "toggle")]
    client: Option<String>,
    /// The tab to open on: ticket, checks, plan, links or agents. A tab with no
    /// data is not shown, and the first one that has data opens instead.
    #[arg(long, value_parser = parse_tab)]
    tab: Option<Tab>,
    /// `focus` follows the focused pane; anything else names one pane or session
    /// (its item id or its name) to stay on.
    #[arg(long, default_value = "focus", value_name = "focus|TARGET")]
    follow: String,
    /// Show this ticket, whatever has focus. Never stored as a link.
    #[arg(long, value_name = "ID", conflicts_with_all = ["follow", "branch", "worktree", "fake"])]
    ticket: Option<String>,
    /// Show the ticket this branch name points at, whatever has focus.
    #[arg(long, value_name = "NAME", conflicts_with_all = ["follow", "worktree", "fake"])]
    branch: Option<String>,
    /// Show the ticket of this worktree (its link, branch or path), whatever has
    /// focus.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["follow", "fake"])]
    worktree: Option<PathBuf>,
    /// The 50-column layout, for a phone: the Ticket tab lists the acceptance
    /// criteria, links and agents instead of counting them.
    #[arg(long)]
    full: bool,
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    #[command(flatten)]
    delay: FakeDelay,
    /// How many colors the terminal draws: 256 (the minimum) or truecolor. At 256 a
    /// `#rrggbb` theme color is sent as the nearest palette slot; at truecolor as it
    /// is. Default: asked of tmux inside tmux, else guessed from COLORTERM.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
}

fn parse_tab(s: &str) -> Result<Tab, String> {
    Tab::parse(s)
        .ok_or_else(|| format!("unknown tab `{s}`: one of ticket, checks, plan, links, agents"))
}

/// The fake agent's hook payloads, recorded as the hook would: in the Rex block
/// of the mockup's `api-refactor` pane, a minute apart, up to a minute ago.
pub fn fake_todo_events() -> Vec<Event> {
    let lines: Vec<&str> = FAKE_TODO_HOOKS
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let n = i64::try_from(lines.len()).unwrap_or(0);
    lines
        .iter()
        .zip(0..)
        .filter_map(|(l, i)| {
            let v: Value = serde_json::from_str(l).ok()?;
            let name = v.get("hook_event_name")?.as_str()?.to_owned();
            let h = signal::from_hook("claude", &name, &v)?;
            Some(Event {
                at: FAKE_NOW - (n - i) * 60,
                agent: "claude".into(),
                event: name,
                session: h.session,
                pane: Panes {
                    rex: Some(FAKE_TODO_PANE.to_owned()),
                    ..Panes::default()
                },
                cwd: h.cwd,
                signal: h.signal,
                source: Source::Hook,
            })
        })
        .collect()
}

/// The mockup's focused pane: the agent in `api-refactor`, as on SurfWorkspace.
pub(crate) fn fake_focus() -> ItemId {
    ItemId::on_host(EntityKind::Pane, &HostId::new("host-b"), FAKE_TODO_PANE)
}

/// The todo lists of the event log folded in `todos`, for panes of `host`: the
/// event log is this machine's, so another host's pane has none here.
fn todo_lists(todos: Todos, host: Option<HostId>) -> TodoLists {
    Arc::new(move |key: &PaneKey| {
        if host.as_ref() == Some(&key.host) {
            todos.get(&key.key)
        } else {
            Vec::new()
        }
    })
}

/// This machine, read on the sidebar's workers.
struct LiveContext {
    config: Config,
    filter: ProfileFilter,
    env: Env,
    /// This host and its multiplexer, read once, by the first worker that needs
    /// them ([`LiveContext::here`]): nothing is read before the first frame.
    here: OnceLock<Here>,
    /// What `--ticket`, `--branch` or `--worktree` pinned.
    pin: Option<Pin>,
    /// The config file, to read the ticket links again after `:link`.
    config_path: PathBuf,
}

/// This host and the multiplexer the sidebar runs in.
#[derive(Debug)]
struct Here {
    /// This machine, whose event log the todo lists come from, or why its name
    /// could not be read.
    host: Result<HostId, String>,
    /// The multiplexer ([`mux::detect`]), `None` outside every one.
    kind: Option<MuxKind>,
}

/// How long one focus read may take: what the multiplexer is asked twice a second.
/// A wedged one then fails the read, which the next one tries again, instead of
/// holding the focus worker for good.
const FOCUS_BUDGET: Duration = Duration::from_secs(2);

/// How long finding this host and its multiplexer may take, once.
const HERE_BUDGET: Duration = Duration::from_secs(2);

impl LiveContext {
    /// Whether the work item comes from the ticket sources by the pane's checkout
    /// (not pinned, sources configured): only then does a link change what shows.
    fn by_checkout(&self) -> bool {
        self.pin.is_none() && !self.config.tickets.sources.is_empty()
    }

    /// This host and its multiplexer: read by the first worker to ask, within
    /// [`HERE_BUDGET`]; the others wait for it.
    fn here(&self) -> &Here {
        self.here.get_or_init(|| {
            let read = BoundedRunner::within(HERE_BUDGET);
            Here {
                host: LocalHost::new(read.clone(), Profile::Personal)
                    .host_id()
                    .map_err(|e| format!("this host's name: {e:#}")),
                kind: mux::detect(&self.env, self.config.default_mux.kind(), &read),
            }
        })
    }

    /// This host, if its name was read.
    fn host(&self) -> Option<&HostId> {
        self.here().host.as_ref().ok()
    }

    /// The multiplexer, for one read on its own time budget: `None` outside every
    /// one, or with no host name to build its ids.
    fn mux(&self, runner: BoundedRunner) -> Option<Box<dyn mux::Mux>> {
        let here = self.here();
        let (kind, host) = (here.kind?, here.host.as_ref().ok()?);
        Some(mux::local(
            kind,
            runner,
            host.clone(),
            Profile::Personal,
            self.env.clone(),
        ))
    }

    /// Whether the sidebar runs in tmux, as far as is known: once found, what was
    /// found; before, whether `$TMUX` is set.
    fn in_tmux(&self) -> bool {
        self.here
            .get()
            .map_or(self.env.tmux.is_some(), |h| h.kind == Some(MuxKind::Tmux))
    }
}

impl ContextSource for LiveContext {
    fn snapshot(&self) -> Result<ContextSnap, String> {
        let mut problems = Vec::new();
        if let Err(e) = &self.here().host {
            problems.push(e.clone());
        }
        let mut found =
            local_with(&self.config, &mut |w| problems.push(w)).map_err(|e| format!("{e:#}"))?;
        // The agents in the panes from the status log, so a silent one shows here
        // as it does in the nav and the portal.
        if let Some(host) = self.host() {
            match crate::nav::statuses() {
                Ok(s) => {
                    let s = crate::nav::resumed(&found.items, host, &s);
                    crate::nav::add_agents(
                        &mut found.items,
                        host,
                        &s,
                        unix_now(),
                        crate::nav::timeouts(&self.config),
                    );
                    let names = crate::conversation::SessionNames::shared();
                    crate::nav::name_agents(&mut found.items, host, &s, &|p, id| names.get(p, id));
                }
                Err(e) => problems.push(format!("{e:#}")),
            }
        }
        let graph = Graph::build(found.items).map_err(|e| e.to_string())?;
        Ok(ContextSnap {
            graph: graph.view(self.filter),
            problem: problems.into_iter().next(),
        })
    }

    /// Asked of the multiplexer within [`FOCUS_BUDGET`].
    fn focus(&self) -> Result<Option<ItemId>, String> {
        let Some(m) = self.mux(BoundedRunner::within(FOCUS_BUDGET)) else {
            return Ok(None);
        };
        let own = m.own_pane();
        let focused = crate::panes::focused(m.kind(), &self.env, own.clone(), || m.focused())
            .map_err(|e| format!("{}: {e}", m.kind()))?;
        // On the sidebar itself: keep showing the pane the user came from.
        Ok(focused.filter(|f| Some(f) != own.as_ref()))
    }

    /// From the environment: never blocks. Asked once a focus read answered, so
    /// the multiplexer is known by then.
    fn own_pane(&self) -> Option<ItemId> {
        let here = self.here.get()?;
        let (kind, host) = (here.kind?, here.host.as_ref().ok()?);
        mux::local(
            kind,
            SystemRunner,
            host.clone(),
            Profile::Personal,
            self.env.clone(),
        )
        .own_pane()
    }

    fn work(&self) -> Result<Work, String> {
        if self.pin.is_some() || !self.config.tickets.sources.is_empty() {
            let setup = crate::ticket::setup(&self.config, &self.config_path, None);
            Ok(Box::new(
                crate::ticket::work(setup).pinned(self.pin.clone()),
            ))
        } else {
            Ok(Box::new(NoWork))
        }
    }

    fn todos(&self) -> Result<TodoLists, String> {
        // Today's file and yesterday's: a todo list older than that is stale.
        let dir = tde_store::state_dir().map_err(|e| format!("{e:#}"))?;
        let events = EventLog::new(&dir)
            .read_recent(2)
            .map_err(|e| format!("reading the event log: {e:#}"))?;
        Ok(todo_lists(Todos::fold(&events), self.host().cloned()))
    }

    fn branch(&self, at: &Locus) -> Vec<tde_core::Reference> {
        at.worktree
            .as_deref()
            .map(|dir| branch_links(&crate::status::branch_info(dir)))
            .unwrap_or_default()
    }

    fn now(&self) -> i64 {
        unix_now()
    }

    /// `:link [<id>]` and `:unlink` for the checkout at `at`; `:run <name>` on the
    /// pane shown ([`crate::run_action::launch`]).
    fn command(&self, line: &tde_tui::cmdline::Line, at: &Locus) -> Result<String, String> {
        if line.verb.name == "run" {
            return run_line(line, |name, target| {
                crate::run_action::launch(&self.config_path, name, target, false)
            });
        }
        if !matches!(line.verb.name, "link" | "unlink") {
            return Err(format!(":{} is not a context command", line.verb.name));
        }
        let Some(dir) = at.worktree.as_deref() else {
            return Err("this pane has no directory: nothing to link".to_owned());
        };
        let said = match (line.verb.name, line.words.first()) {
            ("link", Some(id)) => crate::link::set(dir, id),
            ("link", None) => crate::link::show(dir),
            _ => crate::link::remove(dir),
        }
        .map_err(|e| format!("{e:#}"))?;
        if line.verb.name == "link" && line.words.is_empty() || self.by_checkout() {
            return Ok(said);
        }
        Ok(format!(
            "{said} · no ticket sources in the config, so nothing shows"
        ))
    }
}

/// The built-in sample, its parts arriving as `--fake-delay` says.
struct FakeContext {
    filter: ProfileFilter,
    stagger: Stagger,
}

impl FakeContext {
    fn graph(&self) -> Result<Graph, String> {
        let items = Fake::sample().snapshot().map_err(|e| e.to_string())?;
        Ok(Graph::build(items)
            .map_err(|e| e.to_string())?
            .view(self.filter))
    }
}

impl ContextSource for FakeContext {
    fn snapshot(&self) -> Result<ContextSnap, String> {
        self.stagger.wait(0);
        Ok(ContextSnap {
            graph: self.graph()?,
            problem: None,
        })
    }

    /// The mockup's focused pane, always.
    fn focus(&self) -> Result<Option<ItemId>, String> {
        Ok(Some(fake_focus()))
    }

    fn work(&self) -> Result<Work, String> {
        self.stagger.wait(1);
        Ok(Box::new(FakeWork::new(&self.graph()?)))
    }

    fn todos(&self) -> Result<TodoLists, String> {
        self.stagger.wait(2);
        Ok(todo_lists(
            Todos::fold(&fake_todo_events()),
            Some(HostId::new("host-b")),
        ))
    }

    /// The sample's checkouts are invented: no git, no forge.
    fn branch(&self, _: &Locus) -> Vec<tde_core::Reference> {
        Vec::new()
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }

    fn command(&self, line: &tde_tui::cmdline::Line, at: &Locus) -> Result<String, String> {
        if line.verb.name == "run" {
            return run_line(line, |name, target| {
                Ok(format!(
                    "would run tde run {name} --target {target} (sample data)"
                ))
            });
        }
        if !matches!(line.verb.name, "link" | "unlink") {
            return Err(format!(":{} is not a context command", line.verb.name));
        }
        if at.worktree.is_none() {
            return Err("this pane has no directory: nothing to link".to_owned());
        }
        let what = format!("{} {}", line.verb.name, line.rest);
        Ok(format!(
            "would {} (sample data: nothing stored)",
            what.trim_end()
        ))
    }
}

/// `:run <name> <target>` as the driver passes it: the target is what the sidebar
/// shows.
fn run_line(
    line: &tde_tui::cmdline::Line,
    launch: impl Fn(&str, &str) -> Result<String, String>,
) -> Result<String, String> {
    match line.words.as_slice() {
        [] => Err("which action? :run <name> (tde run lists them)".to_owned()),
        [name] => Err(format!(":run {name}: the sidebar shows no pane yet")),
        [name, target, ..] => launch(name, target),
    }
}

/// The Links rows of a branch ([`crate::status::BranchInfo`]): its MR or PR with
/// its state when not open (`MR !36 draft`) and its pipeline on the right (`✓
/// pipeline`, `✗ pipeline`, `pipeline running`), then its place in a stack.
fn branch_links(info: &crate::status::BranchInfo) -> Vec<tde_core::Reference> {
    use tde_adapters::forge::{ChangeState, Pipeline};
    use tde_core::{RefGroup, Reference};
    let mut out = Vec::new();
    if let Some(id) = &info.change {
        let kind = if id.starts_with('!') { "MR" } else { "PR" };
        let state = match info.status.as_ref().map(|s| s.state) {
            Some(ChangeState::Draft) => " draft",
            Some(ChangeState::Merged) => " merged",
            Some(ChangeState::Closed) => " closed",
            Some(ChangeState::Open) | None => "",
        };
        let row = Reference::new(RefGroup::Code, format!("{kind} {id}{state}"));
        out.push(match info.status.as_ref().and_then(|s| s.pipeline) {
            Some(Pipeline::Passed) => row.ok(true).detail("pipeline"),
            Some(Pipeline::Failed) => row.ok(false).detail("pipeline"),
            Some(Pipeline::Running) => row.detail("pipeline running"),
            None => row,
        });
    }
    if let Some((at, of)) = info.stack {
        out.push(Reference::new(RefGroup::Code, format!("stack {at}/{of}")));
    }
    out
}

pub fn run(config_path: &Path, args: &ContextArgs) -> Result<ExitCode> {
    if args.toggle {
        let config = Config::load_from(config_path)?;
        return toggle(args, &config, config_path);
    }
    // A bad id or branch is an error before anything else, terminal or not.
    let pin = pin(args)?;
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde context: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let config = Config::load_from(config_path)?;
    let action_names =
        crate::run_action::names(&config, tde_core::custom_actions::binds::Surface::Context);
    let unbound = tde_core::custom_actions::binds::defaults::context_unbound(&config.keys);
    let action_keys = crate::run_action::keys_in(
        config_path,
        &config,
        tde_core::custom_actions::binds::Scope::Context,
    )?;
    let env = Env::from_process();
    // A sidebar is read while focus is elsewhere: keep it out of a dim inactive
    // `window-style`, whoever opened its pane.
    let _undimmed = crate::split::undim_own_pane(config.ui.undim_sidebars)
        .inspect_err(|e| eprintln!("tde context: could not keep this pane undimmed: {e:#}"))
        .ok()
        .flatten();
    let depth = crate::depth::init(args.colors);
    let look = Look::new(
        crate::terminal_theme(&config, depth),
        crate::terminal_glyphs(&config, depth),
    )
    .with_logos_later(crate::logos::plan_later(&config, config_path, args.fake))
    .with_motion(config.ui.motion);
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let follow = Follow::parse(&args.follow);
    let showing = match (&pin, follow) {
        (Some(_), _) => Showing::Pinned,
        (None, Follow::Target(t)) => Showing::Target(t),
        (None, Follow::Focus) => Showing::Focus,
    };
    let target = match (&pin, &showing) {
        (Some((_, label)), _) => Some(label.clone()),
        (None, Showing::Target(t)) => Some(t.clone()),
        (None, _) => None,
    };
    // Nothing is read here, not even the hostname or which multiplexer this is:
    // the sidebar draws at once, and its workers read the panes, the ticket, the
    // todo lists and the branch.
    let mut live = None;
    let source: Arc<dyn ContextSource> = if args.fake {
        Arc::new(FakeContext {
            filter,
            stagger: args.delay.stagger(),
        })
    } else {
        let l = Arc::new(LiveContext {
            config,
            filter,
            env: env.clone(),
            here: OnceLock::new(),
            pin: pin.map(|(p, _)| p),
            config_path: config_path.to_owned(),
        });
        live = Some(Arc::clone(&l));
        l
    };
    let now = source.now();
    let mut sidebar = Sidebar::new(Graph::default(), now)
        .with_cmd_history(crate::cmd::shared_history(args.fake))
        .with_actions(action_names)
        .with_action_keys(action_keys)
        .with_unbound_keys(unbound)
        .with_full(args.full)
        .following(target);
    if let Some(t) = args.tab.clone() {
        sidebar = sidebar.with_tab(t);
    }
    if !args.fake {
        // Wake on the daemon's `changed` lines, instead of the timer alone.
        crate::feed::start(config_path);
    }
    let driver = ContextDriver::new(sidebar, source, showing);
    let ran = tde_tui::run_context(driver, &look).context("context");
    // `--toggle` marks the pane it opens; on the way out the mark goes with the
    // sidebar, so the pane, if it outlives it, is never taken for one.
    if let Some(pane) = live.filter(|l| l.in_tmux()).and(env.tmux_pane.as_deref()) {
        let _ = SystemRunner.stdout("tmux", &["set-option", "-p", "-u", "-t", pane, MARK]);
    }
    ran?;
    Ok(ExitCode::SUCCESS)
}

/// `--toggle`: close the sidebar in the user's tmux window, or open one. The window
/// is the one of `--client` (a key bind's), else of the pane this runs in
/// (`$TMUX_PANE`), else tmux's current one.
///
/// A sidebar pane is one this command opened (marked with `@tde-context`), or a
/// layout's (`@tde-layout` = `<layout>/context`), that still runs tde: a pane where
/// `tde context` once ran by hand, or that now runs something else, is never closed.
///
/// With no sidebar open, a layout applied in the window that has one opens it in
/// its own slot, as `tde layout apply` would, unless the window is now too small for
/// that layout. Otherwise the sidebar opens as a full-height pane on the right, 42
/// columns wide, focus left where it was, and the layouts there get their panes'
/// sizes back after the split.
/// tmux and Rex, like `tde nav --toggle`.
fn toggle(args: &ContextArgs, config: &Config, config_path: &Path) -> Result<ExitCode> {
    use crate::split::Panes as _;
    const WHAT: &str = "tde context --toggle";
    let env = Env::from_process();
    let (tmux, window) = match split::here(WHAT, &env, args.client.as_deref())? {
        Ok(h) => h,
        Err(code) => return Ok(code),
    };
    // A layout's sidebar is the sidebar too: toggling closes it rather than opening
    // a second.
    let mut open = tmux.marked(&window, MARK, "context")?;
    open.extend(
        tmux.marked(&window, crate::layout::MARK, "context")?
            .into_iter()
            .filter(|m| m.value.ends_with("/context")),
    );
    let mut seen = HashSet::new();
    open.retain(|m| seen.insert(m.id.clone()));
    if !open.is_empty() {
        // Rex: note what every pane has before the close, so the rest keep it.
        if matches!(tmux, split::Here::Rex(_)) {
            tmux.window_size(&window)?;
        }
        for m in open {
            tmux.kill(&m.id)?;
        }
        // Rex: what is left grew into the closed share; set it back.
        let here = crate::layout::layouts_here(&tmux, &window)?;
        for w in crate::layout::rex_settle_sizes(&tmux, &window, &here, &config.layouts)? {
            eprintln!("{WHAT}: {w}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let here = crate::layout::layouts_here(&tmux, &window)?;
    if let Some((name, layout)) =
        crate::layout::with_surface(&here, &config.layouts, tde_core::layout::Surface::Context)
        && crate::layout::try_apply(
            WHAT,
            &tmux,
            &window,
            &name,
            &layout,
            config_path,
            config.ui.undim_sidebars,
        )?
        .is_ok()
    {
        for w in crate::layout::rex_settle_sizes(&tmux, &window, &[name], &config.layouts)? {
            eprintln!("{WHAT}: {w}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut argv = split::tde_argv(config_path, &["context"])?;
    if let Some(p) = args.profile {
        argv.extend(["--profile".to_owned(), p.name().to_owned()]);
    }
    let at = split::Split {
        side: tde_core::layout::Side::Right,
        size: tde_core::layout::Surface::Context.default_size(),
        // The sidebar follows focus: it opens beside the pane you are in and
        // leaves focus there, as a layout opens it.
        detached: true,
    };
    // Marked undimmed only when this keeps it so; else the sidebar undims itself.
    let id = if config.ui.undim_sidebars {
        tmux.open_undimmed(&window, at, &argv, MARK, "1")?
    } else {
        tmux.open(&window, at, &argv, MARK, "1")?
    };
    if config.ui.undim_sidebars
        && let Err(e) = tmux.undim(&id)
    {
        eprintln!("{WHAT}: could not keep the sidebar ({id}) undimmed: {e:#}");
    }
    for w in crate::layout::restore_sizes(&tmux, &window, &here, &config.layouts)? {
        eprintln!("{WHAT}: {w}");
    }
    // Rex keeps ratios: the panes beside this one gave up their share to it.
    for w in crate::layout::rex_settle_sizes(&tmux, &window, &here, &config.layouts)? {
        eprintln!("{WHAT}: {w}");
    }
    Ok(ExitCode::SUCCESS)
}

/// What `--ticket`, `--branch` or `--worktree` pin the sidebar to, and the header's
/// name for it. A ticket id is checked as a [`TicketId`] and a branch with
/// [`tde_core::branch_name`]: both are refused when invalid, never rewritten.
fn pin(args: &ContextArgs) -> Result<Option<(Pin, String)>> {
    if let Some(t) = &args.ticket {
        let id = TicketId::new(t).context("--ticket")?;
        let label = format!("ticket {id}");
        return Ok(Some((Pin::Ticket(id), label)));
    }
    if let Some(b) = &args.branch {
        let b = crate::ticket::checked_branch(b)?;
        let label = format!("branch {b}");
        let at = Locus {
            worktree: None,
            branch: Some(b),
        };
        return Ok(Some((Pin::At(at), label)));
    }
    if let Some(w) = &args.worktree {
        let at = crate::ticket::locus_of(&crate::ticket::absolute(w));
        let label = format!("worktree {}", w.display());
        return Ok(Some((Pin::At(at), label)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    /// The branch's rows: its change with its state when not open and its pipeline
    /// on the right, then its stack; nothing it does not know.
    #[test]
    fn branch_links_name_the_change_its_state_pipeline_and_stack() {
        use crate::status::BranchInfo;
        use tde_adapters::forge::{ChangeState, ChangeStatus, Pipeline};
        let row = |l: &tde_core::Reference| (l.label.clone(), l.ok, l.detail.clone());
        let info = |state, pipeline| BranchInfo {
            stack: Some((2, 3)),
            change: Some("!36".to_owned()),
            status: Some(ChangeStatus {
                state,
                pipeline,
                url: None,
            }),
        };
        let got: Vec<_> = super::branch_links(&info(ChangeState::Open, Some(Pipeline::Passed)))
            .iter()
            .map(row)
            .collect();
        assert_eq!(
            got,
            [
                ("MR !36".to_owned(), Some(true), Some("pipeline".to_owned())),
                ("stack 2/3".to_owned(), None, None),
            ]
        );
        let first = |i| row(&super::branch_links(&i)[0]);
        assert_eq!(
            first(info(ChangeState::Draft, Some(Pipeline::Failed))),
            (
                "MR !36 draft".to_owned(),
                Some(false),
                Some("pipeline".to_owned())
            )
        );
        assert_eq!(
            first(info(ChangeState::Merged, Some(Pipeline::Running))),
            (
                "MR !36 merged".to_owned(),
                None,
                Some("pipeline running".to_owned())
            )
        );
        // A PR the forge could not answer for: its id alone.
        let pr = BranchInfo {
            stack: None,
            change: Some("#12".to_owned()),
            status: None,
        };
        assert_eq!(first(pr), ("PR #12".to_owned(), None, None));
        assert!(super::branch_links(&BranchInfo::default()).is_empty());
    }

    use super::*;

    #[test]
    fn fake_todo_events_fold_into_the_refactor_panes_list() {
        let t = Todos::fold(&fake_todo_events());
        let got = t.get(&format!("rex:{FAKE_TODO_PANE}"));
        let texts: Vec<_> = got.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            ["tests moved, 14 pass", "rerun bundle after cleanup"]
        );
        assert!(got[0].ticked.is_some());
    }

    #[test]
    fn todo_lists_belong_to_the_host_whose_log_was_read() {
        let lists = todo_lists(
            Todos::fold(&fake_todo_events()),
            Some(HostId::new("host-b")),
        );
        let key = |host: &str| PaneKey {
            host: HostId::new(host),
            key: format!("rex:{FAKE_TODO_PANE}"),
        };
        assert_eq!(lists(&key("host-b")).len(), 2);
        assert!(lists(&key("host-c")).is_empty(), "same pane id, other host");
    }

    #[test]
    fn the_sample_says_what_a_link_would_do_and_stores_nothing() {
        let f = FakeContext {
            filter: ProfileFilter::ALL,
            stagger: Stagger::new(None),
        };
        let line = tde_tui::cmdline::parse(tde_tui::cmdline::Surface::Context, "link API-150")
            .expect("parse")
            .expect("a line");
        let here = Locus {
            worktree: Some(PathBuf::from("/path/to/api")),
            branch: None,
        };
        assert_eq!(
            f.command(&line, &here).as_deref(),
            Ok("would link API-150 (sample data: nothing stored)")
        );
        assert!(f.command(&line, &Locus::default()).is_err());
        assert_eq!(f.focus(), Ok(Some(fake_focus())));
    }

    #[test]
    fn tab_names_parse_in_any_case() {
        assert_eq!(parse_tab("Checks"), Ok(Tab::Checks));
        assert!(parse_tab("nope").is_err());
    }
}
