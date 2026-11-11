//! `ws start`: spikes and tickets, and branches on a base other than the
//! default branch.

mod common;

use common::{Fixture, REPO, TestResult, commit, git, start_args};
use ws::base::{BaseKind, BaseView};
use ws::branch::ChangeType;
use ws::branch::IssueType::{Bug, Spike};
use ws::cmd::create::{CreateOutcome, CreateReport, start};
use ws::cmd::list::status;
use ws::cmd::prune::{Apply, WorktreeVerdict, prune};
use ws::error::{Error, ErrorReport};
use ws::space::{Purpose, read_meta};

const B: &str = "repo-b";
const GITFLOW: &str = "repo-gitflow";

fn head(f: &Fixture, space: &str, repo: &str) -> TestResult<String> {
    git(&f.worktree_of(space, repo), &["rev-parse", "HEAD"])
}

fn report(r: Result<CreateReport, Error>) -> Option<ErrorReport> {
    r.err().map(|e| e.report())
}

fn created_base(r: &CreateReport) -> Option<&BaseView> {
    match &r.worktrees[0].outcome {
        CreateOutcome::Created { base } => Some(base),
        _ => None,
    }
}

#[test]
fn spike_is_private_in_every_repo_style() -> TestResult {
    let f = Fixture::with(&[(REPO, ""), (GITFLOW, "gitflow")])?;
    let r = f.start("probe-x", Spike, &[], &[REPO, GITFLOW])?;
    for wt in &r.worktrees {
        assert_eq!(wt.branch.as_str(), "private/probe-x");
    }
    assert_eq!(r.meta.purpose, Purpose::Spike);
    assert!(std::fs::read_to_string(&r.notes)?.contains(r#"kind = "spike""#));
    Ok(())
}

#[test]
fn names_and_flags_are_checked_against_the_issue_type() -> TestResult {
    let f = Fixture::new()?;
    let not_a_key = report(f.try_start("probe-x", Bug, &[], &[REPO])?).ok_or("started")?;
    assert_eq!(not_a_key.kind, "input.not_ticket_key");
    assert!(not_a_key.hint.is_some_and(|h| h.contains("--issue spike")));

    let upper = report(f.try_start("KEY-1", Spike, &[], &[REPO])?).ok_or("started")?;
    assert_eq!(upper.kind, "input.invalid_name");

    let mut with_change = start_args("probe-x", Spike, &[], &[REPO])?;
    with_change.change = Some(ChangeType::Fix);
    let mut with_parent = start_args("probe-x", Spike, &[], &[REPO])?;
    with_parent.parent = Some("KEY-1".parse()?);
    for args in [with_change, with_parent] {
        let kind = report(start(&f.ws()?, args)).map(|r| r.kind);
        assert_eq!(kind, Some("input.spike_flag"));
    }
    Ok(())
}

#[test]
fn spike_subcommand_is_gone() -> TestResult {
    let f = Fixture::new()?;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ws"))
        .args(["spike", "probe-x", REPO])
        .env("WS_ROOT", &f.root)
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["error"]["kind"], "input.usage");
    Ok(())
}

#[test]
fn branch_base_is_used_and_recorded() -> TestResult {
    let f = Fixture::new()?;
    let feature = f.push_commit(REPO, "feature/X", "x.txt")?;
    let r = f.start("KEY-1", Bug, &["feature/X"], &[REPO])?;
    assert_eq!(head(&f, "KEY-1", REPO)?, feature);
    let base = created_base(&r).ok_or("not created")?;
    assert_eq!(
        (base.reference.as_str(), base.kind),
        ("feature/X", BaseKind::Branch)
    );
    assert_eq!(base.sha.as_ref().map(ToString::to_string), Some(feature));
    let meta = read_meta(&r.path)?.ok_or("no meta")?;
    let recorded = meta
        .base
        .get(&REPO.parse()?)
        .map(ws::names::RefName::as_str);
    assert_eq!(recorded, Some("feature/X"));
    Ok(())
}

#[test]
fn tag_base_starts_at_the_tagged_commit() -> TestResult {
    let f = Fixture::new()?;
    let tagged = f.push_commit(REPO, "main", "release.txt")?;
    f.push_tag(REPO, "v1.0.0", &tagged)?;
    f.push_commit(REPO, "main", "after.txt")?;
    let r = f.start("KEY-2", Bug, &["v1.0.0"], &[REPO])?;
    assert_eq!(head(&f, "KEY-2", REPO)?, tagged);
    assert_eq!(created_base(&r).map(|b| b.kind), Some(BaseKind::Tag));
    Ok(())
}

#[test]
fn per_repo_base_wins_over_the_plain_one() -> TestResult {
    let f = Fixture::with(&[(REPO, ""), (B, "")])?;
    let feature = f.push_commit(REPO, "feature/X", "x.txt")?;
    let main_b = git(&f.origin(B), &["rev-parse", "main"])?;
    f.start("KEY-3", Bug, &["repo-a=feature/X", "main"], &[REPO, B])?;
    assert_eq!(head(&f, "KEY-3", REPO)?, feature);
    assert_eq!(head(&f, "KEY-3", B)?, main_b);
    Ok(())
}

#[test]
fn missing_base_creates_nothing_anywhere() -> TestResult {
    let f = Fixture::with(&[(REPO, ""), (B, "")])?;
    f.push_commit(REPO, "feature/X", "x.txt")?;
    let err = report(f.try_start("KEY-4", Bug, &["feature/X"], &[REPO, B])?).ok_or("started")?;
    assert_eq!(err.kind, "input.base_unresolved");
    assert!(
        err.message.contains(B) && err.message.contains("feature/X"),
        "{}",
        err.message
    );
    assert!(!f.root.join("spaces/KEY-4").exists());
    Ok(())
}

// A fix stacked on feature/X is measured against feature/X: behind when
// feature/X moves, finished once merged into it, main untouched.
#[test]
fn stacked_branch_is_measured_against_its_base() -> TestResult {
    let f = Fixture::new()?;
    f.push_commit(REPO, "feature/X", "x.txt")?;
    f.start("KEY-5", Bug, &["feature/X"], &[REPO])?;
    let wt = f.worktree("KEY-5");
    commit(&wt, "fix.txt", "fix")?;
    git(&wt, &["push", "--quiet", "-u", "origin", "fix/KEY-5"])?;

    f.push_commit(REPO, "feature/X", "more.txt")?;
    git(
        &f.root.join("repos").join(REPO),
        &["fetch", "--quiet", "origin"],
    )?;
    let view = status(&f.ws()?, &"KEY-5".parse()?)?;
    let facts = &view.worktrees[0].facts;
    assert_eq!(facts.base.reference.as_str(), "feature/X");
    assert_eq!((facts.behind, facts.ahead), (1, 1));

    f.merge_on_origin(REPO, "fix/KEY-5", "feature/X")?;
    let r = prune(&f.ws()?, &[], Apply::DryRun)?;
    let space = r
        .spaces
        .iter()
        .find(|s| s.space.as_str() == "KEY-5")
        .ok_or("no space")?;
    assert!(space.finished, "{:?}", space.worktrees);
    assert!(matches!(
        space.worktrees[0],
        WorktreeVerdict::Finished { .. }
    ));
    Ok(())
}

#[test]
fn rerun_reports_existing_and_changes_nothing() -> TestResult {
    let f = Fixture::new()?;
    f.push_commit(REPO, "feature/X", "x.txt")?;
    f.start("KEY-6", Bug, &["feature/X"], &[REPO])?;
    let before = head(&f, "KEY-6", REPO)?;

    let same = f.start("KEY-6", Bug, &["feature/X"], &[REPO])?;
    assert!(matches!(
        same.worktrees[0].outcome,
        CreateOutcome::Existing {
            base_mismatch: None,
            ..
        }
    ));

    let other = f.start("KEY-6", Bug, &["main"], &[REPO])?;
    let CreateOutcome::Existing {
        base_mismatch: Some(mismatch),
        ..
    } = &other.worktrees[0].outcome
    else {
        return Err("no mismatch reported".into());
    };
    let recorded = mismatch.recorded.as_ref().map(ws::names::RefName::as_str);
    assert_eq!(recorded, Some("feature/X"));
    assert_eq!(head(&f, "KEY-6", REPO)?, before);
    Ok(())
}

// Spaces from before `private/` spikes, with a `spike/` branch and notes
// without frontmatter, keep working.
#[test]
fn legacy_spike_branch_still_works() -> TestResult {
    let f = Fixture::new()?;
    let repo = f.root.join("repos").join(REPO);
    let wt = f.worktree("old");
    let wt_path = wt.to_str().ok_or("path")?;
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "spike/old",
            wt_path,
            "origin/main",
        ],
    )?;
    std::fs::write(f.root.join("spaces/old/SPACE.md"), "# old\n")?;

    let view = status(&f.ws()?, &"old".parse()?)?;
    let branch = view.worktrees[0]
        .branch
        .as_ref()
        .map(ws::names::BranchName::as_str);
    assert_eq!(branch, Some("spike/old"));

    commit(&wt, "found.txt", "found")?;
    git(&wt, &["push", "--quiet", "-u", "origin", "spike/old"])?;
    git(
        &f.origin(REPO),
        &["update-ref", "refs/heads/main", "refs/heads/spike/old"],
    )?;
    git(&f.origin(REPO), &["branch", "-D", "spike/old"])?;
    let r = prune(&f.ws()?, &[], Apply::Remove)?;
    assert!(
        r.spaces
            .iter()
            .any(|s| s.space.as_str() == "old" && s.finished)
    );
    assert!(!wt.exists());
    Ok(())
}
