//! `tde observe <target>`: logs and metrics of a service in a pane (decision P7).
//!
//! The sources come from one probe of the host ([`tde_adapters::observe`]) and from
//! `observe.sources` in the config. The picker shows the command the selected source
//! opens; `⏎` opens it in a pane beside this one, `t` in a new tab, `y` copies it and
//! `e` edits it first. `--print` prints one source's command (the first, or the one
//! `--source` picks) and opens nothing. tde writes the command, and keeps no log
//! line or metric (principle 7): only the names the last probe of a host found
//! ([`tde_store::observe`], one list per host, the target picking from it), so a
//! down host still shows its last list, greyed. `--fresh` forgets the host's list
//! and shows none.
//!
//! Every command is a POSIX shell line, run with `sh`: on Windows, which has no
//! `sh`, `tde observe` says so and stops, except with the sample (`--fake`).

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use tde_adapters::observe::{FAKE_PROBE, Found, parse, read, up};
use tde_adapters::{BoundedRunner, Cancel, CancelOnDrop, LocalHost, SystemRunner};
use tde_core::layout::Side;
use tde_core::observe::{Source, THIS_MACHINE, Viewer, ago, check_word};
use tde_core::text::clean_line;
use tde_core::{Config, Profile, SignalKind};
use tde_store::observe as kept;
use tde_tui::Look;
use tde_tui::observe::{Observe, ObserveKeys, Place};

use crate::split::{self, Panes as _, Split};

#[derive(Debug, Args)]
pub struct ObserveArgs {
    /// The service to observe, as a unit, a container or a compose service names it,
    /// for example `api`. It matches a name that starts with it, or a part of one
    /// after `-`, `_`, `.` or `@`: `api` finds `api.service` and `api-gateway`,
    /// not `rapid.service`. Without one, tde observe asks for it on the terminal
    /// (what `prefix a o` runs).
    #[arg(value_name = "TARGET")]
    target: Option<String>,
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
    /// Print one source's command and exit: open nothing, show no picker. The
    /// first, logs first; with more than one, stderr lists them all, numbered.
    #[arg(long)]
    print: bool,
    /// With --print: which source, by its number in that list (1 is the first) or
    /// by words of its row, as the picker's search reads them (`coolify`,
    /// `traefik`).
    #[arg(long, value_name = "N|WORDS", requires = "print")]
    source: Option<String>,
    /// Use the built-in sample host instead of asking a real one.
    #[arg(long)]
    fake: bool,
    /// Forget the last list kept for this host, and show none if the host is
    /// down. tde keeps a host's last list of sources (names only, never a
    /// log or a metric) so a down host still shows them, greyed.
    #[arg(long)]
    fresh: bool,
    /// The phone's layout: one column, rows to tap and a button to open, the
    /// search line typing from the start.
    #[arg(long, conflicts_with = "print")]
    full: bool,
    /// With --fake: the sample host does not answer, for the empty state. Its last
    /// list is from 2h ago, or none with --fresh.
    #[arg(long, requires = "fake", hide = true)]
    down: bool,
    /// Start on this environment's providers (`observe.providers`' `env`), and
    /// those that name none; `E` steps to the others. With --print, only these.
    #[arg(long, value_name = "ENV")]
    env: Option<String>,
    /// The GCP project the `gcp` providers read, over their `project`. Other
    /// kinds name theirs in the config (`tenant`, `workspace`, `account`).
    #[arg(long, value_name = "PROJECT")]
    project: Option<String>,
    /// How many colors the terminal draws: 256 (the minimum) or truecolor. At 256 a
    /// `#rrggbb` theme color is sent as the nearest palette slot; at truecolor as it
    /// is. Default: asked of tmux inside tmux, else guessed from COLORTERM.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
    colors: Option<crate::ColorsArg>,
}

/// How long the probe may take, ssh's connect included and the remote commands
/// too: past it the runner kills ssh (and what it started) and the host is down.
const PROBE_BUDGET: Duration = Duration::from_secs(8);

/// The picker's own deadline, a little past the probe's, for a probe that the
/// runner could not stop.
const PROBE_DEADLINE: Duration = Duration::from_secs(10);

/// The tmux pane option on a pane `tde observe` opened. Not one of the chrome marks
/// ([`tde_core::marks`]): the pane runs the user's tool, and is the user's work.
const MARK: &str = "@tde-observe";

/// The program every opened command runs in: POSIX sh, never the user's login
/// shell, whose quoting may differ (fish). Not on Windows: [`run`] stops first.
fn pane_argv(command: &str) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()]
}

/// Where the netdata rows go: visidata when `vd` is installed here, else a plain
/// table. The sample always says visidata, so its captures do not depend on the
/// machine.
fn viewer(fake: bool) -> Viewer {
    if fake || tde_adapters::runner::on_path("vd") {
        Viewer::Visidata
    } else {
        Viewer::Plain
    }
}

/// How to get `program`, for a row that needs it.
fn install_hint(program: &str) -> &'static str {
    tde_core::observe::ProviderKind::ALL
        .into_iter()
        .find(|k| k.program() == program)
        .map_or(
            if program == "xdg-open" {
                "install xdg-utils"
            } else {
                "install it"
            },
            |k| k.install_hint(),
        )
}

/// Mark each source whose program is not in `path` (`PATH`), with how to get it:
/// the picker greys it and says so instead of opening a pane that fails.
fn mark_missing(sources: &mut [Source], path: Option<&std::ffi::OsStr>) {
    for s in sources {
        if let Some(program) = &s.needs
            && tde_adapters::runner::find_on_path(program, path).is_none()
        {
            s.missing = Some(format!(
                "{program} is not on PATH: {}",
                install_hint(program)
            ));
        }
    }
}

/// [`mark_missing`] on what the probe found.
fn marked(mut found: Found) -> Found {
    let path = std::env::var_os("PATH");
    match &mut found {
        Found::Up { sources, .. } | Found::Last { sources, .. } => {
            mark_missing(sources, path.as_deref());
        }
        Found::Down(_) | Found::Unread { .. } => {}
    }
    found
}

/// Open `url` in the browser on this machine, detached: no shell, the URL one
/// argument, and only an http(s) URL
/// ([`tde_core::observe::provider::open_url_argv`] refuses any other).
fn open_browser(url: &str) -> Result<String, String> {
    let argv = tde_core::observe::provider::open_url_argv(url)?;
    let Some((program, args)) = argv.split_first() else {
        return Err("no browser opener".to_owned());
    };
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| "opened in the browser".to_owned())
        .map_err(|e| format!("{program}: {e}"))
}

/// The hosted providers' sources for `target`, every environment's (the picker
/// starts on `--env`, `E` steps to the others, `--print` keeps one), and the
/// environments they name. `sample` adds the sample providers, so the tapes show
/// them. They run on this machine, whatever `--host` is.
fn hosted(
    observe: &tde_core::ObserveConfig,
    sample: bool,
    target: &str,
    project: Option<&str>,
    viewer: Viewer,
) -> Result<(Vec<Source>, Vec<String>), String> {
    let mut providers = observe.resolved_providers();
    if sample {
        providers.extend(tde_core::observe::provider::sample());
    }
    let envs = tde_core::observe::provider::envs(&providers);
    let sources = tde_core::ObserveConfig {
        providers,
        ..tde_core::ObserveConfig::default()
    }
    .provider_sources(target, project, viewer)?;
    Ok((sources, envs))
}

/// How old the sample host's last list is when it is down.
const FAKE_AGE: i64 = 2 * 3600;

/// What the sample host says: its sources, or that it is down, with its last list
/// from [`FAKE_AGE`] ago unless `fresh`. The sample never reads or writes the
/// state directory.
fn fake_probe(host: Option<&str>, target: &str, down: bool, fresh: bool) -> Found {
    if down {
        let name = host.unwrap_or(tde_core::observe::LOCAL_HOST);
        let why = format!("ssh: connect to host {name} port 22: No route to host");
        if fresh {
            return Found::Down(why);
        }
        let (found, _) = read(FAKE_PROBE);
        let (sources, _) = found.sources(host, target, Viewer::Visidata);
        return Found::Last {
            why,
            sources,
            age: FAKE_AGE,
        };
    }
    parse(FAKE_PROBE, host, target, Viewer::Visidata)
}

/// Where the last lists are kept, and whether to read them: a down host shows the
/// one kept for it, kept to the target as it is shown. Built once, shared by every
/// try of the probe.
#[derive(Debug, Clone)]
struct Last {
    /// The state directory; `None` when there is none (no home).
    dir: Option<std::path::PathBuf>,
    /// `--fresh`: no last list is shown this run.
    fresh: bool,
}

impl Last {
    /// Ask the host, keep what it found, and on failure stand in the last list.
    /// A list is a convenience, never what the picker needs to work, but one that
    /// cannot be kept or read is said: kept on the answer's note (the footer, or
    /// stderr), unread in the down state.
    ///
    /// A probe whose docker failed (`problems`) is kept with the containers of the
    /// list before it, so a docker hiccup does not wipe them from the list a down
    /// host shows later.
    fn probe(
        &self,
        runner: &dyn tde_adapters::Runner,
        host: Option<&str>,
        target: &str,
        viewer: Viewer,
    ) -> Found {
        match tde_adapters::observe::probe(runner, host) {
            Ok((found, problems)) => {
                let note = self.dir.as_deref().and_then(|dir| {
                    let before = if problems.is_empty() {
                        None
                    } else {
                        kept::load(dir, host).ok().flatten()
                    };
                    let keep = match before {
                        Some((before, _)) => found.clone().with_containers_of(before),
                        None => found.clone(),
                    };
                    kept::save(dir, host, &keep, crate::unix_now())
                        .err()
                        .map(|e| {
                            clean_line(&format!(
                                "the list could not be kept for when the host is down: {e}"
                            ))
                        })
                });
                let mut answer = up(&found, problems, host, target, viewer);
                if let Found::Up { note: n, .. } = &mut answer {
                    *n = note;
                }
                answer
            }
            Err(why) => {
                let Some(dir) = self.dir.as_deref().filter(|_| !self.fresh) else {
                    return Found::Down(why);
                };
                match kept::load(dir, host) {
                    Ok(Some((found, at))) => Found::Last {
                        why,
                        sources: found.sources(host, target, viewer).0,
                        age: tde_core::observe::age(crate::unix_now(), at),
                    },
                    Ok(None) => Found::Down(why),
                    Err(e) => Found::Unread {
                        why,
                        error: clean_line(&e.to_string()),
                    },
                }
            }
        }
    }
}

/// The sources `--print` chooses from, logs first: what the probe found, then the
/// config's, kept to the target's word and the kind asked for. A down host's last
/// list comes after the config's, which need no host.
fn printable_sources(
    found: &Found,
    own: &[Source],
    target: &str,
    kind: Option<SignalKind>,
) -> Vec<Source> {
    let (before, after): (&[Source], &[Source]) = match found {
        Found::Up { sources, .. } => (sources, &[]),
        Found::Down(_) | Found::Unread { .. } => (&[], &[]),
        Found::Last { sources, .. } => (&[], sources),
    };
    let mut out: Vec<Source> = before
        .iter()
        .chain(own)
        .chain(after)
        .filter(|s| kind.is_none_or(|k| s.kind == k))
        .filter(|s| s.matches(target))
        .cloned()
        .collect();
    out.sort_by_key(|s| s.kind);
    out
}

/// The source `--source` names among `sources`: a number from 1, or the first
/// whose row matches the words. `None` picks the first.
fn pick<'a>(sources: &'a [Source], which: Option<&str>) -> Result<Option<&'a Source>, String> {
    let Some(which) = which else {
        return Ok(sources.first());
    };
    if let Ok(n) = which.trim().parse::<usize>() {
        return match n.checked_sub(1).and_then(|i| sources.get(i)) {
            Some(s) => Ok(Some(s)),
            None => Err(format!(
                "--source {n}: there are {} sources (1 to {})",
                sources.len(),
                sources.len()
            )),
        };
    }
    sources
        .iter()
        .find(|s| s.matches(which))
        .map(Some)
        .ok_or_else(|| format!("--source {which:?}: no source's row matches it"))
}

/// One numbered line per source, as `--print` lists them on stderr.
fn listing(sources: &[Source]) -> String {
    sources
        .iter()
        .enumerate()
        .map(|(i, s)| {
            format!(
                "  {:>2}  {} {} {}\n",
                i + 1,
                s.kind.word(),
                s.origin.name(),
                clean_line(&s.label)
            )
        })
        .collect()
}

/// `--print`'s answer when there is no source: board SurfEmpty's words, and what
/// failed on the way.
fn empty_message(found: &Found, target: &str, host: Option<&str>) -> String {
    let name = host.unwrap_or(THIS_MACHINE);
    match found {
        Found::Down(why) => format!(
            "{name} is down: {}\nSources need the host, and there is no earlier list of them.",
            clean_line(why)
        ),
        Found::Last { why, age, .. } => format!(
            "{name} is down: {}\nThe last list, from {}, has no source for \"{target}\".",
            clean_line(why),
            ago(*age)
        ),
        Found::Unread { why, error } => format!(
            "{name} is down: {}\nSources need the host, and the last list could not be read: {}",
            clean_line(why),
            clean_line(error)
        ),
        Found::Up {
            adapters, problems, ..
        } => {
            let mut out = if adapters.is_empty() && !problems.is_empty() {
                format!("No sources for \"{target}\": nothing answered on {name}.")
            } else if adapters.is_empty() {
                format!(
                    "No sources for \"{target}\": nothing answered on {name} (no systemd units, no containers)."
                )
            } else {
                format!(
                    "No sources for \"{target}\": no adapter knows a service by that name on {name} ({}).",
                    adapters.join(", ")
                )
            };
            for p in problems {
                out.push_str(&format!("\n{}", clean_line(p)));
            }
            out
        }
    }
}

/// Open `command` in a pane beside this one: half the window, to the right. Says
/// why it could not, never prints: the picker holds the screen.
fn open_beside(command: &str) -> Result<String, String> {
    let env = tde_adapters::mux::Env::from_process();
    let (here, window) = match split::find_here(&env, None) {
        Ok(Ok(h)) => h,
        Ok(Err(why)) => return Err(format!("{why}: y copies the command")),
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

/// Open `command` in a new tab (a tmux window, a Rex tab) in the session tde runs
/// in, and bring it to the front: tmux's new window is current already, Rex opens
/// its tab in the background until switched to.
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
    let pane = mux
        .open_pane(session.as_ref(), &cwd, &pane_argv(command))
        .map_err(|e| e.to_string())?;
    mux.switch(&pane)
        .map(|_| format!("opened in {pane}"))
        .map_err(|e| format!("opened in {pane}, but {e}"))
}

/// The target, asked for on the terminal when the command line gives none (the
/// `prefix a o` bind runs `tde observe` bare). `None` when nothing is typed: the
/// user changed their mind.
fn ask_target() -> Result<Option<String>> {
    eprint!("observe which service? ");
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let line = line.trim();
    Ok((!line.is_empty()).then(|| line.to_owned()))
}

pub fn run(config_path: &Path, args: &ObserveArgs) -> Result<ExitCode> {
    if cfg!(windows) && !args.fake {
        eprintln!(
            "tde observe: needs a POSIX shell (sh) on this machine, to probe and to run \
             the commands it writes; Windows has none"
        );
        return Ok(ExitCode::FAILURE);
    }
    let target = match &args.target {
        Some(t) => t.clone(),
        // With --print, or off a terminal, there is no one to ask.
        None if args.print || !(io::stdin().is_terminal() && io::stderr().is_terminal()) => {
            eprintln!("tde observe: give a TARGET, the service to observe (for example `api`)");
            return Ok(ExitCode::FAILURE);
        }
        None => match ask_target()? {
            Some(t) => t,
            None => return Ok(ExitCode::SUCCESS),
        },
    };
    if let Err(e) = check_word("target", &target) {
        eprintln!("tde observe: {e}");
        return Ok(ExitCode::FAILURE);
    }
    for (what, v) in [
        ("host", &args.host),
        ("--env", &args.env),
        ("--project", &args.project),
    ] {
        if let Some(v) = v
            && let Err(e) = check_word(what, v)
        {
            eprintln!("tde observe: {e}");
            return Ok(ExitCode::FAILURE);
        }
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
    // A configured host name reaches ssh as its `ssh:` target; the name a person typed
    // still picks the sources that name it.
    let host = args
        .host
        .as_deref()
        .map(|h| tde_core::hosts::ssh_target(&config.hosts, h).to_owned());
    let mut own = config.observe.sources_for(&target, args.host.as_deref());
    let (hosted, envs) = match hosted(
        &config.observe,
        args.fake && !args.print,
        &target,
        args.project.as_deref(),
        viewer(args.fake),
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("tde observe: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    own.extend(hosted);
    if let Some(e) = &args.env
        && !envs.contains(e)
    {
        eprintln!("tde observe: --env {e}: no provider in observe.providers names it");
    }
    if args.project.is_some()
        && !own.iter().any(|s| {
            s.origin == tde_core::observe::Origin::Provider(tde_core::observe::ProviderKind::Gcp)
        })
    {
        eprintln!("tde observe: --project: no gcp provider in observe.providers reads it");
    }
    if !args.fake {
        mark_missing(&mut own, std::env::var_os("PATH").as_deref());
    }
    let keys = ObserveKeys::from_config(&config.keys)
        .map_err(|e| anyhow::anyhow!("{}: keys.observe: {e}", config_path.display()))?;
    let (fake, down, fresh) = (args.fake, args.down, args.fresh);
    let viewer = viewer(fake);
    let last = Last {
        dir: if fake {
            None
        } else {
            tde_store::state_dir().ok()
        },
        fresh,
    };
    if fresh
        && let Some(dir) = &last.dir
        && let Err(e) = kept::forget(dir, host.as_deref())
    {
        eprintln!("tde observe: --fresh: {e}");
    }
    // Stops the probe's ssh on every way out of here, so quitting while a slow
    // host is asked leaves nothing running.
    let cancel = Cancel::new();
    let _stop = CancelOnDrop(cancel.clone());
    let shown = target.clone();
    let probe = move || -> Found {
        if fake {
            fake_probe(host.as_deref(), &target, down, fresh)
        } else {
            marked(last.probe(
                &BoundedRunner::within(PROBE_BUDGET).cancelled_by(cancel.clone()),
                host.as_deref(),
                &target,
                viewer,
            ))
        }
    };

    if args.print {
        // The picker starts on --env and steps to the others; --print keeps it.
        own.retain(|s| s.in_env(args.env.as_deref()));
        let found = probe();
        let sources = printable_sources(&found, &own, &shown, kind);
        let chosen = match pick(&sources, args.source.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tde observe: {e}\n{}", listing(&sources).trim_end());
                return Ok(ExitCode::FAILURE);
            }
        };
        let name = args.host.as_deref().unwrap_or(THIS_MACHINE);
        match (&found, chosen) {
            (Found::Up { note: Some(n), .. }, _) => eprintln!("tde observe: {}", clean_line(n)),
            (Found::Down(why), Some(_)) => eprintln!(
                "tde observe: {name} is down ({}); printing your own source",
                clean_line(why)
            ),
            (Found::Unread { why, error }, Some(_)) => eprintln!(
                "tde observe: {name} is down ({}), and the last list could not be read ({}); \
                 printing your own source",
                clean_line(why),
                clean_line(error)
            ),
            (Found::Last { why, age, sources }, Some(s)) => {
                let from = if sources.iter().any(|l| l == s) {
                    format!("from the last list, {}", ago(*age))
                } else {
                    "your own source".to_owned()
                };
                eprintln!(
                    "tde observe: {name} is down ({}); printing {from}",
                    clean_line(why)
                );
            }
            _ => {}
        }
        if sources.len() > 1 && args.source.is_none() {
            eprintln!(
                "tde observe: {} sources; printed the first, --source N prints another:\n{}",
                sources.len(),
                listing(&sources).trim_end()
            );
        }
        return Ok(match chosen {
            // Probe names are already filtered; this also covers a config source,
            // so `--print` never writes a control character to the terminal.
            Some(s) if !tde_core::text::is_clean(&s.command) => {
                eprintln!(
                    "tde observe: the command has a control character or bidi mark; not printing it: {}",
                    tde_core::text::clean_line(&s.command)
                );
                ExitCode::FAILURE
            }
            Some(s) => {
                crate::emit(&format!("{}\n", s.command))?;
                ExitCode::SUCCESS
            }
            None => {
                eprintln!(
                    "tde observe: {}",
                    empty_message(&found, &shown, args.host.as_deref())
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
    let depth = crate::depth::init(args.colors);
    let look = Look::new(
        crate::terminal_theme(&config, depth),
        crate::terminal_glyphs(&config, depth),
    );
    let picker = Observe::new(&shown, args.host.as_deref(), kind, own)
        .with_keys(keys)
        .with_full(args.full)
        .with_envs(envs, args.env.as_deref());
    let mut opened = None;
    let mut open = |place: Place, command: &str| -> Result<String, String> {
        if fake {
            opened = Some((place, command.to_owned()));
            return Ok("sample: not opened".to_owned());
        }
        match place {
            Place::Beside => open_beside(command),
            Place::Tab => open_tab(&config, command),
            Place::Browser => open_browser(command),
        }
    };
    tde_tui::run_observe(picker, &look, probe, PROBE_DEADLINE, &mut open)?;
    if let Some((place, command)) = opened {
        let to = match place {
            Place::Beside => "a pane beside",
            Place::Tab => "a new tab",
            Place::Browser => "the browser",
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
        let found = fake_probe(Some("my-host"), "api", false, false);
        let all = printable_sources(&found, &[], "api", None);
        assert!(
            all[0]
                .command
                .starts_with("ssh -- my-host 'journalctl -u api.service"),
            "{all:?}"
        );
        let metrics = printable_sources(&found, &[], "api", Some(SignalKind::Metrics));
        assert_eq!(
            metrics.len(),
            3,
            "netdata's values and dashboard, then traefik's request rate"
        );
        assert!(metrics[0].command.ends_with("| vd -f jsonl"));
        assert_eq!(metrics[1].url.as_deref(), Some("http://my-host:19999/"));
        assert!(metrics[2].command.ends_with("| vd -f jsonl"));
        assert!(metrics[2].label.starts_with("request rate"), "{metrics:?}");
    }

    #[test]
    fn a_down_host_prints_only_the_config_s_sources() {
        let found = fake_probe(Some("my-host"), "api", true, true);
        let own = vec![journald(Some("my-host"), "api.service")];
        assert_eq!(printable_sources(&found, &own, "api", None).len(), 1);
        assert!(printable_sources(&found, &[], "api", None).is_empty());
        assert!(empty_message(&found, "api", Some("my-host")).starts_with("my-host is down: ssh:"));
    }

    #[test]
    fn a_down_host_s_last_list_prints_after_the_config_s_sources() {
        let found = fake_probe(Some("my-host"), "api", true, false);
        let Found::Last {
            age, ref sources, ..
        } = found
        else {
            panic!("a last list: {found:?}");
        };
        assert_eq!(age, FAKE_AGE);
        assert!(!sources.is_empty());
        let own = vec![journald(Some("my-host"), "api-own.service")];
        let all = printable_sources(&found, &own, "api", None);
        assert_eq!(all[0].label, "api-own.service, follow", "{all:?}");
        assert_eq!(all.len(), 7, "own, then the last list: {all:?}");
        assert_eq!(
            empty_message(&found, "thing", Some("my-host")),
            "my-host is down: ssh: connect to host my-host port 22: No route to host\n\
             The last list, from 2h ago, has no source for \"thing\"."
        );
    }

    /// The kept list end to end, with a runner that answers once and then fails:
    /// the second probe stands in the first's list, aged; `--fresh` shows none.
    #[test]
    fn a_kept_list_stands_in_for_a_down_host() {
        use tde_adapters::{CommandOutput, FixtureRunner};
        let dir = std::env::temp_dir().join(format!("tde-cli-observe-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (program, args) = tde_adapters::observe::probe_argv(Some("my-host"));
        let line = format!("{program} {}", args.join(" "));
        let ok = FixtureRunner::new().with(&line, CommandOutput::ok(FAKE_PROBE));
        let down = FixtureRunner::new().with(
            &line,
            CommandOutput {
                code: Some(255),
                stdout: String::new(),
                stderr: "ssh: connect to host my-host port 22: No route to host\n".to_owned(),
            },
        );
        let last = Last {
            dir: Some(dir.clone()),
            fresh: false,
        };
        // Nothing kept yet: plainly down.
        assert!(matches!(
            last.probe(&down, Some("my-host"), "api", Viewer::Plain),
            Found::Down(_)
        ));
        let Found::Up { sources: then, .. } =
            last.probe(&ok, Some("my-host"), "api", Viewer::Plain)
        else {
            panic!("up");
        };
        let Found::Last { sources, age, why } =
            last.probe(&down, Some("my-host"), "api", Viewer::Plain)
        else {
            panic!("the last list");
        };
        assert_eq!(sources, then, "rebuilt the same");
        assert!((0..60).contains(&age), "{age}");
        assert!(why.contains("No route to host"), "{why}");
        // The list is the host's: another target picks from it, and finds
        // nothing of its own in it. --fresh shows none.
        let Found::Last { sources: web, .. } =
            last.probe(&down, Some("my-host"), "web", Viewer::Plain)
        else {
            panic!("the host's list");
        };
        assert!(
            !web.is_empty() && web.iter().all(|s| !s.matches("web")),
            "{web:?}"
        );
        let fresh = Last {
            dir: Some(dir.clone()),
            fresh: true,
        };
        assert!(matches!(
            fresh.probe(&down, Some("my-host"), "api", Viewer::Plain),
            Found::Down(_)
        ));
        // What is kept is names, never a command.
        let kept = std::fs::read_to_string(kept::path_in(&dir, Some("my-host"))).expect("kept");
        assert!(
            kept.contains("\"api.service\"") && !kept.contains("journalctl"),
            "{kept}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A runner whose one answer for the probe of `my-host` is `stdout`, or ssh
    /// failing when `None`.
    fn runner(stdout: Option<&str>) -> tde_adapters::FixtureRunner {
        use tde_adapters::CommandOutput;
        let (program, args) = tde_adapters::observe::probe_argv(Some("my-host"));
        let line = format!("{program} {}", args.join(" "));
        tde_adapters::FixtureRunner::new().with(
            &line,
            match stdout {
                Some(out) => CommandOutput::ok(out),
                None => CommandOutput {
                    code: Some(255),
                    stdout: String::new(),
                    stderr: "ssh: connect to host my-host port 22: No route to host\n".to_owned(),
                },
            },
        )
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tde-cli-observe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A probe whose docker failed keeps the earlier list's containers: a docker
    /// hiccup never wipes them from what a down host shows.
    #[test]
    fn a_degraded_probe_keeps_the_containers_it_could_not_list() {
        let dir = scratch("degraded");
        let last = Last {
            dir: Some(dir.clone()),
            fresh: false,
        };
        let docker_down = "@tde-journald\napi.service loaded active running API\n\
                           @tde-journald-user\n@tde-docker\n\
                           Cannot connect to the Docker daemon at unix:///var/run/docker.sock.\n\
                           @tde-docker-exit 1\n@tde-end\n";
        assert!(matches!(
            last.probe(
                &runner(Some(FAKE_PROBE)),
                Some("my-host"),
                "api",
                Viewer::Plain
            ),
            Found::Up { note: None, .. }
        ));
        let Found::Up { problems, .. } = last.probe(
            &runner(Some(docker_down)),
            Some("my-host"),
            "api",
            Viewer::Plain,
        ) else {
            panic!("up");
        };
        assert_eq!(problems.len(), 1, "{problems:?}");
        let (list, _) = kept::load(&dir, Some("my-host"))
            .expect("read")
            .expect("kept");
        assert_eq!(list.units, ["api.service"], "the new units");
        assert_eq!(list.containers.len(), 3, "the earlier containers: {list:?}");
        assert_eq!(list.traefik_metrics.len(), 1);
        let Found::Last { sources, .. } =
            last.probe(&runner(None), Some("my-host"), "api", Viewer::Plain)
        else {
            panic!("the last list");
        };
        assert!(
            sources.iter().any(|s| s.label == "api-app container (api)"),
            "{sources:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A list that cannot be read is said in the down state, not taken for none;
    /// one that cannot be kept is said on the answer's note.
    #[test]
    fn a_list_that_cannot_be_read_or_kept_is_said() {
        let dir = scratch("unread");
        let last = Last {
            dir: Some(dir.clone()),
            fresh: false,
        };
        std::fs::create_dir_all(dir.join(kept::DIR)).expect("dir");
        std::fs::write(kept::path_in(&dir, Some("my-host")), "{ not json\u{1b}[2J").expect("write");
        let found = last.probe(&runner(None), Some("my-host"), "api", Viewer::Plain);
        let Found::Unread { ref why, ref error } = found else {
            panic!("unread: {found:?}");
        };
        assert!(why.contains("No route to host"), "{why}");
        assert!(error.contains("not a list of tde observe"), "{error}");
        assert!(tde_core::text::is_clean(error), "{error:?}");
        assert!(
            empty_message(&found, "api", Some("my-host"))
                .contains("the last list could not be read"),
            "{}",
            empty_message(&found, "api", Some("my-host"))
        );
        // A state directory that is a file: nothing can be kept, and the answer
        // says so once.
        let file = dir.join("a-file");
        std::fs::write(&file, "").expect("write");
        let blocked = Last {
            dir: Some(file),
            fresh: false,
        };
        let Found::Up {
            note: Some(note), ..
        } = blocked.probe(
            &runner(Some(FAKE_PROBE)),
            Some("my-host"),
            "api",
            Viewer::Plain,
        )
        else {
            panic!("up with a note");
        };
        assert!(note.starts_with("the list could not be kept"), "{note}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edited time: the oldest there is, or one in the future, is shown sanely.
    #[test]
    fn an_edited_time_is_never_an_overflow() {
        let dir = scratch("times");
        let last = Last {
            dir: Some(dir.clone()),
            fresh: false,
        };
        let (found, _) = tde_adapters::observe::read(FAKE_PROBE);
        for (at, want) in [
            (i64::MIN, i64::MAX),
            (crate::unix_now() + 86_400, 0),
            (i64::MAX, 0),
        ] {
            kept::save(&dir, Some("my-host"), &found, at).expect("save");
            let Found::Last { age, .. } =
                last.probe(&runner(None), Some("my-host"), "api", Viewer::Plain)
            else {
                panic!("the last list");
            };
            assert_eq!(age, want, "{at}");
        }
        assert_eq!(ago(i64::MAX), "over a year ago");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_source_names_the_adapters_asked() {
        let found = fake_probe(Some("my-host"), "thing", false, false);
        assert!(printable_sources(&found, &[], "thing", None).is_empty());
        assert_eq!(
            empty_message(&found, "thing", Some("my-host")),
            "No sources for \"thing\": no adapter knows a service by that name on my-host \
             (journald, docker, coolify)."
        );
    }

    #[test]
    fn source_picks_by_number_or_by_words() {
        let found = fake_probe(Some("my-host"), "api", false, false);
        let all = printable_sources(&found, &[], "api", None);
        assert_eq!(all.len(), 6, "{all:?}");
        assert_eq!(pick(&all, None).expect("first"), all.first());
        assert_eq!(pick(&all, Some("2")).expect("second"), all.get(1));
        let traefik = pick(&all, Some("traefik")).expect("by words").expect("one");
        assert_eq!(traefik.origin.name(), "traefik");
        assert!(pick(&all, Some("0")).is_err());
        assert!(pick(&all, Some("9")).is_err());
        assert!(pick(&all, Some("nothing-like-it")).is_err());
        let list = listing(&all);
        assert!(
            list.starts_with("   1  logs journald api.service, follow\n"),
            "{list}"
        );
        assert!(
            list.contains("   4  metrics netdata my-host · api values\n"),
            "{list}"
        );
    }

    /// A provider's program missing from `PATH` (a scratch directory of stub
    /// programs, never a real CLI) greys its row and says how to get it.
    #[test]
    fn a_missing_program_is_marked_with_how_to_get_it() {
        let dir = scratch("path");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("curl"), "#!/bin/sh\nexit 1\n").expect("stub");
        let cfg = tde_core::ObserveConfig {
            providers: tde_core::observe::provider::sample(),
            ..tde_core::ObserveConfig::default()
        };
        let mut sources = cfg
            .provider_sources("api", None, Viewer::Plain)
            .expect("sources");
        let path = std::ffi::OsString::from(&dir);
        mark_missing(&mut sources, Some(&path));
        let aws = sources
            .iter()
            .find(|s| s.needs.as_deref() == Some("aws"))
            .expect("cloudwatch");
        assert_eq!(
            aws.missing.as_deref(),
            Some("aws is not on PATH: install the AWS CLI v2 (https://aws.amazon.com/cli/)")
        );
        assert!(
            sources
                .iter()
                .filter(|s| s.needs.as_deref() == Some("curl"))
                .all(|s| s.missing.is_none()),
            "{sources:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Providers print like any source, and never with a key in the command;
    /// `--env` keeps one environment's.
    #[test]
    fn providers_print_after_the_host_s_sources_without_secrets() {
        let found = fake_probe(Some("my-host"), "api", false, false);
        let (mut own, _) = hosted(
            &tde_core::ObserveConfig::default(),
            true,
            "api",
            None,
            Viewer::Plain,
        )
        .expect("sources");
        own.retain(|s| s.in_env(Some("staging")));
        let all = printable_sources(&found, &own, "api", None);
        let dd = pick(&all, Some("datadog staging"))
            .expect("by words")
            .expect("one");
        assert!(dd.command.contains("\"$DD_API_KEY\""), "{}", dd.command);
        assert!(
            all.iter().all(|s| s.env.as_deref() != Some("prod")),
            "--env staging: {all:?}"
        );
    }

    /// `--env prod` starts the picker on prod, and `E` still reaches staging's
    /// rows, then every env's: the sources are built for every env.
    #[test]
    fn env_starts_the_picker_and_e_reaches_the_others() {
        let (own, envs) = hosted(
            &tde_core::ObserveConfig::default(),
            true,
            "api",
            None,
            Viewer::Visidata,
        )
        .expect("sources");
        let mut o = Observe::new("api", Some("my-host"), None, own).with_envs(envs, Some("prod"));
        o.answer(fake_probe(Some("my-host"), "api", false, false));
        let in_env =
            |o: &Observe, env: &str| o.visible().iter().any(|s| s.env.as_deref() == Some(env));
        assert!(in_env(&o, "prod"));
        assert!(!in_env(&o, "staging"));
        o.key(tde_tui::Key::Char('E'));
        assert_eq!(o.env(), Some("staging"));
        assert!(in_env(&o, "staging"), "{:?}", o.visible());
        assert!(!in_env(&o, "prod"));
        o.key(tde_tui::Key::Char('E'));
        assert_eq!(o.env(), None, "all");
        assert!(in_env(&o, "prod") && in_env(&o, "staging"));
    }

    /// `observe.envs` reaches the picker: the provider takes its env's profile.
    #[test]
    fn env_defaults_reach_the_commands() {
        let mut aws = tde_core::observe::ProviderConfig::new(
            "aws",
            tde_core::observe::ProviderKind::Cloudwatch,
        );
        aws.env = Some("prod".to_owned());
        let cfg = tde_core::ObserveConfig {
            providers: vec![aws],
            envs: [(
                "prod".to_owned(),
                tde_core::observe::EnvDefaults {
                    profile: Some("prod".to_owned()),
                    ..tde_core::observe::EnvDefaults::default()
                },
            )]
            .into(),
            ..tde_core::ObserveConfig::default()
        };
        let (own, envs) = hosted(&cfg, false, "api", None, Viewer::Plain).expect("sources");
        assert_eq!(envs, ["prod"]);
        assert!(
            own[0].command.contains("--profile prod"),
            "{}",
            own[0].command
        );
    }

    #[test]
    fn the_browser_is_only_asked_to_open_http_urls() {
        assert!(
            open_browser("file:///etc/passwd").is_err_and(|e| e.contains("not an http(s) URL"))
        );
    }

    #[test]
    fn a_docker_failure_is_named_when_nothing_is_found() {
        let found = Found::Up {
            sources: Vec::new(),
            adapters: Vec::new(),
            problems: vec!["docker: permission denied".to_owned()],
            note: None,
        };
        assert_eq!(
            empty_message(&found, "api", None),
            "No sources for \"api\": nothing answered on this machine.\ndocker: permission denied"
        );
        let down = Found::Down("no route\u{1b}[2J".to_owned());
        assert!(
            empty_message(&down, "api", None).starts_with("this machine is down: no route [2J")
        );
    }
}
