//! `tde bookmark` and `tde jump`: bookmarks as vim marks (decision 33).
//!
//! The marks of this machine are the config's `bookmarks:` (read-only) plus the state
//! file `bookmarks.yaml` under the XDG state directory, which only the portal writes.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use tde_core::{Config, Graph, HostId, Item, Marks, MuxActions, Target, bookmarks::is_mark};
use tde_tui::{Entries, NoMux, RecordingMux};

/// The state file: `bookmarks.yaml` in tde's state directory, one per machine.
pub fn state_path() -> Result<PathBuf> {
    Ok(tde_store::state_dir()?.join("bookmarks.yaml"))
}

/// The bookmarks of this machine and the notices loading produced (a mark that
/// moved because config took its letter). Not read-only: when a mark moved, the
/// state file is written back so the letter stays put and the notice shows once.
pub fn load(config: &Config) -> Result<(Marks, Vec<String>)> {
    let path = state_path()?;
    let (mut marks, notices) = Marks::load(&config.bookmarks, &path)?;
    if !notices.is_empty() {
        marks.settle(&path)?;
    }
    Ok((marks, notices))
}

#[derive(Debug, Subcommand)]
pub enum BookmarkCommand {
    /// Print YAML that promotes the bookmarks made in the portal into the config's
    /// `bookmarks:` list. tde never writes the config.
    Export,
}

#[derive(Debug, Args)]
pub struct JumpArgs {
    /// The mark letter, `a`-`z` or `A`-`Z`.
    letter: char,
    /// The tmux client that pressed the key (`#{client_name}`), so the switch goes
    /// to it and not to whichever client tmux picks when several are attached.
    #[arg(long, value_name = "NAME")]
    client: Option<String>,
    /// Use the built-in sample data and a recording multiplexer, and print what
    /// would have been switched to.
    #[arg(long)]
    fake: bool,
}

pub fn run(cmd: &BookmarkCommand, config: &Config) -> Result<ExitCode> {
    match cmd {
        BookmarkCommand::Export => {
            let (marks, _) = load(config)?;
            let yaml = marks.export()?;
            if yaml.is_empty() {
                eprintln!("tde bookmark export: no bookmarks made in the portal yet");
                return Ok(ExitCode::SUCCESS);
            }
            crate::emit(&yaml)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `tde jump <letter>`: switch to the bookmark on `letter` without opening the portal,
/// for `prefix '`.
pub fn jump(config: &Config, config_path: &std::path::Path, args: &JumpArgs) -> Result<ExitCode> {
    let c = args.letter;
    if !is_mark(c) {
        anyhow::bail!("'{c} is not a letter: marks are a-z and A-Z");
    }
    if args.fake {
        let items = tde_adapters::Adapter::snapshot(&tde_adapters::Fake::sample())?;
        let marks = Marks::from_items(&items);
        let mut mux = RecordingMux::sample();
        let code = switch(&marks, &items, c, &mut mux)?;
        for call in &mux.calls {
            crate::emit(&format!("{call}\n"))?;
        }
        return Ok(code);
    }
    let (mut marks, notices) = load(config)?;
    for n in notices {
        eprintln!("tde: {n}");
    }
    let mut env = tde_adapters::mux::Env::from_process();
    env.tmux_client.clone_from(&args.client);
    let crate::Local { mut items, mux, .. } =
        crate::local_in(config, env, false, &mut |w| eprintln!("tde: {w}"))?;
    // Projects are scanned only when a bookmark points at one: a jump should not
    // walk the roots for a bookmark on a session.
    let startups = if marks.all().iter().any(|m| m.target.starts_with("project:")) {
        crate::project::add(config, config_path, &mut items, &mut |w| {
            eprintln!("tde: {w}");
        })?
        .startups
    } else {
        tde_adapters::mux::Startups::new()
    };
    let mut bridge = mux.map(|m| {
        let cwd =
            std::env::current_dir().map_or_else(|_| String::from("."), |d| d.display().to_string());
        tde_adapters::mux::MuxBridge::new(m, &items, cwd)
            .with_startups(startups)
            .on_spawn(crate::lineage::record)
    });
    let mut none = NoMux;
    let mux: &mut dyn MuxActions = match bridge.as_mut() {
        Some(b) => b,
        None => &mut none,
    };
    marks.resolve(&items);
    switch(&marks, &items, c, mux)
}

/// Switch to the row the bookmark on `c` marks.
fn switch(marks: &Marks, items: &[Item], c: char, mux: &mut dyn MuxActions) -> Result<ExitCode> {
    let Some(mark) = marks.holder(c) else {
        eprintln!("tde jump: no bookmark on '{c}");
        return Ok(ExitCode::FAILURE);
    };
    let host = items
        .iter()
        .find(|i| i.kind() == tde_core::EntityKind::Host)
        .map_or_else(|| HostId::new("local"), |h| h.host.clone());
    let mut all: Vec<Item> = items.to_vec();
    all.extend(marks.items(items, &host).into_iter().filter(|b| {
        // The sample data already carries its own bookmark items.
        !items.iter().any(|i| i.id == b.id)
    }));
    let graph = Graph::build(all)?;
    let entries = Entries::build(&graph);
    let Some(row) = entries.rows.iter().find(|e| e.mark == Some(c)) else {
        eprintln!("tde jump: '{c} is {}, which is not here now", mark.name);
        return Ok(ExitCode::FAILURE);
    };
    let target = Target {
        id: row.id.clone(),
        name: row.name.clone(),
        path: row.path.clone(),
    };
    let switched = mux
        .switch(&target)
        .with_context(|| format!("switch to {}", target.name))?;
    crate::attach::finish(switched)
}
