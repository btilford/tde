//! What git knows of a row's directory, for custom actions
//! ([`tde_core::custom_actions::Facts`]): the checkout, its branch and `origin`, and
//! the branch's change request as git-spice recorded it. Read only, by running git
//! (and git-spice) through a [`Runner`].

use std::path::Path;

use tde_core::custom_actions::{Checkout, Facts};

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
        Some(Checkout {
            worktree: repo.worktree,
            main: repo.main,
            branch,
            remote: repo.remote,
        })
    }

    fn change(&self, dir: &str) -> Option<String> {
        let id = crate::git::spice(&self.0, Path::new(dir))?.change?;
        let n = id.trim_start_matches(['!', '#']);
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.to_owned())
    }
}

/// [`Facts`] for the sample data (`--fake`): a directory under `/path/to/src/` or
/// `/path/to/work/` is a checkout of its first part, on `main` (`feat/login` for
/// `web`), with an `origin` on GitHub (`src`) or GitLab (`work`); `api` has the
/// change request 36 and `web` 12. Anything else, and a deleted directory, is in no
/// checkout.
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
        })
    }

    fn change(&self, dir: &str) -> Option<String> {
        match dir.rsplit('/').next()? {
            "api" => Some("36".to_owned()),
            "web" => Some("12".to_owned()),
            _ => None,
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
            }
        );
        assert!(c.is_linked());
        assert_eq!(GitFacts(FixtureRunner::new()).checkout("/nowhere"), None);
    }
}
