//! Cancellation, progress, and a thread helper for blocking operations.
//!
//! In the desktop app, run operations on GPUI's background executor:
//!
//! ```ignore
//! let task = Task::new().with_progress(move |event| progress_tx.send(event).ok());
//! let cancel = task.cancel_token();          // keep for the Cancel button
//! let ws = workspace.clone();
//! cx.background_spawn(async move { ws.sync(SyncRequest::default(), &task) })
//! ```
//!
//! The CLI calls operations directly and cancels on Ctrl-C.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;

use serde::{Deserialize, Serialize};
use skillmod_store::RepoPath;
use skillmod_store::task::{StoreProgress, TaskContext};

pub use skillmod_store::task::CancelToken;

use crate::error::{CoreError, Result};

/// A coarse phase of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Reading manifests and settings.
    Reading,
    /// Resolving versions.
    Resolving,
    /// Downloading snapshots.
    Downloading,
    /// Verifying checksums and skills.
    Verifying,
    /// Creating or pruning links.
    Linking,
    /// Writing manifests or sums.
    Writing,
}

/// A progress notification.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressEvent {
    /// Entered a phase.
    Phase(Phase),
    /// Started work on one repository (`index` of `total`, 0-based).
    Repo {
        /// Repository identity.
        repo: RepoPath,
        /// Position.
        index: usize,
        /// Total repositories in this phase.
        total: usize,
    },
    /// A storage-level event (clone, fetch, archive, install).
    Store(StoreProgress),
    /// A human-readable note.
    Message(String),
}

/// Progress callback type. Invoked on the worker thread; must not block.
pub type ProgressCallback = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

/// Context passed to every core operation.
#[derive(Clone, Default)]
pub struct Task {
    cancel: CancelToken,
    progress: Option<ProgressCallback>,
}

impl Task {
    /// A fresh, uncancelled task with no progress sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs a progress callback.
    pub fn with_progress(
        mut self,
        callback: impl Fn(ProgressEvent) + Send + Sync + 'static,
    ) -> Self {
        self.progress = Some(Arc::new(callback));
        self
    }

    /// Uses an existing token (e.g. shared by a batch of operations).
    pub fn with_cancel_token(mut self, token: CancelToken) -> Self {
        self.cancel = token;
        self
    }

    /// The token; cancel it to stop the operation.
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// Emits a progress event.
    pub fn report(&self, event: ProgressEvent) {
        if let Some(progress) = &self.progress {
            progress(event);
        }
    }

    /// Returns [`CoreError::Cancelled`] if cancelled.
    pub fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(CoreError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// The equivalent storage-layer context; store progress is forwarded as
    /// [`ProgressEvent::Store`].
    pub fn store_context(&self) -> TaskContext {
        let progress = self.progress.clone().map(|callback| {
            Arc::new(move |event: StoreProgress| callback(ProgressEvent::Store(event)))
                as skillmod_store::task::ProgressFn
        });
        TaskContext {
            cancel: self.cancel.clone(),
            progress,
        }
    }
}

impl std::fmt::Debug for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Task")
            .field("cancel", &self.cancel)
            .field("progress", &self.progress.is_some())
            .finish()
    }
}

/// A blocking operation running on its own thread.
pub struct OperationHandle<T> {
    cancel: CancelToken,
    result: mpsc::Receiver<Result<T>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl<T> OperationHandle<T> {
    /// Requests cancellation.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The result if finished, without blocking.
    pub fn try_result(&self) -> Option<Result<T>> {
        self.result.try_recv().ok()
    }

    /// Blocks until the operation finishes.
    pub fn join(mut self) -> Result<T> {
        let result = self.result.recv().unwrap_or(Err(CoreError::Cancelled));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        result
    }
}

/// Runs `operation` on a new thread with `task`. For callers without an
/// executor (tests, simple tools); the GUI should use its own executor.
pub fn spawn_operation<T, F>(task: Task, operation: F) -> OperationHandle<T>
where
    T: Send + 'static,
    F: FnOnce(&Task) -> Result<T> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    let cancel = task.cancel_token();
    let thread = thread::spawn(move || {
        let _ = sender.send(operation(&task));
    });
    OperationHandle {
        cancel,
        result: receiver,
        thread: Some(thread),
    }
}
