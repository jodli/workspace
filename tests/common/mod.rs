#![allow(dead_code)] // each test binary uses a different subset

//! A throwaway workspace whose repos have local bare repos as origin, plus a
//! scratch clone per repo to push to origin the way a teammate would.

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use ws::branch::IssueType;
use ws::cmd::create::{CreateReport, Start, start};
use ws::warm::Warmth;
use ws::workspace::Workspace;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub const REPO: &str = "repo-a";

pub struct Fixture {
    _tmp: TempDir,
    pub root: PathBuf,
    base: PathBuf,
}

pub fn git(dir: &Path, args: &[&str]) -> TestResult<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn commit(dir: &Path, file: &str, content: &str) -> TestResult<String> {
    std::fs::write(dir.join(file), content)?;
    git(dir, &["add", file])?;
    git(dir, &["commit", "--quiet", "-m", file])?;
    git(dir, &["rev-parse", "HEAD"])
}

impl Fixture {
    /// One conventional repo, `repo-a`.
    pub fn new() -> TestResult<Self> {
        Self::with(&[(REPO, "")])
    }

    /// Repos by name and roster style column (`""` or `"gitflow"`).
    pub fn with(repos: &[(&str, &str)]) -> TestResult<Self> {
        let tmp = TempDir::new()?;
        let base = dunce::canonicalize(tmp.path())?;
        let root = base.join("ws");
        std::fs::create_dir_all(root.join("repos"))?;
        std::fs::write(
            root.join("ws.toml"),
            "[forge]\nkind = \"gitlab\"\nhost = \"git.example.com\"\n",
        )?;
        let mut roster = String::new();
        for (name, style) in repos {
            let seed = base.join("seed").join(name);
            std::fs::create_dir_all(&seed)?;
            git(&seed, &["init", "--quiet", "-b", "main"])?;
            commit(&seed, ".gitignore", "target/\nnode_modules/\n")?;
            let origin = base.join("origins").join(format!("{name}.git"));
            git(
                &base,
                &["init", "--quiet", "--bare", "-b", "main", path(&origin)?],
            )?;
            git(&seed, &["push", "--quiet", path(&origin)?, "main"])?;
            git(
                &root.join("repos"),
                &["clone", "--quiet", path(&origin)?, name],
            )?;
            git(
                &base,
                &[
                    "clone",
                    "--quiet",
                    path(&origin)?,
                    path(&base.join("scratch").join(name))?,
                ],
            )?;
            writeln!(roster, "{name}\tgroup/{name}\t{style}")?;
        }
        std::fs::write(root.join("repos.tsv"), roster)?;
        Ok(Self {
            _tmp: tmp,
            root,
            base,
        })
    }

    /// A roster repo whose origin nobody pushed to yet, cloned like `ws sync`
    /// would.
    pub fn add_empty(&self, name: &str) -> TestResult {
        let origin = self.origin(name);
        git(
            &self.base,
            &["init", "--quiet", "--bare", "-b", "main", path(&origin)?],
        )?;
        git(
            &self.root.join("repos"),
            &["clone", "--quiet", path(&origin)?, name],
        )?;
        let roster = self.root.join("repos.tsv");
        let mut tsv = std::fs::read_to_string(&roster)?;
        writeln!(tsv, "{name}\tgroup/{name}\t")?;
        std::fs::write(roster, tsv)?;
        Ok(())
    }

    /// The first commit on `main` of an empty origin. Returns its sha.
    pub fn push_first_commit(&self, repo: &str) -> TestResult<String> {
        let seed = self.base.join("seed").join(repo);
        std::fs::create_dir_all(&seed)?;
        git(&seed, &["init", "--quiet", "-b", "main"])?;
        let sha = commit(&seed, "README", "first")?;
        git(
            &seed,
            &["push", "--quiet", path(&self.origin(repo))?, "main"],
        )?;
        Ok(sha)
    }

    pub fn ws(&self) -> TestResult<Workspace> {
        Ok(Workspace::open(&self.root)?)
    }

    pub fn origin(&self, repo: &str) -> PathBuf {
        self.base.join("origins").join(format!("{repo}.git"))
    }

    pub fn worktree(&self, space: &str) -> PathBuf {
        self.worktree_of(space, REPO)
    }

    pub fn worktree_of(&self, space: &str, repo: &str) -> PathBuf {
        self.root.join("spaces").join(space).join(repo)
    }

    /// The teammate's clone of `repo`, fetched.
    fn scratch(&self, repo: &str) -> TestResult<PathBuf> {
        let scratch = self.base.join("scratch").join(repo);
        git(&scratch, &["fetch", "--quiet", "origin"])?;
        Ok(scratch)
    }

    /// A commit pushed to `branch` on origin, by someone else. Returns its sha.
    pub fn push_commit(&self, repo: &str, branch: &str, file: &str) -> TestResult<String> {
        let scratch = self.scratch(repo)?;
        let start = if git(&scratch, &["ls-remote", "--heads", "origin", branch])?.is_empty() {
            "origin/main".to_owned()
        } else {
            format!("origin/{branch}")
        };
        git(&scratch, &["checkout", "--quiet", "-B", branch, &start])?;
        let sha = commit(&scratch, file, file)?;
        git(
            &scratch,
            &[
                "push",
                "--quiet",
                "origin",
                &format!("HEAD:refs/heads/{branch}"),
            ],
        )?;
        Ok(sha)
    }

    /// Merges `from` into `into` on origin with a merge commit.
    pub fn merge_on_origin(&self, repo: &str, from: &str, into: &str) -> TestResult {
        let scratch = self.scratch(repo)?;
        git(
            &scratch,
            &["checkout", "--quiet", "-B", into, &format!("origin/{into}")],
        )?;
        git(
            &scratch,
            &[
                "merge",
                "--quiet",
                "--no-ff",
                "-m",
                "merge",
                &format!("origin/{from}"),
            ],
        )?;
        git(
            &scratch,
            &[
                "push",
                "--quiet",
                "origin",
                &format!("HEAD:refs/heads/{into}"),
            ],
        )?;
        Ok(())
    }

    /// A tag on origin at `sha`.
    pub fn push_tag(&self, repo: &str, tag: &str, sha: &str) -> TestResult {
        let scratch = self.scratch(repo)?;
        git(&scratch, &["tag", tag, sha])?;
        git(&scratch, &["push", "--quiet", "origin", tag])?;
        Ok(())
    }

    /// `ws start`, keeping its error for the test to look at.
    pub fn try_start(
        &self,
        name: &str,
        issue: IssueType,
        bases: &[&str],
        repos: &[&str],
    ) -> TestResult<Result<CreateReport, ws::error::Error>> {
        Ok(start(&self.ws()?, start_args(name, issue, bases, repos)?))
    }

    /// `ws start` the way the CLI calls it.
    pub fn start(
        &self,
        name: &str,
        issue: IssueType,
        bases: &[&str],
        repos: &[&str],
    ) -> TestResult<CreateReport> {
        Ok(start(&self.ws()?, start_args(name, issue, bases, repos)?)?)
    }

    /// A spike in `repo-a`, the common setup of the removal tests.
    pub fn spike(&self, name: &str) -> TestResult<CreateReport> {
        self.start(name, IssueType::Spike, &[], &[REPO])
    }
}

fn path(p: &Path) -> TestResult<&str> {
    p.to_str().ok_or_else(|| "non-utf8 path".into())
}

pub fn start_args(
    name: &str,
    issue: IssueType,
    bases: &[&str],
    repos: &[&str],
) -> TestResult<Start> {
    Ok(Start {
        name: name.to_owned(),
        issue,
        change: None,
        parent: None,
        repos: repos.iter().map(|r| r.parse()).collect::<Result<_, _>>()?,
        bases: bases.iter().map(|b| b.parse()).collect::<Result<_, _>>()?,
        warmth: Warmth::Cold,
    })
}
