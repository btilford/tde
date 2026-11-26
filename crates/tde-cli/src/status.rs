//! `tde status --line`: the status bar (surface P3, decision 45), one line for a TDE
//! block at the bottom of the window.
//!
//! The bar reads what the other surfaces read, through their own code, so they never
//! disagree:
//!
//! - the focused pane's work item, through the context sidebar's resolution
//!   ([`Sidebar::show`]: pane, session, then worktree, and the ticket sources'
//!   branch and worktree inference);
//! - `? N need you`, through the nav's count ([`Nav::need_you`]) over the nav's data;
//! - the stack position, and the MR when the work item has no MR link, from
//!   git-spice for the focused worktree, within one time budget
//!   ([`tde_adapters::git::spice`]).
//!
//! Health and quota have no live source yet: they are absent on a real machine and
//! filled in by `--fake`.
//!
//! It prints and exits. It never sets the tmux or Rex status line (decision 45).

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use serde_json::{Value, json};
use tde_adapters::fake::FAKE_NOW;
use tde_adapters::mux::MuxBridge;
use tde_adapters::tickets::TicketWork;
use tde_adapters::{Adapter, BoundedRunner, Fake, FakeWork, LocalHost, SystemRunner, git};
use tde_core::theme::Color;
use tde_core::{Config, Graph, NoWork, Profile, ProfileFilter, Theme, WorkItemSource};
use tde_tui::Sidebar;
use tde_tui::nav::{Nav, NavData};
use tde_tui::status_bar::{self, Bar, Health, Quota, Span, Tone};

use crate::{ProfileArg, local_with, unix_now};

/// The width without `--width` and without a terminal.
const DEFAULT_WIDTH: usize = 120;

/// How long git and git-spice may take, together, before the stack segment is left
/// out.
const SPICE_BUDGET: Duration = Duration::from_millis(800);

#[derive(Debug, Args)]
#[command(group = clap::ArgGroup::new("form").required(true).args(["line", "json"]))]
pub struct StatusArgs {
    /// Print the status bar as one line.
    #[arg(long)]
    line: bool,
    /// Print what the bar shows as JSON instead: every segment, unlaid.
    #[arg(long)]
    json: bool,
    /// The width of the line. Default: the terminal's, else 120. At most 1000.
    #[arg(long, value_name = "N", requires = "line")]
    width: Option<usize>,
    /// Show the built-in sample data instead of this machine: every segment.
    #[arg(long)]
    fake: bool,
    /// How many colors the terminal draws: 16, 256 or truecolor. Default: guessed
    /// from COLORTERM and TERM. Color is used only when stdout is a terminal and
    /// `NO_COLOR` is unset.
    #[arg(long, value_enum, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
    /// Count and show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
}

pub fn run(config_path: &Path, args: &StatusArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let (bar, problem) = if args.fake {
        (fake_bar(&config, filter)?, None)
    } else {
        live_bar(&config, config_path, filter)?
    };
    if let Some(p) = problem {
        eprintln!("tde status: {p}");
    }
    if args.json {
        crate::emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&to_json(&bar))?
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    let width = args
        .width
        .unwrap_or_else(|| tde_tui::terminal_cols().map_or(DEFAULT_WIDTH, usize::from));
    let spans = status_bar::fit(&bar, width, config.icons.set);
    let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let text = if color {
        styled(&spans, &crate::terminal_theme(&config, args.colors))
    } else {
        status_bar::plain(&spans)
    };
    crate::emit(&format!("{text}\n"))?;
    Ok(ExitCode::SUCCESS)
}

/// `? N need you` from the nav's own count over `data`, on the default lens.
fn need_you(config: &Config, data: NavData, now: i64) -> Result<usize> {
    let lenses = config.resolved_lenses()?;
    let lens = lenses.default_lens().name.clone();
    let mut nav = Nav::new(lenses, &lens, now);
    nav.set_data(data);
    Ok(nav.need_you())
}

/// The sample: the mockup's focused `api-refactor` pane and its story, with a
/// healthy check and a 62% quota that resets in 4h12m.
fn fake_bar(config: &Config, filter: ProfileFilter) -> Result<Bar> {
    let graph = Graph::build(Fake::mockup().snapshot()?)?.view(filter);
    let source = FakeWork::new(&graph);
    let mut sidebar = Sidebar::new(graph.clone(), FAKE_NOW);
    sidebar.show(Some(&crate::context::fake_focus()), &source, &|_| {
        Vec::new()
    });
    let mut bar = sidebar.work().map(Bar::from_work).unwrap_or_default();
    bar.health = Some(Health {
        ok: true,
        label: "health".to_owned(),
    });
    bar.quota = Some(Quota {
        percent: 62,
        resets_in: Some(4 * 3600 + 12 * 60),
    });
    let data = NavData {
        graph,
        ..NavData::default()
    };
    bar.need_you = need_you(config, data, FAKE_NOW)?;
    Ok(bar)
}

/// This machine: the multiplexer's focused pane, its work item and stack, and the
/// nav's count. The first problem met comes back for stderr; the line still prints.
fn live_bar(
    config: &Config,
    config_path: &Path,
    filter: ProfileFilter,
) -> Result<(Bar, Option<String>)> {
    let mut problems = Vec::new();
    let found = local_with(config, &mut |w| problems.push(w))?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .ok();
    let cwd =
        std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
    let bridge = found.mux.map(|m| MuxBridge::new(m, &found.items, cwd));
    let focus = match bridge.as_ref().map(MuxBridge::focused) {
        Some(Ok(f)) => f,
        Some(Err(e)) => {
            problems.push(format!("focus: {e}"));
            None
        }
        None => None,
    };
    let data = crate::nav::live_data(config, filter, host.as_ref(), found.items, problems)
        .map_err(anyhow::Error::msg)?;
    let problem = data.problem.clone();
    let source: Box<dyn WorkItemSource> = if config.tickets.sources.is_empty() {
        Box::new(NoWork)
    } else {
        // One shot: a ticket command runs here, within its own timeout.
        Box::new(TicketWork::new(crate::ticket::setup(config, config_path, None)).blocking())
    };
    let mut sidebar = Sidebar::new(data.graph.clone(), unix_now());
    let mut bar = Bar::default();
    if let Some(f) = &focus {
        sidebar.show(Some(f), source.as_ref(), &|_| Vec::new());
        if let Some(w) = sidebar.work() {
            bar = Bar::from_work(w);
        }
        // Both git-spice reads share one budget: the bar never waits longer.
        if let Some(dir) = &sidebar.locus().worktree
            && let Some(sp) = git::spice(&BoundedRunner::within(SPICE_BUDGET), dir)
        {
            if let Some(p) = sp.stack {
                bar.stack = Some((p.at, p.of));
            }
            // No MR link on the work item (or no work item): the branch's own.
            if let Some(id) = &sp.change {
                bar.or_change(id);
            }
        }
    }
    bar.need_you = need_you(config, data, unix_now())?;
    Ok((bar, problem))
}

/// What `--json` prints.
fn to_json(bar: &Bar) -> Value {
    json!({
        "work": bar.work,
        "code": bar.code.as_ref().map(|c| json!({
            "kind": c.change.as_ref().map(|x| &x.0),
            "id": c.change.as_ref().map(|x| &x.1),
            "ok": c.ok,
            "pipeline": c.pipeline,
        })),
        "stack": bar.stack.map(|(at, of)| json!({"at": at, "of": of})),
        "envs": bar.envs.iter().map(|e| &e.text).collect::<Vec<_>>(),
        "health": bar.health.as_ref().map(|h| json!({"ok": h.ok, "label": h.label})),
        "quota": bar.quota.map(|q| json!({"percent": q.percent, "resets_in": q.resets_in})),
        "need_you": bar.need_you,
    })
}

/// The SGR sequence that draws in `color`, or nothing for the default.
fn sgr(color: Color) -> String {
    match color {
        Color::Default | Color::Inverse => String::new(),
        Color::Dim => "\x1b[2m".to_owned(),
        Color::Ansi(i) if i < 8 => format!("\x1b[{}m", 30 + u16::from(i)),
        Color::Ansi(i) => format!("\x1b[{}m", 90 + u16::from(i.saturating_sub(8))),
        Color::Indexed(i) => format!("\x1b[38;5;{i}m"),
        Color::Rgb(c) => format!("\x1b[38;2;{};{};{}m", c.0, c.1, c.2),
    }
}

const fn tone_color(theme: &Theme, tone: Tone) -> Color {
    match tone {
        Tone::Plain => Color::Default,
        Tone::Muted => theme.text_muted,
        Tone::Accent => theme.accent,
        Tone::Good => theme.status_done,
        Tone::Warn => theme.status_stalled,
        Tone::Bad => theme.status_error,
        Tone::Chip => theme.status_blocked,
    }
}

/// The SGR sequence for a tone: its color, and reverse video for the chip, so the
/// `status.blocked` color is the chip's fill (as `inverse` draws `bg.selected`).
fn tone_sgr(theme: &Theme, tone: Tone) -> String {
    let on = sgr(tone_color(theme, tone));
    if tone == Tone::Chip {
        format!("{on}\x1b[7m")
    } else {
        on
    }
}

/// The spans with the theme's colors, each reset after itself.
fn styled(spans: &[Span], theme: &Theme) -> String {
    spans
        .iter()
        .map(|s| {
            let on = tone_sgr(theme, s.tone);
            if on.is_empty() || s.text.trim().is_empty() {
                s.text.clone()
            } else {
                format!("{on}{}\x1b[0m", s.text)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_has_every_segment() {
        let bar = fake_bar(&Config::default(), ProfileFilter::ALL).expect("fake");
        assert_eq!(bar.work.as_deref(), Some("Move v1 handlers to v2 routes"));
        assert!(bar.code.is_some() && bar.health.is_some() && bar.quota.is_some());
        assert_eq!(bar.stack, Some((2, 3)));
        assert_eq!(bar.envs.len(), 2);
        assert!(bar.need_you > 0);
    }

    #[test]
    fn colors_come_from_the_theme_and_reset() {
        let theme = Theme::default();
        let spans = status_bar::fit(
            &Bar {
                need_you: 1,
                ..Bar::default()
            },
            20,
            tde_core::IconSet::Unicode,
        );
        let got = styled(&spans, &theme);
        assert!(
            got.contains("\x1b[31m\x1b[7m ? 1 need you \x1b[0m"),
            "{got:?}"
        );
        let zero = styled(
            &status_bar::fit(&Bar::default(), 20, tde_core::IconSet::Unicode),
            &theme,
        );
        assert!(zero.contains("\x1b[2m? 0 need you\x1b[0m"), "{zero:?}");
        assert_eq!(sgr(Color::Indexed(208)), "\x1b[38;5;208m");
        assert_eq!(sgr(Color::Ansi(9)), "\x1b[91m");
    }
}
