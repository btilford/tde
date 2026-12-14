//! `tde new`: start a session (decision 49), like `rex new`.
//!
//! `tde new --story <slug>` first makes the story's worktrees (`tde worktree new
//! <slug>`), then starts the session in them. The multiplexer is the one tde runs
//! in, else `default_mux`; the session's command is passed as argv, never through a
//! shell.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::Args;
use tde_adapters::mux::{self, Env, NewSession};
use tde_adapters::{LocalHost, SystemRunner};
use tde_core::worktree::path_component;
use tde_core::{Config, Profile};

use crate::emit;
use crate::worktree_new::{self, NewOpts};

#[derive(Debug, Args)]
pub struct NewArgs {
    /// The session name. Defaults to the story, else the directory's name.
    #[arg(value_name = "LABEL")]
    label: Option<String>,
    /// Make the story's worktrees first (`tde worktree new <slug>`) and start the
    /// session in them.
    #[arg(long, value_name = "SLUG")]
    story: Option<String>,
    /// With --story: a checkout of each repo to make a worktree of. Defaults to -c,
    /// else the current directory.
    #[arg(long = "repo", value_name = "PATH", requires = "story")]
    repos: Vec<PathBuf>,
    /// The session's directory, without --story. Defaults to the current directory.
    #[arg(short = 'c', value_name = "DIR")]
    dir: Option<PathBuf>,
    #[command(flatten)]
    opts: NewOpts,
    /// The program to run in the session instead of a shell.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

pub fn run(args: &NewArgs, config_path: &Path) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    if args.opts.branch.is_some() || args.opts.base.is_some() || args.opts.ticket.is_some() {
        anyhow::ensure!(
            args.story.is_some(),
            "--branch, --base and --ticket need --story"
        );
    }
    // Fail before making any worktree when there is nowhere to start the session.
    let env = Env::from_process();
    let inside = mux::detect(&env, None, &SystemRunner);
    let Some(kind) = inside.or_else(|| config.default_mux.kind()) else {
        bail!(
            "not inside tmux, Rex or zellij (none of $TMUX, $REX_SESSION, $ZELLIJ is set) \
             and no default_mux in the config"
        );
    };
    let here = match &args.dir {
        Some(d) => d.clone(),
        None => std::env::current_dir().context("current directory")?,
    };
    let mut out = String::new();
    let cwd = match &args.story {
        Some(slug) => {
            let repos = if args.repos.is_empty() {
                vec![here.clone()]
            } else {
                args.repos.clone()
            };
            let made =
                worktree_new::create(&config, &SystemRunner, slug, &repos, &args.opts, &mut out);
            emit(&out)?;
            out.clear();
            let made = made?;
            match made.as_slice() {
                [one] => one.path.clone(),
                _ => {
                    let paths: Vec<&Path> = made.iter().map(|m| m.path.as_path()).collect();
                    worktree_new::common_dir(&paths)
                        .context("the story's worktrees share no directory")?
                }
            }
        }
        None => here.clone(),
    };
    let raw = args
        .label
        .clone()
        .or_else(|| args.story.clone())
        .or_else(|| cwd.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let name = path_component(&raw)
        .with_context(|| format!("`{raw}` has nothing usable as a session name"))?;
    let shown_cmd = if args.command.is_empty() {
        String::new()
    } else {
        format!(": {}", args.command.join(" "))
    };
    if args.opts.dry_run {
        let _ = writeln!(
            out,
            "would start session {name} in {} on {kind}{shown_cmd}",
            cwd.display()
        );
        emit(&out)?;
        return Ok(ExitCode::SUCCESS);
    }
    let host = LocalHost::new(SystemRunner, Profile::Personal).host_id()?;
    let m = mux::local(kind, SystemRunner, host, Profile::Personal, env);
    let cwd_str = cwd
        .to_str()
        .with_context(|| format!("{}: not a UTF-8 path", cwd.display()))?
        .to_owned();
    let id = m.create(&NewSession {
        name: name.clone(),
        cwd: cwd_str,
        command: (!args.command.is_empty()).then(|| args.command.clone()),
    })?;
    if let Some(row) = tde_adapters::mux::spawn_record(m.as_ref(), &id, crate::unix_now()) {
        crate::lineage::record(&row);
    }
    let _ = writeln!(
        out,
        "started session {name} in {} on {kind}{shown_cmd}",
        cwd.display()
    );
    emit(&out)?;
    // Inside a multiplexer, go to it; from a terminal outside one, attach to it. A
    // script outside one gets the session started and nothing more, as it did
    // before, so `tde new` stays usable to start a detached session. A client that
    // cannot be switched leaves the session running: say so, it is not a failure.
    if inside.is_some() || tde_tui::attach::has_terminal() {
        match m.switch(&id) {
            Ok(switched) => return crate::attach::finish(switched),
            Err(e) => {
                eprintln!("tde new: session {name} started, but switching to it failed: {e}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
