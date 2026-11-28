//! `tde dash`: the dashboard (story tde-dashboard-overview).
//!
//! The cards come from a lens, `work-item` by default: one card per work item, with
//! the agents on the sessions it tracks. Snapshots are the nav's ([`crate::nav`]), so
//! the dashboard and the nav agree on every agent's state; `⏎` jumps the way the
//! nav's does, through the live bridge.
//!
//! Work items come from a [`WorkItemSource`]: the fake adapter's with `--fake`, none
//! yet on a real machine. Quota shows only when a source reports it: the sample has
//! one, a real machine has no quota source yet (story tde-status-quota-source).

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::fake::{FAKE_NOW, FakeWork};
use tde_adapters::mux::MuxBridge;
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::{
    Config, EntityKind, Graph, MuxActions, NoWork, Profile, ProfileFilter, WorkItemSource,
};
use tde_tui::nav::{NavData, NavSource, find_lens};
use tde_tui::{Dash, DashFeed, DashTab, Look, NoMux, RecordingMux};

use crate::nav::{FakeSource, LiveSource};
use crate::{ProfileArg, local_with};

#[derive(Debug, Args)]
pub struct DashArgs {
    /// The tab to open on: overview, review, dispatch, cleanup or metrics. Only
    /// overview is built yet; the others say which story adds them.
    #[arg(long, value_parser = parse_tab, default_value = "overview", value_name = "TAB")]
    tab: DashTab,
    /// The lens the cards come from: its name, or its first word. Defaults to
    /// `work-item`, one card per work item.
    #[arg(long, value_name = "NAME")]
    lens: Option<String>,
    /// The phone's layout. Accepted for now and drawn the same as without it; the
    /// phone layout is a later story.
    #[arg(long)]
    full: bool,
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    /// With --fake: the sample with no work items, for the empty state.
    #[arg(long, requires = "fake", hide = true)]
    empty: bool,
    /// How many colors the terminal draws: 16, 256 or truecolor. Default: guessed
    /// from COLORTERM and TERM.
    #[arg(long, value_enum, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
}

fn parse_tab(s: &str) -> Result<DashTab, String> {
    DashTab::parse(s).ok_or_else(|| {
        format!("unknown tab `{s}`: one of overview, review, dispatch, cleanup, metrics")
    })
}

/// The lens `tde dash` shows when `--lens` names none.
pub const DEFAULT_LENS: &str = "work-item";

/// The sample with every work item taken out: what the empty state looks like.
struct EmptySource {
    filter: ProfileFilter,
}

impl NavSource for EmptySource {
    fn snapshot(&self) -> Result<NavData, String> {
        let mut data = crate::nav::fake_data(self.filter)?;
        let items = data
            .graph
            .into_items()
            .into_iter()
            .filter(|i| i.kind() != EntityKind::WorkItem);
        data.graph = Graph::build(items).map_err(|e| e.to_string())?;
        Ok(data)
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }
}

pub fn run(config_path: &Path, args: &DashArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let lenses = config
        .resolved_lenses()
        .with_context(|| format!("{}: lenses", config_path.display()))?;
    // A bad lens is an error before anything else, terminal or not.
    let lens = match find_lens(&lenses, args.lens.as_deref().unwrap_or(DEFAULT_LENS)) {
        Ok(l) => l.name.clone(),
        Err(e) => {
            eprintln!("tde dash: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde dash: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let look = Look::new(
        crate::terminal_theme(&config, args.colors),
        config.icons.set,
    );
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let now = if args.fake {
        FAKE_NOW
    } else {
        crate::unix_now()
    };
    let dash = Dash::new(lenses, &lens, now)
        .with_tab(args.tab)
        .with_full(args.full);
    if args.fake {
        let source: Arc<dyn NavSource> = if args.empty {
            Arc::new(EmptySource { filter })
        } else {
            Arc::new(FakeSource { filter })
        };
        let feed = DashFeed {
            source,
            work: Box::new(|g: &Graph| Box::new(FakeWork::new(g)) as Box<dyn WorkItemSource>),
            quota: Some(crate::status::FAKE_QUOTA),
        };
        let mut mux = RecordingMux::sample();
        tde_tui::run_dash(dash, &feed, &look, &mut mux).context("dash")?;
        return Ok(ExitCode::SUCCESS);
    }
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .ok();
    // The bridge carries out `⏎`, the way the nav's does.
    let found = local_with(&config, &mut |_| {})?;
    let cwd =
        std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
    let mut bridge = found.mux.map(|m| MuxBridge::new(m, &found.items, cwd));
    let feed = DashFeed {
        source: Arc::new(LiveSource {
            config,
            filter,
            host,
            focus: None,
        }),
        work: Box::new(|_: &Graph| Box::new(NoWork) as Box<dyn WorkItemSource>),
        quota: None,
    };
    let mut no_mux = NoMux;
    let mux: &mut dyn MuxActions = match bridge.as_mut() {
        Some(b) => b,
        None => &mut no_mux,
    };
    tde_tui::run_dash(dash, &feed, &look, mux).context("dash")?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_names_parse_in_any_case() {
        assert_eq!(parse_tab("Review"), Ok(DashTab::Review));
        assert_eq!(parse_tab("overview"), Ok(DashTab::Overview));
        assert!(parse_tab("nope").expect_err("unknown").contains("dispatch"));
    }

    #[test]
    fn the_empty_sample_has_no_work_items_and_still_has_agents() {
        let d = EmptySource {
            filter: ProfileFilter::ALL,
        }
        .snapshot()
        .expect("snapshot");
        assert!(d.graph.items().all(|i| i.kind() != EntityKind::WorkItem));
        assert!(d.graph.items().any(|i| i.kind() == EntityKind::Agent));
    }
}
