//! Project discovery and the preview against real directories, git and jj.
//!
//! Everything happens under a scratch directory with `HOME` and the git config
//! pointed there. zoxide is off and sesh is a file in the scratch directory, so
//! nothing of the machine's own is read. Without `jj` on `PATH` the jj test skips,
//! unless `TDE_REQUIRE_JJ=1`.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use tde_adapters::projects::{Sources, discover, preview};
use tde_adapters::{BoundedRunner, SystemRunner};
use tde_core::{Detail, EntityKind, HostId, Profile, ProjectsConfig, Vcs, ZoxideMode};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir()
        .canonicalize()
        .expect("temp dir")
        .join(format!(
            "tde-projects-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("run git")
        .success();
    assert!(ok, "git {args:?} in {}", dir.display());
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("dir");
    git(dir, &["init", "-q", "-b", "main"]);
}

fn run(root: &Path) -> tde_adapters::projects::Discovered {
    let config = ProjectsConfig {
        roots: vec![root.display().to_string()],
        zoxide: ZoxideMode::Off,
        sesh: false,
        ..ProjectsConfig::default()
    };
    discover(
        &SystemRunner,
        &Sources {
            host: &HostId::new("host-a"),
            profile: Profile::Personal,
            config: &config,
            config_path: &root.join("config.yaml"),
            home: None,
        },
    )
}

#[test]
fn scans_real_repos_with_depth_and_ignore_and_reads_the_remote() {
    let root = scratch();
    repo(&root.join("a"));
    git(
        &root.join("a"),
        &["remote", "add", "origin", "https://example.com/team/a.git"],
    );
    repo(&root.join("group/deep/d"));
    repo(&root.join("node_modules/e"));
    repo(&root.join(".hidden/f"));
    repo(&root.join("too/far/away/g"));
    std::fs::create_dir_all(root.join("plain")).expect("plain");

    let d = run(&root);
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    let mut names: Vec<&str> = d
        .items
        .iter()
        .filter(|i| i.kind() == EntityKind::Project)
        .map(|i| i.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["a", "d"],
        "g is four levels down, e and f are skipped"
    );
    let a = d.items.iter().find(|i| i.name == "a").expect("a");
    assert_eq!(a.id.as_str(), "project:example.com/team/a");
    tde_core::Graph::build(d.items).expect("a valid graph");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_symbolic_link_is_not_followed() {
    let root = scratch();
    let outside = scratch();
    repo(&outside.join("secret"));
    std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
    let d = run(&root);
    assert!(
        d.items.iter().all(|i| i.kind() != EntityKind::Project),
        "{:?}",
        d.items
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn a_git_preview_shows_branch_changes_and_the_readme_head() {
    let dir = scratch().join("api");
    repo(&dir);
    std::fs::write(dir.join("README.md"), "# api\n\nDoes a thing.\n").expect("readme");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    std::fs::write(dir.join("new.txt"), "x").expect("untracked");

    let p = preview(&SystemRunner, &dir);
    let v = p.vcs.as_ref().expect("summary");
    assert_eq!(v.vcs, Vcs::Git);
    assert_eq!(v.branch.as_deref(), Some("main"));
    assert_eq!(
        (v.ahead, v.changes),
        (None, 1),
        "no upstream, one untracked"
    );
    assert_eq!(p.readme, ["# api", "", "Does a thing."]);
    assert_eq!(
        p.lines().first().map(String::as_str),
        Some("main · no upstream · 1 changed")
    );
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

#[test]
fn a_preview_does_not_touch_the_repo() {
    let dir = scratch().join("api");
    repo(&dir);
    std::fs::write(dir.join("a.txt"), "x").expect("file");
    git(&dir, &["add", "."]);
    let index = dir.join(".git/index");
    let before = std::fs::metadata(&index)
        .and_then(|m| m.modified())
        .expect("mtime");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = preview(&SystemRunner, &dir);
    let after = std::fs::metadata(&index)
        .and_then(|m| m.modified())
        .expect("mtime");
    assert_eq!(before, after, "the index was rewritten");
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

fn jj_installed() -> bool {
    if Command::new("jj").arg("--version").output().is_ok() {
        return true;
    }
    assert!(
        std::env::var_os("TDE_REQUIRE_JJ").is_none(),
        "TDE_REQUIRE_JJ is set but jj is not on PATH"
    );
    eprintln!("skipping: jj is not on PATH");
    false
}

fn jj(dir: &Path, args: &[&str]) {
    let ok = Command::new("jj")
        .arg("-R")
        .arg(dir)
        .args(args)
        .env("JJ_USER", "t")
        .env("JJ_EMAIL", "t@example.com")
        .status()
        .expect("run jj")
        .success();
    assert!(ok, "jj {args:?}");
}

#[test]
fn a_jj_repo_is_found_and_previewed_with_its_bookmark() {
    if !jj_installed() {
        return;
    }
    let root = scratch();
    let dir = root.join("web");
    std::fs::create_dir_all(&dir).expect("dir");
    let init = Command::new("jj")
        .args(["git", "init"])
        .arg(&dir)
        .env("JJ_USER", "t")
        .env("JJ_EMAIL", "t@example.com")
        .status()
        .expect("jj init")
        .success();
    assert!(init);
    std::fs::write(dir.join("README"), "web\n").expect("readme");
    jj(&dir, &["bookmark", "create", "main", "-r", "@"]);
    // Any jj command snapshots the working copy; the preview itself never does.
    jj(&dir, &["status"]);

    let d = run(&root);
    let web = d
        .items
        .iter()
        .find(|i| i.kind() == EntityKind::Project)
        .expect("web");
    assert!(matches!(web.detail, Detail::Project { .. }));
    let p = preview(&SystemRunner, &dir);
    let v = p.vcs.expect("summary");
    assert_eq!(v.vcs, Vcs::Jj);
    assert_eq!(v.branch.as_deref(), Some("main"));
    assert_eq!(v.changes, 1, "README is new in @");
    assert_eq!(p.readme, ["web"]);
    let _ = std::fs::remove_dir_all(&root);
}

fn bounded() -> BoundedRunner {
    BoundedRunner::new(std::time::Duration::from_secs(2))
}

#[test]
fn a_readme_that_is_a_fifo_does_not_hang_the_preview() {
    let dir = scratch().join("api");
    repo(&dir);
    let ok = Command::new("mkfifo")
        .arg(dir.join("README.md"))
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "mkfifo");
    let start = std::time::Instant::now();
    let p = preview(&bounded(), &dir);
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(p.readme.is_empty());
    assert!(p.vcs.is_some(), "the summary still shows");
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

#[test]
fn a_readme_linked_to_a_device_or_a_huge_file_is_bounded() {
    let dir = scratch().join("api");
    repo(&dir);
    std::os::unix::fs::symlink("/dev/zero", dir.join("README.md")).expect("link");
    assert!(preview(&bounded(), &dir).readme.is_empty(), "a device");
    std::fs::remove_file(dir.join("README.md")).expect("rm");
    let big = "line\n".repeat(2_000_000);
    std::fs::write(dir.join("README.md"), big).expect("big");
    let p = preview(&bounded(), &dir);
    assert_eq!(
        p.readme.len(),
        tde_adapters::projects::preview::README_LINES
    );
    let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
}

/// A projects root reached through a symbolic link: discovery keys the repo by the
/// path git reports, so a session in it links to the same project.
#[cfg(unix)]
#[test]
fn a_symlinked_root_and_git_agree_on_the_project() {
    let dir = scratch();
    let real = dir.join("real");
    repo(&real.join("api"));
    let link = dir.join("code");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");

    let d = run(&link);
    let api = d
        .items
        .iter()
        .find(|i| i.kind() == EntityKind::Project && i.name == "api")
        .expect("api");
    let git = tde_adapters::projects::link::repo_of(
        &SystemRunner,
        &link.join("api").display().to_string(),
    )
    .expect("a checkout");
    assert_eq!(
        api.id,
        tde_core::ItemId::local_project(&HostId::new("host-a"), &git.main)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
