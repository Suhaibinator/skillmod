//! `skill.mod` manifests.
//!
//! One grammar serves all three layers (`skill.mod`, `skill.local.mod`, and
//! the user `skill.mod`); the [`Layer`] a manifest is parsed for decides
//! which directives are allowed (see [`validate`]).
//!
//! ```text
//! module github.com/acme/product
//! skillmod 1
//!
//! repo github.com/acme/tools v1.2.0 from git "https://github.com/acme/tools.git"
//! map github.com/acme/tools "skills/review"
//! replace github.com/acme/tools => local "../tools"
//! disable personal-notes
//! ```
//!
//! `repo`, `map`, `replace`, and `disable` also accept parenthesized blocks.
//! Formatting is canonical: repositories sorted by identity, then mappings,
//! replacements and disables, each group separated by a blank line.
//!
//! Note: mappings are canonically sorted by *skill name*, which lives in the
//! snapshot's `SKILL.md`, not in the manifest. [`Manifest::format`] therefore
//! sorts mappings by `(repo, dir)`, and [`Manifest::format_with_names`]
//! applies name order when the caller has resolved names.

mod document;
mod format;
mod parse;
pub mod validate;

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use document::{
    ManifestDocument, Revision, read_manifest, write_manifest, write_raw_if_unchanged,
};
pub use format::{MapNames, map_key};

use crate::error::{Result, StoreError};
use crate::git::GitUrl;
use crate::layers::Layer;
use crate::repo_path::RepoPath;
use crate::version::Version;

/// The only supported value of the `skillmod` directive.
pub const FORMAT_VERSION: u32 = 1;

/// Maximum manifest size accepted by the parser (4 MiB).
pub const MAX_MANIFEST_BYTES: usize = 4 << 20;

/// A parsed manifest for one layer.
///
/// Positions on entries are `Some` when parsed from text and `None` when an
/// entry was built programmatically.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Which layer this manifest belongs to; decides validation rules.
    pub layer: Layer,
    /// Informational consumer identity (`module ...`). Repository layer only.
    pub module: Option<RepoPath>,
    /// `repo` declarations, at most one per identity.
    pub repos: Vec<RepoDecl>,
    /// `map` directives, at most one per `(repo, dir)`.
    pub maps: Vec<MapDecl>,
    /// `replace` directives, at most one per repository.
    pub replaces: Vec<ReplaceDecl>,
    /// `disable` directives, at most one per name.
    pub disables: Vec<DisableDecl>,
}

/// `repo <path> <version> from git <url>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDecl {
    /// Logical identity.
    pub path: RepoPath,
    /// Immutable pinned version.
    pub version: Version,
    /// The one Git source this identity is bound to.
    pub source: GitUrl,
    /// Where the directive was parsed.
    pub pos: Option<Position>,
}

/// `map <repo> <directory>`: selects one skill directory from a declared
/// repository. The skill's name comes from its `SKILL.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapDecl {
    /// The repository the directory is in.
    pub repo: RepoPath,
    /// Relative skill directory within the repository snapshot.
    pub dir: SkillDir,
    /// Where the directive was parsed.
    pub pos: Option<Position>,
}

/// `replace <repo> => local <directory>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceDecl {
    /// The repository being redirected.
    pub repo: RepoPath,
    /// The working tree, exactly as written. Relative paths are resolved
    /// against the directory containing the manifest
    /// (see [`crate::layers::resolve_replacement_dir`]).
    pub local_dir: String,
    /// Where the directive was parsed.
    pub pos: Option<Position>,
}

/// `disable <name>`: suppresses a mapping of that skill name from a lower
/// layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisableDecl {
    /// Skill name; syntax-checked against the Agent Skills name rule
    /// (see [`validate::is_valid_skill_name`]).
    pub name: String,
    /// Where the directive was parsed.
    pub pos: Option<Position>,
}

/// A normalized relative skill directory inside a repository, using `/`
/// separators: non-empty, not absolute, no `..` escape, no drive prefix,
/// no backslashes, `.` segments removed. `"."` denotes the repository root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SkillDir(String);

impl SkillDir {
    /// Validates and normalizes a directory.
    pub fn new(value: &str) -> Result<Self> {
        let unsafe_dir = |reason: &str| StoreError::UnsafePath {
            path: value.to_owned(),
            context: "map directory".to_owned(),
            reason: reason.to_owned(),
        };
        if value.trim().is_empty() {
            return Err(unsafe_dir("directory is empty"));
        }
        if value.chars().any(|c| c.is_control()) {
            return Err(unsafe_dir("directory contains control characters"));
        }
        if value.contains('\\') {
            return Err(unsafe_dir(
                "directory contains a backslash; use / separators",
            ));
        }
        if value.starts_with('/') {
            return Err(unsafe_dir(
                "directory must be relative to the repository root",
            ));
        }
        let bytes = value.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(unsafe_dir("directory must not have a drive prefix"));
        }
        let mut segments: Vec<&str> = Vec::new();
        for segment in value.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    if segments.pop().is_none() {
                        return Err(unsafe_dir("directory escapes the repository root"));
                    }
                }
                other => segments.push(other),
            }
        }
        if segments.is_empty() {
            Ok(SkillDir(".".to_owned()))
        } else {
            Ok(SkillDir(segments.join("/")))
        }
    }

    /// The normalized slash-separated form.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The directory's own name (last segment); `None` for `"."`.
    pub fn file_name(&self) -> Option<&str> {
        if self.0 == "." {
            None
        } else {
            self.0.rsplit('/').next()
        }
    }

    /// True for `"."`, the repository root.
    pub fn is_root(&self) -> bool {
        self.0 == "."
    }
}

impl fmt::Display for SkillDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for SkillDir {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        SkillDir::new(&value)
    }
}

impl From<SkillDir> for String {
    fn from(value: SkillDir) -> String {
        value.0
    }
}

/// A 1-based line/column in a manifest file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Position {
    /// The file, when known.
    pub file: Option<PathBuf>,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.file {
            Some(file) => write!(f, "{}:{}:{}", file.display(), self.line, self.column),
            None => write!(f, "{}:{}", self.line, self.column),
        }
    }
}

/// How serious a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    /// The manifest is rejected.
    Error,
    /// The manifest is accepted; the directive is inert or suspicious
    /// (e.g. `disable` in the user layer, which has nothing beneath it).
    Warning,
}

/// One actionable message about a manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// Where, when known.
    pub pos: Option<Position>,
    /// What is wrong and, where possible, how to fix it.
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pos {
            Some(pos) => write!(f, "{pos}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// All diagnostics from one parse or validation pass.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostics(pub Vec<Diagnostic>);

impl Diagnostics {
    /// Only the errors.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.0.iter().filter(|d| d.severity == Severity::Error)
    }

    /// Only the warnings.
    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.0.iter().filter(|d| d.severity == Severity::Warning)
    }

    /// True if any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, d) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            // Warnings travel alongside errors in a failed parse; mark them
            // so the reader can tell which lines must be fixed.
            match (&d.pos, d.severity) {
                (Some(pos), Severity::Warning) => write!(f, "{pos}: warning: {}", d.message)?,
                (None, Severity::Warning) => write!(f, "warning: {}", d.message)?,
                _ => write!(f, "{d}")?,
            }
        }
        Ok(())
    }
}

/// A successfully parsed manifest plus any warnings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    /// The manifest.
    pub manifest: Manifest,
    /// Non-fatal diagnostics.
    pub warnings: Vec<Diagnostic>,
}

/// What [`Manifest::remove_repo`] removed.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RemovedRepo {
    /// The declaration, if there was one.
    pub decl: Option<RepoDecl>,
    /// Mappings that referenced the repository.
    pub maps: Vec<MapDecl>,
    /// The replacement, if there was one.
    pub replace: Option<ReplaceDecl>,
}

impl Manifest {
    /// An empty manifest for `layer`.
    pub fn new(layer: Layer) -> Self {
        Manifest {
            layer,
            module: None,
            repos: Vec::new(),
            maps: Vec::new(),
            replaces: Vec::new(),
            disables: Vec::new(),
        }
    }

    /// The declaration for `repo`, if any.
    pub fn repo(&self, repo: &RepoPath) -> Option<&RepoDecl> {
        self.repos.iter().find(|r| &r.path == repo)
    }

    /// The replacement for `repo`, if any.
    pub fn replacement(&self, repo: &RepoPath) -> Option<&ReplaceDecl> {
        self.replaces.iter().find(|r| &r.repo == repo)
    }

    /// Inserts or replaces the declaration for `decl.path`. Returns the
    /// previous declaration.
    pub fn upsert_repo(&mut self, decl: RepoDecl) -> Option<RepoDecl> {
        match self.repos.iter_mut().find(|r| r.path == decl.path) {
            Some(existing) => Some(std::mem::replace(existing, decl)),
            None => {
                self.repos.push(decl);
                None
            }
        }
    }

    /// Removes a declaration together with its mappings and replacement.
    pub fn remove_repo(&mut self, repo: &RepoPath) -> RemovedRepo {
        let decl = self
            .repos
            .iter()
            .position(|r| &r.path == repo)
            .map(|i| self.repos.remove(i));
        let (maps, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.maps)
            .into_iter()
            .partition(|m| &m.repo == repo);
        self.maps = kept;
        let replace = self.remove_replace(repo);
        RemovedRepo {
            decl,
            maps,
            replace,
        }
    }

    /// Adds a mapping unless the same `(repo, dir)` is already mapped.
    /// Returns `true` if it was added.
    pub fn add_map(&mut self, map: MapDecl) -> bool {
        if self
            .maps
            .iter()
            .any(|m| m.repo == map.repo && m.dir == map.dir)
        {
            return false;
        }
        self.maps.push(map);
        true
    }

    /// Removes the mapping of `(repo, dir)`. Returns it if present.
    pub fn remove_map(&mut self, repo: &RepoPath, dir: &SkillDir) -> Option<MapDecl> {
        let index = self
            .maps
            .iter()
            .position(|m| &m.repo == repo && &m.dir == dir)?;
        Some(self.maps.remove(index))
    }

    /// Inserts or replaces the replacement for `decl.repo`.
    pub fn upsert_replace(&mut self, decl: ReplaceDecl) -> Option<ReplaceDecl> {
        match self.replaces.iter_mut().find(|r| r.repo == decl.repo) {
            Some(existing) => Some(std::mem::replace(existing, decl)),
            None => {
                self.replaces.push(decl);
                None
            }
        }
    }

    /// Removes the replacement for `repo`.
    pub fn remove_replace(&mut self, repo: &RepoPath) -> Option<ReplaceDecl> {
        let index = self.replaces.iter().position(|r| &r.repo == repo)?;
        Some(self.replaces.remove(index))
    }

    /// Adds `disable <name>` unless present. Returns `true` if added.
    pub fn add_disable(&mut self, name: &str) -> bool {
        if self.disables.iter().any(|d| d.name == name) {
            return false;
        }
        self.disables.push(DisableDecl {
            name: name.to_owned(),
            pos: None,
        });
        true
    }

    /// Removes `disable <name>`. Returns `true` if it was present.
    pub fn remove_disable(&mut self, name: &str) -> bool {
        let before = self.disables.len();
        self.disables.retain(|d| d.name != name);
        self.disables.len() != before
    }

    /// Repository identities that no mapping in this manifest references.
    pub fn unreferenced_repos(&self) -> Vec<RepoPath> {
        let mut out: Vec<RepoPath> = self
            .repos
            .iter()
            .filter(|r| !self.maps.iter().any(|m| m.repo == r.path))
            .map(|r| r.path.clone())
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod diagnostics_display_tests {
    use super::*;

    #[test]
    fn warnings_are_marked_in_an_error_listing() {
        let pos = |line| Position {
            file: None,
            line,
            column: 1,
        };
        let diags = Diagnostics(vec![
            Diagnostic {
                severity: Severity::Error,
                pos: Some(pos(1)),
                message: "missing skillmod 1 directive".into(),
            },
            Diagnostic {
                severity: Severity::Warning,
                pos: Some(pos(2)),
                message: "repository x is declared but unmapped".into(),
            },
            Diagnostic {
                severity: Severity::Warning,
                pos: None,
                message: "no position".into(),
            },
        ]);
        assert_eq!(
            diags.to_string(),
            "1:1: missing skillmod 1 directive\n\
             2:1: warning: repository x is declared but unmapped\n\
             warning: no position"
        );
    }
}
