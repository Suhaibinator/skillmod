//! Input revisions and persisted sync status.
//!
//! After every sync (CLI or app), core records the outcome and the input
//! revisions it synced in `<state>/app/sync/<sha256(root or "user")>.json`.
//! A failed sync leaves the (valid) manifests written and records
//! [`SyncStatus::Failed`], so the app can mark the repository unsynced and
//! offer a retry. Comparing [`WorkspaceRevisions`] tells the app whether a
//! watcher event changed anything that needs a re-sync.

use serde::{Deserialize, Serialize};
use skillmod_store::manifest::Revision;
use skillmod_store::{Layer, RepoPath, Timestamp, Version};

use crate::error::ErrorReport;

/// Revisions of one layer's files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerRevisions {
    /// Manifest revision.
    pub manifest: Revision,
    /// Checksum file revision.
    pub sum: Revision,
}

/// Revisions of every input to a sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRevisions {
    /// Committed layer (absent outside a repository).
    pub repository: Option<LayerRevisions>,
    /// Local layer (absent outside a repository).
    pub local: Option<LayerRevisions>,
    /// User layer.
    pub user: LayerRevisions,
    /// `settings.toml`.
    pub settings: Revision,
}

/// Outcome of the most recent sync of a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SyncStatus {
    /// Never synced by this user.
    Never,
    /// Last sync succeeded.
    Synced {
        /// When.
        at: Timestamp,
        /// Inputs synced.
        revisions: WorkspaceRevisions,
    },
    /// Last sync placed every skill except those of some repositories
    /// (only with [`crate::ops::sync::SyncRequest::isolate_sources`]);
    /// manifests remain as written.
    PartlyFailed {
        /// When.
        at: Timestamp,
        /// The repositories that failed, each with its error.
        failures: Vec<SourceFailure>,
        /// Inputs attempted.
        revisions: WorkspaceRevisions,
    },
    /// Last sync failed; manifests remain as written.
    Failed {
        /// When.
        at: Timestamp,
        /// Why.
        error: ErrorReport,
        /// Inputs attempted.
        revisions: WorkspaceRevisions,
    },
}

/// One repository that failed in a partly failed sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFailure {
    /// Repository identity.
    pub repo: RepoPath,
    /// Declared version.
    pub version: Version,
    /// Layer owning the declaration.
    pub owner: Layer,
    /// Why.
    pub error: ErrorReport,
}

impl SyncStatus {
    /// True if a sync is needed: never synced, failed, or inputs changed
    /// since the last successful sync.
    pub fn needs_sync(&self, current: &WorkspaceRevisions) -> bool {
        match self {
            SyncStatus::Synced { revisions, .. } => revisions != current,
            _ => true,
        }
    }
}

/// `<state>/app/sync/<sha256(root or "user")>.json`.
pub(crate) fn status_path(
    app_state_dir: &std::path::Path,
    root: Option<&std::path::Path>,
) -> std::path::PathBuf {
    let key = match root {
        Some(root) => root.to_string_lossy().into_owned(),
        None => "user".to_owned(),
    };
    app_state_dir
        .join("sync")
        .join(format!("{}.json", crate::util::sha256_hex(key.as_bytes())))
}

/// Reads a persisted status; [`SyncStatus::Never`] if absent.
pub(crate) fn read_status(path: &std::path::Path) -> crate::error::Result<SyncStatus> {
    Ok(crate::util::read_json(path)?.unwrap_or(SyncStatus::Never))
}

/// Persists a status.
pub(crate) fn write_status(
    path: &std::path::Path,
    status: &SyncStatus,
) -> crate::error::Result<()> {
    crate::util::write_json(path, status)
}
