//! `skill.sum` checksum files.
//!
//! ```text
//! github.com/acme/tools v1.2.0 h1:...
//! ```
//!
//! Exactly one line per authenticated `(repository, version)`. A checksum
//! belongs to the layer that supplied the effective `repo` declaration; a
//! sum from another layer never authenticates a declaration (that rule is
//! enforced by callers choosing which [`SumFile`] to pass, see
//! [`crate::store::EnsureRequest`]).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::hash::TreeHash;
use crate::repo_path::RepoPath;
use crate::version::Version;

/// One line of a checksum file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SumEntry {
    /// Repository identity.
    pub repo: RepoPath,
    /// Version.
    pub version: Version,
    /// Tree hash of the snapshot.
    pub hash: TreeHash,
}

/// Outcome of checking a computed hash against a checksum file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SumCheck {
    /// No line for this repository and version.
    Absent,
    /// The recorded hash matches.
    Match,
    /// The recorded hash differs.
    Mismatch {
        /// What the file records.
        recorded: TreeHash,
    },
}

/// An in-memory checksum file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SumFile {
    entries: BTreeMap<(RepoPath, Version), TreeHash>,
}

impl SumFile {
    /// An empty file.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses checksum text. Blank lines are ignored; a repeated line with a
    /// different hash is an error. `path` is used only in error messages.
    pub fn parse(path: &Path, text: &str) -> Result<Self> {
        let mut out = SumFile::new();
        for (index, raw) in text.split('\n').enumerate() {
            let line = (index + 1) as u32;
            let syntax = |message: String| StoreError::SumSyntax {
                path: path.to_path_buf(),
                line,
                message,
            };
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let fields: Vec<&str> = raw.split_whitespace().collect();
            if fields.len() != 3 {
                return Err(syntax("expected <repository> <version> <hash>".to_owned()));
            }
            let repo = RepoPath::new(fields[0]).map_err(|e| syntax(e.to_string()))?;
            let version = Version::parse(fields[1]).map_err(|e| syntax(e.to_string()))?;
            let hash = TreeHash::parse(fields[2]).map_err(|e| syntax(e.to_string()))?;
            match out.entries.get(&(repo.clone(), version.clone())) {
                Some(prior) if *prior != hash => {
                    return Err(syntax(format!(
                        "conflicting hashes for {repo} {version}: {prior} and {hash}"
                    )));
                }
                _ => {
                    out.entries.insert((repo, version), hash);
                }
            }
        }
        Ok(out)
    }

    /// Reads `path`; a missing file is an empty sum file.
    pub fn read(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| StoreError::SumSyntax {
                    path: path.to_path_buf(),
                    line: 1,
                    message: "checksum file is not valid UTF-8".to_owned(),
                })?;
                SumFile::parse(path, &text)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SumFile::new()),
            Err(e) => Err(StoreError::io(path, e)),
        }
    }

    /// Canonical text: one `repo version hash` line per entry, sorted by
    /// repository then version, trailing newline.
    pub fn format(&self) -> String {
        let mut out = String::new();
        for ((repo, version), hash) in &self.entries {
            out.push_str(&format!("{repo} {version} {hash}\n"));
        }
        out
    }

    /// Atomically writes [`SumFile::format`] to `path` (creating parents).
    /// An empty sum file is written as an empty file, not deleted.
    pub fn write(&self, path: &Path) -> Result<()> {
        crate::fsutil::atomic_write(path, self.format().as_bytes())
    }

    /// The recorded hash for `(repo, version)`.
    pub fn get(&self, repo: &RepoPath, version: &Version) -> Option<&TreeHash> {
        self.entries.get(&(repo.clone(), version.clone()))
    }

    /// Compares `hash` with the recorded one.
    pub fn check(&self, repo: &RepoPath, version: &Version, hash: &TreeHash) -> SumCheck {
        match self.get(repo, version) {
            None => SumCheck::Absent,
            Some(recorded) if recorded == hash => SumCheck::Match,
            Some(recorded) => SumCheck::Mismatch {
                recorded: recorded.clone(),
            },
        }
    }

    /// Records a hash. Fails with [`crate::StoreError::ChecksumMismatch`]
    /// rather than replacing a different recorded hash. Returns `true` if a
    /// new line was added.
    pub fn add(&mut self, entry: SumEntry) -> Result<bool> {
        match self.check(&entry.repo, &entry.version, &entry.hash) {
            SumCheck::Match => Ok(false),
            SumCheck::Mismatch { recorded } => Err(StoreError::ChecksumMismatch {
                repo: entry.repo,
                version: entry.version,
                recorded: recorded.to_string(),
                actual: entry.hash.to_string(),
            }),
            SumCheck::Absent => {
                self.entries.insert((entry.repo, entry.version), entry.hash);
                Ok(true)
            }
        }
    }

    /// Removes the line for `(repo, version)`. Returns `true` if present.
    pub fn remove(&mut self, repo: &RepoPath, version: &Version) -> bool {
        self.entries
            .remove(&(repo.clone(), version.clone()))
            .is_some()
    }

    /// Keeps only entries for which `keep` returns true; returns how many
    /// were removed. Used by `tidy`.
    pub fn retain(&mut self, mut keep: impl FnMut(&SumEntry) -> bool) -> usize {
        let before = self.entries.len();
        self.entries.retain(|(repo, version), hash| {
            keep(&SumEntry {
                repo: repo.clone(),
                version: version.clone(),
                hash: hash.clone(),
            })
        });
        before - self.entries.len()
    }

    /// All entries in canonical order.
    pub fn entries(&self) -> Vec<SumEntry> {
        self.entries
            .iter()
            .map(|((repo, version), hash)| SumEntry {
                repo: repo.clone(),
                version: version.clone(),
                hash: hash.clone(),
            })
            .collect()
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::SnapshotFile;
    use crate::hash::hash_files;

    fn h(seed: &str) -> TreeHash {
        hash_files(&[SnapshotFile {
            path: "f".to_owned(),
            executable: false,
            data: seed.as_bytes().to_vec(),
        }])
    }

    fn entry(repo: &str, version: &str, hash: &TreeHash) -> SumEntry {
        SumEntry {
            repo: RepoPath::new(repo).unwrap(),
            version: Version::parse(version).unwrap(),
            hash: hash.clone(),
        }
    }

    #[test]
    fn rejects_malformed_and_conflicting_entries() {
        let (a, b) = (h("a"), h("b"));
        let cases = [
            (
                "example.com/mod v1.0.0\n".to_owned(),
                "expected <repository>",
            ),
            (
                format!("example.com/mod v1.0.0 {a} extra\n"),
                "expected <repository>",
            ),
            ("example.com/mod v1.0.0 sha256:abc\n".to_owned(), "h1:"),
            ("example.com/mod v1.0.0 h1:tree\n".to_owned(), "32-byte"),
            ("example.com/mod v1.0.0 h1:!!\n".to_owned(), "base64"),
            (
                format!("example.com/mod v1.0.0 {a}\nexample.com/mod v1.0.0 {b}\n"),
                "conflicting hashes",
            ),
            (
                format!("example.com/mod v1.0.0/skill.mod {a}\n"),
                "invalid version",
            ),
            (format!("../bad v1.0.0 {a}\n"), "invalid repository path"),
            (format!("example.com/mod v1.2 {a}\n"), "not canonical"),
        ];
        for (text, want) in cases {
            let err = SumFile::parse(Path::new("skill.sum"), &text).unwrap_err();
            assert!(err.to_string().contains(want), "{text:?}: {err}");
            assert!(matches!(err, StoreError::SumSyntax { .. }));
        }
        let err = SumFile::parse(Path::new("x.sum"), &format!("\n\nbad {a}\n")).unwrap_err();
        assert!(
            matches!(err, StoreError::SumSyntax { line: 3, .. }),
            "{err}"
        );
    }

    #[test]
    fn accepts_idempotent_duplicates_and_crlf() {
        let a = h("a");
        let text = format!("example.com/mod v1.0.0 {a}\r\nexample.com/mod v1.0.0 {a}\r\n");
        let file = SumFile::parse(Path::new("skill.sum"), &text).unwrap();
        assert_eq!(file.len(), 1);
        let e = entry("example.com/mod", "v1.0.0", &a);
        assert_eq!(file.check(&e.repo, &e.version, &a), SumCheck::Match);
    }

    #[test]
    fn add_and_check_fail_closed() {
        let (a, b) = (h("a"), h("b"));
        let mut file = SumFile::new();
        assert!(file.add(entry("example.com/mod", "v1.0.0", &a)).unwrap());
        assert!(!file.add(entry("example.com/mod", "v1.0.0", &a)).unwrap());
        let err = file
            .add(entry("example.com/mod", "v1.0.0", &b))
            .unwrap_err();
        assert!(matches!(err, StoreError::ChecksumMismatch { .. }), "{err}");
        let e = entry("example.com/mod", "v1.0.0", &b);
        assert_eq!(
            file.check(&e.repo, &e.version, &b),
            SumCheck::Mismatch {
                recorded: a.clone()
            }
        );
        let other = entry("example.com/mod", "v2.0.0", &a);
        assert_eq!(
            file.check(&other.repo, &other.version, &a),
            SumCheck::Absent
        );
        // Path-major coupling does not apply.
        file.add(entry("example.com/mod/v1", "v2.0.0", &a)).unwrap();
    }

    #[test]
    fn round_trip_canonical() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("skill.sum");
        let (a, z) = (h("a"), h("z"));
        let mut file = SumFile::new();
        file.add(entry("z.example/mod", "v1.0.0", &z)).unwrap();
        file.add(entry("a.example/mod", "v1.10.0", &a)).unwrap();
        file.add(entry("a.example/mod", "v1.2.0", &a)).unwrap();
        file.write(&path).unwrap();
        let want = format!(
            "a.example/mod v1.2.0 {a}\na.example/mod v1.10.0 {a}\nz.example/mod v1.0.0 {z}\n"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        let parsed = SumFile::read(&path).unwrap();
        assert_eq!(parsed.format(), want);
        assert_eq!(parsed, file);
    }

    #[test]
    fn missing_file_is_empty_and_empty_file_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("skill.sum");
        assert!(SumFile::read(&path).unwrap().is_empty());
        SumFile::new().write(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
    }

    #[test]
    fn retain_and_remove() {
        let a = h("a");
        let mut file = SumFile::new();
        file.add(entry("example.com/a", "v1.0.0", &a)).unwrap();
        file.add(entry("example.com/b", "v1.0.0", &a)).unwrap();
        file.add(entry("example.com/b", "v1.1.0", &a)).unwrap();
        assert_eq!(file.retain(|e| e.repo.as_str() != "example.com/b"), 2);
        assert_eq!(file.len(), 1);
        let e = entry("example.com/a", "v1.0.0", &a);
        assert!(file.remove(&e.repo, &e.version));
        assert!(!file.remove(&e.repo, &e.version));
        assert!(file.is_empty());
    }
}
