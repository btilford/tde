//! `tde configure [section]`: a few questions that fill in `config.yaml` (decision 44).
//!
//! - The questions are data ([`tde_tui::configure::Form`]), built here from the config
//!   as it is; [`apply`] turns the answers into edits. Two front ends ask them: full
//!   screen ([`tde_tui::run_configure`], board SurfConfigure: the sections, the
//!   questions of one, and a live preview of the YAML diff; `b` goes back to any
//!   section and every answer is kept until the end), and a line prompt, for
//!   `--plain`, `--yes`, and a terminal under 60 columns or 16 rows. With no terminal
//!   nothing is asked (answers are never read from a pipe): only `--dry-run` and
//!   `--yes` run, every question keeping its current value. Both front ends end in the
//!   same one confirmation and the same write.
//! - It starts from the file as it is, or from what `tde config init` writes when there
//!   is none (decision 55), and edits only the keys a section owns, line by line, so
//!   your comments and every other key stay as they were ([`crate::yaml_edit`]). Each
//!   edit is loaded back with the strict loader and must change that key and nothing
//!   else, or it is not made. A key the editor cannot reach without rewriting its
//!   parent (a flow mapping, an anchor or a tag on the way) is refused, never
//!   re-rendered.
//! - It shows the diff, and the agent hooks it would install, and does either only
//!   after you confirm (`--yes` skips the question, `--dry-run` stops after the list).
//!   With no terminal (stdin and stdout) there is nobody to answer, so it refuses
//!   unless one of those is given; then every question keeps the current value and no
//!   hooks are installed. Nothing to change: nothing is written.
//! - A symlinked `config.yaml` (stow) is never replaced: it says where the link points
//!   and offers to write through it, print the YAML, or skip.
//! - It writes `config.yaml` only, never `config.d/` (decision 56).
//! - Agent hooks go through `tde setup <agent>`, which merges and never overwrites.
//! - First install: `tde setup` (what `mise run install` runs) writes the default file
//!   and then runs every section when it has a terminal. An update finds the file and
//!   asks nothing. `tde configure <section>` re-runs one section on demand.

use std::fmt;
use std::io::{self, BufRead, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Args, ValueEnum};
use serde_json::{Map, Value};
use tde_adapters::mux::{self, KeyTable};
use tde_adapters::runner::{BoundedRunner, Runner as _, find_on_path, on_path};
use tde_core::config_example::SCHEMA_URL;
use tde_core::custom_actions::binds::{bindings, menu_reads};
use tde_core::custom_actions::presets::{self, Preset};
use tde_core::custom_actions::{ActionDef, ActionKey, Open, rex_name};
use tde_core::theme::ANSI_NAMES;
use tde_core::{Config, Theme};
use tde_tui::configure::{self as form, Answer, Answers, Form, Kind, Opt, Outcome, Question};
use tde_tui::{Configure, Drafter, Look};

use crate::config_init::{Located, Through, locate, save, unified_diff};
use crate::setup::{self, Agent, SetupArgs, shown};
use crate::yaml_edit::{self, EditError};

/// The questions, in the order a first install asks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Section {
    /// `default_mux`: the multiplexer tde uses outside tmux, Rex and zellij.
    #[value(alias = "mux")]
    Multiplexer,
    /// Remote hosts. Nothing to set yet: tde reads no hosts from the config.
    Hosts,
    /// How the nav opens, the `dev` layout's context sidebar, the nav's status line,
    /// the preview layout.
    Layout,
    /// Agent status hooks, installed with `tde setup <agent>`.
    #[value(alias = "agent-hooks", alias = "agents")]
    Hooks,
    /// The key preset, the multiplexer prefix and tde's sub-prefix.
    Keys,
    /// The icon set, and (full screen) the theme's colors.
    Theme,
    /// Your groups (`groups:`), matched by directory.
    Groups,
    /// Presets for `actions:`, for the tools on the PATH, with the keys tmux binds
    /// them to.
    Actions,
    /// Filling idle capacity. Nothing to set yet.
    Dispatch,
}

impl Section {
    const ALL: [Self; 9] = [
        Self::Multiplexer,
        Self::Hosts,
        Self::Layout,
        Self::Hooks,
        Self::Keys,
        Self::Theme,
        Self::Groups,
        Self::Actions,
        Self::Dispatch,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Multiplexer => "multiplexer",
            Self::Hosts => "hosts",
            Self::Layout => "layout",
            Self::Hooks => "agent hooks",
            Self::Keys => "keys",
            Self::Theme => "theme",
            Self::Groups => "groups",
            Self::Actions => "actions",
            Self::Dispatch => "dispatch",
        }
    }

    /// What `tde configure <section>` calls it.
    const fn arg(self) -> &'static str {
        match self {
            Self::Hooks => "hooks",
            other => other.name(),
        }
    }
}

#[derive(Debug, Args)]
pub struct ConfigureArgs {
    /// Ask about one section only. Without one, every section, in order.
    #[arg(value_enum)]
    section: Option<Section>,
    /// Do not ask before writing (and write through a symlink). Asks on a line
    /// prompt. With no terminal nothing is asked (answers are not read from a pipe):
    /// every question keeps the current value and no hooks are installed.
    #[arg(long, short = 'y')]
    yes: bool,
    /// Show the diff and the hooks it would install, and stop: nothing is written and
    /// no hooks are installed. With no terminal, every question keeps the current value.
    #[arg(long)]
    dry_run: bool,
    /// Ask on a line prompt, one question after another, instead of full screen.
    /// The theme's colors are asked full screen only.
    #[arg(long)]
    plain: bool,
    /// Show the full-screen form on sample data: a first install, tmux on the PATH,
    /// the config behind a stow link. Only the config's theme and icons are used, for
    /// the look; nothing is written or installed.
    #[arg(long, conflicts_with_all = ["yes", "plain"])]
    fake: bool,
    #[command(flatten)]
    delay: crate::stagger::FakeDelay,
}

/// How one run of `tde configure` goes.
#[derive(Debug, Default, Clone, Copy)]
struct Options<'a> {
    /// One section, or every one.
    section: Option<Section>,
    /// Write (and install the hooks) without asking.
    yes: bool,
    /// Show what would change and stop.
    dry_run: bool,
    /// The line prompt, even at a terminal that fits the form.
    plain: bool,
    /// `tde setup --home DIR`: agent hooks go under it.
    home: Option<&'a Path>,
}

/// The smallest terminal the full-screen form is used in; smaller, the line prompt.
const FULL_SCREEN: (u16, u16) = (60, 16);

pub fn run(args: &ConfigureArgs, path: &Path) -> Result<ExitCode> {
    if args.fake {
        return sample(args, path);
    }
    configure(
        path,
        Options {
            section: args.section,
            yes: args.yes,
            dry_run: args.dry_run,
            plain: args.plain,
            home: None,
        },
    )
}

/// Every section, from `tde setup [--home DIR]` on a first install (it checks for a
/// terminal). Agent hooks then go under `home` too.
pub fn first_install(path: &Path, home: Option<&Path>) -> Result<ExitCode> {
    configure(
        path,
        Options {
            home,
            ..Options::default()
        },
    )
}

/// Where an agent's hooks go, for the list shown before anything is installed.
fn hook_target(agent: Agent, home: Option<&Path>) -> String {
    match home.map(Path::to_owned).or_else(dirs::home_dir) {
        Some(h) => shown(&agent.target(&h, home.is_some())),
        None => format!("the {} config in your home directory", agent.name()),
    }
}

/// What the questions are built from, besides the config.
#[derive(Debug, Clone)]
struct Ctx<'a> {
    /// No file yet, or the untouched default file: detected values become defaults.
    first_run: bool,
    /// Someone answers: a terminal. Without one every question keeps its default.
    asked: bool,
    /// Asked full screen: the theme's colors are asked too.
    full_screen: bool,
    /// `tde setup --home DIR`, where the hooks go; else your home.
    home: Option<&'a Path>,
    /// Which programs are on the PATH.
    found: fn(&str) -> bool,
    /// The presets for `actions:` whose tools are on the PATH.
    presets: Vec<&'static Preset>,
    /// tmux's prefix table, where configure runs in tmux.
    binds: TmuxBinds,
}

/// One bind of tmux's prefix table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PrefixBind {
    /// The key after the prefix (tmux lists `C-b P`).
    key: String,
    /// The tmux command it runs.
    command: String,
}

/// tmux's prefix table, as the actions section reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TmuxBinds {
    /// Not run in tmux: no keys to import.
    Outside,
    /// The binds, no mouse.
    Read(Vec<PrefixBind>),
    /// tmux did not list them: why.
    Failed(String),
}

impl TmuxBinds {
    fn list(&self) -> &[PrefixBind] {
        match self {
            Self::Read(b) => b,
            Self::Outside | Self::Failed(_) => &[],
        }
    }
}

/// The presets whose tools are on this process's PATH. A probe (`gh extension
/// list`) runs only when its program is there, and gets a few seconds.
fn presets_here() -> Vec<&'static Preset> {
    let path = std::env::var_os("PATH");
    let runner = BoundedRunner::within(std::time::Duration::from_secs(5));
    presets::available(
        |p| find_on_path(p, path.as_deref()).is_some(),
        |argv| {
            let (program, args) = argv.split_first()?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            runner.stdout(program, &args).ok()
        },
    )
}

/// The prefix table of the tmux this runs in.
fn binds_here() -> TmuxBinds {
    match crate::env_mux() {
        Ok(Some(m)) if m.kind() == tde_core::MuxKind::Tmux => prefix_binds(m.as_ref()),
        Ok(_) => TmuxBinds::Outside,
        Err(e) => TmuxBinds::Failed(e.to_string()),
    }
}

/// A multiplexer's prefix-table binds, no mouse.
fn prefix_binds(m: &dyn mux::Mux) -> TmuxBinds {
    match m.bindings() {
        Ok(all) => TmuxBinds::Read(
            all.into_iter()
                .filter(|b| b.table == KeyTable::Prefix && !b.is_mouse())
                .map(|b| PrefixBind {
                    key: tde_tui::keymenu::after_prefix(&b.keys, false),
                    command: b.command,
                })
                .collect(),
        ),
        Err(e) => TmuxBinds::Failed(format!("{} key bindings not read: {e}", m.kind())),
    }
}

/// Whether the terminal is big enough for the full-screen form.
fn fits() -> bool {
    tde_tui::terminal_size().is_some_and(|(w, h)| w >= FULL_SCREEN.0 && h >= FULL_SCREEN.1)
}

fn configure(path: &Path, opts: Options<'_>) -> Result<ExitCode> {
    let (through, old) = match locate(path)? {
        Located::Found { through, old } => (through, old),
        Located::Dangling(message) => {
            eprintln!("{message}");
            return Ok(ExitCode::FAILURE);
        }
    };
    // Both, as for `tde setup`: with stdout redirected the questions would be asked
    // where nobody can read them.
    let terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    if !terminal && !opts.yes && !opts.dry_run {
        eprintln!(
            "tde: configure asks questions, and stdin or stdout is not a terminal: nothing \
             written. Answers are not read from a pipe. Run it in a terminal, or pass \
             --dry-run (show what keeping every current value would write) or --yes \
             (write it; no hooks are installed)."
        );
        return Ok(ExitCode::FAILURE);
    }
    let base = old.clone().unwrap_or_else(Config::example);
    let mut draft = match Draft::new(base.clone(), path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!(
                "tde: {e}\ntde: configure edits a config that loads; fix it first \
                 (`tde config check`). Nothing written."
            );
            return Ok(ExitCode::FAILURE);
        }
    };
    let full_screen = terminal && !opts.plain && !opts.yes && fits();
    // Only the actions section looks for the tools and reads tmux's keys.
    let asks_actions = opts.section.is_none_or(|s| s == Section::Actions);
    let ctx = Ctx {
        first_run: old.as_deref().is_none_or(|t| t == Config::example()),
        asked: terminal,
        full_screen,
        home: opts.home,
        found: on_path,
        presets: if asks_actions {
            presets_here()
        } else {
            Vec::new()
        },
        binds: if asks_actions {
            binds_here()
        } else {
            TmuxBinds::Outside
        },
    };
    let questions = form_of(opts.section, &draft, &ctx);

    let (hooks, mut ask, chosen) = if full_screen {
        let live = Live {
            base: &draft,
            form: &questions,
            ctx: &ctx,
            base_text: &base,
            shown: shown(path),
            link: through.as_ref().map(|t| t.note.clone()),
            new_file: old.is_none(),
        };
        let config: Config =
            serde_json::from_value(draft.json.clone()).context("the config as loaded")?;
        let look = Look::new(
            crate::terminal_theme(&config, crate::depth::init_quiet(None)),
            crate::terminal_glyphs(&config, crate::depth::init_quiet(None)),
        )
        .with_motion(config.ui.motion);
        let done = tde_tui::run_configure(
            Configure::new(questions.clone(), opts.dry_run),
            &live,
            &look,
        )
        .context("configure")?;
        let chosen = match done.outcome() {
            Outcome::Quit | Outcome::Asking => {
                println!("quit: nothing written");
                return Ok(ExitCode::SUCCESS);
            }
            Outcome::Write => Some(Decision::Write),
            Outcome::Print => Some(Decision::Print),
            Outcome::Skip => Some(Decision::Skip),
            Outcome::DryRunReviewed => None,
        };
        let (hooks, refused) = apply_all(&mut draft, &questions, done.answers(), &ctx);
        for r in refused {
            println!("  {r}");
        }
        (hooks, Ask { input: None }, chosen)
    } else {
        let input: Option<Box<dyn BufRead>> = if terminal {
            Some(Box::new(io::stdin().lock()))
        } else {
            None
        };
        let mut ask = Ask { input };
        println!(
            "tde configure: {}. Enter keeps the answer in brackets; q at a choice, or Ctrl-D, \
             quits with nothing written.",
            shown(path)
        );
        let mut hooks = Vec::new();
        let n = questions.sections.len();
        for (i, s) in questions.sections.iter().enumerate() {
            println!("\n── {}/{n} {} ──", i + 1, s.name);
            match plain_section(&mut ask, &mut draft, s, &ctx) {
                Ok(h) => hooks.extend(h),
                Err(Stop::Quit) => {
                    println!("quit: nothing written");
                    return Ok(ExitCode::SUCCESS);
                }
                Err(Stop::NoAnswer(why)) => {
                    eprintln!("tde: {why}. Nothing written.");
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        (hooks, ask, None)
    };

    // An existing file no answer changed stays byte for byte: not even the modeline is
    // added on its own. A new file is always the init file, modeline and all.
    let new = if old.is_none() || draft.text != base {
        draft.finished()
    } else {
        base
    };
    let changed = old.as_deref() != Some(new.as_str());

    if !changed && hooks.is_empty() {
        println!("\n{}: nothing to change", shown(path));
        return Ok(ExitCode::SUCCESS);
    }
    // Full screen, the preview showed the diff; a dry run prints it all the same.
    if !full_screen || opts.dry_run {
        if changed {
            println!();
            if let Some(t) = &through {
                println!("{}", t.note);
            }
            print!(
                "{}",
                unified_diff(old.as_deref().unwrap_or(""), &new, &shown(path))
            );
        }
        if !hooks.is_empty() {
            println!("\nAgent hooks to install (`tde setup <agent>`):");
            for a in &hooks {
                println!("  {}: {}", a.name(), hook_target(*a, opts.home));
            }
        }
    }
    let what = Pending {
        changed,
        hooks: !hooks.is_empty(),
    };
    if opts.dry_run && chosen != Some(Decision::Print) {
        println!("dry run: nothing written");
        if what.hooks {
            println!("dry run: no hooks installed");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let decision = match chosen {
        Some(d) => d,
        None => match decide(&mut ask, through.as_ref(), path, opts.yes, what) {
            Ok(d) => d,
            Err(Stop::Quit) => {
                println!("quit: nothing written");
                return Ok(ExitCode::SUCCESS);
            }
            Err(Stop::NoAnswer(why)) => {
                eprintln!("tde: {why}. Nothing written.");
                return Ok(ExitCode::FAILURE);
            }
        },
    };
    match decision {
        Decision::Write => {
            if changed {
                save(path, through.as_ref(), old.as_deref(), &new)?;
            }
        }
        Decision::Print => {
            print!("{new}");
            if what.hooks {
                println!("hooks: none installed");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Decision::Skip => {
            if changed {
                println!("{}: not written", shown(path));
            }
            if what.hooks {
                println!("hooks: none installed");
            }
            return Ok(ExitCode::SUCCESS);
        }
    }
    let mut code = ExitCode::SUCCESS;
    for agent in hooks {
        let name = agent.name();
        println!("\ntde setup {name}");
        match setup::run(
            &SetupArgs::install(agent, opts.home.map(Path::to_owned)),
            None,
        ) {
            Ok(c) if c == ExitCode::SUCCESS => {}
            Ok(c) => code = c,
            Err(e) => {
                eprintln!("tde: tde setup {name}: {e:#}");
                code = ExitCode::FAILURE;
            }
        }
    }
    Ok(code)
}

/// `--fake`: the full-screen form on a first install, for screenshots and a look
/// around. The config path, the PATH, the stow link and the answers are made up, and
/// nothing is written or installed. Only the look (theme and glyphs) is the config's
/// at `config_path` (`--config`, `TDE_CONFIG`, or the default path), so a theme can
/// be seen, or captured, on the form.
fn sample(args: &ConfigureArgs, config_path: &Path) -> Result<ExitCode> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        eprintln!("tde configure --fake: needs a terminal (stdin and stdout must be a tty)");
        return Ok(ExitCode::FAILURE);
    }
    let path = Path::new("~/.config/tde/config.yaml");
    let base = Config::example();
    let draft = Draft::new(base.clone(), path)?;
    let ctx = Ctx {
        first_run: true,
        asked: true,
        full_screen: true,
        home: None,
        found: |p| matches!(p, "tmux" | "claude" | "opencode" | "hermes"),
        presets: presets::available(
            |p| matches!(p, "tuicr" | "lazygit" | "gh"),
            |_| Some("gh dash\tdlvhdr/gh-dash\tv4.0.0\n".to_owned()),
        ),
        binds: TmuxBinds::Read(vec![
            PrefixBind {
                key: "P".to_owned(),
                command: "display-popup -E -w 90% -h 90% tuicr".to_owned(),
            },
            PrefixBind {
                key: "G".to_owned(),
                command: "display-popup -E -w 90% -h 90% \"gh dash\"".to_owned(),
            },
        ]),
    };
    let questions = form_of(args.section, &draft, &ctx);
    let live = Live {
        base: &draft,
        form: &questions,
        ctx: &ctx,
        base_text: &base,
        shown: "~/.config/tde/config.yaml".to_owned(),
        link: Some(
            "a symlink to ~/dotfiles/tde/.config/tde/config.yaml (stow). Writing goes into \
             dotfiles."
                .to_owned(),
        ),
        new_file: true,
    };
    let (theme, glyphs) = sample_look(config_path)?;
    let look = Look::new(theme, glyphs);
    // `--fake-delay` holds the first draft back, as a slow one would be.
    let slow = Slow {
        inner: &live,
        stagger: args.delay.stagger(),
    };
    tde_tui::run_configure(
        Configure::new(questions.clone(), args.dry_run),
        &slow,
        &look,
    )
    .context("configure")?;
    println!("sample: nothing written");
    Ok(ExitCode::SUCCESS)
}

/// `--fake`'s look: the theme and glyphs of the config at `path`. Nothing else of
/// that config is used.
fn sample_look(path: &Path) -> Result<(Theme, tde_core::Glyphs)> {
    let config = Config::load_from(path)?;
    Ok((
        crate::terminal_theme(&config, crate::depth::init_quiet(None)),
        crate::terminal_glyphs(&config, crate::depth::init_quiet(None)),
    ))
}

/// A drafter whose first draft comes after `--fake-delay`.
struct Slow<'a> {
    inner: &'a Live<'a>,
    stagger: crate::stagger::Stagger,
}

impl Drafter for Slow<'_> {
    fn preview(&self, answers: &Answers) -> form::Preview {
        self.stagger.wait(0);
        self.inner.preview(answers)
    }
}

/// The full-screen form's preview: the answers applied to a copy of the config.
struct Live<'a> {
    base: &'a Draft,
    form: &'a Form,
    ctx: &'a Ctx<'a>,
    /// The file as it is, or the documented defaults.
    base_text: &'a str,
    shown: String,
    link: Option<String>,
    new_file: bool,
}

impl Drafter for Live<'_> {
    fn preview(&self, answers: &Answers) -> form::Preview {
        let mut d = self.base.clone();
        let (hooks, notes) = apply_all(&mut d, self.form, answers, self.ctx);
        let new = if d.text == self.base_text {
            self.base_text.to_owned()
        } else {
            d.finished()
        };
        let (depth, source) = crate::depth::depth_why(None);
        // A draft that does not parse previews in the default config's theme, on
        // this terminal's background, never the unknown-background one.
        let theme = serde_json::from_value::<Config>(d.json.clone()).map_or_else(
            |_| crate::terminal_theme(&Config::default(), depth),
            |c| crate::terminal_theme(&c, depth),
        );
        form::Preview {
            path: self.shown.clone(),
            link: self.link.clone(),
            new_file: self.new_file,
            diff: unified_diff(self.base_text, &new, &self.shown)
                .lines()
                .map(str::to_owned)
                .collect(),
            notes,
            hooks: hooks
                .iter()
                .map(|a| format!("{}: {}", a.name(), hook_target(*a, self.ctx.home)))
                .collect(),
            theme,
            depth: format!(
                "{} ({})",
                match depth {
                    tde_core::ColorDepth::TrueColor => "truecolor",
                    tde_core::ColorDepth::Indexed256 => "256 colors",
                },
                source.why(depth)
            ),
        }
    }
}

/// The `dev` layout's panes as the config has them, or the built-in ones.
fn dev_panes(draft: &Draft) -> Vec<Value> {
    match draft.get(&["layouts", "dev", "panes"]) {
        Some(Value::Array(p)) => p.clone(),
        _ => tde_core::layout::built_in()
            .get("dev")
            .and_then(|l| serde_json::to_value(l).ok())
            .and_then(|v| v.get("panes").and_then(Value::as_array).cloned())
            .unwrap_or_default(),
    }
}

fn surface(p: &Value) -> Option<String> {
    p.get("surface").and_then(Value::as_str).map(str::to_owned)
}

/// The keys that share tde's sub-prefix, and the sub-prefix when they all share one.
const SUB: [&str; 4] = ["nav_toggle", "attention", "context_toggle", "dash"];

fn sub_lists(draft: &Draft) -> Vec<Vec<String>> {
    SUB.iter()
        .map(|f| {
            draft
                .get(&["keys", f])
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// The first of the two keys after the prefix for the nav, attention, context and
/// dash toggles, when they share one.
fn sub_prefix(lists: &[Vec<String>]) -> Option<String> {
    let firsts: Vec<&str> = lists
        .iter()
        .flatten()
        .filter_map(|k| {
            let mut w = k.split_whitespace();
            let (first, _, none) = (w.next(), w.next()?, w.next());
            none.is_none().then_some(first).flatten()
        })
        .collect();
    firsts
        .first()
        .filter(|f| firsts.iter().all(|g| g == *f))
        .map(|f| (*f).to_owned())
}

/// Where the icon set is: `icons: nerd`, or a map whose `set` is the glyph set.
fn icons_segs(draft: &Draft) -> &'static [&'static str] {
    if draft.get(&["icons"]).is_some_and(Value::is_object) {
        &["icons", "set"]
    } else {
        &["icons"]
    }
}

/// The theme tokens the theme section asks about, as `theme.<token>`.
fn theme_tokens() -> Vec<&'static str> {
    Theme::default().tokens().iter().map(|(n, _)| *n).collect()
}

/// Every question configure asks. The form knows a question by its id (a string,
/// as the full-screen form is generic); [`apply`] reads it back with
/// [`Q::from_id`], so an id no question has is refused, never written as a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Q {
    /// `default_mux`.
    DefaultMux,
    /// `nav.start`.
    NavStart,
    /// Whether the `dev` layout has the context sidebar (`layouts.dev.panes`).
    LayoutContext,
    /// `nav.status_line`.
    StatusLine,
    /// `preview.layout`.
    PreviewLayout,
    /// The agents whose hooks to install; nothing in the config.
    Hooks,
    /// `keys.preset`.
    KeysPreset,
    /// `keys.prefix`.
    KeysPrefix,
    /// tde's sub-prefix, the first key of the toggles in [`SUB`].
    KeysSub,
    /// `icons`, or `icons.set` when `icons` is a map.
    Icons,
    /// `theme.background`.
    ThemeBackground,
    /// `theme.<token>`.
    Theme(&'static str),
    /// New entries for `groups`.
    Groups,
    /// The presets to add under `actions:`.
    Actions,
    /// Whether an added preset takes the key tmux binds its tool to.
    ActionKeys,
}

impl Q {
    /// Every question but the theme tokens.
    const FIXED: [Self; 14] = [
        Self::DefaultMux,
        Self::NavStart,
        Self::LayoutContext,
        Self::StatusLine,
        Self::PreviewLayout,
        Self::Hooks,
        Self::KeysPreset,
        Self::KeysPrefix,
        Self::KeysSub,
        Self::Icons,
        Self::ThemeBackground,
        Self::Groups,
        Self::Actions,
        Self::ActionKeys,
    ];

    /// Its id in the form.
    fn id(self) -> String {
        match self {
            Self::DefaultMux => "default_mux".to_owned(),
            Self::NavStart => "nav.start".to_owned(),
            Self::LayoutContext => "layout.context".to_owned(),
            Self::StatusLine => "nav.status_line".to_owned(),
            Self::PreviewLayout => "preview.layout".to_owned(),
            Self::Hooks => "hooks".to_owned(),
            Self::KeysPreset => "keys.preset".to_owned(),
            Self::KeysPrefix => "keys.prefix".to_owned(),
            Self::KeysSub => "keys.sub".to_owned(),
            Self::Icons => "icons".to_owned(),
            Self::ThemeBackground => "theme.background".to_owned(),
            Self::Theme(token) => format!("theme.{token}"),
            Self::Groups => "groups".to_owned(),
            Self::Actions => "actions".to_owned(),
            Self::ActionKeys => "actions.keys".to_owned(),
        }
    }

    /// The question with this id, if configure asks one.
    fn from_id(id: &str) -> Option<Self> {
        Self::FIXED.into_iter().find(|q| q.id() == id).or_else(|| {
            let token = id.strip_prefix("theme.")?;
            theme_tokens()
                .into_iter()
                .find(|t| *t == token)
                .map(Self::Theme)
        })
    }

    /// The one key it sets to the answer, for the questions that set one key.
    fn key(self, draft: &Draft) -> Option<Vec<&'static str>> {
        Some(match self {
            Self::DefaultMux => vec!["default_mux"],
            Self::NavStart => vec!["nav", "start"],
            Self::StatusLine => vec!["nav", "status_line"],
            Self::PreviewLayout => vec!["preview", "layout"],
            Self::KeysPreset => vec!["keys", "preset"],
            Self::KeysPrefix => vec!["keys", "prefix"],
            Self::Icons => icons_segs(draft).to_vec(),
            Self::ThemeBackground => vec!["theme", "background"],
            Self::Theme(token) => std::iter::once("theme").chain(token.split('.')).collect(),
            Self::LayoutContext
            | Self::Hooks
            | Self::KeysSub
            | Self::Groups
            | Self::Actions
            | Self::ActionKeys => return None,
        })
    }
}

/// Whether `groups` has one named `name`.
fn group_exists(draft: &Draft, name: &str) -> bool {
    draft
        .get(&["groups"])
        .and_then(Value::as_array)
        .is_some_and(|g| {
            g.iter()
                .any(|g| g.get("name").and_then(Value::as_str) == Some(name))
        })
}

/// The presets on the PATH that `actions:` has no action of: none of the same name
/// (also with `-` read as `_`, as Rex names them), and none whose `run` runs the same
/// tool ([`Preset::runs_tool`]).
fn offered(draft: &Draft, ctx: &Ctx<'_>) -> Vec<&'static Preset> {
    let have: Vec<(String, String)> = draft
        .get(&["actions"])
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|a| {
                    let field = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                    (rex_name(&field("name")), field("run"))
                })
                .collect()
        })
        .unwrap_or_default();
    ctx.presets
        .iter()
        .copied()
        .filter(|p| {
            !have
                .iter()
                .any(|(name, run)| *name == rex_name(p.name()) || p.runs_tool(run))
        })
        .collect()
}

/// The tmux bind that opens `p`'s tool: the first in the prefix table.
fn tmux_bind<'b>(p: &Preset, binds: &'b [PrefixBind]) -> Option<&'b PrefixBind> {
    binds.iter().find(|b| p.opened_by_bind(&b.command))
}

/// How `key`, one of your actions' keys, is pressed: `prefix a x P`, with tde's
/// sub-prefix as the export binds it: the first of `keys.nav_toggle`'s two keys,
/// read by [`sub_prefix`]. A draft without `keys.nav_toggle` has the default's.
/// A one-key nav toggle has no sub-prefix, and the export binds no action keys.
fn chord(draft: &Draft, key: &str) -> String {
    let nav: Vec<String> = draft
        .get(&["keys", "nav_toggle"])
        .and_then(Value::as_array)
        .map_or_else(
            || tde_core::keys::KeysConfig::default().nav_toggle,
            |a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            },
        );
    match sub_prefix(std::slice::from_ref(&nav)) {
        Some(sub) => format!("prefix {sub} x {key}"),
        None => format!("x {key}, not bound: keys.nav_toggle has no sub-prefix"),
    }
}

/// Why `def` cannot join `have`'s actions: a key another action, or `keys:`, holds,
/// or a name too close to one there. `None` when it can.
fn clash(have: &Config, def: &ActionDef) -> Option<String> {
    let mut all = have.actions.clone();
    all.push(def.clone());
    tde_core::custom_actions::validate(&all)
        .err()
        .or_else(|| bindings(&have.keys, &all).err())
        .map(|(_, why)| why)
}

/// Why `key` cannot be a preset's: the portal's actions menu reads it, or it clashes
/// ([`clash`]). `None` when it is free.
fn key_taken(have: &Config, def: &ActionDef, key: &ActionKey) -> Option<String> {
    if menu_reads(key.key()) {
        return Some(format!(
            "{} is a letter the portal's actions menu reads itself",
            key.as_str()
        ));
    }
    let mut keyed = def.clone();
    keyed.key = Some(key.clone());
    clash(have, &keyed)
}

/// `p`'s action as it would join the draft's: with tmux's key for it when `bind` is
/// given and the key is free, else its own key when that is free, else none. Each
/// key not taken is said.
fn preset_action(
    draft: &Draft,
    p: &Preset,
    bind: Option<&PrefixBind>,
) -> Result<(ActionDef, Vec<String>), String> {
    let have: Config = serde_json::from_value(draft.json.clone()).map_err(|e| e.to_string())?;
    let mut def = p.action.clone();
    let own = def.key.take();
    let mut said = Vec::new();
    if let Some(b) = bind {
        let why = match ActionKey::parse(&b.key) {
            Ok(key) => match key_taken(&have, &def, &key) {
                None => {
                    def.key = Some(key);
                    return Ok((def, said));
                }
                Some(why) => why,
            },
            Err(e) => e,
        };
        said.push(format!(
            "{}: tmux's prefix {} not taken: {why}",
            p.name(),
            b.key
        ));
    }
    if let Some(k) = own {
        match key_taken(&have, &def, &k) {
            None => def.key = Some(k),
            Some(why) => said.push(format!(
                "{}: {} not taken: {why}; added with no key",
                p.name(),
                chord(draft, k.as_str())
            )),
        }
    }
    Ok((def, said))
}

/// An action as configure appends it: `open` left out when it is the default.
fn action_item(def: &ActionDef) -> Result<Value, String> {
    let mut v = serde_json::to_value(def).map_err(|e| e.to_string())?;
    if def.open == Open::default()
        && let Value::Object(m) = &mut v
    {
        m.remove("open");
    }
    Ok(v)
}

/// A choice of these values, defaulting to the current one (or to nothing, when it
/// is none of them).
fn choice(q: Q, label: &str, values: &[&str], notes: &[(&str, String)], cur: &str) -> Question {
    let options = values
        .iter()
        .map(|v| {
            let note = notes
                .iter()
                .find(|(n, _)| n == v)
                .map(|(_, t)| t.clone())
                .unwrap_or_default();
            Opt::new(*v, note)
        })
        .collect();
    let default = if values.contains(&cur) {
        Answer::Pick(cur.to_owned())
    } else {
        Answer::Keep
    };
    Question::new(q.id(), label, Kind::Choice { options }, default)
}

fn listed(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// The questions of `section`, or of every section, from the config as it is.
fn form_of(section: Option<Section>, draft: &Draft, ctx: &Ctx<'_>) -> Form {
    let sections = section.map_or_else(|| Section::ALL.to_vec(), |s| vec![s]);
    Form {
        sections: sections.iter().map(|s| build(*s, draft, ctx)).collect(),
    }
}

/// One section's questions, from the config as it is.
fn build(s: Section, draft: &Draft, ctx: &Ctx<'_>) -> form::Section {
    let cur = |segs: &[&str]| -> String {
        draft
            .get(segs)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mut out = form::Section {
        name: s.name().to_owned(),
        arg: s.arg().to_owned(),
        title: s.name().to_uppercase(),
        intro: Vec::new(),
        questions: Vec::new(),
        outro: Vec::new(),
    };
    match s {
        Section::Multiplexer => {
            let found: Vec<&str> = ["tmux", "rex", "zellij"]
                .into_iter()
                .filter(|m| (ctx.found)(m))
                .collect();
            out.title = "MULTIPLEXER · where tde opens things".to_owned();
            out.intro.push(format!(
                "Inside tmux, Rex or zellij, tde uses that one. Outside, it uses \
                 `default_mux`. Found on PATH: {}.",
                if found.is_empty() {
                    "none of them".to_owned()
                } else {
                    found.join(", ")
                }
            ));
            let now = cur(&["default_mux"]);
            // On a first run someone at a terminal is offered what is installed. With
            // no terminal nobody is asked, so the documented default stays.
            let default = match found.first() {
                Some(f) if ctx.asked && ctx.first_run && !found.contains(&now.as_str()) => {
                    (*f).to_owned()
                }
                _ => now,
            };
            let notes: Vec<(&str, String)> =
                found.iter().map(|f| (*f, "found".to_owned())).collect();
            out.questions.push(
                choice(
                    Q::DefaultMux,
                    "multiplexer",
                    &["tmux", "rex", "zellij", "none"],
                    &notes,
                    &default,
                )
                .short("")
                .help("The multiplexer to use outside one"),
            );
        }
        Section::Hosts => {
            out.title = "HOSTS · remote machines".to_owned();
            out.intro.push(
                "tde reads no hosts from the config yet: remote hosts arrive with `tde host`. \
                 Nothing to set here."
                    .to_owned(),
            );
        }
        Section::Layout => {
            out.title = "LAYOUT · the nav, the sidebar, the preview".to_owned();
            let panes = dev_panes(draft);
            let has_ctx = panes
                .iter()
                .any(|p| surface(p).as_deref() == Some("context"));
            let shape: Vec<String> = panes
                .iter()
                .map(|p| {
                    format!(
                        "{} {}",
                        surface(p).unwrap_or_default(),
                        p.get("side").and_then(Value::as_str).unwrap_or("")
                    )
                })
                .collect();
            out.intro.push(format!(
                "`tde layout apply dev` opens: {}.",
                if shape.is_empty() {
                    "nothing".to_owned()
                } else {
                    shape.join(", ")
                }
            ));
            out.questions.push(
                choice(
                    Q::NavStart,
                    "nav opens",
                    &["full", "condensed"],
                    &[],
                    &cur(&["nav", "start"]),
                )
                .short("nav")
                .help(
                    "The nav opens full (session blocks, cards, last output) or condensed \
                     (one row per session); z switches",
                ),
            );
            out.questions.push(
                Question::new(
                    Q::LayoutContext.id(),
                    "context sidebar",
                    Kind::YesNo,
                    Answer::Yes(has_ctx),
                )
                .short("ctx")
                .help("Open the context sidebar in the dev layout?"),
            );
            out.questions.push(
                choice(
                    Q::StatusLine,
                    "status line",
                    &["auto", "always", "never"],
                    &[],
                    &cur(&["nav", "status_line"]),
                )
                .help("The nav's last row shows the status line"),
            );
            out.questions.push(
                choice(
                    Q::PreviewLayout,
                    "preview",
                    &["auto", "columns", "rows"],
                    &[],
                    &cur(&["preview", "layout"]),
                )
                .help(
                    "The portal preview sits beside the list (columns), under it (rows), or \
                     by width",
                ),
            );
        }
        Section::Hooks => {
            out.title = "AGENT HOOKS · status for the nav, dashboard and phone".to_owned();
            out.intro.push(
                "tde reads agent state from hooks, never the screen. `tde setup <agent>` \
                 merges them in and keeps every other tool's hooks. Nothing here goes into \
                 config.yaml, and nothing is installed until you confirm, with the diff."
                    .to_owned(),
            );
            let items = Agent::ALL
                .iter()
                .map(|a| {
                    let place = hook_target(*a, ctx.home);
                    let note = if (ctx.found)(a.name()) {
                        place
                    } else {
                        format!("{place}, not found on PATH")
                    };
                    Opt::new(a.name(), note)
                })
                .collect();
            out.questions.push(
                Question::new(
                    Q::Hooks.id(),
                    "Install them for:",
                    Kind::Checks { items },
                    Answer::Checks(Vec::new()),
                )
                .short("")
                .help("Hooks for each agent you check; none by default"),
            );
            out.outro
                .push("Undo any time: tde setup <agent> --uninstall".to_owned());
        }
        Section::Keys => {
            out.title = "KEYS · tde's keys beside your multiplexer's".to_owned();
            out.questions.push(
                choice(
                    Q::KeysPreset,
                    "preset",
                    &["vi", "fzf"],
                    &[],
                    &cur(&["keys", "preset"]),
                )
                .short("")
                .quiet_at(Answer::Pick("vi".to_owned()))
                .help("Keymap to start from"),
            );
            out.questions.push(
                Question::new(
                    Q::KeysPrefix.id(),
                    "prefix",
                    Kind::Text { one_word: true },
                    Answer::Text(cur(&["keys", "prefix"])),
                )
                // The board's `prefix a` is tde's sub-prefix; the multiplexer's is said
                // only when it is not tmux's default.
                .short("")
                .quiet_at(Answer::Text("C-b".to_owned()))
                .help("Your multiplexer's prefix, which tde never binds (C-b, C-a, M-space)"),
            );
            match sub_prefix(&sub_lists(draft)) {
                Some(sub) => out.questions.push(
                    Question::new(
                        Q::KeysSub.id(),
                        "sub-prefix",
                        Kind::Text { one_word: true },
                        Answer::Text(sub),
                    )
                    .short("prefix")
                    .help(
                        "tde's sub-prefix: the key after the prefix for the nav, \
                             attention, context and dash",
                    ),
                ),
                None => out.outro.push(
                    "The nav, attention, context and dash keys share no sub-prefix; set them \
                     under `keys:` by hand."
                        .to_owned(),
                ),
            }
        }
        Section::Theme => {
            out.title = "THEME · glyphs and colors".to_owned();
            out.intro.push(
                "Glyphs: nerd needs a Nerd Font, unicode any modern font, ascii works \
                 everywhere."
                    .to_owned(),
            );
            out.questions.push(
                choice(
                    Q::Icons,
                    "icons",
                    &["nerd", "unicode", "ascii"],
                    &[],
                    &cur(icons_segs(draft)),
                )
                .short("icons")
                .help("Icon set"),
            );
            // Asked first of the colors: every unset token's default depends on it.
            // Unset reads `auto`, the default; `auto` keeps the line out.
            let bg_now = draft
                .get(&["theme", "background"])
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .to_owned();
            out.questions.push(
                choice(
                    Q::ThemeBackground,
                    "background",
                    &["auto", "dark", "light"],
                    &[],
                    &bg_now,
                )
                .short("background")
                .help(
                    "Your terminal's background, for tde's default text colors. auto: \
                     COLORFGBG, else dark inside tmux (on a light terminal in tmux, pick \
                     light), else the terminal's own colors",
                )
                .full_screen_only(),
            );
            // What an unset token draws on each answer to it, so the shown default
            // follows the answer as it changes.
            // That is the preset's palette at truecolor (`theme.preset: auto`), else the
            // terminal's own colors.
            let depth = crate::depth::init_quiet(None);
            let on = |setting: tde_core::BackgroundSetting| {
                Theme::resolve(
                    &tde_core::ThemeConfig::default(),
                    crate::depth::background(setting),
                    depth,
                )
                .0
                .tokens()
            };
            let (auto, dark, light) = (
                on(tde_core::BackgroundSetting::Auto),
                on(tde_core::BackgroundSetting::Dark),
                on(tde_core::BackgroundSetting::Light),
            );
            let of = |tokens: &[(&str, tde_core::Color)], token: &str| {
                tokens
                    .iter()
                    .find(|(n, _)| *n == token)
                    .map_or(tde_core::Color::Default, |(_, c)| *c)
            };
            for token in theme_tokens() {
                let segs: Vec<&str> = std::iter::once("theme").chain(token.split('.')).collect();
                let now = draft.get(&segs).and_then(Value::as_str).map(str::to_owned);
                // Unset (`""`, drawn `default`) first, always: a token set before goes
                // back to the default by losing its line. Then the value it has.
                let mut choices: Vec<String> = vec![String::new()];
                choices.extend(now.clone());
                for c in ANSI_NAMES.iter().chain(["default", "dim"].iter()) {
                    if now.as_deref() != Some(*c) {
                        choices.push((*c).to_owned());
                    }
                }
                if token == "bg.selected" && now.as_deref() != Some("inverse") {
                    choices.push("inverse".to_owned());
                }
                out.questions.push(
                    Question::new(
                        Q::Theme(token).id(),
                        token,
                        Kind::Color {
                            choices,
                            default: of(&auto, token),
                            follows: Some(form::Follows {
                                question: Q::ThemeBackground.id(),
                                defaults: vec![
                                    ("auto".to_owned(), of(&auto, token)),
                                    ("dark".to_owned(), of(&dark, token)),
                                    ("light".to_owned(), of(&light, token)),
                                ],
                            }),
                        },
                        Answer::Color(now),
                    )
                    .help(format!(
                        "theme.{token}: h l through default and the ANSI colors, or i to \
                         type color0 to color255 or #rrggbb"
                    ))
                    .full_screen_only(),
                );
            }
            out.outro.push(if ctx.full_screen {
                "Unset tokens keep tde's default for the background above, shown beside \
                 each; `default` unsets one again (its line goes). Check them with `tde \
                 theme --check`."
                    .to_owned()
            } else {
                "Colors: run `tde configure theme` full screen to pick them with a swatch, or \
                 set `theme:` tokens in config.yaml (`theme.background: light` on a light \
                 terminal); check them with `tde theme --check`."
                    .to_owned()
            });
        }
        Section::Groups => {
            out.title = "GROUPS · the group level of a lens".to_owned();
            let names: Vec<String> = draft
                .get(&["groups"])
                .and_then(Value::as_array)
                .map(|g| {
                    g.iter()
                        .filter_map(|g| g.get("name").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            out.intro.push(format!(
                "Groups head the `group` level of a lens. Yours: {}. Matching by `repo:` or \
                 `tag:` is set by hand.",
                listed(&names)
            ));
            out.questions.push(
                Question::new(
                    Q::Groups.id(),
                    "New groups:",
                    Kind::Entries {
                        fields: vec!["name".to_owned(), "directories, comma-separated".to_owned()],
                    },
                    Answer::Entries(Vec::new()),
                )
                .short("")
                .help("A name, then its directories (for example ~/work)"),
            );
        }
        Section::Actions => {
            out.title = "ACTIONS · your tools on the row you picked".to_owned();
            match &ctx.binds {
                TmuxBinds::Outside => out.intro.push(
                    "Not in tmux: tmux's keys are not read, so none is imported. Run it \
                     inside tmux for that."
                        .to_owned(),
                ),
                TmuxBinds::Failed(e) => out.intro.push(format!("tmux's keys not read: {e}.")),
                TmuxBinds::Read(_) => {}
            }
            let offered = offered(draft, ctx);
            if offered.is_empty() {
                let all: Vec<String> = presets::all()
                    .iter()
                    .map(|p| p.requires.join(" + "))
                    .collect();
                out.intro.push(format!(
                    "Presets for {}: none of them is on PATH, or `actions:` has it already. \
                     Nothing to add.",
                    all.join(", ")
                ));
            } else {
                out.intro.push(format!(
                    "Presets for the tools found on PATH. Each one you check is added under \
                     `actions:`, to edit there; `tde run <name>` or its key (`{}`) runs it.",
                    chord(draft, "<key>")
                ));
                let items = offered
                    .iter()
                    .map(|p| {
                        let mut note = p.action.run.as_str().to_owned();
                        if let Some(k) = &p.action.key {
                            note = format!("{note}, {}", chord(draft, k.as_str()));
                        }
                        if let Some(n) = &p.note {
                            note = format!("{note}; {n}");
                        }
                        Opt::new(p.name(), note)
                    })
                    .collect();
                out.questions.push(
                    Question::new(
                        Q::Actions.id(),
                        "Add these actions:",
                        Kind::Checks { items },
                        Answer::Checks(Vec::new()),
                    )
                    .short("")
                    .help("Presets to add; none by default"),
                );
                let bound: Vec<String> = offered
                    .iter()
                    .filter_map(|p| {
                        tmux_bind(p, ctx.binds.list())
                            .map(|b| format!("prefix {} {} ({})", b.key, p.name(), b.command))
                    })
                    .collect();
                if !bound.is_empty() {
                    out.intro
                        .push(format!("tmux binds some of them: {}.", bound.join("; ")));
                    out.questions.push(
                        Question::new(
                            Q::ActionKeys.id(),
                            "tmux keys",
                            Kind::YesNo,
                            Answer::Yes(true),
                        )
                        .short("tmux keys")
                        .quiet_at(Answer::Yes(true))
                        .help(format!(
                            "Give each one added tmux's key for it (prefix P becomes {})",
                            chord(draft, "P")
                        )),
                    );
                }
                out.outro.push(
                    "A key another action or `keys.global` holds, or one the actions menu \
                     reads, is not taken: the action keeps its own key, or none, and \
                     configure says which."
                        .to_owned(),
                );
            }
        }
        Section::Dispatch => {
            out.title = "DISPATCH · filling idle capacity".to_owned();
            out.intro.push(
                "Filling idle capacity (ask before each launch, decision 48) is not a setting \
                 yet: it arrives with the dashboard's Dispatch tab. Nothing to set here."
                    .to_owned(),
            );
        }
    }
    out
}

/// What applying a section's answers did.
#[derive(Debug, Default)]
struct Applied {
    /// Agents whose hooks to install, after the confirmation.
    hooks: Vec<Agent>,
    /// One line per key: changed, or not changed and why.
    notes: Vec<Note>,
}

#[derive(Debug)]
struct Note {
    text: String,
    refused: bool,
}

impl Applied {
    fn said(&mut self, what: &str, r: Result<bool, Refused>) {
        match r {
            Ok(true) => self.notes.push(Note {
                text: format!("{what}: changed"),
                refused: false,
            }),
            Ok(false) => {}
            Err(m) => self.refuse(format!("{what}: not changed: {m}")),
        }
    }

    fn refuse(&mut self, text: String) {
        self.notes.push(Note {
            text,
            refused: true,
        });
    }
}

/// Write one section's answers into `draft`. Shared by both front ends: the line
/// prompt applies each section as it is answered, the full-screen form every section
/// from the start whenever an answer changes (the preview) and once at the end.
fn apply(draft: &mut Draft, s: &form::Section, answers: &Answers, ctx: &Ctx<'_>) -> Applied {
    let mut out = Applied::default();
    for q in &s.questions {
        let Some(a) = answers.get(&q.id) else {
            continue;
        };
        let Some(which) = Q::from_id(&q.id) else {
            out.refuse(format!(
                "{}: not changed: configure asks no such question",
                q.id
            ));
            continue;
        };
        match (which, a) {
            (_, Answer::Keep) => {}
            (Q::LayoutContext, Answer::Yes(want)) => {
                let panes = dev_panes(draft);
                let has = panes
                    .iter()
                    .any(|p| surface(p).as_deref() == Some("context"));
                if *want != has {
                    let mut new: Vec<Value> = panes
                        .iter()
                        .filter(|p| surface(p).as_deref() != Some("context"))
                        .cloned()
                        .collect();
                    if *want {
                        let ctx_pane = serde_json::json!({"surface": "context", "side": "right"});
                        let at = new
                            .iter()
                            .position(|p| surface(p).as_deref() == Some("status"))
                            .unwrap_or(new.len());
                        new.insert(at, ctx_pane);
                    }
                    let segs = ["layouts", "dev", "panes"];
                    out.said(&segs.join("."), draft.set(&segs, Value::Array(new)));
                }
            }
            (Q::Hooks, Answer::Checks(names)) => {
                // Without a terminal nobody chose: none installed, whatever was given.
                if ctx.asked {
                    out.hooks.extend(
                        Agent::ALL
                            .iter()
                            .filter(|a| names.iter().any(|n| n == a.name())),
                    );
                }
            }
            (Q::KeysPrefix, Answer::Text(t)) if t.split_whitespace().count() != 1 => {
                out.refuse("keys.prefix: not changed: one key, no spaces".to_owned());
            }
            (Q::KeysSub, Answer::Text(a)) => {
                let lists = sub_lists(draft);
                let Some(sub) = sub_prefix(&lists) else {
                    continue;
                };
                if a.split_whitespace().count() != 1 {
                    out.refuse("sub-prefix: not changed: one key, no spaces".to_owned());
                    continue;
                }
                if *a == sub {
                    continue;
                }
                for (field, list) in SUB.iter().zip(&lists) {
                    let new: Vec<Value> = list
                        .iter()
                        .map(|k| {
                            let w: Vec<&str> = k.split_whitespace().collect();
                            Value::String(match w.as_slice() {
                                [first, second] if *first == sub => format!("{a} {second}"),
                                _ => k.clone(),
                            })
                        })
                        .collect();
                    out.said(
                        &format!("keys.{field}"),
                        draft.set(&["keys", field], Value::Array(new)),
                    );
                }
            }
            (Q::Groups, Answer::Entries(entries)) => {
                for e in entries {
                    let (Some(name), Some(dirs)) = (e.first(), e.get(1)) else {
                        continue;
                    };
                    if group_exists(draft, name) {
                        out.refuse(format!("{name}: already a group"));
                        continue;
                    }
                    let dirs: Vec<Value> = dirs
                        .split(',')
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                        .map(|d| Value::String(d.to_owned()))
                        .collect();
                    if dirs.is_empty() {
                        out.refuse(format!("{name}: not added: a group here needs a directory"));
                        continue;
                    }
                    let item = serde_json::json!({"name": name, "path": dirs});
                    match draft.append(&["groups"], &[item]) {
                        Ok(()) => out.notes.push(Note {
                            text: format!("groups: added {name}"),
                            refused: false,
                        }),
                        Err(m) => out.refuse(format!("groups: not changed: {m}")),
                    }
                }
            }
            (Q::Actions, Answer::Checks(names)) => {
                // Without a terminal nobody chose: none added, whatever was given.
                if !ctx.asked {
                    continue;
                }
                let tmux_keys =
                    !matches!(answers.get(&Q::ActionKeys.id()), Some(Answer::Yes(false)));
                for p in offered(draft, ctx)
                    .into_iter()
                    .filter(|p| names.iter().any(|n| n == p.name()))
                {
                    let bind = if tmux_keys {
                        tmux_bind(p, ctx.binds.list())
                    } else {
                        None
                    };
                    // Against the draft as the presets before this one left it, so a
                    // key one of them just took counts.
                    let added = preset_action(draft, p, bind).and_then(|(def, said)| {
                        let item = action_item(&def)?;
                        draft
                            .append(&["actions"], &[item])
                            .map_err(|m| m.to_string())?;
                        Ok((def, said))
                    });
                    match added {
                        Ok((def, said)) => {
                            let key = def
                                .key
                                .as_ref()
                                .map(|k| format!(" ({})", chord(draft, k.as_str())))
                                .unwrap_or_default();
                            out.notes.push(Note {
                                text: format!("actions: added {}{key}", p.name()),
                                refused: false,
                            });
                            // Said as a refusal, so the full-screen form shows it too.
                            for s in said {
                                out.refuse(s);
                            }
                        }
                        Err(m) => out.refuse(format!("actions: {} not added: {m}", p.name())),
                    }
                }
            }
            (Q::ActionKeys, Answer::Yes(_)) => {}
            // `auto` is the default: its line goes, and a file without one stays so.
            (Q::ThemeBackground, Answer::Pick(v)) if v == "auto" => {
                if draft.get(&["theme", "background"]).is_some() {
                    out.said("theme.background", draft.remove(&["theme", "background"]));
                }
            }
            // A color back at `default`: the token's line goes.
            (Q::Theme(_), Answer::Color(None)) => {
                if let Some(segs) = which.key(draft) {
                    out.said(&segs.join("."), draft.remove(&segs));
                }
            }
            (
                Q::DefaultMux
                | Q::NavStart
                | Q::StatusLine
                | Q::PreviewLayout
                | Q::KeysPreset
                | Q::Icons
                | Q::ThemeBackground,
                Answer::Pick(v),
            )
            | (Q::KeysPrefix, Answer::Text(v))
            | (Q::Theme(_), Answer::Color(Some(v))) => {
                if let Some(segs) = which.key(draft) {
                    out.said(&segs.join("."), draft.set(&segs, Value::String(v.clone())));
                }
            }
            (_, a) => out.refuse(format!(
                "{}: not changed: {} is no answer to it",
                q.id,
                a.brief()
            )),
        }
    }
    out
}

/// Every section's answers written into `draft`: the agents whose hooks to install,
/// and why any answer could not be written. The full-screen form's preview, and its
/// end.
fn apply_all(
    draft: &mut Draft,
    questions: &Form,
    answers: &Answers,
    ctx: &Ctx<'_>,
) -> (Vec<Agent>, Vec<String>) {
    let mut hooks = Vec::new();
    let mut refused = Vec::new();
    for s in &questions.sections {
        let a = apply(draft, s, answers, ctx);
        refused.extend(a.notes.into_iter().filter(|n| n.refused).map(|n| n.text));
        hooks.extend(a.hooks);
    }
    (hooks, refused)
}

/// One section on the line prompt: ask each question, then apply the answers and say
/// what changed. Returns the agents whose hooks to install.
fn plain_section(
    ask: &mut Ask,
    draft: &mut Draft,
    s: &form::Section,
    ctx: &Ctx<'_>,
) -> Result<Vec<Agent>, Stop> {
    for p in &s.intro {
        println!("{p}");
    }
    let mut answers = Answers::new();
    for q in s.questions.iter().filter(|q| !q.full_screen_only) {
        // tmux's keys only matter for a preset checked.
        if q.id == Q::ActionKeys.id()
            && !matches!(answers.get(&Q::Actions.id()), Some(Answer::Checks(on)) if !on.is_empty())
        {
            continue;
        }
        let prompt = if q.help.is_empty() { &q.label } else { &q.help };
        let a = match (&q.kind, &q.default) {
            (Kind::Choice { options }, d) => {
                let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                let default = match d {
                    Answer::Pick(v) => v.clone(),
                    // Not one of the options: the current value, for the message.
                    _ => Q::from_id(&q.id)
                        .and_then(|w| w.key(draft))
                        .and_then(|segs| draft.get(&segs).and_then(Value::as_str))
                        .unwrap_or("")
                        .to_owned(),
                };
                Answer::Pick(ask.choose(prompt, &values, &default)?)
            }
            (Kind::YesNo, d) => Answer::Yes(ask.yes_no(prompt, matches!(d, Answer::Yes(true)))?),
            (Kind::Text { .. }, d) => {
                let default = match d {
                    Answer::Text(t) => t.as_str(),
                    _ => "",
                };
                Answer::Text(ask.text(prompt, default)?)
            }
            (Kind::Checks { items }, _) => {
                let (what, nobody) = checks_wording(&q.id, items);
                if ask.input.is_none() {
                    println!("{nobody}");
                    continue;
                }
                let mut on = Vec::new();
                for i in items {
                    if ask.yes_no(&format!("{} ({}): {what}", i.value, i.note), false)? {
                        on.push(i.value.clone());
                    }
                }
                Answer::Checks(on)
            }
            (Kind::Entries { .. }, _) => Answer::Entries(plain_groups(ask, draft)?),
            (Kind::Color { .. }, _) => continue,
        };
        answers.insert(q.id.clone(), a);
    }
    let applied = apply(draft, s, &answers, ctx);
    for n in &applied.notes {
        println!("  {}", n.text);
    }
    for p in &s.outro {
        println!("{p}");
    }
    Ok(applied.hooks)
}

/// A checks question on the line prompt: what each item asks, and what is said when
/// nobody can answer.
fn checks_wording(id: &str, items: &[Opt]) -> (&'static str, String) {
    if Q::from_id(id) == Some(Q::Hooks) {
        return (
            "install its hooks?",
            "No terminal: none installed. Run `tde setup <agent>` for the agents you use."
                .to_owned(),
        );
    }
    let names: Vec<&str> = items.iter().map(|i| i.value.as_str()).collect();
    (
        "add it?",
        format!("No terminal: none added of {}.", names.join(", ")),
    )
}

/// New groups on the line prompt: a name, then its directories, until an empty name.
fn plain_groups(ask: &mut Ask, draft: &Draft) -> Result<Vec<Vec<String>>, Stop> {
    let mut entries: Vec<Vec<String>> = Vec::new();
    loop {
        let name = ask.text("New group's name (Enter when done)", "")?;
        if name.is_empty() {
            return Ok(entries);
        }
        let exists = group_exists(draft, &name) || entries.iter().any(|e| e.first() == Some(&name));
        if exists {
            println!("  {name}: already a group");
            continue;
        }
        let dirs = ask.text(
            "  Its directories, comma-separated (for example ~/work)",
            "",
        )?;
        if dirs.split(',').all(|d| d.trim().is_empty()) {
            println!("  {name}: not added: a group here needs a directory");
            continue;
        }
        entries.push(vec![name, dirs]);
    }
}

/// What is waiting for the one confirmation: a config write, hook installs, or both.
#[derive(Debug, Clone, Copy)]
struct Pending {
    changed: bool,
    hooks: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// Write the config (when it changed) and install the hooks.
    Write,
    /// Print the YAML; install nothing.
    Print,
    /// Write nothing, install nothing.
    Skip,
}

/// The one question before anything is written or installed. The default is always
/// to change nothing.
fn decide(
    ask: &mut Ask,
    through: Option<&Through>,
    path: &Path,
    yes: bool,
    what: Pending,
) -> Result<Decision, Stop> {
    if yes {
        return Ok(Decision::Write);
    }
    if let (Some(t), true) = (through, what.changed) {
        println!("It is a link, so writing goes into {}.", shown(&t.write_to));
        let prompt = if what.hooks {
            "w write through the link and install the hooks, p print the YAML (no hooks), \
             n skip both"
        } else {
            "w write through the link, p print the YAML, n skip"
        };
        let a = ask.choose(prompt, &["w", "p", "n"], "n")?;
        return Ok(match a.as_str() {
            "w" => Decision::Write,
            "p" => Decision::Print,
            _ => Decision::Skip,
        });
    }
    let question = match (what.changed, what.hooks) {
        (true, true) => format!("Write {} and install these hooks?", shown(path)),
        (true, false) => format!("Write {}?", shown(path)),
        _ => "Install these hooks?".to_owned(),
    };
    Ok(if ask.yes_no(&question, false)? {
        Decision::Write
    } else {
        Decision::Skip
    })
}

/// Why the questions stopped.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The user quit: nothing is written.
    Quit,
    /// A question has no answer to take: no terminal, and its default is not one of
    /// the choices. Nothing is written.
    NoAnswer(String),
}

/// Questions on stdin, or (`input` is `None`, no terminal) every default.
struct Ask {
    input: Option<Box<dyn BufRead>>,
}

impl Ask {
    fn text(&mut self, prompt: &str, default: &str) -> Result<String, Stop> {
        let Some(input) = self.input.as_mut() else {
            println!("{prompt} {default}  (no terminal: the default)");
            return Ok(default.to_owned());
        };
        if default.is_empty() {
            print!("{prompt} ");
        } else {
            print!("{prompt} [{default}] ");
        }
        let _ = io::stdout().flush();
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => {
                println!();
                Err(Stop::Quit)
            }
            Ok(_) => {
                let t = line.trim();
                Ok(if t.is_empty() { default } else { t }.to_owned())
            }
        }
    }

    /// One of `options` (a unique start of one will do); `q` quits. A `default` that
    /// is not one of them is not offered: at a terminal Enter asks again, and with no
    /// terminal there is no answer, which is an error rather than a loop.
    fn choose(&mut self, prompt: &str, options: &[&str], default: &str) -> Result<String, Stop> {
        let list = options.join(", ");
        let prompt = format!("{prompt} ({list})");
        let default = if options.contains(&default) {
            default
        } else if self.input.is_none() {
            return Err(Stop::NoAnswer(format!(
                "{prompt}: the current value {default:?} is none of them, and with no \
                 terminal nobody can choose; set it in config.yaml"
            )));
        } else {
            ""
        };
        loop {
            let a = self.text(&prompt, default)?;
            if a == "q" {
                return Err(Stop::Quit);
            }
            if let Some(exact) = options.iter().find(|o| **o == a) {
                return Ok((*exact).to_owned());
            }
            let hits: Vec<&&str> = options.iter().filter(|o| o.starts_with(&a)).collect();
            if let ([one], false) = (hits.as_slice(), a.is_empty()) {
                return Ok((**one).to_owned());
            }
            println!("  one of: {list}");
        }
    }

    fn yes_no(&mut self, prompt: &str, default: bool) -> Result<bool, Stop> {
        loop {
            let a = self.text(&format!("{prompt} (y/n)"), if default { "y" } else { "n" })?;
            match a.to_ascii_lowercase().as_str() {
                "y" | "yes" => return Ok(true),
                "n" | "no" => return Ok(false),
                "q" => return Err(Stop::Quit),
                _ => println!("  y or n"),
            }
        }
    }
}

/// Why an answer was not written into the draft.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    /// The loader rejects the value, or the edited text.
    Invalid(String),
    /// The edit loads, but changes some other setting too.
    Spills,
    /// The editor cannot reach `key` without rewriting it.
    Unreachable { key: String, why: EditError },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(e) => f.write_str(e),
            Self::Spills => f.write_str(
                "editing it in place would change other settings; set it in config.yaml \
                 by hand",
            ),
            Self::Unreachable { key, why } => write!(
                f,
                "`{key}`: {why}. Set it in config.yaml by hand (configure never rewrites \
                 a block, so its comments stay)"
            ),
        }
    }
}

/// The config text being edited, and what it loads to.
#[derive(Debug, Clone)]
struct Draft {
    text: String,
    path: PathBuf,
    /// The config the text loads to, as JSON.
    json: Value,
}

impl Draft {
    fn new(text: String, path: &Path) -> Result<Self> {
        let json = serde_json::to_value(Config::parse(&text, path)?)?;
        Ok(Self {
            text,
            path: path.to_owned(),
            json,
        })
    }

    fn get(&self, segs: &[&str]) -> Option<&Value> {
        segs.iter().try_fold(&self.json, |v, s| v.get(s))
    }

    /// `expected` as the loader would give it back: defaults filled in.
    fn normalize(expected: Value) -> Result<Value, Refused> {
        let invalid = |e: serde_json::Error| Refused::Invalid(e.to_string());
        let c: Config = serde_json::from_value(expected).map_err(invalid)?;
        serde_json::to_value(c).map_err(invalid)
    }

    /// Take `text` if it loads to `expected` and nothing else.
    fn accept(&mut self, text: String, expected: Value) -> Result<(), Refused> {
        let expected = Self::normalize(expected)?;
        let got = Config::parse(&text, &self.path).map_err(|e| Refused::Invalid(e.to_string()))?;
        let got = serde_json::to_value(got).map_err(|e| Refused::Invalid(e.to_string()))?;
        if got != expected {
            return Err(Refused::Spills);
        }
        self.text = text;
        self.json = got;
        Ok(())
    }

    /// The key the editor stopped at, for the message.
    fn unreachable(segs: &[&str], why: EditError) -> Refused {
        let depth = match why {
            EditError::NotABlock { depth }
            | EditError::MultiLineFlow { depth }
            | EditError::NotAKey { depth, .. } => depth,
        };
        Refused::Unreachable {
            key: segs[..=depth.min(segs.len() - 1)].join("."),
            why,
        }
    }

    /// Set the key at `segs`. `Ok(false)`: it already had that value.
    fn set(&mut self, segs: &[&str], v: Value) -> Result<bool, Refused> {
        if self.get(segs) == Some(&v) {
            return Ok(false);
        }
        let mut expected = self.json.clone();
        put(&mut expected, segs, v.clone());
        let text = yaml_edit::set(&self.text, segs, &inline(&v))
            .map_err(|e| Self::unreachable(segs, e))?;
        self.accept(text, expected)?;
        Ok(true)
    }

    /// Unset the key at `segs`: its line goes (with the comment lines just above it,
    /// and a parent it leaves empty), so the loader's default applies again.
    /// `Ok(false)`: it was not set.
    fn remove(&mut self, segs: &[&str]) -> Result<bool, Refused> {
        if self.get(segs).is_none_or(Value::is_null) {
            return Ok(false);
        }
        let mut expected = self.json.clone();
        put(&mut expected, segs, Value::Null);
        let text = yaml_edit::remove(&self.text, segs).map_err(|e| Self::unreachable(segs, e))?;
        if text == self.text {
            return Err(Refused::Invalid(format!(
                "`{}` is not set on a line of its own",
                segs.join(".")
            )));
        }
        self.accept(text, expected)?;
        Ok(true)
    }

    /// Add `items` (maps) to the list at `segs`.
    fn append(&mut self, segs: &[&str], items: &[Value]) -> Result<(), Refused> {
        let mut expected = self.json.clone();
        let mut list = self
            .get(segs)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.extend(items.iter().cloned());
        put(&mut expected, segs, Value::Array(list));
        let lines: Vec<Vec<String>> = items.iter().map(block_item).collect();
        let text =
            yaml_edit::append(&self.text, segs, &lines).map_err(|e| Self::unreachable(segs, e))?;
        self.accept(text, expected)
    }

    /// The text to write: with the schema modeline on its first line, in the file's
    /// own line ending.
    fn finished(&self) -> String {
        const MODELINE: &str = "# yaml-language-server: $schema=";
        if self.text.starts_with(MODELINE) {
            return self.text.clone();
        }
        let eol = if self
            .text
            .split('\n')
            .next()
            .is_some_and(|l| l.ends_with('\r'))
            && self.text.contains('\n')
        {
            "\r\n"
        } else {
            "\n"
        };
        let rest: String = self
            .text
            .split_inclusive('\n')
            .filter(|l| !l.starts_with(MODELINE))
            .collect();
        format!("{MODELINE}{SCHEMA_URL}{eol}{rest}")
    }
}

/// Set `v` at `segs` in `root`, making maps on the way.
fn put(root: &mut Value, segs: &[&str], v: Value) {
    let Some((last, parents)) = segs.split_last() else {
        *root = v;
        return;
    };
    let mut at = root;
    for s in parents {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }
        let Value::Object(m) = at else { return };
        at = m
            .entry((*s).to_owned())
            .or_insert(Value::Object(Map::new()));
    }
    if !at.is_object() {
        *at = Value::Object(Map::new());
    }
    if let Value::Object(m) = at {
        m.insert((*last).to_owned(), v);
    }
}

/// A value on one line: strings double-quoted (decision 51), lists and maps in flow
/// style.
fn inline(v: &Value) -> String {
    match v {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(m) if m.is_empty() => "{}".to_owned(),
        Value::Object(m) => {
            let pairs: Vec<String> = leading(m)
                .map(|(k, v)| format!("{}: {}", yaml_edit::key_text(k), inline(v)))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }
        other => other.to_string(),
    }
}

/// A map's entries with the one that names it (`name`, `surface`) first, then an
/// action's in the order the docs write them (`run`, `when`, `open`, `key`, `on`).
fn leading(m: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    const FIRST: [&str; 7] = ["name", "surface", "run", "when", "open", "key", "on"];
    FIRST
        .iter()
        .filter_map(|k| m.get_key_value(*k))
        .chain(m.iter().filter(|(k, _)| !FIRST.contains(&k.as_str())))
}

/// A list item's lines, `name` first.
fn block_item(v: &Value) -> Vec<String> {
    let Value::Object(m) = v else {
        return vec![inline(v)];
    };
    leading(m)
        .map(|(k, v)| format!("{}: {}", yaml_edit::key_text(k), inline(v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_takes_only_the_look_of_the_config() {
        let dir = std::env::temp_dir().join(format!("tde-cli-fake-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.yaml");
        std::fs::write(
            &path,
            "icons:\n  set: ascii\ntheme:\n  bg:\n    focus: color236\n",
        )
        .expect("write");
        let (theme, glyphs) = sample_look(&path).expect("look");
        assert_eq!(theme.bg_focus, tde_core::Color::Indexed(236));
        assert_eq!(glyphs, tde_core::IconSet::Ascii);
        // No file: the default look.
        let none = sample_look(&dir.join("missing.yaml")).expect("look");
        // What no file draws is the preset's: a faint panel at truecolor, none at 256.
        let depth = crate::depth::init_quiet(None);
        let preset = Theme::resolve(
            &tde_core::ThemeConfig::default(),
            crate::depth::background(tde_core::BackgroundSetting::Auto),
            depth,
        )
        .0;
        assert_eq!(none.0.bg_focus, preset.bg_focus);
        assert_eq!(
            std::fs::read_dir(&dir).expect("dir").count(),
            1,
            "nothing written"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn answers(a: &str) -> Ask {
        Ask {
            input: Some(Box::new(io::Cursor::new(a.to_owned()))),
        }
    }

    fn ctx(asked: bool, first_run: bool) -> Ctx<'static> {
        Ctx {
            first_run,
            asked,
            full_screen: false,
            home: Some(Path::new("/path/to/home")),
            found: |_| false,
            presets: Vec::new(),
            binds: TmuxBinds::Outside,
        }
    }

    /// Every section on the line prompt, answered from `answers_`.
    fn wizard_on(text: &str, answers_: &str) -> (Draft, Result<Vec<Agent>, Stop>) {
        let mut draft =
            Draft::new(text.to_owned(), Path::new("/path/to/config.yaml")).expect("loads");
        let ctx = ctx(true, false);
        let mut ask = answers(answers_);
        let sections: Vec<form::Section> = Section::ALL
            .iter()
            .map(|s| build(*s, &draft, &ctx))
            .collect();
        let mut hooks = Vec::new();
        let r = sections
            .iter()
            .try_for_each(|s| {
                hooks.extend(plain_section(&mut ask, &mut draft, s, &ctx)?);
                Ok(())
            })
            .map(|()| hooks);
        (draft, r)
    }

    /// Answers for every section: multiplexer, layout (4), hooks (4), keys (3),
    /// theme, groups (name, dirs, done).
    const ANSWERS: &str = "zellij\ncondensed\nn\nnever\nrows\nn\nn\nn\nn\nfzf\nC-a\ng\nascii\nwork\n\
                           ~/work, ~/clients\n\n";

    #[test]
    fn every_answer_lands_on_its_key_and_the_rest_of_the_file_stays() {
        let example = Config::example();
        let (draft, r) = wizard_on(&example, ANSWERS);
        assert!(r.expect("no quit").is_empty());
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.default_mux, tde_core::DefaultMux::Zellij);
        assert_eq!(c.nav.start, tde_core::nav_share::NavStart::Condensed);
        assert_eq!(c.keys.preset, tde_core::KeyPreset::Fzf);
        assert_eq!(c.keys.prefix, "C-a");
        assert_eq!(c.keys.nav_toggle, ["g n"]);
        assert_eq!(c.keys.dash, ["g d"]);
        assert_eq!(c.icons.set, tde_core::IconSet::Ascii);
        assert_eq!(c.groups.len(), 1);
        assert_eq!(c.groups[0].path, ["~/work", "~/clients"]);
        let dev = &c.layouts["dev"].panes;
        assert!(
            dev.iter()
                .all(|p| p.surface != tde_core::layout::Surface::Context)
        );
        // Every comment line of the example is still there.
        for l in example.lines().filter(|l| l.trim_start().starts_with('#')) {
            assert!(draft.text.contains(l), "lost {l:?}");
        }
        // Only the keys the answers changed differ.
        let changed = unified_diff(&example, &draft.text, "f")
            .lines()
            .filter(|l| l.starts_with('-') && !l.starts_with("---"))
            .count();
        assert_eq!(changed, 13, "{}", unified_diff(&example, &draft.text, "f"));
    }

    #[test]
    fn enter_everywhere_changes_nothing() {
        let example = Config::example();
        let (draft, r) = wizard_on(&example, &"\n".repeat(20));
        assert!(r.is_ok());
        assert_eq!(draft.text, example);
    }

    #[test]
    fn end_of_input_quits() {
        let (_, r) = wizard_on(&Config::example(), "zellij\n");
        assert!(r.is_err());
    }

    #[test]
    fn a_users_own_file_keeps_its_comments_and_keys() {
        let text = "# my tde config\nicons: unicode   # fonts are hard\nmouse: false\n";
        let (draft, _) = wizard_on(
            text,
            "tmux\n\ny\nauto\nauto\nn\nn\nn\nn\nvi\nC-b\na\nascii\n\n",
        );
        assert!(
            draft.text.starts_with(
                "# my tde config\nicons: \"ascii\"   # fonts are hard\nmouse: false\n"
            ),
            "{}",
            draft.text
        );
        let out = draft.finished();
        assert!(
            out.starts_with(&format!(
                "# yaml-language-server: $schema={SCHEMA_URL}\n# my tde config\n"
            )),
            "{out}"
        );
    }

    #[test]
    fn a_key_under_a_flow_mapping_is_refused_never_re_rendered() {
        let text = "icons: {set: nerd, agents: text}  # mine\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        let r = d.set(&["icons", "set"], Value::String("ascii".into()));
        let Err(e @ Refused::Unreachable { .. }) = r else {
            panic!("{r:?}");
        };
        assert!(e.to_string().contains("`icons`"), "{e}");
        assert!(e.to_string().contains("by hand"), "{e}");
        assert_eq!(d.text, text);
        // An anchor on the way is the same.
        let text = "keys: &k\n  preset: vi\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert!(matches!(
            d.set(&["keys", "preset"], Value::String("fzf".into())),
            Err(Refused::Unreachable { .. })
        ));
        assert_eq!(d.text, text);
        // And a flow list `groups` is not rewritten to add one.
        let text = "groups: [{name: a, path: [~/a]}]\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        let item = serde_json::json!({"name": "b", "path": ["~/b"]});
        assert!(matches!(
            d.append(&["groups"], &[item]),
            Err(Refused::Unreachable { .. })
        ));
        assert_eq!(d.text, text);
    }

    #[test]
    fn a_crlf_file_keeps_its_line_endings() {
        let text = "# mine\r\nicons: unicode  # fonts\r\nmouse: false\r\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert_eq!(d.set(&["icons"], Value::String("ascii".into())), Ok(true));
        assert_eq!(
            d.finished(),
            format!(
                "# yaml-language-server: $schema={SCHEMA_URL}\r\n# mine\r\n\
                 icons: \"ascii\"  # fonts\r\nmouse: false\r\n"
            )
        );
    }

    #[test]
    fn no_terminal_and_a_default_that_is_no_choice_is_an_error_not_a_loop() {
        let mut ask = Ask { input: None };
        assert!(matches!(
            ask.choose("pick", &["a", "b"], "c"),
            Err(Stop::NoAnswer(_))
        ));
        assert_eq!(ask.choose("pick", &["a", "b"], "b"), Ok("b".to_owned()));
        // At a terminal Enter asks again; an answer then counts.
        let mut ask = answers("\nb\n");
        assert_eq!(ask.choose("pick", &["a", "b"], "c"), Ok("b".to_owned()));
    }

    #[test]
    fn with_no_terminal_the_multiplexer_keeps_the_documented_default() {
        let example = Config::example();
        let mut draft = Draft::new(example.clone(), Path::new("x")).expect("loads");
        let mut ctx = ctx(false, true);
        // Whatever is on the PATH, nobody was asked.
        ctx.found = |_| true;
        let s = build(Section::Multiplexer, &draft, &ctx);
        plain_section(&mut Ask { input: None }, &mut draft, &s, &ctx).expect("no stop");
        assert_eq!(draft.text, example);
    }

    #[test]
    fn hooks_default_to_none_and_only_a_yes_adds_one() {
        let (_, r) = wizard_on(&Config::example(), &"\n".repeat(20));
        assert_eq!(r, Ok(Vec::new()));
        // multiplexer, layout (4), then claude y, opencode Enter, pi n, hermes y.
        let (_, r) = wizard_on(&Config::example(), "\n\n\n\n\ny\n\nn\ny\n\n\n\n\n\n");
        assert_eq!(r, Ok(vec![Agent::Claude, Agent::Hermes]));
    }

    fn link() -> Through {
        Through::for_test("/path/to/dotfiles/config.yaml")
    }

    #[test]
    fn the_one_confirmation_covers_the_write_and_the_hooks() {
        let p = Path::new("/path/to/config.yaml");
        let both = Pending {
            changed: true,
            hooks: true,
        };
        let hooks_only = Pending {
            changed: false,
            hooks: true,
        };
        // Enter is no: nothing written, nothing installed.
        for w in [both, hooks_only] {
            assert_eq!(
                decide(&mut answers("\n"), None, p, false, w),
                Ok(Decision::Skip)
            );
            assert_eq!(
                decide(&mut answers("y\n"), None, p, false, w),
                Ok(Decision::Write)
            );
        }
        assert_eq!(
            decide(&mut answers(""), None, p, true, both),
            Ok(Decision::Write)
        );
        assert_eq!(
            decide(&mut answers(""), None, p, false, both),
            Err(Stop::Quit)
        );
    }

    #[test]
    fn a_link_offers_write_print_or_skip() {
        let p = Path::new("/path/to/config.yaml");
        let w = Pending {
            changed: true,
            hooks: true,
        };
        let t = link();
        for (a, want) in [
            ("w\n", Decision::Write),
            ("p\n", Decision::Print),
            ("n\n", Decision::Skip),
            ("\n", Decision::Skip),
            ("x\nw\n", Decision::Write),
        ] {
            assert_eq!(
                decide(&mut answers(a), Some(&t), p, false, w),
                Ok(want),
                "{a:?}"
            );
        }
        assert_eq!(
            decide(&mut answers("q\n"), Some(&t), p, false, w),
            Err(Stop::Quit)
        );
        // `--yes` writes through the link without asking.
        assert_eq!(
            decide(&mut answers(""), Some(&t), p, true, w),
            Ok(Decision::Write)
        );
    }

    #[test]
    fn an_invalid_value_is_refused_and_the_text_kept() {
        let text = Config::example();
        let mut d = Draft::new(text.clone(), Path::new("x")).expect("loads");
        assert!(
            d.set(&["default_mux"], Value::String("screen".into()))
                .is_err()
        );
        assert_eq!(d.text, text);
    }

    #[test]
    fn an_existing_group_name_is_not_added_twice() {
        let text = "groups:\n  - name: work\n    path: [~/work]\n";
        let (draft, _) = wizard_on(text, "\n\n\n\n\nn\nn\nn\nn\n\n\n\n\nwork\n\n");
        assert_eq!(
            Config::parse(&draft.text, Path::new("x"))
                .expect("loads")
                .groups
                .len(),
            1
        );
    }

    /// The full-screen form, driven by keys (`U` is C-u), then applied as the CLI
    /// does at the end.
    fn full_screen(text: &str, keys: &str) -> (Draft, Configure, Vec<Agent>) {
        let mut draft =
            Draft::new(text.to_owned(), Path::new("/path/to/config.yaml")).expect("loads");
        let mut ctx = ctx(true, false);
        ctx.full_screen = true;
        let questions = form_of(None, &draft, &ctx);
        let mut c = Configure::new(questions.clone(), false);
        press(&mut c, keys);
        let (hooks, _) = apply_all(&mut draft, &questions, c.answers(), &ctx);
        (draft, c, hooks)
    }

    fn press(c: &mut Configure, keys: &str) {
        for ch in keys.chars() {
            c.key(match ch {
                '\n' => tde_tui::Key::Enter,
                'U' => tde_tui::Key::Ctrl('u'),
                ch => tde_tui::Key::Char(ch),
            });
        }
    }

    #[test]
    fn every_question_built_is_one_apply_knows_and_an_unknown_id_is_refused() {
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let mut ctx = ctx(true, false);
        ctx.full_screen = true;
        let questions = form_of(None, &draft, &ctx);
        for q in questions.sections.iter().flat_map(|s| &s.questions) {
            assert_eq!(Q::from_id(&q.id).map(Q::id), Some(q.id.clone()));
        }
        assert_eq!(Q::from_id("theme.nope"), None);
        let s = form::Section {
            name: "x".into(),
            arg: "x".into(),
            title: "X".into(),
            intro: vec![],
            questions: vec![Question::new(
                "nav.nope",
                "nope",
                Kind::YesNo,
                Answer::Yes(true),
            )],
            outro: vec![],
        };
        let mut d = draft.clone();
        let a = apply(&mut d, &s, &s_answers(&s), &ctx);
        assert!(
            a.notes
                .iter()
                .any(|n| n.refused && n.text.contains("no such question"))
        );
        assert_eq!(d.text, draft.text);
        // An answer of the wrong kind is refused too, never written.
        let s = form::Section {
            questions: vec![Question::new(
                "nav.start",
                "x",
                Kind::YesNo,
                Answer::Yes(true),
            )],
            ..s
        };
        let a = apply(&mut d, &s, &s_answers(&s), &ctx);
        assert!(
            a.notes
                .iter()
                .any(|n| n.refused && n.text.contains("no answer to it"))
        );
        assert_eq!(d.text, draft.text);
    }

    fn s_answers(s: &form::Section) -> Answers {
        Form {
            sections: vec![s.clone()],
        }
        .defaults()
    }

    #[test]
    fn a_theme_color_set_goes_back_to_default_and_its_line_goes() {
        let example = Config::example();
        let draft = Draft::new(example.clone(), Path::new("x")).expect("loads");
        let mut ctx = ctx(true, false);
        ctx.full_screen = true;
        let questions = form_of(Some(Section::Theme), &draft, &ctx);
        // status.blocked (after icons and background): type a color, then h back
        // to default (unset).
        let mut c = Configure::new(questions.clone(), false);
        press(&mut c, "jjibright-red\n");
        let mut d = draft.clone();
        apply_all(&mut d, &questions, c.answers(), &ctx);
        assert!(d.text.contains("blocked: \"bright-red\""), "{}", d.text);
        // From the file with it set, the form offers default first, and it unsets.
        let set = Draft::new(d.text.clone(), Path::new("x")).expect("loads");
        let questions = form_of(Some(Section::Theme), &set, &ctx);
        let mut c = Configure::new(questions.clone(), false);
        press(&mut c, "jjh");
        assert_eq!(c.answer("theme.status.blocked"), &Answer::Color(None));
        let mut d = set.clone();
        let (_, refused) = apply_all(&mut d, &questions, c.answers(), &ctx);
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(d.text, example);
        let cfg = Config::parse(&d.text, Path::new("x")).expect("loads");
        assert_eq!(cfg.theme.status.blocked, None);
    }

    #[test]
    fn a_crlf_file_with_a_commented_token_unsets_it_and_keeps_the_rest() {
        let text = "# mine\r\ntheme:\r\n  accent: blue\r\n  # loud\r\n  status:\r\n    \
                    blocked: red\r\nmouse: false\r\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert_eq!(d.remove(&["theme", "status", "blocked"]), Ok(true));
        assert_eq!(
            d.text,
            "# mine\r\ntheme:\r\n  accent: blue\r\nmouse: false\r\n"
        );
        // Not set: nothing to do.
        assert_eq!(d.remove(&["theme", "status", "blocked"]), Ok(false));
        // Set in a flow mapping: refused, never re-rendered.
        let text = "theme: {accent: blue}\n";
        let mut d = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert!(matches!(
            d.remove(&["theme", "accent"]),
            Err(Refused::Unreachable { .. })
        ));
        assert_eq!(d.text, text);
    }

    #[test]
    fn the_section_list_reads_like_the_board() {
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let ctx = Ctx {
            found: |p| p == "tmux",
            full_screen: true,
            ..ctx(true, false)
        };
        let c = Configure::new(form_of(None, &draft, &ctx), false);
        let at = |arg: &str| {
            let i = c
                .form()
                .sections
                .iter()
                .position(|s| s.arg == arg)
                .expect("a section");
            c.summary(i)
        };
        assert_eq!(at("multiplexer"), "tmux (found)");
        assert_eq!(at("hosts"), "nothing yet");
        assert_eq!(at("layout"), "nav full, ctx on");
        assert_eq!(at("keys"), "prefix a");
        // `theme.background` unset reads `auto`; Enter keeps it out of the file.
        assert_eq!(at("theme"), "terminal colors, icons nerd, background auto");
        assert_eq!(at("dispatch"), "nothing yet");
    }

    #[test]
    fn both_front_ends_write_the_same_answers_the_same_way() {
        let example = Config::example();
        let (plain, r) = wizard_on(&example, ANSWERS);
        assert!(r.is_ok());
        // multiplexer: zellij; hosts; layout: condensed, no sidebar, status line never,
        // preview rows; hooks; keys: fzf, prefix C-a, sub-prefix g; theme: ascii;
        // groups: work.
        let keys = "ll\n\nljljlljll\n\nljiUC-a\njiUg\n\nll\nawork\n~/work, ~/clients\n\n";
        let (screen, c, hooks) = full_screen(&example, keys);
        assert!(hooks.is_empty());
        assert_eq!(screen.text, plain.text, "{:?}", c.answers());
    }

    #[test]
    fn full_screen_hooks_are_checked_and_b_keeps_answers() {
        // To the hooks (4), check claude and hermes, back to the layout, forward again.
        let (_, c, hooks) = full_screen(&Config::example(), "4 jjj b\n");
        assert_eq!(c.section_index(), 3);
        assert_eq!(hooks, vec![Agent::Claude, Agent::Hermes]);
    }

    #[test]
    fn a_theme_color_is_set_and_the_preview_draws_it() {
        let example = Config::example();
        let draft = Draft::new(example.clone(), Path::new("/path/to/config.yaml")).expect("loads");
        let mut ctx = ctx(true, false);
        ctx.full_screen = true;
        let questions = Form {
            sections: vec![build(Section::Theme, &draft, &ctx)],
        };
        let live = Live {
            base: &draft,
            form: &questions,
            ctx: &ctx,
            base_text: &example,
            shown: "~/.config/tde/config.yaml".to_owned(),
            link: None,
            new_file: false,
        };
        let mut c = Configure::new(questions.clone(), false);
        // icons, background, then status.blocked: type a color there.
        c.key(tde_tui::Key::Char('j'));
        c.key(tde_tui::Key::Char('j'));
        c.key(tde_tui::Key::Char('i'));
        for ch in "bright-red".chars() {
            c.key(tde_tui::Key::Char(ch));
        }
        c.key(tde_tui::Key::Enter);
        c.refresh(&live);
        let p = c.preview().expect("a preview");
        assert!(
            p.diff.iter().any(|l| l == "+    blocked: \"bright-red\""),
            "{:#?}",
            p.diff
        );
        assert_eq!(p.theme.status_blocked, tde_core::Color::Ansi(9));
        let mut d = draft.clone();
        apply(&mut d, &questions.sections[0], c.answers(), &ctx);
        let cfg = Config::parse(&d.text, Path::new("x")).expect("loads");
        assert_eq!(cfg.theme.status.blocked, Some(tde_core::Color::Ansi(9)));
        // Every comment of the example is still there.
        for l in example.lines().filter(|l| l.trim_start().starts_with('#')) {
            assert!(d.text.contains(l), "lost {l:?}");
        }
    }

    #[test]
    fn the_preview_lists_refusals_and_hooks() {
        let text = "keys: &k\n  preset: vi\n";
        let draft = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        let ctx = ctx(true, false);
        let questions = Form {
            sections: vec![
                build(Section::Hooks, &draft, &ctx),
                build(Section::Keys, &draft, &ctx),
            ],
        };
        let live = Live {
            base: &draft,
            form: &questions,
            ctx: &ctx,
            base_text: text,
            shown: "f".to_owned(),
            link: Some("a link".to_owned()),
            new_file: false,
        };
        let mut answers = questions.defaults();
        answers.insert("hooks".to_owned(), Answer::Checks(vec!["pi".to_owned()]));
        answers.insert("keys.preset".to_owned(), Answer::Pick("fzf".to_owned()));
        let p = live.preview(&answers);
        assert_eq!(p.hooks.len(), 1);
        assert!(
            p.hooks[0].starts_with("pi: /path/to/home/"),
            "{:?}",
            p.hooks
        );
        assert!(
            p.notes.iter().any(|n| n.contains("by hand")),
            "{:?}",
            p.notes
        );
        assert!(p.diff.is_empty(), "{:?}", p.diff);
    }

    /// A color question's unset default is tde's on the background the draft names:
    /// `text.body` near-black and `text.muted` the darker grey on `light`. Picking
    /// a background writes `theme.background`.
    #[test]
    fn theme_defaults_follow_the_drafts_background() {
        let body = |c: &Configure| {
            let q = c.form().sections[0]
                .questions
                .iter()
                .find(|q| q.id == "theme.text.body")
                .expect("text.body");
            c.color_default(q).expect("a color")
        };
        let form = |text: &str| {
            let draft = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
            form_of(Some(Section::Theme), &draft, &ctx(true, false))
        };
        // What an unset token draws is the preset's at the depth this process found
        // (tde's palette at truecolor, the terminal's own colors at 256).
        let depth = crate::depth::init_quiet(None);
        let drawn = |bg: tde_core::Background| {
            Theme::resolve(&tde_core::ThemeConfig::default(), Some(bg), depth).0
        };
        let (dark_t, light_t) = (
            drawn(tde_core::Background::Dark),
            drawn(tde_core::Background::Light),
        );
        let light = "theme:\n  background: light\n";
        let c = Configure::new(form(light), false);
        assert_eq!(body(&c), light_t.text);
        let q = c.form().sections[0]
            .questions
            .iter()
            .find(|q| q.id == "theme.text.muted")
            .expect("text.muted");
        assert_eq!(c.color_default(q), Some(light_t.text_muted));
        // The background is asked right after the icons, before the colors.
        let ids: Vec<&str> = c.form().sections[0].questions[..3]
            .iter()
            .map(|q| q.id.as_str())
            .collect();
        assert_eq!(ids, ["icons", "theme.background", "theme.status.blocked"]);
        // Answering it changes the defaults shown at once: light, then dark.
        let mut c = Configure::new(form("theme:\n  background: dark\n"), false);
        assert_eq!(body(&c), dark_t.text);
        press(&mut c, "jl");
        assert_eq!(
            c.answer("theme.background"),
            &Answer::Pick("light".to_owned())
        );
        assert_eq!(body(&c), light_t.text);
        // Unset reads auto, as the help says.
        let c = Configure::new(form(""), false);
        assert_eq!(
            c.answer("theme.background"),
            &Answer::Pick("auto".to_owned())
        );

        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let s = build(Section::Theme, &draft, &ctx(true, false));
        let mut answers = Answers::new();
        answers.insert(
            "theme.background".to_owned(),
            Answer::Pick("light".to_owned()),
        );
        let mut d = draft.clone();
        apply(&mut d, &s, &answers, &ctx(true, false));
        let cfg = Config::parse(&d.text, Path::new("x")).expect("loads");
        assert_eq!(cfg.theme.background, tde_core::BackgroundSetting::Light);
    }

    #[test]
    fn line_prompt_skips_the_colors_and_says_where_they_are() {
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let s = build(Section::Theme, &draft, &ctx(true, false));
        let asked: Vec<&str> = s
            .questions
            .iter()
            .filter(|q| !q.full_screen_only)
            .map(|q| q.id.as_str())
            .collect();
        assert_eq!(asked, ["icons"]);
        assert!(
            s.outro.iter().any(|o| o.contains("full screen")),
            "{:?}",
            s.outro
        );
        // icons, the 25 tokens and theme.background.
        assert_eq!(s.questions.len(), 27);
    }

    #[test]
    fn nav_start_is_asked_in_the_layout_section() {
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let s = build(Section::Layout, &draft, &ctx(true, false));
        assert_eq!(s.questions[0].id, "nav.start");
        assert_eq!(s.questions[0].default, Answer::Pick("full".to_owned()));
    }

    /// tmux's prefix table as `list-keys -T prefix` prints it, read through the
    /// adapter: the dotfiles' popups for tuicr and `gh dash`, and two others.
    fn tmux_binds() -> TmuxBinds {
        use tde_adapters::mux::Tmux;
        use tde_adapters::{CommandOutput, FixtureRunner};
        let key = |a: &[&str]| format!("tmux {}", a.join(" "));
        let prefix = concat!(
            "bind-key    -T prefix P       display-popup -E -h \"85%\" -w \"90%\" tuicr\n",
            "bind-key    -T prefix G       display-popup -E -d \"#{pane_current_path}\" -h \"85%\" -w \"90%\" \"gh dash\"\n",
            "bind-key    -T prefix c       new-window\n",
            "bind-key    -T prefix l       display-popup -E \"echo lazygit\"\n",
        );
        let runner = FixtureRunner::new()
            .with(
                &key(&["show-options", "-gv", "prefix"]),
                CommandOutput::ok("C-b\n"),
            )
            .with(&key(&["list-keys", "-T", "root"]), CommandOutput::ok(""))
            .with(
                &key(&["list-keys", "-T", "prefix"]),
                CommandOutput::ok(prefix),
            );
        let tmux = Tmux::new(
            runner,
            tde_core::HostId::new("my-host"),
            tde_core::Profile::Personal,
            tde_adapters::mux::Env::default(),
        );
        prefix_binds(&tmux)
    }

    /// A ctx with tuicr, lazygit and `gh dash` on the PATH, and the tmux binds above.
    fn actions_ctx(asked: bool) -> Ctx<'static> {
        Ctx {
            presets: presets::all()
                .iter()
                .filter(|p| matches!(p.name(), "tuicr" | "lazygit" | "gh-dash"))
                .collect(),
            binds: tmux_binds(),
            ..ctx(asked, false)
        }
    }

    /// The actions section over `text`, every question answered from `a` as the line
    /// prompt would, then applied: the draft and the notes.
    fn actions_on(text: &str, ctx: &Ctx<'_>, a: &str) -> (Draft, Vec<String>) {
        let mut draft =
            Draft::new(text.to_owned(), Path::new("/path/to/config.yaml")).expect("loads");
        let s = build(Section::Actions, &draft, ctx);
        let mut given = Answers::new();
        let mut ask = answers(a);
        for q in &s.questions {
            let got = match &q.kind {
                Kind::Checks { items } => {
                    let mut on = Vec::new();
                    for i in items {
                        if ask.yes_no(&i.value, false).expect("answer") {
                            on.push(i.value.clone());
                        }
                    }
                    Answer::Checks(on)
                }
                Kind::YesNo => Answer::Yes(ask.yes_no(&q.label, true).expect("answer")),
                other => panic!("{other:?}"),
            };
            given.insert(q.id.clone(), got);
        }
        let applied = apply(&mut draft, &s, &given, ctx);
        (draft, applied.notes.into_iter().map(|n| n.text).collect())
    }

    fn checks(s: &form::Section) -> Vec<(String, String)> {
        let Kind::Checks { items } = &s.questions[0].kind else {
            panic!("{:?}", s.questions);
        };
        items
            .iter()
            .map(|i| (i.value.clone(), i.note.clone()))
            .collect()
    }

    #[test]
    fn tmux_prefix_binds_are_read_with_the_key_after_the_prefix() {
        let TmuxBinds::Read(b) = tmux_binds() else {
            panic!("binds");
        };
        assert_eq!(b.len(), 4);
        assert_eq!(b[0].key, "P");
        assert!(b[1].command.contains("gh dash"), "{b:?}");
    }

    #[test]
    fn presets_on_the_path_are_offered_unless_actions_has_them() {
        let ctx = actions_ctx(true);
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let s = build(Section::Actions, &draft, &ctx);
        let names: Vec<String> = checks(&s).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["tuicr", "lazygit", "gh-dash"]);
        assert_eq!(checks(&s)[1].1, "lazygit -p {worktree}, prefix a x g");
        assert_eq!(s.questions[0].default, Answer::Checks(Vec::new()));
        // `echo lazygit` does not open lazygit.
        let intro = s.intro.join("\n");
        assert!(
            intro.contains("prefix P tuicr") && intro.contains("prefix G gh-dash"),
            "{intro}"
        );
        assert!(!intro.contains("prefix l"), "{intro}");
        // Already under `actions:`: by name (`_` for `-` too), or by an action that
        // runs the same tool under another name.
        let have = "actions:\n  - name: gh_dash\n    run: gh dash\n  - name: review\n    \
                    run: tuicr --theme dark\n  - name: prs\n    run: gh pr list\n";
        let draft = Draft::new(have.to_owned(), Path::new("x")).expect("loads");
        let s = build(Section::Actions, &draft, &ctx);
        assert_eq!(
            checks(&s),
            [(
                "lazygit".to_owned(),
                "lazygit -p {worktree}, prefix a x g".to_owned()
            )]
        );
        // No tmux bind for lazygit: no question about tmux's keys.
        assert_eq!(s.questions.len(), 1);
        // Nothing on the PATH: nothing to ask; outside tmux it says so.
        let s = build(Section::Actions, &draft, &super::tests::ctx(true, false));
        assert!(s.questions.is_empty());
        let intro = s.intro.join("\n");
        assert!(intro.contains("Nothing to add"), "{intro}");
        assert!(intro.contains("Not in tmux"), "{intro}");
    }

    #[test]
    fn the_keys_said_follow_the_configured_sub_prefix() {
        let text = Config::example().replace("nav_toggle: [\"a n\"]", "nav_toggle: [\"g n\"]");
        assert_ne!(text, Config::example(), "the example sets nav_toggle");
        let draft = Draft::new(text.clone(), Path::new("x")).expect("loads");
        let s = build(Section::Actions, &draft, &actions_ctx(true));
        assert_eq!(checks(&s)[1].1, "lazygit -p {worktree}, prefix g x g");
        let (_, notes) = actions_on(&text, &actions_ctx(true), "y\nn\nn\ny\n");
        assert_eq!(notes, ["actions: added tuicr (prefix g x P)"]);
    }

    #[test]
    fn the_keys_said_use_the_default_sub_prefix_without_a_nav_toggle() {
        let text = "actions:\n  - name: lazygit\n    run: lazygit\n    key: g\n";
        let draft = Draft::new(text.to_owned(), Path::new("x")).expect("loads");
        assert_eq!(chord(&draft, "g"), "prefix a x g");
        let mut bare = draft;
        bare.json["keys"]
            .as_object_mut()
            .expect("keys")
            .remove("nav_toggle");
        assert_eq!(chord(&bare, "g"), "prefix a x g");
        let one =
            Draft::new("keys:\n  nav_toggle: [\"N\"]\n".to_owned(), Path::new("x")).expect("loads");
        assert_eq!(
            chord(&one, "g"),
            "x g, not bound: keys.nav_toggle has no sub-prefix"
        );
    }

    #[test]
    fn plannotator_says_it_needs_a_plan() {
        let ctx = Ctx {
            presets: presets::all()
                .iter()
                .filter(|p| p.name() == "plannotator")
                .collect(),
            ..actions_ctx(true)
        };
        let draft = Draft::new(Config::example(), Path::new("x")).expect("loads");
        let note = &checks(&build(Section::Actions, &draft, &ctx))[0].1;
        assert!(note.contains("--set plan="), "{note}");
    }

    #[test]
    fn checked_presets_are_appended_with_tmux_keys_and_the_rest_of_the_file_stays() {
        let example = Config::example();
        // tuicr yes, lazygit no, gh-dash yes; tmux's keys yes.
        let (draft, notes) = actions_on(&example, &actions_ctx(true), "y\nn\ny\ny\n");
        assert_eq!(
            notes,
            [
                "actions: added tuicr (prefix a x P)",
                "actions: added gh-dash (prefix a x G)"
            ]
        );
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        let names: Vec<&str> = c.actions.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["tuicr", "gh-dash"]);
        let diff: Vec<String> = unified_diff(&example, &draft.text, "f")
            .lines()
            .filter(|l| l.starts_with(['+', '-']) && !l.starts_with("+++") && !l.starts_with("---"))
            .map(str::to_owned)
            .collect();
        // `open` is left out: popup is the default.
        assert_eq!(
            diff,
            [
                "-actions: []",
                "+actions:",
                "+  - name: \"tuicr\"",
                "+    run: \"tuicr\"",
                "+    when: {in: \"repo\"}",
                "+    key: \"P\"",
                "+  - name: \"gh-dash\"",
                "+    run: \"gh dash\"",
                "+    key: \"G\"",
            ]
        );
        // tmux's keys no: each keeps its own.
        let (draft, _) = actions_on(&example, &actions_ctx(true), "y\nn\nn\nn\n");
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.actions[0].key.as_ref().map(ActionKey::as_str), Some("t"));
    }

    #[test]
    fn a_key_another_action_holds_is_skipped_and_said() {
        // P is yours already; so is t, tuicr's own key.
        let text = "actions:\n  - name: mine\n    run: x\n    key: P\n  - name: other\n    run: y\n    key: t\n";
        let (draft, notes) = actions_on(text, &actions_ctx(true), "y\nn\nn\ny\n");
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.actions.len(), 3);
        assert_eq!(c.actions[2].name, "tuicr");
        assert_eq!(c.actions[2].key, None);
        assert!(!draft.text.contains("override"), "{}", draft.text);
        assert_eq!(notes[0], "actions: added tuicr");
        assert!(
            notes[1].starts_with("tuicr: tmux's prefix P not taken: ")
                && notes[1].contains("\"mine\""),
            "{notes:?}"
        );
        assert!(
            notes[2].starts_with("tuicr: prefix a x t not taken: ")
                && notes[2].ends_with("added with no key"),
            "{notes:?}"
        );
        // A key under keys.global counts too: G is gh-dash's in tmux.
        let text = "keys:\n  global: {G: mine}\nactions:\n  - name: mine\n    run: x\n";
        let (draft, notes) = actions_on(text, &actions_ctx(true), "n\nn\ny\ny\n");
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.actions[1].key.as_ref().map(ActionKey::as_str), Some("d"));
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("gh-dash: tmux's prefix G not taken")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_tmux_key_the_actions_menu_reads_is_not_imported() {
        // `prefix e` opens tuicr, but `e` is the menu's $EDITOR.
        let ctx = Ctx {
            binds: TmuxBinds::Read(vec![PrefixBind {
                key: "e".to_owned(),
                command: "display-popup -E tuicr".to_owned(),
            }]),
            ..actions_ctx(true)
        };
        let (draft, notes) = actions_on(&Config::example(), &ctx, "y\nn\nn\ny\n");
        let c = Config::parse(&draft.text, Path::new("x")).expect("loads");
        assert_eq!(c.actions[0].key.as_ref().map(ActionKey::as_str), Some("t"));
        assert_eq!(
            notes,
            [
                "actions: added tuicr (prefix a x t)",
                "tuicr: tmux's prefix e not taken: e is a letter the portal's actions menu \
                 reads itself"
            ]
        );
    }

    #[test]
    fn the_line_prompt_asks_about_tmux_keys_only_with_a_preset_checked() {
        let ctx = actions_ctx(true);
        let example = Config::example();
        let mut draft = Draft::new(example.clone(), Path::new("x")).expect("loads");
        let s = build(Section::Actions, &draft, &ctx);
        assert_eq!(s.questions.len(), 2);
        // Three noes and the input ends: a fourth question would quit.
        let mut ask = answers("n\nn\nn\n");
        assert_eq!(
            plain_section(&mut ask, &mut draft, &s, &ctx),
            Ok(Vec::new())
        );
        assert_eq!(draft.text, example);
        let mut ask = answers("y\nn\nn\n");
        assert_eq!(
            plain_section(&mut ask, &mut draft, &s, &ctx),
            Err(Stop::Quit)
        );
    }

    #[test]
    fn with_no_terminal_no_preset_is_added() {
        let example = Config::example();
        let ctx = actions_ctx(false);
        let mut draft = Draft::new(example.clone(), Path::new("x")).expect("loads");
        let s = build(Section::Actions, &draft, &ctx);
        let mut ask = Ask { input: None };
        plain_section(&mut ask, &mut draft, &s, &ctx).expect("no quit");
        assert_eq!(draft.text, example);
        let mut answers = Answers::new();
        answers.insert(Q::Actions.id(), Answer::Checks(vec!["tuicr".to_owned()]));
        apply(&mut draft, &s, &answers, &ctx);
        assert_eq!(draft.text, example);
    }
}
