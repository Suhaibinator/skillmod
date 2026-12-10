//! Logical repository identities such as `github.com/acme/tools`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};

/// A validated, portable, slash-separated repository identity.
///
/// Rules (ported from the Go implementation, `internal/repopath`):
///
/// - the Go `module.CheckImportPath` element grammar: non-empty elements of
///   ASCII letters, digits and `-._~`, no leading or trailing dot or slash,
///   no `..`, no Windows-reserved element names;
/// - additionally, no element may begin with `.`;
/// - Go module path-major rules do **not** apply: `github.com/acme/tools/v1`
///   is an ordinary identity, and a repository can move from `v1` to `v2`
///   tags without changing its identity.
///
/// The identity is a consumer-chosen key. It does not have to match the Git
/// URL.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoPath(String);

impl RepoPath {
    /// Validates `value` as a repository identity.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        match crate::paths::check_repo_path(&value) {
            Ok(()) => Ok(RepoPath(value)),
            Err(reason) => Err(StoreError::InvalidRepoPath {
                path: value,
                reason,
            }),
        }
    }

    /// The identity as written.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A case-preserving, file-system-safe form using Go's `!`-escape for
    /// upper-case letters (`Acme` becomes `!acme`). Used for cache paths.
    pub fn escaped(&self) -> String {
        crate::paths::bang_escape(&self.0)
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RepoPath {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self> {
        RepoPath::new(s)
    }
}

impl TryFrom<String> for RepoPath {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        RepoPath::new(value)
    }
}

impl From<RepoPath> for String {
    fn from(value: RepoPath) -> String {
        value.0
    }
}

impl AsRef<str> for RepoPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_apply_go_path_major_rules() {
        for identity in ["github.com/acme/v1", "github.com/acme/v1.2", "local/tools"] {
            RepoPath::new(identity).unwrap();
        }
    }

    #[test]
    fn escape_preserves_case_portably() {
        let path = RepoPath::new("GitHub.com/Acme/V1").unwrap();
        assert_eq!(path.escaped(), "!git!hub.com/!acme/!v1");
        assert_eq!(path.as_str(), "GitHub.com/Acme/V1");
    }

    #[test]
    fn rejects_unsafe_identity() {
        for identity in ["", "../tools", "acme//tools", "acme/.hidden", "a b", "a@b"] {
            let err = RepoPath::new(identity).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidRepoPath { .. }),
                "{identity}"
            );
        }
    }

    #[test]
    fn serde_round_trip_validates() {
        let path: RepoPath = serde_json::from_str("\"github.com/acme/tools\"").unwrap();
        assert_eq!(
            serde_json::to_string(&path).unwrap(),
            "\"github.com/acme/tools\""
        );
        assert!(serde_json::from_str::<RepoPath>("\"../x\"").is_err());
    }
}
