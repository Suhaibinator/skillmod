//! Storage layer for skillmod.
//!
//! This crate owns everything that is about *bytes at rest and bytes from
//! Git*, and nothing about agents or projection:
//!
//! - [`manifest`]: `skill.mod` parse / format / validate and revision-checked
//!   writes (the three layers share one grammar);
//! - [`sum`]: `skill.sum` checksum files and tree hashes;
//! - [`version`]: canonical semantic versions, Go-style pseudo-versions,
//!   version queries (`latest`, tags, commits) and the `update` rule;
//! - [`git`]: Git source access by shelling out to the system `git`, so
//!   credential helpers, SSH agents and `insteadOf` rewrites keep working;
//! - [`cache`]: the bounded, read-only, atomically installed snapshot cache
//!   with cross-process leases;
//! - [`layers`]: merging the repository and local layers (the user layer is
//!   independent and never merged);
//! - [`store`]: the [`Store`] facade that ties Git, cache and sums together
//!   to *ensure* an authenticated snapshot;
//! - [`dirs`]: per-user cache / config / state directories.
//!
//! `skillmod-store` has no dependency on `skillmod-project`. Skill names that
//! come from `SKILL.md` enter this crate as plain strings (see
//! [`layers::NamedMap`]).
//!
//! # Blocking and cancellation
//!
//! Every function here is synchronous and may block on the file system or on
//! a `git` child process. Long-running functions take a [`task::TaskContext`]
//! whose [`task::CancelToken`] they poll; a cancelled Git command is killed
//! and the function returns [`StoreError::Cancelled`].

#![warn(missing_docs)]

pub mod cache;
pub mod dirs;
pub mod error;
pub mod git;
pub mod hash;
pub mod layers;
pub mod manifest;
pub mod repo_path;
pub mod store;
pub mod sum;
pub mod task;
pub mod version;

mod fsutil;
mod paths;
mod process;

pub use cache::{CacheEntry, CacheLease, CacheRebind, LeaseMode, Limits, SnapshotCache};
pub use dirs::UserDirs;
pub use error::{GitFailure, Result, StoreError};
pub use git::{GitOptions, GitSource, GitUrl, Snapshot, SnapshotFile, TagInfo};
pub use hash::TreeHash;
pub use layers::Layer;
pub use manifest::{Manifest, ManifestDocument, Revision};
pub use repo_path::RepoPath;
pub use store::{EnsureRequest, Ensured, Store};
pub use sum::{SumCheck, SumEntry, SumFile};
pub use task::{CancelToken, StoreProgress, TaskContext};
pub use version::{CommitId, ResolvedVersion, Timestamp, Version, VersionQuery};
