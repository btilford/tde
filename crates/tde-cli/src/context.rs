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

use anyhow::{Context as _, Result};
use clap::Args;
use serde_json::Value;
use tde_adapters::fake::{FAKE_NOW, FAKE_TODO_HOOKS, FAKE_TODO_PANE};
use tde_adapters::mux::{self, Env, MuxBridge};
use tde_adapters::tickets::Pin;
use tde_adapters::{Adapter, Fake, FakeWork, LocalHost, Runner as _, SystemRunner};
use tde_core::{
    Check, Config, EntityKind, Graph, HostId, ItemId, Locus, MuxKind, NoWork, Profile,
    ProfileFilter, TicketId, WorkItemSource,
};
use tde_store::{Event, EventLog, Panes, Source, Todos, signal};
use tde_tui::context::{PaneKey, resolve_target};
use tde_tui::{Feed, Follow, Look, Sidebar, Tab};

use crate::split;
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
    /// How many colors the terminal draws: 16, 256 or truecolor. Default: guessed
    /// from COLORTERM and TERM.
    #[arg(long, value_enum, value_name = "DEPTH")]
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

/// What the loop reads: the bridge for focus, the source, the todo lists.
struct CliFeed {
    bridge: Option<MuxBridge>,
    source: Box<dyn WorkItemSource>,
    todos: Todos,
    /// The host whose event log `todos` folds: this machine (host-b for --fake).
    host: Option<HostId>,
    config: Option<Config>,
    filter: ProfileFilter,
    fake: bool,
    /// What the last snapshot could not read, for the status line.
    snapshot_problem: Option<String>,
    /// Why the last focus read failed, for the status line.
    focus_problem: Option<String>,
    /// The config file, to read the ticket links again after `:link`.
    config_path: PathBuf,
    /// Whether the work item comes from the ticket sources by the pane's checkout
    /// (not pinned, sources configured): only then does a link change what shows.
    by_checkout: bool,
}

impl CliFeed {
    /// `:link [<id>]` and `:unlink` for the checkout at `at`.
    fn link(&mut self, line: &tde_tui::cmdline::Line, at: &Locus) -> Result<String, String> {
        let Some(dir) = at.worktree.as_deref() else {
            return Err("this pane has no directory: nothing to link".to_owned());
        };
        if self.fake {
            let what = format!("{} {}", line.verb.name, line.rest);
            return Ok(format!(
                "would {} (sample data: nothing stored)",
                what.trim_end()
            ));
        }
        let said = match (line.verb.name, line.words.first()) {
            ("link", Some(id)) => crate::link::set(dir, id),
            ("link", None) => crate::link::show(dir),
            _ => crate::link::remove(dir),
        }
        .map_err(|e| format!("{e:#}"))?;
        if line.verb.name == "link" && line.words.is_empty() {
            return Ok(said);
        }
        match &self.config {
            Some(config) if self.by_checkout => {
                let setup = crate::ticket::setup(config, &self.config_path, None);
                self.source = Box::new(crate::ticket::work(setup));
                Ok(said)
            }
            _ if self.by_checkout => Ok(said),
            _ => Ok(format!(
                "{said} · no ticket sources in the config, so nothing shows"
            )),
        }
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

impl Feed for CliFeed {
    fn branch(&self, at: &Locus) -> Vec<tde_core::Reference> {
        // The sample's checkouts are invented: no git, no forge.
        if self.fake {
            return Vec::new();
        }
        at.worktree
            .as_deref()
            .map(|dir| branch_links(&crate::status::branch_info(dir)))
            .unwrap_or_default()
    }

    fn command(&mut self, line: &tde_tui::cmdline::Line, at: &Locus) -> Result<String, String> {
        match line.verb.name {
            "link" | "unlink" => self.link(line, at),
            other => Err(format!(":{other} is not a context command")),
        }
    }

    fn focus(&mut self) -> Option<ItemId> {
        let bridge = self.bridge.as_ref()?;
        let focused = match crate::panes::focused(
            bridge.kind(),
            &tde_adapters::mux::Env::from_process(),
            bridge.own_pane(),
            || bridge.focused(),
        ) {
            Ok(f) => {
                self.focus_problem = None;
                f?
            }
            Err(e) => {
                self.focus_problem = Some(format!("{}: {e}", bridge.kind()));
                return None;
            }
        };
        // On the sidebar itself: keep showing the pane the user came from.
        (Some(&focused) != bridge.own_pane().as_ref()).then_some(focused)
    }

    fn snapshot(&mut self) -> Option<Graph> {
        let mut problems = Vec::new();
        let config = self.config.as_ref()?;
        let found = local_with(config, &mut |w| problems.push(w));
        // The agents in the panes from the status log, so a stalled one shows here
        // as it does in the nav and the portal.
        let found = found.map(|mut l| {
            if let Some(host) = &self.host {
                match crate::nav::statuses() {
                    Ok(s) => crate::nav::add_agents(
                        &mut l.items,
                        host,
                        &s,
                        unix_now(),
                        crate::nav::timeouts(config),
                    ),
                    Err(e) => problems.push(format!("{e:#}")),
                }
            }
            l
        });
        let graph = found
            .map_err(|e| format!("{e:#}"))
            .and_then(|l| Graph::build(l.items).map_err(|e| e.to_string()));
        match graph {
            Ok(g) => {
                self.snapshot_problem = problems.into_iter().next();
                Some(g.view(self.filter))
            }
            Err(e) => {
                self.snapshot_problem = Some(e);
                None
            }
        }
    }

    fn reload(&mut self) {
        if self.fake {
            return;
        }
        // Today's file and yesterday's: a todo list older than that is stale.
        if let Ok(dir) = tde_store::state_dir()
            && let Ok(events) = EventLog::new(&dir).read_recent(2)
        {
            self.todos = Todos::fold(&events);
        }
    }

    fn source(&self) -> &dyn WorkItemSource {
        self.source.as_ref()
    }

    fn todos(&self, key: &PaneKey) -> Vec<Check> {
        // The event log is this machine's: another host's pane has none here.
        if self.host.as_ref() == Some(&key.host) {
            self.todos.get(&key.key)
        } else {
            Vec::new()
        }
    }

    fn status(&self) -> Option<String> {
        self.focus_problem
            .clone()
            .or_else(|| self.snapshot_problem.clone())
    }

    fn now(&self) -> i64 {
        if self.fake { FAKE_NOW } else { unix_now() }
    }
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
    // `--toggle` marks the pane it opens; on the way out the mark goes with the
    // sidebar, so the pane, if it outlives it, is never taken for one.
    let env = Env::from_process();
    let own_tmux_pane = (mux::detect(&env, config.default_mux.kind(), &SystemRunner)
        == Some(MuxKind::Tmux))
    .then_some(env.tmux_pane)
    .flatten();
    let look = Look::new(
        crate::terminal_theme(&config, args.colors),
        crate::terminal_glyphs(&config, args.colors),
    )
    .with_logos(crate::logos::plan(&config, config_path, args.fake));
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let follow = Follow::parse(&args.follow);
    let (graph, mut feed) = if args.fake {
        let graph = Graph::build(Fake::sample().snapshot()?)?.view(filter);
        let source = Box::new(FakeWork::new(&graph));
        (
            graph,
            CliFeed {
                bridge: None,
                source,
                todos: Todos::fold(&fake_todo_events()),
                host: Some(HostId::new("host-b")),
                config: None,
                filter,
                fake: true,
                snapshot_problem: None,
                focus_problem: None,
                config_path: config_path.to_owned(),
                by_checkout: false,
            },
        )
    } else {
        // Problems found now go to the status line too, not over the screen.
        let mut problems = Vec::new();
        let found = local_with(&config, &mut |w| problems.push(w))?;
        let host = LocalHost::new(SystemRunner, Profile::Personal)
            .host_id()
            .ok();
        let cwd =
            std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
        let bridge = found
            .mux
            .map(|m| MuxBridge::new(m, &found.items, cwd).on_spawn(crate::lineage::record));
        let graph = Graph::build(found.items)?.view(filter);
        let by_checkout = pin.is_none() && !config.tickets.sources.is_empty();
        let source: Box<dyn WorkItemSource> = if pin.is_some() || !config.tickets.sources.is_empty()
        {
            let setup = crate::ticket::setup(&config, config_path, None);
            Box::new(crate::ticket::work(setup).pinned(pin.as_ref().map(|(p, _)| p.clone())))
        } else {
            Box::new(NoWork)
        };
        (
            graph,
            CliFeed {
                bridge,
                source,
                todos: Todos::default(),
                host,
                config: Some(config),
                filter,
                fake: false,
                snapshot_problem: problems.into_iter().next(),
                focus_problem: None,
                config_path: config_path.to_owned(),
                by_checkout,
            },
        )
    };
    let first = match &follow {
        _ if pin.is_some() => None,
        Follow::Target(t) => Some(
            resolve_target(&graph, t)
                .with_context(|| format!("--follow: no pane or session named `{t}`"))?,
        ),
        Follow::Focus if args.fake => Some(fake_focus()),
        Follow::Focus => feed.focus().or_else(|| own_pane(&feed)),
    };
    let target = match (&pin, &follow) {
        (Some((_, label)), _) => Some(label.clone()),
        (None, Follow::Target(t)) => Some(t.clone()),
        (None, Follow::Focus) => None,
    };
    let mut sidebar = Sidebar::new(graph, feed.now())
        .with_cmd_history(crate::cmd::shared_history(args.fake))
        .with_full(args.full)
        .following(target);
    if let Some(t) = args.tab.clone() {
        sidebar = sidebar.with_tab(t);
    }
    if !args.fake {
        // Wake on the daemon's `changed` lines, instead of the timer alone.
        crate::feed::start();
    }
    let live = matches!(follow, Follow::Focus) && !args.fake && pin.is_none();
    let ran = tde_tui::run_context(sidebar, &look, &mut feed, first, live).context("context");
    if let Some(pane) = own_tmux_pane {
        let _ = SystemRunner.stdout("tmux", &["set-option", "-p", "-u", "-t", &pane, MARK]);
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
        && crate::layout::try_apply(WHAT, &tmux, &window, &name, &layout, config_path)?.is_ok()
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
    tmux.open(&window, at, &argv, MARK, "1")?;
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

/// With focus on the sidebar at start, the sidebar's own pane, so it shows where
/// it runs until focus moves.
fn own_pane(feed: &CliFeed) -> Option<ItemId> {
    feed.bridge.as_ref()?.own_pane()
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

    fn feed() -> CliFeed {
        CliFeed {
            bridge: None,
            source: Box::new(NoWork),
            todos: Todos::fold(&fake_todo_events()),
            host: Some(HostId::new("host-b")),
            config: None,
            filter: ProfileFilter::ALL,
            fake: true,
            snapshot_problem: None,
            focus_problem: None,
            config_path: PathBuf::from("/path/to/config.yaml"),
            by_checkout: false,
        }
    }

    #[test]
    fn todo_lists_belong_to_the_host_whose_log_was_read() {
        let f = feed();
        let key = |host: &str| PaneKey {
            host: HostId::new(host),
            key: format!("rex:{FAKE_TODO_PANE}"),
        };
        assert_eq!(f.todos(&key("host-b")).len(), 2);
        assert!(
            f.todos(&key("host-c")).is_empty(),
            "same pane id, other host"
        );
    }

    #[test]
    fn problems_reach_the_status_line_focus_first() {
        let mut f = feed();
        assert_eq!(f.status(), None);
        f.snapshot_problem = Some("tmux: no server running".into());
        assert_eq!(f.status().as_deref(), Some("tmux: no server running"));
        f.focus_problem = Some("tmux: lost the client".into());
        assert_eq!(f.status().as_deref(), Some("tmux: lost the client"));
    }

    #[test]
    fn tab_names_parse_in_any_case() {
        assert_eq!(parse_tab("Checks"), Ok(Tab::Checks));
        assert!(parse_tab("nope").is_err());
    }
}
