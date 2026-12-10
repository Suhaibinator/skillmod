//! Cancellation and progress plumbing shared by every long-running call.
//!
//! The same [`CancelToken`] is re-exported by `skillmod-core`, so a GUI can
//! hand one token to a core operation and have it reach the Git child
//! process that is doing the work.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Result, StoreError};
use crate::repo_path::RepoPath;
use crate::version::Version;

/// A cheap, cloneable cancellation flag.
///
/// Cancellation is cooperative: functions poll [`CancelToken::check`] between
/// steps, and Git commands are killed when the token fires while they run.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A token that has not been cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. Idempotent; visible to every clone.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Returns [`StoreError::Cancelled`] if cancellation was requested.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(StoreError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// A progress notification from the storage layer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreProgress {
    /// Cloning a Git source into the VCS cache for the first time.
    Cloning {
        /// Redacted URL.
        url: String,
    },
    /// Refreshing an existing VCS mirror.
    Fetching {
        /// Redacted URL.
        url: String,
    },
    /// Resolving a version query.
    Resolving {
        /// Redacted URL.
        url: String,
        /// The query being resolved.
        query: String,
    },
    /// Streaming and validating a snapshot archive.
    Archiving {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
    },
    /// Installing a validated snapshot into the cache.
    Installing {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
    },
    /// Re-hashing a cached snapshot.
    Verifying {
        /// Repository identity.
        repo: RepoPath,
        /// Version.
        version: Version,
    },
}

/// Callback receiving progress events. Called on the worker thread that runs
/// the operation; implementations must not block.
pub type ProgressFn = Arc<dyn Fn(StoreProgress) + Send + Sync>;

/// Context threaded through every long-running storage call.
#[derive(Clone, Default)]
pub struct TaskContext {
    /// Cancellation flag polled by the callee.
    pub cancel: CancelToken,
    /// Optional progress sink.
    pub progress: Option<ProgressFn>,
}

impl TaskContext {
    /// A context that is never cancelled and reports nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// Emits a progress event if a sink is installed.
    pub fn report(&self, event: StoreProgress) {
        if let Some(progress) = &self.progress {
            progress(event);
        }
    }

    /// Shorthand for `self.cancel.check()`.
    pub fn check(&self) -> Result<()> {
        self.cancel.check()
    }
}

impl std::fmt::Debug for TaskContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskContext")
            .field("cancel", &self.cancel)
            .field("progress", &self.progress.is_some())
            .finish()
    }
}
