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
//! It prints and exits. With `--follow` it stays, redrawing the line in place, for a
//! one-row pane that a layout opens (`tde layout apply dev`); there the bar follows
//! the pane focused in its window, never its own. It never sets the tmux or Rex
//! status line (decision 45).

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use serde_json::{Value, json};
use tde_adapters::fake::FAKE_NOW;
use tde_adapters::forge::{self, ChangeStatus, GhStack, Pipeline};
use tde_adapters::mux::MuxBridge;
use tde_adapters::{Adapter, BoundedRunner, Fake, FakeWork, LocalHost, SystemRunner, git};
use tde_core::theme::Color;
use tde_core::{Config, Graph, ItemId, NoWork, Profile, ProfileFilter, Theme, WorkItemSource};
use tde_tui::Sidebar;
use tde_tui::nav::{Nav, NavData};
use tde_tui::status_bar::{self, Bar, Health, Quota, Span, Tone};

use crate::{ProfileArg, local_with, unix_now};

/// The width without `--width` and without a terminal.
const DEFAULT_WIDTH: usize = 120;

/// How often `--follow` reads what the bar shows again.
const FOLLOW_EVERY: Duration = Duration::from_secs(3);

/// How long git and git-spice may take, together, before the stack segment is left
/// out.
const SPICE_BUDGET: Duration = Duration::from_millis(800);

/// How long `glab`, `gh` or `gh stack` may take to answer before the bar goes
/// without what they would add.
const FORGE_BUDGET: Duration = Duration::from_secs(3);

/// How long what the forge said is kept before it is asked again: the bar reads
/// every 3 seconds, a pipeline changes over minutes.
const FORGE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Args)]
#[command(group = clap::ArgGroup::new("form").required(true).args(["line", "json"]))]
pub struct StatusArgs {
    /// Print the status bar as one line.
    #[arg(long)]
    line: bool,
    /// Print what the bar shows as JSON instead: every segment, unlaid.
    #[arg(long)]
    json: bool,
    /// With --line: stay and redraw the line in place, every few seconds and when
    /// the terminal is resized, for a one-row pane. Follows the focused pane, never
    /// its own. `q`, Esc or C-c stops it.
    #[arg(long, requires = "line")]
    follow: bool,
    /// The width of the line. Default: the terminal's, else 120. At most 1000.
    #[arg(long, value_name = "N", requires = "line")]
    width: Option<usize>,
    /// Show the built-in sample data instead of this machine: every segment.
    #[arg(long)]
    fake: bool,
    /// How many colors the terminal draws: 256 (the minimum) or truecolor. At 256 a
    /// `#rrggbb` theme color is sent as the nearest palette slot; at truecolor as it
    /// is. Default: guessed from COLORTERM (`--follow` also asks tmux, once; without
    /// `--follow` it never does, since a status bar runs it on every refresh). Color is used only
    /// when stdout is a terminal and `NO_COLOR` is unset.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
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
    if args.follow {
        return follow(&config, config_path, filter, args);
    }
    let (bar, problem) = if args.fake {
        (fake_bar(&config, filter)?, None)
    } else {
        live_bar(&config, config_path, filter, None)?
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
    let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let depth = crate::depth::init_status(args.colors);
    let theme = color.then(|| crate::terminal_theme(&config, depth));
    let text = line(&bar, width, &config, theme.as_ref());
    crate::emit(&format!("{text}\n"))?;
    Ok(ExitCode::SUCCESS)
}

/// The bar laid out at `width`, in the theme's colors when there is one.
fn line(bar: &Bar, width: usize, config: &Config, theme: Option<&Theme>) -> String {
    let spans = status_bar::fit(bar, width, config.icons.glyphs());
    match theme {
        Some(t) => styled(&spans, t),
        None => status_bar::plain(&spans),
    }
}

/// `--follow`: the line redrawn in place until stopped. A read that fails shows its
/// error on the line instead, and the next read tries again; problems that still
/// let the line print are not shown, since stderr is this same row.
fn follow(
    config: &Config,
    config_path: &Path,
    filter: ProfileFilter,
    args: &StatusArgs,
) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde status --follow: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    if !args.fake {
        // Wake on the daemon's `changed` lines, instead of the interval alone.
        crate::feed::start(config_path);
    }
    // The bar is read while focus is elsewhere: keep it out of a dim inactive
    // `window-style`, whoever opened its pane. A failure is not shown: stderr is
    // this same row, and the bar still draws (dimmed).
    // Its pane's own style comes back when the bar stops.
    let _undimmed = crate::split::undim_own_pane(config.ui.undim_sidebars)
        .ok()
        .flatten();
    let color = std::env::var_os("NO_COLOR").is_none();
    // One process for the whole follow, so tmux is asked once, not per refresh.
    let depth = crate::depth::init_quiet(args.colors);
    let theme = color.then(|| crate::terminal_theme(config, depth));
    let mut last_focus = None;
    let fetch = || -> Result<Bar, String> {
        if args.fake {
            fake_bar(config, filter).map_err(|e| format!("{e:#}"))
        } else {
            live_bar(config, config_path, filter, Some(&mut last_focus))
                .map(|(bar, _)| bar)
                .map_err(|e| format!("{e:#}"))
        }
    };
    let draw = |got: &Result<Bar, String>, width: usize| match got {
        Ok(bar) => line(bar, width, config, theme.as_ref()),
        Err(e) => clip(&format!("tde status: {e}"), width),
    };
    tde_tui::follow_line(fetch, draw, args.width, FOLLOW_EVERY)?;
    Ok(ExitCode::SUCCESS)
}

/// `? N need you` from the nav's own count over `data`, on the built-in default
/// lens: a lens of the same name in config may filter, and the count is of
/// everything, whatever a view narrows to.
pub(crate) fn need_you(config: &Config, data: NavData, now: i64) -> Result<usize> {
    // Read so a broken `lenses:` section still fails here as it does in the nav.
    config.resolved_lenses()?;
    let mut nav = Nav::new(
        tde_core::Lenses::default(),
        tde_core::lens::NAV_DEFAULT_LENS,
        now,
    );
    nav.set_data(data);
    Ok(nav.need_you())
}

/// The sample's agent quota: 62% used, resetting in 4h12m. `tde dash --fake` shows
/// the same one.
pub(crate) const FAKE_QUOTA: Quota = Quota {
    percent: 62,
    resets_in: Some(4 * 3600 + 12 * 60),
};

/// The sample: the mockup's focused `api-refactor` pane and its story, with a
/// healthy check and a 62% quota that resets in 4h12m, and the fake nav's count.
fn fake_bar(config: &Config, filter: ProfileFilter) -> Result<Bar> {
    let graph = Graph::build(Fake::sample().snapshot()?)?.view(filter);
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
    bar.quota = Some(FAKE_QUOTA);
    bar.suggestion = crate::suggest::sample(&config.actions).into_iter().next();
    // The count is the fake nav's own, over its own sample, so the two agree.
    let data = crate::nav::fake_data(filter).map_err(anyhow::Error::msg)?;
    bar.blocked_today = data.blocked_today;
    bar.need_you = need_you(config, data, FAKE_NOW)?;
    Ok(bar)
}

/// This machine: the multiplexer's focused pane, its work item and stack, and the
/// nav's count. The first problem met comes back for stderr; the line still prints.
///
/// With `follow` (`--follow`), the bar's own pane never counts as focused: focus on
/// it keeps the pane focused before, which `follow` holds between reads. Only a
/// followed bar opens `auto` actions: a one-off `--line` or `--json` read, a
/// script's, never opens anything.
pub(crate) fn live_bar(
    config: &Config,
    config_path: &Path,
    filter: ProfileFilter,
    follow: Option<&mut Option<ItemId>>,
) -> Result<(Bar, Option<String>)> {
    let mut problems = Vec::new();
    let found = local_with(config, &mut |w| problems.push(w))?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .ok();
    let cwd =
        std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
    let bridge = found
        .mux
        .map(|m| crate::lineage::bridge(m, &found.items, cwd));
    let focus = match bridge.as_ref().map(|b| {
        crate::panes::focused(
            b.kind(),
            &tde_adapters::mux::Env::from_process(),
            b.own_pane(),
            || b.focused(),
        )
    }) {
        Some(Ok(f)) => f,
        Some(Err(e)) => {
            problems.push(format!("focus: {e}"));
            None
        }
        None => None,
    };
    let following = follow.is_some();
    let focus = match follow {
        Some(last) => followed(focus, bridge.as_ref().and_then(MuxBridge::own_pane), last),
        None => focus,
    };
    let mut data = crate::nav::live_data(
        config,
        filter,
        host.as_ref(),
        found.items,
        problems,
        crate::nav::Reads::bar(),
    )
    .map_err(anyhow::Error::msg)?;
    if following {
        crate::suggest::open_auto(config_path, &mut data.suggestions, unix_now());
    }
    let suggestion = data.suggestions.first().cloned();
    let problem = data.problem.clone();
    let source: Box<dyn WorkItemSource> = if config.tickets.sources.is_empty() {
        Box::new(NoWork)
    } else {
        // One shot: the daemon's copy, waiting for a run in flight there; without a
        // daemon a ticket command runs here, within its own timeout.
        Box::new(crate::ticket::work(crate::ticket::setup(config, config_path, None)).blocking())
    };
    let mut sidebar = Sidebar::new(data.graph.clone(), unix_now());
    let mut bar = Bar::default();
    if let Some(f) = &focus {
        sidebar.show(Some(f), source.as_ref(), &|_| Vec::new());
        if let Some(w) = sidebar.work() {
            bar = Bar::from_work(w);
        }
        if let Some(dir) = sidebar.locus().worktree.clone() {
            branch_segments(&mut bar, &dir);
        }
    }
    bar.blocked_today = data.blocked_today;
    bar.need_you = need_you(config, data, unix_now())?;
    bar.suggestion = suggestion;
    Ok((bar, problem))
}

/// What tde knows of the branch checked out at a directory: its place in a stack
/// (git-spice's, else gh stack's), its MR or PR, and that change's status from the
/// forge ([`forge`]). For the status bar and the context sidebar alike.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BranchInfo {
    /// Its place in its stack, and the stack's length.
    pub(crate) stack: Option<(usize, usize)>,
    /// Its change request: `!36` or `#12`.
    pub(crate) change: Option<String>,
    /// What the forge says of that change.
    pub(crate) status: Option<ChangeStatus>,
}

/// [`BranchInfo`] for the checkout at `dir`. git and git-spice share
/// [`SPICE_BUDGET`]; the forge and gh stack answer within [`FORGE_BUDGET`], from a
/// cache kept [`FORGE_TTL`].
pub(crate) fn branch_info(dir: &Path) -> BranchInfo {
    let (stack, change) = match spice(dir) {
        Some(sp) => (sp.stack.map(|p| (p.at, p.of)), sp.change),
        // Not git-spice's: a gh stack's, if the repo has one.
        None => dir
            .to_str()
            .and_then(gh_stack)
            .map_or((None, None), |g| (Some((g.at, g.of)), g.pr)),
    };
    let status = change
        .as_deref()
        .zip(dir.to_str())
        .and_then(|(id, d)| change_status(d, id));
    BranchInfo {
        stack,
        change,
        status,
    }
}

/// The segments of the branch checked out at `dir` that no work item gave: its
/// stack position, its MR or PR, and that change's pipeline ([`branch_info`]).
fn branch_segments(bar: &mut Bar, dir: &Path) {
    let info = branch_info(dir);
    if let Some(pos) = info.stack {
        bar.stack = Some(pos);
    }
    // No MR link on the work item (or no work item): the branch's own.
    if let Some(id) = &info.change {
        bar.or_change(id);
    }
    // A pipeline the work item did not give: the forge's, for the branch's change
    // when that is the one shown.
    let Some(code) = bar.code.as_mut() else {
        return;
    };
    if code.pipeline
        || code.ok.is_some()
        || code.change.as_ref().map(|(_, id)| id) != info.change.as_ref()
    {
        return;
    }
    if let Some(p) = info.status.and_then(|s| s.pipeline) {
        code.pipeline = true;
        code.ok = match p {
            Pipeline::Passed => Some(true),
            Pipeline::Failed => Some(false),
            Pipeline::Running => None,
        };
    }
}

/// What git-spice said of each checkout, and the [`git::spice_state`] it said it for.
type SpiceCache =
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (String, Option<git::Spice>)>>;

/// [`git::spice`] for the checkout at `dir`, within [`SPICE_BUDGET`]. git-spice runs
/// only when the checkout's [`git::spice_state`] changed since its last answer: a nav
/// asks on every refresh of its status line, and a dozen of them asked git-spice
/// about one checkout more than once a second.
fn spice(dir: &Path) -> Option<git::Spice> {
    static CACHE: std::sync::OnceLock<SpiceCache> = std::sync::OnceLock::new();
    spice_from(
        CACHE.get_or_init(Default::default),
        &BoundedRunner::within(SPICE_BUDGET),
        dir,
    )
}

/// [`spice`] with its cache and runner given. A failed git-spice run is not kept: the
/// next read tries again.
fn spice_from(
    cache: &SpiceCache,
    runner: &dyn tde_adapters::Runner,
    dir: &Path,
) -> Option<git::Spice> {
    let lock = || {
        cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let state = git::spice_state(runner, dir)?;
    if let Some((was, answer)) = lock().get(dir)
        && *was == state
    {
        return answer.clone();
    }
    // Not held while git-spice runs: another checkout's answer need not wait on it.
    let answer = git::spice_log(runner, dir).ok()?;
    lock().insert(dir.to_owned(), (state, answer.clone()));
    answer
}

/// What the forge said, by checkout and question, and when.
type ForgeCache<T> =
    std::sync::Mutex<std::collections::HashMap<(String, String), (std::time::Instant, Option<T>)>>;

/// `ask` for `key` in `cache`, or what it answered less than [`FORGE_TTL`] ago. A
/// failed answer is kept as long, so a forge that is down is not asked every read.
fn cached<T: Clone>(
    cache: &ForgeCache<T>,
    key: (String, String),
    ask: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let mut map = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, v)) = map.get(&key)
        && at.elapsed() < FORGE_TTL
    {
        return v.clone();
    }
    let v = ask();
    map.insert(key, (std::time::Instant::now(), v.clone()));
    v
}

/// The status of change `id` in the checkout at `dir` ([`forge::change_status`]),
/// kept for [`FORGE_TTL`].
fn change_status(dir: &str, id: &str) -> Option<ChangeStatus> {
    static CACHE: std::sync::OnceLock<ForgeCache<ChangeStatus>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    cached(cache, (dir.to_owned(), id.to_owned()), || {
        forge::change_status(&BoundedRunner::within(FORGE_BUDGET), dir, id)
    })
}

/// The gh stack of the checkout at `dir` ([`forge::gh_stack`]), kept for
/// [`FORGE_TTL`].
fn gh_stack(dir: &str) -> Option<GhStack> {
    static CACHE: std::sync::OnceLock<ForgeCache<GhStack>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    cached(cache, (dir.to_owned(), String::new()), || {
        forge::gh_stack(&BoundedRunner::within(FORGE_BUDGET), dir)
    })
}

/// `text` cut to `width` characters, with control characters as spaces: an error's
/// text on the one row `--follow` owns.
fn clip(text: &str, width: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(width)
        .collect()
}

/// The pane `--follow` shows: the focused one, unless that is the bar's own pane
/// (or nothing), when it keeps the last pane that had focus. `last` carries it from
/// one read to the next.
fn followed(
    focus: Option<ItemId>,
    own: Option<ItemId>,
    last: &mut Option<ItemId>,
) -> Option<ItemId> {
    if focus.is_some() && focus != own {
        last.clone_from(&focus);
    }
    last.clone()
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
        "blocked_today": bar.blocked_today,
        "suggestion": bar.suggestion.as_ref().map(|s| json!({
            "action": s.action,
            "event": s.event.name(),
            "target": s.target.as_str(),
            "shown": s.shown,
            "at": s.at,
        })),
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

/// The SGR sequence that draws a foreground token: `default` and `dim` are
/// `text.body` (dim with its attribute), an explicit color unless `text.body` is
/// `default`, so tmux's inactive `window-style` cannot grey the bar.
fn fg_sgr(theme: &Theme, color: Color) -> String {
    match color {
        Color::Default => sgr(theme.text),
        Color::Dim => format!("{}\x1b[2m", sgr(theme.text)),
        c => sgr(c),
    }
}

const fn tone_color(theme: &Theme, tone: Tone) -> Color {
    match tone {
        Tone::Plain => Color::Default,
        Tone::Muted => theme.text_muted,
        Tone::Faint => theme.text_faint,
        Tone::Accent => theme.accent,
        Tone::Good => theme.status_done,
        Tone::Warn => theme.status_warn,
        Tone::Bad => theme.status_error,
        Tone::Chip => theme.status_blocked,
    }
}

/// The SGR sequence for a tone: its color, and reverse video for the chip, so the
/// `status.blocked` color is the chip's fill (as `inverse` draws `bg.selected`).
fn tone_sgr(theme: &Theme, tone: Tone) -> String {
    let on = fg_sgr(theme, tone_color(theme, tone));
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
    #[test]
    fn a_warning_tone_is_status_warn_and_not_the_silent_color() {
        let theme = tde_core::Theme::default();
        assert_eq!(super::tone_color(&theme, Tone::Warn), theme.status_warn);
        assert_ne!(theme.status_warn, theme.status_silent);
        let mut silent_changed = theme.clone();
        silent_changed.status_silent = tde_core::Color::Ansi(5);
        assert_eq!(
            super::tone_color(&silent_changed, Tone::Warn),
            tde_core::Color::Indexed(208)
        );
    }

    use std::cell::{Cell, RefCell};
    use std::path::Path;

    use tde_adapters::{CommandOutput, Runner};

    /// git answers `state` (`None`: the repo has no git-spice state); git-spice
    /// answers `log` (`None`: it fails), counted in `runs`.
    #[derive(Default)]
    struct Spice {
        state: RefCell<Option<String>>,
        log: RefCell<Option<String>>,
        runs: Cell<u32>,
    }

    impl Runner for Spice {
        fn run(&self, program: &str, _args: &[&str]) -> std::io::Result<CommandOutput> {
            let out = match program {
                "git" => self.state.borrow().clone(),
                "git-spice" => {
                    self.runs.set(self.runs.get() + 1);
                    self.log.borrow().clone()
                }
                other => panic!("unexpected {other}"),
            };
            Ok(out.map_or_else(|| CommandOutput::failed(128, ""), |o| CommandOutput::ok(&o)))
        }

        fn read(&self, path: &str) -> std::io::Result<String> {
            Err(std::io::Error::other(format!("no file {path}")))
        }
    }

    /// git-spice runs once per checkout and state: again when the state changes (a
    /// branch switched, a stack edited), and again after a failed run, never while
    /// nothing changed. With no state it never runs.
    #[test]
    fn git_spice_runs_again_only_when_its_state_changes() {
        let cache = super::SpiceCache::default();
        let r = Spice::default();
        let dir = Path::new("/path/to/api");
        let ask = || super::spice_from(&cache, &r, dir).and_then(|s| s.change);
        let log = |id: &str| {
            Some(format!(
                "{{\"name\":\"main\"}}\n{{\"name\":\"x\",\"current\":true,\"down\":{{\"name\":\"main\"}},\"change\":{{\"id\":\"{id}\"}}}}\n"
            ))
        };

        assert_eq!(ask(), None);
        assert_eq!(r.runs.get(), 0, "no git-spice state: git-spice never runs");

        *r.state.borrow_mut() = Some("0123abcd\nrefs/heads/x\n--\n".into());
        *r.log.borrow_mut() = log("#1");
        for _ in 0..5 {
            assert_eq!(ask().as_deref(), Some("#1"));
        }
        assert_eq!(r.runs.get(), 1, "same state: one run");

        *r.state.borrow_mut() = Some("4567cdef\nrefs/heads/x\n--\n".into());
        *r.log.borrow_mut() = log("#2");
        assert_eq!(ask().as_deref(), Some("#2"));
        assert_eq!(ask().as_deref(), Some("#2"));
        assert_eq!(r.runs.get(), 2, "new state: one more run");

        // A failed run is not kept.
        *r.state.borrow_mut() = Some("89abef01\nrefs/heads/x\n--\n".into());
        *r.log.borrow_mut() = None;
        assert_eq!(ask(), None);
        *r.log.borrow_mut() = log("#3");
        assert_eq!(ask().as_deref(), Some("#3"));
        assert_eq!(r.runs.get(), 4, "a failure is retried");

        // Another checkout is its own question.
        assert_eq!(
            super::spice_from(&cache, &r, Path::new("/path/to/web")).and_then(|s| s.change),
            Some("#3".to_owned())
        );
        assert_eq!(r.runs.get(), 5);
    }

    /// What the forge said is asked once per checkout and question within
    /// [`super::FORGE_TTL`], a failed answer too; another checkout or change is
    /// its own question.
    #[test]
    fn the_forge_is_asked_once_per_key_while_its_answer_is_fresh() {
        let cache = super::ForgeCache::<u8>::default();
        let asked = std::cell::Cell::new(0);
        let ask = |v: Option<u8>| {
            asked.set(asked.get() + 1);
            v
        };
        let key = |d: &str, q: &str| (d.to_owned(), q.to_owned());
        assert_eq!(
            super::cached(&cache, key("/a", "!1"), || ask(Some(7))),
            Some(7)
        );
        assert_eq!(
            super::cached(&cache, key("/a", "!1"), || ask(Some(9))),
            Some(7)
        );
        assert_eq!(asked.get(), 1);
        assert_eq!(super::cached(&cache, key("/a", "!2"), || ask(None)), None);
        assert_eq!(
            super::cached(&cache, key("/a", "!2"), || ask(Some(1))),
            None,
            "a failure is kept too"
        );
        assert_eq!(
            super::cached(&cache, key("/b", "!1"), || ask(Some(3))),
            Some(3)
        );
        assert_eq!(asked.get(), 3);
    }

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
    fn follow_never_takes_its_own_pane_for_the_focused_one() {
        let pane = |k: &str| ItemId::new(format!("pane:host-a:tmux/{k}"));
        let own = Some(pane("%9"));
        let mut last = None;
        // Focus on the bar before any other pane had it: nothing to show yet.
        assert_eq!(followed(own.clone(), own.clone(), &mut last), None);
        assert_eq!(
            followed(Some(pane("%1")), own.clone(), &mut last),
            Some(pane("%1"))
        );
        // Clicking into the bar keeps the pane the user came from.
        assert_eq!(
            followed(own.clone(), own.clone(), &mut last),
            Some(pane("%1"))
        );
        assert_eq!(followed(None, own.clone(), &mut last), Some(pane("%1")));
        assert_eq!(followed(Some(pane("%2")), own, &mut last), Some(pane("%2")));
    }

    /// With an explicit `text.body`, plain and dim text carry it, so tmux's inactive
    /// `window-style` (which remaps only the default foreground) cannot grey the bar.
    #[test]
    fn plain_and_dim_text_take_text_body() {
        let theme = Theme::on(Some(tde_core::Background::Dark));
        assert_eq!(fg_sgr(&theme, Color::Default), "\x1b[38;5;252m");
        assert_eq!(fg_sgr(&theme, Color::Dim), "\x1b[38;5;252m\x1b[2m");
        assert_eq!(fg_sgr(&theme, Color::Ansi(1)), "\x1b[31m");
        let spans = status_bar::fit(&Bar::default(), 40, tde_core::IconSet::Unicode);
        let got = styled(&spans, &theme);
        assert!(!got.is_empty());
        // Every visible span is drawn in a color of its own.
        for s in spans.iter().filter(|s| !s.text.trim().is_empty()) {
            assert!(
                !fg_sgr(&theme, tone_color(&theme, s.tone)).is_empty(),
                "{s:?}"
            );
        }
        // `text.body: default` keeps the terminal's own foreground.
        assert_eq!(fg_sgr(&Theme::default(), Color::Default), "");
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
        assert!(
            zero.contains("\x1b[38;5;247m? 0 need you\x1b[0m"),
            "{zero:?}"
        );
        assert_eq!(sgr(Color::Indexed(208)), "\x1b[38;5;208m");
        assert_eq!(sgr(Color::Ansi(9)), "\x1b[91m");
    }

    /// `--json` carries the seconds blocked on you today, for a bar that shows it
    /// later: the sample's `1h 10m` is 4200.
    #[test]
    fn json_has_the_time_blocked_on_you_today() {
        let bar = fake_bar(&Config::default(), ProfileFilter::ALL).expect("fake");
        assert_eq!(bar.blocked_today, Some(4200));
        assert_eq!(to_json(&bar)["blocked_today"], 4200);
        // No log read: null, not zero.
        assert!(to_json(&Bar::default())["blocked_today"].is_null());
    }
}
