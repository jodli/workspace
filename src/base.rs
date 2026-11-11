//! Bases: what a new branch starts from when it is not the default branch,
//! e.g. an unmerged branch to stack on or a release tag for a hotfix.

use std::collections::BTreeMap;
use std::str::FromStr;

use serde::Serialize;

use crate::error::{GitError, InputError};
use crate::git::{Git, Rev};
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
        .filter_map(|repo| {
            let r = own.get(repo).or(all)?;
            Some((repo.clone(), r.clone()))
        })
        .collect())
}

/// A base found in one repo, as an unambiguous full ref.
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

    pub fn kind(&self) -> BaseKind {
        match self {
            Self::Origin(_) => BaseKind::Branch,
            Self::Tag(_) => BaseKind::Tag,
            Self::Commit(_) => BaseKind::Commit,
        }
    }

    /// How reports name it.
    pub fn shown(&self) -> String {
        match self {
            Self::Origin(b) => format!("origin/{b}"),
            Self::Tag(t) => format!("tag {t}"),
            Self::Commit(c) => c.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseKind {
    /// No base given: the default branch on origin.
    Default,
    /// No base given and origin has no default branch: local HEAD of
    /// `repos/<repo>`.
    Head,
    Branch,
    Tag,
    Commit,
}

/// What a worktree was, or would be, started from.
#[derive(Debug, Clone, Serialize)]
pub struct BaseView {
    #[serde(rename = "ref")]
    pub reference: String,
    pub kind: BaseKind,
    /// `None` when the ref no longer resolves.
    pub sha: Option<CommitSha>,
}

/// A base found in a repo.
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
        if let Some(b) = r.as_branch()
            && let Some(sha) = git.commit_of(Rev::Origin(&b))?
        {
            return Ok(found(Target::Origin(b), sha));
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

    pub fn view(&self) -> BaseView {
        BaseView {
            reference: self.reference.to_string(),
            kind: self.target.kind(),
            sha: Some(self.sha.clone()),
        }
    }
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
