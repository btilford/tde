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
use tde_adapters::mux::{self, Env};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::{Config, EntityKind, Graph, HostId, NoWork, Profile, ProfileFilter, WorkItemSource};
use tde_tui::attach::ProcessAttacher;
use tde_tui::nav::{NavData, NavSource, find_lens};
use tde_tui::preview::PreviewState;
use tde_tui::{Dash, DashDriver, DashFeed, DashTab, Look, QuotaRead, RecordingMux};

use crate::ProfileArg;
use crate::nav::{FakeSource, LiveSource, Shared};
use crate::project::PreviewSource;
use crate::stagger::{FakeDelay, Stagger};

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
    /// The phone's layout: full screen, two-line rows to tap, what needs you
    /// first.
    #[arg(long)]
    full: bool,
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    /// The client this surface follows and acts for: tmux `#{client_name}`, Rex
    /// `ctx.client_id`. Passed by the key binds `tde keys export` writes; without
    /// it, the client is found from where this runs.
    #[arg(long, value_name = "NAME")]
    client: Option<String>,
    /// With --fake: the sample with no work items, for the empty state.
    #[arg(long, requires = "fake", hide = true)]
    empty: bool,
    #[command(flatten)]
    delay: FakeDelay,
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
    /// When the snapshot arrives (`--fake-delay`).
    stagger: Stagger,
}

impl NavSource for EmptySource {
    fn snapshot(&self) -> Result<NavData, String> {
        self.stagger.wait(0);
        let mut data = crate::nav::fake_data(self.filter)?;
        let items = data
            .graph
            .into_items()
            .into_iter()
            .filter(|i| i.kind() != EntityKind::WorkItem);
        data.graph = Graph::build(items).map_err(|e| e.to_string())?;
        Ok(data)
    }

    fn blocked_on(&self, agent: &tde_core::ItemId) -> tde_tui::card::Read {
        FakeSource {
            filter: self.filter,
            actions: Vec::new(),
            stagger: Stagger::default(),
        }
        .blocked_on(agent)
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }
}

pub fn run(config_path: &Path, args: &DashArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    if let Some(c) = &args.client {
        tde_adapters::mux::capture_client(c);
    }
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
        crate::terminal_glyphs(&config, args.colors),
    )
    .with_motion(config.ui.motion);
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
    // A tap is how the phone answers: `--full` always takes the mouse.
    let mouse = args.full || config.mouse.on();
    if args.fake {
        let stagger = args.delay.stagger();
        let source: Arc<dyn NavSource> = if args.empty {
            Arc::new(EmptySource { filter, stagger })
        } else {
            Arc::new(FakeSource {
                filter,
                actions: Vec::new(),
                stagger,
            })
        };
        let quota: QuotaRead = Arc::new(move || {
            stagger.wait(1);
            Ok(Some(crate::status::FAKE_QUOTA))
        });
        let feed = DashFeed {
            source,
            work: Box::new(|g: &Graph| Box::new(FakeWork::new(g)) as Box<dyn WorkItemSource>),
            quota: Some(quota),
        };
        let screens = || PreviewState::with(PreviewSource::Sample);
        let driver = DashDriver::new(dash, feed, screens);
        let mut mux = RecordingMux::sample();
        tde_tui::run_dash(driver, &look, &mut mux, mouse, &mut ProcessAttacher).context("dash")?;
        return Ok(ExitCode::SUCCESS);
    }
    // Wake on the daemon's `changed` lines, instead of the timer alone.
    crate::feed::start(config_path);
    let host_read = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map_err(|e| format!("{e:#}"));
    let host = host_read.as_ref().ok().cloned();
    let env = Env::from_process();
    let kind = mux::detect(&env, config.default_mux.kind(), &SystemRunner);
    // The bridge carries out `⏎`, the way the nav's does: its keys act once the
    // first snapshot, read on a worker, has found the multiplexer.
    let (mut bridge, seen) =
        crate::nav::unread_bridge(kind, host_read.as_ref().map_err(String::as_str), &env);
    // One capture source for every pane's screen: the choices an entry offers.
    let shared = Shared(Arc::new(PreviewSource::of(
        false,
        kind,
        host.clone().unwrap_or_else(|| HostId::new("local")),
    )));
    let screens =
        move || PreviewState::with(shared.clone()).with_ttl(std::time::Duration::from_secs(10));
    let feed = DashFeed {
        source: Arc::new(LiveSource {
            config,
            filter,
            host,
            focus: None,
            talks: None,
            cursor: std::sync::Mutex::new(None),
            status: None,
            seen: Some(seen),
            run_from: None,
        }),
        work: Box::new(|_: &Graph| Box::new(NoWork) as Box<dyn WorkItemSource>),
        quota: None,
    };
    let driver = DashDriver::new(dash, feed, screens);
    tde_tui::run_dash(driver, &look, &mut bridge, mouse, &mut ProcessAttacher).context("dash")?;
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
    fn the_empty_sample_arrives_as_late_as_fake_delay_says() {
        let src = EmptySource {
            filter: ProfileFilter::ALL,
            stagger: Stagger::new(Some(150)),
        };
        let t = std::time::Instant::now();
        src.snapshot().expect("snapshot");
        assert!(t.elapsed() >= std::time::Duration::from_millis(140));
    }

    #[test]
    fn the_empty_sample_has_no_work_items_and_still_has_agents() {
        let d = EmptySource {
            filter: ProfileFilter::ALL,
            stagger: Stagger::default(),
        }
        .snapshot()
        .expect("snapshot");
        assert!(d.graph.items().all(|i| i.kind() != EntityKind::WorkItem));
        assert!(d.graph.items().any(|i| i.kind() == EntityKind::Agent));
    }
}
