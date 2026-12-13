//! The read-only snapshot cache.
//!
//! Layout (under [`crate::dirs::UserDirs::snapshot_cache`]):
//!
//! ```text
//! <root>/<escaped repo>/@v/<version>/metadata.json
//! <root>/<escaped repo>/@v/<version>/files/...
//! <root>.lock
//! ```
//!
//! Installation validates a snapshot in a private staging directory next to
//! the final location, writes metadata, makes the tree read-only, verifies
//! the tree hash, and atomically renames it into place. If the identity and
//! version already exist, the existing entry is accepted only when its tree
//! hash and source binding agree.
//!
//! # Leases
//!
//! Readers hold a shared [`CacheLease`] for as long as cache paths are live
//! (e.g. across a sync). `cache gc --delete` takes an exclusive lease, which
//! also removes staging directories left by killed installs. Leases
//! use an OS file lock (`std::fs::File::lock` / `lock_shared`) plus an
//! in-process `RwLock`, so they work across processes and between threads.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::fsutil::{absolute_clean, make_read_only, remove_tree, unique_suffix};
use crate::git::{Snapshot, validate_files};
use crate::hash::{TreeHash, hash_dir_recorded, hash_files};
use crate::repo_path::RepoPath;
use crate::task::StoreProgress;
use crate::task::TaskContext;
use crate::version::{CommitId, Timestamp, Version};

/// Bounds applied to every snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Maximum raw `git archive` stream size. Default 128 MiB.
    pub max_archive_bytes: u64,
    /// Maximum total extracted file size. Default 100 MiB.
    pub max_extracted_bytes: u64,
    /// Maximum number of archive entries. Default 10 000.
    pub max_files: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_archive_bytes: 128 << 20,
            max_extracted_bytes: 100 << 20,
            max_files: 10_000,
        }
    }
}

/// Metadata of one installed snapshot (`metadata.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheEntry {
    /// Repository identity.
    pub repo: RepoPath,
    /// Version.
    pub version: Version,
    /// Commit the version denotes.
    pub revision: CommitId,
    /// Commit time.
    pub commit_time: Timestamp,
    /// Redacted origin URL.
    pub origin: String,
    /// Source binding ([`crate::git::GitUrl::source_key`]).
    pub source_key: String,
    /// When the entry was installed.
    pub installed_at: Timestamp,
    /// Tree hash of `files/`.
    pub hash: TreeHash,
    /// Slash paths (relative to `files/`) of the files the snapshot marks
    /// executable, sorted. The tree hash covers the executable bit, and
    /// Windows file systems cannot store it, so verification there takes
    /// the bit from this list. Omitted from `metadata.json` when empty;
    /// entries written before the field existed read as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executable: Vec<String>,
    /// Absolute path of the read-only `files/` directory. Not serialized.
    #[serde(skip)]
    pub dir: PathBuf,
}

/// Result of [`SnapshotCache::rebind`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheRebind {
    /// The entry before the rebind; `None` if the snapshot was installed
    /// because no entry existed.
    pub previous: Option<CacheEntry>,
    /// The entry now in the cache, bound to the snapshot's source.
    pub entry: CacheEntry,
}

impl CacheRebind {
    /// True if an existing entry's source binding changed.
    pub fn changed_binding(&self) -> bool {
        self.previous
            .as_ref()
            .is_some_and(|p| p.source_key != self.entry.source_key)
    }
}

/// Shared or exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseMode {
    /// Ordinary readers and installers.
    Shared,
    /// Destructive maintenance (`cache gc --delete`).
    Exclusive,
}

/// A held cache lease; released on drop.
#[derive(Debug)]
pub struct CacheLease {
    mode: LeaseMode,
    lock_path: PathBuf,
    local: Arc<LocalLock>,
    file: Option<fs::File>,
}

impl Drop for CacheLease {
    fn drop(&mut self) {
        // Closing the file releases the OS lock.
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
        self.local.release(self.mode);
    }
}

/// An in-process reader/writer lock that can be held without a borrow.
#[derive(Debug, Default)]
struct LocalLock {
    state: Mutex<LocalState>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct LocalState {
    readers: usize,
    writer: bool,
}

impl LocalLock {
    /// Waits for the lock; cancelling `task` stops waiting.
    fn acquire(&self, mode: LeaseMode, task: &TaskContext) -> Result<()> {
        // No writer priority: shared leases nest (a caller holding a lease
        // may call `install`, which takes its own), and writer priority
        // would deadlock that.
        let blocked = |state: &LocalState| match mode {
            LeaseMode::Shared => state.writer,
            LeaseMode::Exclusive => state.writer || state.readers > 0,
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while blocked(&state) {
            task.check()?;
            state = self
                .changed
                .wait_timeout(state, std::time::Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        match mode {
            LeaseMode::Shared => state.readers += 1,
            LeaseMode::Exclusive => state.writer = true,
        }
        Ok(())
    }

    fn release(&self, mode: LeaseMode) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match mode {
            LeaseMode::Shared => state.readers -= 1,
            LeaseMode::Exclusive => state.writer = false,
        }
        drop(state);
        self.changed.notify_all();
    }
}

fn local_lock(path: &Path) -> Arc<LocalLock> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<LocalLock>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    locks.entry(path.to_path_buf()).or_default().clone()
}

/// Resolves symlinks in the longest existing prefix of `path`, so two
/// spellings of one cache root share one lock.
fn canonical_prefix(path: &Path) -> PathBuf {
    let absolute = absolute_clean(path);
    let mut current = absolute.clone();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(resolved) = fs::canonicalize(&current) {
            let mut out = resolved;
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                suffix.push(name.to_owned());
                current = parent.to_path_buf();
            }
            _ => return absolute,
        }
    }
}

const METADATA: &str = "metadata.json";
const FILES: &str = "files";

impl CacheLease {
    /// The lease mode.
    pub fn mode(&self) -> LeaseMode {
        self.mode
    }
}

/// A problem found while listing the cache (reported by `cache gc`, which
/// refuses to delete anything while problems exist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheProblem {
    /// The offending path.
    pub path: PathBuf,
    /// Description.
    pub message: String,
}

/// Every entry found in the cache plus anything unexpected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheListing {
    /// Well-formed entries.
    pub entries: Vec<CacheEntry>,
    /// Unreadable metadata, stray symlinks, identity/directory mismatches.
    pub problems: Vec<CacheProblem>,
}

/// Handle on the snapshot cache.
#[derive(Clone, Debug)]
pub struct SnapshotCache {
    root: PathBuf,
    limits: Limits,
}

impl SnapshotCache {
    /// A handle on `root`. Does not touch the file system.
    pub fn new(root: impl Into<PathBuf>, limits: Limits) -> Self {
        SnapshotCache {
            root: root.into(),
            limits,
        }
    }

    /// The cache root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Acquires a lease, blocking until available.
    pub fn lease(&self, mode: LeaseMode) -> Result<CacheLease> {
        self.lease_cancellable(mode, &TaskContext::none())
    }

    /// Acquires a lease, waiting until available or until `task` is
    /// cancelled ([`StoreError::Cancelled`]).
    pub fn lease_cancellable(&self, mode: LeaseMode, task: &TaskContext) -> Result<CacheLease> {
        let lock_path = self.lock_path();
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
        }
        let local = local_lock(&lock_path);
        local.acquire(mode, task)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| StoreError::io(&lock_path, e))
            .and_then(|file| {
                crate::fsutil::lock_file(&file, mode == LeaseMode::Shared, &lock_path, task)
                    .map(|()| file)
            });
        match file {
            Ok(file) => {
                let lease = CacheLease {
                    mode,
                    lock_path,
                    local,
                    file: Some(file),
                };
                if mode == LeaseMode::Exclusive {
                    self.remove_abandoned_staging();
                }
                Ok(lease)
            }
            Err(e) => {
                local.release(mode);
                Err(e)
            }
        }
    }

    /// Removes `.install-*` staging directories (read-only once staged)
    /// left by installs that were killed. Only called while holding an
    /// exclusive lease: every install holds a shared lease, so none is
    /// running. Best effort.
    fn remove_abandoned_staging(&self) {
        fn walk(dir: &Path) {
            let Ok(children) = fs::read_dir(dir) else {
                return;
            };
            for child in children.flatten() {
                let Ok(kind) = child.file_type() else {
                    continue;
                };
                if !kind.is_dir() {
                    continue;
                }
                let name = child.file_name();
                let name = name.to_string_lossy();
                if name == "@v" {
                    let Ok(versions) = fs::read_dir(child.path()) else {
                        continue;
                    };
                    for version in versions.flatten() {
                        if version
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".install-")
                            && version.file_type().is_ok_and(|t| t.is_dir())
                        {
                            let _ = remove_tree(&version.path());
                        }
                    }
                } else if !name.starts_with('.') {
                    walk(&child.path());
                }
            }
        }
        walk(&self.root);
    }

    /// `<root>.lock`, with symlinks in the root resolved.
    fn lock_path(&self) -> PathBuf {
        let mut name = canonical_prefix(&self.root).into_os_string();
        name.push(".lock");
        PathBuf::from(name)
    }

    /// The directory an entry for `(repo, version)` lives in.
    pub fn entry_dir(&self, repo: &RepoPath, version: &Version) -> PathBuf {
        let mut dir = self.root.clone();
        for part in repo.escaped().split('/') {
            dir.push(part);
        }
        dir.push("@v");
        dir.push(crate::paths::bang_escape(version.as_str()));
        dir
    }

    /// Reads an entry's metadata if installed. Does not re-hash.
    pub fn lookup(&self, repo: &RepoPath, version: &Version) -> Result<Option<CacheEntry>> {
        let dir = self.entry_dir(repo, version);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(StoreError::CacheCorrupt {
                    dir,
                    reason: "entry is not a directory".to_owned(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StoreError::io(&dir, e)),
        }
        let entry = read_metadata(&dir)?;
        if &entry.repo != repo || &entry.version != version {
            return Err(StoreError::CacheCorrupt {
                dir,
                reason: format!(
                    "metadata names {}@{}, not {repo}@{version}",
                    entry.repo, entry.version
                ),
            });
        }
        Ok(Some(entry))
    }

    /// Accepts an entry that already exists for a snapshot being installed.
    fn accept_existing(
        &self,
        existing: CacheEntry,
        hash: &TreeHash,
        snapshot: &Snapshot,
        task: &TaskContext,
    ) -> Result<CacheEntry> {
        if &existing.hash != hash {
            return Err(StoreError::ChecksumMismatch {
                repo: existing.repo,
                version: existing.version,
                recorded: existing.hash.to_string(),
                actual: hash.to_string(),
            });
        }
        if existing.source_key != snapshot.source_key {
            return Err(StoreError::SourceMismatch {
                repo: existing.repo,
                version: existing.version,
                cached: existing.origin,
                declared: snapshot.origin.clone(),
            });
        }
        self.verify(&existing, task)?;
        Ok(existing)
    }

    /// Installs a snapshot (see module docs). Idempotent for identical
    /// content from the same source; [`crate::StoreError::ChecksumMismatch`]
    /// or [`crate::StoreError::SourceMismatch`] otherwise.
    pub fn install(&self, snapshot: &Snapshot, task: &TaskContext) -> Result<CacheEntry> {
        task.check()?;
        let _lease = self.lease_cancellable(LeaseMode::Shared, task)?;
        let repo = &snapshot.repo;
        let version = &snapshot.version.version;
        let context = format!("{repo}@{version}");
        validate_files(&context, repo, &snapshot.files, &self.limits)?;
        let hash = hash_files(&snapshot.files);
        if let Some(existing) = self.lookup(repo, version)? {
            return self.accept_existing(existing, &hash, snapshot, task);
        }
        task.report(StoreProgress::Installing {
            repo: repo.clone(),
            version: version.clone(),
        });
        let final_dir = self.entry_dir(repo, version);
        let parent = final_dir.parent().expect("entry dir has a parent");
        fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
        let staging = parent.join(format!(".install-{}", unique_suffix()));
        let entry = CacheEntry {
            repo: repo.clone(),
            version: version.clone(),
            revision: snapshot.version.revision.clone(),
            commit_time: snapshot.version.time,
            origin: snapshot.origin.clone(),
            source_key: snapshot.source_key.clone(),
            installed_at: Timestamp::now(),
            hash: hash.clone(),
            executable: executable_paths(&snapshot.files),
            dir: final_dir.join(FILES),
        };
        if let Err(e) = self.stage(&staging, snapshot, &entry, task) {
            let _ = remove_tree(&staging);
            return Err(e);
        }
        if let Err(e) = fs::rename(&staging, &final_dir) {
            let _ = remove_tree(&staging);
            // Another installer may have won the race.
            if let Some(existing) = self.lookup(repo, version)? {
                return self.accept_existing(existing, &hash, snapshot, task);
            }
            return Err(StoreError::io(&final_dir, e));
        }
        Ok(entry)
    }

    fn stage(
        &self,
        staging: &Path,
        snapshot: &Snapshot,
        entry: &CacheEntry,
        task: &TaskContext,
    ) -> Result<()> {
        let files_dir = staging.join(FILES);
        fs::create_dir_all(&files_dir).map_err(|e| StoreError::io(&files_dir, e))?;
        for file in &snapshot.files {
            task.check()?;
            let mut target = files_dir.clone();
            for part in file.path.split('/') {
                target.push(part);
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            fs::write(&target, &file.data).map_err(|e| StoreError::io(&target, e))?;
            set_mode(&target, file.executable)?;
        }
        let mut metadata = serde_json::to_vec_pretty(entry).expect("metadata serializes");
        metadata.push(b'\n');
        let metadata_path = staging.join(METADATA);
        fs::write(&metadata_path, metadata).map_err(|e| StoreError::io(&metadata_path, e))?;
        make_read_only(staging)?;
        let staged = hash_dir_recorded(&files_dir, &entry.executable)?;
        if staged != entry.hash {
            return Err(StoreError::CacheCorrupt {
                dir: staging.to_path_buf(),
                reason: format!("staged tree hashed to {staged}, expected {}", entry.hash),
            });
        }
        Ok(())
    }

    /// Re-hashes an entry's files and checks file types and read-only
    /// state. Never modifies anything.
    pub fn verify(&self, entry: &CacheEntry, task: &TaskContext) -> Result<()> {
        task.check()?;
        task.report(StoreProgress::Verifying {
            repo: entry.repo.clone(),
            version: entry.version.clone(),
        });
        let entry_dir = self.entry_dir(&entry.repo, &entry.version);
        let files = entry_dir.join(FILES);
        let corrupt = |reason: String| StoreError::CacheCorrupt {
            dir: entry_dir.clone(),
            reason,
        };
        check_read_only(&files).map_err(&corrupt)?;
        let actual = match hash_dir_recorded(&files, &entry.executable) {
            Ok(hash) => hash,
            Err(StoreError::UnsafePath { path, reason, .. }) => {
                return Err(corrupt(format!("{path}: {reason}")));
            }
            Err(StoreError::Io { path, source }) => {
                return Err(corrupt(format!("{}: {source}", path.display())));
            }
            Err(other) => return Err(other),
        };
        if actual != entry.hash {
            return Err(corrupt(format!(
                "tree hash changed (checksum mismatch): recorded {}, found {actual}",
                entry.hash
            )));
        }
        Ok(())
    }

    /// The directory holding every cached version of `repo`
    /// (`<root>/<escaped repo>/@v`). Every entry of `repo` lives below it.
    pub fn versions_dir(&self, repo: &RepoPath) -> PathBuf {
        let mut dir = self.root.clone();
        for part in repo.escaped().split('/') {
            dir.push(part);
        }
        dir.push("@v");
        dir
    }

    /// Every readable cached version of `repo`, sorted by version. Entries
    /// whose metadata cannot be read are skipped (`cache gc` reports them).
    /// Never modifies anything and never touches the network.
    pub fn entries_of(&self, repo: &RepoPath) -> Result<Vec<CacheEntry>> {
        let dir = self.versions_dir(repo);
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StoreError::io(&dir, e)),
        };
        let mut entries = Vec::new();
        for child in children {
            let child = child.map_err(|e| StoreError::io(&dir, e))?;
            let path = child.path();
            if child.file_name().to_string_lossy().starts_with('.')
                || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            {
                continue;
            }
            if let Ok(entry) = read_metadata(&path)
                && &entry.repo == repo
            {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.version.cmp(&b.version));
        Ok(entries)
    }

    /// Moves the existing entry for the snapshot's identity and version to
    /// the snapshot's source (the Git URL it was fetched from), after
    /// proving the content is the same: the snapshot's tree hash must equal
    /// the entry's recorded hash, and the entry's files must still match it.
    ///
    /// Only `metadata.json` changes (origin, source binding, and the
    /// revision and commit time the new source reports); the files are
    /// untouched. If no entry exists, the snapshot is installed instead
    /// ([`CacheRebind::previous`] is `None`). A different hash is
    /// [`StoreError::ChecksumMismatch`] and changes nothing.
    pub fn rebind(&self, snapshot: &Snapshot, task: &TaskContext) -> Result<CacheRebind> {
        task.check()?;
        let _lease = self.lease_cancellable(LeaseMode::Shared, task)?;
        let repo = &snapshot.repo;
        let version = &snapshot.version.version;
        validate_files(
            &format!("{repo}@{version}"),
            repo,
            &snapshot.files,
            &self.limits,
        )?;
        let hash = hash_files(&snapshot.files);
        let Some(existing) = self.lookup(repo, version)? else {
            let entry = self.install(snapshot, task)?;
            return Ok(CacheRebind {
                previous: None,
                entry,
            });
        };
        if existing.hash != hash {
            return Err(StoreError::ChecksumMismatch {
                repo: existing.repo,
                version: existing.version,
                recorded: existing.hash.to_string(),
                actual: hash.to_string(),
            });
        }
        self.verify(&existing, task)?;
        if existing.source_key == snapshot.source_key {
            return Ok(CacheRebind {
                previous: Some(existing.clone()),
                entry: existing,
            });
        }
        let entry = CacheEntry {
            origin: snapshot.origin.clone(),
            source_key: snapshot.source_key.clone(),
            revision: snapshot.version.revision.clone(),
            commit_time: snapshot.version.time,
            ..existing.clone()
        };
        self.write_metadata(&entry)?;
        Ok(CacheRebind {
            previous: Some(existing),
            entry,
        })
    }

    /// Reverses [`SnapshotCache::rebind`]: restores the previous binding if
    /// the entry is still bound as the rebind left it. A rebind that
    /// installed a new entry is left in place (it is valid content).
    pub fn undo_rebind(&self, rebind: &CacheRebind) -> Result<()> {
        let Some(previous) = &rebind.previous else {
            return Ok(());
        };
        if previous.source_key == rebind.entry.source_key {
            return Ok(());
        }
        let _lease = self.lease(LeaseMode::Shared)?;
        match self.lookup(&previous.repo, &previous.version)? {
            Some(current) if current.source_key == rebind.entry.source_key => {
                self.write_metadata(previous)
            }
            _ => Ok(()),
        }
    }

    /// Atomically replaces an entry's `metadata.json`.
    fn write_metadata(&self, entry: &CacheEntry) -> Result<()> {
        let dir = self.entry_dir(&entry.repo, &entry.version);
        let path = dir.join(METADATA);
        let mut bytes = serde_json::to_vec_pretty(entry).expect("metadata serializes");
        bytes.push(b'\n');
        crate::fsutil::with_writable(&dir, &path, || crate::fsutil::atomic_write(&path, &bytes))
    }

    /// Lists every entry. Never modifies anything.
    pub fn list(&self) -> Result<CacheListing> {
        let mut listing = CacheListing::default();
        match fs::symlink_metadata(&self.root) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                listing.problems.push(CacheProblem {
                    path: self.root.clone(),
                    message: "cache root is not a directory".to_owned(),
                });
                return Ok(listing);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(listing),
            Err(e) => return Err(StoreError::io(&self.root, e)),
        }
        self.walk(&self.root, &mut Vec::new(), &mut listing)?;
        listing
            .entries
            .sort_by(|a, b| a.repo.cmp(&b.repo).then_with(|| a.version.cmp(&b.version)));
        Ok(listing)
    }

    fn walk(&self, dir: &Path, rel: &mut Vec<String>, listing: &mut CacheListing) -> Result<()> {
        let mut children: Vec<_> = fs::read_dir(dir)
            .map_err(|e| StoreError::io(dir, e))?
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| StoreError::io(dir, e))?;
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let path = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                // Staging directories and temporary files.
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(|e| StoreError::io(&path, e))?;
            if meta.file_type().is_symlink() {
                listing.problems.push(CacheProblem {
                    path,
                    message: "unexpected symlink in the snapshot cache".to_owned(),
                });
            } else if !meta.is_dir() {
                listing.problems.push(CacheProblem {
                    path,
                    message: "unexpected file in the snapshot cache".to_owned(),
                });
            } else if name == "@v" {
                self.walk_versions(&path, rel, listing)?;
            } else {
                rel.push(name);
                self.walk(&path, rel, listing)?;
                rel.pop();
            }
        }
        Ok(())
    }

    fn walk_versions(&self, dir: &Path, rel: &[String], listing: &mut CacheListing) -> Result<()> {
        let escaped_repo = rel.join("/");
        let entries = fs::read_dir(dir).map_err(|e| StoreError::io(dir, e))?;
        for child in entries {
            let child = child.map_err(|e| StoreError::io(dir, e))?;
            let path = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(|e| StoreError::io(&path, e))?;
            if !meta.is_dir() {
                listing.problems.push(CacheProblem {
                    path,
                    message: if meta.file_type().is_symlink() {
                        "unexpected symlink in the snapshot cache".to_owned()
                    } else {
                        "unexpected file in the snapshot cache".to_owned()
                    },
                });
                continue;
            }
            match read_metadata(&path) {
                Ok(entry) => {
                    if entry.repo.escaped() != escaped_repo
                        || crate::paths::bang_escape(entry.version.as_str()) != name
                    {
                        listing.problems.push(CacheProblem {
                            path,
                            message: format!(
                                "metadata names {}@{}, which does not match its directory",
                                entry.repo, entry.version
                            ),
                        });
                    } else {
                        listing.entries.push(entry);
                    }
                }
                Err(err) => listing.problems.push(CacheProblem {
                    path,
                    message: err.to_string(),
                }),
            }
        }
        Ok(())
    }

    /// Disk usage of an entry in bytes.
    pub fn entry_size(&self, entry: &CacheEntry) -> Result<u64> {
        fn size(path: &Path) -> Result<u64> {
            let meta = fs::symlink_metadata(path).map_err(|e| StoreError::io(path, e))?;
            if !meta.is_dir() {
                return Ok(meta.len());
            }
            let mut total = 0;
            for child in fs::read_dir(path).map_err(|e| StoreError::io(path, e))? {
                let child = child.map_err(|e| StoreError::io(path, e))?;
                total += size(&child.path())?;
            }
            Ok(total)
        }
        size(&self.entry_dir(&entry.repo, &entry.version))
    }

    /// Deletes an entry. Requires an exclusive lease.
    pub fn remove(&self, entry: &CacheEntry, lease: &CacheLease) -> Result<u64> {
        let dir = self.entry_dir(&entry.repo, &entry.version);
        if lease.mode != LeaseMode::Exclusive || lease.lock_path != self.lock_path() {
            return Err(StoreError::io(
                &dir,
                std::io::Error::other(
                    "removing a cache entry requires an exclusive lease on this cache",
                ),
            ));
        }
        let size = match self.entry_size(entry) {
            Ok(size) => size,
            Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        remove_tree(&dir)?;
        // Prune now-empty parents up to (not including) the root.
        let mut parent = dir.parent();
        while let Some(p) = parent {
            if p == self.root || !p.starts_with(&self.root) || fs::remove_dir(p).is_err() {
                break;
            }
            parent = p.parent();
        }
        Ok(size)
    }

    /// True if `path` is inside the cache root (used to recognize managed
    /// link targets).
    pub fn contains(&self, path: &Path) -> bool {
        let candidate = absolute_clean(path);
        if candidate.starts_with(absolute_clean(&self.root)) {
            return true;
        }
        if let Ok(canonical_root) = fs::canonicalize(&self.root) {
            if candidate.starts_with(&canonical_root) {
                return true;
            }
            if let Ok(canonical) = fs::canonicalize(path) {
                return canonical.starts_with(&canonical_root);
            }
        }
        false
    }
}

fn read_metadata(dir: &Path) -> Result<CacheEntry> {
    let path = dir.join(METADATA);
    let corrupt = |reason: String| StoreError::CacheCorrupt {
        dir: dir.to_path_buf(),
        reason,
    };
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(corrupt("metadata.json is missing".to_owned()));
        }
        Err(e) => return Err(StoreError::io(&path, e)),
    };
    let mut entry: CacheEntry = match serde_json::from_slice(&bytes) {
        Ok(entry) => entry,
        Err(e) => match serde_json::from_slice::<GoMetadata>(&bytes) {
            Ok(legacy) => legacy.into_entry().map_err(corrupt)?,
            Err(_) => return Err(corrupt(format!("metadata.json is unreadable: {e}"))),
        },
    };
    entry.dir = dir.join(FILES);
    Ok(entry)
}

/// `metadata.json` as written by the Go implementation, which used the same
/// cache location, layout, permissions, and `h1:` tree hash. Read-only
/// compatibility: entries cached by the Go tool stay usable instead of
/// surfacing as corrupt. New entries are always written in the Rust format.
#[derive(Deserialize)]
struct GoMetadata {
    module_path: String,
    version: String,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    source_key: String,
    hash: String,
}

impl GoMetadata {
    fn into_entry(self) -> std::result::Result<CacheEntry, String> {
        let invalid = |what: &str, e: StoreError| {
            format!("Go-format metadata.json has an invalid {what}: {e}")
        };
        Ok(CacheEntry {
            repo: RepoPath::new(self.module_path).map_err(|e| invalid("repository", e))?,
            version: Version::parse(&self.version).map_err(|e| invalid("version", e))?,
            revision: CommitId::parse(&self.revision).map_err(|e| invalid("revision", e))?,
            commit_time: self
                .time
                .as_deref()
                .and_then(parse_rfc3339)
                .ok_or_else(|| "Go-format metadata.json has no valid commit time".to_owned())?,
            origin: self.origin,
            source_key: self.source_key,
            installed_at: Timestamp(0),
            hash: TreeHash::parse(&self.hash).map_err(|e| invalid("hash", e))?,
            executable: Vec::new(),
            dir: PathBuf::new(),
        })
    }
}

/// Parses Go's RFC 3339 JSON times (`2025-01-02T03:04:05Z`, optionally with
/// fractional seconds or a numeric offset).
fn parse_rfc3339(text: &str) -> Option<Timestamp> {
    let (date, rest) = text.split_once('T')?;
    if rest.len() < 8 {
        return None;
    }
    let (clock, zone) = rest.split_at(8);
    let compact = format!("{}{}", date.replace('-', ""), clock.replace(':', ""));
    let base = Timestamp::from_compact(&compact)?;
    let zone = match zone.find(['Z', '+', '-']) {
        Some(i) if zone[..i].is_empty() || zone[..i].starts_with('.') => &zone[i..],
        _ => return None,
    };
    let offset = match zone {
        "Z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (h, m) = zone[1..].split_once(':')?;
            sign * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60)
        }
    };
    Some(Timestamp(base.0 - offset))
}

/// The sorted slash paths of a snapshot's executable files.
fn executable_paths(files: &[crate::git::SnapshotFile]) -> Vec<String> {
    let mut paths: Vec<String> = files
        .iter()
        .filter(|f| f.executable)
        .map(|f| f.path.clone())
        .collect();
    paths.sort();
    paths
}

#[cfg(unix)]
fn set_mode(path: &Path, executable: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| StoreError::io(path, e))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _executable: bool) -> Result<()> {
    Ok(())
}

/// Every file (and, on Unix, directory) under `root` must be read-only.
fn check_read_only(root: &Path) -> std::result::Result<(), String> {
    let meta = fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a symlink", root.display()));
    }
    if is_writable(&meta, meta.is_dir()) {
        return Err(format!("{} is writable", root.display()));
    }
    if meta.is_dir() {
        let children = fs::read_dir(root).map_err(|e| format!("{}: {e}", root.display()))?;
        for child in children {
            let child = child.map_err(|e| format!("{}: {e}", root.display()))?;
            check_read_only(&child.path())?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_writable(meta: &fs::Metadata, _dir: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o222 != 0
}

#[cfg(not(unix))]
fn is_writable(meta: &fs::Metadata, dir: bool) -> bool {
    !dir && !meta.permissions().readonly()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_times() {
        assert_eq!(
            parse_rfc3339("2025-01-02T03:04:05Z"),
            Some(Timestamp(1_735_787_045))
        );
        assert_eq!(
            parse_rfc3339("2025-01-02T03:04:05.5Z"),
            Some(Timestamp(1_735_787_045))
        );
        assert_eq!(
            parse_rfc3339("2025-01-02T04:04:05+01:00"),
            Some(Timestamp(1_735_787_045))
        );
        assert_eq!(parse_rfc3339("2025-01-02"), None);
        assert_eq!(parse_rfc3339("2025-01-02T03:04:05"), None);
    }

    #[test]
    fn reads_go_format_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let hash = crate::hash::hash_files(&[]);
        std::fs::write(
            dir.path().join(METADATA),
            format!(
                r#"{{
  "module_path": "example.com/acme/skills",
  "version": "v1.0.0",
  "revision": "0123456789abcdef0123456789abcdef01234567",
  "time": "2025-01-02T03:04:05Z",
  "origin": "https://example.com/acme/skills.git",
  "source_key": "sha256:abc",
  "hash": "{hash}"
}}
"#
            ),
        )
        .unwrap();
        let entry = read_metadata(dir.path()).unwrap();
        assert_eq!(entry.repo.as_str(), "example.com/acme/skills");
        assert_eq!(entry.commit_time, Timestamp(1_735_787_045));
        assert_eq!(entry.hash, hash);
        assert_eq!(entry.source_key, "sha256:abc");
        assert_eq!(entry.dir, dir.path().join(FILES));

        std::fs::write(dir.path().join(METADATA), r#"{"module_path": "x"}"#).unwrap();
        assert!(matches!(
            read_metadata(dir.path()),
            Err(StoreError::CacheCorrupt { .. })
        ));
    }
}
