//! What the forge says of a branch's change request, and where the branch sits in a
//! `gh stack`: for the status bar, which otherwise knows a change only by the id
//! git-spice recorded (`!36`, `#12`) and a stack only from git-spice.
//!
//! - A GitLab MR (`!36`) is read with `glab mr view 36 -F json`, a GitHub PR (`#12`)
//!   with `gh pr view 12 --json state,isDraft,statusCheckRollup,url`, each run in
//!   the checkout so the CLI finds the project from its remote, with the user's own
//!   login. Read only.
//! - A gh stack ([github/gh-stack](https://github.com/github/gh-stack)) is read
//!   with `gh stack view --json`, only where the repo has one: git's common dir
//!   holds a `gh-stack` file. Anywhere else nothing is run.
//!
//! Anything that fails, is missing or does not parse is `None`: the bar keeps what
//! it had.

use serde_json::Value;

use crate::Runner;

/// A change request's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeState {
    /// Open and ready for review.
    Open,
    /// Open as a draft.
    Draft,
    /// Merged.
    Merged,
    /// Closed without a merge.
    Closed,
}

/// A change request's pipeline or checks, taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline {
    /// Every check passed.
    Passed,
    /// One failed (or was canceled or timed out).
    Failed,
    /// One is still running or waiting.
    Running,
}

/// What the forge says of a change request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeStatus {
    /// Its state.
    pub state: ChangeState,
    /// Its pipeline, when it has one.
    pub pipeline: Option<Pipeline>,
    /// Its web page.
    pub url: Option<String>,
}

/// The status of the change request `change` (`!36` on GitLab, `#12` on GitHub) of
/// the checkout at `dir`. `None` when the CLI is missing, not logged in, fails, or
/// says something that does not parse.
pub fn change_status(runner: &dyn Runner, dir: &str, change: &str) -> Option<ChangeStatus> {
    let (kind, n) = change.split_at_checked(1)?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (program, args): (&str, Vec<&str>) = match kind {
        "!" => ("glab", vec!["mr", "view", n, "-F", "json"]),
        "#" => (
            "gh",
            vec![
                "pr",
                "view",
                n,
                "--json",
                "state,isDraft,statusCheckRollup,url",
            ],
        ),
        _ => return None,
    };
    let out = runner.run_in(dir, program, &args).ok()?;
    if out.code != Some(0) {
        return None;
    }
    let v: Value = serde_json::from_str(&out.stdout).ok()?;
    if kind == "!" { gitlab(&v) } else { github(&v) }
}

/// `glab mr view -F json`: `state` (`opened`, `merged`, `closed`, `locked`),
/// `draft`, `web_url`, and `head_pipeline.status`.
fn gitlab(v: &Value) -> Option<ChangeStatus> {
    let draft = v.get("draft").and_then(Value::as_bool).unwrap_or(false);
    let state = match v.get("state")?.as_str()? {
        "opened" | "locked" if draft => ChangeState::Draft,
        "opened" | "locked" => ChangeState::Open,
        "merged" => ChangeState::Merged,
        "closed" => ChangeState::Closed,
        _ => return None,
    };
    let pipeline = v
        .get("head_pipeline")
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str)
        .and_then(|s| match s {
            "success" => Some(Pipeline::Passed),
            "failed" | "canceled" => Some(Pipeline::Failed),
            "running"
            | "pending"
            | "created"
            | "preparing"
            | "waiting_for_resource"
            | "scheduled"
            | "manual" => Some(Pipeline::Running),
            // `skipped` and anything new: no verdict.
            _ => None,
        });
    Some(ChangeStatus {
        state,
        pipeline,
        url: v.get("web_url").and_then(Value::as_str).map(str::to_owned),
    })
}

/// `gh pr view --json state,isDraft,statusCheckRollup,url`: `state` (`OPEN`,
/// `MERGED`, `CLOSED`) and the checks, each a check run (`status`, `conclusion`) or
/// a commit status (`state`).
fn github(v: &Value) -> Option<ChangeStatus> {
    let draft = v.get("isDraft").and_then(Value::as_bool).unwrap_or(false);
    let state = match v.get("state")?.as_str()? {
        "OPEN" if draft => ChangeState::Draft,
        "OPEN" => ChangeState::Open,
        "MERGED" => ChangeState::Merged,
        "CLOSED" => ChangeState::Closed,
        _ => return None,
    };
    let checks = v
        .get("statusCheckRollup")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let verdict = |c: &Value| -> Pipeline {
        let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
        match (s("status"), s("conclusion"), s("state")) {
            (
                _,
                "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE",
                _,
            )
            | (_, _, "FAILURE" | "ERROR") => Pipeline::Failed,
            ("COMPLETED", _, _) | (_, _, "SUCCESS") => Pipeline::Passed,
            _ => Pipeline::Running,
        }
    };
    let verdicts: Vec<Pipeline> = checks.iter().map(verdict).collect();
    let pipeline = if verdicts.is_empty() {
        None
    } else if verdicts.contains(&Pipeline::Failed) {
        Some(Pipeline::Failed)
    } else if verdicts.contains(&Pipeline::Running) {
        Some(Pipeline::Running)
    } else {
        Some(Pipeline::Passed)
    };
    Some(ChangeStatus {
        state,
        pipeline,
        url: v.get("url").and_then(Value::as_str).map(str::to_owned),
    })
}

/// Where the checked-out branch sits in a gh stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhStack {
    /// Its place, from the bottom (next to trunk), from 1.
    pub at: usize,
    /// How many branches the stack has.
    pub of: usize,
    /// Its PR as `#12`, when it has one.
    pub pr: Option<String>,
}

/// The gh stack the branch checked out at `dir` is in. `None` when the repo has no
/// gh stack (nothing is run then), the branch is not in one, or `gh stack` is
/// missing or fails.
pub fn gh_stack(runner: &dyn Runner, dir: &str) -> Option<GhStack> {
    let common = runner
        .stdout(
            "git",
            &[
                "-C",
                dir,
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
            ],
        )
        .ok()?;
    let catalog = std::path::Path::new(common.trim()).join("gh-stack");
    runner.read(catalog.to_str()?).ok()?;
    let out = runner
        .run_in(dir, "gh", &["stack", "view", "--json"])
        .ok()?;
    if out.code != Some(0) {
        return None;
    }
    parse_gh_stack(&serde_json::from_str(&out.stdout).ok()?)
}

/// `gh stack view --json`: `branches` from the bottom, the current one `isCurrent`,
/// each with its `pr` (`number`) when it has one.
fn parse_gh_stack(v: &Value) -> Option<GhStack> {
    let branches = v.get("branches")?.as_array()?;
    let at = branches
        .iter()
        .position(|b| b.get("isCurrent").and_then(Value::as_bool) == Some(true))?;
    let pr = branches[at]
        .get("pr")
        .and_then(|p| p.get("number"))
        .and_then(Value::as_u64)
        .map(|n| format!("#{n}"));
    Some(GhStack {
        at: at + 1,
        of: branches.len(),
        pr,
    })
}

#[cfg(test)]
mod tests;
