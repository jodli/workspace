//! Validated names. Every string that reaches git or the filesystem as a path
//! segment or ref goes through one of these, so the rest of the code never
//! re-checks.

use std::fmt;
use std::str::FromStr;

use serde::Serialize;

use crate::error::InputError;

macro_rules! name_type {
    ($(#[$doc:meta])* $name:ident, $what:literal, $check:expr, $rule:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = InputError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let check: fn(&str) -> bool = $check;
                if check(s) {
                    Ok(Self(s.to_owned()))
                } else {
                    Err(InputError::InvalidName {
                        what: $what,
                        value: s.to_owned(),
                        rule: $rule,
                    })
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

/// A single path segment: starts alphanumeric, then `[A-Za-z0-9._-]`. Rules out
/// `.`, `..`, hidden dirs like `.archive`, separators and anything a shell or
/// Windows would trip over.
const SEGMENT_RULE: &str = "starts with a letter or digit, then letters, digits, '.', '_', '-'";

fn is_segment(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    s.len() <= 100
        && first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !s.ends_with(".lock")
}

name_type!(
    /// Directory name under `spaces/`. Ticket spaces use the ticket key verbatim.
    SpaceName,
    "space name",
    is_segment,
    SEGMENT_RULE
);

name_type!(
    /// Local name of a roster repo, the directory under `repos/`.
    RepoName,
    "repo name",
    is_segment,
    SEGMENT_RULE
);

name_type!(
    /// Repository path on the forge: `group/sub/project` or `owner/repo`.
    RemotePath,
    "remote path",
    |s| s.split('/').all(is_segment),
    "segments of letters, digits, '.', '_', '-' separated by '/'"
);

/// `PROJ-123`: an uppercase project key, a dash, a number.
fn is_project_key(s: &str) -> bool {
    let Some((project, number)) = s.split_once('-') else {
        return false;
    };
    let mut p = project.chars();
    p.next().is_some_and(|c| c.is_ascii_uppercase())
        && project.len() >= 2
        && p.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}

name_type!(
    /// A ticket id: a `PROJ-123` style key, or a bare issue number like
    /// `123` as GitHub and GitLab issues use. It names the space and ends
    /// the branch. A bare number assumes one tracker per workspace.
    TicketKey,
    "ticket key",
    |s| is_project_key(s)
        || (!s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_digit())),
    "PROJ-123 (uppercase project key, dash, number) or a bare issue number"
);

name_type!(
    /// The name of a spike, a space without a ticket. Lowercase so it can
    /// never be mistaken for a ticket key.
    SpikeName,
    "spike name",
    |s| !s.is_empty()
        && s.len() <= 60
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
    "lowercase letters, digits and '-', not starting or ending with '-'"
);

name_type!(
    /// What a new branch starts from: a branch on origin, a tag, or a
    /// commit sha. Same character rules as a branch name.
    RefName,
    "ref",
    is_ref,
    "a branch, tag or commit sha"
);

name_type!(
    /// A full commit id. Abbreviated ids are refused on purpose: the merged-request
    /// check compares against HEAD and must not match by prefix.
    CommitSha,
    "commit sha",
    |s| matches!(s.len(), 40 | 64)
        && s.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
    "full lowercase hex commit id (40 or 64 characters)"
);

/// The parts of `git check-ref-format` that can be checked without git;
/// git still has the final word.
fn is_ref(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['-', '/'])
        && !s.ends_with(['/', '.'])
        && !s.ends_with(".lock")
        && !s.contains("..")
        && !s.contains("//")
        && !s.contains("@{")
        && s != "HEAD"
        && !s
            .chars()
            .any(|c| c.is_ascii_control() || " ~^:?*[\\".contains(c))
}

name_type!(
    /// A local branch name.
    BranchName,
    "branch name",
    is_ref,
    "a valid git branch name"
);

name_type!(
    /// A directory name inside a worktree, for the warm copy. Hidden dirs like
    /// `.venv` cannot be named: they tend to hold absolute paths.
    DirName,
    "directory name",
    is_segment,
    SEGMENT_RULE
);

name_type!(
    /// A host name, e.g. `git.example.com`.
    Host,
    "host",
    |s| !s.is_empty()
        && !s.starts_with(['-', '.'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')),
    "letters, digits, '.', '-'"
);

/// Names that are valid as the last part of a branch: validated segments.
pub(crate) trait BranchLeaf {
    fn leaf(&self) -> &str;
}

impl BranchLeaf for SpikeName {
    fn leaf(&self) -> &str {
        &self.0
    }
}

impl BranchLeaf for TicketKey {
    fn leaf(&self) -> &str {
        &self.0
    }
}

impl BranchName {
    /// `prefix/name`. The prefix comes from a fixed table and the name is a
    /// validated segment, so the result is a valid branch name by construction.
    pub(crate) fn prefixed(prefix: &'static str, name: &impl BranchLeaf) -> Self {
        Self(format!("{prefix}/{}", name.leaf()))
    }
}

/// Path segments can be joined onto paths directly.
macro_rules! segment_path {
    ($($name:ident),*) => {$(
        impl AsRef<std::path::Path> for $name {
            fn as_ref(&self) -> &std::path::Path {
                std::path::Path::new(&self.0)
            }
        }
    )*};
}
segment_path!(SpaceName, RepoName, DirName);

impl DirName {
    /// For built-in defaults that are known to be valid.
    pub(crate) fn known(s: &'static str) -> Self {
        debug_assert!(is_segment(s));
        Self(s.to_owned())
    }
}

// Ticket keys and spike names are valid segments by construction.
impl From<&TicketKey> for SpaceName {
    fn from(key: &TicketKey) -> Self {
        Self(key.0.clone())
    }
}

impl From<&SpikeName> for SpaceName {
    fn from(name: &SpikeName) -> Self {
        Self(name.0.clone())
    }
}

// Branch and ref names share one rule, so these never fail.
impl From<&RefName> for BranchName {
    fn from(r: &RefName) -> Self {
        Self(r.0.clone())
    }
}

impl From<&BranchName> for RefName {
    fn from(b: &BranchName) -> Self {
        Self(b.0.clone())
    }
}

impl RefName {
    /// Hex of commit-id length, so worth trying as a sha.
    pub fn looks_like_sha(&self) -> bool {
        (4..=64).contains(&self.0.len()) && self.0.chars().all(|c| c.is_ascii_hexdigit())
    }
}
