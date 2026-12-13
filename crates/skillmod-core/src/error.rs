//! Core errors and their serializable form.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use skillmod_project::ProjectError;
use skillmod_store::manifest::{Diagnostics, Revision};
use skillmod_store::{GitFailure, Layer, RepoPath, StoreError};

/// Convenience alias.
pub type Result<T, E = CoreError> = std::result::Result<T, E>;

/// Every failure a core operation can report.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CoreError {
    /// From the storage layer.
    #[error(transparent)]
    Store(#[from] StoreError),

    /// From the project layer.
    #[error(transparent)]
    Project(#[from] ProjectError),

    /// A layer's manifest does not parse; the operation cannot proceed.
    #[error("{path}: invalid {layer} manifest:\n{diagnostics}")]
    InvalidManifest {
        /// The layer.
        layer: Layer,
        /// The file.
        path: PathBuf,
        /// Every diagnostic.
        diagnostics: Diagnostics,
    },

    /// A manifest or sum file changed since it was read.
    #[error("{path} ({layer} layer) changed on disk since it was read; reload and try again")]
    Conflict {
        /// The layer.
        layer: Layer,
        /// The file.
        path: PathBuf,
        /// The revision the caller based its edit on.
        expected: Revision,
        /// The revision found.
        actual: Revision,
    },

    /// The operation needs a repository but the workspace is user-only.
    #[error("not inside a repository (use --user for the user layer)")]
    NoRepository,

    /// The repository has no `skill.mod` and the operation needs one.
    #[error("{root} has no skill.mod (run `skillmod init`)")]
    NotInitialized {
        /// Repository root.
        root: PathBuf,
    },

    /// `init` found an existing `skill.mod`.
    #[error("{path} already exists")]
    AlreadyInitialized {
        /// The existing file.
        path: PathBuf,
    },

    /// The repository is not declared where the operation needs it.
    #[error("{repo} is not declared in the {layer} layer")]
    UndeclaredRepo {
        /// Repository identity.
        repo: RepoPath,
        /// Layer searched.
        layer: Layer,
    },

    /// A new repository needs `--git` and no lower layer declares one.
    #[error("{repo} is not declared yet; give its Git URL (--git)")]
    GitUrlRequired {
        /// Repository identity.
        repo: RepoPath,
    },

    /// No mapping of this name exists in the layer.
    #[error("no skill named {name:?} is mapped in the {layer} layer")]
    NotMapped {
        /// Skill name.
        name: String,
        /// Layer searched.
        layer: Layer,
    },

    /// Two effective skills in one projection target share a name.
    #[error("skill {name:?} is provided by both {first} and {second}")]
    NameCollision {
        /// The name.
        name: String,
        /// First source description.
        first: String,
        /// Second source description.
        second: String,
    },

    /// No agents are enabled, so there is nothing to project into.
    #[error("no agents are enabled (run `skillmod agents --enable NAME`)")]
    NoAgents,

    /// `cache gc --delete` refused because reachability is uncertain.
    #[error("refusing to delete cache entries: {}", problems.join("; "))]
    UnsafeCacheDeletion {
        /// Why reachability could not be established.
        problems: Vec<String>,
    },

    /// Changing a repository's Git URL was refused because the new URL
    /// serves different content for the pinned version. Nothing changed.
    #[error(
        "{url} serves different content for {repo} {version} (tree hash {actual}, recorded {recorded}); the Git URL was not changed"
    )]
    UrlContentMismatch {
        /// Repository identity.
        repo: RepoPath,
        /// The pinned version.
        version: skillmod_store::Version,
        /// The new URL, redacted.
        url: String,
        /// The checksum recorded for the pinned version.
        recorded: String,
        /// The tree hash the new URL produced.
        actual: String,
    },

    /// Changing a repository's Git URL needs a recorded checksum for the
    /// pinned version (in the layer's sum file, or a downloaded copy) to
    /// prove the new URL serves the same content; there is none.
    #[error(
        "no checksum is recorded for {repo} {version} in the {layer} layer and it is not downloaded, so the new URL can't be checked against it"
    )]
    NoRecordedChecksum {
        /// Repository identity.
        repo: RepoPath,
        /// The pinned version.
        version: skillmod_store::Version,
        /// The layer whose declaration was to change.
        layer: Layer,
    },

    /// A request is malformed (conflicting options, wrong layer, ...).
    #[error("{0}")]
    InvalidRequest(String),

    /// Cancelled through the task's token.
    #[error("cancelled")]
    Cancelled,

    /// I/O on a specific path.
    #[error("{path}: {source}")]
    Io {
        /// The path.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl CoreError {
    /// True for [`CoreError::Cancelled`] and cancelled store operations.
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            CoreError::Cancelled | CoreError::Store(StoreError::Cancelled)
        )
    }

    /// True for revision conflicts (the UI should reload, not retry blindly).
    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            CoreError::Conflict { .. } | CoreError::Store(StoreError::Conflict { .. })
        )
    }

    /// A serializable, cloneable summary for UIs and `--json`.
    pub fn report(&self) -> ErrorReport {
        let mut report = ErrorReport {
            kind: ErrorKind::Other,
            message: self.to_string(),
            layer: None,
            path: None,
            repo: None,
            retryable: false,
            hint: None,
            git: None,
        };
        match self {
            CoreError::Store(e) => fill_store(&mut report, e),
            CoreError::Project(e) => fill_project(&mut report, e),
            CoreError::InvalidManifest { layer, path, .. } => {
                report.kind = ErrorKind::Manifest;
                report.layer = Some(*layer);
                report.path = Some(path.clone());
                report.hint = Some(format!("fix {} and try again", path.display()));
            }
            CoreError::Conflict { layer, path, .. } => {
                report.kind = ErrorKind::Conflict;
                report.layer = Some(*layer);
                report.path = Some(path.clone());
                report.hint = Some("reload the file and redo the change".to_owned());
            }
            CoreError::NoRepository => {
                report.kind = ErrorKind::InvalidRequest;
                report.hint =
                    Some("run inside a repository, or use --user for the user layer".to_owned());
            }
            CoreError::NotInitialized { root } => {
                report.kind = ErrorKind::InvalidRequest;
                report.path = Some(root.join("skill.mod"));
                report.hint = Some("run `skillmod init`".to_owned());
            }
            CoreError::AlreadyInitialized { path } => {
                report.kind = ErrorKind::InvalidRequest;
                report.path = Some(path.clone());
            }
            CoreError::UndeclaredRepo { repo, layer } => {
                report.kind = ErrorKind::NotFound;
                report.layer = Some(*layer);
                report.repo = Some(repo.to_string());
                report.hint = Some(format!(
                    "declare it first with `skillmod get {repo}@latest`"
                ));
            }
            CoreError::GitUrlRequired { repo } => {
                report.kind = ErrorKind::InvalidRequest;
                report.repo = Some(repo.to_string());
                report.hint = Some("pass --git URL".to_owned());
            }
            CoreError::NotMapped { layer, .. } => {
                report.kind = ErrorKind::NotFound;
                report.layer = Some(*layer);
            }
            CoreError::NameCollision { .. } => {
                report.kind = ErrorKind::NameCollision;
                report.hint = Some(
                    "remove one mapping, or disable one of the names in a higher layer".to_owned(),
                );
            }
            CoreError::NoAgents => {
                report.kind = ErrorKind::InvalidRequest;
                report.hint = Some("run `skillmod agents --enable NAME`".to_owned());
            }
            CoreError::UnsafeCacheDeletion { .. } => {
                report.kind = ErrorKind::InvalidRequest;
                report.hint = Some("resolve the listed problems, then retry".to_owned());
            }
            CoreError::UrlContentMismatch { repo, .. } => {
                report.kind = ErrorKind::Checksum;
                report.repo = Some(repo.to_string());
                report.hint = Some(
                    "the new URL is not the same repository at this version; pick another \
                     version, or add it as a separate source with its own name"
                        .to_owned(),
                );
            }
            CoreError::NoRecordedChecksum { repo, .. } => {
                // No `layer`: the app reads a checksum report with a layer
                // as "missing checksum, waiting for your OK".
                report.kind = ErrorKind::Checksum;
                report.repo = Some(repo.to_string());
                report.hint = Some(
                    "sync once with the current URL to record the checksum, or choose a \
                     version together with the new URL"
                        .to_owned(),
                );
            }
            CoreError::InvalidRequest(_) => report.kind = ErrorKind::InvalidRequest,
            CoreError::Cancelled => {
                report.kind = ErrorKind::Cancelled;
                report.retryable = true;
            }
            CoreError::Io { path, .. } => {
                report.kind = ErrorKind::Io;
                report.path = Some(path.clone());
            }
        }
        report
    }
}

fn fill_store(report: &mut ErrorReport, error: &StoreError) {
    report.retryable = error.is_transient();
    report.kind = match error {
        StoreError::Manifest(diagnostics) => {
            report.path = diagnostics
                .0
                .iter()
                .find_map(|d| d.pos.as_ref().and_then(|p| p.file.clone()));
            ErrorKind::Manifest
        }
        StoreError::SumSyntax { path, .. } => {
            report.path = Some(path.clone());
            ErrorKind::Checksum
        }
        StoreError::ChecksumMismatch { repo, .. } => {
            report.repo = Some(repo.to_string());
            report.hint = Some(
                "the content changed since its checksum was recorded (a moved tag?); \
                 investigate before changing skill.sum"
                    .to_owned(),
            );
            ErrorKind::Checksum
        }
        StoreError::MissingChecksum { repo, layer, .. } => {
            report.repo = Some(repo.to_string());
            report.layer = Some(*layer);
            report.hint =
                Some("run `skillmod download` without --frozen to record the checksum".to_owned());
            ErrorKind::Checksum
        }
        StoreError::SourceMismatch { repo, .. } => {
            report.repo = Some(repo.to_string());
            report.hint = Some(
                "the cached snapshot came from another URL; run `skillmod cache gc --delete` \
                 after removing references to it"
                    .to_owned(),
            );
            ErrorKind::Checksum
        }
        StoreError::CacheCorrupt { dir, .. } => {
            report.path = Some(dir.clone());
            ErrorKind::Checksum
        }
        StoreError::InvalidRepoPath { .. }
        | StoreError::InvalidVersion { .. }
        | StoreError::InvalidHash { .. }
        | StoreError::UnsupportedQuery { .. }
        | StoreError::InvalidGitUrl { .. } => ErrorKind::InvalidRequest,
        StoreError::NotFound { repo, .. } => {
            report.repo = Some(repo.to_string());
            ErrorKind::NotFound
        }
        StoreError::Git {
            failure,
            source_url,
            stderr,
            ..
        } => {
            report.git = Some(GitAccess::of(*failure, stderr));
            // Credentials are `Auth`; a host-key failure stays `Network`
            // (a connection problem the user fixes outside skillmod).
            // `retryable` and the hint say that retrying alone will not
            // help either.
            match failure {
                GitFailure::Auth => {
                    report.hint = Some(format!(
                        "make sure `git ls-remote {source_url}` works in a terminal; \
                         skillmod uses your Git credential helper and SSH agent and never prompts"
                    ));
                    ErrorKind::Auth
                }
                GitFailure::HostKey => {
                    report.hint = Some(
                        "connect to the host once with ssh (for example `ssh -T git@HOST`) \
                         to check and record its host key"
                            .to_owned(),
                    );
                    ErrorKind::Network
                }
                GitFailure::RepositoryNotFound => {
                    report.hint = Some(
                        "check the Git URL; a private repository also looks missing when \
                         your credentials cannot see it"
                            .to_owned(),
                    );
                    ErrorKind::NotFound
                }
                _ => ErrorKind::Network,
            }
        }
        StoreError::GitUnavailable { .. } => {
            report.retryable = true;
            ErrorKind::Network
        }
        StoreError::Offline { .. } => {
            report.hint = Some("retry without --offline".to_owned());
            ErrorKind::Offline
        }
        StoreError::LimitExceeded { repo, .. } => {
            report.repo = Some(repo.to_string());
            ErrorKind::InvalidSkill
        }
        StoreError::UnsafePath { .. } => ErrorKind::InvalidSkill,
        StoreError::Conflict { path, .. } => {
            report.path = Some(path.clone());
            report.hint = Some("reload the file and redo the change".to_owned());
            ErrorKind::Conflict
        }
        StoreError::NoDirectory { .. } => ErrorKind::Io,
        StoreError::Cancelled => ErrorKind::Cancelled,
        StoreError::Io { path, .. } => {
            report.path = Some(path.clone());
            ErrorKind::Io
        }
        _ => ErrorKind::Other,
    };
}

fn fill_project(report: &mut ErrorReport, error: &ProjectError) {
    report.kind = match error {
        ProjectError::InvalidSkill { dir, .. }
        | ProjectError::MissingSkillFile { dir }
        | ProjectError::MappingSpelling { dir, .. } => {
            report.path = Some(dir.clone());
            ErrorKind::InvalidSkill
        }
        ProjectError::EscapesRoot { .. } => ErrorKind::InvalidSkill,
        ProjectError::SymlinkInSkill { path } => {
            report.path = Some(path.clone());
            ErrorKind::InvalidSkill
        }
        ProjectError::NameCollision { .. } => ErrorKind::NameCollision,
        ProjectError::AmbiguousName { .. } => {
            report.hint = Some("select the skill by directory (--map DIR)".to_owned());
            ErrorKind::InvalidRequest
        }
        ProjectError::NameNotFound { .. } => {
            report.hint = Some("run `skillmod skills <repo>@<version>` to list names".to_owned());
            ErrorKind::NotFound
        }
        ProjectError::UnknownAgent { .. } => ErrorKind::InvalidRequest,
        ProjectError::Settings { path, .. } => {
            report.path = Some(path.clone());
            ErrorKind::InvalidRequest
        }
        ProjectError::SymlinkedProjectionParent { path }
        | ProjectError::UnmanagedCollision { path } => {
            report.path = Some(path.clone());
            ErrorKind::Projection
        }
        ProjectError::OwnershipState { path, .. } => {
            report.path = Some(path.clone());
            ErrorKind::Projection
        }
        ProjectError::Io { path, .. } => {
            report.path = Some(path.clone());
            ErrorKind::Io
        }
        _ => ErrorKind::Other,
    };
}

/// Coarse classification for UI treatment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Manifest syntax or validation.
    Manifest,
    /// External edit detected.
    Conflict,
    /// Checksum mismatch or missing checksum.
    Checksum,
    /// Git or network failure (retryable unless the host key is the
    /// problem).
    Network,
    /// Git could not sign in: credentials are missing or were rejected
    /// (not retryable until the user fixes their Git credentials or SSH
    /// agent; skillmod never prompts).
    Auth,
    /// Needed data not cached in offline mode.
    Offline,
    /// Repository or version not found.
    NotFound,
    /// Invalid skill or mapping.
    InvalidSkill,
    /// Duplicate effective skill name.
    NameCollision,
    /// Link projection failure (collision, symlinked parent, ...).
    Projection,
    /// Bad request or missing precondition.
    InvalidRequest,
    /// Cancelled.
    Cancelled,
    /// File-system error.
    Io,
    /// Anything else.
    Other,
}

/// What a failed Git command says about access to the source (the app's
/// §9.6 kinds), as far as Git's untranslated output tells. Where the output
/// can't tell two cases apart, the more general one is reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum GitAccess {
    /// The host says there is no such repository (hosts also say this for
    /// a private repository the credentials can't see), or a local path
    /// holds no repository.
    RepositoryNotFound,
    /// Git has no saved sign-in and would have had to prompt.
    SignInNeeded,
    /// Credentials or SSH keys were offered and refused (or, for SSH, no
    /// usable key was offered: Git's output doesn't tell those apart).
    Refused,
    /// The SSH host isn't known on this computer yet.
    UnknownHost,
    /// The SSH host presented a different key than the one saved.
    HostKeyChanged,
    /// SSH host-key verification failed and the output doesn't say why.
    HostKey,
    /// The host couldn't be reached (DNS, connection, TLS, timeout).
    Unreachable,
    /// Any other Git failure.
    Other,
}

impl GitAccess {
    /// Refines the store's classification with Git's (untranslated) output.
    pub fn of(failure: GitFailure, stderr: &str) -> Self {
        let text = stderr.to_ascii_lowercase();
        let any = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
        match failure {
            GitFailure::Auth
                if any(&[
                    "could not read username",
                    "could not read password",
                    "terminal prompts disabled",
                ]) =>
            {
                GitAccess::SignInNeeded
            }
            GitFailure::Auth => GitAccess::Refused,
            GitFailure::HostKey
                if any(&[
                    "remote host identification has changed",
                    "host key has changed",
                    "offending ",
                ]) =>
            {
                GitAccess::HostKeyChanged
            }
            GitFailure::HostKey if any(&["host key is known for", "authenticity of host"]) => {
                GitAccess::UnknownHost
            }
            GitFailure::HostKey => GitAccess::HostKey,
            GitFailure::RepositoryNotFound => GitAccess::RepositoryNotFound,
            GitFailure::Network => GitAccess::Unreachable,
            _ => GitAccess::Other,
        }
    }
}

/// A serializable error for UIs, JSON output, and persisted sync status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReport {
    /// Classification.
    pub kind: ErrorKind,
    /// Full message.
    pub message: String,
    /// Layer involved, if any.
    pub layer: Option<Layer>,
    /// File involved, if any.
    pub path: Option<PathBuf>,
    /// Repository involved, if any.
    pub repo: Option<String>,
    /// True if retrying unchanged may succeed.
    pub retryable: bool,
    /// Suggested next step, if any.
    pub hint: Option<String>,
    /// For a failed Git command, what it says about access to the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitAccess>,
}

impl std::fmt::Display for ErrorReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(failure: GitFailure) -> ErrorReport {
        CoreError::Store(StoreError::Git {
            operation: "clone".to_owned(),
            source_url: "https://example.com/acme/skills.git".to_owned(),
            status: Some(128),
            stderr: "fatal: something".to_owned(),
            failure,
        })
        .report()
    }

    #[test]
    fn git_failures_map_to_kinds_hints_and_retryability() {
        let auth = git(GitFailure::Auth);
        assert_eq!(auth.kind, ErrorKind::Auth);
        assert!(!auth.retryable);
        assert!(auth.message.contains("Authentication"), "{}", auth.message);
        assert!(
            auth.hint
                .as_deref()
                .is_some_and(|h| h.contains("git ls-remote https://example.com/acme/skills.git"))
        );

        let host_key = git(GitFailure::HostKey);
        assert_eq!(host_key.kind, ErrorKind::Network);
        assert!(!host_key.retryable);
        assert!(host_key.hint.is_some());

        let missing = git(GitFailure::RepositoryNotFound);
        assert_eq!(missing.kind, ErrorKind::NotFound);
        assert!(!missing.retryable);

        for failure in [GitFailure::Network, GitFailure::Other] {
            let report = git(failure);
            assert_eq!(report.kind, ErrorKind::Network);
            assert!(report.retryable);
            assert_eq!(report.hint, None);
        }
    }

    #[test]
    fn git_access_tells_the_app_which_kind() {
        use GitAccess::*;
        for (failure, stderr, want) in [
            (
                GitFailure::Auth,
                "fatal: could not read Username for 'https://h': terminal prompts disabled",
                SignInNeeded,
            ),
            (
                GitFailure::Auth,
                "fatal: Authentication failed for 'https://h/a/b.git/'",
                Refused,
            ),
            (
                GitFailure::Auth,
                "git@h: Permission denied (publickey).",
                Refused,
            ),
            (
                GitFailure::HostKey,
                "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed.",
                HostKeyChanged,
            ),
            (
                GitFailure::HostKey,
                "No ED25519 host key is known for h and you have requested strict checking.\nHost key verification failed.",
                UnknownHost,
            ),
            (
                GitFailure::HostKey,
                "Host key verification failed.",
                HostKey,
            ),
            (GitFailure::RepositoryNotFound, "", RepositoryNotFound),
            (GitFailure::Network, "", Unreachable),
            (GitFailure::Other, "", Other),
        ] {
            assert_eq!(GitAccess::of(failure, stderr), want, "{stderr}");
        }
        assert_eq!(git(GitFailure::Auth).git, Some(Refused));
        // Not a Git failure: no access kind, and nothing extra in JSON.
        let report = CoreError::Cancelled.report();
        assert_eq!(report.git, None);
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("\"git\""), "{json}");
        // Reports persisted before the field existed still load.
        let old = r#"{"kind":"network","message":"m","layer":null,"path":null,"repo":null,"retryable":true,"hint":null}"#;
        let back: ErrorReport = serde_json::from_str(old).unwrap();
        assert_eq!(back.git, None);
    }
}
