//! `tde context`: the context sidebar (surface P2, decisions 43, 43a).
//!
//! Follows focus by asking the multiplexer for its focused pane every tick (tmux
//! `list-panes`, Rex `window ls`), through the live bridge; it installs no
//! multiplexer hooks. Work items come from a [`WorkItemSource`]: the fake adapter's
//! with `--fake`, none yet on a real machine (the vault source is its own story).
//! Agent todo lists come from the event log, folded by [`tde_store::Todos`].

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::Args;
use serde_json::Value;
use tde_adapters::fake::{FAKE_NOW, FAKE_TODO_HOOKS, FAKE_TODO_PANE};
use tde_adapters::mux::MuxBridge;
use tde_adapters::{Adapter, Fake, FakeWork};
use tde_core::{
    Check, Config, EntityKind, Graph, HostId, ItemId, NoWork, ProfileFilter, Theme, WorkItemSource,
};
use tde_store::{Event, EventLog, Panes, Source, Todos, signal};
use tde_tui::context::resolve_target;
use tde_tui::{Feed, Follow, Look, Sidebar, Tab};

use crate::{ProfileArg, local, unix_now};

#[derive(Debug, Args)]
pub struct ContextArgs {
    /// The tab to open on: ticket, checks, plan, links or agents. A tab with no
    /// data is not shown, and the first one that has data opens instead.
    #[arg(long, value_parser = parse_tab)]
    tab: Option<Tab>,
    /// `focus` follows the focused pane; anything else names one pane or session
    /// (its item id or its name) to stay on.
    #[arg(long, default_value = "focus", value_name = "focus|TARGET")]
    follow: String,
    /// The 50-column layout, for a phone: the Ticket tab lists the acceptance
    /// criteria, links and agents instead of counting them.
    #[arg(long)]
    full: bool,
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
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
fn fake_focus() -> ItemId {
    ItemId::on_host(EntityKind::Pane, &HostId::new("host-b"), FAKE_TODO_PANE)
}

/// What the loop reads: the bridge for focus, the source, the todo lists.
struct CliFeed {
    bridge: Option<MuxBridge>,
    source: Box<dyn WorkItemSource>,
    todos: Todos,
    config: Option<Config>,
    filter: ProfileFilter,
    fake: bool,
}

impl Feed for CliFeed {
    fn focus(&mut self) -> Option<ItemId> {
        let bridge = self.bridge.as_ref()?;
        let focused = bridge.focused().ok().flatten()?;
        // On the sidebar itself: keep showing the pane the user came from.
        (Some(&focused) != bridge.own_pane().as_ref()).then_some(focused)
    }

    fn snapshot(&mut self) -> Option<Graph> {
        let items = local(self.config.as_ref()?).ok()?.items;
        Graph::build(items).ok().map(|g| g.view(self.filter))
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

    fn todos(&self, key: &str) -> Vec<Check> {
        self.todos.get(key)
    }

    fn now(&self) -> i64 {
        if self.fake { FAKE_NOW } else { unix_now() }
    }
}

pub fn run(config_path: &Path, args: &ContextArgs) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde context: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let config = Config::load_from(config_path)?;
    let look = Look::new(Theme::from_config(&config.theme), config.icons);
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let follow = Follow::parse(&args.follow);
    let (graph, mut feed) = if args.fake {
        let graph = Graph::build(Fake::mockup().snapshot()?)?.view(filter);
        let source = Box::new(FakeWork::new(&graph));
        (
            graph,
            CliFeed {
                bridge: None,
                source,
                todos: Todos::fold(&fake_todo_events()),
                config: None,
                filter,
                fake: true,
            },
        )
    } else {
        let found = local(&config)?;
        let cwd =
            std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
        let bridge = found.mux.map(|m| MuxBridge::new(m, &found.items, cwd));
        let graph = Graph::build(found.items)?.view(filter);
        (
            graph,
            CliFeed {
                bridge,
                source: Box::new(NoWork),
                todos: Todos::default(),
                config: Some(config),
                filter,
                fake: false,
            },
        )
    };
    let first = match &follow {
        Follow::Target(t) => Some(
            resolve_target(&graph, t)
                .with_context(|| format!("--follow: no pane or session named `{t}`"))?,
        ),
        Follow::Focus if args.fake => Some(fake_focus()),
        Follow::Focus => feed.focus().or_else(|| own_pane(&feed)),
    };
    let target = match &follow {
        Follow::Target(t) => Some(t.clone()),
        Follow::Focus => None,
    };
    let mut sidebar = Sidebar::new(graph, feed.now())
        .with_full(args.full)
        .following(target);
    if let Some(t) = args.tab {
        sidebar = sidebar.with_tab(t);
    }
    let live = matches!(follow, Follow::Focus) && !args.fake;
    tde_tui::run_context(sidebar, &look, &mut feed, first, live).context("context")?;
    Ok(ExitCode::SUCCESS)
}

/// With focus on the sidebar at start, the sidebar's own pane, so it shows where
/// it runs until focus moves.
fn own_pane(feed: &CliFeed) -> Option<ItemId> {
    feed.bridge.as_ref()?.own_pane()
}

#[cfg(test)]
mod tests {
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
    fn tab_names_parse_in_any_case() {
        assert_eq!(parse_tab("Checks"), Ok(Tab::Checks));
        assert!(parse_tab("nope").is_err());
    }
}
