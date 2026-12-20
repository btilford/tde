//! Sessions under their repo: a multiplexer session whose directory is in a git
//! checkout becomes a child of that checkout's worktree, under the project of the
//! repo's main checkout.
//!
//! A linked worktree (`git worktree add`, and so workmux and worktrunk) shares one
//! git common directory with the main checkout, so its session lands under the same
//! project as the main checkout's, as a worktree of its own. The project is keyed as
//! discovery keys it ([`super::discover`]): by its `origin` remote, else by the main
//! checkout's path on this host. A session in no checkout is left alone.
//!
//! A session's directory is its first pane's that tde did not open for itself
//! ([`Item::is_chrome`]); a pane whose directory was deleted says nothing.
//!
//! Each directory costs one `git` call (the remote is read from the repo's config
//! file), the directories of one snapshot are asked in parallel, and answers are
//! kept for [`RepoCache::TTL`]: the nav, the status line and the context sidebar
//! re-read every few seconds.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tde_core::{Detail, EntityKind, Item, ItemId};

use crate::Runner;
use crate::git::repo_name;

/// Where a directory is in git: its checkout, and the repo it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The top of the checkout the directory is in.
    pub worktree: String,
    /// The main checkout, or the bare repository, every worktree of it shares.
    pub main: String,
    /// `origin`'s url, when there is one.
    pub remote: Option<String>,
    /// The branch checked out there; `None` when detached or unreadable.
    pub branch: Option<String>,
}

/// [`repo_of`]'s answers by directory, kept for a while.
#[derive(Debug, Default)]
pub struct RepoCache(Mutex<HashMap<String, (Instant, Option<Repo>)>>);

impl RepoCache {
    /// How long an answer is kept.
    pub const TTL: Duration = Duration::from_secs(60);

    /// The answers for `dirs`: kept ones as they are, the rest asked of git at once,
    /// [`PARALLEL`] at a time, so a snapshot with many sessions waits for the
    /// slowest few, not for all of them in a row.
    fn get_all<'a>(
        &self,
        runner: &(dyn Runner + Sync),
        dirs: impl Iterator<Item = &'a str>,
    ) -> HashMap<&'a str, Option<Repo>> {
        let mut out: HashMap<&str, Option<Repo>> = HashMap::new();
        let mut ask: Vec<&str> = Vec::new();
        {
            let map = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for dir in dirs {
                if out.contains_key(dir) || ask.contains(&dir) {
                    continue;
                }
                match map.get(dir) {
                    Some((at, repo)) if at.elapsed() < Self::TTL => {
                        out.insert(dir, repo.clone());
                    }
                    _ => ask.push(dir),
                }
            }
        }
        for chunk in ask.chunks(PARALLEL) {
            let answers: Vec<(&str, Option<Option<Repo>>)> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|dir| s.spawn(move || (*dir, answer(runner, dir))))
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            let mut map = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (dir, repo) in answers {
                // A git that took too long has said nothing: ask again next time
                // rather than keep "no checkout" for a minute.
                let Some(repo) = repo else {
                    out.insert(dir, None);
                    continue;
                };
                map.insert(dir.to_owned(), (Instant::now(), repo.clone()));
                out.insert(dir, repo);
            }
        }
        out
    }
}

/// How many `git` processes [`RepoCache`] runs at once.
const PARALLEL: usize = 8;

/// Where `dir` is in git, or `None` when it is in no checkout (or git cannot say).
pub fn repo_of(runner: &dyn Runner, dir: &str) -> Option<Repo> {
    answer(runner, dir).flatten()
}

/// [`repo_of`], or `None` when git took too long to say: no answer, to be asked
/// again.
fn answer(runner: &dyn Runner, dir: &str) -> Option<Option<Repo>> {
    match runner.stdout(
        "git",
        &[
            "-C",
            dir,
            "--no-optional-locks",
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    ) {
        Err(crate::AdapterError::Spawn { source, .. })
            if source.kind() == std::io::ErrorKind::TimedOut =>
        {
            None
        }
        out => Some(out.ok().and_then(|out| repo_in(runner, &out))),
    }
}

/// The checkout `rev-parse` printed in `out`, with its `origin`.
fn repo_in(runner: &dyn Runner, out: &str) -> Option<Repo> {
    let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
    let (worktree, common) = (lines.next()?, lines.next()?);
    // A checkout's common directory is its `.git`; a bare repository's is itself.
    let common = Path::new(common);
    let main = if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().unwrap_or(common)
    } else {
        common
    }
    .to_string_lossy()
    .into_owned();
    // `origin` from the shared config, read rather than asked of `git config`: one
    // process per directory instead of two.
    let remote = runner
        .read(&common.join("config").to_string_lossy())
        .ok()
        .and_then(|c| super::origin_url(&c));
    Some(Repo {
        worktree: worktree.to_owned(),
        main,
        remote,
        branch: branch_of(runner, worktree),
    })
}

/// The branch checked out in `worktree`, read from its `HEAD` file rather than
/// asked of git: a linked worktree's `.git` is a file naming its git directory, a
/// main checkout's is the directory itself. `None` when detached or unreadable.
fn branch_of(runner: &dyn Runner, worktree: &str) -> Option<String> {
    let dot = Path::new(worktree).join(".git");
    let gitdir = match runner.read(&dot.to_string_lossy()) {
        Ok(file) => {
            let named = Path::new(file.trim().strip_prefix("gitdir:")?.trim());
            if named.is_absolute() {
                named.to_owned()
            } else {
                Path::new(worktree).join(named)
            }
        }
        Err(_) => dot,
    };
    let head = runner.read(&gitdir.join("HEAD").to_string_lossy()).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    (!branch.is_empty()).then(|| branch.to_owned())
}

/// The directory of `session`: its first pane's, past tde's own panes and panes
/// whose directory is gone.
fn dir_of<'a>(session: &ItemId, kids: &HashMap<&ItemId, Vec<&'a Item>>) -> Option<&'a str> {
    let mut panes: Vec<&Item> = Vec::new();
    for c in kids.get(session).into_iter().flatten() {
        match c.kind() {
            EntityKind::Pane => panes.push(c),
            EntityKind::Window => panes.extend(
                kids.get(&c.id)
                    .into_iter()
                    .flatten()
                    .filter(|p| p.kind() == EntityKind::Pane),
            ),
            _ => {}
        }
    }
    panes
        .into_iter()
        .filter(|p| !p.is_chrome() && !p.cwd_gone())
        .find_map(|p| match &p.detail {
            Detail::Pane { cwd: Some(cwd), .. } => Some(cwd.as_str()),
            _ => None,
        })
}

/// Put each session that has no parent under the worktree its directory is in, adding
/// the worktree and its project when `items` lacks them. A project already in
/// `items` keeps its name; one of another profile than the session's is left alone,
/// and so is the session.
pub fn link_sessions(runner: &(dyn Runner + Sync), cache: &RepoCache, items: &mut Vec<Item>) {
    let found: Vec<(usize, Repo)> = {
        let mut kids: HashMap<&ItemId, Vec<&Item>> = HashMap::new();
        for item in items.iter() {
            for p in &item.parents {
                kids.entry(p).or_default().push(item);
            }
        }
        let dirs: Vec<(usize, &str)> = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.kind() == EntityKind::Session && i.parents.is_empty())
            .filter_map(|(n, s)| Some((n, dir_of(&s.id, &kids)?)))
            .collect();
        let repos = cache.get_all(runner, dirs.iter().map(|(_, d)| *d));
        dirs.into_iter()
            .filter_map(|(n, d)| Some((n, repos.get(d)?.clone()?)))
            .collect()
    };
    let mut have: HashMap<ItemId, tde_core::Profile> =
        items.iter().map(|i| (i.id.clone(), i.profile)).collect();
    let mut added: Vec<Item> = Vec::new();
    let mut seen: HashSet<ItemId> = HashSet::new();
    for (n, repo) in found {
        let session = &items[n];
        let (host, profile) = (session.host.clone(), session.profile);
        let project = repo
            .remote
            .as_deref()
            .and_then(ItemId::project)
            .unwrap_or_else(|| ItemId::local_project(&host, &repo.main));
        let worktree = ItemId::on_host(EntityKind::Worktree, &host, &repo.worktree);
        let clash = |id: &ItemId| have.get(id).is_some_and(|p| *p != profile);
        if clash(&project) || clash(&worktree) {
            continue;
        }
        if !have.contains_key(&project) {
            let name = repo_name(Path::new(&repo.main)).unwrap_or_else(|| repo.main.clone());
            added.push(Item::new(
                project.clone(),
                name,
                host.clone(),
                profile,
                Detail::Project {
                    remote: repo.remote.clone(),
                },
            ));
            have.insert(project.clone(), profile);
        }
        if !have.contains_key(&worktree) {
            let name = Path::new(&repo.worktree).file_name().map_or_else(
                || repo.worktree.clone(),
                |n| n.to_string_lossy().into_owned(),
            );
            added.push(
                Item::new(
                    worktree.clone(),
                    name,
                    host,
                    profile,
                    Detail::Worktree {
                        path: repo.worktree.clone(),
                        branch: repo.branch.clone(),
                        ahead: 0,
                        behind: 0,
                        changed: 0,
                    },
                )
                .child_of(&project),
            );
            have.insert(worktree.clone(), profile);
        }
        if seen.insert(items[n].id.clone()) {
            items[n].parents.push(worktree);
        }
    }
    items.extend(added);
}

/// Take out of `items` the projects and worktrees [`link_sessions`] added that
/// `found` (discovery's) also has, so discovery's names and parents win and the
/// graph sees each worktree once. A session's link to the worktree stays: the id is
/// the same.
pub fn yield_to(items: &mut Vec<Item>, found: &[Item]) {
    let ids: HashSet<&ItemId> = found
        .iter()
        .filter(|i| matches!(i.kind(), EntityKind::Project | EntityKind::Worktree))
        .map(|i| &i.id)
        .collect();
    items.retain(|i| {
        !(matches!(i.kind(), EntityKind::Project | EntityKind::Worktree) && ids.contains(&i.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};
    use tde_core::{Graph, HostId, Profile};

    const REV: &str =
        "--no-optional-locks rev-parse --path-format=absolute --show-toplevel --git-common-dir";

    fn h() -> HostId {
        HostId::new("host-a")
    }

    fn session(key: &str, name: &str) -> Item {
        Item::new(
            ItemId::on_host(EntityKind::Session, &h(), &format!("tmux/{key}")),
            name,
            h(),
            Profile::Personal,
            Detail::Session {
                mux: "tmux".to_owned(),
                attached: false,
                key: None,
                server_started: None,
            },
        )
    }

    fn pane(key: &str, session: &Item, cwd: &str, chrome: Option<&str>) -> Item {
        Item::new(
            ItemId::on_host(EntityKind::Pane, &h(), &format!("tmux/{key}")),
            key,
            h(),
            Profile::Personal,
            Detail::pane(Some(cwd), Some("zsh")).with_chrome(chrome.map(str::to_owned)),
        )
        .child_of(&session.id)
    }

    /// A repo at `/path/to/src/api` with a linked worktree under
    /// `/path/to/worktrees/api/api-lint`, both on one `origin`.
    fn runner() -> FixtureRunner {
        let main = "/path/to/src/api";
        let lint = "/path/to/worktrees/api/api-lint";
        FixtureRunner::new()
            .with(
                &format!("git -C {main} {REV}"),
                CommandOutput::ok(format!("{main}\n{main}/.git\n")),
            )
            .with(
                &format!("git -C {main}/src {REV}"),
                CommandOutput::ok(format!("{main}\n{main}/.git\n")),
            )
            .with(
                &format!("git -C {lint} {REV}"),
                CommandOutput::ok(format!("{lint}\n{main}/.git\n")),
            )
            .with_file(
                &format!("{main}/.git/config"),
                "[remote \"origin\"]\n\turl = git@example.com:team/api.git\n",
            )
            .with_file(&format!("{main}/.git/HEAD"), "ref: refs/heads/main\n")
            .with_file(
                &format!("{lint}/.git"),
                &format!("gitdir: {main}/.git/worktrees/api-lint\n"),
            )
            .with_file(
                &format!("{main}/.git/worktrees/api-lint/HEAD"),
                "ref: refs/heads/feat/lint\n",
            )
            .with(
                "git -C /path/to/scratch --no-optional-locks rev-parse \
                 --path-format=absolute --show-toplevel --git-common-dir",
                CommandOutput::failed(128, "fatal: not a git repository\n"),
            )
    }

    #[test]
    fn a_workmux_worktree_session_lands_under_its_main_checkouts_project() {
        let main_s = session("api", "api");
        // As the tmux adapter reports it: keyed by tmux's name, shown without the icon.
        let lint_s = session("\u{f418} api-lint", "api-lint");
        let loose = session("scratch", "scratch");
        let mut items = vec![
            pane("%1", &main_s, "/path/to/src/api/src", None),
            pane("%2", &lint_s, "/path/to/worktrees/api/api-lint", None),
            pane("%3", &loose, "/path/to/scratch", None),
            main_s,
            lint_s,
            loose,
        ];
        link_sessions(&runner(), &RepoCache::default(), &mut items);
        let graph = Graph::build(items).expect("a valid graph");
        let project = ItemId::project("git@example.com:team/api.git").expect("remote");
        let parent = |key: &str| {
            graph
                .get(&ItemId::on_host(EntityKind::Session, &h(), key))
                .expect("session")
                .parents
                .clone()
        };
        let main_wt = ItemId::on_host(EntityKind::Worktree, &h(), "/path/to/src/api");
        let lint_wt = ItemId::on_host(
            EntityKind::Worktree,
            &h(),
            "/path/to/worktrees/api/api-lint",
        );
        assert_eq!(parent("tmux/api"), std::slice::from_ref(&main_wt));
        assert_eq!(
            parent("tmux/\u{f418} api-lint"),
            std::slice::from_ref(&lint_wt)
        );
        assert!(parent("tmux/scratch").is_empty(), "in no checkout");
        let p = graph.get(&project).expect("one project");
        assert_eq!(p.name, "api");
        let clones: Vec<&str> = graph
            .clones(&project)
            .iter()
            .map(|w| w.name.as_str())
            .collect();
        assert_eq!(clones, ["api", "api-lint"]);
        let branch = |w: &ItemId| match &graph.get(w).expect("worktree").detail {
            Detail::Worktree { branch, .. } => branch.clone(),
            _ => None,
        };
        assert_eq!(branch(&main_wt).as_deref(), Some("main"));
        assert_eq!(branch(&lint_wt).as_deref(), Some("feat/lint"));
    }

    #[test]
    fn tde_own_panes_and_deleted_directories_do_not_place_a_session() {
        let s = session("api", "api");
        let mut items = vec![
            pane("%1", &s, "/path/to/scratch", Some("dev/nav")),
            pane("%2", &s, "/path/to/gone (deleted)", None),
            pane("%4", &s, "/path/to/.workmux_trash_api-old/api", None),
            pane("%3", &s, "/path/to/worktrees/api/api-lint", None),
            s,
        ];
        link_sessions(&runner(), &RepoCache::default(), &mut items);
        let s = items
            .iter()
            .find(|i| i.kind() == EntityKind::Session)
            .expect("s");
        assert_eq!(
            s.parents,
            [ItemId::on_host(
                EntityKind::Worktree,
                &h(),
                "/path/to/worktrees/api/api-lint"
            )]
        );
    }

    #[test]
    fn a_linked_session_is_left_alone_and_discovery_wins_the_names() {
        let s = session("api", "api").child_of(&ItemId::new("worktree:host-a:/elsewhere"));
        let mut items = vec![pane("%1", &s, "/path/to/src/api", None), s];
        link_sessions(&runner(), &RepoCache::default(), &mut items);
        assert_eq!(items.len(), 2, "nothing added: {items:?}");

        let s = session("api", "api");
        let mut items = vec![pane("%1", &s, "/path/to/src/api", None), s];
        link_sessions(&runner(), &RepoCache::default(), &mut items);
        let project = ItemId::project("git@example.com:team/api.git").expect("remote");
        let found = vec![
            Item::new(
                project.clone(),
                "api (sesh)",
                h(),
                Profile::Personal,
                Detail::Project { remote: None },
            ),
            Item::new(
                ItemId::on_host(EntityKind::Worktree, &h(), "/path/to/src/api"),
                "api (sesh)",
                h(),
                Profile::Personal,
                Detail::Worktree {
                    path: "/path/to/src/api".to_owned(),
                    branch: None,
                    ahead: 0,
                    behind: 0,
                    changed: 0,
                },
            )
            .child_of(&project),
        ];
        yield_to(&mut items, &found);
        items.extend(found);
        let graph = Graph::build(items).expect("one worktree, one project");
        assert_eq!(graph.get(&project).expect("p").name, "api (sesh)");
    }

    #[test]
    fn a_bare_repos_worktree_is_keyed_by_the_bare_repo() {
        let r = FixtureRunner::new().with(
            &format!("git -C /path/to/api.git/main {REV}"),
            CommandOutput::ok("/path/to/api.git/main\n/path/to/api.git\n"),
        );
        let repo = repo_of(&r, "/path/to/api.git/main").expect("repo");
        assert_eq!(repo.main, "/path/to/api.git");
        assert_eq!(repo.remote, None);
        assert_eq!(repo_name(Path::new(&repo.main)).as_deref(), Some("api"));
    }

    /// Counts what it runs.
    struct Counting(FixtureRunner, std::sync::atomic::AtomicUsize);

    impl Runner for Counting {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.0.run(program, args)
        }

        fn read(&self, path: &str) -> std::io::Result<String> {
            self.0.read(path)
        }

        fn list_dir(&self, path: &str) -> std::io::Result<Vec<crate::runner::DirEntry>> {
            self.0.list_dir(path)
        }
    }

    #[test]
    fn a_snapshot_asks_git_once_per_directory_however_many_sessions_share_it() {
        let r = Counting(runner(), std::sync::atomic::AtomicUsize::new(0));
        let cache = RepoCache::default();
        let dirs = [
            "/path/to/src/api",
            "/path/to/worktrees/api/api-lint",
            "/path/to/src/api",
            "/path/to/scratch",
        ];
        let got = cache.get_all(&r, dirs.into_iter());
        assert_eq!(got.len(), 3);
        assert_eq!(r.1.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(got["/path/to/scratch"], None);
        assert_eq!(
            got["/path/to/worktrees/api/api-lint"]
                .as_ref()
                .and_then(|r| r.remote.as_deref()),
            Some("git@example.com:team/api.git")
        );
        cache.get_all(&r, dirs.into_iter());
        assert_eq!(
            r.1.load(std::sync::atomic::Ordering::Relaxed),
            3,
            "kept answers are not asked again"
        );
    }

    /// A git that times out once, then answers.
    struct SlowOnce(FixtureRunner, std::sync::atomic::AtomicBool);
    impl Runner for SlowOnce {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            if !self.1.swap(true, std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "git took too long",
                ));
            }
            self.0.run(program, args)
        }
        fn read(&self, path: &str) -> std::io::Result<String> {
            self.0.read(path)
        }
    }

    #[test]
    fn a_git_that_took_too_long_is_asked_again_not_kept_as_no_checkout() {
        let r = SlowOnce(runner(), std::sync::atomic::AtomicBool::new(false));
        let cache = RepoCache::default();
        let dir = ["/path/to/src/api"];
        assert_eq!(cache.get_all(&r, dir.into_iter())["/path/to/src/api"], None);
        assert!(
            cache.get_all(&r, dir.into_iter())["/path/to/src/api"].is_some(),
            "asked again and placed"
        );
    }
}
