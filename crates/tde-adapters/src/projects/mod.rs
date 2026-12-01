//! Project sources (decisions 18, 19, 26): repos under the configured roots, the
//! directories zoxide knows, the sesh config, and the config's own entries, merged
//! into one set of projects.
//!
//! One directory is one candidate, whichever sources name it. The first source to
//! name it sets its name, in this order: the config's `entries`, sesh, the scan,
//! zoxide. Later sources only add what the first lacks, and zoxide's score. A repo
//! with a git remote is the project keyed by that remote (so a second clone of it is
//! the same project); anything else is keyed by its path on this host.
//!
//! The exception is a second *name* for a directory. sesh starts one session per
//! `[[session]]`, so two entries may share a path and differ in name and
//! `startup_command`. Each further name the config or sesh gives a directory is a
//! project of its own, keyed `project:<host>:<path>#<name>` with a worktree
//! `worktree:<host>:<path>#<name>`, so choosing it starts the session of that name.
//! The first name keeps the directory's ids, which are the ones a directory named
//! once has always had, and everything else the directory gets: the scan's root,
//! zoxide's score.
//!
//! The shape of the graph: root → project → worktree. The worktree is the clone on
//! this host, and carries the path the portal opens and starts sessions in.
//!
//! - [`scan`]: repos under a root.
//! - [`zoxide`]: `zoxide query --list --score`.
//! - [`sesh`]: the sesh config, read in place.
//! - [`preview`]: a project's VCS summary and README head.

pub mod link;
pub mod preview;
pub mod scan;
pub mod sesh;
pub mod zoxide;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use tde_core::projects::{default_sesh_path, never_from_zoxide, resolve};
use tde_core::{
    Detail, EntityKind, HostId, Item, ItemId, Profile, ProjectEntry, ProjectsConfig, Vcs,
    ZoxideMode,
};

pub use preview::preview;

use crate::Runner;
use scan::Detected;

/// What to discover and where it lives.
#[derive(Debug, Clone, Copy)]
pub struct Sources<'a> {
    /// This machine.
    pub host: &'a HostId,
    /// The profile the items carry.
    pub profile: Profile,
    /// The `projects:` config.
    pub config: &'a ProjectsConfig,
    /// The config file, which relative paths in `projects:` resolve against.
    pub config_path: &'a Path,
    /// The home directory: zoxide's entry for it is not a project.
    pub home: Option<&'a Path>,
}

/// What was found.
#[derive(Debug, Clone, Default)]
pub struct Discovered {
    /// Roots, projects and their worktrees.
    pub items: Vec<Item>,
    /// zoxide's score for each project it knows, to seed frecency. A directory
    /// inside a project counts for that project.
    pub scores: Vec<(ItemId, f64)>,
    /// The command to type into a new session, by the session's name and the
    /// directory it starts in: only that session, created there, runs it.
    pub startups: crate::mux::Startups,
    /// What could not be read. None of it stops the rest.
    pub warnings: Vec<String>,
}

#[derive(Debug, Default)]
struct Candidate {
    name: String,
    detected: Option<Detected>,
    root: Option<PathBuf>,
    /// Named by the user: a config entry or a sesh session.
    named: bool,
    startup: Option<String>,
    score: f64,
    /// Further names the user gave this directory, in the order given, each with
    /// its own startup command: a project each (see the module docs).
    also: Vec<(String, Option<String>)>,
}

/// Find the projects of this machine.
pub fn discover(runner: &dyn Runner, s: &Sources) -> Discovered {
    let mut out = Discovered::default();
    let mut found: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut roots: Vec<PathBuf> = Vec::new();

    // The config's entries, then sesh: named by the user.
    for e in &s.config.entries {
        named(runner, &mut found, e, s.config_path);
    }
    if s.config.sesh {
        let path = s
            .config
            .sesh_path
            .as_deref()
            .map(|p| resolve(p, s.config_path))
            .or_else(default_sesh_path);
        if let Some(path) = path {
            match sesh::read(runner, &path) {
                Ok(Some(sesh)) => {
                    if sesh.skipped > 0 {
                        out.warnings.push(format!(
                            "{}: {} without a name and a path skipped",
                            path.display(),
                            plural(sesh.skipped)
                        ));
                    }
                    for m in &sesh.rejected {
                        out.warnings
                            .push(format!("{}: {m}, skipped", path.display()));
                    }
                    for e in &sesh.entries {
                        named(runner, &mut found, e, &path);
                    }
                }
                Ok(None) => {}
                Err(e) => out.warnings.push(e.to_string()),
            }
        }
    }

    // The scan.
    for raw in &s.config.roots {
        let root = PathBuf::from(real(runner, &resolve(raw, s.config_path)));
        if roots.contains(&root) {
            continue;
        }
        match scan::scan(runner, &root, s.config.depth, &s.config.ignore) {
            Ok(repos) => {
                for r in repos {
                    let key = key(&r.path);
                    let c = found.entry(key).or_insert_with(|| Candidate {
                        name: dir_name(&r.path),
                        ..Candidate::default()
                    });
                    c.detected.get_or_insert(r.detected);
                    c.root.get_or_insert_with(|| root.clone());
                }
                roots.push(root);
            }
            Err(e) => out
                .warnings
                .push(format!("projects.roots: {}: {e}", root.display())),
        }
    }

    // zoxide: scores for what is known, and new directories for what is not.
    if s.config.zoxide.on() {
        match zoxide::query(runner) {
            Ok(list) => fold_zoxide(runner, &mut found, list, s),
            Err(e) => out.warnings.push(format!("zoxide: {e}")),
        }
    }

    emit(runner, s, found, &roots, &mut out);
    out
}

fn plural(n: usize) -> String {
    format!("{n} {}", if n == 1 { "session" } else { "sessions" })
}

/// A configured directory's key: its real path, symbolic links resolved as git
/// resolves a checkout's, so a session in it links to the same project. A path
/// that cannot be resolved (it does not exist yet) is kept as written.
fn real(runner: &dyn Runner, path: &Path) -> String {
    let k = key(path);
    runner.real_path(&k).map_or(k, |r| key(Path::new(&r)))
}

/// A candidate's key: its path without a trailing slash.
fn key(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.len() > 1 {
        s.trim_end_matches('/').to_owned()
    } else {
        s.into_owned()
    }
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| key(path), |n| n.to_string_lossy().into_owned())
}

/// A directory the user named: from `entries` or sesh. `base` resolves a relative path.
fn named(
    runner: &dyn Runner,
    found: &mut BTreeMap<String, Candidate>,
    e: &ProjectEntry,
    base: &Path,
) {
    let k = real(runner, &resolve(&e.path, base));
    if let Some(c) = found.get_mut(&k) {
        // The first source to give a directory a name keeps that name, its
        // command and the directory's ids. Another name is a session of its own;
        // the same name again (a config entry and the sesh session it was
        // imported from) adds nothing.
        if c.name != e.name && c.also.iter().all(|(n, _)| *n != e.name) {
            c.also.push((e.name.clone(), e.startup_command.clone()));
        }
        return;
    }
    found.insert(
        k.clone(),
        Candidate {
            name: e.name.clone(),
            detected: detect_dir(runner, &k),
            named: true,
            startup: e.startup_command.clone(),
            ..Candidate::default()
        },
    );
}

fn detect_dir(runner: &dyn Runner, path: &str) -> Option<Detected> {
    scan::detect(&runner.list_dir(path).ok()?)
}

/// Add zoxide's directories: a score for a known one, or for the known directory it
/// is inside, and a new project for a repo it knows. With `zoxide: all` any other
/// directory is one too, unless [`never_from_zoxide`] says no.
fn fold_zoxide(
    runner: &dyn Runner,
    found: &mut BTreeMap<String, Candidate>,
    list: Vec<(String, f64)>,
    s: &Sources,
) {
    // Real, as zoxide's paths are made below: a home behind a link (`/home` →
    // `/var/home`) must still be the home, not a system directory.
    let home = s.home.map(|h| real(runner, h));
    let typed_home = s.home.map(key);
    // Shallowest first, so a repo is known before the subdirectories zoxide
    // ranks above it are folded into it.
    let mut list = list;
    list.sort_by_key(|(p, _)| p.trim_end_matches('/').matches('/').count());
    for (path, score) in list {
        // zoxide keeps the path as it was typed; a symbolic link in it would make
        // a second project of a configured or scanned one.
        let typed = key(Path::new(&path));
        let path = real(runner, Path::new(&typed));
        if path.is_empty() || Some(&path) == home.as_ref() {
            continue;
        }
        if let Some(c) = found.get_mut(&path) {
            c.score += score;
            continue;
        }
        // The deepest project it is inside: `/a/b` before `/a`. A plain directory
        // only zoxide knew takes in the plain directories under it (no
        // `nodejs` → `24.1.0` → `bin` chain), never a repo: that is a project of
        // its own.
        let inside = |c: &Candidate| c.named || c.root.is_some() || c.detected.is_some();
        let parent = |repo: bool| {
            found
                .iter()
                .filter(|(k, c)| (!repo || inside(c)) && path.starts_with(&format!("{k}/")))
                .map(|(k, _)| k)
                .max_by_key(|k| k.len())
                .cloned()
        };
        let all = s.config.zoxide == ZoxideMode::All;
        // A plain directory folds into a plain one only zoxide knew, also when it
        // is one it would never add (`notes/.obsidian` counts for `notes`).
        let mut detected = None;
        let mut into = parent(true);
        if into.is_none() && all {
            detected = detect_dir(runner, &path);
            if detected.is_none() {
                into = parent(false);
            }
        }
        if let Some(p) = into {
            if let Some(c) = found.get_mut(&p) {
                c.score += score;
            }
            continue;
        }
        // Never, as typed and as real: `~/src` linked to `/opt/src` is still a
        // home directory, and `~/code` linked into `~/.cache` is still a cache.
        if never_from_zoxide(&path, home.as_deref(), &s.config.ignore)
            && never_from_zoxide(&typed, typed_home.as_deref(), &s.config.ignore)
        {
            continue;
        }
        if !all {
            detected = detect_dir(runner, &path);
        }
        if detected.is_none() && !all {
            continue;
        }
        found.insert(
            path.clone(),
            Candidate {
                name: dir_name(Path::new(&path)),
                detected,
                score,
                ..Candidate::default()
            },
        );
    }
}

/// The git remote a repo is keyed by: `origin`'s url from its config, which a
/// linked worktree (whose `.git` is a file) shares with its main checkout. Read as
/// [`link::repo_of`] reads it, so a session in the checkout links to the same
/// project. `git config` answers only when the shared config cannot be found.
fn remote(runner: &dyn Runner, path: &str, d: Detected) -> Option<String> {
    if d.git_dir {
        return origin_url(&runner.read(&format!("{path}/.git/config")).ok()?);
    }
    if d.vcs == Vcs::Git {
        if let Some(common) = common_dir(runner, path) {
            return origin_url(&runner.read(&format!("{common}/config")).ok()?);
        }
        let out = runner
            .stdout("git", &["-C", path, "config", "--get", "remote.origin.url"])
            .ok()?;
        let url = out.trim();
        return (!url.is_empty()).then(|| url.to_owned());
    }
    None
}

/// A linked worktree's shared git directory: its `.git` file names its own git
/// directory (`gitdir: …`), whose `commondir` names the shared one. Relative paths
/// are against the directory that names them.
fn common_dir(runner: &dyn Runner, path: &str) -> Option<String> {
    // Joined and `..` taken out by hand: git writes `commondir` as `../..` from
    // inside its own directory, where no part is a link.
    let against = |base: &str, p: &str| {
        let p = Path::new(p.trim());
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(base).join(p)
        };
        let mut out = PathBuf::new();
        for c in joined.components() {
            match c {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    };
    let file = runner.read(&format!("{path}/.git")).ok()?;
    let own = against(path, file.trim().strip_prefix("gitdir:")?);
    let own = own.to_string_lossy();
    let common = runner.read(&format!("{own}/commondir")).ok()?;
    Some(against(&own, &common).to_string_lossy().into_owned())
}

/// The url of `[remote "origin"]` in a git config, as `git config --get` gives it:
/// the last one, the key in any case, quotes and a trailing comment taken off.
pub(crate) fn origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    let mut url = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_origin = line.replace(' ', "") == "[remote\"origin\"]";
        } else if in_origin
            && let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            url = Some(config_value(v));
        }
    }
    url.filter(|u| !u.is_empty())
}

/// A git config value: unquoted, a `#` or `;` comment outside quotes dropped.
fn config_value(raw: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut chars = raw.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '#' | ';' if !quoted => break,
            _ => out.push(c),
        }
    }
    out.trim().to_owned()
}

fn emit(
    runner: &dyn Runner,
    s: &Sources,
    found: BTreeMap<String, Candidate>,
    roots: &[PathBuf],
    out: &mut Discovered,
) {
    let host = s.host;
    let mut root_ids: HashMap<&Path, ItemId> = HashMap::new();
    for root in roots {
        let name = key(root);
        let id = ItemId::on_host(EntityKind::Root, host, &name);
        out.items.push(Item::new(
            id.clone(),
            name,
            host.clone(),
            s.profile,
            Detail::Root {
                path: root.to_string_lossy().into_owned(),
            },
        ));
        root_ids.insert(root.as_path(), id);
    }
    let mut scores: BTreeMap<ItemId, f64> = BTreeMap::new();
    // Every directory's own key, so that a further name never takes one.
    let mut taken: HashSet<String> = found.keys().cloned().collect();
    for (path, c) in found {
        let remote = c.detected.and_then(|d| remote(runner, &path, d));
        let id = remote
            .as_deref()
            .and_then(ItemId::project)
            .unwrap_or_else(|| ItemId::local_project(host, &path));
        let mut project = Item::new(
            id.clone(),
            c.name.clone(),
            host.clone(),
            s.profile,
            Detail::Project {
                remote: remote.clone(),
            },
        );
        if let Some(rid) = c.root.as_deref().and_then(|r| root_ids.get(r)) {
            project = project.child_of(rid);
        }
        let worktree = Item::new(
            ItemId::on_host(EntityKind::Worktree, host, &path),
            c.name.clone(),
            host.clone(),
            s.profile,
            Detail::Worktree {
                path: path.clone(),
                branch: None,
                ahead: 0,
                behind: 0,
                changed: 0,
            },
        )
        .child_of(&id);
        let parent = project.parents.clone();
        out.items.push(project);
        out.items.push(worktree);
        if let Some(cmd) = c.startup {
            out.startups.insert((c.name.clone(), path.clone()), cmd);
        }
        if c.score > 0.0 {
            *scores.entry(id).or_insert(0.0) += c.score;
        }
        // Each further name is a project of its own in the same directory.
        for (name, startup) in c.also {
            let at = format!("{path}#{name}");
            if !taken.insert(at.clone()) {
                // A directory whose own path is `<path>#<name>` has that key
                // already, and the graph refuses a repeated worktree, so this
                // name is left out rather than every project.
                out.warnings.push(format!(
                    "projects: {name} in {path} has the key of another directory, skipped"
                ));
                continue;
            }
            let id = ItemId::local_project(host, &at);
            let mut project = Item::new(
                id.clone(),
                name.clone(),
                host.clone(),
                s.profile,
                Detail::Project {
                    remote: remote.clone(),
                },
            );
            project.parents.clone_from(&parent);
            let worktree = Item::new(
                ItemId::on_host(EntityKind::Worktree, host, &at),
                name.clone(),
                host.clone(),
                s.profile,
                Detail::Worktree {
                    path: path.clone(),
                    branch: None,
                    ahead: 0,
                    behind: 0,
                    changed: 0,
                },
            )
            .child_of(&id);
            out.items.push(project);
            out.items.push(worktree);
            if let Some(cmd) = startup {
                out.startups.insert((name, path.clone()), cmd);
            }
        }
    }
    out.scores = scores.into_iter().collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const HOST: &str = "host-a";

    fn cfg(f: impl FnOnce(&mut ProjectsConfig)) -> ProjectsConfig {
        let mut c = ProjectsConfig {
            sesh_path: Some("/path/to/sesh.toml".to_owned()),
            ..ProjectsConfig::default()
        };
        f(&mut c);
        c
    }

    fn run(runner: &FixtureRunner, c: &ProjectsConfig) -> Discovered {
        discover(
            runner,
            &Sources {
                host: &HostId::new(HOST),
                profile: Profile::Personal,
                config: c,
                config_path: Path::new("/path/to/config.yaml"),
                home: Some(Path::new("/path/to/user")),
            },
        )
    }

    fn fixture() -> FixtureRunner {
        FixtureRunner::new()
            .with_dir("/path/to/src", &["api/", "web/", "docs/"])
            .with_dir("/path/to/src/api", &[".git/", "src/"])
            .with_file(
                "/path/to/src/api/.git/config",
                "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@example.com:team/api.git\n",
            )
            .with_dir("/path/to/src/web", &[".jj/"])
            .with_dir("/path/to/src/docs", &["a.md"])
    }

    fn project<'a>(d: &'a Discovered, name: &str) -> &'a Item {
        d.items
            .iter()
            .find(|i| i.kind() == EntityKind::Project && i.name == name)
            .unwrap_or_else(|| panic!("no project {name}: {:?}", d.items))
    }

    #[test]
    fn roots_give_root_project_and_worktree_with_a_remote_keyed_id() {
        let d = run(&fixture(), &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let api = project(&d, "api");
        assert_eq!(api.id.as_str(), "project:example.com/team/api");
        assert_eq!(
            api.parents,
            [ItemId::on_host(
                EntityKind::Root,
                &HostId::new(HOST),
                "/path/to/src"
            )]
        );
        let web = project(&d, "web");
        assert_eq!(
            web.id.as_str(),
            "project:host-a:/path/to/src/web",
            "no remote: by path"
        );
        let wt = d
            .items
            .iter()
            .find(|i| matches!(&i.detail, Detail::Worktree { path, .. } if path == "/path/to/src/api"))
            .expect("worktree");
        assert_eq!(wt.parents, std::slice::from_ref(&api.id));
        assert!(d.items.iter().all(|i| i.profile == Profile::Personal));
        assert_eq!(project_count(&d), 2, "docs is no repo");
        // The graph accepts it.
        tde_core::Graph::build(d.items).expect("graph");
    }

    fn project_count(d: &Discovered) -> usize {
        d.items
            .iter()
            .filter(|i| i.kind() == EntityKind::Project)
            .count()
    }

    #[test]
    fn a_missing_root_is_a_warning_and_the_rest_still_loads() {
        let d = run(
            &fixture(),
            &cfg(|c| c.roots = vec!["/path/to/gone".into(), "/path/to/src".into()]),
        );
        assert_eq!(d.warnings.len(), 1, "{:?}", d.warnings);
        assert!(d.warnings[0].contains("/path/to/gone"));
        assert_eq!(project_count(&d), 2);
    }

    #[test]
    fn a_root_behind_a_symbolic_link_is_keyed_by_its_real_path_as_git_keys_it() {
        // `/path/to/code` → `/path/to/src`: the projects are where git says they
        // are, and the link and the real path are one root.
        let r = fixture().with_link("/path/to/code", "/path/to/src");
        let d = run(
            &r,
            &cfg(|c| c.roots = vec!["/path/to/code".into(), "/path/to/src".into()]),
        );
        assert_eq!(project_count(&d), 2, "{:?}", d.items);
        let web = project(&d, "web");
        assert_eq!(web.id.as_str(), "project:host-a:/path/to/src/web");
        let roots = d
            .items
            .iter()
            .filter(|i| i.kind() == EntityKind::Root)
            .count();
        assert_eq!(roots, 1);
        tde_core::Graph::build(d.items).expect("graph");
    }

    #[test]
    fn named_and_zoxide_paths_through_a_link_land_on_the_real_directory() {
        let r = fixture().with_link("/path/to/code", "/path/to/src").with(
            "zoxide query --list --score",
            CommandOutput::ok("  10.0 /path/to/code/web\n   2.0 /path/to/code/docs\n"),
        );
        let d = run(
            &r,
            &cfg(|c| {
                c.roots = vec!["/path/to/src".into()];
                c.entries = vec![ProjectEntry {
                    name: "docs".into(),
                    path: "/path/to/code/docs".into(),
                    startup_command: None,
                }];
            }),
        );
        assert_eq!(project_count(&d), 3, "{:?}", d.items);
        let web = project(&d, "web");
        assert!(d.scores.contains(&(web.id.clone(), 10.0)), "{:?}", d.scores);
        let docs = project(&d, "docs");
        assert_eq!(docs.id.as_str(), "project:host-a:/path/to/src/docs");
        assert!(d.scores.contains(&(docs.id.clone(), 2.0)), "{:?}", d.scores);
    }

    #[test]
    fn a_home_directory_linked_into_a_system_one_still_counts_for_zoxide() {
        // `~/src` → `/opt/src`: the repo is the user's, wherever it really is.
        let r = FixtureRunner::new()
            .with_link("/path/to/user/src", "/opt/src")
            .with_dir("/opt/src/api", &[".git/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  10.0 /path/to/user/src/api\n"),
            );
        let d = run(&r, &cfg(|_| {}));
        assert_eq!(
            project(&d, "api").id.as_str(),
            "project:host-a:/opt/src/api"
        );
    }

    #[test]
    fn a_home_behind_a_link_is_still_the_home_for_zoxide() {
        // `/path/to/user` → `/var/user`, as `/home` → `/var/home` on some systems.
        let r = FixtureRunner::new()
            .with_link("/path/to/user", "/var/user")
            .with_dir("/var/user/src/api", &[".git/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  10.0 /path/to/user/src/api\n   5.0 /var/user\n"),
            );
        let d = run(&r, &cfg(|_| {}));
        let api = project(&d, "api");
        assert_eq!(api.id.as_str(), "project:host-a:/var/user/src/api");
        assert_eq!(
            project_count(&d),
            1,
            "the home is no project: {:?}",
            d.items
        );
    }

    #[test]
    fn the_same_root_twice_is_scanned_once() {
        let d = run(
            &fixture(),
            &cfg(|c| c.roots = vec!["/path/to/src".into(), "/path/to/src/".into()]),
        );
        let roots = d
            .items
            .iter()
            .filter(|i| i.kind() == EntityKind::Root)
            .count();
        assert_eq!(roots, 1);
        tde_core::Graph::build(d.items).expect("graph");
    }

    #[test]
    fn zoxide_scores_land_on_the_project_and_its_subdirectories_count_for_it() {
        let r = fixture()
            .with_dir("/path/to/notes", &["a.md"])
            .with_dir("/path/to/user", &[".git/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok(
                    "  10.0 /path/to/src/api\n   4.0 /path/to/src/api/src\n  50.0 /path/to/notes\n  99.0 /path/to/user\n",
                ),
            );
        let d = run(
            &r,
            &cfg(|c| {
                c.roots = vec!["/path/to/src".into()];
                c.zoxide = ZoxideMode::All;
            }),
        );
        let api = project(&d, "api").id.clone();
        assert!(d.scores.contains(&(api, 14.0)), "{:?}", d.scores);
        let notes = project(&d, "notes");
        assert_eq!(notes.id.as_str(), "project:host-a:/path/to/notes");
        assert!(d.scores.contains(&(notes.id.clone(), 50.0)));
        assert!(
            d.items.iter().all(|i| i.name != "user"),
            "home is no project"
        );
        assert!(
            d.items.iter().all(|i| i.name != "src"),
            "a subdirectory is not one"
        );
    }

    #[test]
    fn a_plain_zoxide_directory_does_not_swallow_the_repos_under_it() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/src", &["api/", "notes.txt"])
            .with_dir("/path/to/src/api", &[".git/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  50.0 /path/to/src\n  10.0 /path/to/src/api\n"),
            );
        let all = cfg(|c| c.zoxide = ZoxideMode::All);
        let d = run(&r, &all);
        let api = project(&d, "api");
        assert!(d.scores.contains(&(api.id.clone(), 10.0)), "{:?}", d.scores);
        project(&d, "src");
        assert_eq!(project_count(&d), 2);
        // The other order of the same list gives the same projects.
        let r = FixtureRunner::new()
            .with_dir("/path/to/src", &["api/"])
            .with_dir("/path/to/src/api", &[".git/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  10.0 /path/to/src/api\n  50.0 /path/to/src\n"),
            );
        assert_eq!(project_count(&run(&r, &all)), 2);
    }

    /// zoxide's list as a machine has it: repos, plain directories nested three
    /// deep, system directories, tool caches and an AUR build clone (a repo).
    fn visited() -> FixtureRunner {
        FixtureRunner::new()
            .with_dir("/path/to/user/src/api", &[".git/", "src/"])
            .with_dir("/path/to/user/src/api/src", &["main.rs"])
            .with_dir("/path/to/user/wt/api-fix", &[".git"])
            .with_dir("/path/to/user/notes", &["a.md", "drafts/"])
            .with_dir("/path/to/user/notes/drafts", &["b.md"])
            .with_dir("/path/to/user/notes/drafts/old", &["c.md"])
            .with_dir("/path/to/user/notes/repo", &[".git/"])
            .with_dir("/path/to/user/notes/.obsidian", &["app.json"])
            .with_dir("/path/to/user/.cache/paru/clone/pkg", &[".git/"])
            .with_dir("/path/to/user/.asdf/installs/nodejs/24.1.0/bin", &["node"])
            .with_dir("/etc/ssh", &["sshd_config"])
            .with_dir("/etc", &[".git/", "ssh/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok(concat!(
                    "  20.0 /path/to/user/src/api\n",
                    "   5.0 /path/to/user/src/api/src\n",
                    "   3.0 /path/to/user/wt/api-fix\n",
                    "  30.0 /path/to/user/notes\n",
                    "   6.0 /path/to/user/notes/drafts\n",
                    "   2.0 /path/to/user/notes/drafts/old\n",
                    "   1.0 /path/to/user/notes/repo\n",
                    "   0.5 /path/to/user/notes/.obsidian\n",
                    "   9.0 /path/to/user/.cache/paru/clone/pkg\n",
                    "   8.0 /path/to/user/.asdf/installs/nodejs/24.1.0/bin\n",
                    "   7.0 /etc/ssh\n",
                    "   4.0 /etc\n",
                )),
            )
    }

    fn project_names(d: &Discovered) -> Vec<&str> {
        let mut names: Vec<&str> = d
            .items
            .iter()
            .filter(|i| i.kind() == EntityKind::Project)
            .map(|i| i.name.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn by_default_zoxide_adds_only_the_repos_it_knows() {
        let d = run(&visited(), &cfg(|_| {}));
        assert_eq!(
            project_names(&d),
            ["api", "api-fix", "repo"],
            "{:?}",
            d.items
        );
        let api = project(&d, "api");
        assert!(d.scores.contains(&(api.id.clone(), 25.0)), "{:?}", d.scores);
        // A plain directory zoxide knows still counts for a project it is in, and
        // so does a repo inside a named one.
        let d = run(
            &visited(),
            &cfg(|c| {
                c.entries = vec![ProjectEntry {
                    name: "notes".into(),
                    path: "/path/to/user/notes".into(),
                    startup_command: None,
                }];
            }),
        );
        let notes = project(&d, "notes");
        assert!(
            d.scores.contains(&(notes.id.clone(), 39.5)),
            "{:?}",
            d.scores
        );
    }

    #[test]
    fn zoxide_all_adds_plain_directories_once_and_never_system_or_hidden_ones() {
        let d = run(&visited(), &cfg(|c| c.zoxide = ZoxideMode::All));
        assert_eq!(
            project_names(&d),
            ["api", "api-fix", "notes", "repo"],
            "{:?}",
            d.items
        );
        // drafts, drafts/old and .obsidian fold into notes; the repo under it stays
        // its own.
        let notes = project(&d, "notes");
        assert!(
            d.scores.contains(&(notes.id.clone(), 38.5)),
            "{:?}",
            d.scores
        );
        let repo = project(&d, "repo");
        assert!(d.scores.contains(&(repo.id.clone(), 1.0)), "{:?}", d.scores);
    }

    #[test]
    fn projects_ignore_keeps_a_directory_from_zoxide() {
        let d = run(
            &visited(),
            &cfg(|c| {
                c.zoxide = ZoxideMode::All;
                c.ignore = vec!["notes".into()];
            }),
        );
        assert_eq!(project_names(&d), ["api", "api-fix"], "{:?}", d.items);
    }

    #[test]
    fn a_named_directory_in_a_hidden_place_still_gets_its_score() {
        let d = run(
            &visited(),
            &cfg(|c| {
                c.entries = vec![ProjectEntry {
                    name: "pkg".into(),
                    path: "/path/to/user/.cache/paru/clone/pkg".into(),
                    startup_command: None,
                }];
            }),
        );
        let pkg = project(&d, "pkg");
        assert!(d.scores.contains(&(pkg.id.clone(), 9.0)), "{:?}", d.scores);
    }

    #[test]
    fn a_subdirectory_ranked_above_its_repo_folds_into_it() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/api", &[".git/", "crates/"])
            .with_dir("/path/to/api/crates", &["core/"])
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  80.0 /path/to/api/crates\n  10.0 /path/to/api\n"),
            );
        let d = run(&r, &cfg(|_| {}));
        assert_eq!(project_count(&d), 1, "{:?}", d.items);
        let api = project(&d, "api");
        assert!(d.scores.contains(&(api.id.clone(), 90.0)), "{:?}", d.scores);
    }

    #[test]
    fn a_sesh_session_with_a_refused_name_is_skipped_and_warned() {
        let r = FixtureRunner::new().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname = \"-dash\"\npath = \"/path/to/d\"\n[[session]]\nname = \"ok\"\npath = \"/path/to/o\"\n",
        );
        let d = run(&r, &cfg(|_| {}));
        assert_eq!(project_count(&d), 1);
        assert!(
            d.warnings
                .iter()
                .any(|w| w.contains("-dash") && w.contains("skipped")),
            "{:?}",
            d.warnings
        );
    }

    #[test]
    fn zoxide_off_asks_nothing() {
        let d = run(
            &fixture(),
            &cfg(|c| {
                c.roots = vec!["/path/to/src".into()];
                c.zoxide = ZoxideMode::Off;
            }),
        );
        assert!(d.scores.is_empty() && d.warnings.is_empty());
    }

    #[test]
    fn a_failing_zoxide_warns_and_the_scan_still_shows() {
        let r = fixture().with(
            "zoxide query --list --score",
            CommandOutput::failed(1, "no database"),
        );
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        assert!(
            d.warnings.iter().any(|w| w.starts_with("zoxide:")),
            "{:?}",
            d.warnings
        );
        assert_eq!(project_count(&d), 2);
    }

    #[test]
    fn sesh_entries_are_projects_with_their_name_and_startup_command() {
        let r = fixture().with_file(
            "/path/to/sesh.toml",
            "[default_session]\nstartup_command = \"ls\"\n[[session]]\nname = \"API (work)\"\npath = \"/path/to/src/api\"\nstartup_command = \"nvim .\"\n[[session]]\nname = \"scratch\"\npath = \"/path/to/scratch\"\n",
        );
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        let api = project(&d, "API (work)");
        assert_eq!(
            api.id.as_str(),
            "project:example.com/team/api",
            "same repo as the scan"
        );
        assert!(d.items.iter().all(|i| i.name != "api"), "named once");
        assert_eq!(
            d.startups[&("API (work)".to_owned(), "/path/to/src/api".to_owned())],
            "nvim ."
        );
        assert_eq!(
            d.startups[&("scratch".to_owned(), "/path/to/scratch".to_owned())],
            "ls",
            "the default session's"
        );
        assert_eq!(
            project(&d, "scratch").id.as_str(),
            "project:host-a:/path/to/scratch"
        );
    }

    #[test]
    fn sesh_off_and_a_missing_file_read_nothing() {
        let r = fixture().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname=\"a\"\npath=\"/p\"\n",
        );
        let off = run(&r, &cfg(|c| c.sesh = false));
        assert_eq!(project_count(&off), 0);
        let missing = run(&fixture(), &cfg(|_| {}));
        assert!(missing.warnings.is_empty());
    }

    #[test]
    fn broken_sesh_is_a_warning_naming_it() {
        let r = fixture().with_file("/path/to/sesh.toml", "[[session\n");
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        assert!(
            d.warnings.iter().any(|w| w.contains("/path/to/sesh.toml")),
            "{:?}",
            d.warnings
        );
        assert_eq!(project_count(&d), 2);
    }

    fn entry(name: &str, path: &str, startup: Option<&str>) -> ProjectEntry {
        ProjectEntry {
            name: name.into(),
            path: path.into(),
            startup_command: startup.map(Into::into),
        }
    }

    fn worktree_id<'a>(d: &'a Discovered, project: &ItemId) -> &'a ItemId {
        &d.items
            .iter()
            .find(|i| i.kind() == EntityKind::Worktree && i.parents.contains(project))
            .unwrap_or_else(|| panic!("no worktree of {project}: {:?}", d.items))
            .id
    }

    fn worktree_path(d: &Discovered, project: &ItemId) -> String {
        let id = worktree_id(d, project);
        match &d
            .items
            .iter()
            .find(|i| &i.id == id)
            .expect("worktree")
            .detail
        {
            Detail::Worktree { path, .. } => path.clone(),
            other => panic!("not a worktree: {other:?}"),
        }
    }

    #[test]
    fn config_entries_win_over_sesh_for_the_same_name_and_directory() {
        let r = fixture().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname = \"mine\"\npath = \"/path/to/p\"\nstartup_command = \"a\"\n",
        );
        let d = run(
            &r,
            &cfg(|c| c.entries = vec![entry("mine", "/path/to/p", None)]),
        );
        assert_eq!(project_count(&d), 1);
        project(&d, "mine");
        assert!(
            d.startups.is_empty(),
            "the winner has no command, sesh's is not mixed in"
        );
    }

    #[test]
    fn a_config_entry_and_a_sesh_session_with_other_names_on_one_directory_both_show() {
        let r = fixture().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname = \"from sesh\"\npath = \"/path/to/p\"\nstartup_command = \"a\"\n",
        );
        let d = run(
            &r,
            &cfg(|c| c.entries = vec![entry("mine", "/path/to/p", None)]),
        );
        assert_eq!(project_count(&d), 2);
        // The config entry comes first, so it keeps the directory's ids.
        assert_eq!(project(&d, "mine").id.as_str(), "project:host-a:/path/to/p");
        let sesh = project(&d, "from sesh");
        assert_eq!(sesh.id.as_str(), "project:host-a:/path/to/p#from sesh");
        assert_eq!(worktree_path(&d, &sesh.id), "/path/to/p");
        assert_eq!(d.startups.len(), 1, "{:?}", d.startups);
        assert_eq!(
            d.startups[&("from sesh".to_owned(), "/path/to/p".to_owned())],
            "a"
        );
        tde_core::Graph::build(d.items).expect("graph");
    }

    #[test]
    fn two_sesh_sessions_on_one_directory_are_two_projects_with_their_own_startups() {
        let r = fixture()
            .with_dir("/path/to/notes", &["a.md"])
            .with_file(
                "/path/to/sesh.toml",
                "[[session]]\nname = \"notes\"\npath = \"/path/to/notes\"\nstartup_command = \"ls\"\n[[session]]\nname = \"reviews\"\npath = \"/path/to/notes/\"\nstartup_command = \"echo reviews\"\n[[session]]\nname = \"reviews\"\npath = \"/path/to/notes\"\nstartup_command = \"not me\"\n",
            )
            .with(
                "zoxide query --list --score",
                CommandOutput::ok("  50.0 /path/to/notes
   5.0 /path/to/notes/sub
"),
            );
        let d = run(&r, &cfg(|_| {}));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        assert_eq!(project_count(&d), 2, "{:?}", d.items);
        let host = HostId::new(HOST);
        // The first keeps the ids a directory named once has.
        let notes = project(&d, "notes").id.clone();
        assert_eq!(notes.as_str(), "project:host-a:/path/to/notes");
        assert_eq!(
            worktree_id(&d, &notes),
            &ItemId::on_host(EntityKind::Worktree, &host, "/path/to/notes")
        );
        let reviews = project(&d, "reviews").id.clone();
        assert_eq!(reviews.as_str(), "project:host-a:/path/to/notes#reviews");
        assert_eq!(
            worktree_id(&d, &reviews).as_str(),
            "worktree:host-a:/path/to/notes#reviews"
        );
        assert_eq!(
            worktree_path(&d, &reviews),
            "/path/to/notes",
            "the real directory"
        );
        let startup =
            |name: &str| d.startups[&(name.to_owned(), "/path/to/notes".to_owned())].clone();
        assert_eq!(startup("notes"), "ls");
        assert_eq!(
            startup("reviews"),
            "echo reviews",
            "the first reviews wins over the repeat"
        );
        assert_eq!(d.startups.len(), 2);
        // zoxide's score folds into the first name only.
        assert_eq!(d.scores, [(notes, 55.0)]);
        tde_core::Graph::build(d.items).expect("graph");
    }

    #[test]
    fn a_second_name_for_a_scanned_repo_keeps_the_root_and_leaves_the_remote_id_alone() {
        let r = fixture().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname = \"api\"\npath = \"/path/to/src/api\"\n[[session]]\nname = \"api logs\"\npath = \"/path/to/src/api\"\nstartup_command = \"tail -f log\"\n",
        );
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        let api = project(&d, "api");
        assert_eq!(api.id.as_str(), "project:example.com/team/api");
        let logs = project(&d, "api logs");
        assert_eq!(logs.id.as_str(), "project:host-a:/path/to/src/api#api logs");
        assert_eq!(logs.parents, api.parents, "under the same root");
        assert!(
            matches!(&logs.detail, Detail::Project { remote: Some(r) } if r.contains("team/api")),
            "the remote is kept, for matching: {:?}",
            logs.detail
        );
        let g = tde_core::Graph::build(d.items.clone()).expect("graph");
        assert_eq!(g.clones(&api.id).len(), 1, "not a clone of the remote");
    }

    #[test]
    fn a_second_name_that_spells_another_directory_is_skipped_and_warned() {
        let r = FixtureRunner::new().with_file(
            "/path/to/sesh.toml",
            "[[session]]\nname = \"a\"\npath = \"/path/to/p\"\n[[session]]\nname = \"b\"\npath = \"/path/to/p\"\n[[session]]\nname = \"odd\"\npath = \"/path/to/p#b\"\n",
        );
        let d = run(&r, &cfg(|_| {}));
        assert_eq!(project_count(&d), 2, "{:?}", d.items);
        project(&d, "a");
        project(&d, "odd");
        assert!(
            d.warnings.iter().any(|w| w.contains("b in /path/to/p")),
            "{:?}",
            d.warnings
        );
        tde_core::Graph::build(d.items).expect("graph");
    }

    #[test]
    fn entry_paths_resolve_against_the_config_file() {
        let d = run(
            &FixtureRunner::new(),
            &cfg(|c| {
                c.entries = vec![ProjectEntry {
                    name: "rel".into(),
                    path: "scratch".into(),
                    startup_command: None,
                }];
            }),
        );
        assert!(d.items.iter().any(
            |i| matches!(&i.detail, Detail::Worktree { path, .. } if path == "/path/to/scratch")
        ));
    }

    #[test]
    fn two_clones_of_one_remote_are_one_project() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/src", &["api/", "api2/"])
            .with_dir("/path/to/src/api", &[".git/"])
            .with_dir("/path/to/src/api2", &[".git/"])
            .with_file(
                "/path/to/src/api/.git/config",
                "[remote \"origin\"]\nurl = https://example.com/team/api\n",
            )
            .with_file(
                "/path/to/src/api2/.git/config",
                "[remote \"origin\"]\nurl = git@example.com:team/api.git\n",
            );
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        let g = tde_core::Graph::build(d.items).expect("graph");
        let id = ItemId::project("https://example.com/team/api").expect("id");
        assert_eq!(g.clones(&id).len(), 2);
    }

    #[test]
    fn a_linked_worktree_asks_git_for_its_remote() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/src", &["wt/"])
            .with_dir("/path/to/src/wt", &[".git"])
            .with(
                "git -C /path/to/src/wt config --get remote.origin.url",
                CommandOutput::ok("git@example.com:team/api.git\n"),
            );
        let d = run(&r, &cfg(|c| c.roots = vec!["/path/to/src".into()]));
        assert_eq!(
            project(&d, "wt").id.as_str(),
            "project:example.com/team/api"
        );
    }

    #[test]
    fn origin_url_reads_only_origin() {
        let text = "[remote \"upstream\"]\n\turl = https://example.com/x/y\n[remote \"origin\"]\n\tfetch = +refs/heads/*\n\turl = https://example.com/a/b\n";
        assert_eq!(origin_url(text).as_deref(), Some("https://example.com/a/b"));
        assert_eq!(origin_url("[remote \"upstream\"]\nurl = u\n"), None);
        // As `git config --get` reads it.
        let odd = "[remote \"origin\"]\n\tURL = \"git@example.com:a/b.git\" # old\n\turl = git@example.com:c/d.git ; new\n";
        assert_eq!(origin_url(odd).as_deref(), Some("git@example.com:c/d.git"));
    }

    #[test]
    fn a_linked_worktree_reads_origin_from_the_shared_config() {
        let r = FixtureRunner::new()
            .with_dir("/path/to/wt/lint", &[".git"])
            .with_file(
                "/path/to/wt/lint/.git",
                "gitdir: /path/to/api/.git/worktrees/lint\n",
            )
            .with_file("/path/to/api/.git/worktrees/lint/commondir", "../..\n")
            .with_file(
                "/path/to/api/.git/config",
                "[remote \"origin\"]\n\turl = git@example.com:team/api.git\n",
            );
        let d = run(
            &r,
            &cfg(|c| {
                c.entries = vec![ProjectEntry {
                    name: "lint".into(),
                    path: "/path/to/wt/lint".into(),
                    startup_command: None,
                }];
            }),
        );
        assert_eq!(
            project(&d, "lint").id.as_str(),
            "project:example.com/team/api"
        );
    }
}
