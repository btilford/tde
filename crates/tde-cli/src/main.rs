//! `tde`, the terminal development environment.
//!
//! The subcommand tree is fixed here so later stories fill commands in rather than
//! reshaping the CLI. Commands that have no story yet say so and exit non-zero.

use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use tde_adapters::fake::{FAKE_NOW, mockup_visits};
use tde_adapters::{Adapter, Fake, LocalHost, SystemRunner};
use tde_core::theme::Layer;
use tde_core::{
    Config, Detail, EntityKind, Graph, IconSet, Item, Palette, Profile, ProfileFilter, State, Theme,
};
use tde_proto::Snapshot;
use tde_tui::{Entries, Look, MemoryFrecency, Mode, Portal};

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
    Portal(PortalArgs),
    /// Shorthand for `tde portal`.
    P(PortalArgs),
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
    /// Print every local item: hosts, projects, sessions, agents, bookmarks.
    Snapshot(SnapshotArgs),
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

#[derive(Debug, Args)]
struct SnapshotArgs {
    /// Print the snapshot as JSON (the tde-proto wire format).
    #[arg(long)]
    json: bool,
    /// Print the JSON Schema of the wire format instead.
    #[arg(long, conflicts_with_all = ["json", "fake", "profile"])]
    schema: bool,
    /// Report the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
}

#[derive(Debug, Args)]
struct PortalArgs {
    /// Show the built-in sample data instead of this machine.
    #[arg(long)]
    fake: bool,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
    /// The mode to open in.
    #[arg(long, value_enum, default_value = "all")]
    mode: ModeArg,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ModeArg {
    All,
    Sessions,
    Agents,
    Projects,
    Bookmarks,
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::All => Self::All,
            ModeArg::Sessions => Self::Sessions,
            ModeArg::Agents => Self::Agents,
            ModeArg::Projects => Self::Projects,
            ModeArg::Bookmarks => Self::Bookmarks,
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ProfileArg {
    Personal,
    Work,
}

impl From<ProfileArg> for Profile {
    fn from(p: ProfileArg) -> Self {
        match p {
            ProfileArg::Personal => Self::Personal,
            ProfileArg::Work => Self::Work,
        }
    }
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the JSON Schema for config.yaml.
    Schema,
    /// Print the config path tde reads.
    Path,
    /// Load the config and report errors. tde never writes the file.
    Check,
    /// Print the effective config: `config.yaml` plus `config.d/*.yaml`, merged.
    Show {
        /// Name the file that set each value.
        #[arg(long)]
        origin: bool,
    },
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
        Command::Portal(ref args) | Command::P(ref args) => portal(&config_path()?, args),
        Command::Hook => not_implemented("hook"),
        Command::Setup => not_implemented("setup"),
        Command::Host => not_implemented("host"),
        Command::Bookmark => not_implemented("bookmark"),
        Command::Keys => not_implemented("keys"),
        Command::Snapshot(ref args) => snapshot(args),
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
        Command::Config(ConfigCommand::Show { origin }) => {
            let layered = tde_core::layers::load(&config_path()?)?;
            emit(&layered.render(origin))?;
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

fn portal(config_path: &Path, args: &PortalArgs) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde portal: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let config = Config::load_from(config_path)?;
    let look = Look::new(Theme::from_config(&config.theme), config.icons);
    // As for `snapshot`: no mux or project adapters yet, so this machine reports only
    // itself, which is the first-run state. Frecency lives in memory (no store yet).
    let (items, now, frecency) = if args.fake {
        (
            Fake::mockup().snapshot()?,
            FAKE_NOW,
            MemoryFrecency::from_visits(mockup_visits()),
        )
    } else {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        (
            LocalHost::new(SystemRunner, Profile::Personal).snapshot()?,
            now,
            MemoryFrecency::new(),
        )
    };
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let graph = Graph::build(items)?.view(filter);
    let portal = Portal::new(Entries::build(&graph), now)
        .with_frecency(frecency)
        .with_mode(args.mode.into());
    tde_tui::run(portal, &look).context("portal")?;
    Ok(ExitCode::SUCCESS)
}

fn snapshot(args: &SnapshotArgs) -> Result<ExitCode> {
    if args.schema {
        emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&Snapshot::schema())?
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    // No mux or project adapters yet (stories tde-mux-adapters, tde-project-sources):
    // this machine reports only itself. Its profile becomes per-source config then.
    let items = if args.fake {
        Fake::mockup().snapshot()?
    } else {
        LocalHost::new(SystemRunner, Profile::Personal).snapshot()?
    };
    let graph = Graph::build(items)?;
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let snapshot = Snapshot::new(graph.view(filter).into_items());
    if args.json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&snapshot)?))?;
    } else {
        emit(&render_snapshot(&snapshot))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn render_snapshot(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    for item in &snapshot.items {
        let state = item.state.map_or("-", State::name);
        let _ = writeln!(
            out,
            "{:<12} {:<8} {:<8} {:<8} {}  {}",
            item.kind().name(),
            state,
            item.host,
            profile_label(item),
            item.name,
            item.id
        );
    }
    out
}

/// The profile column: an item's own profile, or for a host the views that show it
/// (`both` for a machine that holds both profiles).
fn profile_label(item: &Item) -> &'static str {
    match &item.detail {
        Detail::Host { profiles, .. } if profiles.len() > 1 => "both",
        Detail::Host { profiles, .. } => profiles.first().map_or("none", |p| p.name()),
        _ => item.profile.name(),
    }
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
