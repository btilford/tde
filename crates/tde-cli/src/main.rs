//! `tde`, the terminal development environment.
//!
//! The subcommand tree is fixed here so later stories fill commands in rather than
//! reshaping the CLI. Commands that have no story yet say so and exit non-zero.

mod attach;
mod bookmark;
mod cmd;
mod config_init;
mod configure;
mod context;
mod conversation;
mod daemon;
mod daemon_link;
mod dash;
mod date;
mod depth;
mod feed;
mod hook;
mod hook_tde;
mod host;
mod host_install;
mod install_check;
mod keys_menu;
mod layout;
mod lineage;
mod link;
mod logos;
mod mcp;
mod nav;
mod new;
mod observe;
mod panes;
mod peek;
mod portal_hosts;
mod portal_load;
mod portal_open;
mod project;
mod push;
mod rex_panes;
mod run_action;
mod setup;
mod shell;
mod split;
mod stagger;
mod status;
mod suggest;
mod ticket;
mod worktree;
mod worktree_new;
mod worktree_snapshot;
mod yaml_edit;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use project::{PersistedFrecency, PreviewSource};
use tde_adapters::fake::{FAKE_NOW, mockup_visits};
use tde_adapters::mux::{self, Env};
use tde_adapters::{Adapter, AdapterError, Fake, LocalHost, SystemRunner};
use tde_core::config::resolve_config_path;
use tde_core::history_state::HistoryMarks;
use tde_core::theme::Layer;
use tde_core::{
    Config, Detail, EntityKind, Graph, IconSet, Item, ItemId, Marks, MuxActions, Palette, Profile,
    ProfileFilter, State, Target, Theme, ViewLayout, ViewMode, ViewStart,
};
use tde_proto::Snapshot;
use tde_tui::attach::ProcessAttacher;
use tde_tui::bindfiles::MuxBinds;
use tde_tui::keys::{Context as KeyContext, parse_keys};
use tde_tui::{
    Action, Entries, Keymap, Look, MemoryFrecency, Mode, Options, Portal, RecordingMux, bindfiles,
};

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
    /// Receive a status hook from an agent or shell (payload on stdin).
    Hook(hook::HookArgs),
    /// First install (no agent): write the default config if there is none. With an
    /// agent: install, check (--status) or remove (--uninstall) its status hooks.
    Setup(setup::SetupArgs),
    /// Shell integration.
    #[command(subcommand)]
    Shell(ShellCommand),
    /// Hosts of your own: list them, import them from `~/.ssh/config`.
    #[command(subcommand)]
    Host(host::HostCommand),
    /// Bookmarks as vim marks.
    #[command(subcommand)]
    Bookmark(bookmark::BookmarkCommand),
    /// Switch to the bookmark on a mark letter without opening the portal, for
    /// `prefix '` (see `tde keys export`).
    Jump(bookmark::JumpArgs),
    /// Show key bindings and check them for collisions.
    Keys(KeysArgs),
    /// Show the theme, or lint it with --check.
    Theme(ThemeArgs),
    /// Print every local item: hosts, projects, sessions, agents, bookmarks.
    Snapshot(SnapshotArgs),
    /// Run the tde daemon: the local socket surfaces and producers talk to. The
    /// surfaces start one (`TDE_DAEMON_AUTOSTART=0` turns that off); everything
    /// works without it. `--ensure` starts one in the background unless one already
    /// answers.
    Daemon(daemon::DaemonArgs),
    /// Push one record (JSON on stdin) to the daemon, which answers `get` with it,
    /// starting a daemon if none answers. A pushed value is data, never a command:
    /// it is never executed, opened or passed to a shell.
    Push(push::PushArgs),
    /// Serve tde's read-only MCP tools on stdin and stdout, for a coding agent's MCP
    /// config: snapshot, needs_you, work_item, context. Asks the daemon when one runs,
    /// reads directly when none does; never starts one.
    Mcp(mcp::McpArgs),
    /// Inspect the config file.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// A few questions that fill in config.yaml: multiplexer, hosts, layout, agent
    /// hooks, keys, theme, groups, dispatch. Shows the diff and writes after you confirm.
    Configure(configure::ConfigureArgs),
    /// Worktree records: list them with their git state, adopt existing ones, repair.
    #[command(subcommand)]
    Worktree(worktree::WorktreeCommand),
    /// Open the nav sidebar: every host, session and agent, grouped by a lens. Runs
    /// in a 34-column pane (`--full` at 50, for a phone).
    Nav(nav::NavArgs),
    /// Open the context sidebar: the ticket, checks, plan, links and agents of
    /// the focused pane. Runs in a 42-column pane (`--full` at 50).
    Context(context::ContextArgs),
    /// Open the dashboard: a card for each work item, sorted by what needs you,
    /// with counts, quota and hosts on one summary line. Full screen.
    Dash(dash::DashArgs),
    /// Logs and metrics of a service in a pane: pick a source (journald, docker,
    /// coolify, traefik, netdata, or your own `observe.sources`), see the command
    /// tde writes for it, then open it beside, in a new tab, copy or edit it.
    Observe(observe::ObserveArgs),
    /// Print the status bar: one line with the focused work item, its MR and stack,
    /// and how many things need you. Never sets the tmux or Rex status line.
    Status(status::StatusArgs),
    /// Open a named layout's panes around this window's: `dev` puts the nav on the
    /// left, the context sidebar on the right and the status bar along the bottom.
    /// tmux and Rex.
    Layout(layout::LayoutArgs),
    /// Saved agent conversations (claude, pi, opencode, Hermes): list, show,
    /// resume in a new pane, and the metadata cache.
    #[command(subcommand)]
    Conversation(conversation::ConversationCommand),
    /// Tickets from the configured source commands: the format's schema, and one
    /// ticket printed.
    #[command(subcommand)]
    Ticket(ticket::TicketCommand),
    /// Print another tool's config as YAML for the tde config. tde never writes the
    /// config.
    #[command(subcommand)]
    Import(project::ImportCommand),
    /// Open the date picker on its own and print the range you choose as JSON. A
    /// component for other surfaces; this is how to try it.
    Date(date::DateArgs),
    /// Check the setup: which `tde` the PATH finds and whether it runs from any
    /// folder, how agent types are drawn (logos or text) and why, and the logo found
    /// for each agent. Reports only; changes nothing.
    Doctor,
    /// Start a session in the multiplexer; with --story, make the story's worktrees
    /// first.
    New(new::NewArgs),
    /// Print a feature's worktree directory. `tde shell init` makes it a real `cd`.
    Cd(worktree_new::CdArgs),
    /// The command line (decision 22): run a `:` line, or type one in this terminal.
    /// `prefix :` runs `tde cmd --open`, a one-line pane along the bottom of the
    /// window. Every command is a CLI verb: `:send @x yes` is `tde send @x yes`.
    Cmd(cmd::CmdArgs),
    /// Type text then Enter into agents or sessions. Each agent target is read again
    /// right before its send, and skipped unless it is as it was: still blocked on
    /// the same message since the same time, or still not blocked (the send guard).
    Send(cmd::SendArgs),
    /// Kill sessions.
    Kill(cmd::TargetsArgs),
    /// Rename a session.
    Rename(cmd::RenameArgs),
    /// Switch to a session or agent.
    Switch(cmd::TargetsArgs),
    /// Print the directories of sessions or agents (`:yank` copies them).
    Yank(cmd::TargetsArgs),
    /// Run one of your actions (`actions:` in the config) on a session, an agent or
    /// the pane you are in: a popup or a split running its command, every value
    /// quoted. Without a name, list the actions and whether each applies.
    Run(run_action::RunArgs),
    /// Link this checkout to a work item, for the context sidebar and the status
    /// line, when its branch name does not say which: tde's own state, never the
    /// ticket source. Without a ticket, print the link.
    Link(link::LinkArgs),
    /// Remove this checkout's link.
    Unlink(link::UnlinkArgs),
}

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
struct KeysArgs {
    /// List tde keys that the multiplexer takes first: its prefix, or keys bound
    /// with no prefix in keys.lua or .tmux.conf. Exits 1 on a collision.
    #[arg(long)]
    check: bool,
    /// Rex keys.lua to check. Defaults to keys.rex in the config.
    #[arg(long, value_name = "PATH", requires = "check")]
    rex: Option<PathBuf>,
    /// tmux .tmux.conf to check. Defaults to keys.tmux in the config.
    #[arg(long, value_name = "PATH", requires = "check")]
    tmux: Option<PathBuf>,
    /// tde's which-key after the sub-prefix (`prefix a`): wait for one key, then
    /// leave it in the tmux option --tmux-option names for the bind line to replay,
    /// or print it. What the `prefix a` line from `tde keys export tmux` runs.
    #[arg(long, conflicts_with = "check", group = "surface")]
    which_key: bool,
    /// With --which-key: list your actions' keys after `prefix a x` instead, and
    /// leave the one chosen for the bind line to replay in the `tde-actions` table.
    /// What `prefix a x` runs.
    #[arg(long, requires = "which_key")]
    actions: bool,
    /// Every key, searchable: tde's, then the current multiplexer's (tmux or Rex; outside
    /// one, default_mux's), read live, else from keys.tmux or keys.rex (view only). Enter
    /// runs a key where it can, `C-y` copies its binding. What `prefix a ?` opens. Not
    /// on a terminal, it prints the `tde keys` list instead.
    #[arg(long, conflicts_with_all = ["check", "which_key"], group = "surface")]
    menu: bool,
    /// With --which-key or --menu: the tmux user option to leave the chosen key in
    /// (the bind line passes `@tde-key-<client pid>`, one per client), for the bind
    /// line to replay once the popup closed.
    #[arg(long, value_name = "OPTION", requires = "surface")]
    tmux_option: Option<String>,
    /// With --menu: open it where `prefix a ?` does, in a tmux popup (the chosen
    /// key replayed once it closed) or a Rex or zellij floating layer, rather than in
    /// this terminal. What `:keys` in `tde cmd` runs.
    #[arg(long, requires = "menu")]
    float: bool,
    /// With --which-key or --menu: ignore the config file and show the built-in
    /// default keys, and sample multiplexer keys in the menu (with --actions, the
    /// actions of the file --config or TDE_CONFIG names and their keys, else sample
    /// actions; never the default config file's). The media tapes add
    /// `--fake` to every scene's command so screenshots never show this machine's
    /// config; for `tde keys` that means the defaults, since keys have no sample
    /// data.
    #[arg(long, requires = "surface")]
    fake: bool,
    #[command(flatten)]
    delay: stagger::FakeDelay,
    #[command(subcommand)]
    command: Option<KeysCommand>,
}

#[derive(Debug, Subcommand)]
enum KeysCommand {
    /// Print the bind lines that open tde from the multiplexer, for dotfiles to
    /// keep. tde never writes them.
    Export {
        /// The multiplexer.
        #[arg(value_enum)]
        mux: MuxArg,
    },
}

/// `--colors`: how many colors the terminal draws, when tde's guess is wrong. 256 is
/// the minimum; `16` is refused with a message saying so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorsArg {
    /// The 256-color palette.
    Indexed256,
    /// 24-bit color.
    TrueColor,
}

impl ColorsArg {
    /// The `--colors` spelling.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Indexed256 => "256",
            Self::TrueColor => "truecolor",
        }
    }
}

/// Parse `--colors`. Anything below 256 is refused with the reason, not a bare
/// "invalid value".
pub(crate) fn parse_colors(s: &str) -> Result<ColorsArg, String> {
    match s {
        "256" => Ok(ColorsArg::Indexed256),
        "truecolor" => Ok(ColorsArg::TrueColor),
        "2" | "8" | "16" | "ansi" | "ansi16" => Err(format!(
            "{s} colors is not supported: 256 is the minimum (use 256 or truecolor)"
        )),
        _ => Err(format!("{s:?} is not a color depth (use 256 or truecolor)")),
    }
}

impl From<ColorsArg> for tde_core::ColorDepth {
    fn from(c: ColorsArg) -> Self {
        match c {
            ColorsArg::Indexed256 => Self::Indexed256,
            ColorsArg::TrueColor => Self::TrueColor,
        }
    }
}

/// The theme a surface draws with: the config's, as a terminal of `depth` draws it
/// (a `#rrggbb` color is the nearest 256-color slot unless it is truecolor).
///
/// Its `text.body` and `text.muted` follow the terminal's background
/// ([`depth::background`]): an explicit foreground, so tmux's inactive
/// `window-style`, which remaps only the default foreground, cannot grey tde's text.
///
/// `theme.preset` picks the base (tde's palette or the terminal's own colors) from
/// the depth and the background; the config's own tokens go over it.
pub(crate) fn terminal_theme(config: &Config, depth: tde_core::ColorDepth) -> Theme {
    Theme::resolve(
        &config.theme,
        depth::background(config.theme.background),
        depth,
    )
    .0
    .for_depth(depth)
}

/// The config's glyphs and their colors, as [`terminal_theme`] does the theme.
pub(crate) fn terminal_glyphs(config: &Config, depth: tde_core::ColorDepth) -> tde_core::Glyphs {
    config.icons.glyphs().for_depth(depth)
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum MuxArg {
    Rex,
    Tmux,
}

#[derive(Debug, Args)]
struct ThemeArgs {
    /// Fail if text.muted or status.quiet is hard to read on the terminal background
    /// (dim is an estimate), or text.selected on bg.selected (the selected row's
    /// muted and status text), and warn about tokens that resolve to nearly the
    /// same color. bg.focus is checked only when this terminal draws its fill.
    #[arg(long)]
    check: bool,
    /// A palette JSON (wallust colors.json or the flat shape) to resolve ANSI colors
    /// with. Defaults to theme.palette from the config, then a wallust palette in
    /// the XDG cache if one is found, then the xterm palette.
    #[arg(long, value_name = "PATH")]
    palette: Option<PathBuf>,
    /// How many colors the terminal draws, which decides whether `theme.preset: auto`
    /// is tde's palette (truecolor) or the terminal's own colors (256). Default: asked
    /// of tmux inside tmux, else guessed from COLORTERM.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
    colors: Option<ColorsArg>,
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
    /// The client this surface follows and acts for: tmux `#{client_name}`, Rex
    /// `ctx.client_id`. Passed by the key binds `tde keys export` writes; without
    /// it, the client is found from where this runs.
    #[arg(long, value_name = "NAME")]
    client: Option<String>,
    #[command(flatten)]
    delay: stagger::FakeDelay,
    /// How many colors the terminal draws: 256 (the minimum) or truecolor. At 256 a
    /// `#rrggbb` theme color is sent as the nearest palette slot; at truecolor as it
    /// is. Default: asked of tmux inside tmux, else guessed from COLORTERM.
    #[arg(long, value_parser = crate::parse_colors, value_name = "DEPTH")]
    colors: Option<ColorsArg>,
    /// Show only items of this profile.
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,
    /// The view to open: `all`, `bookmarks`, `history`, `search`, or one from
    /// `views:` in the config. The flags below override it.
    #[arg(long, default_value = "all", value_name = "NAME")]
    view: String,
    /// The mode to open in, over the view's.
    #[arg(long, value_enum)]
    mode: Option<ModeArg>,
    /// Where the cursor starts, over the view's: the search line or normal mode.
    #[arg(long, value_enum)]
    start: Option<StartArg>,
    /// Hide the bookmarks pane.
    #[arg(long)]
    no_bookmarks: bool,
    /// The layout, over the view's: results with a bookmarks pane, one list, or
    /// bookmarks only.
    #[arg(long, value_enum)]
    layout: Option<LayoutArg>,
    /// Open in the multiplexer's popup or floating layer (tmux `display-popup`, a
    /// Rex floating layer, a zellij floating pane) instead of this terminal.
    #[arg(long, conflicts_with_all = ["fake", "multi", "json"])]
    float: bool,
    /// Open on the first row of the `]a` walk (what needs you: blocked, error; then
    /// what wants a look: done and not seen), in normal mode, so `]a` and
    /// `[a` carry on from there. What
    /// `prefix a a` from `tde keys export` runs.
    #[arg(long, conflicts_with_all = ["multi", "json"])]
    attention: bool,
    /// Select several rows (`v`, `space`); Enter prints the selection and closes.
    #[arg(long)]
    multi: bool,
    /// With --multi, print the selection as JSON.
    #[arg(long, requires = "multi")]
    json: bool,
}

impl PortalArgs {
    /// The command line that runs this portal in the layer `--float` opens: the same
    /// flags without `--float`, and the config file by path.
    fn child_argv(&self, exe: &str, config_path: &Path) -> Vec<String> {
        let mut a = vec![
            exe.to_owned(),
            "--config".to_owned(),
            config_path.display().to_string(),
            "portal".to_owned(),
            "--view".to_owned(),
            self.view.clone(),
        ];
        let mut flag = |name: &str, v: Option<String>| {
            a.push(name.to_owned());
            a.extend(v);
        };
        if let Some(p) = self.profile {
            flag("--profile", Some(p.name().to_owned()));
        }
        if let Some(m) = self.mode {
            flag("--mode", Some(m.name().to_owned()));
        }
        if let Some(s) = self.start {
            flag("--start", Some(s.name().to_owned()));
        }
        if let Some(l) = self.layout {
            flag("--layout", Some(l.name().to_owned()));
        }
        if self.no_bookmarks {
            flag("--no-bookmarks", None);
        }
        if self.attention {
            flag("--attention", None);
        }
        if let Some(c) = &self.client {
            flag("--client", Some(c.clone()));
        }
        a
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum StartArg {
    Search,
    Normal,
}

impl StartArg {
    const fn name(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Normal => "normal",
        }
    }
}

impl From<StartArg> for ViewStart {
    fn from(s: StartArg) -> Self {
        match s {
            StartArg::Search => Self::Search,
            StartArg::Normal => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum LayoutArg {
    Combined,
    Single,
    Bookmarks,
}

impl LayoutArg {
    const fn name(self) -> &'static str {
        match self {
            Self::Combined => "combined",
            Self::Single => "single",
            Self::Bookmarks => "bookmarks",
        }
    }
}

impl From<LayoutArg> for ViewLayout {
    fn from(l: LayoutArg) -> Self {
        match l {
            LayoutArg::Combined => Self::Combined,
            LayoutArg::Single => Self::Single,
            LayoutArg::Bookmarks => Self::Bookmarks,
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ModeArg {
    All,
    Sessions,
    Agents,
    Projects,
    Bookmarks,
    History,
}

impl ModeArg {
    const fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Sessions => "sessions",
            Self::Agents => "agents",
            Self::Projects => "projects",
            Self::Bookmarks => "bookmarks",
            Self::History => "history",
        }
    }
}

impl From<ModeArg> for ViewMode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::All => Self::All,
            ModeArg::Sessions => Self::Sessions,
            ModeArg::Agents => Self::Agents,
            ModeArg::Projects => Self::Projects,
            ModeArg::Bookmarks => Self::Bookmarks,
            ModeArg::History => Self::History,
        }
    }
}

/// Saved conversations in `tde portal --fake`'s History.
const FAKE_HISTORY: usize = 48;

/// This machine's time zone from the tz database; UTC, with a warning, when it is
/// set but cannot be read.
pub(crate) fn local_zone() -> tde_core::tz::TzZone {
    let (zone, source) = tde_core::tz::local();
    if let tde_core::tz::Source::Utc(Some(why)) = source {
        eprintln!("tde: {why}; using UTC");
    }
    zone
}

/// The portal's mode for a view's.
const fn tui_mode(m: ViewMode) -> Mode {
    match m {
        ViewMode::All => Mode::All,
        ViewMode::Sessions => Mode::Sessions,
        ViewMode::Agents => Mode::Agents,
        ViewMode::Projects => Mode::Projects,
        ViewMode::Bookmarks => Mode::Bookmarks,
        ViewMode::History => Mode::History,
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ProfileArg {
    Personal,
    Work,
}

impl ProfileArg {
    const fn name(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
        }
    }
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
enum ShellCommand {
    /// Print hooks that report command start, end and exit code, and a `tde`
    /// function that makes `tde cd` a real `cd`. Never edits an rc file: add
    /// `eval "$(tde shell init zsh)"` to yours.
    Init {
        /// The shell.
        #[arg(value_enum)]
        shell: shell::Shell,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the JSON Schema for config.yaml.
    Schema,
    /// Print the config path tde reads.
    Path,
    /// Load the config and report errors. Never writes.
    Check,
    /// Print the documented default config: every key at its default, each explained
    /// by its doc comment. This is `docs/config.example.yaml`.
    Example,
    /// Write the documented default config to the config path. The only command that
    /// writes config.yaml, and it never touches config.d/.
    Init(config_init::InitArgs),
    /// Print the effective config: `config.yaml` plus `config.d/*.yaml`, merged.
    Show {
        /// Name the file that set each value.
        #[arg(long)]
        origin: bool,
    },
}

fn main() -> ExitCode {
    quiet_on_closed_stdout();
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
    // What a session or pane tde creates names as its parent agent: the one the
    // status log has in this process's pane.
    tde_adapters::mux::set_agent_of_pane(lineage::agent_of_pane);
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
        Command::Hook(ref args) => Ok(hook::run(args, cli.config.as_deref())),
        Command::Setup(ref args) => setup::run(args, cli.config.as_deref()),
        Command::Shell(ShellCommand::Init { shell }) => {
            emit(&shell::init(shell))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Host(ref cmd) => host::run(cmd, &Config::load_from(&config_path()?)?),
        Command::Bookmark(ref cmd) => bookmark::run(cmd, &Config::load_from(&config_path()?)?),
        Command::Jump(ref args) => {
            let path = config_path()?;
            bookmark::jump(&Config::load_from(&path)?, &path, args)
        }
        Command::Keys(ref args) => keys(&config_path()?, cli.config.is_some(), args),
        Command::Snapshot(ref args) => snapshot(&config_path()?, args),
        Command::Daemon(ref args) => daemon::run(&config_path()?, args),
        Command::Mcp(ref args) => mcp::run(&config_path()?, args),
        Command::Push(ref args) => push::run(&config_path()?, args),
        Command::Theme(ref args) => theme(&config_path()?, args),
        Command::Config(ConfigCommand::Schema) => {
            emit(&format!(
                "{}\n",
                serde_json::to_string_pretty(&Config::schema())?
            ))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Config(ConfigCommand::Example) => {
            emit(&Config::example())?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Config(ConfigCommand::Init(ref args)) => config_init::run(args, &config_path()?),
        Command::Configure(ref args) => configure::run(args, &config_path()?),
        Command::Config(ConfigCommand::Path) => {
            emit(&format!("{}\n", config_path()?.display()))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Config(ConfigCommand::Show { origin }) => {
            let layered = tde_core::layers::load(&config_path()?)?;
            emit(&layered.render(origin))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Worktree(ref cmd) => worktree::run(cmd, &config_path()?),
        Command::Context(ref args) => context::run(&config_path()?, args),
        Command::Status(ref args) => status::run(&config_path()?, args),
        Command::Layout(ref args) => layout::run(&config_path()?, args),
        Command::Nav(ref args) => nav::run(&config_path()?, args),
        Command::Dash(ref args) => dash::run(&config_path()?, args),
        Command::Observe(ref args) => observe::run(&config_path()?, args),
        Command::Date(ref args) => date::run(&config_path()?, args),
        Command::Conversation(ref cmd) => conversation::run(cmd, &config_path()?),
        Command::Ticket(ticket::TicketCommand::Schema) => {
            ticket::run(&ticket::TicketCommand::Schema, Path::new(""))
        }
        Command::Ticket(ref cmd) => ticket::run(cmd, &config_path()?),
        Command::Import(ref cmd) => {
            let path = config_path()?;
            project::import(cmd, &Config::load_from(&path)?, &path)
        }
        Command::Doctor => {
            let path = config_path()?;
            let config = Config::load_from(&path)?;
            let path_var = std::env::var_os("PATH");
            let runner =
                tde_adapters::runner::BoundedRunner::new(std::time::Duration::from_secs(2));
            let install =
                install_check::report(path_var.as_deref(), &runner, &std::env::temp_dir());
            emit(&(install + &logos::report(&config, &path)))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::New(ref args) => new::run(args, &config_path()?),
        Command::Cd(ref args) => worktree_new::cd(args),
        Command::Cmd(ref args) => cmd::run(&config_path()?, args),
        Command::Send(ref a) => cmd::verb(&config_path()?, &cmd::Verb::Send(a)),
        Command::Kill(ref a) => cmd::verb(&config_path()?, &cmd::Verb::Kill(a)),
        Command::Rename(ref a) => cmd::verb(&config_path()?, &cmd::Verb::Rename(a)),
        Command::Switch(ref a) => cmd::verb(&config_path()?, &cmd::Verb::Switch(a)),
        Command::Yank(ref a) => cmd::verb(&config_path()?, &cmd::Verb::Yank(a)),
        Command::Run(ref a) => run_action::run(&config_path()?, a),
        Command::Link(ref a) => link::link(a),
        Command::Unlink(ref a) => link::unlink(a),
        Command::Config(ConfigCommand::Check) => {
            let path = config_path()?;
            Config::load_from(&path)?;
            emit(&format!("{}: ok\n", path.display()))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `tde portal --float`: open the portal in the multiplexer's popup or floating layer.
/// The layer runs `tde portal` again with the same flags, so what it shows is what
/// the same command shows in a terminal.
fn portal_float(config: &Config, config_path: &Path, args: &PortalArgs) -> Result<ExitCode> {
    // Fail on an unknown view here, in the terminal the user is looking at, rather
    // than in a layer that closes with the error.
    tde_core::portal_view::resolve(&args.view, &config.views)?;
    // The multiplexer this process runs in, from the environment only (and the
    // client `portal` captured). `default_mux` is for reading sessions from a plain
    // terminal; here it would open a popup on whichever client of the default
    // server was last active.
    let env = Env::from_process();
    let Some(kind) = mux::detect(&env, None, &SystemRunner) else {
        eprintln!(
            "tde portal --float: not inside tmux, Rex or zellij \
             (none of $TMUX, $REX_SESSION, $ZELLIJ is set)"
        );
        return Ok(ExitCode::FAILURE);
    };
    let host = LocalHost::new(SystemRunner, Profile::Personal);
    let m = mux::local(kind, SystemRunner, host.host_id()?, Profile::Personal, env);
    let exe = std::env::current_exe().context("finding the tde binary")?;
    let command = args.child_argv(&exe.display().to_string(), config_path);
    let cwd = std::env::current_dir()
        .ok()
        .map(|d| d.display().to_string());
    // The window the multiplexer reports (this pane may be a narrow split, and a key
    // binding has no terminal); this terminal's width only when it cannot say.
    let cols = m.window_cols().or_else(tde_tui::terminal_cols);
    m.float(&mux::Float {
        title: "tde · portal".to_owned(),
        command,
        cwd,
        cols,
        ..mux::Float::default()
    })?;
    Ok(ExitCode::SUCCESS)
}

fn portal(config_path: &Path, args: &PortalArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    if let Some(c) = &args.client {
        tde_adapters::mux::capture_client(c);
    }
    let args_fake = args.fake;
    if args.float {
        return portal_float(&config, config_path, args);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde portal: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    if !args.fake {
        // Start the daemon if none answers, for the next surface: the portal reads
        // once as it opens, so it has no feed of its own to follow yet.
        feed::start(config_path);
    }
    let view = tde_core::portal_view::resolve(&args.view, &config.views)?.overridden(
        args.mode.map(Into::into),
        args.layout.map(Into::into),
        args.start.map(Into::into),
        args.no_bookmarks,
    );
    let depth = depth::init(args.colors);
    let look = Look::new(
        terminal_theme(&config, depth),
        terminal_glyphs(&config, depth),
    )
    .with_logos_later(logos::plan_later(&config, config_path, args.fake));
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    // The portal is drawn before any of its rows are read: each source (the
    // multiplexer, the agents' statuses, History, the projects, then the bookmarks
    // resolved against them) is read on a worker and fed in as it answers
    // ([`portal_load`]). What stays here is small files: the frecency file (zoxide's
    // scores join it with the projects), the bookmarks and History's state.
    let host = if args.fake {
        tde_core::HostId::new("host-a")
    } else {
        LocalHost::new(SystemRunner, Profile::Personal).host_id()?
    };
    // The frecency file, said once here if it does not read; the one the feed makes
    // with zoxide's scores records its visit problems in the same list.
    let (now, frecency, frecency_problems) = if args.fake {
        (
            FAKE_NOW,
            PersistedFrecency::in_memory(MemoryFrecency::from_visits(mockup_visits())),
            None,
        )
    } else {
        let (frecency, problems, warning) =
            PersistedFrecency::load(&project::frecency_path()?, Vec::new());
        let warned = warning.is_some();
        if let Some(w) = warning {
            eprintln!("tde: {w}");
        }
        (unix_now(), frecency, Some((problems, warned)))
    };
    // Bookmarks: the sample data carries its own; on this machine they are the
    // config's plus the state file's, written back by the portal, and resolved once
    // every source is in.
    let (marks, marks_path, notices) = if args.fake {
        (Marks::from_items(&portal_load::sample()), None, Vec::new())
    } else {
        let (marks, notices) = bookmark::load(&config)?;
        (marks, Some(bookmark::state_path()?), notices)
    };
    let has_marks = !marks.all().is_empty();
    // Pane captures go through a multiplexer handle of their own, on the preview
    // worker, once the sessions (read on a worker, an installed multiplexer only)
    // say which one runs. `--fake` captures nothing and runs no preview command.
    let (preview_source, preview_mux) = if args.fake {
        (PreviewSource::Sample, None)
    } else {
        let (source, slot) = PreviewSource::later();
        (source, Some(slot))
    };
    let mut feed = if args.fake {
        portal_load::Feed::fake(args.delay.stagger(), filter)
    } else {
        portal_load::Feed::live(
            &std::sync::Arc::new(config.clone()),
            config_path.to_path_buf(),
            host.clone(),
            filter,
        )
    }
    .with_marks(has_marks);
    if let Some((problems, warned)) = frecency_problems {
        feed = feed.with_frecency(problems, warned);
    }
    if let Some(slot) = preview_mux {
        feed = feed.with_previews(slot);
    }
    // History's export reads each conversation whole from its agent's store; with
    // the sample data it reads none, and the files go to a temp dir of this process.
    // The agents' homes are guarded either way. It learns the conversations when
    // History arrives.
    let exporter = conversation::Exporter::of(&[], conversation::stores(), !args.fake);
    let mut history_notice: Option<String> = None;
    let (history_marks, history_path, export_dir) = if args.fake {
        (
            HistoryMarks::default(),
            None,
            std::env::temp_dir().join(format!("tde-fake-exports-{}", std::process::id())),
        )
    } else {
        let path = tde_store::state_dir()?.join(tde_core::history_state::FILE);
        // A state file that does not read is shown as a notice on the first screen and
        // not used: the portal still opens, and a change made in it reports the same
        // error instead of replacing the file.
        let marks = HistoryMarks::load(&path).unwrap_or_else(|e| {
            history_notice = Some(format!("{e}: History state not loaded"));
            HistoryMarks::default()
        });
        (marks, Some(path), tde_store::data_dir()?.join("exports"))
    };
    let keymap = Keymap::from_config(&config.keys)
        .with_context(|| format!("{}: keys", config_path.display()))?;
    let mut preview_config = config.preview.clone();
    if args.fake {
        for k in [
            &mut preview_config.session,
            &mut preview_config.pane,
            &mut preview_config.agent,
            &mut preview_config.conversation,
            &mut preview_config.project,
            &mut preview_config.bookmark,
        ] {
            k.command = None;
        }
    }
    // An answer from a card goes out only after a fresh read of its agent: the
    // event log itself here, the sample world (a moment later) with --fake.
    let blocked_on = move |agent: &ItemId| -> tde_tui::card::Read {
        if args_fake {
            nav::fake_blocked_on(Fake::sample(), agent, true)
        } else {
            nav::blocked_now(agent)
        }
    };
    let portal = Portal::new(Entries::default(), now)
        .with_blocked_on(blocked_on)
        .with_live_window(config.agents.live_window.secs())
        .with_frecency(frecency)
        .with_previews(preview_source)
        .with_preview_config(preview_config)
        .with_mode(tui_mode(view.mode))
        .with_bookmarks_pane(view.pane())
        .with_marks(marks, marks_path, &notices)
        .with_history_marks(history_marks, history_path)
        .with_notice(history_notice)
        .with_exporter(exporter, export_dir)
        .with_keymap(keymap)
        .with_multi(args.multi)
        .with_mux_keys(if args.fake {
            RecordingMux::sample().keys()
        } else {
            Vec::new()
        })
        .with_cmd_history(cmd::shared_history(args.fake))
        .with_actions(
            run_action::for_surface(&config, args.fake)
                .map_err(|e| anyhow::anyhow!("{}: {e}", config_path.display()))?,
        );
    // History reads days in the local zone; the demo data in UTC, so the pictures
    // are the same on every machine.
    let portal = if args.fake {
        // The sample exports' folder is named for this process: shown by a fixed
        // label, so every capture reads the same.
        portal
            .with_history(
                tde_core::daterange::FixedZone(0),
                config.ui.week_start,
                &config.history,
            )
            .with_export_label("$TMPDIR/tde-fake-exports")
            // `:e` completes from the sample's invented tree: nothing on disk.
            .with_sample_files()
    } else {
        portal.with_history(local_zone(), config.ui.week_start, &config.history)
    };
    // The demo data sits at a fixed time; a real portal follows the clock.
    let portal = if args.fake {
        portal
    } else {
        portal.with_clock(unix_now)
    };
    let portal = if view.start == ViewStart::Normal {
        portal.with_normal_start()
    } else {
        portal
    };
    let portal = if args.attention {
        portal.with_attention()
    } else {
        portal
    };
    let opts = Options {
        mouse: config.mouse.on(),
        fake: args.fake,
    };
    // What the sources could not read, and what went wrong writing visits: said
    // once the terminal is back. An attach replaces this process, so they are said
    // before it runs.
    let say_problems = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let said = std::rc::Rc::clone(&say_problems);
    let say = move || {
        for p in said.borrow_mut().drain(..) {
            eprintln!("tde: {p}");
        }
    };
    let mut attacher = SayFirst(say, ProcessAttacher);
    let exit = {
        let mut sayer = SayingFeed {
            feed: &mut feed,
            out: std::rc::Rc::clone(&say_problems),
        };
        tde_tui::run_fed(portal, &look, &mut sayer, opts, &mut attacher).context("portal")
    };
    (attacher.0)();
    say_rest(&mut feed);
    let exit = exit?;
    if let Some(targets) = exit.accepted {
        emit(&render_selection(&targets, args.json)?)?;
    }
    Ok(ExitCode::SUCCESS)
}

/// The portal's feed, its warnings and visit problems copied out as they arrive, so
/// an attach (which replaces this process) can say them first.
struct SayingFeed<'a> {
    feed: &'a mut portal_load::Feed,
    out: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

impl tde_tui::portal_feed::PortalFeed for SayingFeed<'_> {
    fn pump(&mut self, portal: &mut Portal) -> bool {
        let changed = self.feed.pump(portal);
        let mut out = self.out.borrow_mut();
        out.extend(self.feed.warnings());
        if let Some(p) = self.feed.problems() {
            out.extend(p.take());
        }
        changed
    }
    fn mux(&mut self) -> &mut dyn MuxActions {
        self.feed.mux()
    }
    fn loading(&self) -> bool {
        self.feed.loading()
    }
}

/// What the feed has left to say after the portal closed.
fn say_rest(feed: &mut portal_load::Feed) {
    for w in feed.warnings() {
        eprintln!("tde: {w}");
    }
    for p in feed.problems().iter().flat_map(|p| p.take()) {
        eprintln!("tde: {p}");
    }
}

/// An [`Attacher`](tde_tui::attach::Attacher) that runs `.0` before it attaches.
struct SayFirst<F: FnMut(), A>(F, A);

impl<F: FnMut(), A: tde_tui::attach::Attacher> tde_tui::attach::Attacher for SayFirst<F, A> {
    fn attach(&mut self, attach: &tde_core::Attach) -> std::io::Error {
        (self.0)();
        self.1.attach(attach)
    }
}

/// `--multi` output: JSON objects with `--json`, else one id per line.
fn render_selection(targets: &[Target], json: bool) -> Result<String> {
    if json {
        let rows: Vec<serde_json::Value> = targets
            .iter()
            .map(|t| serde_json::json!({ "id": t.id.to_string(), "name": t.name, "path": t.path }))
            .collect();
        return Ok(format!("{}\n", serde_json::to_string_pretty(&rows)?));
    }
    Ok(targets.iter().map(|t| format!("{}\n", t.id)).collect())
}

/// A built-in view that gets no bind because the config binds its key itself.
struct Yielded {
    view: String,
    key: String,
    to: &'static str,
}

/// Drop the key of a built-in view when the config itself binds a key sequence that
/// starts with it: in `keys.launch`, `keys.jump`, a view of its own,
/// `keys.nav_toggle`, `keys.attention`, `keys.dash` or `keys.context_toggle`. Built-in keys are one key, so a sequence of
/// the config's such as Rex's `S x` would otherwise share its first key with a
/// built-in's bind on `S`. A built-in's key is a default, so it gives
/// way instead of failing the export. Configs written before the built-in `sessions`
/// view existed hold `launch: ["C-s", "S"]`, and those keep opening the whole portal
/// on `S`. A clash between two keys the config sets is still refused. The views
/// dropped come back too, so the export can say so.
fn yield_built_in_view_keys(
    config: &Config,
    views: Vec<(String, Vec<tde_tui::keys::Key>)>,
) -> (Vec<(String, Vec<tde_tui::keys::Key>)>, Vec<Yielded>) {
    // A key that fails to parse is reported by the export's own parse of it.
    let parsed =
        |keys: &[String], to: &'static str| -> Vec<(Vec<tde_tui::keys::Key>, &'static str)> {
            keys.iter()
                .filter_map(|k| parse_keys(k).ok())
                .map(|k| (k, to))
                .collect()
        };
    let own_views: Vec<String> = config
        .views
        .values()
        .filter_map(|v| v.key.clone())
        .collect();
    let mut taken = parsed(&config.keys.launch, "keys.launch");
    taken.extend(parsed(&config.keys.jump, "keys.jump"));
    taken.extend(parsed(&own_views, "a view of the config's own"));
    taken.extend(parsed(&config.keys.nav_toggle, "keys.nav_toggle"));
    taken.extend(parsed(&config.keys.attention, "keys.attention"));
    taken.extend(parsed(&config.keys.dash, "keys.dash"));
    taken.extend(parsed(&config.keys.context_toggle, "keys.context_toggle"));
    let mut kept = Vec::new();
    let mut yielded = Vec::new();
    for (name, k) in views {
        let by = if config.views.contains_key(&name) {
            None
        } else {
            taken
                .iter()
                .find(|(t, _)| t.first() == k.first())
                .map(|(_, to)| *to)
        };
        match by {
            Some(to) => yielded.push(Yielded {
                view: name,
                key: tde_tui::keys::format_keys(&k),
                to,
            }),
            None => kept.push((name, k)),
        }
    }
    (kept, yielded)
}

/// One comment line per built-in view that gave its key away, in the bind file's
/// own comment syntax (`#` for tmux, `--` for Rex's Lua).
fn yielded_note(yielded: &[Yielded], comment: &str) -> String {
    yielded
        .iter()
        .map(|y| {
            format!(
                "{comment} tde: the built-in {} view has no bind: {} is in {}.\n",
                y.view, y.key, y.to
            )
        })
        .collect()
}

/// The keys `tde keys export` binds, checked the way the export checks them, and
/// the built-in views that gave their key away. `tde keys --check` reads the same.
fn export_keys(config_path: &Path, config: &Config) -> Result<(bindfiles::Exports, Vec<Yielded>)> {
    use tde_core::custom_actions::binds::{Scope, Surface as MenuSurface};
    // Your actions' keys, every scope; a `bind:` on a key tde binds needs `override`.
    let bound = tde_tui::custom::bindings(config)
        .map_err(|e| anyhow::anyhow!("{}: {e}", config_path.display()))?;
    let launch = config
        .keys
        .launch
        .iter()
        .map(|k| parse_keys(k).with_context(|| format!("keys.launch: {k}")))
        .collect::<Result<Vec<_>>>()?;
    let views = tde_core::portal_view::all(&config.views);
    let views = views
        .iter()
        .filter_map(|(name, v)| Some((name, v.key.as_ref()?)))
        .map(|(name, k)| {
            Ok((
                name.clone(),
                parse_keys(k).with_context(|| format!("views.{name}.key: {k}"))?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let (views, yielded) = yield_built_in_view_keys(config, views);
    let jump = config
        .keys
        .jump
        .iter()
        .map(|k| parse_keys(k).with_context(|| format!("keys.jump: {k}")))
        .collect::<Result<Vec<_>>>()?;
    if let Some(dup) = bindfiles::duplicate_bind_all(&launch, &views, &jump) {
        anyhow::bail!("{}: {dup}", config_path.display());
    }
    // The nav toggle (decision 42): one entry, one or two keys after the prefix.
    let nav_toggle = match config.keys.nav_toggle.as_slice() {
        [] => Vec::new(),
        [one] => parse_keys(one).with_context(|| format!("keys.nav_toggle: {one}"))?,
        _ => anyhow::bail!(
            "{}: keys.nav_toggle: one entry, the keys after the prefix",
            config_path.display()
        ),
    };
    if let Some(first) = nav_toggle.first() {
        let taken = launch
            .iter()
            .chain(jump.iter())
            .chain(views.iter().map(|(_, k)| k))
            .any(|k| k.first() == Some(first));
        if taken {
            anyhow::bail!(
                "{}: keys.nav_toggle starts with {first}, which another tde bind uses",
                config_path.display()
            );
        }
    }
    // The attention key (story tde-attention-cycle): one entry, one or two keys. It
    // may share its first key with the nav toggle's (`a n`, `a a`: one key table).
    let attention = match config.keys.attention.as_slice() {
        [] => Vec::new(),
        [one] => parse_keys(one).with_context(|| format!("keys.attention: {one}"))?,
        _ => anyhow::bail!(
            "{}: keys.attention: one entry, the keys after the prefix",
            config_path.display()
        ),
    };
    if let Some(first) = attention.first() {
        let taken = launch
            .iter()
            .chain(jump.iter())
            .chain(views.iter().map(|(_, k)| k))
            .any(|k| k.first() == Some(first));
        let nav_clash = match (nav_toggle.as_slice(), attention.as_slice()) {
            ([n], a) => n == first && !a.is_empty(),
            ([n1, n2], [a1, a2]) => n1 == a1 && n2 == a2,
            ([n1, _], [a1]) => n1 == a1,
            _ => false,
        };
        if taken || nav_clash {
            anyhow::bail!(
                "{}: keys.attention starts with {first}, which another tde bind uses",
                config_path.display()
            );
        }
    }
    // The dashboard's key: one entry, one or two keys. Like the attention key it
    // may share its first key with the nav toggle's or the attention key's (`a d`
    // beside `a n` and `a a`: one key table), but never be either of them.
    let dash = match config.keys.dash.as_slice() {
        [] => Vec::new(),
        [one] => parse_keys(one).with_context(|| format!("keys.dash: {one}"))?,
        _ => anyhow::bail!(
            "{}: keys.dash: one entry, the keys after the prefix",
            config_path.display()
        ),
    };
    if let Some(first) = dash.first() {
        let taken = launch
            .iter()
            .chain(jump.iter())
            .chain(views.iter().map(|(_, k)| k))
            .any(|k| k.first() == Some(first));
        let clash = |other: &[tde_tui::keys::Key]| match (other, dash.as_slice()) {
            ([o], _) => o == first,
            ([o1, o2], [d1, d2]) => o1 == d1 && o2 == d2,
            ([o1, _], [d1]) => o1 == d1,
            _ => false,
        };
        if taken || clash(&nav_toggle) || clash(&attention) {
            anyhow::bail!(
                "{}: keys.dash starts with {first}, which another tde bind uses",
                config_path.display()
            );
        }
    }
    // The sidebar toggle: one entry, one or two keys. Like the dashboard's it may
    // share its first key with another `a` bind (`a c` beside `a n`), but never be
    // one of them.
    let context_toggle = match config.keys.context_toggle.as_slice() {
        [] => Vec::new(),
        [one] => parse_keys(one).with_context(|| format!("keys.context_toggle: {one}"))?,
        _ => anyhow::bail!(
            "{}: keys.context_toggle: one entry, the keys after the prefix",
            config_path.display()
        ),
    };
    if let Some(first) = context_toggle.first() {
        let taken = launch
            .iter()
            .chain(jump.iter())
            .chain(views.iter().map(|(_, k)| k))
            .any(|k| k.first() == Some(first));
        let clash = |other: &[tde_tui::keys::Key]| match (other, context_toggle.as_slice()) {
            ([o], _) => o == first,
            ([o1, o2], [c1, c2]) => o1 == c1 && o2 == c2,
            ([o1, _], [c1]) => o1 == c1,
            _ => false,
        };
        // In the nav's two-key table, `b` is the export's own `tde nav --back`.
        let back = matches!(
            (nav_toggle.as_slice(), context_toggle.as_slice()),
            ([n1, n2], [c1, tde_tui::keys::Key::Char('b')])
                if n1 == c1 && *n2 != tde_tui::keys::Key::Char('b')
        );
        if back {
            anyhow::bail!(
                "{}: keys.context_toggle: {} is the nav's back key (`tde nav --back`)",
                config_path.display(),
                tde_tui::keys::format_keys(&context_toggle)
            );
        }
        if taken || clash(&nav_toggle) || clash(&attention) || clash(&dash) {
            anyhow::bail!(
                "{}: keys.context_toggle starts with {first}, which another tde bind uses",
                config_path.display()
            );
        }
    }
    let exports = bindfiles::Exports {
        launch,
        views,
        jump,
        nav_toggle,
        attention,
        dash,
        context_toggle,
        // `prefix :` in Rex and tmux alike (decision 22): not a config key.
        command: vec![tde_tui::keys::Key::Char(':')],
        actions: bound
            .iter()
            .filter(|b| b.scope == Scope::Global)
            .map(|b| (b.action.clone(), b.key))
            .collect(),
        root: bound
            .iter()
            .filter(|b| b.scope == Scope::Root)
            .map(|b| (b.action.clone(), b.key, b.entry.clone()))
            .collect(),
        inside: bound
            .iter()
            .filter(|b| matches!(b.scope, Scope::Portal | Scope::Nav | Scope::Context))
            .cloned()
            .collect(),
        menu_only: [MenuSurface::Nav, MenuSurface::Context]
            .into_iter()
            .flat_map(|s| {
                tde_core::custom_actions::binds::menu_actions(s, &config.menus, &config.actions)
                    .into_iter()
                    .map(move |n| (s, n))
            })
            .collect(),
    };
    // The sub-prefix's own keys (decision 46) are tde's, and every key after it
    // must be one the which-key can replay.
    exports
        .check_sub_keys()
        .map_err(|e| anyhow::anyhow!("{}: {e}", config_path.display()))?;
    Ok((exports, yielded))
}

/// The actions `tde keys --which-key --actions --fake` lists when no `--config` (or
/// `TDE_CONFIG`) names a file: sample ones, never this machine's config.
const SAMPLE_ACTIONS: &str = "\
actions:
  - {name: lazygit, run: lazygit, key: g}
  - {name: review, run: 'tuicr {mr}', key: r}
  - {name: logs, run: 'less +F {file}', key: l}
";

/// `tde keys` and its surfaces. `explicit`: `--config` or `TDE_CONFIG` named the
/// file, which `--which-key --fake` may then read; else it reads none.
fn keys(config_path: &Path, explicit: bool, args: &KeysArgs) -> Result<ExitCode> {
    // `--fake` reads no config but the one `--config` names, and the menu none at
    // all: the screenshots never show this machine's config.
    let config = if args.fake && (args.menu || !explicit) {
        if args.actions {
            Config::parse(SAMPLE_ACTIONS, Path::new("sample-actions.yaml"))?
        } else {
            Config::default()
        }
    } else {
        Config::load_from(config_path)?
    };
    let keymap = Keymap::from_config(&config.keys)
        .with_context(|| format!("{}: keys", config_path.display()))?;
    let nav_keys = tde_tui::nav::NavKeys::from_config(&config.keys)
        .with_context(|| format!("{}: keys.nav", config_path.display()))?;
    let observe_keys = tde_tui::observe::ObserveKeys::from_config(&config.keys)
        .with_context(|| format!("{}: keys.observe", config_path.display()))?;
    if let Some(KeysCommand::Export { mux }) = &args.command {
        let (e, yielded) = export_keys(config_path, &config)?;
        emit(&match mux {
            MuxArg::Tmux => {
                e.tmux_text(&yielded_note(&yielded, "#"))
                    .map_err(|(what, err)| anyhow::Error::new(err).context(what))?
                    + &e.tmux_session_picker()
            }
            MuxArg::Rex => e.rex_text(keymap.prefix(), &yielded_note(&yielded, "--")),
        })?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.check {
        return check_keys(config_path, &config, &keymap, args);
    }
    if args.which_key {
        // `--fake` shows the default keys; with `--actions` it keeps the actions of
        // the file `--config` names (else the samples above), and their keys, which
        // is all that list shows.
        let config = match (args.fake, args.actions) {
            (false, _) => config,
            (true, false) => Config::default(),
            (true, true) => Config {
                actions: config.actions,
                keys: tde_core::KeysConfig {
                    global: config.keys.global,
                    ..tde_core::KeysConfig::default()
                },
                ..Config::default()
            },
        };
        return which_key(
            config_path,
            &config,
            args.tmux_option.as_deref(),
            args.actions,
        );
    }
    if args.menu {
        return keys_menu::run(config_path, config, args);
    }
    keys_list(config_path, &config, &keymap, &nav_keys, &observe_keys)
}

/// `tde keys`: every key as a list, for a pager. `tde keys --menu` prints it too
/// when it is not on a terminal.
fn keys_list(
    config_path: &Path,
    config: &Config,
    keymap: &Keymap,
    nav_keys: &tde_tui::nav::NavKeys,
    observe_keys: &tde_tui::observe::ObserveKeys,
) -> Result<ExitCode> {
    // An export error (a sub-prefix key a configured bind takes) is the config's
    // to fix: list the rest, then say so and fail, as `tde keys export` does.
    let (sub, failed) = match export_keys(config_path, config) {
        Ok((e, _)) => (render_sub_keys(&e) + &render_action_binds(&e), None),
        Err(e) => (String::new(), Some(e)),
    };
    emit(
        &(render_keys(keymap)
            + &render_nav_keys(nav_keys)
            + &render_observe_keys(observe_keys)
            + &sub),
    )?;
    if let Some(e) = failed {
        eprintln!("tde keys: {e:#}");
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// The keys after the sub-prefix (decision 46), as which-key shows them.
fn render_sub_keys(e: &bindfiles::Exports) -> String {
    let Some(sub) = e.sub_prefix() else {
        return String::new();
    };
    let mut out = format!("\nAFTER PREFIX {sub}     WHAT\n");
    for entry in e.sub_entries() {
        let note = if entry.live { "" } else { " (not yet)" };
        let _ = writeln!(
            out,
            "{:<18} {}{note}",
            format!("{sub} {}", entry.key),
            entry.label
        );
    }
    for (name, key) in &e.actions {
        let _ = writeln!(out, "{:<18} tde run {name}", format!("{sub} x {key}"));
    }
    out
}

/// Your actions' keys with no prefix and inside the surfaces, and the actions in
/// the nav's and the sidebar's menus, for `tde keys`.
fn render_action_binds(e: &bindfiles::Exports) -> String {
    if e.root.is_empty() && e.inside.is_empty() && e.menu_only.is_empty() {
        return String::new();
    }
    let mut out = format!("\n{:<20} {:<18} {}\n", "YOUR ACTIONS", "KEYS", "WHERE");
    for (name, key, by) in &e.root {
        let _ = writeln!(
            out,
            "{name:<20} {:<18} any pane, no prefix ({by})",
            key.to_string()
        );
    }
    for b in &e.inside {
        let _ = writeln!(
            out,
            "{:<20} {:<18} {} ({})",
            b.action,
            b.key.to_string(),
            b.scope.label(),
            b.entry
        );
    }
    for (surface, name) in &e.menu_only {
        let _ = writeln!(
            out,
            "{name:<20} {:<18} menus.{}",
            format!(":run {name}"),
            surface.name()
        );
    }
    out
}

/// `tde keys --which-key`: show which-key, then leave the chosen key, as
/// [`bindfiles::which_key_replay`] writes it, in the tmux option `option` the bind
/// line replays it from. Without `option` the key is printed instead.
fn which_key(
    config_path: &Path,
    config: &Config,
    option: Option<&str>,
    actions: bool,
) -> Result<ExitCode> {
    use std::io::IsTerminal as _;
    let (e, _) = export_keys(config_path, config)?;
    let Some(sub) = e.sub_prefix() else {
        eprintln!("tde keys --which-key: keys.nav_toggle is one key, so there is no sub-prefix");
        return Ok(ExitCode::FAILURE);
    };
    // `prefix a x`: your actions' keys, replayed in their own table.
    let (title, entries) = if actions {
        if e.actions.is_empty() {
            eprintln!("tde keys --which-key --actions: no action has a key after prefix {sub} x");
            return Ok(ExitCode::FAILURE);
        }
        (format!("{sub} x"), e.action_entries())
    } else {
        (sub.to_string(), e.sub_entries())
    };
    if let Some(o) = option
        && !o.starts_with('@')
    {
        eprintln!("tde keys --which-key: --tmux-option {o}: a tmux user option starts with @");
        return Ok(ExitCode::FAILURE);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde keys --which-key: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let depth = depth::init_quiet(None);
    let look = Look::new(
        terminal_theme(config, depth),
        terminal_glyphs(config, depth),
    );
    let chosen = tde_tui::run_which_key(tde_tui::whichkey::WhichKey::new(title, entries), &look)?;
    let Some(key) = chosen else {
        return Ok(ExitCode::SUCCESS);
    };
    // Every key in the table replays: `Exports::check_sub_keys` refused any other.
    let Some(replay) = bindfiles::which_key_replay(key) else {
        eprintln!("tde keys --which-key: {key} cannot be replayed");
        return Ok(ExitCode::FAILURE);
    };
    let Some(option) = option else {
        // No option to leave it in (outside the bind line): say the key instead.
        println!("{key}");
        return Ok(ExitCode::SUCCESS);
    };
    if !tmux_set_option(option, &replay) {
        eprintln!("tde keys --which-key: tmux set-option {option} failed");
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// Leave `value` in the global tmux user option `option`, for a bind line to read
/// once its popup closed (`tde keys --which-key`, `tde keys --menu`).
fn tmux_set_option(option: &str, value: &str) -> bool {
    std::process::Command::new("tmux")
        .args(["set-option", "-g", option, value])
        .status()
        .is_ok_and(|s| s.success())
}

/// One surface's actions and their keys, as `tde keys` lists them: a heading,
/// one line per action (its name, its keys, what it does), then `note`.
fn render_action_keys<A: Copy>(
    heading: &str,
    actions: &[A],
    row: impl Fn(A) -> (&'static str, Vec<String>, &'static str),
    note: &str,
) -> String {
    let mut out = format!("\n{:<20} {:<18} {}\n", heading, "KEYS", "WHAT");
    for a in actions {
        let (name, keys, what) = row(*a);
        let _ = writeln!(out, "{:<20} {:<18} {}", name, keys.join("  "), what);
    }
    out.push_str(note);
    out.push('\n');
    out
}

/// The nav's actions and their keys (`keys.nav`).
fn render_nav_keys(keys: &tde_tui::nav::NavKeys) -> String {
    render_action_keys(
        "NAV",
        &tde_tui::nav::NavAction::ALL,
        |a| (a.name(), keys.keys_for(a), a.what()),
        "In the nav, 1-3 answer a blocked agent's card.",
    )
}

/// `tde observe`'s actions and their keys (`keys.observe`).
fn render_observe_keys(keys: &tde_tui::observe::ObserveKeys) -> String {
    render_action_keys(
        "OBSERVE",
        &tde_tui::observe::ObserveAction::ALL,
        |a| (a.name(), keys.keys_for(a), a.what()),
        "In tde observe, the search line and the edited command keep their keys.",
    )
}

/// Every action with its normal and insert keys, and History's own.
fn render_keys(keymap: &Keymap) -> String {
    let mut out = format!(
        "{:<20} {:<18} {:<18} {:<10} {}\n",
        "ACTION", "NORMAL", "INSERT", "HISTORY", "WHAT"
    );
    for a in Action::ALL {
        let n = keymap.keys_for(KeyContext::Normal, *a);
        let i = keymap.keys_for(KeyContext::Insert, *a).join("  ");
        // History inherits the normal keys it does not shadow: the column is blank
        // when History has the same keys, lists them when they differ (`tde:top`
        // keeps only `home`, since `g` groups there), and says `—` when none is left.
        let hk = keymap.keys_for(KeyContext::History, *a);
        let h: Vec<String> = if hk == n {
            Vec::new()
        } else if hk.is_empty() {
            vec!["—".to_owned()]
        } else {
            hk
        };
        // An action with no normal key of its own is the actions key, then its
        // letter in the menu, as the portal's `?` list shows it: `a a` sends to the
        // agent (decision 57 as amended).
        let n = if n.is_empty() {
            let menu = tde_tui::portal::MENU.iter().map(|(k, a, _)| (*k, *a));
            tde_tui::portal::menu_chord(keymap, menu, *a)
                .into_iter()
                .collect()
        } else {
            n
        };
        let _ = writeln!(
            out,
            "{:<20} {:<18} {:<18} {:<10} {}",
            a.name(),
            n.join("  "),
            i,
            h.join("  "),
            a.what()
        );
    }
    let _ = writeln!(
        out,
        "\nprefix {} is never bound. In insert mode, unbound characters are typed.",
        tde_tui::keys::format_keys(keymap.prefix())
    );
    out
}

fn check_keys(
    config_path: &Path,
    config: &Config,
    keymap: &Keymap,
    args: &KeysArgs,
) -> Result<ExitCode> {
    let from_config =
        |v: &Option<String>| v.as_deref().map(|p| resolve_config_path(p, config_path));
    let files: Vec<(&str, PathBuf)> = [
        (
            "rex",
            args.rex.clone().or_else(|| from_config(&config.keys.rex)),
        ),
        (
            "tmux",
            args.tmux.clone().or_else(|| from_config(&config.keys.tmux)),
        ),
    ]
    .into_iter()
    .filter_map(|(m, p)| p.map(|p| (m, p)))
    .collect();
    // What the export binds in the prefix table (story tde-keys-check-prefix): tmux
    // binds the key after its prefix, Rex the whole sequence after tde's `prefix`. A
    // config the export refuses fails here, before any collision is listed.
    let (exports, _) = export_keys(config_path, config)?;
    let exported = |mux: &str| exports.prefix_keys(mux, keymap.prefix());
    // A tde line counts as the export's own only if it binds what the export binds
    // now (story tde-keys-check-followups); any other tde line is stale.
    let own = |mux: &str| exports.own(mux, keymap.prefix());
    let prefix_hits = |binds: &MuxBinds| {
        bindfiles::prefix_collisions(&exported(binds.mux), &own(binds.mux), binds)
    };
    let live = live_keys();
    // A key both a bind file and the live server hold is listed once, under the
    // file, naming both; the live section lists what only the server holds.
    let (mut live_hits, mut live_taken) = match &live {
        Live::Binds(b) => (bindfiles::collisions(keymap, b), prefix_hits(b)),
        _ => (Vec::new(), Vec::new()),
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if files.is_empty() && !matches!(live, Live::Binds(_)) {
        anyhow::bail!(
            "keys --check: no bind files and no live multiplexer ({}); pass --rex or --tmux, or set keys.rex or keys.tmux",
            live.note()
        );
    }
    let mut out = String::new();
    let mut found = 0;
    // The action collisions a bind file reported, by key and entry: the live
    // section does not list them again.
    let mut mine_seen: Vec<String> = Vec::new();
    for (mux, path) in files {
        let binds = if mux == "rex" {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            bindfiles::parse_rex(&text)
        } else {
            bindfiles::read_tmux(&path, home.as_deref()).map_err(anyhow::Error::msg)?
        };
        let shown = path.display().to_string();
        let mut hits = bindfiles::collisions(keymap, &binds);
        let mut taken = prefix_hits(&binds);
        if matches!(&live, Live::Binds(b) if b.mux == mux) {
            bindfiles::merge_live(&mut hits, &mut live_hits);
            bindfiles::merge_live_prefix(&mut taken, &mut live_taken);
        }
        found += bindfiles::describe(&hits, &shown).len();

        let _ = writeln!(
            out,
            "{mux}: {} ({} with no prefix, prefix {})",
            shown,
            plural_keys(binds.root.len()),
            binds
                .prefix
                .iter()
                .map(|k| bindfiles::to_tmux(*k))
                .collect::<Vec<_>>()
                .join(" ")
        );
        for line in bindfiles::describe(&hits, &shown) {
            let _ = writeln!(out, "  {line}");
        }
        let taken = bindfiles::describe_prefix(&taken, &shown);
        found += taken.len();
        for line in taken {
            let _ = writeln!(out, "  {line}");
        }
        // Your actions' keys: a root key, or one inside a surface, that the
        // multiplexer takes first.
        for (who, line) in bindfiles::action_collisions(&exports, &binds, &shown) {
            found += 1;
            mine_seen.push(who);
            let _ = writeln!(out, "  {line}");
        }
        for (file, line, text) in &binds.skipped {
            let at = file.as_deref().unwrap_or(&shown);
            let _ = writeln!(out, "  not checked ({at}:{line}): {text}");
        }
    }
    match &live {
        Live::Binds(binds) => {
            let lines = bindfiles::describe(&live_hits, "");
            found += lines.len();
            let _ = writeln!(
                out,
                "{} root (live): {} with no prefix",
                binds.mux,
                plural_keys(binds.root.len())
            );
            for line in lines {
                let _ = writeln!(out, "  {line}");
            }
            for (_, _, text) in &binds.skipped {
                let _ = writeln!(out, "  not checked (live): {text}");
            }
            let taken = bindfiles::describe_prefix(&live_taken, "");
            found += taken.len();
            let _ = writeln!(
                out,
                "{} prefix (live): {} bound after the prefix",
                binds.mux,
                plural_keys(binds.table.len())
            );
            for line in taken {
                let _ = writeln!(out, "  {line}");
            }
            for (_, line) in bindfiles::action_collisions(&exports, binds, "")
                .into_iter()
                .filter(|(who, _)| !mine_seen.contains(who))
            {
                found += 1;
                let _ = writeln!(out, "  {line}");
            }
        }
        other => {
            let _ = writeln!(out, "live: {}; checked bind files only", other.note());
        }
    }
    if found == 0 {
        out.push_str("no collisions\n");
    } else {
        let _ = writeln!(
            out,
            "{found} collision{}",
            if found == 1 { "" } else { "s" }
        );
    }
    emit(&out)?;
    Ok(if found == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// What `tde keys --check` learned from the running multiplexer (decision 57).
enum Live {
    /// Not inside a multiplexer, and `default_mux` names none.
    Outside,
    /// The multiplexer would not say, for example no server answered.
    Failed(String),
    /// The root and prefix tables, read-only.
    Binds(MuxBinds),
}

impl Live {
    fn note(&self) -> String {
        match self {
            Self::Outside => "not inside a multiplexer".to_owned(),
            Self::Failed(why) => why.clone(),
            Self::Binds(b) => format!("{} root and prefix tables read", b.mux),
        }
    }
}

/// The live root and prefix bindings of this context's multiplexer: env detection
/// only: outside a multiplexer there is nothing live to read, and `default_mux` must
/// not send this check to a server tde is not in. Read-only (`tmux list-keys -T root`
/// and `-T prefix`).
fn live_keys() -> Live {
    match env_mux() {
        Ok(Some(mux)) => read_live_binds(mux.as_ref()),
        Ok(None) => Live::Outside,
        Err(e) => Live::Failed(e.to_string()),
    }
}

/// A multiplexer the environment names that could not be opened: which one it is,
/// kept so a caller still knows where it runs, and why.
#[derive(Debug, Clone)]
struct EnvMuxError {
    kind: tde_core::MuxKind,
    error: String,
}

impl std::fmt::Display for EnvMuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.error)
    }
}

/// The multiplexer this process runs inside, by its environment only (never
/// `default_mux`): `None` outside every one. An error only after one was detected,
/// and it carries that one's kind.
fn env_mux() -> Result<Option<Box<dyn mux::Mux>>, EnvMuxError> {
    let env = Env::from_process();
    let Some(kind) = mux::detect(&env, None, &SystemRunner) else {
        return Ok(None);
    };
    let host = LocalHost::new(SystemRunner, Profile::Personal);
    let id = host.host_id().map_err(|e| EnvMuxError {
        kind,
        error: e.to_string(),
    })?;
    Ok(Some(mux::local(
        kind,
        SystemRunner,
        id,
        Profile::Personal,
        env,
    )))
}

/// Read one multiplexer's root and prefix tables. Split out so tests drive it with
/// fixtures.
fn read_live_binds(mux: &dyn mux::Mux) -> Live {
    let kind = mux.kind();
    let all = match mux.bindings() {
        Ok(all) => all,
        Err(e) => return Live::Failed(format!("{kind} key bindings not read: {e}")),
    };
    let mut root = Vec::new();
    let mut prefix = Vec::new();
    for b in all.into_iter().filter(|b| !b.is_mouse()) {
        match b.table {
            mux::KeyTable::Root => root.push((b.keys, b.command)),
            // tmux writes a prefix-table key after the prefix (`C-b c`); Rex writes
            // the whole sequence (`ctrl+b>c`), which is how its table is kept.
            mux::KeyTable::Prefix => {
                let keys = match kind {
                    tde_core::MuxKind::Rex => b.keys,
                    _ => tde_tui::keymenu::after_prefix(&b.keys, false),
                };
                prefix.push((keys, b.command));
            }
            mux::KeyTable::Other(_) => {}
        }
    }
    Live::Binds(bindfiles::live_binds(kind.name(), &root, &prefix))
}

fn plural_keys(n: usize) -> String {
    if n == 1 {
        "1 key".to_owned()
    } else {
        format!("{n} keys")
    }
}

/// This machine as the portal sees it: its items, the session tde runs in, and the
/// multiplexer to act with.
struct Local {
    items: Vec<Item>,
    current: Option<ItemId>,
    /// `None` outside every multiplexer with `default_mux: none`, or when the
    /// multiplexer is not installed: the portal's actions then say so.
    mux: Option<Box<dyn mux::Mux>>,
}

/// This machine: its host item, the sessions of the one multiplexer of this context
/// (decision 12), and the session tde runs in. Outside every multiplexer with
/// `default_mux: none`, only the host. A multiplexer that cannot be read is
/// reported and skipped, so the portal still opens; one that is not installed is
/// skipped quietly.
fn local(config: &Config) -> Result<Local> {
    local_with(config, &mut |w| eprintln!("tde: {w}"))
}

/// [`local`], with each problem it skips past handed to `warn` instead of printed:
/// for a surface that owns the screen (the context sidebar re-reads every few
/// seconds on the alternate screen, where printed text would land on top of it).
fn local_with(config: &Config, warn: &mut dyn FnMut(String)) -> Result<Local> {
    local_in(config, Env::from_process(), true, warn)
}

/// How long all the reads of one snapshot may take together: the host, the
/// multiplexer and git. A wedged tmux server then fails the snapshot, which the
/// next one tries again, instead of freezing every surface on its last; a git
/// that runs out of time leaves its session unplaced for that snapshot. Under the
/// nav's own 5-second deadline for a snapshot.
const SNAPSHOT_BUDGET: std::time::Duration = std::time::Duration::from_secs(4);

/// [`local_with`] in a given environment: `tde jump --client` adds the tmux client.
///
/// `shared` reads through the daemon or this process's poller; without it the
/// multiplexer is read now, for a command that acts on what it reads at once
/// (`tde jump`, maybe right after `tde new`).
fn local_in(
    config: &Config,
    env: Env,
    shared: bool,
    warn: &mut dyn FnMut(String),
) -> Result<Local> {
    let LocalRead {
        items,
        current,
        mux: kind,
        host,
    } = read_local(config, env.clone(), shared, warn)?;
    let mux = kind.map(|kind| mux::local(kind, SystemRunner, host, Profile::Personal, env));
    Ok(Local {
        items,
        current,
        mux,
    })
}

/// [`Local`] as a worker reads it: the multiplexer by kind (a [`mux::Mux`] stays on
/// the thread that made it), with the host it runs on.
#[derive(Debug, Clone)]
pub(crate) struct LocalRead {
    pub(crate) items: Vec<Item>,
    pub(crate) current: Option<ItemId>,
    /// The multiplexer, when one is installed.
    pub(crate) mux: Option<tde_core::MuxKind>,
    pub(crate) host: tde_core::HostId,
}

/// [`local_in`]'s reads, on any thread.
pub(crate) fn read_local(
    config: &Config,
    env: Env,
    shared: bool,
    warn: &mut dyn FnMut(String),
) -> Result<LocalRead> {
    let read = tde_adapters::BoundedRunner::within(SNAPSHOT_BUDGET);
    let host = LocalHost::new(read.clone(), Profile::Personal);
    let mut items = host.snapshot()?;
    let host_id = host.host_id()?;
    let Some(kind) = mux::detect(&env, config.default_mux.kind(), &read) else {
        return Ok(LocalRead {
            items,
            current: None,
            mux: None,
            host: host_id,
        });
    };
    // Read with a deadline; what acts later (attach, send keys, kill) runs as long
    // as it needs.
    let reader = mux::local(
        kind,
        read.clone(),
        host_id.clone(),
        Profile::Personal,
        env.clone(),
    );
    // From the daemon when one serves this server, else through this process's
    // own poller ([`panes`]).
    let (current, installed) = read_mux_with(
        reader.as_ref(),
        || {
            if shared {
                panes::read(kind, &env, reader.as_ref())
            } else {
                panes::read_now(reader.as_ref())
            }
        },
        &mut items,
        warn,
    )?;
    // Each session under the checkout it runs in, a linked worktree's under its main
    // checkout's project, so every surface groups it with its repo.
    static REPOS: std::sync::OnceLock<tde_adapters::projects::link::RepoCache> =
        std::sync::OnceLock::new();
    tde_adapters::projects::link::link_sessions(
        &read,
        REPOS.get_or_init(Default::default),
        &mut items,
    );
    Ok(LocalRead {
        items,
        current,
        mux: installed.then_some(kind),
        host: host_id,
    })
}

/// One multiplexer's items into `items`, and the session tde runs in. Problems go
/// to `warn`, except a multiplexer that is not installed, which is skipped quietly
/// (the second value is then false). A read that took too long is an error: the
/// sessions are not gone, only unread, so the caller keeps what it last had.
#[cfg(test)]
fn read_mux(
    mux: &dyn mux::Mux,
    items: &mut Vec<Item>,
    warn: &mut dyn FnMut(String),
) -> Result<(Option<ItemId>, bool)> {
    read_mux_with(mux, || panes::read_now(mux), items, warn)
}

/// [`read_mux`] with the tree from `read`: the daemon's, or a poller's. With the
/// daemon's, the session tde runs in is found in the tree, not asked of tmux.
fn read_mux_with(
    mux: &dyn mux::Mux,
    read: impl FnOnce() -> Result<panes::Read, std::sync::Arc<AdapterError>>,
    items: &mut Vec<Item>,
    warn: &mut dyn FnMut(String),
) -> Result<(Option<ItemId>, bool)> {
    let kind = mux.kind();
    let timed_out = |e: &AdapterError| matches!(e, AdapterError::Spawn { source, .. } if source.kind() == io::ErrorKind::TimedOut);
    let missing = |e: &AdapterError| matches!(e, AdapterError::Spawn { source, .. } if source.kind() == io::ErrorKind::NotFound);
    let mut report = |e: &AdapterError| {
        if !missing(e) {
            warn(format!("{kind}: {e}"));
        }
    };
    let mut installed = true;
    let mut daemon_current = None;
    match read() {
        Ok(found) => {
            if let Some(own) = mux.own_pane().filter(|_| found.active.is_some()) {
                daemon_current = panes::session_of(&found.items, &own);
            }
            items.extend(found.items);
            for e in found.warnings {
                // Part of the snapshot unread (zellij reads each session's panes on
                // its own): the same as all of it.
                if timed_out(&e) {
                    anyhow::bail!("{kind}: {e}");
                }
                report(&e);
            }
        }
        Err(e) if timed_out(&e) => anyhow::bail!("{kind}: {e}"),
        Err(e) => {
            installed = !missing(&e);
            report(&e);
        }
    }
    if daemon_current.is_some() {
        return Ok((daemon_current, installed));
    }
    let current = mux.current().unwrap_or_else(|e| {
        report(&e);
        None
    });
    Ok((current, installed))
}

/// Now, in seconds since the Unix epoch.
fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The agents on `host` whose done result the user has seen, from the last week of
/// the event log (decision 26), keyed by agent item id.
fn viewed_agents(host: &tde_core::HostId) -> Result<HashSet<tde_core::ItemId>> {
    let dir = tde_store::state_dir()?;
    let events = tde_store::EventLog::new(&dir)
        .read_recent(7)
        .context("reading the event log")?;
    let mut statuses = tde_store::Statuses::fold(&events);
    // Hermes sessions get their pane from tde's launch record. Pane argv (the second
    // source) needs the mux adapters, so none is passed yet.
    let launches = tde_store::hermes::Launches::new(&dir)
        .read()
        .context("reading the launch record")?;
    tde_store::hermes::attach_panes(&mut statuses, &launches, &[]);
    Ok(statuses.viewed(host))
}

fn snapshot(config_path: &Path, args: &SnapshotArgs) -> Result<ExitCode> {
    if args.schema {
        emit(&format!(
            "{}\n",
            serde_json::to_string_pretty(&Snapshot::schema())?
        ))?;
        return Ok(ExitCode::SUCCESS);
    }
    let filter = args
        .profile
        .map_or(ProfileFilter::ALL, |p| ProfileFilter::only(p.into()));
    let snapshot = build_snapshot(config_path, args.fake, filter)?;
    if args.json {
        emit(&format!("{}\n", serde_json::to_string_pretty(&snapshot)?))?;
    } else {
        emit(&render_snapshot(&snapshot))?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Every local item as a [`Snapshot`], as `tde snapshot` and `get snapshot` give it:
/// the sample data with `fake`. Warnings go to stderr.
pub(crate) fn build_snapshot(
    config_path: &Path,
    fake: bool,
    filter: ProfileFilter,
) -> Result<Snapshot> {
    let items = if fake {
        Fake::sample().snapshot()?
    } else {
        let config = Config::load_from(config_path)?;
        let mut items = local(&config)?.items;
        conversation::add(&mut items, nav::timeouts(&config), &mut |w| {
            eprintln!("tde: {w}")
        });
        project::add(&config, config_path, &mut items, &mut |w| {
            eprintln!("tde: {w}");
        })?;
        items
    };
    let graph = Graph::build(items)?;
    Ok(Snapshot::new(graph.view(filter).into_items()))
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
    // --palette, then theme.palette, then a wallust palette if one is found, else xterm.
    let palette_path = args
        .palette
        .clone()
        .or_else(|| config.theme.palette_path(config_path))
        .or_else(Palette::discover);
    // The background the surfaces draw for, found as they find it.
    let (drawn, source) = depth::background_why(config.theme.background);
    // With no palette found, a stand-in: xterm's colors on the background drawn
    // for (dark when none is known). It is not the terminal's palette: a default's
    // advice does not say "your palette" on it. A color you set still fails.
    let stand_in = palette_path.is_none();
    let (palette, palette_name) = match &palette_path {
        Some(p) => (Palette::load(p)?, p.display().to_string()),
        None => (
            Palette::stand_in(drawn.unwrap_or(tde_core::Background::Dark)),
            "xterm (stand-in: no palette found)".to_owned(),
        ),
    };
    // With no background known (outside tmux, nothing says), the surfaces keep the
    // terminal's own foreground: lint the defaults for the palette's own background.
    let own = tde_core::Background::of(palette.background);
    // The preset the surfaces would draw, at the depth they would find. tde's own
    // palette is the theme linted; the terminal's colors are linted for `own` when
    // nothing names a background.
    let (depth, depth_source) = depth::depth_why(args.colors);
    let depth_line = format!(
        "{} ({})",
        match depth {
            tde_core::ColorDepth::TrueColor => "truecolor",
            tde_core::ColorDepth::Indexed256 => "256 colors",
        },
        depth_source.why(depth)
    );
    let (resolved, used) = Theme::resolve(&config.theme, drawn, depth);
    let theme = if used.palette.is_some() {
        resolved
    } else {
        Theme::from_config_on(&config.theme, Some(drawn.unwrap_or(own)))
    };

    if args.check {
        let name = |b: tde_core::Background| match b {
            tde_core::Background::Dark => "dark",
            tde_core::Background::Light => "light",
        };
        eprintln!("tde theme: preset {used}");
        // Contrast below is measured on the colors as drawn at this depth.
        eprintln!("tde theme: colors {depth_line}; contrast measured at this depth");
        if depth == tde_core::ColorDepth::Indexed256 {
            for t in config.theme.quantized_tints() {
                eprintln!("tde theme: warning: {t}");
            }
        }
        match drawn {
            // The guess: one line, a warning that names the fix.
            Some(_) if source == tde_core::BackgroundSource::TmuxFallback => eprintln!(
                "tde theme: warning: background dark, assumed (inside tmux, no COLORFGBG); \
                 on a light terminal set `theme.background: light`"
            ),
            Some(b) => eprintln!("tde theme: background {} ({})", name(b), source.why()),
            None => eprintln!(
                "tde theme: background unknown ({}): the palette's, {}",
                source.why(),
                name(own)
            ),
        }
        // A real palette's own background is a second opinion: lighter or darker
        // than the background drawn for is a mismatch somewhere.
        if let Some(b) = drawn
            && b != own
            && !stand_in
        {
            eprintln!(
                "tde theme: warning: drawing for a {} background, but palette {palette_name} \
                 is {}",
                name(b),
                name(own)
            );
        }
        let set = config.theme.set_names();
        let findings = theme.check_with(&palette, &set);
        for w in theme.similar_with(&palette, &set) {
            let kind = if w.defaults { "note" } else { "warning" };
            eprintln!("tde theme: {kind}: {w} (palette {palette_name})");
        }
        for c in theme.icon_clashes(&palette, &config.icons.colors()) {
            eprintln!("tde theme: warning: {c} (palette {palette_name})");
        }
        // tde's own defaults that read poorly here are warnings: only a color you
        // set fails the check.
        let (advisory, failed): (Vec<_>, Vec<_>) = findings.iter().partition(|f| f.advisory);
        for f in &advisory {
            if stand_in {
                eprintln!(
                    "tde theme: warning: {} (tde's default, on the stand-in palette)",
                    f.measured()
                );
            } else {
                eprintln!("tde theme: warning: {f} (palette {palette_name})");
            }
        }
        if failed.is_empty() {
            emit(&format!("theme ok under {palette_name}\n"))?;
            return Ok(ExitCode::SUCCESS);
        }
        for f in &failed {
            eprintln!("tde theme: {f} (palette {palette_name})");
        }
        return Ok(ExitCode::FAILURE);
    }

    emit(&render_theme(
        &used,
        &theme,
        &palette,
        &palette_name,
        config.icons.set,
        &depth_line,
        depth,
    ))?;
    Ok(ExitCode::SUCCESS)
}

/// A reader that stops early (`tde configure --dry-run | head`) closes the pipe, and
/// `println!` panics on the next write. That is the reader's choice, not a failure:
/// exit quietly and successfully, as `emit` does. Every other panic keeps the
/// default report.
///
/// Not `SIGPIPE` back to its default: that would also kill tde when a child it
/// writes to, or a socket peer, goes away, which the code handles as an error.
fn quiet_on_closed_stdout() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        if is_closed_stdout(message) {
            std::process::exit(0);
        }
        default(info);
    }));
}

/// The message std's `print!` panics with when stdout's reader has gone: `EPIPE`
/// on Unix, `ERROR_BROKEN_PIPE` or `ERROR_NO_DATA` on Windows.
fn is_closed_stdout(message: &str) -> bool {
    message.starts_with("failed printing to stdout")
        && ["(os error 32)", "(os error 109)", "(os error 232)"]
            .iter()
            .any(|code| message.ends_with(code))
}

/// Write to stdout. A closed pipe (`tde config schema | head`) is not an error.
fn emit(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn render_theme(
    used: &tde_core::PresetUse,
    theme: &Theme,
    palette: &Palette,
    palette_name: &str,
    icons: IconSet,
    depth_line: &str,
    depth: tde_core::ColorDepth,
) -> String {
    // Writing to a String cannot fail, so the fmt::Results below are discarded.
    let mut out = String::new();
    let _ = writeln!(out, "preset: {used}");
    let _ = writeln!(out, "palette: {palette_name}");
    let _ = writeln!(out, "colors: {depth_line}");
    // `default` and `dim` as a foreground are drawn in `text.body`, not in the
    // terminal's own foreground, as `Theme::similar_with` measures them.
    let drawn = Palette {
        foreground: theme.text.resolve(palette, Layer::Foreground),
        ..palette.clone()
    };
    for (token, color) in theme.tokens() {
        let layer = if token.starts_with("bg.") {
            Layer::Background
        } else {
            Layer::Foreground
        };
        // A `#rrggbb` says what a 256-color terminal would draw it as.
        let at_256 = match color {
            tde_core::Color::Rgb(rgb) if depth == tde_core::ColorDepth::TrueColor => {
                format!(" → color{}", rgb.nearest_256())
            }
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "{token:<16} {:<14} {}{at_256}",
            color.to_string(),
            color.resolve(&drawn, layer)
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
    use tde_adapters::mux::Tmux;
    use tde_adapters::{CommandOutput, FixtureRunner};
    use tde_core::{HostId, Profile};
    use tde_tui::Keymap;

    use super::{Cli, Live, bindfiles, read_live_binds};

    /// Every command-line verb maps to a CLI verb (decision 22): its subcommands
    /// are in the clap tree, and its flags are that command's.
    #[test]
    fn every_command_line_verb_is_a_cli_verb() {
        use tde_core::cmdline::{Cli as Maps, VERBS};
        let root = Cli::command();
        for v in VERBS {
            let Maps::Tde(words) = v.cli else {
                assert_eq!(v.name, "tmux", "only :tmux maps outside tde");
                continue;
            };
            let mut at = &root;
            for w in words.iter().copied() {
                if let Some(flag) = w.strip_prefix("--") {
                    assert!(
                        at.get_arguments().any(|a| a.get_long() == Some(flag)),
                        ":{} maps to `{}`, but `{}` has no --{flag}",
                        v.name,
                        v.cli.shown(),
                        at.get_name()
                    );
                } else {
                    at = at.find_subcommand(w).unwrap_or_else(|| {
                        panic!(":{} maps to `{}`, which tde has not", v.name, v.cli.shown())
                    });
                }
            }
        }
    }

    /// vim-tmux-navigator's root bindings, as `tmux list-keys -T root` prints them.
    const ROOT: &str = concat!(
        "bind-key    -T root C-h if-shell \"$is_vim\" \"send-keys C-h\" \"select-pane -L\"\n",
        "bind-key    -T root C-k if-shell \"$is_vim\" \"send-keys C-k\" \"select-pane -U\"\n",
        "bind-key    -T root MouseDown1Pane select-pane -t =\n",
    );

    fn tmux_on(runner: FixtureRunner) -> Tmux<FixtureRunner> {
        Tmux::new(
            runner,
            HostId::new("my-host"),
            Profile::Personal,
            tde_adapters::mux::Env::default(),
        )
    }

    fn tmux(root: CommandOutput) -> Tmux<FixtureRunner> {
        let key = |a: &[&str]| format!("tmux {}", a.join(" "));
        tmux_on(
            FixtureRunner::new()
                .with(
                    &key(&["show-options", "-gv", "prefix"]),
                    CommandOutput::ok("C-b\n"),
                )
                .with(&key(&["list-keys", "-T", "root"]), root)
                .with(&key(&["list-keys", "-T", "prefix"]), CommandOutput::ok("")),
        )
    }

    fn live(root: CommandOutput, keymap: &Keymap) -> Vec<String> {
        let Live::Binds(binds) = read_live_binds(&tmux(root)) else {
            panic!("expected binds");
        };
        bindfiles::describe(&bindfiles::collisions(keymap, &binds), "")
    }

    #[test]
    fn live_root_table_collisions_name_their_source() {
        // The old default: C-k opens the menu, which the navigator takes.
        let mut cfg = tde_core::keys::KeysConfig::default();
        cfg.normal
            .insert("C-k".to_owned(), "tde:actions".to_owned());
        let keymap = Keymap::from_config(&cfg).expect("keymap");
        let found = live(CommandOutput::ok(ROOT), &keymap);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("tde:actions"), "{found:?}");
        assert!(found[0].contains("tmux root (live)"), "{found:?}");
        assert!(found[0].contains("C-k"), "{found:?}");
    }

    #[test]
    fn the_default_keymap_has_no_live_collision() {
        assert!(live(CommandOutput::ok(ROOT), &Keymap::default()).is_empty());
    }

    #[test]
    fn the_live_prefix_table_is_read_without_the_prefix() {
        let key = |a: &[&str]| format!("tmux {}", a.join(" "));
        let mux = tmux_on(
            FixtureRunner::new()
                .with(
                    &key(&["show-options", "-gv", "prefix"]),
                    CommandOutput::ok("C-a\n"),
                )
                .with(&key(&["list-keys", "-T", "root"]), CommandOutput::ok(""))
                .with(
                    &key(&["list-keys", "-T", "prefix"]),
                    CommandOutput::ok(concat!(
                        "bind-key    -T prefix S display-popup -E sesh\n",
                        "bind-key    -T prefix \\' command-prompt -T window-target\n",
                    )),
                ),
        );
        let Live::Binds(binds) = read_live_binds(&mux) else {
            panic!("expected binds");
        };
        let keys: Vec<String> = binds
            .table
            .iter()
            .map(|b| tde_tui::keys::format_keys(&b.keys))
            .collect();
        assert_eq!(keys, vec!["S", "'"]);
    }

    #[test]
    fn an_unreadable_multiplexer_says_why() {
        // No fixture answers: the call fails, as with tmux not installed.
        match read_live_binds(&tmux_on(FixtureRunner::new())) {
            Live::Failed(why) => assert!(why.contains("tmux key bindings not read"), "{why}"),
            _ => panic!("expected a failure"),
        }
    }

    #[test]
    fn a_multiplexer_that_cannot_be_read_warns_through_the_sink_not_stderr() {
        // tmux is installed but its server fails, as one that just went away.
        let runner = FixtureRunner::new().with(
            "tmux list-sessions -F #{session_id}|~|#{session_attached}|~|#{session_activity}|~|#{start_time}|~|#{@tde-control}|~|#{session_name}",
            CommandOutput::failed(1, "lost server"),
        );
        let mut items = Vec::new();
        let mut got = Vec::new();
        let (current, installed) =
            super::read_mux(&tmux_on(runner), &mut items, &mut |w| got.push(w))
                .expect("a failure is a warning");
        assert!(items.is_empty());
        assert_eq!(current, None);
        assert!(installed, "a failing tmux is still installed");
        assert!(!got.is_empty(), "the failure reached the sink");
        assert!(got.iter().all(|w| w.starts_with("tmux: ")), "{got:?}");
        assert!(got.iter().any(|w| w.contains("lost server")), "{got:?}");
        // Not installed at all: skipped quietly, and not used.
        let mut quiet = Vec::new();
        let (_, installed) =
            super::read_mux(&tmux_on(FixtureRunner::new()), &mut Vec::new(), &mut |w| {
                quiet.push(w)
            })
            .expect("not installed is no error");
        assert!(!installed);
        assert!(quiet.is_empty(), "{quiet:?}");
    }

    /// A tmux that does not answer in time: every command times out.
    #[derive(Debug)]
    struct Wedged;
    impl tde_adapters::Runner for Wedged {
        fn run(&self, program: &str, _: &[&str]) -> std::io::Result<tde_adapters::CommandOutput> {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{program} took too long"),
            ))
        }
        fn read(&self, path: &str) -> std::io::Result<String> {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                path.to_owned(),
            ))
        }
    }

    /// A wedged server fails the snapshot, so the surface keeps its last one and
    /// says why, instead of reading as "no sessions".
    #[test]
    fn a_multiplexer_read_that_times_out_fails_the_snapshot() {
        let mux = tde_adapters::mux::local(
            tde_core::MuxKind::Tmux,
            Wedged,
            tde_core::HostId::new("host-a"),
            Profile::Personal,
            tde_adapters::mux::Env::default(),
        );
        let mut got = Vec::new();
        let e = super::read_mux(mux.as_ref(), &mut Vec::new(), &mut |w| got.push(w))
            .expect_err("a timeout is no empty list");
        assert!(format!("{e:#}").contains("took too long"), "{e:#}");
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
