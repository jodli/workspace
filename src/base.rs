//! Bases: what a branch counts from. Usually the default branch; with
//! `--base`, a branch to stack on or a release tag for a hotfix.

use std::collections::BTreeMap;
use std::str::FromStr;

use serde::Serialize;

use crate::error::{GitError, InputError};
use crate::git::{Git, Rev, unexpected};
use crate::names::{BranchName, CommitSha, RefName, RepoName};

/// One `--base` flag: `<ref>` for every repo, or `<repo>=<ref>` for one.
#[derive(Debug, Clone)]
pub enum BaseArg {
    All(RefName),
    Repo(RepoName, RefName),
}

impl FromStr for BaseArg {
    type Err = InputError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = |e: InputError| InputError::BaseArg(e.to_string());
        // `=` is legal in ref names, so only a valid repo name on its left
        // makes this a per-repo base.
        if let Some((repo, r)) = s.split_once('=')
            && let Ok(repo) = repo.parse::<RepoName>()
        {
            return Ok(Self::Repo(repo, r.parse().map_err(bad)?));
        }
        Ok(Self::All(s.parse().map_err(bad)?))
    }
}

/// The requested base per repo. A repo with its own `--base <repo>=<ref>`
/// gets that, the others the plain `--base <ref>` if there is one.
pub fn requested(
    args: &[BaseArg],
    repos: &[RepoName],
) -> Result<BTreeMap<RepoName, RefName>, InputError> {
    let mut all = None;
    let mut own = BTreeMap::new();
    for arg in args {
        match arg {
            BaseArg::All(r) => {
                if all.replace(r).is_some() {
                    return Err(InputError::BaseArg("more than one plain --base".into()));
                }
            }
            BaseArg::Repo(repo, r) => {
                if !repos.contains(repo) {
                    return Err(InputError::BaseArg(format!(
                        "{repo} is not one of the repos being started"
                    )));
                }
                if own.insert(repo.clone(), r.clone()).is_some() {
                    return Err(InputError::BaseArg(format!("two bases for {repo}")));
                }
            }
        }
    }
    Ok(repos
        .iter()
        .filter_map(|repo| Some((repo.clone(), own.get(repo).or(all)?.clone())))
        .collect())
}

/// A ref found in a repo, as an unambiguous full ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Origin(BranchName),
    Tag(RefName),
    Commit(CommitSha),
}

impl Target {
    pub fn rev(&self) -> Rev<'_> {
        match self {
            Self::Origin(b) => Rev::Origin(b),
            Self::Tag(t) => Rev::Tag(t),
            Self::Commit(c) => Rev::Commit(c.as_str()),
        }
    }
}

/// A `--base` ref, resolved in one repo.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub reference: RefName,
    pub target: Target,
    pub sha: CommitSha,
}

impl Resolved {
    /// Looks `r` up as a branch on origin, then as a tag, then as a commit.
    /// Full refs only, so a tag and a branch of the same name never mix.
    pub fn find(git: &Git, r: &RefName) -> Result<Option<Self>, GitError> {
        let found = |target, sha| {
            Some(Self {
                reference: r.clone(),
                target,
                sha,
            })
        };
        let branch = BranchName::from(r);
        if let Some(sha) = git.commit_of(Rev::Origin(&branch))? {
            return Ok(found(Target::Origin(branch), sha));
        }
        if let Some(sha) = git.commit_of(Rev::Tag(r))? {
            return Ok(found(Target::Tag(r.clone()), sha));
        }
        if r.looks_like_sha()
            && let Some(sha) = git.commit_of(Rev::Commit(r.as_str()))?
        {
            return Ok(found(Target::Commit(sha.clone()), sha));
        }
        Ok(None)
    }
}

/// What a worktree's branch counts from. The one place that decides it.
#[derive(Debug, Clone)]
pub enum Base {
    /// The base given with `--base` and recorded in the space.
    Given(Resolved),
    /// No base: the default branch on origin.
    Default { branch: BranchName, sha: CommitSha },
    /// A recorded base that no longer resolves, typically a branch deleted
    /// after its merge. The default branch stands in for it.
    Gone(RefName),
}

impl Base {
    /// The default branch on origin.
    pub fn default(git: &Git, branch: &BranchName) -> Result<Self, GitError> {
        Ok(Self::Default {
            branch: branch.clone(),
            sha: default_sha(git, branch)?,
        })
    }

    /// What a worktree with this recorded base, or none, counts from.
    pub fn of(
        git: &Git,
        recorded: Option<&RefName>,
        default: &BranchName,
    ) -> Result<Self, GitError> {
        let Some(r) = recorded else {
            return Self::default(git, default);
        };
        Ok(match Resolved::find(git, r)? {
            Some(found) => Self::Given(found),
            None => Self::Gone(r.clone()),
        })
    }

    /// The ref to count against.
    pub fn target(&self, default: &BranchName) -> Target {
        match self {
            Self::Given(r) => r.target.clone(),
            Self::Default { branch, .. } => Target::Origin(branch.clone()),
            Self::Gone(_) => Target::Origin(default.clone()),
        }
    }

    pub fn view(&self) -> BaseView {
        let (reference, kind, sha) = match self {
            Self::Given(r) => {
                let kind = match r.target {
                    Target::Origin(_) => BaseKind::Branch,
                    Target::Tag(_) => BaseKind::Tag,
                    Target::Commit(_) => BaseKind::Commit,
                };
                (r.reference.clone(), kind, Some(r.sha.clone()))
            }
            Self::Default { branch, sha } => {
                (RefName::from(branch), BaseKind::Default, Some(sha.clone()))
            }
            Self::Gone(r) => (r.clone(), BaseKind::Gone, None),
        };
        BaseView {
            reference,
            kind,
            sha,
        }
    }
}

/// Where the default branch is on origin.
pub fn default_sha(git: &Git, branch: &BranchName) -> Result<CommitSha, GitError> {
    git.commit_of(Rev::Origin(branch))?
        .ok_or_else(|| unexpected("rev-parse", &format!("origin has no {branch}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseKind {
    /// No base given: the default branch on origin.
    Default,
    Branch,
    Tag,
    Commit,
    /// Recorded, but no longer found; counts fall back to the default branch.
    Gone,
}

/// A base as reports show it.
#[derive(Debug, Clone, Serialize)]
pub struct BaseView {
    #[serde(rename = "ref")]
    pub reference: RefName,
    pub kind: BaseKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<CommitSha>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_repo_bases_win_over_the_plain_one() -> Result<(), InputError> {
        let repos: Vec<RepoName> = vec!["repo-a".parse()?, "repo-b".parse()?];
        let args: Vec<BaseArg> = vec!["repo-a=feature/X".parse()?, "main".parse()?];
        let got = requested(&args, &repos)?;
        let pairs: Vec<_> = got.iter().map(|(r, b)| (r.as_str(), b.as_str())).collect();
        assert_eq!(pairs, [("repo-a", "feature/X"), ("repo-b", "main")]);

        let stray: Vec<BaseArg> = vec!["repo-c=main".parse()?];
        assert!(requested(&stray, &repos).is_err());
        let twice: Vec<BaseArg> = vec!["a".parse()?, "b".parse()?];
        assert!(requested(&twice, &repos).is_err());
        Ok(())
    }
}
