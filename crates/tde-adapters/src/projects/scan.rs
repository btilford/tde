//! Finding repos under a root: git and jj, down to a depth, skipping an ignore list.

use std::io;
use std::path::{Path, PathBuf};

use tde_core::{Vcs, projects::ignored};

use crate::Runner;
use crate::runner::DirEntry;

/// A directory that is a repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its path.
    pub path: PathBuf,
    /// What it is.
    pub detected: Detected,
}

/// How a directory is a repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    /// The system that reports on it: jj when there is a `.jj` (also a colocated
    /// repo, where the git half is only the store), else git.
    pub vcs: Vcs,
    /// `.git` is a directory, so the repo's own config is in it. A file is a linked
    /// worktree or a submodule.
    pub git_dir: bool,
}

/// Whether a listing is a repo's top directory.
pub fn detect(entries: &[DirEntry]) -> Option<Detected> {
    let git = entries.iter().find(|e| e.name == ".git");
    let jj = entries.iter().any(|e| e.name == ".jj" && e.dir);
    match (git, jj) {
        (g, true) => Some(Detected {
            vcs: Vcs::Jj,
            git_dir: g.is_some_and(|g| g.dir),
        }),
        (Some(g), false) => Some(Detected {
            vcs: Vcs::Git,
            git_dir: g.dir,
        }),
        (None, false) => None,
    }
}

/// Every repo at or below `root`, at most `depth` levels down: `0` is `root` itself,
/// `1` its children. A repo is not searched inside, so a repo's own submodules and
/// vendored checkouts do not appear. Hidden directories, `node_modules`, `target`
/// and `ignore` are not entered, and neither is a symbolic link. Sorted by path.
///
/// `Err` only when `root` cannot be read; an unreadable directory further down is
/// skipped.
pub fn scan(
    runner: &dyn Runner,
    root: &Path,
    depth: u32,
    ignore: &[String],
) -> io::Result<Vec<Found>> {
    let top = list(runner, root)?;
    let mut out = Vec::new();
    walk(runner, root, top, 0, depth, ignore, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn list(runner: &dyn Runner, dir: &Path) -> io::Result<Vec<DirEntry>> {
    let Some(dir) = dir.to_str() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a UTF-8 path",
        ));
    };
    runner.list_dir(dir)
}

fn walk(
    runner: &dyn Runner,
    dir: &Path,
    entries: Vec<DirEntry>,
    level: u32,
    depth: u32,
    ignore: &[String],
    out: &mut Vec<Found>,
) {
    if let Some(detected) = detect(&entries) {
        out.push(Found {
            path: dir.to_owned(),
            detected,
        });
        return;
    }
    if level >= depth {
        return;
    }
    let mut names: Vec<&str> = entries
        .iter()
        .filter(|e| e.dir && !ignored(&e.name, ignore))
        .map(|e| e.name.as_str())
        .collect();
    names.sort_unstable();
    for name in names {
        let child = dir.join(name);
        if let Ok(list) = list(runner, &child) {
            walk(runner, &child, list, level + 1, depth, ignore, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FixtureRunner;

    fn tree() -> FixtureRunner {
        FixtureRunner::new()
            .with_dir(
                "/path/to/src",
                &[
                    "api/",
                    "web/",
                    "misc/",
                    "notes.txt",
                    "node_modules/",
                    ".cache/",
                    "old-1/",
                ],
            )
            .with_dir("/path/to/src/api", &[".git/", "src/", "vendor/"])
            .with_dir("/path/to/src/web", &[".jj/", ".git/", "app/"])
            .with_dir("/path/to/src/misc", &["tools/", "readme.md"])
            .with_dir("/path/to/src/misc/tools", &["lint/"])
            .with_dir("/path/to/src/misc/tools/lint", &[".git"])
            .with_dir("/path/to/src/old-1", &[".git/"])
            .with_dir("/path/to/src/node_modules", &["dep/"])
            .with_dir("/path/to/src/node_modules/dep", &[".git/"])
            .with_dir("/path/to/src/.cache", &["x/"])
            .with_dir("/path/to/src/.cache/x", &[".git/"])
    }

    fn paths(f: &[Found]) -> Vec<&str> {
        f.iter().map(|f| f.path.to_str().expect("utf8")).collect()
    }

    #[test]
    fn finds_git_and_jj_repos_and_does_not_search_inside_them() {
        let found = scan(&tree(), Path::new("/path/to/src"), 3, &[]).expect("scan");
        assert_eq!(
            paths(&found),
            [
                "/path/to/src/api",
                "/path/to/src/misc/tools/lint",
                "/path/to/src/old-1",
                "/path/to/src/web",
            ]
        );
        let web = found.iter().find(|f| f.path.ends_with("web")).expect("web");
        assert_eq!(web.detected.vcs, Vcs::Jj, "colocated reports as jj");
        assert!(web.detected.git_dir);
        let lint = found
            .iter()
            .find(|f| f.path.ends_with("lint"))
            .expect("lint");
        assert_eq!(lint.detected.vcs, Vcs::Git);
        assert!(
            !lint.detected.git_dir,
            ".git as a file is a linked worktree"
        );
    }

    #[test]
    fn depth_limits_how_far_down_it_looks() {
        let at = |d| scan(&tree(), Path::new("/path/to/src"), d, &[]).expect("scan");
        assert!(at(0).is_empty(), "the root itself is no repo");
        assert_eq!(paths(&at(1)).len(), 3, "api, old-1, web");
        assert_eq!(paths(&at(2)).len(), 3, "lint is three down");
        assert_eq!(paths(&at(3)).len(), 4);
    }

    #[test]
    fn ignore_list_hidden_and_built_ins_are_not_entered() {
        let found = scan(
            &tree(),
            Path::new("/path/to/src"),
            3,
            &["old-*".to_owned(), "misc".to_owned()],
        )
        .expect("scan");
        assert_eq!(paths(&found), ["/path/to/src/api", "/path/to/src/web"]);
    }

    #[test]
    fn a_root_that_is_itself_a_repo_is_one_project() {
        let r = FixtureRunner::new().with_dir("/path/to/api", &[".git/", "src/"]);
        let found = scan(&r, Path::new("/path/to/api"), 3, &[]).expect("scan");
        assert_eq!(paths(&found), ["/path/to/api"]);
    }

    #[test]
    fn an_unreadable_root_is_an_error_and_an_unreadable_child_is_skipped() {
        let missing = scan(&FixtureRunner::new(), Path::new("/path/to/none"), 3, &[]);
        assert!(missing.is_err());
        let r = FixtureRunner::new()
            .with_dir("/path/to/src", &["locked/", "api/"])
            .with_dir("/path/to/src/api", &[".git/"]);
        let found = scan(&r, Path::new("/path/to/src"), 3, &[]).expect("scan");
        assert_eq!(paths(&found), ["/path/to/src/api"]);
    }
}
