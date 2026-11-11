mod common;

use common::{Fixture, REPO, TestResult, commit, git, start_args};
use ws::branch::{ChangeType, IssueType};
use ws::cmd::create::{CreateOutcome, start};
use ws::cmd::drop::{DropReport, drop};
use ws::removal::{MergedProof, Safety};
use ws::worktree::{Basis, Keep};

fn drop_with(f: &Fixture, space: &str, merged: &[String]) -> TestResult<DropReport> {
    let proofs = merged
        .iter()
        .map(|m| m.parse::<MergedProof>())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(drop(&f.ws()?, &space.parse()?, &proofs, Safety::Checked)?)
}

#[test]
fn keeps_uncommitted_and_unpushed_work() -> TestResult {
    let f = Fixture::new()?;
    f.spike("s")?;
    let wt = f.worktree("s");

    std::fs::write(wt.join("scratch.txt"), "wip")?;
    let r = drop_with(&f, "s", &[])?;
    assert!(matches!(r.removal.kept[0].keep, Keep::Uncommitted { .. }));
    assert!(!r.removal.space_removed && wt.exists());
    std::fs::remove_file(wt.join("scratch.txt"))?;

    commit(&wt, "work.txt", "local only")?;
    let r = drop_with(&f, "s", &[])?;
    assert!(matches!(
        r.removal.kept[0].keep,
        Keep::Unpushed { commits: 1 }
    ));
    assert!(wt.exists());
    Ok(())
}

#[test]
fn clean_fresh_space_goes_with_branch_and_notes_archived() -> TestResult {
    let f = Fixture::new()?;
    f.spike("s")?;
    let r = drop_with(&f, "s", &[])?;
    assert!(r.removal.space_removed);
    assert!(matches!(r.removal.removed[0].basis, Basis::NothingUnpushed));
    assert!(r.removal.removed[0].local_branch_deleted);
    assert!(f.root.join("spaces/.archive/s.md").is_file());
    assert_eq!(
        git(
            &f.root.join("repos").join(REPO),
            &["branch", "--list", "private/s"]
        )?,
        ""
    );
    Ok(())
}

#[test]
fn pushed_but_unmerged_branch_survives_its_worktree() -> TestResult {
    let f = Fixture::new()?;
    f.spike("s")?;
    let wt = f.worktree("s");
    commit(&wt, "work.txt", "pushed")?;
    git(&wt, &["push", "--quiet", "-u", "origin", "private/s"])?;

    let r = drop_with(&f, "s", &[])?;
    assert!(matches!(r.removal.removed[0].basis, Basis::NothingUnpushed));
    assert!(!r.removal.removed[0].local_branch_deleted);
    Ok(())
}

// The squash case: commits never reach main, the remote branch is deleted.
// Only the agent's proof from the forge lets the worktree go, and only for the
// exact head it names.
#[test]
fn squash_merge_needs_proof_of_the_exact_head() -> TestResult {
    let f = Fixture::new()?;
    f.spike("s")?;
    let wt = f.worktree("s");
    let head = commit(&wt, "work.txt", "feature")?;
    git(&wt, &["push", "--quiet", "-u", "origin", "private/s"])?;
    git(&f.origin(REPO), &["branch", "-D", "private/s"])?;

    let r = drop_with(&f, "s", &[])?;
    assert!(matches!(r.removal.kept[0].keep, Keep::UpstreamGone { .. }));
    assert!(
        r.removal.kept[0]
            .merge_check
            .as_ref()
            .is_some_and(|c| c.if_merged == format!("--merged {REPO}={head}"))
    );

    let stale = format!("{REPO}={}", "0".repeat(40));
    let r = drop_with(&f, "s", &[stale])?;
    assert!(matches!(r.removal.kept[0].keep, Keep::HeadMoved { .. }));

    let r = drop_with(&f, "s", &[format!("{REPO}={head}")])?;
    assert!(r.removal.space_removed);
    assert!(matches!(r.removal.removed[0].basis, Basis::Merged { .. }));
    Ok(())
}

#[test]
fn start_is_idempotent_and_refuses_a_different_purpose() -> TestResult {
    let f = Fixture::new()?;
    let first = f.start("DEMO-1", IssueType::Story, &[], &[REPO])?;
    assert_eq!(first.worktrees[0].branch.as_str(), "feat/DEMO-1");
    assert!(matches!(
        &first.worktrees[0].outcome,
        CreateOutcome::Created { .. }
    ));

    let again = f.start("DEMO-1", IssueType::Story, &[], &[REPO])?;
    assert!(matches!(
        again.worktrees[0].outcome,
        CreateOutcome::Existing { .. }
    ));
    assert!(!again.notes_created);

    let mut chore = start_args("DEMO-1", IssueType::Task, &[], &[REPO])?;
    chore.change = Some(ChangeType::Chore);
    let other = start(&f.ws()?, chore);
    assert!(other.is_err_and(|e| e.report().kind == "input.space_conflict"));
    Ok(())
}

// prune --yes must leave work in progress alone even though drop would accept
// it, and clear a branch once it landed on main.
#[test]
fn prune_only_clears_landed_work() -> TestResult {
    use ws::cmd::prune::{Apply, WorktreeVerdict, prune};
    let f = Fixture::new()?;
    f.spike("open")?;
    f.spike("landed")?;
    for space in ["open", "landed"] {
        let wt = f.worktree(space);
        commit(&wt, &format!("{space}.txt"), space)?;
        git(
            &wt,
            &[
                "push",
                "--quiet",
                "-u",
                "origin",
                &format!("private/{space}"),
            ],
        )?;
    }
    // Fast-forward merge of `landed` on the server, source branch deleted.
    git(
        &f.origin(REPO),
        &["update-ref", "refs/heads/main", "refs/heads/private/landed"],
    )?;
    git(&f.origin(REPO), &["branch", "-D", "private/landed"])?;

    let r = prune(&f.ws()?, &[], Apply::Remove)?;
    let verdict = |name: &str| r.spaces.iter().find(|s| s.space.as_str() == name);
    assert!(
        verdict("open").is_some_and(
            |s| !s.finished && matches!(s.worktrees[0], WorktreeVerdict::Active { .. })
        )
    );
    assert!(verdict("landed").is_some_and(|s| s.finished));
    assert!(f.worktree("open").exists());
    assert!(!f.worktree("landed").exists());
    Ok(())
}
