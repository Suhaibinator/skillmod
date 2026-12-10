//! Error type for the storage layer.

use std::path::PathBuf;

use crate::layers::Layer;
use crate::manifest::{Diagnostics, Revision};
use crate::repo_path::RepoPath;
use crate::version::Version;

/// Convenience alias for results in this crate.
pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Every failure the storage layer can report.
///
/// Variants carry enough structured context for a GUI to show the failure
/// "in context" (which repository, which layer, which file) without parsing
/// the message.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// A manifest failed to parse or validate. Contains every diagnostic
    /// found in one pass, with file positions.
    #[error("{0}")]
    Manifest(Diagnostics),

    /// A `skill.sum` file is malformed.
    #[error("{path}:{line}: {message}")]
    SumSyntax {
        /// The checksum file.
        path: PathBuf,
        /// 1-based line number.
        line: u32,
        /// What is wrong with the line.
        message: String,
    },

    /// Content hashed differently from what a checksum file (or an existing
    /// immutable cache entry) recorded for the same repository and version.
    #[error("checksum mismatch for {repo}@{version}: recorded {recorded}, got {actual}")]
    ChecksumMismatch {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
        /// The previously recorded hash.
        recorded: String,
        /// The hash just computed.
        actual: String,
    },

    /// `--frozen` resolution found no checksum for a remote snapshot in the
    /// layer that owns its declaration.
    #[error("missing checksum for {repo}@{version} in the {layer} layer (frozen)")]
    MissingChecksum {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
        /// Layer whose sum file must authenticate the declaration.
        layer: Layer,
    },

    /// A logical repository identity is not a valid portable path.
    #[error("invalid repository path {path:?}: {reason}")]
    InvalidRepoPath {
        /// The rejected input.
        path: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A version string is not a canonical semantic or pseudo-version.
    #[error("invalid version {input:?}: {reason}")]
    InvalidVersion {
        /// The rejected input.
        input: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A tree hash is not a canonical `h1:` SHA-256 hash.
    #[error("invalid tree hash {input:?}: {reason}")]
    InvalidHash {
        /// The rejected input.
        input: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A version query names something manifests may not retain (a branch,
    /// an abbreviated commit, a floating name) or does not exist as an exact
    /// tag.
    #[error("unsupported version query {query:?}: {reason}")]
    UnsupportedQuery {
        /// The rejected query.
        query: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A Git source URL is not acceptable (relative, embeds credentials,
    /// insecure transport, ...).
    #[error("invalid Git source {url:?}: {reason}")]
    InvalidGitUrl {
        /// The rejected URL, redacted.
        url: String,
        /// Why it was rejected.
        reason: String,
    },

    /// The repository or version does not exist in the source.
    #[error("{repo}@{query}: not found in {source_url}")]
    NotFound {
        /// Repository identity.
        repo: RepoPath,
        /// The query or version that was not found.
        query: String,
        /// Redacted source URL.
        source_url: String,
    },

    /// A `git` command failed.
    #[error("git {operation} failed for {source_url}: {}", git_detail(*.failure, .stderr))]
    Git {
        /// What skillmod was doing, e.g. `clone`, `fetch`, `archive`.
        operation: String,
        /// Redacted source URL.
        source_url: String,
        /// Exit status, if the process ran.
        status: Option<i32>,
        /// Bounded, redacted standard error.
        stderr: String,
        /// Why it failed, as far as Git's message tells.
        failure: GitFailure,
    },

    /// The `git` executable could not be started.
    #[error("cannot run git ({program}): {source}")]
    GitUnavailable {
        /// The program that was attempted.
        program: PathBuf,
        /// The spawn error.
        #[source]
        source: std::io::Error,
    },

    /// Offline mode was requested but the needed VCS or snapshot data is
    /// not cached.
    #[error("{what} is not cached (offline)")]
    Offline {
        /// Human description of the missing item.
        what: String,
    },

    /// A snapshot exceeded a configured bound.
    #[error("snapshot of {repo} exceeds the {kind} limit of {limit}")]
    LimitExceeded {
        /// Repository identity.
        repo: RepoPath,
        /// Which limit: `archive bytes`, `extracted bytes`, or `files`.
        kind: &'static str,
        /// The configured bound.
        limit: u64,
    },

    /// A snapshot or mapping contained an unsafe path (absolute, escaping,
    /// non-regular file, symlink, case-fold collision, ...).
    #[error("unsafe path {path:?} in {context}: {reason}")]
    UnsafePath {
        /// The offending path as found.
        path: String,
        /// Where it was found (repository@version or a directory).
        context: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A cached snapshot is bound to a different Git source than the
    /// declaration now names. One identity may not silently switch origins.
    #[error(
        "{repo}@{version} is cached from a different source ({cached}) than declared ({declared})"
    )]
    SourceMismatch {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
        /// Redacted origin recorded in the cache.
        cached: String,
        /// Redacted origin now declared.
        declared: String,
    },

    /// A cache entry is damaged (metadata unreadable, tree hash changed,
    /// unexpected file types).
    #[error("cache entry {dir} is corrupt: {reason}")]
    CacheCorrupt {
        /// The entry directory.
        dir: PathBuf,
        /// What is wrong.
        reason: String,
    },

    /// A file changed on disk since it was read; the write was refused so an
    /// external edit is never overwritten.
    #[error("{path} changed on disk (expected revision {expected}, found {actual})")]
    Conflict {
        /// The file.
        path: PathBuf,
        /// The revision the caller read.
        expected: Revision,
        /// The revision now on disk.
        actual: Revision,
    },

    /// A required directory could not be determined (no home directory, ...).
    #[error("cannot determine {what}")]
    NoDirectory {
        /// Which directory.
        what: &'static str,
    },

    /// The operation was cancelled through its [`crate::task::CancelToken`].
    #[error("cancelled")]
    Cancelled,

    /// An I/O error on a specific path.
    #[error("{path}: {source}")]
    Io {
        /// The path being accessed.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl StoreError {
    /// Wraps an I/O error with the path it concerns.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        StoreError::Io {
            path: path.into(),
            source,
        }
    }

    /// True for errors that are worth retrying later without changing any
    /// input (network failures, offline misses, cancellation).
    ///
    /// Git failures are transient unless Git reported that credentials, the
    /// SSH host key, or the repository itself is the problem: those need
    /// the user to change something first.
    pub fn is_transient(&self) -> bool {
        match self {
            StoreError::Git { failure, .. } => failure.is_transient(),
            StoreError::Offline { .. } | StoreError::Cancelled => true,
            _ => false,
        }
    }
}

/// The cause of a failed `git` command, classified from its error output.
///
/// Classification is best effort: Git and the transports it runs (curl,
/// OpenSSH, credential helpers) report failures only as text. Skillmod runs
/// Git with untranslated messages so the patterns are stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GitFailure {
    /// Credentials are missing or were rejected (HTTP 401/403 without
    /// usable credentials, SSH `Permission denied`). Skillmod never prompts,
    /// so a private repository needs a credential helper, a token in the
    /// user's Git config, or a key in the SSH agent.
    Auth,
    /// The SSH host key is unknown or changed.
    HostKey,
    /// The host answered that the repository does not exist. Hosts such as
    /// GitHub also say this for private repositories the credentials cannot
    /// see.
    RepositoryNotFound,
    /// The host could not be reached, the connection failed or stalled, or
    /// TLS failed.
    Network,
    /// Anything else (including local repository problems).
    Other,
}

impl GitFailure {
    /// Whether retrying without changing anything may succeed.
    pub fn is_transient(self) -> bool {
        matches!(self, GitFailure::Network | GitFailure::Other)
    }

    /// A one-line explanation, empty for [`GitFailure::Other`].
    pub fn summary(self) -> &'static str {
        match self {
            GitFailure::Auth => {
                "Authentication failed or no credentials are available (skillmod never prompts; \
                 the source must be readable with your Git credential helper or SSH agent)"
            }
            GitFailure::HostKey => {
                "SSH host key verification failed (connect to the host once with ssh to check \
                 and record its key)"
            }
            GitFailure::RepositoryNotFound => "repository not found",
            GitFailure::Network => "network error",
            GitFailure::Other => "",
        }
    }
}

fn git_detail(failure: GitFailure, stderr: &str) -> String {
    match failure.summary() {
        "" => stderr.to_owned(),
        summary => format!("{summary}: {stderr}"),
    }
}
