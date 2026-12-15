//! What git knows of a row's directory, for custom actions
//! ([`tde_core::custom_actions::Facts`]): the checkout, its branch and `origin`, and
//! the branch's change request as git-spice recorded it. Read only, by running git
//! (and git-spice) through a [`Runner`].
//!
//! And the ways to a remote row's host ([`LiveFacts`]): the host labels Rex knows
//! (`rex hosts`) and the `Host` names of the ssh config. Neither connects to a host.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tde_core::custom_actions::{Checkout, Facts, Forge, Reach};

use crate::Runner;
use crate::projects::link::repo_of;

/// [`Facts`] from git, through `runner`.
#[derive(Debug, Clone)]
pub struct GitFacts<R>(pub R);

impl<R: Runner> Facts for GitFacts<R> {
    fn checkout(&self, dir: &str) -> Option<Checkout> {
        let repo = repo_of(&self.0, dir)?;
        let branch = self
            .0
            .stdout(
                "git",
                &[
                    "-C",
                    &repo.worktree,
                    "--no-optional-locks",
                    "symbolic-ref",
                    "--quiet",
                    "--short",
                    "HEAD",
                ],
            )
            .ok()
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty());
        // A host whose name does not say its forge: git-spice may have been told
        // (`spice.forge.gitlab.url`). One local `git config`, no network.
        let forge = repo
            .remote
            .as_deref()
            .filter(|r| Forge::of_remote(r).is_none())
            .and_then(|r| {
                let config = self
                    .0
                    .stdout(
                        "git",
                        &[
                            "-C",
                            &repo.worktree,
                            "config",
                            "--get-regexp",
                            r"^spice\.forge\.",
                        ],
                    )
                    .ok()?;
                Forge::of_spice_config(r, &config)
            });
        Some(Checkout {
            worktree: repo.worktree,
            main: repo.main,
            branch,
            remote: repo.remote,
            forge,
        })
    }

    fn change(&self, dir: &str) -> Option<String> {
        let id = crate::git::spice(&self.0, Path::new(dir))?.change?;
        let n = id.trim_start_matches(['!', '#']);
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.to_owned())
    }
}

/// One ssh config file's lines that tde reads: the names its `Host` lines give, and
/// the paths its `Include` lines name, as written.
#[derive(Debug, Default, PartialEq, Eq)]
struct SshLines {
    hosts: Vec<String>,
    includes: Vec<String>,
}

/// The `Host` and `Include` lines of one ssh config file (any case, `Key value` or
/// `Key=value`, `"` quotes and `#` comments dropped).
fn ssh_lines(text: &str) -> SshLines {
    let mut out = SshLines::default();
    for line in text.lines() {
        let line = line.trim();
        let Some(i) = line.find(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let (keyword, rest) = line.split_at(i);
        let to = if keyword.eq_ignore_ascii_case("host") {
            &mut out.hosts
        } else if keyword.eq_ignore_ascii_case("include") {
            &mut out.includes
        } else {
            continue;
        };
        let rest = rest.trim_start();
        let rest = rest.strip_prefix('=').unwrap_or(rest);
        for word in rest.split_whitespace() {
            if word.starts_with('#') {
                break;
            }
            let word = word.trim_matches('"');
            if !word.is_empty() {
                to.push(word.to_owned());
            }
        }
    }
    out
}

/// The host names an ssh config's `Host` lines name (`Host a b`, `Host=a`, any
/// case): the hosts `ssh <name>` reaches as the config says. A pattern (`*`, `?`)
/// and a negation (`!a`) name no one host and are left out; `Match` blocks are not
/// read. Only `text` itself: [`ssh_config_hosts_at`] follows `Include`.
pub fn ssh_config_hosts(text: &str) -> BTreeSet<String> {
    ssh_lines(text)
        .hosts
        .into_iter()
        .filter(|n| !n.contains(['*', '?', '!']))
        .collect()
}

/// How deep `Include`s nest before tde stops following them: ssh's own limit.
const SSH_INCLUDE_DEPTH: usize = 16;

/// The `Host` names of the user ssh config at `config` ([`ssh_config_hosts`]) and
/// of every file it `Include`s, as ssh reads them: a relative path is in the
/// config's directory (`~/.ssh`), `~/` is `home`, and `*` and `?` match files
/// (sorted). A file that cannot be read is skipped, each file is read once however
/// often it is included (files that include each other would otherwise multiply),
/// and nesting stops at ssh's depth of 16.
pub fn ssh_config_hosts_at(config: &Path, home: Option<&Path>) -> BTreeSet<String> {
    struct Walk<'a> {
        dir: &'a Path,
        home: Option<&'a Path>,
        seen: BTreeSet<PathBuf>,
        out: BTreeSet<String>,
    }
    fn read(w: &mut Walk<'_>, file: &Path, depth: usize) {
        if depth > SSH_INCLUDE_DEPTH {
            return;
        }
        let Ok(real) = std::fs::canonicalize(file) else {
            return;
        };
        if !w.seen.insert(real.clone()) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(&real) else {
            return;
        };
        w.out.extend(ssh_config_hosts(&text));
        for inc in ssh_lines(&text).includes {
            let path = match (inc.strip_prefix("~/"), w.home) {
                (Some(rest), Some(h)) => h.join(rest),
                (Some(_), None) => continue,
                (None, _) if Path::new(&inc).is_absolute() => PathBuf::from(&inc),
                (None, _) => w.dir.join(&inc),
            };
            for f in glob_paths(&path) {
                read(w, &f, depth + 1);
            }
        }
    }
    let mut w = Walk {
        dir: config.parent().unwrap_or_else(|| Path::new(".")),
        home,
        seen: BTreeSet::new(),
        out: BTreeSet::new(),
    };
    read(&mut w, config, 0);
    w.out
}

/// The files `pattern` names: itself when no part has `*` or `?`, else every
/// match, part by part, sorted ([`tde_core::custom_actions::glob_match`]).
fn glob_paths(pattern: &Path) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::new()];
    for part in pattern.components() {
        let part = part.as_os_str();
        let text = part.to_string_lossy();
        if !text.contains(['*', '?']) {
            for f in &mut found {
                f.push(part);
            }
            continue;
        }
        let mut next = Vec::new();
        for dir in &found {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut names: Vec<_> = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| tde_core::custom_actions::glob_match(&text, n))
                .collect();
            names.sort();
            next.extend(names.into_iter().map(|n| dir.join(n)));
        }
        found = next;
    }
    found
}

/// The ssh config tde reads `Host` names from: `~/.ssh/config`, and the home
/// directory its `~/` means.
pub fn ssh_config_path() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)?;
    Some((home.join(".ssh").join("config"), home))
}

/// The hosts a remote row can be reached on.
#[derive(Debug, Default)]
struct KnownHosts {
    /// The labels `rex hosts` lists.
    rex: BTreeSet<String>,
    /// The ssh config's `Host` names.
    ssh: BTreeSet<String>,
}

/// The [`Facts`] of the live surfaces: git ([`GitFacts`]) for a local row, and for
/// a remote row the ways to its host, the labels `rex hosts` lists and the `Host`
/// names of the ssh config ([`ssh_config_hosts_at`]). The hosts are read once,
/// the first time a remote row asks.
#[derive(Debug)]
pub struct LiveFacts<R> {
    git: GitFacts<R>,
    /// The ssh config and the home directory its `~/` means.
    ssh_config: Option<(PathBuf, PathBuf)>,
    hosts: OnceLock<KnownHosts>,
}

impl<R: Runner> LiveFacts<R> {
    /// Git and Rex through `runner`; the ssh config read from `ssh_config`, a file
    /// and the home directory (none: no ssh host is known).
    pub fn new(runner: R, ssh_config: Option<(PathBuf, PathBuf)>) -> Self {
        Self {
            git: GitFacts(runner),
            ssh_config,
            hosts: OnceLock::new(),
        }
    }

    fn hosts(&self) -> &KnownHosts {
        self.hosts.get_or_init(|| KnownHosts {
            rex: crate::mux::rex::host_labels(&self.git.0)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            ssh: self
                .ssh_config
                .as_ref()
                .map(|(config, home)| ssh_config_hosts_at(config, Some(home)))
                .unwrap_or_default(),
        })
    }
}

impl<R: Runner> Facts for LiveFacts<R> {
    fn checkout(&self, dir: &str) -> Option<Checkout> {
        self.git.checkout(dir)
    }

    fn change(&self, dir: &str) -> Option<String> {
        self.git.change(dir)
    }

    fn reach(&self, host: &str) -> Reach {
        let known = self.hosts();
        Reach {
            rex: known.rex.contains(host),
            ssh: known.ssh.contains(host),
        }
    }
}

/// [`Facts`] for the sample data (`--fake`): a directory under `/path/to/src/` or
/// `/path/to/work/` is a checkout of its first part, on `main` (`feat/login` for
/// `web`), with an `origin` on GitHub (`src`) or GitLab (`work`); `api` has the
/// change request 36 and `web` 12. Anything else, and a deleted directory, is in no
/// checkout. `host-b` is a Rex host, and `host-b` and `host-c` are ssh `Host`s.
#[derive(Debug, Clone, Copy, Default)]
pub struct SampleFacts;

impl Facts for SampleFacts {
    fn checkout(&self, dir: &str) -> Option<Checkout> {
        let (root, forge) = [
            ("/path/to/src/", "https://github.com/example/"),
            ("/path/to/work/", "https://gitlab.example.com/work/"),
        ]
        .into_iter()
        .find(|(root, _)| dir.starts_with(root))?;
        if dir.ends_with(" (deleted)") {
            return None;
        }
        let name = dir[root.len()..]
            .split('/')
            .next()
            .filter(|n| !n.is_empty())?;
        let top = format!("{root}{name}");
        Some(Checkout {
            worktree: top.clone(),
            main: top,
            branch: Some(if name == "web" { "feat/login" } else { "main" }.to_owned()),
            remote: Some(format!("{forge}{name}.git")),
            forge: None,
        })
    }

    fn change(&self, dir: &str) -> Option<String> {
        match dir.rsplit('/').next()? {
            "api" => Some("36".to_owned()),
            "web" => Some("12".to_owned()),
            _ => None,
        }
    }

    fn reach(&self, host: &str) -> Reach {
        Reach {
            rex: host == "host-b",
            ssh: matches!(host, "host-b" | "host-c"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    #[test]
    fn a_checkout_has_its_top_main_clone_branch_and_origin() {
        let r = FixtureRunner::new()
            .with(
                "git -C /path/to/api-feat/src --no-optional-locks rev-parse \
                 --path-format=absolute --show-toplevel --git-common-dir",
                CommandOutput::ok("/path/to/api-feat\n/path/to/api/.git\n"),
            )
            .with_file(
                "/path/to/api/.git/config",
                "[remote \"origin\"]\n\turl = https://github.com/team/api.git\n",
            )
            .with(
                "git -C /path/to/api-feat --no-optional-locks symbolic-ref --quiet --short HEAD",
                CommandOutput::ok("feat/x\n"),
            );
        let c = GitFacts(r)
            .checkout("/path/to/api-feat/src")
            .expect("a checkout");
        assert_eq!(
            c,
            Checkout {
                worktree: "/path/to/api-feat".to_owned(),
                main: "/path/to/api".to_owned(),
                branch: Some("feat/x".to_owned()),
                remote: Some("https://github.com/team/api.git".to_owned()),
                forge: None,
            }
        );
        assert!(c.is_linked());
        assert_eq!(GitFacts(FixtureRunner::new()).checkout("/nowhere"), None);
    }

    #[test]
    fn a_self_hosted_origin_takes_its_forge_from_git_spices_config() {
        let r = FixtureRunner::new()
            .with(
                "git -C /path/to/api --no-optional-locks rev-parse \
                 --path-format=absolute --show-toplevel --git-common-dir",
                CommandOutput::ok("/path/to/api\n/path/to/api/.git\n"),
            )
            .with_file(
                "/path/to/api/.git/config",
                "[remote \"origin\"]\n\turl = git@git.example.com:team/api.git\n",
            )
            .with(
                "git -C /path/to/api config --get-regexp ^spice\\.forge\\.",
                CommandOutput::ok("spice.forge.gitlab.url https://git.example.com\n"),
            );
        let c = GitFacts(r).checkout("/path/to/api").expect("a checkout");
        assert_eq!(c.forge, Some(Forge::Gitlab));
    }

    #[test]
    fn ssh_config_hosts_are_its_host_names_without_patterns_or_match_blocks() {
        let text = "\
# a comment naming Host not-me
Host my-host other.example.com
  HostName 192.0.2.10
  User me
host=lower
HOST \"quoted\" # trailing comment
Host *.example.com web-? !blocked
Host *
  ServerAliveInterval 30
Match host match-only exec \"true\"
  User nobody
HostName not-a-host
Include other.conf
";
        let hosts = ssh_config_hosts(text);
        assert_eq!(
            hosts.into_iter().collect::<Vec<_>>(),
            ["lower", "my-host", "other.example.com", "quoted"]
        );
    }

    /// A scratch directory under the workspace's `target/`.
    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
            .join(format!("tde-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn hosts_are_reached_through_rex_labels_and_a_scratch_ssh_config() {
        let home = scratch("ssh-config");
        std::fs::create_dir_all(home.join(".ssh")).expect("dir");
        let config = home.join(".ssh/config");
        std::fs::write(&config, "Host my-host\n  HostName 192.0.2.10\nHost *\n").expect("written");
        let r = FixtureRunner::new().with(
            "rex hosts --json --autostart=false",
            CommandOutput::ok(r#"[{"label": "host-b"}]"#),
        );
        let facts = LiveFacts::new(r, Some((config, home.clone())));
        assert_eq!(
            facts.reach("my-host"),
            Reach {
                rex: false,
                ssh: true
            }
        );
        assert_eq!(
            facts.reach("host-b"),
            Reach {
                rex: true,
                ssh: false
            }
        );
        assert_eq!(
            facts.reach("192.0.2.10"),
            Reach::default(),
            "no plain names"
        );
        // No rex and no ssh config: nothing is reachable.
        let none = LiveFacts::new(
            FixtureRunner::new(),
            Some((home.join("missing"), home.clone())),
        );
        assert_eq!(none.reach("my-host"), Reach::default());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn includes_are_followed_relative_to_the_ssh_directory_by_glob_and_from_home() {
        let home = scratch("ssh-include");
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(ssh.join("config.d")).expect("dir");
        let write = |p: &Path, t: &str| std::fs::write(p, t).expect("written");
        write(
            &ssh.join("config"),
            "Host top\nInclude config.d/*.conf\nInclude ~/.ssh/extra \"missing\"\n\
             Match host x\n  Include nested\n",
        );
        write(&ssh.join("config.d/a.conf"), "Host from-glob-a\n");
        write(&ssh.join("config.d/b.conf"), "Host=from-glob-b\n");
        write(&ssh.join("config.d/skip.txt"), "Host not-matched\n");
        write(&ssh.join("config.d/.hidden.conf"), "Host hidden\n");
        write(&ssh.join("extra"), "Host from-home\n");
        write(&ssh.join("nested"), "Host from-match\n");
        let hosts = ssh_config_hosts_at(&ssh.join("config"), Some(&home));
        assert_eq!(
            hosts.into_iter().collect::<Vec<_>>(),
            [
                "from-glob-a",
                "from-glob-b",
                "from-home",
                "from-match",
                "top"
            ]
        );
        // `~/` with no home is skipped, not read from here.
        let hosts = ssh_config_hosts_at(&ssh.join("config"), None);
        assert!(!hosts.contains("from-home"));
        // A file that includes itself stops at ssh's depth.
        write(&ssh.join("loop"), "Host looped\nInclude loop\n");
        assert_eq!(
            ssh_config_hosts_at(&ssh.join("loop"), Some(&home))
                .into_iter()
                .collect::<Vec<_>>(),
            ["looped"]
        );
        // An absolute path.
        let abs = ssh.join("extra");
        write(
            &ssh.join("abs"),
            &format!("Include {}\n", abs.to_str().expect("utf-8")),
        );
        assert!(ssh_config_hosts_at(&ssh.join("abs"), Some(&home)).contains("from-home"));
        // Files that include each other are each read once: fast, and complete.
        std::fs::create_dir_all(ssh.join("mutual")).expect("dir");
        for n in 0..6 {
            write(
                &ssh.join(format!("mutual/{n}")),
                &format!("Host mutual-{n}\nInclude mutual/*\nInclude ~/.ssh/mutual/*\n"),
            );
        }
        write(&ssh.join("ring"), "Include mutual/*\n");
        let started = std::time::Instant::now();
        let hosts = ssh_config_hosts_at(&ssh.join("ring"), Some(&home));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            hosts.into_iter().collect::<Vec<_>>(),
            (0..6).map(|n| format!("mutual-{n}")).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
