//! A roster repo whose origin has no commits yet: cloning works, but there is
//! no default branch. It must not take the other repos down with it.

mod common;

use common::{Fixture, REPO, TestResult, git};
use ws::branch::IssueType;
use ws::cmd::Report;
use ws::cmd::create::CreateOutcome;
use ws::cmd::list::{RepoState, list};
use ws::cmd::sync::{SyncOutcome, sync};
use ws::error::Exit;
use ws::workspace::Canonical;

// Second in the roster after REPO, so reports have it at index 1.
const EMPTY: &str = "repo-empty";

#[test]
fn empty_origin_is_a_state_not_an_error() -> TestResult {
    let f = Fixture::new()?;
    f.add_empty(EMPTY)?;

    let r = list(&f.ws()?)?;
    assert!(matches!(&r.repos[1].state, RepoState::Empty));
    assert!(matches!(&r.repos[0].state, RepoState::Cloned(_)));
    assert_eq!(r.exit(), Exit::Ok);
    let json = serde_json::to_value(&r)?;
    assert_eq!(json["repos"][1]["state"], "empty");

    let s = sync(&f.ws()?)?;
    assert!(matches!(&s.repos[1].outcome, SyncOutcome::Empty));
    assert!(matches!(&s.repos[0].outcome, SyncOutcome::UpToDate { .. }));
    assert_eq!(s.exit(), Exit::Ok);

    // Commands that need a default branch say why, on that repo.
    let r = f.start("s", IssueType::Spike, &[], &[EMPTY])?;
    assert!(matches!(
        &r.worktrees[0].outcome,
        CreateOutcome::Failed(e) if e.error.kind == "workspace.empty_origin"
            && e.error.message.contains(EMPTY)
    ));
    Ok(())
}

// Once someone pushes, sync fast-forwards the unborn HEAD and the repo is an
// ordinary one.
#[test]
fn first_push_makes_it_a_normal_repo() -> TestResult {
    let f = Fixture::new()?;
    f.add_empty(EMPTY)?;
    let sha = f.push_first_commit(EMPTY)?;

    let s = sync(&f.ws()?)?;
    assert!(matches!(
        &s.repos[1].outcome,
        SyncOutcome::FastForwarded { commits: 1, .. }
    ));
    assert_eq!(
        git(&f.root.join("repos").join(EMPTY), &["rev-parse", "HEAD"])?,
        sha
    );

    let r = list(&f.ws()?)?;
    assert!(matches!(
        &r.repos[1].state,
        RepoState::Cloned(facts) if facts.canonical == Canonical::Ok && facts.behind == 0
    ));
    Ok(())
}

// Anything else that goes wrong in one repo shows up on that repo.
#[test]
fn broken_repo_fails_alone() -> TestResult {
    let f = Fixture::with(&[(REPO, ""), ("repo-b", "")])?;
    let b = f.root.join("repos").join("repo-b");
    git(&b, &["update-ref", "-d", "refs/remotes/origin/HEAD"])?;
    git(&b, &["branch", "-m", "main", "other"])?;
    git(&b, &["update-ref", "-d", "refs/remotes/origin/main"])?;
    git(
        &b,
        &[
            "update-ref",
            "refs/remotes/origin/feature",
            "refs/heads/other",
        ],
    )?;

    let r = list(&f.ws()?)?;
    assert!(matches!(&r.repos[0].state, RepoState::Cloned(_)));
    let RepoState::Failed(failure) = &r.repos[1].state else {
        return Err(format!("{:?}", r.repos[1].state).into());
    };
    assert!(
        failure.error.message.contains("repo-b"),
        "{}",
        failure.error.message
    );
    assert_eq!(r.exit(), Exit::Incomplete);
    Ok(())
}
