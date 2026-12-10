//! The operations both skillmod front ends use.
//!
//! The CLI and the desktop app contain no domain logic of their own; they
//! call into this crate. It composes `skillmod-store` (manifests, sums,
//! versions, Git, cache) with `skillmod-project` (skills, agents, settings,
//! projection, effective view).
//!
//! # Entry points
//!
//! - [`Skillmod`]: process-wide handle (directories, store, linker,
//!   settings). Global operations live here: [`Skillmod::env`],
//!   [`Skillmod::agents`], [`Skillmod::cache_gc`], [`Skillmod::init`], and
//!   the desktop app's watched-repository list.
//! - [`Workspace`]: one repository plus the user layer, or the user layer
//!   alone. Every manifest edit and every per-repository operation is a
//!   method on it, defined in the [`ops`] module that owns it.
//!
//! # Threading model
//!
//! Every operation is a **blocking** function taking a [`Task`]. Nothing
//! here spawns threads or needs an async runtime, except
//! [`task::spawn_operation`], a convenience for callers without an executor.
//! [`Skillmod`] and [`Workspace`] are `Clone + Send + Sync` (checked at
//! compile time below), so a GUI clones a workspace into a background task,
//! runs the operation there, and sends the result back to the UI thread.
//! Cancelling the task's [`CancelToken`] stops the operation at its next
//! checkpoint and kills any running `git` process.
//!
//! Mutating operations on the same repository are serialized within the
//! process. Across processes, manifest writes are guarded by revision checks
//! ([`edit::Preconditions`]): skillmod never overwrites an external edit.

#![warn(missing_docs)]

pub mod edit;
pub mod env;
pub mod error;
pub mod ops;
pub mod registry;
pub mod repo_view;
mod scope;
pub mod skillmod;
pub mod status;
pub mod task;
mod util;
pub mod watch;
pub mod workspace;

pub use skillmod_project as project;
pub use skillmod_store as store;

pub use edit::{EditBatch, FileEdit, Preconditions};
pub use env::{EnvOptions, EnvReport};
pub use error::{CoreError, ErrorKind, ErrorReport, GitAccess, Result};
pub use repo_view::{EntryAction, RepoView, ViewOutcome};
pub use skillmod::Skillmod;
pub use status::{SyncStatus, WorkspaceRevisions};
pub use task::{CancelToken, ProgressEvent, Task};
pub use watch::{WatchEvent, WatchTarget, Watcher};
pub use workspace::{Workspace, WorkspaceSnapshot};

// The GUI moves these across threads; keep that a compile-time guarantee.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Skillmod>();
    assert_send_sync::<Workspace>();
    assert_send_sync::<Task>();
    assert_send_sync::<ErrorReport>();
};
