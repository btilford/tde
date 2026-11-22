//! `tde`, the terminal development environment.
//!
//! The subcommand tree is fixed here so later stories fill commands in rather than
//! reshaping the CLI. Commands that have no story yet say so and exit non-zero.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use tde_core::theme::Layer;
use tde_core::{Config, EntityKind, IconSet, Palette, State, Theme};

#[derive(Debug, Parser)]
#[command(
    name = "tde",
    version,
    about = "tde, a terminal development environment"
)]
struct Cli {
    /// Config file to read instead of ~/.config/tde/config.yaml.
    #[arg(long, global = true, value_name = "PATH", env = "TDE_CONFIG")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open the portal: find and switch to sessions, agents, projects and bookmarks.
    Portal,
    /// Shorthand for `tde portal`.
    P,
    /// Receive a status hook from an agent or shell.
    Hook,
    /// Set up tde on this machine.
    Setup,
    /// Manage remote hosts.
    Host,
    /// Manage bookmarks.
    Bookmark,
    /// Show key bindings and check them for collisions.
    Keys,
    /// Show the theme, or lint it with --check.
    Theme(ThemeArgs),
    /// Save or restore a snapshot.
    Snapshot,
    /// Inspect the config file.
    #[command(subcommand)]
    Config(ConfigCommand),
}

#[derive(Debug, Args)]
struct ThemeArgs {
    /// Fail if text.muted is under 4.5:1 on bg.selected.
    #[arg(long)]
    check: bool,
    /// A wallust colors.json to resolve ANSI colors with. Defaults to theme.palette
    /// from the config, then the xterm palette.
    #[arg(long, value_name = "PATH")]
    palette: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the JSON Schema for config.yaml.
    Schema,
    /// Print the config path tde reads.
    Path,
    /// Load the config and report errors. tde never writes the file.
    Check,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tde: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    // Resolved only by the commands that read the config, so `tde config schema`
    // and the stubs work with no home directory at all.
    let config_path = || -> Result<PathBuf> {
        match &cli.config {
            Some(p) => Ok(p.clone()),
            None => Ok(Config::default_path()?),
        }
    };
    match cli.command {
        Command::Portal | Command::P => not_implemented("portal"),
        Command::Hook => not_implemented("hook"),
        Command::Setup => not_implemented("setup"),
        Command::Host => not_implemented("host"),
        Command::Bookmark => not_implemented("bookmark"),
        Command::Keys => not_implemented("keys"),
        Command::Snapshot => not_implemented("snapshot"),
        Command::Theme(ref args) => theme(&config_path()?, args),
        Command::Config(ConfigCommand::Schema) => {
            emit(&format!(
                "{}\n",
                serde_json::to_string_pretty(&Config::schema())?
            ))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Config(ConfigCommand::Path) => {
            emit(&format!("{}\n", config_path()?.display()))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Config(ConfigCommand::Check) => {
            let path = config_path()?;
            Config::load_from(&path)?;
            emit(&format!("{}: ok\n", path.display()))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn not_implemented(name: &str) -> Result<ExitCode> {
    eprintln!("tde {name}: not implemented yet");
    Ok(ExitCode::FAILURE)
}

fn theme(config_path: &Path, args: &ThemeArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let theme = Theme::from_config(&config.theme);
    let palette_path = args
        .palette
        .clone()
        .or_else(|| config.theme.palette_path(config_path));
    let (palette, palette_name) = match &palette_path {
        Some(p) => {
            let json = std::fs::read_to_string(p)
                .with_context(|| format!("reading palette {}", p.display()))?;
            let palette = Palette::from_wallust_json(&json)
                .with_context(|| format!("palette {}", p.display()))?;
            (palette, p.display().to_string())
        }
        None => (Palette::XTERM, "xterm (reference)".to_owned()),
    };

    if args.check {
        let findings = theme.check(&palette);
        if findings.is_empty() {
            emit(&format!("theme ok under {palette_name}\n"))?;
            return Ok(ExitCode::SUCCESS);
        }
        for f in &findings {
            eprintln!("tde theme: {f} (palette {palette_name})");
        }
        return Ok(ExitCode::FAILURE);
    }

    emit(&render_theme(&theme, &palette, &palette_name, config.icons))?;
    Ok(ExitCode::SUCCESS)
}

/// Write to stdout. A closed pipe (`tde config schema | head`) is not an error.
fn emit(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn render_theme(theme: &Theme, palette: &Palette, palette_name: &str, icons: IconSet) -> String {
    // Writing to a String cannot fail, so the fmt::Results below are discarded.
    let mut out = String::new();
    let _ = writeln!(out, "palette: {palette_name}");
    for (token, color) in theme.tokens() {
        let layer = if token.starts_with("bg.") {
            Layer::Background
        } else {
            Layer::Foreground
        };
        let _ = writeln!(
            out,
            "{token:<16} {:<14} {}",
            color.to_string(),
            color.resolve(palette, layer)
        );
    }
    let _ = writeln!(out, "icons: {}", icons.name());
    for kind in EntityKind::ALL {
        let _ = writeln!(out, "  {} {}", icons.kind(kind), kind.name());
    }
    for state in State::ALL {
        let _ = writeln!(out, "  {} {}", icons.state(state), state.name());
    }
    out
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::Cli;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
