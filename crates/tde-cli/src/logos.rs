//! Agent logos for the portal and the context sidebar, and `tde doctor`'s report
//! of them: which logo each agent has, and whether they are drawn and why.

use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use tde_adapters::logos::{self, Logo, LogoError, Origin, Roots};
use tde_core::Config;
use tde_core::agents::{AGENTS, label};
use tde_tui::graphics::{self, Decision, Env, Plan};

/// The environment, with tmux's `allow-passthrough` for this pane read from tmux.
pub fn env() -> Env {
    let mut env = Env::from_process();
    if env.tmux {
        env.passthrough = tmux_passthrough();
    }
    env
}

/// `allow-passthrough` as tmux reports it for this pane: `on`, `all` or `off`.
/// Read only; tde never sets it.
fn tmux_passthrough() -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["display-message", "-p"]);
    if let Some(pane) = std::env::var_os("TMUX_PANE").filter(|p| !p.is_empty()) {
        cmd.arg("-t").arg(pane);
    }
    let out = cmd.arg("#{allow-passthrough}").output().ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !v.is_empty()).then_some(v)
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

/// The decision, asking the terminal when it must (in raw mode, then restored).
fn decide(config: &Config, env: &Env) -> Decision {
    graphics::decide(config.icons.agents, env, || {
        if tde_tui::run::raw_mode(true).is_err() {
            return graphics::Reply::None;
        }
        let reply = graphics::term::probe(env.tmux);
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
