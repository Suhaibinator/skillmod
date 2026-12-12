//! The [`Store`] facade: Git + cache + checksum policy.

use std::path::PathBuf;

use crate::cache::{CacheEntry, LeaseMode, Limits, SnapshotCache};
use crate::dirs::UserDirs;
use crate::error::{Result, StoreError};
use crate::git::{GitOptions, GitSource, GitUrl, Snapshot, TagInfo};
use crate::hash::hash_files;
use crate::layers::Layer;
use crate::manifest::RepoDecl;
use crate::repo_path::RepoPath;
use crate::sum::{SumCheck, SumFile};
use crate::task::TaskContext;
use crate::version::{ResolvedVersion, VersionQuery};

/// Storage configuration and entry point.
///
/// Cheap to clone; holds no open resources. Safe to use from many threads.
#[derive(Clone, Debug)]
pub struct Store {
    dirs: UserDirs,
    git_program: PathBuf,
    limits: Limits,
}

/// Inputs to [`Store::ensure`].
#[derive(Clone, Copy, Debug)]
pub struct EnsureRequest<'a> {
    /// The effective declaration.
    pub decl: &'a RepoDecl,
    /// The layer that owns the declaration (for error messages).
    pub owner: Layer,
    /// The owning layer's checksum file — never another layer's.
    pub sums: &'a SumFile,
    /// Refuse content whose checksum is absent from `sums`.
    pub frozen: bool,
    /// Use only the snapshot and VCS caches.
    pub offline: bool,
}

/// Result of [`Store::ensure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ensured {
    /// The verified cache entry.
    pub entry: CacheEntry,
    /// How the entry's hash compares with `sums`. [`SumCheck::Absent`]
    /// means the caller should record it (unless frozen, in which case
    /// `ensure` would have failed). Never [`SumCheck::Mismatch`]: that is an
    /// error.
    pub checksum: SumCheck,
    /// True if the snapshot was downloaded during this call.
    pub downloaded: bool,
    /// True if a cached copy from another URL was moved to the declared
    /// URL during this call, after the declared URL was proven to serve
    /// the same tree (see [`Store::ensure`]).
    pub rebound: bool,
}

impl Store {
    /// A store over `dirs`, running `git_program`.
    pub fn new(dirs: UserDirs, git_program: impl Into<PathBuf>, limits: Limits) -> Self {
        Store {
            dirs,
            git_program: git_program.into(),
            limits,
        }
    }

    /// The directories in use.
    pub fn dirs(&self) -> &UserDirs {
        &self.dirs
    }

    /// The `git` program in use.
    pub fn git_program(&self) -> &std::path::Path {
        &self.git_program
    }

    /// The snapshot cache.
    pub fn cache(&self) -> SnapshotCache {
        SnapshotCache::new(self.dirs.snapshot_cache(), self.limits)
    }

    /// A Git source handle for `url`.
    pub fn git(&self, url: &GitUrl, offline: bool) -> GitSource {
        GitSource::new(
            url.clone(),
            GitOptions {
                program: self.git_program.clone(),
                vcs_dir: self.dirs.vcs_cache(),
                offline,
                limits: self.limits,
            },
        )
    }

    /// Resolves a query against a source (network unless `offline`).
    pub fn resolve(
        &self,
        repo: &RepoPath,
        url: &GitUrl,
        query: &VersionQuery,
        offline: bool,
        task: &TaskContext,
    ) -> Result<ResolvedVersion> {
        self.git(url, offline).resolve(repo, query, task)
    }

    /// Lists semantic tags of a source, newest first.
    pub fn list_versions(
        &self,
        url: &GitUrl,
        offline: bool,
        task: &TaskContext,
    ) -> Result<Vec<ResolvedVersion>> {
        self.git(url, offline).list_versions(task)
    }

    /// Lists every tag of a source that points at a commit, semantic or
    /// not (see [`crate::git::GitSource::list_tags`]). With `offline`, reads
    /// the existing mirror without fetching.
    pub fn list_tags(
        &self,
        url: &GitUrl,
        offline: bool,
        task: &TaskContext,
    ) -> Result<Vec<TagInfo>> {
        self.git(url, offline).list_tags(task)
    }

    /// Makes an authenticated snapshot of `decl` available in the cache.
    ///
    /// 1. If cached with the same source binding, verify it and compare
    ///    with `sums`. If cached from another URL, then (online only)
    ///    fetch from the declared URL and rebind the cached copy to it if
    ///    the trees are identical; otherwise
    ///    [`crate::StoreError::SourceMismatch`].
    /// 2. Otherwise (unless offline) resolve the declared version exactly,
    ///    fetch, hash, and compare with `sums` *before* installing; with
    ///    `frozen`, an absent checksum is [`crate::StoreError::MissingChecksum`].
    /// 3. A checksum mismatch is always an error; a moved tag can never
    ///    silently replace an authenticated snapshot.
    ///
    /// Holds a shared cache lease for the duration of the call; callers
    /// that keep using `entry.dir` afterwards should hold their own lease.
    pub fn ensure(&self, request: EnsureRequest<'_>, task: &TaskContext) -> Result<Ensured> {
        task.check()?;
        let decl = request.decl;
        let repo = &decl.path;
        let version = &decl.version;
        let cache = self.cache();
        let _lease = cache.lease_cancellable(LeaseMode::Shared, task)?;

        let check = |hash: &crate::hash::TreeHash| -> Result<SumCheck> {
            match request.sums.check(repo, version, hash) {
                SumCheck::Mismatch { recorded } => Err(StoreError::ChecksumMismatch {
                    repo: repo.clone(),
                    version: version.clone(),
                    recorded: recorded.to_string(),
                    actual: hash.to_string(),
                }),
                SumCheck::Absent if request.frozen => Err(StoreError::MissingChecksum {
                    repo: repo.clone(),
                    version: version.clone(),
                    layer: request.owner,
                }),
                other => Ok(other),
            }
        };

        if let Some(entry) = cache.lookup(repo, version)? {
            if entry.source_key != decl.source.source_key() {
                return self.ensure_rebound(&cache, entry, &request, check, task);
            }
            cache.verify(&entry, task)?;
            let checksum = check(&entry.hash)?;
            return Ok(Ensured {
                entry,
                checksum,
                downloaded: false,
                rebound: false,
            });
        }

        // Frozen resolution never accepts remote content without a sum, so
        // refuse before touching the network.
        if request.frozen && request.sums.get(repo, version).is_none() {
            return Err(StoreError::MissingChecksum {
                repo: repo.clone(),
                version: version.clone(),
                layer: request.owner,
            });
        }

        let git = self.git(&decl.source, request.offline);
        let resolved = git.resolve_version(repo, version, task)?;
        let snapshot = git.fetch(repo, &resolved, task)?;
        // Authenticate before anything becomes visible in the cache.
        let checksum = check(&hash_files(&snapshot.files))?;
        let entry = cache.install(&snapshot, task)?;
        Ok(Ensured {
            entry,
            checksum,
            downloaded: true,
            rebound: false,
        })
    }

    /// The cached copy of the declared version came from another URL (the
    /// declaration's URL changed, here or in a teammate's commit, or an edit
    /// changing it was undone). Online, fetch the version from the declared
    /// URL and, only if it has exactly the cached tree, move the cached copy
    /// to that URL. Otherwise (offline, or different content) it is
    /// [`StoreError::SourceMismatch`] and nothing changes.
    fn ensure_rebound(
        &self,
        cache: &SnapshotCache,
        entry: CacheEntry,
        request: &EnsureRequest<'_>,
        check: impl Fn(&crate::hash::TreeHash) -> Result<SumCheck>,
        task: &TaskContext,
    ) -> Result<Ensured> {
        let decl = request.decl;
        let mismatch = |entry: &CacheEntry| StoreError::SourceMismatch {
            repo: decl.path.clone(),
            version: decl.version.clone(),
            cached: entry.origin.clone(),
            declared: decl.source.redacted(),
        };
        if request.offline {
            return Err(mismatch(&entry));
        }
        cache.verify(&entry, task)?;
        let checksum = check(&entry.hash)?;
        let git = self.git(&decl.source, false);
        let resolved = git.resolve_version(&decl.path, &decl.version, task)?;
        let snapshot = git.fetch(&decl.path, &resolved, task)?;
        if hash_files(&snapshot.files) != entry.hash {
            return Err(mismatch(&entry));
        }
        let rebind = cache.rebind(&snapshot, task)?;
        Ok(Ensured {
            entry: rebind.entry,
            checksum,
            downloaded: false,
            rebound: true,
        })
    }

    /// Fetches a snapshot of any version without consulting or writing sum
    /// files, installing it into the cache. Used by `skills` and `diff`,
    /// which inspect versions that are not (yet) declared.
    pub fn fetch_unpinned(
        &self,
        repo: &RepoPath,
        url: &GitUrl,
        version: &ResolvedVersion,
        offline: bool,
        task: &TaskContext,
    ) -> Result<CacheEntry> {
        task.check()?;
        let cache = self.cache();
        let _lease = cache.lease_cancellable(LeaseMode::Shared, task)?;
        if let Some(entry) = cache.lookup(repo, &version.version)? {
            if entry.source_key != url.source_key() {
                return Err(StoreError::SourceMismatch {
                    repo: repo.clone(),
                    version: version.version.clone(),
                    cached: entry.origin,
                    declared: url.redacted(),
                });
            }
            cache.verify(&entry, task)?;
            return Ok(entry);
        }
        let snapshot = self.fetch_snapshot(repo, url, version, offline, task)?;
        cache.install(&snapshot, task)
    }

    /// Fetches a snapshot into memory without installing it.
    pub fn fetch_snapshot(
        &self,
        repo: &RepoPath,
        url: &GitUrl,
        version: &ResolvedVersion,
        offline: bool,
        task: &TaskContext,
    ) -> Result<Snapshot> {
        self.git(url, offline).fetch(repo, version, task)
    }
}
