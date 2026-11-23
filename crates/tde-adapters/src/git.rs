//! Git, read through `git` subprocesses: the worktrees of a repo and the state of
//! one worktree. Read-only: every call passes `--no-optional-locks`, so even
//! `git status` never refreshes (writes) the index.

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
}
