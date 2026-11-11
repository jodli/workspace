//! `ws start`: create a space with one worktree per repo, for a ticket or a
//! spike, optionally on a base other than the default branch. Re-running is
//! safe: existing worktrees are reported and left alone, missing ones added.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Failure, Report};
use crate::base::{self, Base, BaseArg, BaseView, Resolved};
use crate::branch::{ChangeType, IssueType, Work};
use crate::error::{Error, Exit, InputError, WorkspaceError};
use crate::git::Rev;
use crate::names::{BranchName, RefName, RepoName, SpaceName, TicketKey};
use crate::space::{self, Meta};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetch_error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warm: Vec<WarmReport>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CreateOutcome {
    /// A new branch, started from `base`.
    Created {
        base: BaseView,
    },
    /// The branch already existed locally and was checked out as is.
    ReusedBranch,
    /// The worktree was already there, with this branch checked out.
    Existing {
        checked_out: Option<BranchName>,
        /// What it counts from.
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<BaseView>,
        /// Asked for another base than it has. Nothing was changed.
        #[serde(skip_serializing_if = "Option::is_none")]
        base_mismatch: Option<BaseMismatch>,
    },
    Failed(Failure),
}

#[derive(Debug, Serialize)]
pub struct BaseMismatch {
    pub recorded: Option<RefName>,
    pub requested: RefName,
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
    /// The requested base, resolved; `Err` names one that does not exist.
    base: Result<Option<Resolved>, RefName>,
    fetch_error: Option<String>,
}

pub fn start(ws: &Workspace, s: Start) -> Result<CreateReport, Error> {
    let (work, purpose) = Work::parse(&s.name, s.issue, s.change, s.parent)?;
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
    let mut meta = match space::read_meta(&dir)? {
        Some(m) if m.purpose != purpose => {
            return Err(InputError::SpaceConflict {
                space,
                existing: Box::new(m),
            }
            .into());
        }
        Some(m) => m,
        None => Meta::new(purpose),
    };

    let plans = par_map(&repos, |repo| {
        plan(&lock, repo, &dir, requested.get(&repo.entry.name))
    })
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    let unresolved: Vec<(RepoName, RefName)> = repos
        .iter()
        .zip(&plans)
        .filter_map(|(repo, plan)| Some((repo.entry.name.clone(), plan.base.clone().err()?)))
        .collect();
    if !unresolved.is_empty() {
        return Err(InputError::BaseUnresolved(unresolved).into());
    }

    std::fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    let jobs: Vec<_> = repos.iter().zip(&plans).collect();
    let mut worktrees = par_map(&jobs, |(repo, plan)| {
        let name = &repo.entry.name;
        let path = dir.join(name);
        let branch = work.branch(repo.entry.style);
        let recorded = meta.base.get(name);
        let outcome = match &plan.slot {
            Slot::Ours(entry) => {
                existing(repo, entry.branch.clone(), recorded, requested.get(name))
            }
            Slot::Occupied => Err(WorkspaceError::Occupied {
                repo: name.clone(),
                path: path.clone(),
            }
            .into()),
            Slot::Free => place(
                &lock,
                repo,
                &path,
                &branch,
                plan.base.as_ref().ok().cloned().flatten(),
            ),
        };
        WorktreeResult {
            outcome: outcome.unwrap_or_else(|e| CreateOutcome::Failed(e.into())),
            repo: name.clone(),
            path,
            branch,
            fetch_error: plan.fetch_error.clone(),
            warm: Vec::new(),
        }
    });

    // Bases of new branches are recorded; recorded ones never change.
    let mut added = false;
    for w in &worktrees {
        if let (CreateOutcome::Created { .. }, Some(r)) = (&w.outcome, requested.get(&w.repo))
            && !meta.base.contains_key(&w.repo)
        {
            meta.base.insert(w.repo.clone(), r.clone());
            added = true;
        }
    }
    let notes_created = space::scaffold(&dir, &space, &meta)?;
    if added && !notes_created {
        space::update_meta(&dir, &meta)?;
    }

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

/// Fetches a repo that gets a new worktree and resolves its base there.
/// A failed fetch is not fatal: the worktree starts from the last known
/// state and the report says so.
fn plan(lock: &Lock, repo: &Repo<'_>, dir: &Path, asked: Option<&RefName>) -> Result<Plan, Error> {
    let slot = repo.slot(&dir.join(&repo.entry.name))?;
    if !matches!(slot, Slot::Free) {
        return Ok(Plan {
            slot,
            base: Ok(None),
            fetch_error: None,
        });
    }
    let fetch_error = repo.git.fetch(lock).err().map(|e| e.to_string());
    let base = match asked {
        Some(r) => Resolved::find(&repo.git, r)?
            .map(Some)
            .ok_or_else(|| r.clone()),
        None => Ok(None),
    };
    Ok(Plan {
        slot,
        base,
        fetch_error,
    })
}

/// An existing worktree: what it counts from, and whether that is what was
/// asked for. Looked up without fetching.
fn existing(
    repo: &Repo<'_>,
    checked_out: Option<BranchName>,
    recorded: Option<&RefName>,
    requested: Option<&RefName>,
) -> Result<CreateOutcome, Error> {
    let base = Base::of(&repo.git, recorded, &repo.default_branch()?)?;
    let base_mismatch = requested
        .filter(|asked| recorded != Some(*asked))
        .map(|asked| BaseMismatch {
            recorded: recorded.cloned(),
            requested: asked.clone(),
        });
    Ok(CreateOutcome::Existing {
        checked_out,
        base: Some(base.view()),
        base_mismatch,
    })
}

/// Adds a worktree for `branch` at the free `path`: the local branch if it
/// exists, else a new one from `base` or the default branch on origin.
/// Shared with `adopt`, which passes a branch that exists.
pub(crate) fn place(
    lock: &Lock,
    repo: &Repo<'_>,
    path: &Path,
    branch: &BranchName,
    base: Option<Resolved>,
) -> Result<CreateOutcome, Error> {
    if repo.git.has(Rev::Local(branch))? {
        repo.git.worktree_add(lock, path, branch, None)?;
        return Ok(CreateOutcome::ReusedBranch);
    }
    let (sha, base) = if let Some(r) = base {
        (r.sha.clone(), Base::Given(r))
    } else {
        let default = repo.default_branch()?;
        let sha = base::default_sha(&repo.git, &default)?;
        (
            sha.clone(),
            Base::Default {
                branch: default,
                sha,
            },
        )
    };
    // From the resolved sha, so the branch starts exactly where the report
    // says, even if the ref moves meanwhile.
    repo.git
        .worktree_add(lock, path, branch, Some(Rev::Commit(sha.as_str())))?;
    Ok(CreateOutcome::Created { base: base.view() })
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
