//! Agent logos for the portal and the context sidebar, and `tde doctor`'s report
//! of them: which logo each agent has, and whether they are drawn and why.

use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use tde_adapters::logos::{self, Logo, LogoError, Origin, Roots};
use tde_core::Config;
use tde_core::agents::{AGENTS, label};
use tde_tui::graphics::{self, Decision, Env, Plan};

/// The environment, with tmux's `allow-passthrough` for this pane, the terminal
/// of its client and `focus-events` read from tmux.
///
/// Inside tmux only ghostty, kitty, rex and wezterm clients are asked (see
/// [`graphics::KITTY_TERMINALS`]). WezTerm without its own terminfo reports
/// `TERM=xterm-256color`, so tmux names it like any other terminal and the portal
/// falls back to text; `icons.agents: image` forces logos there.
pub fn env() -> Env {
    let mut env = Env::from_process();
    if env.tmux
        && let Some(p) = tmux_pane()
    {
        env.passthrough = Some(p.passthrough);
        env.client_term = (!p.client_term.is_empty()).then_some(p.client_term);
        env.focus_events = (!p.focus_events.is_empty()).then_some(p.focus_events);
    }
    env
}

/// What tde reads from tmux about this pane.
#[derive(Debug, PartialEq, Eq)]
struct Pane {
    passthrough: String,
    client_term: String,
    focus_events: String,
}

/// `allow-passthrough` as tmux reports it for this pane (`on`, `all` or `off`),
/// `client_termname`, the terminal its client draws to, and `focus-events`. Read
/// only (argv, no shell); tde never sets any of them.
fn tmux_pane() -> Option<Pane> {
    let mut cmd = Command::new("tmux");
    cmd.args(["display-message", "-p"]);
    if let Some(pane) = std::env::var_os("TMUX_PANE").filter(|p| !p.is_empty()) {
        cmd.arg("-t").arg(pane);
    }
    let out = cmd
        .arg("#{allow-passthrough}\t#{client_termname}\t#{focus-events}")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_pane(&String::from_utf8_lossy(&out.stdout))
}

/// `on\txterm-ghostty\t1\n` into its fields.
fn parse_pane(text: &str) -> Option<Pane> {
    let mut f = text.lines().next()?.split('\t').map(str::trim);
    let passthrough = f.next().filter(|p| !p.is_empty())?.to_owned();
    Some(Pane {
        passthrough,
        client_term: f.next().unwrap_or_default().to_owned(),
        focus_events: f.next().unwrap_or_default().to_owned(),
    })
}

/// The tde cache dir: `$XDG_CACHE_HOME/tde`, else the platform cache dir's.
fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::cache_dir)
        .map(|d| d.join("tde"))
}

/// Each agent's logo, or why it has none. With `fake`, only the config's logos:
/// sample data never reads this machine's installs.
pub fn find_all(
    config: &Config,
    config_path: &Path,
    fake: bool,
) -> Vec<(&'static str, Result<Logo, LogoError>)> {
    let roots = if fake {
        Roots::default()
    } else {
        Roots::system()
    };
    AGENTS
        .iter()
        .map(|a| (*a, logos::find(a, &config.agents, config_path, &roots)))
        .collect()
}

/// What the portal needs to draw logos. Logos are read (and SVGs rasterized) only
/// when they may be drawn.
pub fn plan(config: &Config, config_path: &Path, fake: bool) -> Plan {
    let env = env();
    let mode = config.icons.agents;
    let mut plan = Plan {
        mode,
        env,
        logos: Vec::new(),
    };
    if graphics::decide_early(mode, &plan.env).is_some_and(|d| !d.image) {
        return plan;
    }
    let px = graphics::term::slot_pixels();
    let cache = cache_dir();
    for (agent, found) in find_all(config, config_path, fake) {
        if let Ok(png) = found.and_then(|l| logos::png_bytes(&l, px, cache.as_deref())) {
            plan.logos.push((agent.to_owned(), png));
        }
    }
    plan
}

/// [`plan`], to run on a worker ([`tde_tui::Look::with_logos_later`]): the surface
/// draws text labels until the logos are read.
pub fn plan_later(
    config: &Config,
    config_path: &Path,
    fake: bool,
) -> impl FnOnce() -> Plan + Send + 'static {
    let config = config.clone();
    let path = config_path.to_owned();
    move || plan(&config, &path, fake)
}

/// The decision, asking the terminal when it must (in raw mode, then restored).
fn decide(config: &Config, env: &Env) -> Decision {
    graphics::decide(config.icons.agents, env, || {
        if tde_tui::run::raw_mode(true).is_err() {
            return graphics::Reply::None;
        }
        let reply = graphics::term::probe(env.tmux).reply;
        let _ = tde_tui::run::raw_mode(false);
        reply
    })
}

/// `tde doctor`'s agent icons section.
pub fn report(config: &Config, config_path: &Path) -> String {
    use std::fmt::Write as _;
    let env = env();
    let decision = decide(config, &env);
    let mut out = String::new();
    let mode = if decision.image { "logos" } else { "text" };
    let _ = writeln!(out, "agent icons: {mode} ({})", decision.reason);
    let _ = writeln!(out, "  icons.agents: {}", config.icons.agents.name());
    if env.tmux {
        let _ = writeln!(
            out,
            "  tmux allow-passthrough: {}",
            env.passthrough.as_deref().unwrap_or("unknown")
        );
        let _ = writeln!(
            out,
            "  tmux client terminal: {}",
            env.client_term.as_deref().unwrap_or("unknown")
        );
        let focus = match env.focus_events.as_deref() {
            Some("1" | "on") => "on".to_owned(),
            Some("0" | "off") => "off (set -g focus-events on: without it logos come back \
                 after a re-attach only on a resize or the first key after 10s idle)"
                .to_owned(),
            Some(v) => v.to_owned(),
            None => "unknown".to_owned(),
        };
        let _ = writeln!(out, "  tmux focus-events: {focus}");
    }
    let _ = writeln!(
        out,
        "  terminal: {}",
        if io::stdout().is_terminal() {
            "yes"
        } else {
            "no"
        }
    );
    for (agent, found) in find_all(config, config_path, false) {
        match found {
            Ok(l) => {
                let from = match l.origin {
                    Origin::Config => "config",
                    Origin::Install => "install",
                };
                let _ = writeln!(out, "  {agent:<9} {} ({from})", l.path.display());
            }
            Err(e) => {
                let _ = writeln!(out, "  {agent:<9} label {:?}: {e}", label(agent));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::parse_pane;

    #[test]
    fn the_pane_line_splits_into_its_fields() {
        let p = parse_pane("on\txterm-ghostty\t1\n").expect("pane");
        assert_eq!(
            (
                p.passthrough.as_str(),
                p.client_term.as_str(),
                p.focus_events.as_str()
            ),
            ("on", "xterm-ghostty", "1")
        );
        let p = parse_pane("off\t\t0\n").expect("detached");
        assert_eq!((p.client_term.as_str(), p.focus_events.as_str()), ("", "0"));
        let p = parse_pane("all").expect("old tmux");
        assert_eq!((p.client_term.as_str(), p.focus_events.as_str()), ("", ""));
        assert_eq!(parse_pane(""), None);
        assert_eq!(parse_pane("\txterm-kitty\t1\n"), None);
    }
}
