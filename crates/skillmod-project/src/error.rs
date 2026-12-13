//! Error type for the project layer.

use std::path::PathBuf;

use crate::skill::SpecViolation;

/// Convenience alias.
pub type Result<T, E = ProjectError> = std::result::Result<T, E>;

/// Failures from skill validation, scanning, settings, and projection.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProjectError {
    /// A mapped directory's `SKILL.md` breaks the Agent Skills
    /// specification. Mapped skills must be valid; unmanaged skills are
    /// reported in the effective view instead.
    #[error("{dir}: invalid SKILL.md: {}", violations.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("; "))]
    InvalidSkill {
        /// The skill directory.
        dir: PathBuf,
        /// Every violation found.
        violations: Vec<SpecViolation>,
    },

    /// A mapping directory is absolute, escapes its root, or resolves
    /// outside it.
    #[error("{dir:?} escapes {root}")]
    EscapesRoot {
        /// The snapshot or working-tree root.
        root: PathBuf,
        /// The relative directory.
        dir: String,
    },

    /// A mapped directory (or something inside it) is a symlink.
    #[error("symlink {path} is not portable and is not allowed in a mapped skill")]
    SymlinkInSkill {
        /// The symlink.
        path: PathBuf,
    },

    /// A mapping directory is spelled differently from the directory on
    /// disk (it resolved only because the file system ignores case or
    /// Unicode normalization; it would not resolve on every computer).
    #[error("{dir}: {written:?} is spelled {} on disk; mapping directories must match exactly", actual.as_deref().map(|a| format!("{a:?}")).unwrap_or_else(|| "differently".to_owned()))]
    MappingSpelling {
        /// The directory as written.
        dir: PathBuf,
        /// The component as written in the mapping.
        written: String,
        /// The component's on-disk spelling, when it could be identified.
        actual: Option<String>,
    },

    /// A mapped directory has no `SKILL.md`.
    #[error("{dir} has no SKILL.md")]
    MissingSkillFile {
        /// The directory.
        dir: PathBuf,
    },

    /// Two effective skills in one projection target share a name.
    #[error("skill name {name:?} is provided by both {first} and {second}")]
    NameCollision {
        /// The shared name.
        name: String,
        /// Description of the first source (e.g. `github.com/a/b@v1 skills/x`).
        first: String,
        /// Description of the second source.
        second: String,
    },

    /// Selecting by name found the name at more than one directory; the
    /// caller must select by directory.
    #[error("skill {name:?} occurs at more than one directory ({}); select it by directory", dirs.join(", "))]
    AmbiguousName {
        /// The name.
        name: String,
        /// Every directory declaring it.
        dirs: Vec<String>,
    },

    /// Selecting by name found nothing.
    #[error("no skill named {name:?} in the snapshot")]
    NameNotFound {
        /// The name.
        name: String,
    },

    /// An agent id is not in the agent table.
    #[error("unknown agent {id:?} (known: {})", known.join(", "))]
    UnknownAgent {
        /// The requested id.
        id: String,
        /// Every known id.
        known: Vec<String>,
    },

    /// `settings.toml` is malformed.
    #[error("{path}: {message}")]
    Settings {
        /// The settings file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },

    /// A projection directory or one of its parents is a symlink.
    #[error("projection directory {path} has a symlinked parent; refusing to write through it")]
    SymlinkedProjectionParent {
        /// The symlinked path.
        path: PathBuf,
    },

    /// A path skillmod wants to manage already exists and is not owned by
    /// skillmod.
    #[error("{path} exists and is not managed by skillmod")]
    UnmanagedCollision {
        /// The colliding path.
        path: PathBuf,
    },

    /// The ownership record is unreadable or inconsistent.
    #[error("link ownership state {path}: {message}")]
    OwnershipState {
        /// The state file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },

    /// An I/O error on a specific path.
    #[error("{path}: {source}")]
    Io {
        /// The path.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl ProjectError {
    /// Wraps an I/O error with its path.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        ProjectError::Io {
            path: path.into(),
            source,
        }
    }
}
