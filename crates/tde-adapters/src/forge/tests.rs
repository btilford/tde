use super::*;
use crate::{CommandOutput, FixtureRunner};

const DIR: &str = "/path/to/api";

fn ok(stdout: &str) -> CommandOutput {
    CommandOutput::ok(stdout)
}

#[test]
fn a_gitlab_mr_reads_its_state_draft_and_pipeline() {
    let r = FixtureRunner::new()
        .with(
            "in /path/to/api: glab mr view 36 -F json",
            ok(r#"{"state": "opened", "draft": false, "web_url": "https://example.com/team/api/-/merge_requests/36",
                   "head_pipeline": {"status": "success"}}"#),
        )
        .with(
            "in /path/to/api: glab mr view 37 -F json",
            ok(r#"{"state": "opened", "draft": true, "head_pipeline": {"status": "running"}}"#),
        )
        .with(
            "in /path/to/api: glab mr view 38 -F json",
            ok(r#"{"state": "merged", "head_pipeline": {"status": "failed"}}"#),
        )
        .with(
            "in /path/to/api: glab mr view 39 -F json",
            ok(r#"{"state": "closed", "head_pipeline": null}"#),
        );
    let s = change_status(&r, DIR, "!36").expect("read");
    assert_eq!(s.state, ChangeState::Open);
    assert_eq!(s.pipeline, Some(Pipeline::Passed));
    assert_eq!(
        s.url.as_deref(),
        Some("https://example.com/team/api/-/merge_requests/36")
    );
    let s = change_status(&r, DIR, "!37").expect("read");
    assert_eq!(
        (s.state, s.pipeline),
        (ChangeState::Draft, Some(Pipeline::Running))
    );
    let s = change_status(&r, DIR, "!38").expect("read");
    assert_eq!(
        (s.state, s.pipeline),
        (ChangeState::Merged, Some(Pipeline::Failed))
    );
    let s = change_status(&r, DIR, "!39").expect("read");
    assert_eq!((s.state, s.pipeline), (ChangeState::Closed, None));
}

#[test]
fn a_github_pr_takes_its_checks_together() {
    let pr = |n: &str, json: &str| {
        (
            format!("in /path/to/api: gh pr view {n} --json state,isDraft,statusCheckRollup,url"),
            ok(json),
        )
    };
    let cases = [
        pr(
            "1",
            r#"{"state": "OPEN", "isDraft": false, "url": "https://example.com/team/api/pull/1",
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}, {"state": "SUCCESS"}]}"#,
        ),
        pr(
            "2",
            r#"{"state": "OPEN", "isDraft": true,
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}, {"status": "IN_PROGRESS", "conclusion": ""}]}"#,
        ),
        pr(
            "3",
            r#"{"state": "OPEN", "isDraft": false,
            "statusCheckRollup": [{"status": "IN_PROGRESS"}, {"status": "COMPLETED", "conclusion": "FAILURE"}]}"#,
        ),
        pr(
            "4",
            r#"{"state": "MERGED", "isDraft": false, "statusCheckRollup": []}"#,
        ),
        pr(
            "5",
            r#"{"state": "OPEN", "statusCheckRollup": [{"state": "ERROR"}]}"#,
        ),
    ];
    let r = cases
        .into_iter()
        .fold(FixtureRunner::new(), |r, (k, v)| r.with(&k, v));
    let got = |n: &str| {
        let s = change_status(&r, DIR, &format!("#{n}")).expect("read");
        (s.state, s.pipeline)
    };
    assert_eq!(got("1"), (ChangeState::Open, Some(Pipeline::Passed)));
    assert_eq!(got("2"), (ChangeState::Draft, Some(Pipeline::Running)));
    assert_eq!(
        got("3"),
        (ChangeState::Open, Some(Pipeline::Failed)),
        "a failure wins"
    );
    assert_eq!(
        got("4"),
        (ChangeState::Merged, None),
        "no checks, no verdict"
    );
    assert_eq!(got("5"), (ChangeState::Open, Some(Pipeline::Failed)));
}

#[test]
fn a_change_that_cannot_be_read_is_none() {
    let r = FixtureRunner::new()
        .with(
            "in /path/to/api: glab mr view 36 -F json",
            CommandOutput::failed(1, "glab: not logged in\n"),
        )
        .with("in /path/to/api: glab mr view 37 -F json", ok("not json"));
    assert_eq!(change_status(&r, DIR, "!36"), None, "not logged in");
    assert_eq!(change_status(&r, DIR, "!37"), None, "does not parse");
    assert_eq!(change_status(&r, DIR, "!38"), None, "glab missing");
    // Ids that are not a change request's never reach a CLI.
    for id in ["", "!", "!3a", "36", "%36", "#-1", "!36 --web"] {
        assert_eq!(change_status(&r, DIR, id), None, "{id:?}");
    }
}

const COMMON: &str = "git -C /path/to/api rev-parse --path-format=absolute --git-common-dir";

#[test]
fn a_gh_stack_gives_the_branch_place_and_pr() {
    let r = FixtureRunner::new()
        .with(COMMON, ok("/path/to/api/.git\n"))
        .with_file("/path/to/api/.git/gh-stack", "{}")
        .with(
            "in /path/to/api: gh stack view --json",
            ok(r#"{"trunk": "main", "currentBranch": "b2", "branches": [
                {"name": "b1", "isCurrent": false, "pr": {"number": 41, "state": "MERGED"}},
                {"name": "b2", "isCurrent": true, "pr": {"number": 42, "state": "OPEN"}},
                {"name": "b3", "isCurrent": false}
            ]}"#),
        );
    assert_eq!(
        gh_stack(&r, DIR),
        Some(GhStack {
            at: 2,
            of: 3,
            pr: Some("#42".to_owned()),
        })
    );
}

#[test]
fn no_gh_stack_runs_nothing() {
    // No catalog in the common dir: `gh stack` is never run (no fixture for it).
    let r = FixtureRunner::new().with(COMMON, ok("/path/to/api/.git\n"));
    assert_eq!(gh_stack(&r, DIR), None);
    // A catalog, but this branch is in no stack: `gh stack` exits 2.
    let r = r.with_file("/path/to/api/.git/gh-stack", "{}").with(
        "in /path/to/api: gh stack view --json",
        CommandOutput::failed(2, "current branch is not part of a stack\n"),
    );
    assert_eq!(gh_stack(&r, DIR), None);
    // No branch marked current.
    assert_eq!(
        parse_gh_stack(&serde_json::json!({"branches": [{"name": "b1"}]})),
        None
    );
}
