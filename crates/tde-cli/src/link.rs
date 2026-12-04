//! `tde link` and `tde unlink` (story tde-context-command-line): tie a checkout to a
//! work item by hand, when its branch name does not say which.
//!
//! A link is tde's own state, in the `links` table of `tde.db`, keyed by this host and
//! the checkout's top directory (`git rev-parse --show-toplevel`), so every pane in it
//! shares it, a repo's main checkout as much as a worktree. The ticket source is never
//! written. When the context sidebar looks for a pane's work item, a link wins over
//! the worktree record's work item, and both over the branch name.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::Args;
use tde_adapters::SystemRunner;
use tde_adapters::host::LocalHost;
use tde_core::{HostId, Profile, TicketId};
use tde_store::WorktreeStore;

#[derive(Debug, Args)]
pub struct LinkArgs {
    /// The work item: a ticket id (`API-142`) or whatever id your ticket source
    /// takes. Without one, print the checkout's link.
    pub ticket: Option<String>,
    /// A directory in the checkout to link. Default: the current directory.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct UnlinkArgs {
    /// A directory in the checkout to unlink. Default: the current directory.
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
}

/// This machine's host id, as items name it.
pub fn local_host() -> Result<HostId> {
    Ok(LocalHost::new(SystemRunner, Profile::Personal).host_id()?)
}

/// The checkout `dir` is in: its top directory, links all panes in it share.
fn checkout(dir: &Path) -> Result<PathBuf> {
    let top = tde_adapters::git::toplevel(&SystemRunner, dir).with_context(|| {
        format!(
            "{}: not in a git checkout; a link ties a checkout to a work item",
            dir.display()
        )
    })?;
    Ok(top)
}

/// `tde link [<ticket>] [--dir DIR]`.
pub fn link(args: &LinkArgs) -> Result<ExitCode> {
    let dir = here(args.dir.as_deref())?;
    let said = match &args.ticket {
        Some(raw) => set(&dir, raw)?,
        None => show(&dir)?,
    };
    crate::emit(&format!("{said}\n"))?;
    Ok(ExitCode::SUCCESS)
}

/// `tde unlink [--dir DIR]`.
pub fn unlink(args: &UnlinkArgs) -> Result<ExitCode> {
    let said = remove(&here(args.dir.as_deref())?)?;
    crate::emit(&format!("{said}\n"))?;
    Ok(ExitCode::SUCCESS)
}

fn here(dir: Option<&Path>) -> Result<PathBuf> {
    match dir {
        Some(d) => Ok(d.to_owned()),
        None => std::env::current_dir().context("the current directory"),
    }
}

/// Link the checkout `dir` is in to `raw`. What to tell the user.
pub fn set(dir: &Path, raw: &str) -> Result<String> {
    let id = TicketId::new(raw.trim()).map_err(|e| anyhow::anyhow!("{raw}: {e}"))?;
    let path = checkout(dir)?;
    WorktreeStore::open_default()?.set_link(
        local_host()?.as_str(),
        &path,
        id.as_str(),
        unix_now(),
    )?;
    Ok(format!("{}: linked to {id}", crate::setup::shown(&path)))
}

/// The link of the checkout `dir` is in, as a line for the user.
pub fn show(dir: &Path) -> Result<String> {
    let path = checkout(dir)?;
    let item = WorktreeStore::open_default()?
        .links(local_host()?.as_str())?
        .into_iter()
        .find_map(|(p, item)| (p == path).then_some(item));
    let shown = crate::setup::shown(&path);
    Ok(item.map_or_else(
        || format!("{shown}: no link"),
        |i| format!("{shown}: linked to {i}"),
    ))
}

/// Drop the link of the checkout `dir` is in. What to tell the user.
pub fn remove(dir: &Path) -> Result<String> {
    let path = checkout(dir)?;
    let shown = crate::setup::shown(&path);
    Ok(
        if WorktreeStore::open_default()?.remove_link(local_host()?.as_str(), &path)? {
            format!("{shown}: unlinked")
        } else {
            format!("{shown}: no link to remove")
        },
    )
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
