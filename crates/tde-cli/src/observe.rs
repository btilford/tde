//! `tde observe <target>`: logs and metrics of a service in a pane (decision P7).
//!
//! The sources come from one probe of the host ([`tde_adapters::observe`]) and from
//! `observe.sources` in the config. The picker shows the command the selected source
//! opens; `⏎` opens it in a pane beside this one, `t` in a new tab, `y` copies it and
//! `e` edits it first. `--print` prints one source's command (the first, or the one
//! `--source` picks) and opens nothing. tde writes the command, and keeps no log
//! line or metric (principle 7): only the names the last probe of a host found for
//! a target ([`tde_store::observe`]), so a down host still shows its last list,
//! greyed. `--fresh` forgets that list and shows none.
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
use tde_tui::Look;
use tde_tui::observe::{Observe, ObserveKeys, Place};

use crate::split::{self, Panes as _, Split};

#[derive(Debug, Args)]
pub struct ObserveArgs {
    /// The service to observe, as a unit, a container or a compose service names it,
    /// for example `api`. It matches a name that starts with it, or a part of one
    /// after `-`, `_`, `.` or `@`: `api` finds `api.service` and `api-gateway`,
    /// not `rapid.service`.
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
    /// Forget the last list kept for this host and target, and show none if the
    /// host is down. tde keeps a host's last list of sources (names only, never a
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
    /// How many colors the terminal draws: 16, 256 or truecolor. Default: guessed
    /// from COLORTERM and TERM.
    #[arg(long, value_enum, value_name = "DEPTH")]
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

/// Whether `name` is a program on this machine's `PATH`.
fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// Where the netdata rows go: visidata when `vd` is installed here, else a plain
/// table. The sample always says visidata, so its captures do not depend on the
/// machine.
fn viewer(fake: bool) -> Viewer {
    if fake || on_path("vd") {
        Viewer::Visidata
    } else {
        Viewer::Plain
    }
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
/// one kept for its target. Built once, shared by every try of the probe.
#[derive(Debug, Clone)]
struct Last {
    /// The state directory; `None` when there is none (no home).
    dir: Option<std::path::PathBuf>,
    /// `--fresh`: no last list is shown this run.
    fresh: bool,
}

impl Last {
    /// Ask the host, keep what it found, and on failure stand in the last list.
    /// A list that cannot be kept or read is no list: it is a convenience, never
    /// what the picker needs to work.
    fn probe(
        &self,
        runner: &dyn tde_adapters::Runner,
        host: Option<&str>,
        target: &str,
        viewer: Viewer,
    ) -> Found {
        match tde_adapters::observe::probe(runner, host) {
            Ok((found, problems)) => {
                if let Some(dir) = &self.dir {
                    let _ = tde_store::observe::save(dir, host, target, &found, crate::unix_now());
                }
                up(&found, problems, host, target, viewer)
            }
            Err(why) => {
                let kept = match (&self.dir, self.fresh) {
                    (Some(dir), false) => {
                        tde_store::observe::load(dir, host, target).ok().flatten()
                    }
                    _ => None,
                };
                match kept {
                    Some((found, at)) => Found::Last {
                        why,
                        sources: found.sources(host, target, viewer).0,
                        age: crate::unix_now() - at,
                    },
                    None => Found::Down(why),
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
        Found::Down(_) => (&[], &[]),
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

pub fn run(config_path: &Path, args: &ObserveArgs) -> Result<ExitCode> {
    if cfg!(windows) && !args.fake {
        eprintln!(
            "tde observe: needs a POSIX shell (sh) on this machine, to probe and to run \
             the commands it writes; Windows has none"
        );
        return Ok(ExitCode::FAILURE);
    }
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
        && let Err(e) = tde_store::observe::forget(dir, host.as_deref(), &target)
    {
        eprintln!("tde observe: --fresh: {e}");
    }
    // Stops the probe's ssh on every way out of here, so quitting while a slow
    // host is asked leaves nothing running.
    let cancel = Cancel::new();
    let _stop = CancelOnDrop(cancel.clone());
    let probe = move || -> Found {
        if fake {
            fake_probe(host.as_deref(), &target, down, fresh)
        } else {
            last.probe(
                &BoundedRunner::within(PROBE_BUDGET).cancelled_by(cancel.clone()),
                host.as_deref(),
                &target,
                viewer,
            )
        }
    };

    if args.print {
        let found = probe();
        let sources = printable_sources(&found, &own, &args.target, kind);
        let chosen = match pick(&sources, args.source.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tde observe: {e}\n{}", listing(&sources).trim_end());
                return Ok(ExitCode::FAILURE);
            }
        };
        let name = args.host.as_deref().unwrap_or(THIS_MACHINE);
        match (&found, chosen) {
            (Found::Down(why), Some(_)) => eprintln!(
                "tde observe: {name} is down ({}); printing your own source",
                clean_line(why)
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
    let picker = Observe::new(&args.target, args.host.as_deref(), kind, own)
        .with_keys(keys)
        .with_full(args.full);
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
    tde_tui::run_observe(picker, &look, probe, PROBE_DEADLINE, &mut open)?;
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
        let found = fake_probe(Some("my-host"), "api", false, false);
        let all = printable_sources(&found, &[], "api", None);
        assert!(
            all[0]
                .command
                .starts_with("ssh -- my-host 'journalctl -u api.service"),
            "{all:?}"
        );
        let metrics = printable_sources(&found, &[], "api", Some(SignalKind::Metrics));
        assert_eq!(metrics.len(), 2, "netdata, then traefik's request rate");
        assert!(metrics.iter().all(|m| m.command.ends_with("| vd -f jsonl")));
        assert!(metrics[1].label.starts_with("request rate"), "{metrics:?}");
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
        assert_eq!(all.len(), 6, "own, then the last list: {all:?}");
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
        // Another target has no list; --fresh shows none.
        assert!(matches!(
            last.probe(&down, Some("my-host"), "web", Viewer::Plain),
            Found::Down(_)
        ));
        let fresh = Last {
            dir: Some(dir.clone()),
            fresh: true,
        };
        assert!(matches!(
            fresh.probe(&down, Some("my-host"), "api", Viewer::Plain),
            Found::Down(_)
        ));
        // What is kept is names, never a command.
        let kept =
            std::fs::read_to_string(tde_store::observe::path_in(&dir, Some("my-host"), "api"))
                .expect("kept");
        assert!(
            kept.contains("\"api.service\"") && !kept.contains("journalctl"),
            "{kept}"
        );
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
        assert_eq!(all.len(), 5, "{all:?}");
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

    #[test]
    fn a_docker_failure_is_named_when_nothing_is_found() {
        let found = Found::Up {
            sources: Vec::new(),
            adapters: Vec::new(),
            problems: vec!["docker: permission denied".to_owned()],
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
