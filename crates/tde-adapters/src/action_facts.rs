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
