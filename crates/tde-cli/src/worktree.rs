//! `tde worktree`: the worktree records (decision 9) checked against git.
//!
//! - `ls` lists the records with their git state, and shows where a record and git
//!   disagree (drift).
//! - `adopt` imports worktrees that already exist, from `git worktree list`. It only
//!   reads git; the one thing it writes is tde's own database.
//! - `repair` makes drifted records match git again. It never touches files.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use tde_adapters::git::{self, GitState};
use tde_adapters::{LocalHost, Runner, SystemRunner};
use tde_core::worktree::path_component;
use tde_core::{Config, PathTemplate, Profile};
use tde_store::{Inserted, NewWorktree, Origin, Worktree, WorktreeStore};

use crate::{emit, unix_now};

#[derive(Debug, Subcommand)]
pub enum WorktreeCommand {
    /// List worktree records with their git state: dirty, ahead and behind, pushed.
    Ls(LsArgs),
    /// Import worktrees that already exist, from `git worktree list`. Reads only.
    Adopt(AdoptArgs),
    /// Make records that disagree with git match it again. Never touches files.
    Repair(RepairArgs),
    /// Make one worktree per repo for a feature, from the fetched
    /// `origin/<default branch>`, and record them.
    New(crate::worktree_new::NewArgs),
    /// Write a summary note so closing a worktree loses nothing.
    Snapshot(crate::worktree_snapshot::SnapshotArgs),
}

#[derive(Debug, Args)]
pub struct LsArgs {
    /// Only this feature's worktrees.
    #[arg(long, value_name = "FEATURE")]
    feature: Option<String>,
    /// Print JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct AdoptArgs {
    /// A checkout or worktree of each repo to import from. Defaults to the current
    /// directory.
    #[arg(value_name = "REPO")]
    repos: Vec<PathBuf>,
    /// The feature to record them under. Defaults to the feature in the path (from
    /// worktree.path), else the branch, else the directory name.
    #[arg(long, value_name = "FEATURE")]
    feature: Option<String>,
    /// Show what would be imported, record nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Debug, Args)]
pub struct RepairArgs {
    /// Only this feature's records.
    #[arg(long, value_name = "FEATURE")]
    feature: Option<String>,
    /// Show the fixes, change nothing.
    #[arg(long)]
    dry_run: bool,
    /// Also forget drifted records that repair would leave as is (a directory that
    /// exists but is not a git worktree, a repo that is gone): those whose path or
    /// feature is this. Records that match git are never forgotten.
    #[arg(long, value_name = "PATH|FEATURE")]
    forget: Option<String>,
}

pub fn run(cmd: &WorktreeCommand, config_path: &Path) -> Result<ExitCode> {
    match cmd {
        WorktreeCommand::Snapshot(args) => {
            crate::worktree_snapshot::run(args);
            Ok(ExitCode::SUCCESS)
        }
        // `new` opens the database itself, and not at all for a dry run.
        WorktreeCommand::New(args) => crate::worktree_new::run(args, config_path),
        WorktreeCommand::Ls(args) => with_ctx(config_path, |ctx, _| ls(ctx, args)),
        WorktreeCommand::Adopt(args) => with_ctx(config_path, |ctx, config| {
            adopt(ctx, &config.worktree.path, args)
        }),
        WorktreeCommand::Repair(args) => with_ctx(config_path, |ctx, _| repair(ctx, args)),
    }
}

/// Load the config, open the database and run `f` with them.
fn with_ctx(
    config_path: &Path,
    f: impl FnOnce(&Ctx<'_>, &Config) -> Result<ExitCode>,
) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let store = WorktreeStore::open_default().context("worktree database")?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()?
        .to_string();
    let home = dirs::home_dir().unwrap_or_default();
    let ctx = Ctx {
        store: &store,
        runner: &SystemRunner,
        host: &host,
        home: &home,
    };
    f(&ctx, &config)
}

struct Ctx<'a> {
    store: &'a WorktreeStore,
    runner: &'a dyn Runner,
    host: &'a str,
    home: &'a Path,
}

/// What git says about a record's worktree.
#[derive(Debug)]
enum Check {
    /// The record is on another host; its git state is not read from here.
    Remote,
    /// The path does not exist.
    Missing,
    /// The path exists but is not this worktree: it has no `.git`, or git places
    /// it in a different checkout.
    NotAWorktree,
    /// The state could not be read: git failed to run or refused (missing from
    /// PATH, `safe.directory`, permissions). Says nothing about the worktree, so
    /// it is reported and never repaired.
    Error(String),
    /// Git's view of it.
    Git(GitState),
}

impl Check {
    fn of(ctx: &Ctx<'_>, w: &Worktree) -> Self {
        if w.host != ctx.host {
            return Self::Remote;
        }
        // Only a confirmed absence is `Missing`: a path that cannot be checked is
        // an error, not a deleted worktree.
        match w.path.try_exists() {
            Ok(true) => {}
            Ok(false) => return Self::Missing,
            Err(e) => return Self::Error(format!("{}: {e}", w.path.display())),
        }
        // Every worktree's top directory has a `.git` (a directory, or a file in a
        // linked worktree). None there is a fact of the file system, not of git.
        match w.path.join(".git").try_exists() {
            Ok(true) => {}
            Ok(false) => return Self::NotAWorktree,
            Err(e) => return Self::Error(format!("{}: {e}", w.path.display())),
        }
        // A `.git` that git places in another checkout is not this worktree. Any
        // failure here is git's, so it is an error, never "not a worktree".
        let top = match git::toplevel(ctx.runner, &w.path) {
            Ok(t) => t,
            Err(e) => return Self::Error(e.to_string()),
        };
        match (top.canonicalize(), w.path.canonicalize()) {
            (Ok(a), Ok(b)) if a == b => {}
            (Ok(_), Ok(_)) => return Self::NotAWorktree,
            (Err(e), _) | (_, Err(e)) => return Self::Error(e.to_string()),
        }
        git::status(ctx.runner, &w.path).map_or_else(|e| Self::Error(e.to_string()), Self::Git)
    }

    /// Where the record and git disagree, if they do.
    fn drift(&self, w: &Worktree) -> Option<Value> {
        match self {
            Self::Remote | Self::Error(_) => None,
            Self::Missing => Some(json!({ "kind": "missing" })),
            Self::NotAWorktree => Some(json!({ "kind": "not-a-worktree" })),
            Self::Git(g) if g.branch != w.branch => Some(json!({
                "kind": "branch",
                "recorded": w.branch,
                "actual": g.branch,
            })),
            Self::Git(_) => None,
        }
    }

    fn state(&self, w: &Worktree) -> String {
        match self {
            Self::Remote => format!("on {}", w.host),
            Self::Missing => "missing".to_owned(),
            Self::NotAWorktree => "exists but is not a git worktree".to_owned(),
            Self::Error(_) => "error".to_owned(),
            Self::Git(g) => {
                let mut s = if g.dirty() {
                    format!("dirty {}", g.changes)
                } else {
                    "clean".to_owned()
                };
                if g.branch != w.branch {
                    let now = g.branch.as_deref().unwrap_or("(detached)");
                    let _ = write!(s, ", branch now {now}");
                }
                s
            }
        }
    }

    fn sync(&self) -> String {
        let Self::Git(g) = self else {
            return "-".to_owned();
        };
        if g.upstream.is_none() {
            return "no upstream".to_owned();
        }
        if !g.upstream_exists {
            return "upstream gone".to_owned();
        }
        let mut s = if g.ahead == 0 {
            "pushed".to_owned()
        } else {
            format!("{} to push", g.ahead)
        };
        if g.behind > 0 {
            let _ = write!(s, ", {} behind", g.behind);
        }
        s
    }

    fn json(&self) -> Value {
        match self {
            Self::Git(g) => json!({
                "branch": g.branch,
                "upstream": g.upstream,
                "upstream_exists": g.upstream_exists,
                "ahead": g.ahead,
                "behind": g.behind,
                "changes": g.changes,
                "dirty": g.dirty(),
                "pushed": g.pushed(),
            }),
            _ => Value::Null,
        }
    }
}

/// `path` with the home directory shown as `~`.
pub(crate) fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => {
            if rest.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                format!("~/{}", rest.display())
            }
        }
        _ => path.display().to_string(),
    }
}

fn ls(ctx: &Ctx<'_>, args: &LsArgs) -> Result<ExitCode> {
    let records = ctx.store.list(args.feature.as_deref())?;
    let checked: Vec<(Worktree, Check)> = records
        .into_iter()
        .map(|w| {
            let c = Check::of(ctx, &w);
            (w, c)
        })
        .collect();
    if args.json {
        let rows: Vec<Value> = checked
            .iter()
            .map(|(w, c)| {
                let mut row = serde_json::to_value(w).unwrap_or(Value::Null);
                if let Value::Object(m) = &mut row {
                    m.insert("git".to_owned(), c.json());
                    m.insert("drift".to_owned(), c.drift(w).unwrap_or(Value::Null));
                    let error = match c {
                        Check::Error(e) => Value::from(e.as_str()),
                        _ => Value::Null,
                    };
                    m.insert("error".to_owned(), error);
                }
                row
            })
            .collect();
        emit(&format!("{}\n", serde_json::to_string_pretty(&rows)?))?;
    } else {
        emit(&render_ls(&checked, ctx.home, args.feature.as_deref()))?;
    }
    Ok(report_errors("ls", &checked))
}

/// Print each record whose state could not be read; failure when there was one.
fn report_errors(cmd: &str, checked: &[(Worktree, Check)]) -> ExitCode {
    let mut failed = false;
    for (w, c) in checked {
        if let Check::Error(e) = c {
            eprintln!(
                "tde worktree {cmd}: {}/{}: cannot read git state: {e}",
                w.feature, w.repo
            );
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn render_ls(rows: &[(Worktree, Check)], home: &Path, feature: Option<&str>) -> String {
    if rows.is_empty() {
        return match feature {
            Some(f) => format!("no worktrees recorded for feature {f}\n"),
            None => {
                "no worktrees recorded: `tde worktree adopt` imports existing ones\n".to_owned()
            }
        };
    }
    let mut table = vec![["FEATURE", "REPO", "BRANCH", "STATE", "SYNC", "PATH"].map(str::to_owned)];
    for (w, c) in rows {
        table.push([
            w.feature.clone(),
            w.repo.clone(),
            w.branch.clone().unwrap_or_else(|| "(detached)".to_owned()),
            c.state(w),
            c.sync(),
            tilde(&w.path, home),
        ]);
    }
    let mut widths = [0usize; 6];
    for row in &table {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in &table {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i + 1 == row.len() {
                line.push_str(cell);
            } else {
                let _ = write!(line, "{cell:<w$}  ", w = widths[i]);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    let drifted = rows.iter().filter(|(w, c)| c.drift(w).is_some()).count();
    if drifted > 0 {
        let noun = if drifted == 1 {
            "record disagrees"
        } else {
            "records disagree"
        };
        let _ = writeln!(
            out,
            "\n{drifted} {noun} with git: `tde worktree repair` fixes the records (it never touches files)"
        );
        let kept = rows
            .iter()
            .filter(|(_, c)| matches!(c, Check::NotAWorktree))
            .count();
        if kept > 0 {
            let _ = writeln!(
                out,
                "{kept} of them it keeps (a directory that is not a git worktree): \
                 `tde worktree repair --forget <path|feature>` forgets those"
            );
        }
    }
    out
}

/// The feature an adopted worktree goes under, when `--feature` is not given: the
/// one in its path, else its branch, else its directory name.
fn adopted_feature(template: &PathTemplate, home: &Path, wt: &git::GitWorktree) -> String {
    template
        .capture(&wt.path, home)
        .and_then(|c| c.feature)
        .or_else(|| wt.branch.as_deref().and_then(path_component))
        .or_else(|| {
            wt.path
                .file_name()
                .and_then(|n| path_component(&n.to_string_lossy()))
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn adopt(ctx: &Ctx<'_>, template: &PathTemplate, args: &AdoptArgs) -> Result<ExitCode> {
    // A feature is a directory name in `worktree.path`: it must be what
    // `path_component` would make of itself (letters, digits, `.`, `_`, `-`).
    if let Some(f) = &args.feature
        && path_component(f).as_deref() != Some(f.as_str())
    {
        anyhow::bail!(
            "--feature `{f}` is not a directory name: use letters, digits, `.`, `_` and `-` \
             (no leading `-` or `.`, at most 64 bytes)"
        );
    }
    let repos = if args.repos.is_empty() {
        vec![std::env::current_dir().context("current directory")?]
    } else {
        args.repos.clone()
    };
    let verb = if args.dry_run {
        "would adopt"
    } else {
        "adopted"
    };
    let mut out = String::new();
    let mut found = 0;
    for repo in &repos {
        let list = git::worktree_list(ctx.runner, repo)
            .with_context(|| format!("{}: not a git repository", repo.display()))?;
        let Some((main, linked)) = list.split_first() else {
            continue;
        };
        let name = git::repo_name(&main.path)
            .with_context(|| format!("{}: no repo name", main.path.display()))?;
        for wt in linked {
            found += 1;
            let shown = tilde(&wt.path, ctx.home);
            if wt.bare || wt.prunable {
                let _ = writeln!(out, "skipped      {name}  {shown} (directory gone)");
                continue;
            }
            let feature = args
                .feature
                .clone()
                .unwrap_or_else(|| adopted_feature(template, ctx.home, wt));
            let known = ctx
                .store
                .list(None)?
                .into_iter()
                .any(|w| w.host == ctx.host && w.path == wt.path);
            if known {
                let _ = writeln!(out, "recorded     {feature}/{name}  {shown} (already)");
                continue;
            }
            if !args.dry_run {
                let rec = NewWorktree {
                    feature: feature.clone(),
                    repo: name.clone(),
                    host: ctx.host.to_owned(),
                    path: wt.path.clone(),
                    repo_path: Some(main.path.clone()),
                    branch: wt.branch.clone(),
                    base: None,
                    work_item: None,
                    created: unix_now(),
                    origin: Origin::Adopted,
                };
                if let Inserted::Exists(_) = ctx.store.insert(&rec)? {
                    let _ = writeln!(out, "recorded     {feature}/{name}  {shown} (already)");
                    continue;
                }
            }
            let _ = writeln!(out, "{verb:<12} {feature}/{name}  {shown}");
        }
    }
    if found == 0 {
        out.push_str("no worktrees to adopt: the repo has only its main checkout\n");
    }
    emit(&out)?;
    Ok(ExitCode::SUCCESS)
}

/// What `repair` does with one record.
#[derive(Debug, PartialEq, Eq)]
enum Fix {
    /// The worktree moved: git has the record's branch checked out elsewhere.
    Move { to: PathBuf },
    /// The worktree has another branch checked out now.
    Branch { to: Option<String> },
    /// Git confirms the worktree is gone: forget the record.
    Forget,
    /// Drifted, but nothing confirms the worktree is gone (an empty mount point, a
    /// repo that cannot be found): left as is unless `--forget` names it.
    Keep { why: &'static str },
}

/// The fix for one record, or `Err` when git could not say where the worktree went.
/// `claimed` holds every path a record names on this host, plus the targets of
/// moves planned so far: no two records ever move to one path.
fn plan_fix(
    ctx: &Ctx<'_>,
    w: &Worktree,
    check: &Check,
    claimed: &HashSet<PathBuf>,
) -> Result<Option<Fix>, String> {
    match check {
        Check::Remote | Check::Error(_) => Ok(None),
        Check::Git(g) => Ok((g.branch != w.branch).then(|| Fix::Branch {
            to: g.branch.clone(),
        })),
        // A directory is there: whatever it is, it is not ours to judge gone.
        Check::NotAWorktree => Ok(Some(Fix::Keep {
            why: "exists but is not a git worktree",
        })),
        Check::Missing => {
            let Some(repo) = w.repo_path.as_ref() else {
                return Ok(Some(Fix::Keep {
                    why: "missing, and no repo recorded to confirm it",
                }));
            };
            // The repo gone too may be a disk that is not mounted: keep.
            match repo.try_exists() {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(Some(Fix::Keep {
                        why: "missing, and its repo is missing too",
                    }));
                }
                Err(e) => return Err(format!("{}: {e}", repo.display())),
            }
            let list = git::worktree_list(ctx.runner, repo).map_err(|e| e.to_string())?;
            if let Some(branch) = &w.branch
                && let Some(g) = list.iter().skip(1).find(|g| {
                    !g.prunable
                        && g.branch.as_ref() == Some(branch)
                        && g.path != w.path
                        && !claimed.contains(&g.path)
                })
            {
                return Ok(Some(Fix::Move { to: g.path.clone() }));
            }
            // Git still lists the path and does not call it prunable: a locked
            // worktree on removable media, say. Not confirmed gone. (Prunable means
            // git itself found the directory gone.)
            if list.iter().any(|g| g.path == w.path && !g.prunable) {
                return Ok(Some(Fix::Keep {
                    why: "missing, but git still lists it",
                }));
            }
            Ok(Some(Fix::Forget))
        }
    }
}

/// Apply planned fixes in one short write transaction, no git inside it. A record
/// changed since it was read is skipped rather than overwritten; the ids skipped.
fn apply_fixes(store: &WorktreeStore, planned: &[(&Worktree, Fix)]) -> Result<Vec<i64>> {
    store.atomic(|store| -> Result<Vec<i64>> {
        let mut skipped = Vec::new();
        for (w, fix) in planned {
            let now = store.get(w.id)?;
            if now
                .as_ref()
                .is_none_or(|n| n.path != w.path || n.branch != w.branch)
            {
                skipped.push(w.id);
                continue;
            }
            match fix {
                Fix::Move { to } => store.set_path(w.id, to)?,
                Fix::Branch { to } => store.set_branch(w.id, to.as_deref())?,
                Fix::Forget => store.remove(w.id)?,
                Fix::Keep { .. } => {}
            }
        }
        Ok(skipped)
    })
}

/// Whether `--forget <PATH|FEATURE>` names the record.
fn forget_names(sel: &str, w: &Worktree) -> bool {
    if w.feature == sel {
        return true;
    }
    let p = Path::new(sel);
    let abs = if p.is_absolute() {
        p.to_owned()
    } else {
        std::env::current_dir().map_or_else(|_| p.to_owned(), |d| d.join(p))
    };
    w.path == abs || w.path == p
}

fn repair(ctx: &Ctx<'_>, args: &RepairArgs) -> Result<ExitCode> {
    // Read and plan with no lock held: the git subprocesses can be slow, and a dry
    // run never writes.
    let all = ctx.store.list(None)?;
    let mut claimed: HashSet<PathBuf> = all
        .iter()
        .filter(|w| w.host == ctx.host)
        .map(|w| w.path.clone())
        .collect();
    let mut out = String::new();
    let mut failed = false;
    let mut kept = 0;
    let mut planned: Vec<(&Worktree, Fix)> = Vec::new();
    let prefix = if args.dry_run { "would " } else { "" };
    if let Some(sel) = &args.forget
        && !all
            .iter()
            .filter(|w| args.feature.as_deref().is_none_or(|f| w.feature == f))
            .any(|w| forget_names(sel, w))
    {
        anyhow::bail!("--forget {sel}: no record has that path or feature");
    }
    let mut lines: Vec<(String, Option<i64>)> = Vec::new();
    for w in all
        .iter()
        .filter(|w| args.feature.as_deref().is_none_or(|f| w.feature == f))
    {
        let who = format!("{}/{}", w.feature, w.repo);
        let check = Check::of(ctx, w);
        if let Check::Error(e) = &check {
            eprintln!("tde worktree repair: {who}: cannot read git state, left as is: {e}");
            failed = true;
            continue;
        }
        let fix = match plan_fix(ctx, w, &check, &claimed) {
            Ok(Some(Fix::Keep { .. }))
                if args.forget.as_deref().is_some_and(|f| forget_names(f, w)) =>
            {
                Fix::Forget
            }
            Ok(Some(fix)) => fix,
            Ok(None) => continue,
            Err(e) => {
                eprintln!(
                    "tde worktree repair: {who}: cannot list the repo's worktrees, left as is: {e}"
                );
                failed = true;
                continue;
            }
        };
        let path = tilde(&w.path, ctx.home);
        let line = match &fix {
            Fix::Move { to } => {
                claimed.insert(to.clone());
                format!("{prefix}move    {who}  {path} -> {}", tilde(to, ctx.home))
            }
            Fix::Branch { to } => format!(
                "{prefix}branch  {who}  {} -> {}",
                w.branch.as_deref().unwrap_or("(detached)"),
                to.as_deref().unwrap_or("(detached)")
            ),
            Fix::Forget => format!("{prefix}forget  {who}  {path} ({})", check.state(w)),
            Fix::Keep { why } => {
                kept += 1;
                format!("kept    {who}  {path} ({why}, left as is)")
            }
        };
        if matches!(fix, Fix::Keep { .. }) {
            lines.push((line, None));
        } else {
            lines.push((line, Some(w.id)));
            planned.push((w, fix));
        }
    }
    let skipped = if !args.dry_run && !planned.is_empty() {
        apply_fixes(ctx.store, &planned)?
    } else {
        Vec::new()
    };
    for (line, id) in lines {
        match id.and_then(|id| {
            planned
                .iter()
                .find(|(w, _)| w.id == id && skipped.contains(&id))
        }) {
            Some((w, _)) => {
                let who = format!("{}/{}", w.feature, w.repo);
                let _ = writeln!(
                    out,
                    "skipped {who}  {} (record changed meanwhile, left as is)",
                    tilde(&w.path, ctx.home)
                );
                eprintln!("tde worktree repair: {who}: record changed meanwhile, left as is");
                failed = true;
            }
            None => {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    if kept > 0 {
        let _ = writeln!(
            out,
            "\n{kept} left as is: nothing confirms they are gone; `tde worktree repair --forget <path|feature>` forgets them"
        );
    }
    if out.is_empty() && !failed {
        out.push_str("nothing to repair: every record matches git\n");
    }
    emit(&out)?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(path: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            id: 1,
            feature: "big-change".to_owned(),
            repo: "api".to_owned(),
            host: "my-host".to_owned(),
            path: PathBuf::from(path),
            repo_path: None,
            branch: branch.map(str::to_owned),
            base: None,
            work_item: None,
            created: 0,
            origin: Origin::Adopted,
            steps: Vec::new(),
        }
    }

    fn git_state(branch: &str, upstream: bool, ahead: u32, behind: u32, changes: u32) -> GitState {
        GitState {
            branch: Some(branch.to_owned()),
            upstream: upstream.then(|| format!("origin/{branch}")),
            upstream_exists: upstream,
            ahead,
            behind,
            changes,
        }
    }

    #[test]
    fn tilde_shortens_only_the_home_prefix() {
        let home = Path::new("/home/user");
        assert_eq!(tilde(Path::new("/home/user/w/f/api"), home), "~/w/f/api");
        assert_eq!(tilde(Path::new("/home/user"), home), "~");
        assert_eq!(
            tilde(Path::new("/home/username/x"), home),
            "/home/username/x"
        );
        assert_eq!(tilde(Path::new("/srv/x"), Path::new("")), "/srv/x");
    }

    #[test]
    fn state_and_sync_describe_git() {
        let w = record("/w/f/api", Some("feat/x"));
        let clean = Check::Git(git_state("feat/x", true, 0, 0, 0));
        assert_eq!(
            (clean.state(&w), clean.sync()),
            ("clean".into(), "pushed".into())
        );
        assert!(clean.drift(&w).is_none());
        let busy = Check::Git(git_state("feat/x", true, 2, 1, 3));
        assert_eq!(
            (busy.state(&w), busy.sync()),
            ("dirty 3".into(), "2 to push, 1 behind".into())
        );
        let local = Check::Git(git_state("feat/x", false, 0, 0, 0));
        assert_eq!(local.sync(), "no upstream");
        assert_eq!(local.json()["pushed"], false);
    }

    #[test]
    fn drift_names_what_disagrees() {
        let w = record("/w/f/api", Some("feat/x"));
        assert_eq!(
            Check::Missing.drift(&w).map(|d| d["kind"].clone()),
            Some(json!("missing"))
        );
        assert_eq!(
            Check::NotAWorktree.drift(&w).map(|d| d["kind"].clone()),
            Some(json!("not-a-worktree"))
        );
        let moved = Check::Git(git_state("feat/y", true, 0, 0, 0));
        let d = moved.drift(&w).expect("branch drift");
        assert_eq!(
            (d["recorded"].clone(), d["actual"].clone()),
            (json!("feat/x"), json!("feat/y"))
        );
        assert_eq!(moved.state(&w), "clean, branch now feat/y");
        assert!(
            Check::Remote.drift(&w).is_none(),
            "another host's git is not read"
        );
    }

    #[test]
    fn the_table_flags_drift_and_aligns_columns() {
        let home = Path::new("/home/user");
        let rows = vec![
            (
                record("/home/user/w/big-change/api", Some("feat/x")),
                Check::Git(git_state("feat/x", true, 0, 0, 0)),
            ),
            (
                record("/home/user/w/big-change/web", Some("feat/x")),
                Check::Missing,
            ),
        ];
        let out = render_ls(&rows, home, None);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].starts_with("FEATURE"));
        let col = lines[0].find("PATH").expect("PATH column");
        assert_eq!(lines[1].find("~/w/big-change/api"), Some(col));
        assert_eq!(lines[2].find("~/w/big-change/web"), Some(col));
        assert!(lines[2].contains("missing"));
        assert!(out.contains("1 record disagrees with git"), "{out}");
        assert!(render_ls(&[], home, None).contains("tde worktree adopt"));
    }

    #[test]
    fn adopted_features_come_from_the_path_then_the_branch() {
        let tpl = PathTemplate::default();
        let home = Path::new("/home/user");
        let wt = |path: &str, branch: Option<&str>| git::GitWorktree {
            path: PathBuf::from(path),
            branch: branch.map(str::to_owned),
            ..git::GitWorktree::default()
        };
        assert_eq!(
            adopted_feature(
                &tpl,
                home,
                &wt("/home/user/worktrees/big-change/api", Some("b"))
            ),
            "big-change"
        );
        assert_eq!(
            adopted_feature(&tpl, home, &wt("/elsewhere/api-wt", Some("feat/x"))),
            "feat-x"
        );
        assert_eq!(
            adopted_feature(&tpl, home, &wt("/elsewhere/spike", None)),
            "spike"
        );
        // The directory name is cleaned too, never used raw.
        assert_eq!(
            adopted_feature(&tpl, home, &wt("/elsewhere/-rf", None)),
            "rf"
        );
        assert_eq!(
            adopted_feature(&tpl, home, &wt("/elsewhere/my wt", None)),
            "my-wt"
        );
        // Nothing usable in the branch or the directory: the fixed fallback.
        assert_eq!(
            adopted_feature(&tpl, home, &wt("/elsewhere/---", Some("..."))),
            "unknown"
        );
    }

    fn scratch_store(name: &str) -> (PathBuf, WorktreeStore) {
        let dir = std::env::temp_dir()
            .join(format!("tde-cli-worktree-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("tde.db");
        let store = WorktreeStore::open(&path).expect("open store");
        (path, store)
    }

    fn insert(store: &WorktreeStore, feature: &str, path: &str) -> Worktree {
        let rec = NewWorktree {
            feature: feature.to_owned(),
            repo: "api".to_owned(),
            host: "my-host".to_owned(),
            path: PathBuf::from(path),
            repo_path: None,
            branch: Some(format!("feat/{feature}")),
            base: None,
            work_item: None,
            created: 0,
            origin: Origin::Adopted,
        };
        let Inserted::New(id) = store.insert(&rec).expect("insert") else {
            panic!("record exists");
        };
        store.get(id).expect("get").expect("record")
    }

    #[test]
    fn a_real_repair_skips_a_record_changed_after_it_was_planned() {
        let (path, store) = scratch_store("changed");
        let a = insert(&store, "gone", "/path/to/w/gone/api");
        let b = insert(&store, "moved", "/path/to/w/moved/api");
        let planned = vec![
            (&a, Fix::Forget),
            (
                &b,
                Fix::Move {
                    to: PathBuf::from("/path/to/w/elsewhere/api"),
                },
            ),
        ];
        // Another tde changes `b` between the plan and the apply.
        let other = WorktreeStore::open(&path).expect("second connection");
        other
            .set_branch(b.id, Some("feat/other"))
            .expect("concurrent write");
        let skipped = apply_fixes(&store, &planned).expect("apply");
        assert_eq!(skipped, vec![b.id]);
        assert!(store.get(a.id).expect("get").is_none(), "a is forgotten");
        let now = store.get(b.id).expect("get").expect("b kept");
        assert_eq!(now.path, b.path, "b is not moved");
        assert_eq!(now.branch.as_deref(), Some("feat/other"));
    }

    #[test]
    fn a_real_repair_writes_inside_one_write_transaction() {
        let (path, store) = scratch_store("locked");
        let a = insert(&store, "gone", "/path/to/w/gone/api");
        // Another writer holds the write lock: apply waits for it (busy timeout),
        // then fails as a whole rather than writing outside a transaction.
        let other = rusqlite::Connection::open(&path).expect("second connection");
        other.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let planned = vec![(&a, Fix::Forget)];
        let started = std::time::Instant::now();
        assert!(apply_fixes(&store, &planned).is_err());
        assert!(started.elapsed() >= std::time::Duration::from_secs(4));
        other.execute_batch("ROLLBACK").expect("unlock");
        assert!(store.get(a.id).expect("get").is_some(), "nothing written");
        assert!(apply_fixes(&store, &planned).expect("apply").is_empty());
        assert!(store.get(a.id).expect("get").is_none());
    }
}
