//! Git, read through `git` subprocesses: the worktrees of a repo and the state of
//! one worktree. Read-only: every call passes `--no-optional-locks`, so even
//! `git status` never refreshes (writes) the index.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{AdapterError, Runner};

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitWorktree {
    /// Its directory.
    pub path: PathBuf,
    /// The commit checked out, `None` for a bare entry.
    pub head: Option<String>,
    /// The branch checked out, without `refs/heads/`. `None` when detached or bare.
    pub branch: Option<String>,
    /// The bare repository entry (no working tree).
    pub bare: bool,
    /// `git worktree lock`ed.
    pub locked: bool,
    /// Git would prune it: its directory is gone.
    pub prunable: bool,
}

/// Parse `git worktree list --porcelain`. The first entry is the main worktree (or
/// the bare repository).
pub fn parse_worktree_list(out: &str) -> Vec<GitWorktree> {
    let mut list = Vec::new();
    let mut cur: Option<GitWorktree> = None;
    for line in out.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "worktree" => {
                list.extend(cur.take());
                cur = Some(GitWorktree {
                    path: PathBuf::from(value),
                    ..GitWorktree::default()
                });
            }
            _ => {
                let Some(w) = cur.as_mut() else { continue };
                match key {
                    "HEAD" => w.head = Some(value.to_owned()),
                    "branch" => {
                        w.branch = Some(
                            value
                                .strip_prefix("refs/heads/")
                                .unwrap_or(value)
                                .to_owned(),
                        );
                    }
                    "bare" => w.bare = true,
                    "locked" => w.locked = true,
                    "prunable" => w.prunable = true,
                    _ => {}
                }
            }
        }
    }
    list.extend(cur);
    list
}

/// The state of one worktree, from `git status --porcelain=v2 --branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    /// The branch checked out, `None` when detached.
    pub branch: Option<String>,
    /// The upstream branch, when one is set.
    pub upstream: Option<String>,
    /// Whether the upstream branch exists. `false` when it was deleted (`[gone]`).
    pub upstream_exists: bool,
    /// Commits on the branch that the upstream does not have.
    pub ahead: u32,
    /// Commits on the upstream that the branch does not have.
    pub behind: u32,
    /// Changed, staged, conflicted or untracked files.
    pub changes: u32,
}

impl GitState {
    /// Uncommitted changes, untracked files included.
    pub fn dirty(&self) -> bool {
        self.changes > 0
    }

    /// Every commit is on the upstream: one is set, it exists, and nothing is ahead.
    pub fn pushed(&self) -> bool {
        self.upstream.is_some() && self.upstream_exists && self.ahead == 0
    }
}

/// Parse `git status --porcelain=v2 --branch`.
pub fn parse_status(out: &str) -> GitState {
    let mut s = GitState::default();
    for line in out.lines() {
        if let Some(h) = line.strip_prefix("# ") {
            let (key, value) = h.split_once(' ').unwrap_or((h, ""));
            match key {
                "branch.head" if value != "(detached)" => s.branch = Some(value.to_owned()),
                "branch.upstream" => s.upstream = Some(value.to_owned()),
                "branch.ab" => {
                    s.upstream_exists = true;
                    for part in value.split_whitespace() {
                        if let Some(n) = part.strip_prefix('+') {
                            s.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            s.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
        } else if !line.is_empty() && !line.starts_with('!') {
            s.changes += 1;
        }
    }
    s
}

fn utf8(path: &Path) -> Result<&str, AdapterError> {
    path.to_str().ok_or_else(|| AdapterError::Parse {
        adapter: "git".to_owned(),
        message: format!("{}: not a UTF-8 path", path.display()),
    })
}

/// The worktrees of the repo that `path` is in (any of its worktrees will do).
pub fn worktree_list(runner: &dyn Runner, path: &Path) -> Result<Vec<GitWorktree>, AdapterError> {
    let out = runner.stdout(
        "git",
        &[
            "-C",
            utf8(path)?,
            "--no-optional-locks",
            "worktree",
            "list",
            "--porcelain",
        ],
    )?;
    Ok(parse_worktree_list(&out))
}

/// The state of the worktree at `path`.
pub fn status(runner: &dyn Runner, path: &Path) -> Result<GitState, AdapterError> {
    let out = runner.stdout(
        "git",
        &[
            "-C",
            utf8(path)?,
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
        ],
    )?;
    Ok(parse_status(&out))
}

/// The top directory of the worktree that `path` is in.
pub fn toplevel(runner: &dyn Runner, path: &Path) -> Result<PathBuf, AdapterError> {
    let out = runner.stdout(
        "git",
        &[
            "-C",
            utf8(path)?,
            "--no-optional-locks",
            "rev-parse",
            "--show-toplevel",
        ],
    )?;
    Ok(PathBuf::from(out.trim_end_matches(['\n', '\r'])))
}

/// The repo name of a main worktree or bare repository: its directory name, without
/// a `.git` suffix (`api.git` is `api`).
pub fn repo_name(main: &Path) -> Option<String> {
    let name = main.file_name()?.to_str()?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Where a branch sits in its git-spice stack: the `2` and `3` of `stack 2/3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackPos {
    /// Its place above trunk, from 1.
    pub at: usize,
    /// How many branches the stack has, trunk not counted: this branch's place plus
    /// the longest line of branches stacked on it.
    pub of: usize,
}

/// What git-spice knows about the branch checked out: its stack position and its
/// change request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spice {
    /// Its place in the stack; `None` on trunk.
    pub stack: Option<StackPos>,
    /// Its change request's id as git-spice records it: `!36` (GitLab) or `#12`
    /// (GitHub).
    pub change: Option<String>,
}

/// What git-spice knows about the branch checked out at `path`, for the status bar.
/// `None` when the repo has no git-spice state, git-spice is missing or fails, the
/// branch is untracked, or the output does not parse.
///
/// Read-only: `git-spice log` initializes a repo that has no state yet, so it runs
/// only once `refs/spice/data` exists. It runs two commands: give it a
/// [`crate::BoundedRunner::within`] one budget, so a slow git or git-spice cannot
/// hold up the bar.
pub fn spice(runner: &dyn Runner, path: &Path) -> Option<Spice> {
    let dir = utf8(path).ok()?;
    runner
        .stdout(
            "git",
            &[
                "-C",
                dir,
                "--no-optional-locks",
                "rev-parse",
                "--verify",
                "--quiet",
                "refs/spice/data",
            ],
        )
        .ok()?;
    spice_log(runner, path).ok()?
}

/// What [`spice`]'s answer for the checkout at `path` depends on: the commit of
/// `refs/spice/data` (where git-spice keeps its stacks and change ids) and the ref
/// `HEAD` names. While it is the same, so is git-spice's answer, and a caller may
/// keep it instead of running git-spice again. One `git` run; `None` when the repo
/// has no git-spice state, or git fails.
pub fn spice_state(runner: &dyn Runner, path: &Path) -> Option<String> {
    let dir = utf8(path).ok()?;
    runner
        .stdout(
            "git",
            &[
                "-C",
                dir,
                "--no-optional-locks",
                "rev-parse",
                "refs/spice/data",
                "--symbolic-full-name",
                "HEAD",
                "--",
            ],
        )
        .ok()
}

/// `git-spice log short` for the checkout at `path`, parsed ([`parse_spice_log`]).
/// `Err` when git-spice could not run or failed, so a caller can tell that from an
/// answer. Runs git-spice unconditionally: call it only where [`spice_state`] found
/// git-spice's state, since `git-spice log` initializes a repo that has none.
pub fn spice_log(runner: &dyn Runner, path: &Path) -> Result<Option<Spice>, AdapterError> {
    let dir = utf8(path)?;
    let out = runner.stdout(
        "git-spice",
        &[
            "-C",
            dir,
            "--no-prompt",
            "log",
            "short",
            "--json",
            "--no-cr-status",
            "--no-cr-comments",
        ],
    )?;
    Ok(parse_spice_log(&out))
}

#[derive(Deserialize)]
struct SpiceRef {
    name: String,
}

#[derive(Deserialize)]
struct SpiceChange {
    id: String,
}

#[derive(Deserialize)]
struct SpiceBranch {
    name: String,
    #[serde(default)]
    current: bool,
    down: Option<SpiceRef>,
    #[serde(default)]
    ups: Vec<SpiceRef>,
    change: Option<SpiceChange>,
}

/// The longest line of branches stacked on `b`, at most `left` deep.
fn above(branches: &HashMap<String, SpiceBranch>, b: &SpiceBranch, left: usize) -> usize {
    if left == 0 {
        return 0;
    }
    b.ups
        .iter()
        .filter_map(|u| branches.get(&u.name))
        .map(|u| 1 + above(branches, u, left - 1))
        .max()
        .unwrap_or(0)
}

/// The current branch in `git-spice log short --json` output: one JSON object per
/// line, in no set order. Trunk is the branch with nothing below. `None` when no
/// branch is current or the output does not parse.
pub fn parse_spice_log(out: &str) -> Option<Spice> {
    let branches: HashMap<String, SpiceBranch> = out
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str::<SpiceBranch>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?
        .into_iter()
        .map(|b| (b.name.clone(), b))
        .collect();
    let current = branches.values().find(|b| b.current)?;
    let change = current
        .change
        .as_ref()
        .map(|c| c.id.trim().to_owned())
        .filter(|id| !id.is_empty());
    // A cycle or a broken chain is not a stack: the walk gives up past every branch.
    let limit = branches.len();
    let mut at = 0;
    let mut b = current;
    let mut stack = None;
    loop {
        let Some(down) = &b.down else {
            if at > 0 {
                stack = Some(StackPos {
                    at,
                    of: at + above(&branches, current, limit),
                });
            }
            break;
        };
        at += 1;
        if at > limit {
            break;
        }
        // A base that is not listed is trunk (or outside the stack shown).
        match branches.get(&down.name) {
            Some(next) => b = next,
            None => {
                stack = Some(StackPos {
                    at,
                    of: at + above(&branches, current, limit),
                });
                break;
            }
        }
    }
    Some(Spice { stack, change })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const LIST: &str = "\
worktree /path/to/api
HEAD 1111111111111111111111111111111111111111
branch refs/heads/master

worktree /path/to/worktrees/big-change/api
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/big-change
locked

worktree /path/to/worktrees/spike/api
HEAD 3333333333333333333333333333333333333333
detached
prunable gitdir file points to non-existent location
";

    #[test]
    fn worktree_list_parses_every_entry() {
        let list = parse_worktree_list(LIST);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].path, PathBuf::from("/path/to/api"));
        assert_eq!(list[0].branch.as_deref(), Some("master"));
        assert_eq!(list[1].branch.as_deref(), Some("feat/big-change"));
        assert!(list[1].locked);
        assert_eq!(list[2].branch, None);
        assert!(list[2].prunable);
        assert!(!list[2].locked);
    }

    #[test]
    fn a_bare_repo_entry_has_no_head() {
        let list = parse_worktree_list(
            "worktree /path/to/api.git\nbare\n\nworktree /path/to/w/f/api\nHEAD abc\nbranch refs/heads/f\n",
        );
        assert!(list[0].bare);
        assert_eq!(list[0].head, None);
        assert_eq!(repo_name(&list[0].path).as_deref(), Some("api"));
        assert_eq!(list[1].branch.as_deref(), Some("f"));
    }

    #[test]
    fn status_reads_branch_upstream_and_changes() {
        let s = parse_status(
            "# branch.oid 1111111111111111111111111111111111111111
# branch.head feat/x
# branch.upstream origin/feat/x
# branch.ab +2 -1
1 .M N... 100644 100644 100644 aaaa bbbb src/lib.rs
? notes.txt
",
        );
        assert_eq!(s.branch.as_deref(), Some("feat/x"));
        assert_eq!(s.upstream.as_deref(), Some("origin/feat/x"));
        assert_eq!((s.ahead, s.behind, s.changes), (2, 1, 2));
        assert!(s.dirty());
        assert!(!s.pushed(), "two commits ahead");
    }

    #[test]
    fn clean_and_even_with_its_upstream_is_pushed() {
        let s = parse_status(
            "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +0 -3\n",
        );
        assert!(!s.dirty());
        assert!(s.pushed(), "behind is still pushed");
    }

    #[test]
    fn no_upstream_or_a_gone_one_is_not_pushed() {
        let none = parse_status("# branch.oid abc\n# branch.head main\n");
        assert!(!none.pushed());
        let gone =
            parse_status("# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n");
        assert!(!gone.upstream_exists);
        assert!(!gone.pushed());
        let detached = parse_status("# branch.oid abc\n# branch.head (detached)\n");
        assert_eq!(detached.branch, None);
    }

    #[test]
    fn commands_are_read_only() {
        let runner = FixtureRunner::new()
            .with(
                "git -C /path/to/api --no-optional-locks worktree list --porcelain",
                CommandOutput::ok(LIST),
            )
            .with(
                "git -C /path/to/api --no-optional-locks status --porcelain=v2 --branch",
                CommandOutput::ok("# branch.head master\n"),
            );
        assert_eq!(
            worktree_list(&runner, Path::new("/path/to/api"))
                .map(|l| l.len())
                .ok(),
            Some(3)
        );
        assert_eq!(
            status(&runner, Path::new("/path/to/api"))
                .ok()
                .and_then(|s| s.branch),
            Some("master".to_owned())
        );
    }

    #[test]
    fn spice_log_gives_the_current_branchs_place_in_its_stack() {
        let out = r#"{"name":"main","ups":[{"name":"a"}]}
{"name":"b","current":true,"down":{"name":"a"},"ups":[{"name":"c"}]}
{"name":"a","down":{"name":"main"},"ups":[{"name":"b"}]}
{"name":"c","down":{"name":"b"}}
"#;
        assert_eq!(
            parse_spice_log(out).and_then(|s| s.stack),
            Some(StackPos { at: 2, of: 3 })
        );
    }

    #[test]
    fn spice_log_on_trunk_or_garbage_has_no_position() {
        let trunk = r#"{"name":"main","current":true,"ups":[{"name":"a"}]}
{"name":"a","down":{"name":"main"}}"#;
        assert_eq!(parse_spice_log(trunk), Some(Spice::default()));
        assert_eq!(parse_spice_log("not json"), None);
        assert_eq!(parse_spice_log(""), None);
        // A cycle never loops.
        let cycle = r#"{"name":"a","current":true,"down":{"name":"b"},"ups":[{"name":"b"}]}
{"name":"b","down":{"name":"a"},"ups":[{"name":"a"}]}"#;
        assert_eq!(parse_spice_log(cycle).and_then(|s| s.stack), None);
    }

    #[test]
    fn spice_stack_never_runs_git_spice_in_a_repo_without_its_state() {
        // Only the rev-parse is answered: running git-spice would fail to start, and
        // with no state it must not even be tried (it would initialize the repo).
        let runner = FixtureRunner::new().with(
            "git -C /path/to/api --no-optional-locks rev-parse --verify --quiet refs/spice/data",
            CommandOutput::failed(1, ""),
        );
        assert_eq!(spice(&runner, Path::new("/path/to/api")), None);
        let runner = FixtureRunner::new()
            .with(
                "git -C /path/to/api --no-optional-locks rev-parse --verify --quiet refs/spice/data",
                CommandOutput::ok("0123abcd\n"),
            )
            .with(
                "git-spice -C /path/to/api --no-prompt log short --json --no-cr-status --no-cr-comments",
                CommandOutput::ok(
                    "{\"name\":\"main\"}\n{\"name\":\"x\",\"current\":true,\"down\":{\"name\":\"main\"},\"change\":{\"id\":\"!36\",\"url\":\"https://gitlab.example.com/a/b/-/merge_requests/36\"}}\n",
                ),
            );
        assert_eq!(
            spice(&runner, Path::new("/path/to/api")),
            Some(Spice {
                stack: Some(StackPos { at: 1, of: 1 }),
                change: Some("!36".to_owned()),
            })
        );
    }
}
