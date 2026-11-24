//! `tde worktree new` and `tde cd`: start a feature across repos, and find it again.
//!
//! `worktree new <feature> [repo...]` makes one worktree per repo at the
//! `worktree.path` template, on a new branch named by `--branch` or the
//! `worktree.branch` template (default `{feature}`), cut from the **fetched**
//! `origin/<default branch>` unless `--base` names another ref. It never branches
//! from the local default branch, which may be stale or dirty.
//!
//! It works in three phases so a bad repo stops it before anything changes:
//!
//! 1. plan, read-only: names, paths, the default branch, collisions;
//! 2. fetch every repo and check every base;
//! 3. `git worktree add` each, track the branch with git-spice where the repo uses
//!    it, and record the worktree.
//!
//! `--dry-run` stops after the plan and prints each command it would run.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::Args;
use tde_adapters::git;
use tde_adapters::{AdapterError, LocalHost, Runner, SystemRunner};
use tde_core::names::{TicketId, branch_name};
use tde_core::worktree::{BranchTemplate, Vars, path_component};
use tde_core::{Config, Profile};
use tde_store::{Inserted, NewWorktree, Origin, StepState, WorktreeStore};

use crate::{emit, unix_now};

/// The branch template when `worktree.branch` is unset.
pub const DEFAULT_BRANCH_TEMPLATE: &str = "{feature}";

/// The setup step that tracks the branch with git-spice.
const SPICE_STEP: &str = "git-spice";

#[derive(Debug, Args)]
pub struct NewArgs {
    /// The feature: one directory name (letters, digits, `.`, `_`, `-`).
    #[arg(value_name = "FEATURE")]
    feature: String,
    /// A checkout (or any worktree) of each repo. Defaults to the current directory.
    #[arg(value_name = "REPO")]
    repos: Vec<PathBuf>,
    #[command(flatten)]
    opts: NewOpts,
}

/// The flags `tde worktree new` shares with `tde new --story`.
#[derive(Debug, Clone, Default, Args)]
pub struct NewOpts {
    /// The branch, as given: an invalid name is refused, never rewritten. Defaults
    /// to the `worktree.branch` template, else the feature.
    #[arg(long, value_name = "BRANCH")]
    pub branch: Option<String>,
    /// The ref to branch from. Defaults to the fetched `origin/<default branch>`.
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// The ticket id, for a `{ticket}` placeholder in `worktree.path` or
    /// `worktree.branch`. Recorded as the worktree's work item.
    #[arg(long, value_name = "ID")]
    pub ticket: Option<String>,
    /// The host to create on. Only this host for now.
    #[arg(short = 'S', long = "host", value_name = "HOST")]
    pub host: Option<String>,
    /// Print each git command and setup step instead of running it.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct CdArgs {
    /// The feature.
    #[arg(value_name = "FEATURE")]
    feature: String,
    /// One repo of the feature. Without it, the directory that holds all of the
    /// feature's worktrees.
    #[arg(value_name = "REPO")]
    repo: Option<String>,
}

/// One worktree `worktree new` made, or would make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    /// The repo name.
    pub repo: String,
    /// The worktree's directory.
    pub path: PathBuf,
    /// Its branch.
    pub branch: String,
}

/// `tde worktree new`.
pub fn run(args: &NewArgs, config_path: &Path) -> Result<ExitCode> {
    let config = Config::load_from(config_path)?;
    let repos = if args.repos.is_empty() {
        vec![std::env::current_dir().context("current directory")?]
    } else {
        args.repos.clone()
    };
    let mut out = String::new();
    let made = create(
        &config,
        &SystemRunner,
        &args.feature,
        &repos,
        &args.opts,
        &mut out,
    );
    emit(&out)?;
    made?;
    Ok(ExitCode::SUCCESS)
}

/// One repo's plan: everything read before anything is changed.
#[derive(Debug)]
struct Plan {
    /// The repo name.
    repo: String,
    /// The main checkout, where git runs.
    main: PathBuf,
    /// Whether the repo has an `origin` remote to fetch.
    origin: bool,
    /// Origin's default branch, when the base is `origin/<default>`: fetched by
    /// exact refspec, so a branch the remote no longer has fails the fetch.
    default: Option<String>,
    /// The ref to branch from.
    base: String,
    /// The branch git-spice records as the base, when the repo uses git-spice.
    spice_base: Option<String>,
    branch: String,
    path: PathBuf,
}

/// `program args...` for a person to read; an argument with a space or quote is
/// single-quoted.
fn shown(program: &str, args: &[&str]) -> String {
    let mut s = program.to_owned();
    for a in args {
        s.push(' ');
        if a.is_empty() || a.contains(|c: char| c.is_whitespace() || "'\"$`\\".contains(c)) {
            let _ = write!(s, "'{}'", a.replace('\'', r"'\''"));
        } else {
            s.push_str(a);
        }
    }
    s
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("{}: not a UTF-8 path", path.display()))
}

/// Whether `git -C dir args` exits 0. A git that cannot start is an error.
fn git_ok(runner: &dyn Runner, dir: &Path, args: &[&str]) -> Result<bool> {
    let mut full = vec!["-C", utf8(dir)?];
    full.extend(args);
    let out = runner
        .run("git", &full)
        .map_err(|source| AdapterError::Spawn {
            program: "git".to_owned(),
            source,
        })?;
    Ok(out.success())
}

/// `git -C dir args`, which must succeed; its standard output.
fn git_out(runner: &dyn Runner, dir: &Path, args: &[&str]) -> Result<String> {
    let mut full = vec!["-C", utf8(dir)?];
    full.extend(args);
    Ok(runner.stdout("git", &full)?)
}

/// Where [`default_branch`] got its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DefaultFrom {
    /// The remote said so (`git ls-remote --symref origin HEAD`).
    Remote,
    /// The remote did not answer: the local `refs/remotes/origin/HEAD`, which may be
    /// stale.
    Local,
}

/// No credential prompt from git: a remote that wants one fails with git's error
/// rather than waiting on the terminal.
const NO_PROMPT: [(&str, &str); 1] = [("GIT_TERMINAL_PROMPT", "0")];

/// [`git_out`] for a call that talks to the remote: never prompts, stdin closed.
fn git_net(runner: &dyn Runner, dir: &Path, args: &[&str]) -> Result<String> {
    let mut full = vec!["-C", utf8(dir)?];
    full.extend(args);
    Ok(runner.stdout_env("git", &full, &NO_PROMPT)?)
}

/// Fetch what `p` branches from: origin's default branch by exact refspec, or all
/// of origin for an explicit `--base`.
fn fetch(runner: &dyn Runner, p: &Plan) -> Result<()> {
    let refspec = fetch_refspec(p);
    git_net(runner, &p.main, &fetch_args(refspec.as_deref())).with_context(|| {
        match &p.default {
            Some(d) => format!("{}: git fetch origin {d}", p.repo),
            None => format!("{}: git fetch origin", p.repo),
        }
    })?;
    Ok(())
}

/// Insert `rec` as a new record. A record already there for its host and path
/// (another tde recorded it since the plan) is an error: it is never reported as
/// this one, and never touched.
fn record(store: &WorktreeStore, rec: &NewWorktree) -> Result<i64> {
    match store.insert(rec).context("worktree database")? {
        Inserted::New(id) => Ok(id),
        Inserted::Exists(_) => bail!(
            "{}: {} was recorded meanwhile: `tde worktree repair --forget {}` forgets that record",
            rec.repo,
            rec.path.display(),
            rec.path.display()
        ),
    }
}

/// The default branch of `origin`. The remote is asked first (read-only), since a
/// local `origin/HEAD` goes stale when the remote renames its default branch; the
/// local ref is used only when the remote cannot be reached. `None` when neither
/// answers.
fn default_branch(runner: &dyn Runner, main: &Path) -> Result<Option<(String, DefaultFrom)>> {
    if let Ok(out) = git_net(runner, main, &["ls-remote", "--symref", "origin", "HEAD"]) {
        return Ok(parse_ls_remote_head(&out).map(|b| (b, DefaultFrom::Remote)));
    }
    // Offline. A missing or non-symbolic `origin/HEAD` (a clone of an empty repo)
    // is just "no answer"; git's complaint is captured, never shown.
    let local = git_out(
        runner,
        main,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )
    .ok()
    .and_then(|out| {
        out.trim()
            .strip_prefix("origin/")
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
    });
    Ok(local.map(|b| (b, DefaultFrom::Local)))
}

/// The branch in `ref: refs/heads/<branch>\tHEAD`, from `git ls-remote --symref`.
fn parse_ls_remote_head(out: &str) -> Option<String> {
    out.lines().find_map(|l| {
        let (target, name) = l.strip_prefix("ref: ")?.split_once('\t')?;
        (name.trim() == "HEAD")
            .then(|| target.strip_prefix("refs/heads/"))
            .flatten()
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
    })
}

/// The feature, checked: it is a directory name in `worktree.path` and the key
/// `tde cd` looks it up by, so it must be what `path_component` makes of itself.
pub fn check_feature(feature: &str) -> Result<()> {
    if path_component(feature).as_deref() != Some(feature) {
        bail!(
            "feature `{feature}` is not a directory name: use letters, digits, `.`, `_` and `-` \
             (no leading `-` or `.`, not `.` or `..`, at most 64 bytes)"
        );
    }
    Ok(())
}

/// Make (or with `--dry-run`, describe) one worktree per repo for `feature`. What it
/// did goes to `out`, also when it fails part way: a worktree already made is
/// reported, not rolled back.
pub fn create(
    config: &Config,
    runner: &dyn Runner,
    feature: &str,
    repos: &[PathBuf],
    opts: &NewOpts,
    out: &mut String,
) -> Result<Vec<Made>> {
    check_feature(feature)?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()?
        .to_string();
    if let Some(h) = &opts.host
        && h != &host
        && h != "local"
    {
        bail!("-S {h}: worktrees on another host are not supported yet; this host is {host}");
    }
    let ticket = opts
        .ticket
        .as_deref()
        .map(TicketId::new)
        .transpose()
        .context("--ticket")?;
    let explicit = opts
        .branch
        .as_deref()
        .map(branch_name)
        .transpose()
        .context("--branch")?;
    let path_tpl = &config.worktree.path;
    let default_tpl: BranchTemplate = DEFAULT_BRANCH_TEMPLATE
        .parse()
        .context("the default branch template")?;
    let branch_tpl = config.worktree.branch.as_ref().unwrap_or(&default_tpl);
    if explicit.is_none() && branch_tpl.as_str().contains("{branch}") {
        bail!("worktree.branch `{branch_tpl}` uses {{branch}}, which it is meant to make");
    }
    if ticket.is_none() {
        if path_tpl.has_ticket() {
            bail!("worktree.path `{path_tpl}` uses {{ticket}}: pass --ticket ID");
        }
        if explicit.is_none() && branch_tpl.has_ticket() {
            bail!("worktree.branch `{branch_tpl}` uses {{ticket}}: pass --ticket ID or --branch");
        }
    }
    let ticket_str = ticket.as_ref().map_or("", TicketId::as_str);
    let home = dirs::home_dir().unwrap_or_default();

    // 1. Plan, reading only. The records are read only if the database exists, so
    // a dry run never creates it.
    let recorded: Vec<tde_store::Worktree> = {
        let db = tde_store::state_dir()?.join(tde_store::worktree::DB_FILE);
        if db.try_exists().unwrap_or(false) {
            WorktreeStore::open(&db)
                .context("worktree database")?
                .list(None)?
        } else {
            Vec::new()
        }
    };
    let mut plans: Vec<Plan> = Vec::new();
    for repo in repos {
        let list = git::worktree_list(runner, repo)
            .with_context(|| format!("{}: not a git repository", repo.display()))?;
        let main = list
            .first()
            .map(|w| w.path.clone())
            .with_context(|| format!("{}: git lists no worktrees", repo.display()))?;
        let name =
            git::repo_name(&main).with_context(|| format!("{}: no repo name", main.display()))?;
        if plans.iter().any(|p| p.main == main) {
            bail!("{name}: named twice");
        }
        let origin = git_ok(runner, &main, &["remote", "get-url", "origin"])?;
        let default = if opts.base.is_none() {
            if !origin {
                bail!("{name}: no `origin` remote to branch from: pass --base REF");
            }
            let (d, from) = default_branch(runner, &main)?.with_context(|| {
                format!("{name}: cannot tell origin's default branch: pass --base REF")
            })?;
            if from == DefaultFrom::Local {
                eprintln!(
                    "tde worktree new: {name}: origin did not answer; using the local \
                     origin/HEAD ({d}), which may be stale"
                );
            }
            Some(d)
        } else {
            None
        };
        let base = opts
            .base
            .clone()
            .unwrap_or_else(|| format!("origin/{}", default.as_deref().unwrap_or_default()));
        let vars = Vars {
            feature,
            repo: &name,
            branch: "",
            host: &host,
            ticket: ticket_str,
        };
        let branch = match &explicit {
            Some(b) => b.clone(),
            None => branch_tpl
                .render(&vars)
                .with_context(|| format!("{name}: worktree.branch `{branch_tpl}`"))?,
        };
        let path = path_tpl
            .render(
                &Vars {
                    branch: &branch,
                    ..vars
                },
                &home,
            )
            .with_context(|| format!("{name}: worktree.path `{path_tpl}`"))?;
        if path
            .try_exists()
            .with_context(|| format!("{}", path.display()))?
        {
            bail!("{name}: {} already exists", path.display());
        }
        if let Some(w) = recorded.iter().find(|w| w.host == host && w.path == path) {
            bail!(
                "{name}: {} is still recorded as {}/{}: `tde worktree repair --forget {}` \
                 forgets the old record",
                path.display(),
                w.feature,
                w.repo,
                path.display()
            );
        }
        if plans.iter().any(|p| p.path == path) {
            bail!(
                "{name}: {} is also where another repo's worktree goes: add {{repo}} to worktree.path",
                path.display()
            );
        }
        let reff = format!("refs/heads/{branch}");
        if git_ok(runner, &main, &["rev-parse", "--verify", "--quiet", &reff])? {
            bail!(
                "{name}: branch `{branch}` already exists: pick another with --branch, or \
                 `tde worktree adopt` a worktree that has it"
            );
        }
        let spice = git_ok(
            runner,
            &main,
            &["rev-parse", "--verify", "--quiet", "refs/spice/data"],
        )?;
        let spice_base = spice.then(|| {
            default
                .clone()
                .unwrap_or_else(|| base.strip_prefix("origin/").unwrap_or(&base).to_owned())
        });
        plans.push(Plan {
            repo: name,
            main,
            origin,
            default: default.clone(),
            base,
            spice_base,
            branch,
            path,
        });
    }

    let show_path = |p: &Path| crate::worktree::tilde(p, &home);
    if opts.dry_run {
        for p in &plans {
            let main = utf8(&p.main)?;
            let path = utf8(&p.path)?;
            let _ = writeln!(
                out,
                "would create  {feature}/{}  {}  (branch {} from {})",
                p.repo,
                show_path(&p.path),
                p.branch,
                p.base
            );
            if p.origin {
                let refspec = fetch_refspec(p);
                let mut args = vec!["-C", main];
                args.extend(fetch_args(refspec.as_deref()));
                let _ = writeln!(out, "  {}", shown("git", &args));
            }
            let _ = writeln!(
                out,
                "  {}",
                shown(
                    "git",
                    &[
                        "-C",
                        main,
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{}^{{commit}}", p.base)
                    ]
                )
            );
            let _ = writeln!(out, "  {}", shown("git", &add_args(main, p, path)));
            if let Some(b) = &p.spice_base {
                let _ = writeln!(out, "  {}", shown("git-spice", &spice_args(path, p, b)));
            }
            let _ = writeln!(
                out,
                "  record {feature}/{} in the worktree database",
                p.repo
            );
        }
        return Ok(plans
            .into_iter()
            .map(|p| Made {
                repo: p.repo,
                path: p.path,
                branch: p.branch,
            })
            .collect());
    }

    let store = WorktreeStore::open_default().context("worktree database")?;

    // 2. Fetch every repo and check every base, before any worktree is made.
    for p in &plans {
        if p.origin {
            fetch(runner, p)?;
        }
        let commit = format!("{}^{{commit}}", p.base);
        if !git_ok(
            runner,
            &p.main,
            &["rev-parse", "--verify", "--quiet", &commit],
        )? {
            bail!("{}: base `{}` is not a commit", p.repo, p.base);
        }
    }

    // 3. Make, track, record.
    let mut made = Vec::new();
    for p in plans {
        let main = utf8(&p.main)?;
        let path = utf8(&p.path)?;
        git_out(runner, &p.main, &add_args(main, &p, path)[2..])
            .with_context(|| format!("{}: git worktree add", p.repo))?;
        let rec = NewWorktree {
            feature: feature.to_owned(),
            repo: p.repo.clone(),
            host: host.clone(),
            path: p.path.clone(),
            repo_path: Some(p.main.clone()),
            branch: Some(p.branch.clone()),
            base: Some(p.base.clone()),
            work_item: ticket.as_ref().map(|t| t.as_str().to_owned()),
            created: unix_now(),
            origin: Origin::Tde,
        };
        let id = match record(&store, &rec) {
            Ok(id) => id,
            Err(e) => {
                let _ = writeln!(
                    out,
                    "made but not recorded  {feature}/{}  {}",
                    p.repo,
                    show_path(&p.path)
                );
                return Err(e);
            }
        };
        let _ = writeln!(
            out,
            "created  {feature}/{}  {}  (branch {} from {})",
            p.repo,
            show_path(&p.path),
            p.branch,
            p.base
        );
        if let Some(b) = &p.spice_base {
            let (state, detail) = match runner.stdout("git-spice", &spice_args(path, &p, b)) {
                Ok(_) => (StepState::Done, None),
                Err(AdapterError::Spawn { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    (
                        StepState::Skipped,
                        Some("git-spice is not installed".to_owned()),
                    )
                }
                Err(e) => (StepState::Failed, Some(e.to_string())),
            };
            if let Some(d) = &detail {
                eprintln!(
                    "tde worktree new: {feature}/{}: branch not tracked by git-spice: {d}",
                    p.repo
                );
            }
            store.set_step(id, SPICE_STEP, state, detail.as_deref(), unix_now())?;
        }
        made.push(Made {
            repo: p.repo,
            path: p.path,
            branch: p.branch,
        });
    }
    Ok(made)
}

/// `+refs/heads/<default>:refs/remotes/origin/<default>` when the base is origin's
/// default branch.
fn fetch_refspec(p: &Plan) -> Option<String> {
    p.default
        .as_ref()
        .map(|d| format!("+refs/heads/{d}:refs/remotes/origin/{d}"))
}

/// `fetch --quiet origin [refspec]`.
fn fetch_args(refspec: Option<&str>) -> Vec<&str> {
    let mut a = vec!["fetch", "--quiet", "origin"];
    a.extend(refspec);
    a
}

/// `-C <main> worktree add --no-track -b <branch> <path> <base>`. No upstream: the
/// branch is new, and tracking the base would push to it.
fn add_args<'a>(main: &'a str, p: &'a Plan, path: &'a str) -> Vec<&'a str> {
    vec![
        "-C",
        main,
        "worktree",
        "add",
        "--quiet",
        "--no-track",
        "-b",
        &p.branch,
        path,
        &p.base,
    ]
}

fn spice_args<'a>(path: &'a str, p: &'a Plan, base: &'a str) -> Vec<&'a str> {
    vec![
        "-C",
        path,
        "branch",
        "track",
        &p.branch,
        "--base",
        base,
        "--no-prompt",
    ]
}

/// The deepest directory that holds every path.
pub fn common_dir(paths: &[&Path]) -> Option<PathBuf> {
    let (first, rest) = paths.split_first()?;
    let mut dir = first.to_path_buf();
    for p in rest {
        while !p.starts_with(&dir) {
            if !dir.pop() {
                return None;
            }
        }
    }
    Some(dir)
}

/// The directory `tde cd <feature> [repo]` goes to: the repo's worktree, or the
/// directory holding all of the feature's worktrees on this host.
pub fn feature_dir(
    store: &WorktreeStore,
    host: &str,
    feature: &str,
    repo: Option<&str>,
) -> Result<PathBuf> {
    let all = store.list(Some(feature))?;
    let here: Vec<_> = all.iter().filter(|w| w.host == host).collect();
    if here.is_empty() {
        if let Some(w) = all.first() {
            bail!("feature {feature} has worktrees only on {}", w.host);
        }
        bail!("no worktrees recorded for feature {feature}: `tde worktree ls` lists them");
    }
    if let Some(r) = repo {
        return here
            .iter()
            .find(|w| w.repo == r)
            .map(|w| w.path.clone())
            .with_context(|| {
                let repos: Vec<&str> = here.iter().map(|w| w.repo.as_str()).collect();
                format!(
                    "feature {feature} has no worktree of {r}: it has {}",
                    repos.join(", ")
                )
            });
    }
    let paths: Vec<&Path> = here.iter().map(|w| w.path.as_path()).collect();
    if let [one] = paths.as_slice() {
        return Ok(one.to_path_buf());
    }
    common_dir(&paths)
        .with_context(|| format!("feature {feature}: its worktrees share no directory"))
}

/// `tde cd`: print the path, for the shell function from `tde shell init` to `cd` to.
pub fn cd(args: &CdArgs) -> Result<ExitCode> {
    let store = WorktreeStore::open_default().context("worktree database")?;
    let host = LocalHost::new(SystemRunner, Profile::Personal)
        .host_id()?
        .to_string();
    let dir = feature_dir(&store, &host, &args.feature, args.repo.as_deref())?;
    emit(&format!("{}\n", dir.display()))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ls_remote_names_the_default_branch() {
        let out = "ref: refs/heads/trunk\tHEAD\n1111111111111111111111111111111111111111\tHEAD\n";
        assert_eq!(parse_ls_remote_head(out).as_deref(), Some("trunk"));
        assert_eq!(parse_ls_remote_head("1111\tHEAD\n"), None);
        assert_eq!(
            parse_ls_remote_head("ref: refs/heads/main\trefs/heads/x\n"),
            None
        );
    }

    #[test]
    fn shown_quotes_only_what_needs_it() {
        assert_eq!(
            shown("git", &["-C", "/path/to/my repo", "fetch", "it's"]),
            r"git -C '/path/to/my repo' fetch 'it'\''s'"
        );
        assert_eq!(shown("git", &["status"]), "git status");
    }

    #[test]
    fn common_dir_is_the_deepest_shared_directory() {
        let a = Path::new("/w/big-change/api");
        let b = Path::new("/w/big-change/web");
        assert_eq!(common_dir(&[a, b]), Some(PathBuf::from("/w/big-change")));
        assert_eq!(common_dir(&[a]), Some(PathBuf::from(a)));
        let c = Path::new("/w/big-changes/x");
        assert_eq!(common_dir(&[a, c]), Some(PathBuf::from("/w")));
    }

    #[test]
    fn features_are_directory_names() {
        assert!(check_feature("big-change").is_ok());
        for bad in ["..", ".", "", "-rf", "my feature", "a/b", ".hidden"] {
            assert!(check_feature(bad).is_err(), "{bad}");
        }
    }

    /// A command line and the environment variables it was given.
    type Call = (String, Vec<(String, String)>);

    /// Records every call with its environment; answers every command with `out`.
    struct Recorder {
        calls: std::cell::RefCell<Vec<Call>>,
        out: tde_adapters::CommandOutput,
    }

    impl Recorder {
        fn new(out: tde_adapters::CommandOutput) -> Self {
            Self {
                calls: std::cell::RefCell::default(),
                out,
            }
        }
    }

    impl Runner for Recorder {
        fn run(
            &self,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<tde_adapters::CommandOutput> {
            self.run_env(program, args, &[])
        }

        fn run_env(
            &self,
            program: &str,
            args: &[&str],
            env: &[(&str, &str)],
        ) -> std::io::Result<tde_adapters::CommandOutput> {
            self.calls.borrow_mut().push((
                format!("{program} {}", args.join(" ")),
                env.iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            ));
            Ok(self.out.clone())
        }

        fn read(&self, _: &str) -> std::io::Result<String> {
            Err(std::io::ErrorKind::NotFound.into())
        }
    }

    fn no_prompt(env: &[(String, String)]) -> bool {
        env.iter()
            .any(|(k, v)| k == "GIT_TERMINAL_PROMPT" && v == "0")
    }

    #[test]
    fn remote_calls_never_prompt_for_credentials() {
        let r = Recorder::new(tde_adapters::CommandOutput::ok(
            "ref: refs/heads/trunk\tHEAD\n",
        ));
        let d = default_branch(&r, Path::new("/path/to/api")).expect("default");
        assert_eq!(d, Some(("trunk".to_owned(), DefaultFrom::Remote)));
        let plan = Plan {
            repo: "api".to_owned(),
            main: PathBuf::from("/path/to/api"),
            origin: true,
            default: Some("trunk".to_owned()),
            base: "origin/trunk".to_owned(),
            spice_base: None,
            branch: "big-change".to_owned(),
            path: PathBuf::from("/path/to/worktrees/big-change/api"),
        };
        fetch(&r, &plan).expect("fetch");
        let calls = r.calls.borrow();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(
            calls[0].0.contains("ls-remote --symref origin HEAD"),
            "{calls:?}"
        );
        assert!(
            calls[1]
                .0
                .ends_with("fetch --quiet origin +refs/heads/trunk:refs/remotes/origin/trunk"),
            "{calls:?}"
        );
        assert!(calls.iter().all(|(_, env)| no_prompt(env)), "{calls:?}");
    }

    #[test]
    fn a_record_made_meanwhile_is_an_error_and_is_left_alone() {
        let dir = std::env::temp_dir()
            .join(format!("tde-cli-worktree-new-{}", std::process::id()))
            .join("race");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let store = WorktreeStore::open(&dir.join("tde.db")).expect("store");
        let rec = |branch: &str| NewWorktree {
            feature: "fa".to_owned(),
            repo: "api".to_owned(),
            host: "my-host".to_owned(),
            path: PathBuf::from("/path/to/worktrees/fa/api"),
            repo_path: None,
            branch: Some(branch.to_owned()),
            base: Some("origin/master".to_owned()),
            work_item: None,
            created: 0,
            origin: Origin::Tde,
        };
        // Another tde records the path between the plan and the insert.
        let theirs = record(&store, &rec("theirs")).expect("first insert");
        let err = record(&store, &rec("ours")).expect_err("second insert");
        assert!(err.to_string().contains("recorded meanwhile"), "{err}");
        assert!(err.to_string().contains("repair --forget"), "{err}");
        let kept = store.get(theirs).expect("get").expect("record");
        assert_eq!(kept.branch.as_deref(), Some("theirs"));
        assert_eq!(store.list(None).expect("list").len(), 1);
    }
}
