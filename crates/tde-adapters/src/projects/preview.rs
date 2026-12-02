//! The project preview: a VCS summary, then the head of the README.
//!
//! Read-only. git runs with `--no-optional-locks` ([`crate::git`]). jj runs with
//! `--ignore-working-copy`, so it never snapshots (writes) the repo; its changed
//! count is as of the last snapshot, which any jj command in that repo takes.

use std::path::Path;

use tde_core::{ProjectPreview, Vcs, VcsSummary};

use super::scan::detect;
use crate::{Runner, git};

/// How many README lines the preview takes.
pub const README_LINES: usize = 14;

/// The preview of the directory at `path`. Whatever cannot be read is left out: a
/// directory under no VCS and with no README has an empty preview.
pub fn preview(runner: &dyn Runner, path: &Path) -> ProjectPreview {
    let Some(dir) = path.to_str() else {
        return ProjectPreview::default();
    };
    let entries = runner.list_dir(dir).unwrap_or_default();
    let vcs = match detect(&entries).map(|d| d.vcs) {
        Some(Vcs::Jj) => jj_summary(runner, dir).or_else(|| git_summary(runner, path)),
        Some(Vcs::Git) => git_summary(runner, path),
        None => None,
    };
    let (readme_name, readme) = readme_head(runner, dir, &entries, README_LINES);
    ProjectPreview {
        vcs,
        readme,
        readme_name,
    }
}

fn git_summary(runner: &dyn Runner, path: &Path) -> Option<VcsSummary> {
    let s = git::status(runner, path).ok()?;
    Some(VcsSummary {
        vcs: Vcs::Git,
        ahead: s.upstream_exists.then_some(s.ahead),
        behind: s.upstream_exists.then_some(s.behind),
        branch: s.branch,
        changes: s.changes,
    })
}

fn jj_summary(runner: &dyn Runner, dir: &str) -> Option<VcsSummary> {
    let base = ["--no-pager", "--ignore-working-copy", "-R", dir];
    let with =
        |rest: &[&'static str]| -> Vec<&str> { base.iter().chain(rest.iter()).copied().collect() };
    let bookmarks = runner
        .stdout(
            "jj",
            &with(&[
                "log",
                "--no-graph",
                "-r",
                "latest(::@ & bookmarks())",
                "-T",
                r#"local_bookmarks.map(|b| b.name()).join(",") ++ "\n""#,
            ]),
        )
        .ok()?;
    let changed = runner.stdout("jj", &with(&["diff", "--summary"])).ok()?;
    let branch = bookmarks
        .lines()
        .next()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    Some(VcsSummary {
        vcs: Vcs::Jj,
        branch: branch.map(str::to_owned),
        ahead: None,
        behind: None,
        changes: u32::try_from(changed.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(u32::MAX),
    })
}

/// The README of a directory listing: `README.md` first, then any other file whose
/// name starts with `readme` (any case).
fn readme_name(entries: &[crate::DirEntry]) -> Option<&str> {
    let mut found: Vec<&str> = entries
        .iter()
        .filter(|e| !e.dir && e.name.to_ascii_lowercase().starts_with("readme"))
        .map(|e| e.name.as_str())
        .collect();
    found.sort_by_key(|n| {
        let lower = n.to_ascii_lowercase();
        (!lower.ends_with(".md"), lower)
    });
    found.first().copied()
}

fn readme_head(
    runner: &dyn Runner,
    dir: &str,
    entries: &[crate::DirEntry],
    n: usize,
) -> (Option<String>, Vec<String>) {
    let Some(name) = readme_name(entries) else {
        return (None, Vec::new());
    };
    let Ok(text) = runner.read(&format!("{}/{name}", dir.trim_end_matches('/'))) else {
        return (None, Vec::new());
    };
    let lines = text
        .lines()
        .map(|l| l.trim_end().replace('\t', "    "))
        .skip_while(String::is_empty)
        .take(n)
        .collect();
    (Some(name.to_owned()), lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const STATUS: &str = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -1\n1 .M N... 100644 100644 100644 a b src/lib.rs\n? notes.txt\n";

    fn git_runner() -> FixtureRunner {
        FixtureRunner::new()
            .with_dir("/path/to/api", &[".git/", "README.md", "src/"])
            .with_file("/path/to/api/README.md", "\n\n# api\n\nA thing.\n")
            .with(
                "git -C /path/to/api --no-optional-locks status --porcelain=v2 --branch",
                CommandOutput::ok(STATUS),
            )
    }

    #[test]
    fn a_git_repo_shows_branch_ahead_behind_and_dirty_then_the_readme() {
        let p = preview(&git_runner(), Path::new("/path/to/api"));
        let v = p.vcs.as_ref().expect("summary");
        assert_eq!(v.branch.as_deref(), Some("main"));
        assert_eq!((v.ahead, v.behind, v.changes), (Some(2), Some(1), 2));
        assert_eq!(
            p.lines(),
            ["main · ↑2 ↓1 · 2 changed", "", "# api", "", "A thing."]
        );
    }

    #[test]
    fn no_upstream_has_no_ahead_or_behind() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/api", &[".git/"])
            .with(
                "git -C /path/to/api --no-optional-locks status --porcelain=v2 --branch",
                CommandOutput::ok("# branch.oid abc\n# branch.head topic\n"),
            );
        let v = preview(&r, Path::new("/path/to/api")).vcs.expect("summary");
        assert_eq!((v.ahead, v.behind), (None, None));
        assert_eq!(v.line(), "topic · no upstream · clean");
    }

    #[test]
    fn jj_reads_bookmark_and_changed_files_without_snapshotting() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/web", &[".jj/", "README"])
            .with_file("/path/to/web/README", "web\n")
            .with(
                r#"jj --no-pager --ignore-working-copy -R /path/to/web log --no-graph -r latest(::@ & bookmarks()) -T local_bookmarks.map(|b| b.name()).join(",") ++ "\n""#,
                CommandOutput::ok("main\n"),
            )
            .with(
                "jj --no-pager --ignore-working-copy -R /path/to/web diff --summary",
                CommandOutput::ok("M src/a.rs\nA b.txt\n"),
            );
        let p = preview(&r, Path::new("/path/to/web"));
        let v = p.vcs.as_ref().expect("summary");
        assert_eq!(v.vcs, Vcs::Jj);
        assert_eq!(v.line(), "main · 2 changed");
        assert_eq!(p.readme, ["web"]);
    }

    #[test]
    fn a_colocated_repo_falls_back_to_git_when_jj_fails() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/web", &[".jj/", ".git/"])
            .with(
                "git -C /path/to/web --no-optional-locks status --porcelain=v2 --branch",
                CommandOutput::ok("# branch.head main\n"),
            );
        let v = preview(&r, Path::new("/path/to/web")).vcs.expect("summary");
        assert_eq!(v.vcs, Vcs::Git);
    }

    #[test]
    fn readme_is_found_in_any_case_and_markdown_first() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/d", &["readme.txt", "Readme.MD", "src/"])
            .with_file("/path/to/d/Readme.MD", "md\n")
            .with_file("/path/to/d/readme.txt", "txt\n");
        assert_eq!(preview(&r, Path::new("/path/to/d")).readme, ["md"]);
    }

    #[test]
    fn the_readme_head_is_cut_and_tabs_are_spaces() {
        let long: String = (0..40).map(|i| format!("line\t{i}\n")).collect();
        let r = FixtureRunner::new()
            .with_dir("/path/to/d", &["README.md"])
            .with_file("/path/to/d/README.md", &long);
        let p = preview(&r, Path::new("/path/to/d"));
        assert_eq!(p.readme.len(), README_LINES);
        assert_eq!(p.readme[0], "line    0");
    }

    #[test]
    fn a_plain_directory_with_nothing_has_an_empty_preview() {
        let r = FixtureRunner::new().with_dir("/path/to/d", &["a.txt"]);
        assert_eq!(
            preview(&r, Path::new("/path/to/d")),
            ProjectPreview::default()
        );
        assert_eq!(
            preview(&FixtureRunner::new(), Path::new("/path/to/gone")),
            ProjectPreview::default()
        );
    }
}
