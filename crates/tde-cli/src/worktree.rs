//! `tde worktree`: the worktree records (decision 9) checked against git.
//!
//! - `ls` lists the records with their git state, and shows where a record and git
//!   disagree (drift).
//! - `adopt` imports worktrees that already exist, from `git worktree list`. It only
//!   reads git; the one thing it writes is tde's own database.
//! - `repair` makes drifted records match git again. It never touches files.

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
}

pub fn run(cmd: &WorktreeCommand, config_path: &Path) -> Result<ExitCode> {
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
    match cmd {
        WorktreeCommand::Ls(args) => ls(&ctx, args),
        WorktreeCommand::Adopt(args) => adopt(&ctx, &config.worktree.path, args),
        WorktreeCommand::Repair(args) => repair(&ctx, args),
    }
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
    /// The path exists but git does not see a worktree there.
    NotAWorktree,
    /// Git's view of it.
    Git(GitState),
}

impl Check {
    fn of(ctx: &Ctx<'_>, w: &Worktree) -> Self {
        if w.host != ctx.host {
            return Self::Remote;
        }
        if !w.path.exists() {
            return Self::Missing;
        }
        // A directory inside some other checkout is not this worktree: git would
        // answer for the checkout around it.
        let top = git::toplevel(ctx.runner, &w.path).ok();
        let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if !top.is_some_and(|t| same(&t, &w.path)) {
            return Self::NotAWorktree;
        }
        git::status(ctx.runner, &w.path).map_or(Self::NotAWorktree, Self::Git)
    }

    /// Where the record and git disagree, if they do.
    fn drift(&self, w: &Worktree) -> Option<Value> {
        match self {
            Self::Remote => None,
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
            Self::NotAWorktree => "not a worktree".to_owned(),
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
fn tilde(path: &Path, home: &Path) -> String {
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
                }
                row
            })
            .collect();
        emit(&format!("{}\n", serde_json::to_string_pretty(&rows)?))?;
        return Ok(ExitCode::SUCCESS);
    }
    emit(&render_ls(&checked, ctx.home, args.feature.as_deref()))?;
    Ok(ExitCode::SUCCESS)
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
    }
    out
}

/// The feature an adopted worktree goes under, when `--feature` is not given: the
/// one in its path, else its branch, else its directory name.
fn adopted_feature(template: &PathTemplate, home: &Path, wt: &git::GitWorktree) -> String {
    template
        .capture(&wt.path, home)
        .and_then(|c| c.feature)
        .or_else(|| wt.branch.as_deref().map(path_component))
        .or_else(|| {
            wt.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn adopt(ctx: &Ctx<'_>, template: &PathTemplate, args: &AdoptArgs) -> Result<ExitCode> {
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

/// One change `repair` makes to a record.
#[derive(Debug, PartialEq, Eq)]
enum Fix {
    /// The worktree moved: git has the record's branch checked out elsewhere.
    Move { id: i64, to: PathBuf },
    /// The worktree has another branch checked out now.
    Branch { id: i64, to: Option<String> },
    /// The worktree is gone: forget the record.
    Forget { id: i64 },
}

fn plan_fix(ctx: &Ctx<'_>, w: &Worktree, check: &Check, recorded: &[Worktree]) -> Option<Fix> {
    match check {
        Check::Remote => None,
        Check::Git(g) => (g.branch != w.branch).then(|| Fix::Branch {
            id: w.id,
            to: g.branch.clone(),
        }),
        Check::Missing | Check::NotAWorktree => {
            let moved = w
                .branch
                .as_ref()
                .zip(w.repo_path.as_ref())
                .and_then(|(branch, repo)| {
                    let list = git::worktree_list(ctx.runner, repo).ok()?;
                    list.into_iter().skip(1).find(|g| {
                        !g.prunable
                            && g.branch.as_ref() == Some(branch)
                            && g.path != w.path
                            && !recorded
                                .iter()
                                .any(|r| r.host == w.host && r.path == g.path)
                    })
                });
            Some(match moved {
                Some(g) => Fix::Move {
                    id: w.id,
                    to: g.path,
                },
                None => Fix::Forget { id: w.id },
            })
        }
    }
}

fn repair(ctx: &Ctx<'_>, args: &RepairArgs) -> Result<ExitCode> {
    let all = ctx.store.list(None)?;
    let mut out = String::new();
    let prefix = if args.dry_run { "would " } else { "" };
    for w in all
        .iter()
        .filter(|w| args.feature.as_deref().is_none_or(|f| w.feature == f))
    {
        let check = Check::of(ctx, w);
        let Some(fix) = plan_fix(ctx, w, &check, &all) else {
            continue;
        };
        let who = format!("{}/{}", w.feature, w.repo);
        let line = match &fix {
            Fix::Move { to, .. } => format!(
                "{prefix}move    {who}  {} -> {}",
                tilde(&w.path, ctx.home),
                tilde(to, ctx.home)
            ),
            Fix::Branch { to, .. } => format!(
                "{prefix}branch  {who}  {} -> {}",
                w.branch.as_deref().unwrap_or("(detached)"),
                to.as_deref().unwrap_or("(detached)")
            ),
            Fix::Forget { .. } => format!(
                "{prefix}forget  {who}  {} ({})",
                tilde(&w.path, ctx.home),
                check.state(w)
            ),
        };
        let _ = writeln!(out, "{line}");
        if !args.dry_run {
            match fix {
                Fix::Move { id, to } => ctx.store.set_path(id, &to)?,
                Fix::Branch { id, to } => ctx.store.set_branch(id, to.as_deref())?,
                Fix::Forget { id } => ctx.store.remove(id)?,
            }
        }
    }
    if out.is_empty() {
        out.push_str("nothing to repair: every record matches git\n");
    }
    emit(&out)?;
    Ok(ExitCode::SUCCESS)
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
    }
}
