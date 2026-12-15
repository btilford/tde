//! What git knows of a row's directory, for custom actions
//! ([`tde_core::custom_actions::Facts`]): the checkout, its branch and `origin`, and
//! the branch's change request as git-spice recorded it. Read only, by running git
//! (and git-spice) through a [`Runner`].
//!
//! And the ways to a remote row's host ([`Reachable`]): the host labels Rex knows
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

/// The host names an ssh config's `Host` lines name (`Host a b`, `Host=a`, any
/// case): the hosts `ssh <name>` reaches as the config says. A pattern (`*`, `?`)
/// and a negation (`!a`) name no one host and are left out; `Match` blocks and
/// `Include`d files are not read.
pub fn ssh_config_hosts(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(i) = line.find(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let (keyword, rest) = line.split_at(i);
        if !keyword.eq_ignore_ascii_case("host") {
            continue;
        }
        let rest = rest.trim_start().strip_prefix('=').unwrap_or(rest);
        for name in rest.split_whitespace() {
            if name.starts_with('#') {
                break;
            }
            let name = name.trim_matches('"');
            if !name.is_empty() && !name.contains(['*', '?', '!']) {
                out.insert(name.to_owned());
            }
        }
    }
    out
}

/// The ssh config tde reads `Host` names from: `~/.ssh/config`.
pub fn ssh_config_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".ssh").join("config"))
}

/// [`Facts`] from git ([`GitFacts`]) and the ways to a remote row's host: the
/// labels `rex hosts` lists, and the `Host` names of the ssh config at
/// `ssh_config`. Both are read once, the first time a remote row asks.
#[derive(Debug)]
pub struct Reachable<R> {
    git: GitFacts<R>,
    ssh_config: Option<PathBuf>,
    hosts: OnceLock<(BTreeSet<String>, BTreeSet<String>)>,
}

impl<R: Runner> Reachable<R> {
    /// Git and Rex through `runner`; the ssh config read from `ssh_config` (none:
    /// no ssh host is known).
    pub fn new(runner: R, ssh_config: Option<PathBuf>) -> Self {
        Self {
            git: GitFacts(runner),
            ssh_config,
            hosts: OnceLock::new(),
        }
    }

    fn hosts(&self) -> &(BTreeSet<String>, BTreeSet<String>) {
        self.hosts.get_or_init(|| {
            let rex = crate::mux::rex::host_labels(&self.git.0)
                .unwrap_or_default()
                .into_iter()
                .collect();
            let ssh = self
                .ssh_config
                .as_deref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| ssh_config_hosts(&t))
                .unwrap_or_default();
            (rex, ssh)
        })
    }
}

impl<R: Runner> Facts for Reachable<R> {
    fn checkout(&self, dir: &str) -> Option<Checkout> {
        self.git.checkout(dir)
    }

    fn change(&self, dir: &str) -> Option<String> {
        self.git.change(dir)
    }

    fn reach(&self, host: &str) -> Reach {
        let (rex, ssh) = self.hosts();
        Reach {
            rex: rex.contains(host),
            ssh: ssh.contains(host),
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

    #[test]
    fn hosts_are_reached_through_rex_labels_and_a_scratch_ssh_config() {
        let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp"))
            .join(format!("tde-ssh-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        let config = dir.join("config");
        std::fs::write(&config, "Host my-host\n  HostName 192.0.2.10\nHost *\n").expect("written");
        let r = FixtureRunner::new().with(
            "rex hosts --json --autostart=false",
            CommandOutput::ok(r#"[{"label": "host-b"}]"#),
        );
        let facts = Reachable::new(r, Some(config));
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
        let none = Reachable::new(FixtureRunner::new(), Some(dir.join("missing")));
        assert_eq!(none.reach("my-host"), Reach::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
