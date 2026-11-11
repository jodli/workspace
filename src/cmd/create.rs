//! `ws start`: create a space with one worktree per repo, for a ticket or a
//! spike, optionally on a base other than the default branch. Re-running is
//! safe: existing worktrees are reported and left alone, missing ones added.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Failure, Report};
use crate::base::{self, BaseArg, BaseKind, BaseView, Resolved};
use crate::branch::{ChangeType, IssueType, Work};
use crate::error::{Error, Exit, InputError, WorkspaceError};
use crate::git::Rev;
use crate::names::{BranchName, RefName, RepoName, SpaceName, TicketKey};
use crate::space::{self, Meta, Purpose};
use crate::warm::{self, WarmReport, Warmth};
use crate::workspace::{Lock, Repo, Slot, Workspace, par_map};

#[derive(Debug, Serialize)]
pub struct CreateReport {
    pub space: SpaceName,
    pub path: PathBuf,
    pub meta: Meta,
    pub notes: PathBuf,
    pub notes_created: bool,
    pub worktrees: Vec<WorktreeResult>,
}

#[derive(Debug, Serialize)]
pub struct WorktreeResult {
    pub repo: RepoName,
    pub path: PathBuf,
    pub branch: BranchName,
    #[serde(flatten)]
    pub outcome: CreateOutcome,
    /// What the branch was started from: given now for a new worktree, as
    /// recorded for an existing one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<BaseView>,
    /// An existing worktree whose recorded base is not the one asked for.
    /// Nothing was changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_mismatch: Option<BaseMismatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetch_error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warm: Vec<WarmReport>,
}

#[derive(Debug, Serialize)]
pub struct BaseMismatch {
    pub recorded: Option<RefName>,
    pub requested: RefName,
}

#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CreateOutcome {
    /// A new branch, started from `base`.
    Created,
    /// The branch already existed locally and was checked out as is.
    ReusedBranch,
    /// The worktree was already there, with this branch checked out.
    Existing {
        checked_out: Option<BranchName>,
    },
    Failed(Failure),
}

impl Report for CreateReport {
    fn exit(&self) -> Exit {
        Exit::incomplete_if(
            self.worktrees
                .iter()
                .any(|w| matches!(w.outcome, CreateOutcome::Failed(_))),
        )
    }
}

/// Everything `ws start` takes.
#[derive(Debug)]
pub struct Start {
    /// A ticket key, or with `--issue spike` a spike name.
    pub name: String,
    pub issue: IssueType,
    pub change: Option<ChangeType>,
    pub parent: Option<TicketKey>,
    pub repos: Vec<RepoName>,
    pub bases: Vec<BaseArg>,
    pub warmth: Warmth,
}

/// What one repo gets, decided before anything is created.
struct Plan {
    slot: Slot,
    base: Option<Resolved>,
    fetch_error: Option<String>,
}

pub fn start(ws: &Workspace, s: Start) -> Result<CreateReport, Error> {
    let work = Work::parse(&s.name, s.issue, s.change, s.parent.is_some())?;
    let purpose = match &work {
        Work::Spike(_) => Purpose::Spike,
        Work::Ticket { key, change } => Purpose::Ticket {
            ticket: key.clone(),
            issue: s.issue,
            change: *change,
            parent: s.parent,
        },
    };
    let requested = base::requested(&s.bases, &s.repos)?;

    let lock = ws.lock()?;
    // Everything that can be checked is checked before the first change.
    let repos: Vec<Repo<'_>> = s
        .repos
        .iter()
        .map(|r| ws.cloned(r))
        .collect::<Result<_, _>>()?;
    let space = work.space();
    let dir = ws.space_dir(&space);
    let existing = space::read_meta(&dir)?;
    if let Some(m) = &existing
        && m.purpose != purpose
    {
        return Err(InputError::SpaceConflict {
            space,
            existing: Box::new(m.clone()),
        }
        .into());
    }
    let recorded = existing.map(|m| m.base).unwrap_or_default();

    let plans = par_map(&repos, |repo| {
        plan(&lock, repo, &dir, requested.get(&repo.entry.name))
    })
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    let unresolved: Vec<(RepoName, RefName)> = repos
        .iter()
        .zip(&plans)
        .filter(|(_, plan)| matches!(plan.slot, Slot::Free) && plan.base.is_none())
        .filter_map(|(repo, _)| {
            Some((
                repo.entry.name.clone(),
                requested.get(&repo.entry.name)?.clone(),
            ))
        })
        .collect();
    if !unresolved.is_empty() {
        return Err(InputError::BaseUnresolved(unresolved).into());
    }

    std::fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    let jobs: Vec<_> = repos.iter().zip(plans).collect();
    let mut worktrees = par_map(&jobs, |(repo, plan)| {
        let name = &repo.entry.name;
        let path = dir.join(name);
        let branch = work.branch(repo.entry.style);
        let (outcome, base) = place(&lock, repo, &path, &branch, &plan.slot, plan.base.as_ref())
            .unwrap_or_else(|e| (CreateOutcome::Failed(e.into()), None));
        let base_mismatch = match (&outcome, requested.get(name)) {
            (CreateOutcome::Existing { .. }, Some(asked)) if recorded.get(name) != Some(asked) => {
                Some(BaseMismatch {
                    recorded: recorded.get(name).cloned(),
                    requested: asked.clone(),
                })
            }
            _ => None,
        };
        WorktreeResult {
            base: base.or_else(|| recorded_view(repo, &outcome, recorded.get(name))),
            repo: name.clone(),
            path,
            branch,
            outcome,
            base_mismatch,
            fetch_error: plan.fetch_error.clone(),
            warm: Vec::new(),
        }
    });

    let (meta, notes_created) =
        write_notes(&dir, &space, purpose, recorded, &requested, &worktrees)?;

    // Warm copies only write ignored dirs inside the new worktrees, and a
    // full copy can take minutes: other agents should not wait for it.
    drop(lock);
    for (wt, repo) in worktrees.iter_mut().zip(&repos) {
        wt.warm = warm_placed(ws, repo, &wt.path, &wt.outcome, s.warmth);
    }
    Ok(CreateReport {
        notes: dir.join(space::NOTES_FILE),
        space,
        path: dir,
        meta,
        notes_created,
        worktrees,
    })
}

/// Writes `SPACE.md` for a new space, or records the bases of new branches
/// in an existing one. Recorded bases never change.
fn write_notes(
    dir: &Path,
    space: &SpaceName,
    purpose: Purpose,
    recorded: BTreeMap<RepoName, RefName>,
    requested: &BTreeMap<RepoName, RefName>,
    worktrees: &[WorktreeResult],
) -> Result<(Meta, bool), Error> {
    let new_bases: BTreeMap<RepoName, RefName> = worktrees
        .iter()
        .filter(|w| matches!(w.outcome, CreateOutcome::Created))
        .filter_map(|w| Some((w.repo.clone(), requested.get(&w.repo)?.clone())))
        .collect();
    let mut meta = Meta::new(purpose);
    meta.base = recorded;
    for (repo, r) in &new_bases {
        meta.base.entry(repo.clone()).or_insert_with(|| r.clone());
    }
    let created = space::scaffold(dir, space, &meta)?;
    if !created && !new_bases.is_empty() {
        space::record_bases(dir, &new_bases)?;
    }
    Ok((meta, created))
}

/// Fetches a repo that gets a new worktree and resolves its base there.
/// A failed fetch is not fatal: the worktree starts from the last known
/// state and the report says so.
fn plan(lock: &Lock, repo: &Repo<'_>, dir: &Path, asked: Option<&RefName>) -> Result<Plan, Error> {
    let slot = repo.slot(&dir.join(&repo.entry.name))?;
    if !matches!(slot, Slot::Free) {
        return Ok(Plan {
            slot,
            base: None,
            fetch_error: None,
        });
    }
    let fetch_error = repo.git.fetch(lock).err().map(|e| e.to_string());
    let base = match asked {
        Some(r) => Resolved::find(&repo.git, r)?,
        None => None,
    };
    Ok(Plan {
        slot,
        base,
        fetch_error,
    })
}

/// The recorded base of an existing worktree, looked up without fetching.
fn recorded_view(
    repo: &Repo<'_>,
    outcome: &CreateOutcome,
    recorded: Option<&RefName>,
) -> Option<BaseView> {
    if !matches!(outcome, CreateOutcome::Existing { .. }) {
        return None;
    }
    let r = recorded?;
    Some(match Resolved::find(&repo.git, r).ok().flatten() {
        Some(found) => found.view(),
        None => BaseView {
            reference: r.to_string(),
            kind: BaseKind::Branch,
            sha: None,
        },
    })
}

/// Puts `branch` of `repo` at `path` unless something is there already.
/// A new branch starts at `base`, else at the default branch on origin.
/// Shared with `adopt`, which passes a branch that exists.
pub(crate) fn place(
    lock: &Lock,
    repo: &Repo<'_>,
    path: &Path,
    branch: &BranchName,
    slot: &Slot,
    base: Option<&Resolved>,
) -> Result<(CreateOutcome, Option<BaseView>), Error> {
    match slot {
        Slot::Ours(entry) => {
            return Ok((
                CreateOutcome::Existing {
                    checked_out: entry.branch.clone(),
                },
                None,
            ));
        }
        Slot::Occupied => {
            return Err(WorkspaceError::Occupied {
                repo: repo.entry.name.clone(),
                path: path.to_owned(),
            }
            .into());
        }
        Slot::Free => {}
    }
    if repo.git.has(Rev::Local(branch))? {
        repo.git.worktree_add(lock, path, branch, None)?;
        return Ok((CreateOutcome::ReusedBranch, None));
    }
    let view = match base {
        Some(b) => b.view(),
        None => default_start(repo)?,
    };
    let Some(sha) = &view.sha else {
        return Err(Error::from(crate::error::GitError::Unexpected {
            args: "rev-parse".into(),
            output: format!("no commit to start {branch} from"),
        }));
    };
    repo.git
        .worktree_add(lock, path, branch, Some(Rev::Commit(sha.as_str())))?;
    Ok((CreateOutcome::Created, Some(view)))
}

/// The default branch on origin, or the local HEAD when origin has none.
fn default_start(repo: &Repo<'_>) -> Result<BaseView, Error> {
    let default = repo.default_branch()?;
    if let Some(sha) = repo.git.commit_of(Rev::Origin(&default))? {
        return Ok(BaseView {
            reference: default.to_string(),
            kind: BaseKind::Default,
            sha: Some(sha),
        });
    }
    Ok(BaseView {
        reference: "HEAD".into(),
        kind: BaseKind::Head,
        sha: repo.git.commit_of(Rev::Head)?,
    })
}

/// Warm build dirs for a placed worktree, unless it failed or `--cold`.
pub(crate) fn warm_placed(
    ws: &Workspace,
    repo: &Repo<'_>,
    path: &Path,
    outcome: &CreateOutcome,
    warmth: Warmth,
) -> Vec<WarmReport> {
    // Existing worktrees are in use; copying under a running build is not
    // what anyone wants.
    if warmth == Warmth::Cold
        || matches!(
            outcome,
            CreateOutcome::Failed(_) | CreateOutcome::Existing { .. }
        )
    {
        return Vec::new();
    }
    warm::warm(repo, &ws.config.warm, path)
}
