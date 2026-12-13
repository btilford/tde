//! `tde observe <target>`: logs and metrics of a service in a pane (decision P7).
//!
//! The sources come from one probe of the host ([`tde_adapters::observe`]) and from
//! `observe.sources` in the config. The picker shows the command the selected source
//! opens; `⏎` opens it in a pane beside this one, `t` in a new tab, `y` copies it and
//! `e` edits it first. `--print` prints the first source's command and opens nothing.
//! tde writes the command and keeps nothing (principle 7).

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use tde_adapters::observe::{FAKE_PROBE, Found, discover, parse};
use tde_adapters::{BoundedRunner, LocalHost, SystemRunner};
use tde_core::layout::Side;
use tde_core::observe::{Source, check_word};
use tde_core::{Config, Profile, SignalKind};
use tde_tui::Look;
use tde_tui::observe::{Observe, Place, Probe};

use crate::split::{self, Panes as _, Split};

#[derive(Debug, Args)]
pub struct ObserveArgs {
    /// The service to observe, as a unit, a container or a compose service names it,
    /// for example `api`.
    #[arg(value_name = "TARGET")]
    target: String,
    /// The host it runs on, as ssh names it (an alias from ~/.ssh/config, or
    /// user@host). Default: this machine.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// Only the sources of logs.
    #[arg(long, conflicts_with = "metrics")]
    logs: bool,
    /// Only the sources of metrics.
    #[arg(long)]
    metrics: bool,
    /// Print the first source's command and exit: open nothing, show no picker.
    #[arg(long)]
    print: bool,
    /// Use the built-in sample host instead of asking a real one.
    #[arg(long)]
    fake: bool,
    /// With --fake: the sample host does not answer, for the empty state.
    #[arg(long, requires = "fake", hide = true)]
    down: bool,
    /// How many colors the terminal draws: 16, 256 or truecolor. Default: guessed
    /// from COLORTERM and TERM.
    #[arg(long, value_enum, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
}

/// How long the probe may take, ssh's connect included: then the host is down.
const PROBE_BUDGET: Duration = Duration::from_secs(8);

/// The picker's own deadline, a little past the probe's, for a probe that the
/// runner could not stop.
const PROBE_DEADLINE: Duration = Duration::from_secs(10);

/// The tmux pane option on a pane `tde observe` opened. Not one of the chrome marks
/// ([`tde_core::marks`]): the pane runs the user's tool, and is the user's work.
const MARK: &str = "@tde-observe";

/// The program every opened command runs in: POSIX sh, never the user's login
/// shell, whose quoting may differ (fish).
fn pane_argv(command: &str) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()]
}

/// What the sample host says: its sources, or that it is down.
fn fake_probe(host: Option<&str>, target: &str, down: bool) -> Found {
    if down {
        let name = host.unwrap_or("localhost");
        return Found::Down(format!(
            "ssh: connect to host {name} port 22: No route to host"
        ));
    }
    parse(FAKE_PROBE, host, target)
}

fn to_probe(found: Found) -> Probe {
    match found {
        Found::Up { sources, adapters } => Ok((sources, adapters)),
        Found::Down(why) => Err(why),
    }
}

/// The sources `--print` chooses from, logs first: what the probe found, then the
/// config's, kept to the target's word and the kind asked for.
fn printable_sources(
    found: &Found,
    own: &[Source],
    target: &str,
    kind: Option<SignalKind>,
) -> Vec<Source> {
    let probed: &[Source] = match found {
        Found::Up { sources, .. } => sources,
        Found::Down(_) => &[],
    };
    let mut out: Vec<Source> = probed
        .iter()
        .chain(own)
        .filter(|s| kind.is_none_or(|k| s.kind == k))
        .filter(|s| s.matches(target))
        .cloned()
        .collect();
    out.sort_by_key(|s| s.kind);
    out
}

/// `--print`'s answer when there is no source: board SurfEmpty's words.
fn empty_message(found: &Found, target: &str, host: Option<&str>) -> String {
    let name = host.unwrap_or("this machine");
    match found {
        Found::Down(why) => {
            format!("{name} is down: {why}\nSources need the host, and tde keeps no list of them.")
        }
        Found::Up { adapters, .. } if adapters.is_empty() => format!(
            "No sources for \"{target}\": nothing answered on {name} (no systemd units, no containers)."
        ),
        Found::Up { adapters, .. } => format!(
            "No sources for \"{target}\": no adapter knows a service by that name on {name} ({}).",
            adapters.join(", ")
        ),
    }
}

/// Open `command` in a pane beside this one: half the window, to the right.
fn open_beside(command: &str) -> Result<String, String> {
    let env = tde_adapters::mux::Env::from_process();
    let (here, window) = match split::here("tde observe", &env, None) {
        Ok(Ok(h)) => h,
        Ok(Err(_)) => {
            return Err("not inside tmux or Rex: y copies the command".to_owned());
        }
        Err(e) => return Err(format!("{e:#}")),
    };
    let cols = here.window_size(&window).map_or(80, |(c, _)| c);
    let at = Split {
        side: Side::Right,
        size: (cols / 2).max(20),
        detached: false,
    };
    here.open(&window, at, &pane_argv(command), MARK, "1")
        .map(|pane| format!("opened in {pane}"))
        .map_err(|e| format!("{e:#}"))
}

/// Open `command` in a new tab: a tmux window, a Rex block, in the session tde runs
/// in.
fn open_tab(config: &Config, command: &str) -> Result<String, String> {
    let env = tde_adapters::mux::Env::from_process();
    let Some(kind) = tde_adapters::mux::detect(&env, config.default_mux.kind(), &SystemRunner)
    else {
        return Err("not inside a multiplexer: y copies the command".to_owned());
    };
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()
        .map_err(|e| e.to_string())?;
    let mux = tde_adapters::mux::local(kind, SystemRunner, host, Profile::Personal, env);
    let session = mux.current().ok().flatten();
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|_| ".".to_owned());
    mux.open_pane(session.as_ref(), &cwd, &pane_argv(command))
        .map(|pane| format!("opened in {pane}"))
        .map_err(|e| e.to_string())
}

pub fn run(config_path: &Path, args: &ObserveArgs) -> Result<ExitCode> {
    if let Err(e) = check_word("target", &args.target) {
        eprintln!("tde observe: {e}");
        return Ok(ExitCode::FAILURE);
    }
    if let Some(h) = &args.host
        && let Err(e) = check_word("host", h)
    {
        eprintln!("tde observe: {e}");
        return Ok(ExitCode::FAILURE);
    }
    // The config's own sources count with the sample too: they need no host.
    let config = Config::load_from(config_path)?;
    let kind = if args.logs {
        Some(SignalKind::Logs)
    } else if args.metrics {
        Some(SignalKind::Metrics)
    } else {
        None
    };
    let host = args.host.clone();
    let target = args.target.clone();
    let own = config.observe.sources_for(&target, host.as_deref());
    let (fake, down) = (args.fake, args.down);
    let probe = move || -> Found {
        if fake {
            fake_probe(host.as_deref(), &target, down)
        } else {
            discover(
                &BoundedRunner::within(PROBE_BUDGET),
                host.as_deref(),
                &target,
            )
        }
    };

    if args.print {
        let found = probe();
        let sources = printable_sources(&found, &own, &args.target, kind);
        if let Found::Down(why) = &found
            && !sources.is_empty()
        {
            let name = args.host.as_deref().unwrap_or("this machine");
            eprintln!("tde observe: {name} is down ({why}); printing your own source");
        }
        return Ok(match sources.first() {
            Some(s) => {
                crate::emit(&format!("{}\n", s.command))?;
                ExitCode::SUCCESS
            }
            None => {
                eprintln!(
                    "tde observe: {}",
                    empty_message(&found, &args.target, args.host.as_deref())
                );
                ExitCode::FAILURE
            }
        });
    }

    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!(
            "tde observe: needs a terminal (stdin and stdout must be a tty); --print prints the command"
        );
        return Ok(ExitCode::FAILURE);
    }
    let look = Look::new(
        crate::terminal_theme(&config, args.colors),
        crate::terminal_glyphs(&config, args.colors),
    );
    let picker = Observe::new(&args.target, args.host.as_deref(), kind, own);
    let mut opened = None;
    let mut open = |place: Place, command: &str| -> Result<String, String> {
        if fake {
            opened = Some((place, command.to_owned()));
            return Ok("sample: not opened".to_owned());
        }
        match place {
            Place::Beside => open_beside(command),
            Place::Tab => open_tab(&config, command),
        }
    };
    tde_tui::run_observe(
        picker,
        &look,
        move || to_probe(probe()),
        PROBE_DEADLINE,
        &mut open,
    )?;
    if let Some((place, command)) = opened {
        let to = match place {
            Place::Beside => "a pane beside",
            Place::Tab => "a new tab",
        };
        println!("tde observe --fake: would open in {to}: {command}");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_core::observe::journald;

    #[test]
    fn opened_commands_run_in_posix_sh_as_argv() {
        assert_eq!(pane_argv("a | b"), ["sh", "-c", "a | b"]);
    }

    #[test]
    fn print_picks_logs_first_and_keeps_the_kind() {
        let found = fake_probe(Some("my-host"), "api", false);
        let all = printable_sources(&found, &[], "api", None);
        assert!(
            all[0]
                .command
                .starts_with("ssh my-host journalctl -u api.service"),
            "{all:?}"
        );
        let metrics = printable_sources(&found, &[], "api", Some(SignalKind::Metrics));
        assert_eq!(metrics.len(), 1);
        assert!(metrics[0].command.contains("vd -f json"));
    }

    #[test]
    fn a_down_host_prints_only_the_config_s_sources() {
        let found = fake_probe(Some("my-host"), "api", true);
        let own = vec![journald(Some("my-host"), "api.service")];
        assert_eq!(printable_sources(&found, &own, "api", None).len(), 1);
        assert!(printable_sources(&found, &[], "api", None).is_empty());
        assert!(empty_message(&found, "api", Some("my-host")).starts_with("my-host is down: ssh:"));
    }

    #[test]
    fn no_source_names_the_adapters_asked() {
        let found = fake_probe(Some("my-host"), "thing", false);
        assert!(printable_sources(&found, &[], "thing", None).is_empty());
        assert_eq!(
            empty_message(&found, "thing", Some("my-host")),
            "No sources for \"thing\": no adapter knows a service by that name on my-host \
             (journald, docker, coolify)."
        );
    }
}
