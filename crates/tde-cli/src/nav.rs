//! `tde nav`: the nav sidebar (surface P1, decisions 37, 38, 42).
//!
//! The nav reads this machine on a worker thread every few seconds: the
//! multiplexer's sessions and panes, and the agents in them from the status log
//! (their state, what they are blocked on, and whether the user has seen a result).
//! Focus comes from the multiplexer through a handle of its own. Jumps and replies go
//! through the live bridge, the portal's path, and type into a pane as argv
//! (`tmux send-keys -l`, `rex send`), never through a shell.
//!
//! `--toggle` is what `prefix a n` runs (`tde keys export`): it closes the nav in
//! the client's tmux window, or opens one beside the panes.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::fake::{FAKE_MOVED_ON_AGENT, FAKE_MOVED_ON_MESSAGE, FAKE_NOW, FAKE_SLOW_AGENT};
use tde_adapters::mux::{self, Env, MuxBridge, place};
use tde_adapters::{Adapter, Fake, LocalHost, Runner, SystemRunner};
use tde_core::{
    Config, Detail, EntityKind, Graph, HostId, Item, ItemId, LinkKind, MuxActions, MuxKind,
    Profile, ProfileFilter,
};
use tde_store::{EventLog, Statuses, Timeouts};
use tde_tui::card::Blocked;
use tde_tui::nav::{Nav, NavData, NavKeys, NavSource, find_lens};
use tde_tui::preview::PreviewState;
use tde_tui::{Look, NavDriver, NoMux, Options, RecordingMux};

use crate::project::PreviewSource;
use crate::{ProfileArg, local_with, unix_now};

/// Which side of the window `--toggle` opens the nav on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Side {
    /// The left edge (the default).
    #[default]
    Left,
    /// The right edge.
    Right,
}

#[derive(Debug, Args)]
pub struct NavArgs {
    /// The lens: its name, or its first word (`host`, `status`, `work-item`, `repo`,
    /// `group`). `L` or `:lens` switches. Defaults to the first lens.
    #[arg(long, value_name = "NAME")]
    lens: Option<String>,
    /// Start condensed: one row per session, grouped by host. `z` switches.
    #[arg(long, conflicts_with = "full")]
    dense: bool,
    /// The phone's layout (decision 37): the whole screen, two-line rows to tap.
    #[arg(long)]
    full: bool,
    /// The side of the window `--toggle` opens the nav on.
    #[arg(long, value_enum, default_value = "left")]
    side: Side,
    /// Close the nav in this tmux window, or open it if there is none. What the
    /// `prefix a n` bind from `tde keys export` runs.
    #[arg(long, conflicts_with_all = ["fake", "full", "dense"])]
    toggle: bool,
    /// With --toggle: the tmux client that pressed the key (`#{client_name}`).
    #[arg(long, requires = "toggle", value_name = "NAME")]
    client: Option<String>,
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

/// One [`PreviewSource`] behind every pane's preview state.
#[derive(Debug, Clone)]
struct Shared(Arc<PreviewSource>);

impl tde_tui::Previews for Shared {
    fn project(&self, path: &str) -> tde_core::ProjectPreview {
        self.0.project(path)
    }

    fn screen(&self, target: &ItemId) -> Result<String, String> {
        self.0.screen(target)
    }

    fn command(&self, argv: &[String]) -> Result<String, String> {
        self.0.command(argv)
    }
}

/// The tmux pane option that marks a pane as running the nav, for `--toggle`.
const MARK: &str = "@tde-nav";

/// The sample data: the nav boards' hosts, sessions and agents, at the sample clock.
struct FakeSource {
    filter: ProfileFilter,
}

impl NavSource for FakeSource {
    fn snapshot(&self) -> Result<NavData, String> {
        let items = Fake::nav().snapshot().map_err(|e| e.to_string())?;
        let graph = Graph::build(items)
            .map_err(|e| e.to_string())?
            .view(self.filter);
        Ok(NavData {
            graph,
            viewed: HashSet::new(),
            attention: BTreeMap::new(),
            problem: None,
        })
    }

    fn blocked_on(&self, agent: &ItemId) -> tde_tui::card::Read {
        fake_blocked_on(Fake::nav(), agent, false)
    }

    fn now(&self) -> i64 {
        FAKE_NOW
    }
}

/// This machine.
struct LiveSource {
    config: Config,
    filter: ProfileFilter,
    host: Option<HostId>,
    /// A multiplexer handle of the worker's own, for focus.
    focus: Option<Arc<dyn mux::Mux + Send + Sync>>,
}

impl NavSource for LiveSource {
    fn snapshot(&self) -> Result<NavData, String> {
        let mut problems = Vec::new();
        let found =
            local_with(&self.config, &mut |w| problems.push(w)).map_err(|e| format!("{e:#}"))?;
        let mut items = found.items;
        // The nav's own pane is where you are reading this: not a row.
        if let Some(own) = self.focus.as_ref().and_then(|m| m.own_pane()) {
            items.retain(|i| i.id != own);
        }
        live_data(
            &self.config,
            self.filter,
            self.host.as_ref(),
            items,
            problems,
        )
    }

    fn focus(&self) -> Result<Option<ItemId>, String> {
        let Some(m) = &self.focus else {
            return Ok(None);
        };
        // Focus on the nav's own pane is focus too: you are reading the cards, so
        // none of them is folded to "answering in the pane".
        m.focused().map_err(|e| format!("{}: {e}", m.kind()))
    }

    fn blocked_on(&self, agent: &ItemId) -> tde_tui::card::Read {
        blocked_now(agent)
    }

    fn now(&self) -> i64 {
        unix_now()
    }
}

/// This machine's nav data from the items the multiplexer and host reported: the
/// agents of the status log added in their panes, with the status machine's
/// attention and what the user has seen. What the nav shows, and what the status
/// bar counts `? N need you` from, so the two never disagree.
pub(crate) fn live_data(
    config: &Config,
    filter: ProfileFilter,
    host: Option<&HostId>,
    mut items: Vec<Item>,
    mut problems: Vec<String>,
) -> Result<NavData, String> {
    let mut viewed = HashSet::new();
    let mut attention = BTreeMap::new();
    if let Some(host) = host {
        match statuses() {
            Ok(s) => {
                let (now, t) = (unix_now(), timeouts(config));
                add_agents(&mut items, host, &s, now, t);
                // The status machine's verdict, stalled and done-unseen, for
                // every row; the lens engine takes it as it is.
                attention = s.attention(host, now, t);
                viewed = s.viewed(host);
            }
            Err(e) => problems.push(format!("{e:#}")),
        }
    }
    let graph = Graph::build(items).map_err(|e| e.to_string())?.view(filter);
    Ok(NavData {
        graph,
        viewed,
        attention,
        problem: problems.into_iter().next(),
    })
}

/// What `agent` is blocked on now, from the event log itself, never a snapshot: the
/// send guard of the nav's and the portal's cards. `Ok(None)` when it is not blocked.
pub(crate) fn blocked_now(agent: &ItemId) -> tde_tui::card::Read {
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map_err(|e| format!("{e:#}"))?;
    let s = statuses().map_err(|e| format!("{e:#}"))?;
    let now = unix_now();
    Ok(s.iter()
        .find(|(key, st)| &Statuses::agent_id(&host, key, st) == agent)
        .filter(|(_, st)| st.state(now, Timeouts::default()) == tde_core::State::Blocked)
        .map(|(_, st)| block_of(st)))
}

/// A blocked status as the card's send guard knows it: the message and the time the
/// block began. Heartbeats (every tool call) move `last`, never `since`, so a busy
/// agent's answer is not refused as "moved on".
fn block_of(st: &tde_store::Status) -> Blocked {
    Blocked {
        message: st.message(),
        since: Some(st.since),
    }
}

/// What `agent` of the sample data is blocked on, read again. With `later`, the
/// sample world has moved on a little: [`FAKE_MOVED_ON_AGENT`] asks something else,
/// so the portal's screenshots can show the send guard refusing.
pub(crate) fn fake_blocked_on(data: Fake, agent: &ItemId, later: bool) -> tde_tui::card::Read {
    if later && agent.as_str() == FAKE_MOVED_ON_AGENT {
        return Ok(Some(Blocked {
            message: Some(FAKE_MOVED_ON_MESSAGE.to_owned()),
            since: Some(FAKE_NOW),
        }));
    }
    // A host that answers slowly: the card shows `checking…` meanwhile.
    if later && agent.as_str() == FAKE_SLOW_AGENT {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    let items = data.snapshot().map_err(|e| e.to_string())?;
    Ok(items
        .into_iter()
        .find(|i| &i.id == agent && i.state == Some(tde_core::State::Blocked))
        .map(|i| Blocked {
            message: match i.detail {
                Detail::Agent { message, .. } => message,
                _ => None,
            },
            since: i.changed_at,
        }))
}

/// The silences the status machine goes by: the config's `status.stalled_after`.
pub(crate) fn timeouts(config: &Config) -> Timeouts {
    Timeouts::with_stalled(config.status.stalled_after)
}

/// The status log of the last two days, folded.
pub(crate) fn statuses() -> Result<Statuses> {
    let dir = tde_store::state_dir()?;
    let events = EventLog::new(&dir)
        .read_recent(2)
        .context("reading the event log")?;
    let mut s = Statuses::fold(&events);
    let launches = tde_store::hermes::Launches::new(&dir)
        .read()
        .context("reading the launch record")?;
    tde_store::hermes::attach_panes(&mut s, &launches, &[]);
    Ok(s)
}

/// An agent item for each live status whose pane the multiplexer reported, with
/// its state and message, and a `runs` link from the pane: the shape the nav and
/// the portal's entries read. A status with no pane here is left out.
pub(crate) fn add_agents(
    items: &mut Vec<Item>,
    host: &HostId,
    statuses: &Statuses,
    now: i64,
    t: Timeouts,
) {
    let mut have: HashSet<ItemId> = items.iter().map(|i| i.id.clone()).collect();
    for (key, s) in statuses.iter() {
        if s.phase == tde_store::Phase::Ended {
            continue;
        }
        let Some(pane_key) = s.pane.key() else {
            continue;
        };
        let pane = ItemId::on_host(EntityKind::Pane, host, &pane_key.replacen(':', "/", 1));
        let agent = Statuses::agent_id(host, key, s);
        let state = s.state(now, t);
        if have.contains(&agent) {
            continue;
        }
        let Some(p) = items.iter_mut().find(|i| i.id == pane) else {
            continue;
        };
        p.links.push(tde_core::Link {
            kind: LinkKind::Runs,
            to: agent.clone(),
        });
        let profile = p.profile;
        items.push(
            Item::new(
                agent.clone(),
                &s.agent,
                host.clone(),
                profile,
                Detail::Agent {
                    program: s.agent.clone(),
                    message: s.message(),
                },
            )
            .with_state(state)
            .changed_at(match state {
                // A stalled agent's age is its silence; any other, the phase's age (the
                // block's own time is what the card's send guard compares).
                tde_core::State::Stalled => s.last,
                _ => s.since,
            }),
        );
        have.insert(agent);
    }
}

pub fn run(config_path: &Path, args: &NavArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let lenses = config
        .resolved_lenses()
        .with_context(|| format!("{}: lenses", config_path.display()))?;
    // A bad lens or key is an error before anything else, terminal or not.
    let lens = match &args.lens {
        Some(name) => match find_lens(&lenses, name) {
            Ok(l) => l.name.clone(),
            Err(e) => {
                eprintln!("tde nav: {e}");
                return Ok(ExitCode::FAILURE);
            }
        },
        None => lenses.default_lens().name.clone(),
    };
    let keys = NavKeys::from_config(&config.keys)
        .with_context(|| format!("{}: keys.nav", config_path.display()))?;
    if args.toggle {
        return toggle(args, config_path);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde nav: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let look = Look::new(
        crate::terminal_theme(&config, args.colors),
        config.icons.set,
    )
    .with_logos(crate::logos::plan(&config, config_path, args.fake));
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let now = if args.fake { FAKE_NOW } else { unix_now() };
    let nav = Nav::new(lenses, &lens, now)
        .with_keys(keys)
        .with_dense(args.dense)
        .with_phone(args.full);
    let opts = Options {
        mouse: config.mouse.on(),
        fake: args.fake,
    };
    if args.fake {
        let source = Arc::new(FakeSource { filter });
        let screens = || PreviewState::with(PreviewSource::Sample);
        let driver = NavDriver::new(nav, source, screens, true);
        let mut mux = RecordingMux::sample();
        tde_tui::run_nav(driver, &look, &mut mux, opts).context("nav")?;
        return Ok(ExitCode::SUCCESS);
    }
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .ok();
    let env = Env::from_process();
    let kind = mux::detect(&env, config.default_mux.kind(), &SystemRunner);
    // `--toggle` marks the pane it opens; on the way out the mark goes with the nav,
    // so the pane, if it outlives it, is never taken for one.
    let own_tmux_pane = (kind == Some(MuxKind::Tmux))
        .then(|| env.tmux_pane.clone())
        .flatten();
    // The bridge acts for the keys (jump, reply), the way the portal's does.
    let found = local_with(&config, &mut |_| {})?;
    let cwd =
        std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
    let mut bridge = found.mux.map(|m| MuxBridge::new(m, &found.items, cwd));
    let focus = match (kind, &host) {
        (Some(k), Some(h)) => Some(mux::local_shared(
            k,
            SystemRunner,
            h.clone(),
            Profile::Personal,
            env,
        )),
        _ => None,
    };
    let source = Arc::new(LiveSource {
        config,
        filter,
        host: host.clone(),
        focus,
    });
    // One capture source for every pane's preview state.
    let shared = Shared(Arc::new(PreviewSource::of(
        false,
        kind,
        host.unwrap_or_else(|| HostId::new("local")),
    )));
    let screens =
        move || PreviewState::with(shared.clone()).with_ttl(std::time::Duration::from_secs(10));
    let driver = NavDriver::new(nav, source, screens, false);
    let mut no_mux = NoMux;
    let mux: &mut dyn MuxActions = match bridge.as_mut() {
        Some(b) => b,
        None => &mut no_mux,
    };
    let ran = tde_tui::run_nav(driver, &look, mux, opts).context("nav");
    if let Some(pane) = own_tmux_pane {
        let _ = SystemRunner.stdout("tmux", &["set-option", "-p", "-u", "-t", &pane, MARK]);
    }
    ran?;
    Ok(ExitCode::SUCCESS)
}

/// `--toggle`: close the nav in the client's current tmux window, or open one as a
/// full-height pane on `--side`, 34 columns wide. A nav pane is one this command
/// opened (marked with `@tde-nav`) that still runs tde: a pane where tde nav once ran
/// by hand, or that now runs something else, is never closed. tmux only for now;
/// Rex and zellij bind the nav through their own layouts.
fn toggle(args: &NavArgs, config_path: &Path) -> Result<ExitCode> {
    let env = Env::from_process();
    match mux::detect(&env, None, &SystemRunner) {
        Some(MuxKind::Tmux) => {}
        Some(other) => {
            eprintln!("tde nav --toggle: tmux only for now, not {other}");
            return Ok(ExitCode::FAILURE);
        }
        None => {
            eprintln!("tde nav --toggle: not inside tmux ($TMUX is not set)");
            return Ok(ExitCode::FAILURE);
        }
    }
    let r = SystemRunner;
    let mut ask = vec!["display-message", "-p"];
    if let Some(c) = &args.client {
        ask.extend(["-c", c.as_str()]);
    }
    ask.push("#{window_id}");
    let window = r.stdout("tmux", &ask)?.trim().to_owned();
    let format =
        format!("#{{pane_id}}\t#{{{MARK}}}\t#{{pane_current_command}}\t#{{pane_start_command}}");
    let panes = r.stdout("tmux", &["list-panes", "-t", &window, "-F", &format])?;
    let exe = std::env::current_exe().context("finding the tde binary")?;
    let navs = nav_panes(&panes, &exe.display().to_string());
    if !navs.is_empty() {
        for id in navs {
            r.stdout("tmux", &["kill-pane", "-t", id])?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut a: Vec<String> = [
        "split-window",
        "-h",
        "-f",
        "-l",
        "34",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        &window,
    ]
    .map(str::to_owned)
    .into();
    if args.side == Side::Left {
        a.insert(1, "-b".to_owned());
    }
    // The same config and profile as this command, the config by path.
    let mut argv = vec![
        exe.display().to_string(),
        "--config".to_owned(),
        config_path.display().to_string(),
        "nav".to_owned(),
    ];
    if let Some(l) = &args.lens {
        argv.extend(["--lens".to_owned(), l.clone()]);
    }
    if let Some(p) = args.profile {
        argv.extend(["--profile".to_owned(), p.name().to_owned()]);
    }
    a.extend(place::tmux_argv(&argv));
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let id = r.stdout("tmux", &a)?.trim().to_owned();
    r.stdout("tmux", &["set-option", "-p", "-t", &id, MARK, "1"])?;
    Ok(ExitCode::SUCCESS)
}

/// The panes of a `list-panes` answer (id, mark, command, start command) that are
/// a nav a toggle opened: marked, running tde now, and started as `<exe> … nav` by
/// this tde binary. A shell where someone ran `tde nav` by hand was started as the
/// shell, so it is never one, even with a mark an older tde left on it.
fn nav_panes<'a>(list: &'a str, exe: &str) -> Vec<&'a str> {
    list.lines()
        .filter_map(|l| {
            let mut f = l.splitn(4, '\t');
            Some((f.next()?, f.next()?, f.next()?, f.next()?))
        })
        .filter(|(_, mark, cmd, start)| {
            *mark == "1" && *cmd == "tde" && start.contains(exe) && start.contains(" nav")
        })
        .map(|(id, ..)| id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_store::{Event, Panes, Source, signal::Signal};

    fn ev(at: i64, pane: &str, signal: Signal) -> Event {
        Event {
            at,
            agent: "claude".into(),
            event: String::new(),
            session: Some("s".into()),
            pane: Panes {
                tmux: Some(pane.into()),
                ..Panes::default()
            },
            cwd: None,
            signal,
            source: Source::Hook,
        }
    }

    #[test]
    fn live_statuses_become_agents_in_the_panes_the_multiplexer_reported() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::Pane {
                cwd: None,
                command: Some("claude".into()),
            },
        );
        let mut items = vec![pane];
        let s = Statuses::fold(&[
            ev(
                10,
                "%3",
                Signal::Blocked {
                    kind: tde_store::signal::BlockKind::Clarify,
                    message: Some("Which one?".into()),
                },
            ),
            // A pane the multiplexer did not report: left out.
            ev(10, "%9", Signal::Working),
        ]);
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(items.len(), 2, "{items:#?}");
        let agent = &items[1];
        assert_eq!(agent.id.as_str(), "agent:host-a:tmux:%3");
        assert_eq!(agent.state, Some(tde_core::State::Blocked));
        assert!(matches!(
            &agent.detail,
            Detail::Agent { message: Some(m), .. } if m == "clarify: Which one?"
        ));
        assert!(
            items[0]
                .links
                .iter()
                .any(|l| l.kind == LinkKind::Runs && l.to == agent.id)
        );
        // Idempotent.
        add_agents(&mut items, &h, &s, 20, Timeouts::default());
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn heartbeats_from_a_blocked_agents_session_do_not_move_what_the_guard_compares() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::Pane {
                cwd: None,
                command: Some("claude".into()),
            },
        );
        let ask = Signal::Blocked {
            kind: tde_store::signal::BlockKind::Approval,
            message: Some("Bash".into()),
        };
        let at_ask = Statuses::fold(&[ev(10, "%3", Signal::Working), ev(20, "%3", ask.clone())]);
        let busy = Statuses::fold(&[
            ev(10, "%3", Signal::Working),
            ev(20, "%3", ask),
            // Parallel subagents: tool calls keep coming while the ask waits.
            ev(25, "%3", Signal::Tool),
            ev(31, "%3", Signal::Tool),
        ]);
        let guard = |s: &Statuses| block_of(s.iter().next().expect("a status").1);
        // What the card was drawn from, and what the send guard reads again, agree.
        assert_eq!(guard(&at_ask), guard(&busy), "the send is not refused");
        let mut items = vec![pane];
        add_agents(&mut items, &h, &busy, 40, Timeouts::default());
        assert_eq!(items[1].changed_at, guard(&busy).since);
        assert_eq!(items[1].changed_at, Some(20));
    }

    #[test]
    fn a_stalled_agents_age_is_its_silence_not_its_turn() {
        let h = HostId::new("host-a");
        let pane = Item::new(
            ItemId::on_host(EntityKind::Pane, &h, "tmux/%3"),
            "%3",
            h.clone(),
            Profile::Personal,
            Detail::Pane {
                cwd: None,
                command: Some("claude".into()),
            },
        );
        let s = Statuses::fold(&[ev(0, "%3", Signal::Working), ev(600, "%3", Signal::Tool)]);
        let mut items = vec![pane];
        add_agents(&mut items, &h, &s, 600 + 1300, Timeouts::default());
        assert_eq!(items[1].state, Some(tde_core::State::Stalled));
        assert_eq!(items[1].changed_at, Some(600), "since its last output");
    }

    #[test]
    fn only_a_marked_pane_still_running_tde_is_a_nav_to_close() {
        let exe = "/path/to/bin/tde";
        let list = "%0\t1\tzsh\t\n\
                    %1\t1\ttde\t/path/to/bin/tde --config /path/to/c.yaml nav\n\
                    %2\t\ttde\t/path/to/bin/tde --config /path/to/c.yaml nav\n\
                    %3\t\tsleep\t\n\
                    %4\t1\ttde\t\n";
        // %4: a shell (empty start command) running a hand-started nav, with a mark
        // an older tde left: never closed.
        assert_eq!(nav_panes(list, exe), ["%1"]);
    }
}
