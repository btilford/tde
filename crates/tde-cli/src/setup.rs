//! `tde setup <agent>`: install, check or remove tde's status hooks.
//!
//! The merges are pure ([`tde_adapters::setup`]); this module only reads and writes.
//! Every write goes through a temp file and a rename, after copying the old file to
//! `<name>.tde-backup`, so an interrupted setup never leaves half a config behind.
//! `--home` points everything at a scratch home directory, which is how the tests
//! (and anyone trying it out) run it without touching the real configs.

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use tde_adapters::setup::plugin::{self, Found, Plugin};
use tde_adapters::setup::{Report, claude, hermes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Agent {
    /// Claude Code: hooks in ~/.claude/settings.json.
    Claude,
    /// Hermes: shell hooks in ~/.hermes/config.yaml, plus the consent allowlist.
    Hermes,
    /// opencode: a plugin in ~/.config/opencode/plugins/.
    Opencode,
    /// pi: an extension in ~/.pi/agent/extensions/.
    Pi,
}

impl Agent {
    /// Every agent, in the order `tde configure` asks about them.
    pub(crate) const ALL: [Self; 4] = [Self::Claude, Self::Opencode, Self::Pi, Self::Hermes];

    /// Its name on the command line, which is also its program's name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Hermes => "hermes",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
        }
    }

    /// The file `tde setup <agent>` writes its hooks into, under `home` (`explicit`:
    /// given with `--home`, which wins over `$CLAUDE_CONFIG_DIR`). Hermes also writes
    /// its allowlist beside it.
    pub(crate) fn target(self, home: &Path, explicit: bool) -> PathBuf {
        match self {
            Self::Claude => claude_settings(home, explicit),
            Self::Hermes => hermes_dir(home).join("config.yaml"),
            Self::Opencode => home.join(plugin::OPENCODE.path),
            Self::Pi => home.join(plugin::PI.path),
        }
    }
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    /// The agent to set up. Without one, this is the first-install step: it writes the
    /// documented default config when there is none (`tde config init`) and leaves an
    /// existing one alone.
    #[arg(value_enum)]
    agent: Option<Agent>,
    /// Report what is installed; change nothing.
    #[arg(long, conflicts_with = "uninstall", requires = "agent")]
    status: bool,
    /// Remove tde's hooks, and only tde's.
    #[arg(long, requires = "agent")]
    uninstall: bool,
    /// The home directory whose configs to edit, instead of yours. With no agent it
    /// also places the config at `<DIR>/.config/tde/config.yaml`, ignoring `--config`.
    #[arg(long, value_name = "DIR")]
    home: Option<PathBuf>,
    /// The tde command the hooks run. Default: this tde's full path, for every agent:
    /// an agent runs its hooks with the PATH it was started with, which may not have
    /// tde on it (a login shell, an app, a service). Re-run setup after moving tde;
    /// `--status` says when the tde a hook runs is gone.
    #[arg(long, value_name = "CMD", requires = "agent")]
    bin: Option<String>,
}

impl SetupArgs {
    /// `tde setup <agent> [--home DIR]`: install its hooks, for `tde configure`.
    pub(crate) const fn install(agent: Agent, home: Option<PathBuf>) -> Self {
        Self {
            agent: Some(agent),
            status: false,
            uninstall: false,
            home,
            bin: None,
        }
    }
}

/// `config` is the global `--config` / `TDE_CONFIG`, used only by the no-agent form.
pub fn run(args: &SetupArgs, config: Option<&Path>) -> Result<ExitCode> {
    let home = match &args.home {
        Some(h) => h.clone(),
        None => dirs::home_dir().context("cannot determine the home directory")?,
    };
    match args.agent {
        None => {
            // `--home` names a scratch home and wins over `--config` and `TDE_CONFIG`:
            // its config lives under it, so nothing outside it is touched.
            let path = match (&args.home, config) {
                (Some(h), _) => h.join(".config").join("tde").join("config.yaml"),
                (None, Some(p)) => p.to_owned(),
                (None, None) => tde_core::Config::default_path()?,
            };
            first_install(&path, args.home.as_deref())
        }
        Some(Agent::Claude) => run_claude(args, &home),
        Some(Agent::Hermes) => run_hermes(args, &home),
        Some(a @ Agent::Opencode) => run_plugin(args, &a.target(&home, true), plugin::OPENCODE),
        Some(a @ Agent::Pi) => run_plugin(args, &a.target(&home, true), plugin::PI),
    }
}

/// Write the default config when there is none; on a first install (the file is new)
/// with a terminal, go on to `tde configure`. An update finds the file and asks nothing.
fn first_install(path: &Path, home: Option<&Path>) -> Result<ExitCode> {
    let existed = fs::symlink_metadata(path).is_ok();
    let code = crate::config_init::first_install(path)?;
    if existed || !path.exists() || code != ExitCode::SUCCESS {
        return Ok(code);
    }
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        println!("\nFirst install: a few questions to fill in the config.");
        return crate::configure::first_install(path, home);
    }
    println!(
        "Run `tde configure` in a terminal to answer a few questions and fill it in \
         (`tde configure <section>` asks about one)."
    );
    Ok(code)
}

fn read_opt(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", shown(path))),
    }
}

/// Write `text` to `path` if it changed.
///
/// - A symlinked config (a stow package) is written through: tde writes the file the
///   link points at, so the link survives, and says so.
/// - The old content is first saved next to `path` as `<name>.tde-backup-<time>`,
///   never overwriting an earlier backup, so the first one always holds the file as
///   it was before tde ever touched it.
/// - The new content goes to a temp file created with the original file's mode (no
///   window where it is more readable than the original), then renamed over the
///   target, so an interrupted write never leaves half a config behind.
fn write_if_changed(path: &Path, old: Option<&str>, text: &str) -> Result<bool> {
    if old == Some(text) {
        return Ok(false);
    }
    let ctx = || format!("writing {}", shown(path));
    let target = if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        let t = link_target(path).with_context(ctx)?;
        if !t.exists() {
            bail!(
                "{} is a symlink to {}, which does not exist (a stow package not \
                 installed?); fix or remove the link, then run tde setup again",
                shown(path),
                shown(&t)
            );
        }
        println!("{} is a symlink: writing {}", shown(path), shown(&t));
        t
    } else {
        path.to_owned()
    };
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).with_context(ctx)?;
    }
    let perms = fs::metadata(&target).ok().map(|m| m.permissions());
    if let Some(old) = old {
        let backup = backup_path(path);
        write_new(&backup, old, perms.as_ref()).with_context(ctx)?;
        println!("saved the previous file as {}", shown(&backup));
    }
    let tmp = with_suffix(&target, ".tde-tmp");
    let _ = fs::remove_file(&tmp);
    write_new(&tmp, text, perms.as_ref()).with_context(ctx)?;
    fs::rename(&tmp, &target).with_context(ctx)?;
    Ok(true)
}

/// Where a symlink chain ends, followed with `read_link` (a relative target is
/// relative to its link's directory), so a dangling link still names its target.
pub(crate) fn link_target(path: &Path) -> io::Result<PathBuf> {
    let mut p = path.to_owned();
    // The same bound as the kernel's ELOOP.
    for _ in 0..40 {
        if !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            return Ok(p);
        }
        let t = fs::read_link(&p)?;
        p = match p.parent() {
            Some(dir) if t.is_relative() => dir.join(t),
            _ => t,
        };
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// `<path>.tde-backup-<unix time>`, with `-<n>` added when that name is taken.
fn backup_path(path: &Path) -> PathBuf {
    let base = with_suffix(path, &format!(".tde-backup-{}", crate::unix_now()));
    if !base.exists() {
        return base;
    }
    (1..)
        .map(|n| with_suffix(&base, &format!("-{n}")))
        .find(|p| !p.exists())
        .unwrap_or(base)
}

/// Create `path` (it must not exist) holding `text`, with `perms` (else owner-only)
/// from the moment it exists.
pub(crate) fn write_new(
    path: &Path,
    text: &str,
    perms: Option<&fs::Permissions>,
) -> io::Result<()> {
    use std::io::Write as _;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        opts.mode(perms.map_or(0o600, |p| p.mode() & 0o777));
    }
    let mut f = opts.open(path)?;
    f.write_all(text.as_bytes())?;
    // The umask may have narrowed the mode; restore the original exactly. This never
    // widens past the original file's own permissions.
    if let Some(p) = perms {
        f.set_permissions(p.clone())?;
    }
    f.sync_all()
}

fn print_report(what: &str, r: &Report) {
    let state = if r.complete() {
        "installed"
    } else if r.installed.is_empty() {
        "not installed"
    } else {
        "partly installed"
    };
    println!("{what}: {state}");
    if !r.installed.is_empty() {
        println!("  hooked:  {}", r.installed.join(", "));
    }
    if !r.missing.is_empty() && !r.installed.is_empty() {
        println!("  missing: {}", r.missing.join(", "));
    }
    println!("  other tools' hooks left alone: {}", r.others);
}

/// `--status`'s line for the tde a hook runs; whether every one of them is there.
/// A bare `tde` is looked up on the agent's PATH, which this cannot see.
fn print_programs(programs: &[String]) -> bool {
    let mut all = true;
    for p in programs {
        let path = Path::new(p);
        if path.components().count() > 1 && !path.is_file() {
            println!("  runs:    {p}: gone (run tde setup again)");
            all = false;
        } else if path.components().count() > 1 {
            println!("  runs:    {}", shown(path));
        } else {
            println!("  runs:    {p} from the agent's PATH (tde setup again pins this tde's path)");
        }
    }
    all
}

fn done(path: &Path, changed: bool, verb: &str) {
    if changed {
        println!("{verb} {}", shown(path));
    } else {
        println!("{}: already up to date", shown(path));
    }
}

fn claude_settings(home: &Path, explicit_home: bool) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !explicit_home && !d.is_empty()) {
        Some(d) => PathBuf::from(d).join("settings.json"),
        None => home.join(".claude").join("settings.json"),
    }
}

fn run_claude(args: &SetupArgs, home: &Path) -> Result<ExitCode> {
    let path = Agent::Claude.target(home, args.home.is_some());
    let old = read_opt(&path)?;
    let at = || shown(&path);
    if args.status {
        let r = claude::status(old.as_deref()).with_context(at)?;
        print_report(&at(), &r);
        let found = print_programs(&r.programs);
        return Ok(exit(r.complete() && found));
    }
    let new = if args.uninstall {
        match &old {
            Some(t) => claude::uninstall(t).with_context(at)?,
            None => {
                println!("{}: no file, nothing to remove", at());
                return Ok(ExitCode::SUCCESS);
            }
        }
    } else {
        let bin = match &args.bin {
            Some(b) => b.clone(),
            None => this_binary()?,
        };
        claude::install(old.as_deref(), &bin).with_context(at)?
    };
    let changed = write_if_changed(&path, old.as_deref(), &new)?;
    done(
        &path,
        changed,
        if args.uninstall {
            "removed tde hooks from"
        } else {
            "added tde hooks to"
        },
    );
    Ok(ExitCode::SUCCESS)
}

fn this_binary() -> Result<String> {
    let exe = std::env::current_exe().context("finding this tde binary")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    exe.to_str()
        .map(str::to_owned)
        .context("this tde binary's path is not UTF-8; pass --bin")
}

/// `hermes` (or `$TDE_HERMES_BIN`) with `HERMES_HOME` pointing at `hermes_home`.
fn hermes_cli(hermes_home: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    let bin = std::env::var_os("TDE_HERMES_BIN").unwrap_or_else(|| "hermes".into());
    Command::new(bin)
        .args(args)
        .env("HERMES_HOME", hermes_home)
        .output()
}

fn hermes_dir(home: &Path) -> PathBuf {
    home.join(".hermes")
}

fn run_hermes(args: &SetupArgs, home: &Path) -> Result<ExitCode> {
    let dir = hermes_dir(home);
    let config = Agent::Hermes.target(home, true);
    let allow = dir.join("shell-hooks-allowlist.json");
    let at = |p: &Path| shown(p);
    let Some(old) = read_opt(&config)? else {
        bail!(
            "{}: not found; is Hermes installed for this home?",
            shown(&config)
        );
    };
    let old_allow = read_opt(&allow)?;

    if args.status {
        let r = hermes::status_config(&old).with_context(|| at(&config))?;
        print_report(&at(&config), &r);
        let approved = hermes::approved(old_allow.as_deref()).with_context(|| at(&allow))?;
        let wanted = hermes::installed(&old).with_context(|| at(&config))?;
        let unapproved = wanted.iter().filter(|w| !approved.contains(w)).count();
        println!(
            "{}: {} of {} tde hooks approved",
            at(&allow),
            wanted.len() - unapproved,
            wanted.len()
        );
        // The fallback without hooks: gateway activity from the WAL's mtime. It can
        // tell working from idle, never blocked.
        let activity = tde_store::hermes::wal_state_in(&dir, crate::unix_now(), 10)
            .map_or("unknown (no state.db-wal)", tde_core::State::name);
        println!("gateway activity (state.db-wal fallback): {activity}");
        match hermes_cli(&dir, &["hooks", "list"]) {
            Ok(out) => {
                println!("hermes hooks list:");
                print!("{}", String::from_utf8_lossy(&out.stdout));
            }
            Err(e) => println!("hermes hooks list: not run ({e})"),
        }
        return Ok(exit(r.complete() && unapproved == 0));
    }

    if args.uninstall {
        let ours = hermes::installed(&old).with_context(|| at(&config))?;
        let new = hermes::uninstall_config(&old).with_context(|| at(&config))?;
        let changed = write_if_changed(&config, Some(&old), &new)?;
        done(&config, changed, "removed tde hooks from");
        if let Some(t) = &old_allow {
            let new = hermes::uninstall_allowlist(t).with_context(|| at(&allow))?;
            let changed = write_if_changed(&allow, Some(t), &new)?;
            done(&allow, changed, "removed tde approvals from");
        }
        let mut commands: Vec<&str> = ours.iter().map(|(_, c)| c.as_str()).collect();
        commands.dedup();
        for c in commands {
            // The allowlist is already clean; revoke tells a running gateway now.
            if let Err(e) = hermes_cli(&dir, &["hooks", "revoke", c]) {
                println!("hermes hooks revoke: not run ({e})");
                break;
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let bin = match &args.bin {
        Some(b) => b.clone(),
        None => this_binary()?,
    };
    let new = hermes::install_config(&old, &bin).with_context(|| at(&config))?;
    let new_allow = hermes::install_allowlist(old_allow.as_deref(), &hermes::commands(&bin))
        .with_context(|| at(&allow))?;
    // Both merges succeeded before either file is written.
    let changed = write_if_changed(&config, Some(&old), &new)?;
    done(&config, changed, "added tde hooks to");
    let changed = write_if_changed(&allow, old_allow.as_deref(), &new_allow)?;
    done(&allow, changed, "approved tde hooks in");
    println!("the Hermes gateway picks them up within about 30 s, no restart needed");
    Ok(ExitCode::SUCCESS)
}

fn run_plugin(args: &SetupArgs, path: &Path, p: Plugin) -> Result<ExitCode> {
    let old = read_opt(path)?;
    let bin = match &args.bin {
        Some(b) => b.clone(),
        None => this_binary()?,
    };
    let found = p.found(old.as_deref(), &bin);
    let at = shown(path);
    if args.status {
        let word = match found {
            Found::Missing => "not installed",
            Found::Current => "installed",
            Found::Stale => "installed, for another tde or version (run tde setup again)",
            Found::Foreign => "a file tde did not write is in the way",
        };
        println!("{at}: {word}");
        let programs: Vec<String> = old
            .as_deref()
            .and_then(Plugin::program)
            .into_iter()
            .collect();
        let there = found == Found::Foreign || print_programs(&programs);
        return Ok(exit(found == Found::Current && there));
    }
    match (found, args.uninstall) {
        (Found::Foreign, _) => {
            bail!(
                "{at}: not written by tde (no `{}` marker); leaving it alone",
                plugin::MARKER
            )
        }
        (Found::Missing, true) => println!("{at}: not installed, nothing to remove"),
        (_, true) => {
            fs::remove_file(path).with_context(|| format!("removing {at}"))?;
            println!("removed {at}");
        }
        (_, false) => {
            let changed = write_if_changed(path, old.as_deref(), &p.render(&bin))?;
            done(path, changed, "installed");
        }
    }
    Ok(ExitCode::SUCCESS)
}

const fn exit(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `path` for messages, with the home directory shown as `~`.
pub(crate) fn shown(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_owned)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
