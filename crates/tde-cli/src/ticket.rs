//! `tde ticket`: the ticket format's schema, and one ticket printed for scripts.
//!
//! `show` resolves the id as the sidebar does: an explicit id, the stored link of the
//! worktree, its branch, then its directory (story tde-ticket-sources). An id given
//! here is used as is and never stored as a link.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use tde_adapters::tickets::{TicketSetup, TicketWork};
use tde_adapters::{SystemRunner, git};
use tde_core::ticket::{Clues, FieldType, Ticket, WriteRequest};
use tde_core::{Config, Locus, TicketId, branch_name};

use crate::emit;

#[derive(Debug, Subcommand)]
pub enum TicketCommand {
    /// Print the JSON Schema of the ticket format a source command prints.
    Schema,
    /// Print the ticket of an id, a branch or a worktree (default: this directory).
    Show(ShowArgs),
    /// Move a ticket to a state, through its source's `write` command.
    State(StateArgs),
    /// Add a comment to a ticket, through its source's `write` command.
    Comment(CommentArgs),
}

#[derive(Debug, Args)]
pub struct StateArgs {
    /// The ticket id.
    id: String,
    /// The new state, named as the tracker names it.
    state: String,
    #[command(flatten)]
    to: WriteTarget,
}

#[derive(Debug, Args)]
pub struct CommentArgs {
    /// The ticket id.
    id: String,
    /// The comment's text.
    body: String,
    #[command(flatten)]
    to: WriteTarget,
}

/// Which source a write goes to, and how its result is printed.
#[derive(Debug, Args)]
pub struct WriteTarget {
    /// The source to write through (a `tickets.sources[].name`). Without it, the one
    /// source that has a `write` command.
    #[arg(long, value_name = "NAME")]
    source: Option<String>,
    /// Print the updated ticket as normalized JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    /// The ticket id. Without it, the id is inferred from the worktree's stored
    /// link, its branch, then its path.
    #[arg(conflicts_with_all = ["branch", "worktree"])]
    id: Option<String>,
    /// Infer the id from this branch name instead of the worktree's.
    #[arg(long, value_name = "NAME")]
    branch: Option<String>,
    /// Infer the id from this worktree instead of the current directory's.
    #[arg(long, value_name = "PATH")]
    worktree: Option<PathBuf>,
    /// Ask only this source (a `tickets.sources[].name`).
    #[arg(long, value_name = "NAME")]
    source: Option<String>,
    /// Print the ticket as normalized JSON (the format of `tde ticket schema`).
    #[arg(long)]
    json: bool,
}

pub fn run(cmd: &TicketCommand, config_path: &Path) -> Result<ExitCode> {
    match cmd {
        TicketCommand::Schema => {
            emit(&format!(
                "{}\n",
                serde_json::to_string_pretty(&Ticket::schema())?
            ))?;
            Ok(ExitCode::SUCCESS)
        }
        TicketCommand::Show(args) => show(config_path, args),
        TicketCommand::State(a) => write(
            config_path,
            "state",
            &a.to,
            WriteRequest::State {
                id: a.id.clone(),
                state: a.state.clone(),
            },
        ),
        TicketCommand::Comment(a) => write(
            config_path,
            "comment",
            &a.to,
            WriteRequest::Comment {
                id: a.id.clone(),
                body: a.body.clone(),
            },
        ),
    }
}

/// The [`TicketSetup`] of `config`, with the stored links: the worktree records'
/// work items, then this host's `tde link`s over them (an explicit link wins). A
/// worktree database that cannot be opened means no links, not an error.
pub fn setup(config: &Config, config_path: &Path, only: Option<String>) -> TicketSetup {
    let mut links: std::collections::HashMap<std::path::PathBuf, String> = Default::default();
    if let Ok(store) = tde_store::WorktreeStore::open_default() {
        if let Ok(records) = store.list(None) {
            links.extend(
                records
                    .into_iter()
                    .filter_map(|w| w.work_item.map(|l| (w.path, l))),
            );
        }
        if let Some(linked) = crate::link::local_host()
            .ok()
            .and_then(|h| store.links(h.as_str()).ok())
        {
            links.extend(linked);
        }
    }
    TicketSetup {
        tickets: config.tickets.clone(),
        config_path: config_path.to_owned(),
        path: config.worktree.path.clone(),
        branch: config.worktree.branch.clone(),
        home: dirs::home_dir().unwrap_or_default(),
        links,
        only,
    }
}

/// A surface's [`TicketWork`] over `setup`. With a daemon it asks the daemon's
/// cache (`get work_item`) and runs no source itself; without one, or when the
/// daemon does not answer, it runs the sources here, as it always did. A setup
/// limited to one source (`--source`) always runs here: the daemon asks them all.
pub fn work(setup: TicketSetup) -> TicketWork {
    let only = setup.only.is_some();
    let work = TicketWork::new(setup);
    // Unit tests never reach for a daemon: the one they would find is the user's.
    if cfg!(all(unix, not(test))) && !only {
        work.remote(std::sync::Arc::new(ViaDaemon))
    } else {
        work
    }
}

/// The daemon's ticket cache, through the process's link to it.
#[derive(Debug)]
struct ViaDaemon;

impl tde_adapters::tickets::Remote for ViaDaemon {
    #[cfg(unix)]
    fn ask(&self, id: &TicketId) -> Option<tde_adapters::tickets::Held> {
        use tde_proto::ipc::{Get, Reply};
        // The sources run where this surface runs, as they would here. A daemon of
        // version 1 cannot be told: it runs them in its config file's directory.
        let cwd = std::env::current_dir()
            .ok()
            .and_then(|d| d.to_str().map(str::to_owned));
        let reply = crate::daemon_link::get_with(|ipc| Get::WorkItem {
            ticket: id.as_str().to_owned(),
            cwd: cwd.filter(|_| ipc >= 2),
        })?;
        match reply {
            Ok(Reply::WorkItem {
                item,
                stale,
                pending,
            }) => Some(tde_adapters::tickets::Held {
                ticket: item.map(|t| *t),
                stale,
                running: pending,
            }),
            // It could not answer for this id: run the sources here, this once.
            Err(_) => None,
            Ok(_) => {
                crate::daemon_link::forget();
                None
            }
        }
    }

    #[cfg(not(unix))]
    fn ask(&self, _: &TicketId) -> Option<tde_adapters::tickets::Held> {
        None
    }

    #[cfg(unix)]
    fn list(&self) -> Option<tde_adapters::tickets::Listing> {
        use tde_proto::ipc::{Get, Reply};
        // A daemon before version 6 has no lists: run them here.
        let reply = crate::daemon_link::get_when(|ipc| (ipc >= 6).then_some(Get::WorkItems))?;
        match reply {
            Ok(Reply::WorkItems {
                items,
                lists,
                failed,
                warnings,
                pending,
            }) => Some(tde_adapters::tickets::Listing {
                items: items.into_iter().map(|i| (i.source, i.item)).collect(),
                lists,
                failed,
                warnings,
                running: pending,
            }),
            Err(_) => None,
            Ok(_) => {
                crate::daemon_link::forget();
                None
            }
        }
    }
}

/// `--branch`: a branch given by the user is checked, never rewritten.
pub fn checked_branch(raw: &str) -> Result<String> {
    branch_name(raw).with_context(|| "--branch".to_owned())
}

/// `path` made absolute against the current directory.
pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_owned(), |d| d.join(path))
    }
}

/// Where `dir` is: its worktree's top directory and branch, as git says; `dir`
/// itself and no branch when git cannot say.
pub fn locus_of(dir: &Path) -> Locus {
    let top = git::toplevel(&SystemRunner, dir).unwrap_or_else(|_| dir.to_owned());
    let branch = git::status(&SystemRunner, &top).ok().and_then(|s| s.branch);
    Locus {
        worktree: Some(top),
        branch,
    }
}

fn show(config_path: &Path, args: &ShowArgs) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    if let Some(name) = &args.source
        && config.tickets.source(name).is_none()
    {
        bail!("--source: no ticket source named `{name}` in tickets.sources");
    }
    if config.tickets.sources.is_empty() {
        bail!("no ticket sources configured: add one under tickets.sources");
    }
    let setup = setup(&config, config_path, args.source.clone());
    let argument = args
        .id
        .as_deref()
        .map(TicketId::new)
        .transpose()
        .context("ticket id")?;
    let (id, origin) = if let Some(id) = argument {
        (id, tde_core::ticket::IdOrigin::Argument)
    } else {
        let given_branch = args.branch.as_deref().map(checked_branch).transpose()?;
        let mut at = match &args.worktree {
            Some(w) => locus_of(&absolute(w)),
            None if given_branch.is_some() => Locus::default(),
            None => locus_of(&std::env::current_dir().context("current directory")?),
        };
        if let Some(b) = given_branch {
            at.branch = Some(b);
        }
        let clues = Clues {
            branch: at.branch.as_deref(),
            worktree: at.worktree.as_deref(),
            ..Clues::default()
        };
        setup.infer(&clues).with_context(|| {
            format!(
                "no ticket id for branch {} in {}: no stored link, and neither the branch \
                 nor the path matches worktree.branch, worktree.path or tickets.id_patterns",
                at.branch.as_deref().unwrap_or("(none)"),
                at.worktree
                    .as_deref()
                    .map_or_else(|| "(no worktree)".to_owned(), |p| p.display().to_string()),
            )
        })?
    };
    let work = TicketWork::new(setup).blocking();
    match work.setup().fetch(&id) {
        Ok((ticket, from)) => {
            if args.json {
                emit(&format!("{}\n", serde_json::to_string_pretty(&ticket)?))?;
            } else {
                emit(&render(&ticket, origin.label(), &from))?;
            }
            for w in ticket.layout().warnings {
                eprintln!("tde ticket show: warning: {w}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(errors) => {
            for (name, e) in errors {
                eprintln!("tde ticket show: {name}: {e}");
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Run `request` through the source's `write` command and print the ticket it
/// returns. State changes and comments run at once, with no confirmation. A failed
/// write prints its reason and changes nothing here: this process holds no ticket.
fn write(
    config_path: &Path,
    what: &str,
    to: &WriteTarget,
    request: WriteRequest,
) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let source = match &to.source {
        Some(name) => config.tickets.source(name).with_context(|| {
            format!("--source: no ticket source named `{name}` in tickets.sources")
        })?,
        None => {
            let mut writable = config
                .tickets
                .sources
                .iter()
                .filter(|s| !s.write.is_empty());
            match (writable.next(), writable.next()) {
                (Some(s), None) => s,
                (None, _) => bail!(
                    "no ticket source has a `write` command: add `write:` to one under tickets.sources"
                ),
                (Some(_), Some(_)) => bail!(
                    "more than one ticket source has a `write` command: pick one with --source"
                ),
            }
        }
    };
    match tde_adapters::tickets::run_write(source, config_path, &request) {
        Ok(ticket) => {
            if to.json {
                emit(&format!("{}\n", serde_json::to_string_pretty(&ticket)?))?;
            } else {
                emit(&render(&ticket, "argument", &source.name))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            eprintln!("tde ticket {what}: {}: {e}", source.name);
            Ok(ExitCode::FAILURE)
        }
    }
}

/// The ticket as text.
pub fn render(t: &Ticket, origin: &str, source: &str) -> String {
    let mut s = String::new();
    let title = t.title.as_deref().unwrap_or("");
    let _ = writeln!(s, "{}  {title}", t.id);
    let meta: Vec<&str> = [&t.kind, &t.status, &t.priority, &t.assignee]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    if !meta.is_empty() {
        let _ = writeln!(s, "{}", meta.join(" · "));
    }
    let _ = writeln!(s, "id {origin} · source {source}");
    if let Some(d) = &t.description {
        let _ = writeln!(s, "\n{}", d.trim_end());
    }
    if !t.acceptance.is_empty() {
        let _ = writeln!(s, "\nAcceptance");
        for c in &t.acceptance {
            let mark = if c.done() { "x" } else { " " };
            let _ = writeln!(s, "  [{mark}] {}", c.text());
        }
    }
    if !t.fields.is_empty() {
        let _ = writeln!(s, "\nFields");
        for f in &t.fields {
            if f.kind == FieldType::Markdown {
                let _ = writeln!(s, "  {}:\n    {}", f.label, f.value.display());
            } else {
                let _ = writeln!(s, "  {}: {}", f.label, f.value.display());
            }
        }
    }
    let r = &t.relationships;
    if !r.is_empty() {
        let _ = writeln!(s, "\nRelationships");
        let line = |s: &mut String, label: &str, rel: &tde_core::ticket::Related| {
            let mut l = format!("  {label} {}", rel.id);
            if let Some(t) = &rel.title {
                let _ = write!(l, " {t}");
            }
            if let Some(st) = &rel.status {
                let _ = write!(l, " ({st})");
            }
            let _ = writeln!(s, "{l}");
        };
        if let Some(p) = &r.parent {
            line(&mut s, "parent", p);
        }
        for (label, list) in r.lists() {
            for rel in list {
                line(&mut s, label, rel);
            }
        }
    }
    if !t.links.is_empty() {
        let _ = writeln!(s, "\nLinks");
        for l in &t.links {
            match &l.label {
                Some(label) => {
                    let _ = writeln!(s, "  {label}  {}", l.url.as_str());
                }
                None => {
                    let _ = writeln!(s, "  {}", l.url.as_str());
                }
            }
        }
    }
    if !t.comments.is_empty() {
        let _ = writeln!(s, "\nComments");
        for c in &t.comments {
            let _ = writeln!(s, "  {} · {}\n    {}", c.author, c.time.as_str(), c.body);
        }
    }
    if !t.activity.is_empty() {
        let _ = writeln!(s, "\nActivity");
        for a in &t.activity {
            let _ = writeln!(s, "  {} {}  {}", a.time.as_str(), a.actor, a.text);
        }
    }
    s
}
