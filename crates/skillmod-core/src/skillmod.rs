//! The process-wide [`Skillmod`] handle.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use skillmod_project::agents::{AGENT_TABLE_VERSION, AGENTS, resolve_agents};
use skillmod_project::projection::ScopeKind;
use skillmod_project::settings::Settings;
use skillmod_project::{AgentId, AgentSpec, Linker};
use skillmod_store::cache::LeaseMode;
use skillmod_store::dirs::Overrides;
use skillmod_store::layers::LayerFiles;
use skillmod_store::manifest::{Manifest, Revision, read_manifest, write_manifest};
use skillmod_store::{Layer, Limits, RepoPath, Store, UserDirs, Version};

use crate::edit::{EditBatch, EditedFile, FileEdit};
use crate::env::{EnvOptions, EnvReport};
use crate::error::{CoreError, Result};
use crate::registry;
use crate::task::{Phase, ProgressEvent, Task};
use crate::util;
use crate::workspace::Workspace;

/// Process-wide state: directories, store, linker, settings, locks.
///
/// Cheap to clone (an `Arc`); `Send + Sync`.
#[derive(Clone)]
pub struct Skillmod {
    inner: Arc<Inner>,
}

struct Inner {
    dirs: UserDirs,
    store: Store,
    linker: Linker,
    options: EnvOptions,
    overrides: Overrides,
    locks: Locks,
}

/// Per-key mutual exclusion (repository roots, and "user" for the user
/// layer) for mutations within the process.
#[derive(Default)]
struct Locks {
    held: Mutex<HashSet<PathBuf>>,
    released: Condvar,
}

/// Held while mutating one repository or the user layer.
pub(crate) struct KeyGuard<'a> {
    locks: &'a Locks,
    key: PathBuf,
    /// The OS lock that extends the exclusion to other processes (the app
    /// and the CLI, two terminals), released when the file closes.
    file: Option<std::fs::File>,
}

impl Drop for KeyGuard<'_> {
    fn drop(&mut self) {
        drop(self.file.take());
        let mut held = self
            .locks
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        held.remove(&self.key);
        self.locks.released.notify_all();
    }
}

/// Inputs to [`Skillmod::init`].
#[derive(Clone, Debug, Default)]
pub struct InitRequest {
    /// `module` path to record. When `None`, inferred from the `origin`
    /// remote if possible; otherwise the manifest is written without a
    /// `module` line (it is optional).
    pub module: Option<RepoPath>,
}

/// Result of [`Skillmod::init`].
#[derive(Clone, Debug)]
pub struct InitOutcome {
    /// The created `skill.mod`.
    pub path: PathBuf,
    /// The module recorded, if any.
    pub module: Option<RepoPath>,
    /// The edit (undoable).
    pub edits: EditBatch,
}

/// Inputs to [`Skillmod::agents`].
#[derive(Clone, Debug, Default)]
pub struct AgentsRequest {
    /// Agents to enable.
    pub enable: Vec<AgentId>,
    /// Agents to disable.
    pub disable: Vec<AgentId>,
}

/// One row of `skillmod agents`.
#[derive(Clone, Debug, serde::Serialize)]
pub struct AgentRow {
    /// The table entry.
    pub spec: &'static AgentSpec,
    /// Whether projections go to this agent.
    pub enabled: bool,
    /// Whether its user configuration directory exists.
    pub detected: bool,
}

/// Result of [`Skillmod::agents`].
#[derive(Clone, Debug, serde::Serialize)]
pub struct AgentsReport {
    /// Every agent in table order.
    pub agents: Vec<AgentRow>,
    /// The settings file.
    pub settings_file: PathBuf,
    /// True if the settings file was written.
    pub changed: bool,
}

/// Inputs to [`Skillmod::cache_gc`].
#[derive(Clone, Copy, Debug, Default)]
pub struct GcRequest {
    /// Actually delete (default is a dry run).
    pub delete: bool,
}

/// One unreferenced snapshot.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GcCandidate {
    /// Repository identity.
    pub repo: RepoPath,
    /// Version.
    pub version: skillmod_store::Version,
    /// Disk usage.
    pub bytes: u64,
}

/// Result of [`Skillmod::cache_gc`].
///
/// A snapshot is *reachable* (kept) if any ownership record links into it,
/// or any known repository's manifests or the user manifest declare it.
/// Known repositories are those skillmod has synced or downloaded for
/// (recorded in state), plus the app's watched repositories.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GcReport {
    /// Unreferenced snapshots (deleted if `deleted`).
    pub candidates: Vec<GcCandidate>,
    /// Total bytes of candidates.
    pub bytes: u64,
    /// Number of reachable snapshots kept.
    pub kept: usize,
    /// Reachability problems; with any present, `--delete` refuses.
    pub problems: Vec<String>,
    /// True if candidates were deleted.
    pub deleted: bool,
}

/// A repository the desktop app manages.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WatchedRepo {
    /// Canonical repository root.
    pub root: PathBuf,
    /// When it was added.
    pub added_at: skillmod_store::Timestamp,
}

impl Skillmod {
    /// Builds the handle. Resolves directories; does not touch the network
    /// and does not create settings yet.
    pub fn new(options: EnvOptions) -> Result<Self> {
        let (dirs, overrides) = match &options.dirs {
            Some(dirs) => (dirs.clone(), Overrides::default()),
            None => UserDirs::from_env()?,
        };
        let git_program = options
            .git_program
            .clone()
            .unwrap_or_else(|| PathBuf::from("git"));
        let limits = options.limits.unwrap_or_default();
        if let Some(agents) = &options.agents_override {
            resolve_agents(agents)?;
        }
        let store = Store::new(dirs.clone(), git_program.clone(), limits);
        let linker = Linker::new(dirs.ownership_dir(), git_program);
        Ok(Skillmod {
            inner: Arc::new(Inner {
                dirs,
                store,
                linker,
                options,
                overrides,
                locks: Locks::default(),
            }),
        })
    }

    /// [`Skillmod::new`] with default options.
    pub fn from_env() -> Result<Self> {
        Self::new(EnvOptions::default())
    }

    /// Directories in use.
    pub fn dirs(&self) -> &UserDirs {
        &self.inner.dirs
    }

    /// The storage facade.
    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    /// The linker.
    pub fn linker(&self) -> &Linker {
        &self.inner.linker
    }

    /// The `git` program in use.
    pub fn git_program(&self) -> &Path {
        self.inner.store.git_program()
    }

    /// Serializes mutations of one key: within the process, and across
    /// processes sharing the state directory through an OS file lock on
    /// `<state>/locks/<digest of key>.lock`. Without that, two processes
    /// syncing one repository both read the ownership record before either
    /// writes it, and one mistakes the other's new links for unmanaged
    /// content. The file lock is best effort: when the lock file can't be
    /// created, only the in-process exclusion applies.
    pub(crate) fn lock_key(&self, key: &Path) -> KeyGuard<'_> {
        let locks = &self.inner.locks;
        let mut held = locks
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while held.contains(key) {
            held = locks
                .released
                .wait(held)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        held.insert(key.to_path_buf());
        drop(held);
        // Taken after the in-process key, so threads of this process never
        // contend for the file lock among themselves.
        let file = self.lock_file(key);
        KeyGuard {
            locks,
            key: key.to_path_buf(),
            file,
        }
    }

    fn lock_file(&self, key: &Path) -> Option<std::fs::File> {
        let dir = self.inner.dirs.state.join("locks");
        std::fs::create_dir_all(&dir).ok()?;
        let digest = util::sha256_hex(key.to_string_lossy().as_bytes());
        let path = dir.join(format!("{}.lock", &digest[..32]));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .ok()?;
        file.lock().ok()?;
        Some(file)
    }

    /// Settings, initializing `settings.toml` on first use (see
    /// [`skillmod_project::settings`]).
    pub fn settings(&self) -> Result<Settings> {
        let dirs = self.dirs();
        let (settings, _) = Settings::load_or_init(&dirs.settings_file(), &dirs.home, AGENTS)?;
        Ok(settings)
    }

    /// The agents that receive projections: the `--agent` override if one
    /// was given, else the settings. In table order.
    pub fn enabled_agents(&self) -> Result<Vec<&'static AgentSpec>> {
        match &self.inner.options.agents_override {
            Some(ids) => Ok(resolve_agents(ids)?),
            None => Ok(resolve_agents(&self.settings()?.agents)?),
        }
    }

    /// The agents for one call: `ids` if given, else [`Skillmod::enabled_agents`].
    pub(crate) fn agents_for(&self, ids: Option<&[AgentId]>) -> Result<Vec<&'static AgentSpec>> {
        match ids {
            Some(ids) => Ok(resolve_agents(ids)?),
            None => self.enabled_agents(),
        }
    }

    /// Opens the workspace containing `path`.
    ///
    /// The repository root is the nearest ancestor of `path` holding a
    /// `skill.mod`, not crossing the enclosing Git work tree's root; else
    /// that work tree's root; else there is no repository and the
    /// workspace is user-only.
    pub fn open(&self, path: &Path) -> Result<Workspace> {
        let start = util::canonicalize(path).map_err(|e| util::io_err(path, e))?;
        let start = if start.is_dir() {
            start
        } else {
            start.parent().map(Path::to_path_buf).unwrap_or(start)
        };
        let work_tree = skillmod_store::git::work_tree_root(self.git_program(), &start)
            .map(|root| util::canonical_or_clean(&root));
        let config = util::canonical_or_clean(&self.dirs().config);
        for dir in start.ancestors() {
            let candidate = dir.join("skill.mod");
            if candidate.is_file() && dir != config {
                return Ok(Workspace::new(self.clone(), Some(dir.to_path_buf())));
            }
            if work_tree.as_deref() == Some(dir) {
                break;
            }
        }
        Ok(Workspace::new(self.clone(), work_tree))
    }

    /// Opens exactly `root` as a repository (the app's watched list).
    pub fn open_root(&self, root: &Path) -> Result<Workspace> {
        let root = util::canonicalize(root).map_err(|e| util::io_err(root, e))?;
        if !root.is_dir() {
            return Err(util::io_err(
                &root,
                std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory"),
            ));
        }
        Ok(Workspace::new(self.clone(), Some(root)))
    }

    /// A user-only workspace (no repository).
    pub fn user(&self) -> Workspace {
        Workspace::new(self.clone(), None)
    }

    /// `skillmod init [module-path]`: creates `<dir>/skill.mod`. Fails with
    /// [`crate::CoreError::AlreadyInitialized`] if it exists.
    pub fn init(&self, dir: &Path, request: InitRequest, task: &Task) -> Result<InitOutcome> {
        task.check()?;
        let dir = util::canonicalize(dir).map_err(|e| util::io_err(dir, e))?;
        let _guard = self.lock_key(&dir);
        let files = LayerFiles::in_repository(Layer::Repository, &dir);
        let path = files.manifest.clone();
        let doc = read_manifest(Layer::Repository, &path)?;
        if doc.exists() {
            return Err(CoreError::AlreadyInitialized { path });
        }
        let module = match request.module {
            Some(module) => Some(module),
            None => skillmod_store::git::infer_module_path(self.git_program(), &dir),
        };
        let mut manifest = Manifest::new(Layer::Repository);
        manifest.module = module.clone();
        task.report(ProgressEvent::Phase(Phase::Writing));
        let after = write_manifest(&path, &manifest, None, &Revision::absent())
            .map_err(|e| crate::workspace::map_conflict(e, Layer::Repository))?;
        Ok(InitOutcome {
            path: path.clone(),
            module,
            edits: EditBatch {
                description: "Create skill.mod".to_owned(),
                edits: vec![FileEdit {
                    file: EditedFile::Manifest(Layer::Repository),
                    path,
                    before: None,
                    before_revision: Revision::absent(),
                    after_revision: after,
                }],
            },
        })
    }

    /// `skillmod env`.
    pub fn env(&self) -> EnvReport {
        let dirs = self.dirs();
        let enabled_agents = self
            .enabled_agents()
            .map(|agents| agents.iter().map(|a| AgentId::new(a.id)).collect())
            .unwrap_or_default();
        EnvReport {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            dirs: dirs.clone(),
            overrides: self.inner.overrides,
            snapshot_cache: dirs.snapshot_cache(),
            vcs_cache: dirs.vcs_cache(),
            user_manifest: dirs.user_manifest(),
            user_sum: dirs.user_sum(),
            settings_file: dirs.settings_file(),
            git_program: self.git_program().to_path_buf(),
            git_version: skillmod_store::git::git_version(self.git_program())
                .map_err(|e| e.to_string()),
            enabled_agents,
            agent_table_version: AGENT_TABLE_VERSION,
        }
    }

    /// `skillmod agents [--enable NAME]... [--disable NAME]...`: lists the
    /// table and optionally changes the persisted selection.
    pub fn agents(&self, request: AgentsRequest) -> Result<AgentsReport> {
        let dirs = self.dirs();
        let settings_file = dirs.settings_file();
        let _guard = self.lock_key(Path::new("user"));
        let current = self.settings()?;
        let mut changed = false;
        let settings = if request.enable.is_empty() && request.disable.is_empty() {
            current
        } else {
            let next = current.with_changes(&request.enable, &request.disable)?;
            if next != current {
                next.save(&settings_file)?;
                changed = true;
            }
            next
        };
        let agents = AGENTS
            .iter()
            .map(|spec| AgentRow {
                spec,
                enabled: settings.agents.iter().any(|id| id.as_str() == spec.id),
                detected: spec
                    .user_config_dir
                    .known()
                    .is_some_and(|dir| util::join_slash(&dirs.home, dir).is_dir()),
            })
            .collect();
        Ok(AgentsReport {
            agents,
            settings_file,
            changed,
        })
    }

    /// `skillmod cache gc [--delete]`. Deletion takes an exclusive cache
    /// lease and refuses if reachability has problems.
    pub fn cache_gc(&self, request: GcRequest, task: &Task) -> Result<GcReport> {
        task.check()?;
        let cache = self.store().cache();
        // Hold the lease across the reachability computation so nothing is
        // installed or linked between deciding and deleting.
        let lease = cache.lease(if request.delete {
            LeaseMode::Exclusive
        } else {
            LeaseMode::Shared
        })?;
        let listing = cache.list()?;
        let mut problems: Vec<String> = listing
            .problems
            .iter()
            .map(|p| format!("{}: {}", p.path.display(), p.message))
            .collect();

        let mut reachable: BTreeSet<(RepoPath, Version)> = BTreeSet::new();
        let mut roots: BTreeSet<PathBuf> = BTreeSet::new();
        let mut link_targets: Vec<PathBuf> = Vec::new();

        let (records, record_problems) = self.linker().all_ownership()?;
        problems.extend(record_problems);
        for record in records {
            if record.kind == ScopeKind::Repository {
                roots.insert(record.root.clone());
            }
            link_targets.extend(record.links.values().cloned());
        }
        let (reach_roots, reach_problems) = registry::reachable_roots(&self.dirs().state)?;
        problems.extend(reach_problems);
        roots.extend(reach_roots);
        match registry::read_watched(&self.dirs().state) {
            Ok(watched) => roots.extend(watched.into_iter().map(|w| w.root)),
            Err(e) => problems.push(format!("watched repositories: {e}")),
        }

        let mut manifests: Vec<(Layer, PathBuf)> = vec![(Layer::User, self.dirs().user_manifest())];
        for root in &roots {
            match std::fs::metadata(root) {
                Ok(_) => {}
                // A deleted repository references nothing.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    problems.push(format!("inspect {}: {e}", root.display()));
                    continue;
                }
            }
            manifests.push((Layer::Repository, root.join("skill.mod")));
            manifests.push((Layer::Local, root.join("skill.local.mod")));
        }
        for (layer, path) in manifests {
            task.check()?;
            match read_manifest(layer, &path) {
                Ok(doc) => match doc.parsed {
                    Ok(Some(manifest)) => {
                        for decl in manifest.repos {
                            reachable.insert((decl.path, decl.version));
                        }
                    }
                    Ok(None) => {}
                    Err(diagnostics) => problems.push(format!(
                        "{} does not parse: {}",
                        path.display(),
                        diagnostics
                            .errors()
                            .next()
                            .map(|d| d.to_string())
                            .unwrap_or_default()
                    )),
                },
                Err(e) => problems.push(format!("{}: {e}", path.display())),
            }
        }

        let mut candidates = Vec::new();
        let mut kept = 0;
        let mut bytes = 0;
        let mut doomed = Vec::new();
        for entry in &listing.entries {
            let linked = link_targets.iter().any(|t| {
                t.starts_with(&entry.dir)
                    || util::canonicalize(&entry.dir).is_ok_and(|dir| t.starts_with(dir))
            });
            if linked || reachable.contains(&(entry.repo.clone(), entry.version.clone())) {
                kept += 1;
                continue;
            }
            let size = cache.entry_size(entry).unwrap_or(0);
            bytes += size;
            candidates.push(GcCandidate {
                repo: entry.repo.clone(),
                version: entry.version.clone(),
                bytes: size,
            });
            doomed.push(entry.clone());
        }

        let mut deleted = false;
        if request.delete {
            if !problems.is_empty() {
                return Err(CoreError::UnsafeCacheDeletion { problems });
            }
            for entry in &doomed {
                task.check()?;
                cache.remove(entry, &lease)?;
            }
            deleted = true;
        }
        Ok(GcReport {
            candidates,
            bytes,
            kept,
            problems,
            deleted,
        })
    }

    /// The desktop app's repository list, in the order added.
    pub fn watched_repositories(&self) -> Result<Vec<WatchedRepo>> {
        registry::read_watched(&self.dirs().state)
    }

    /// Adds a repository to the app's list (idempotent). Accepts any
    /// directory inside the repository.
    pub fn add_watched_repository(&self, path: &Path) -> Result<WatchedRepo> {
        let workspace = self.open(path)?;
        let root = workspace
            .root()
            .map(Path::to_path_buf)
            .ok_or(CoreError::NoRepository)?;
        let _guard = self.lock_key(Path::new("watched"));
        let mut repos = registry::read_watched(&self.dirs().state)?;
        if let Some(existing) = repos.iter().find(|r| r.root == root) {
            return Ok(existing.clone());
        }
        let repo = WatchedRepo {
            root,
            added_at: skillmod_store::Timestamp::now(),
        };
        repos.push(repo.clone());
        registry::write_watched(&self.dirs().state, &repos)?;
        Ok(repo)
    }

    /// Removes a repository from the app's list. Does not touch its links.
    pub fn remove_watched_repository(&self, root: &Path) -> Result<bool> {
        let root = util::canonical_or_clean(root);
        let _guard = self.lock_key(Path::new("watched"));
        let mut repos = registry::read_watched(&self.dirs().state)?;
        let before = repos.len();
        repos.retain(|r| r.root != root);
        if repos.len() == before {
            return Ok(false);
        }
        registry::write_watched(&self.dirs().state, &repos)?;
        Ok(true)
    }

    /// Snapshot bounds in use.
    pub fn limits(&self) -> Limits {
        self.inner.options.limits.unwrap_or_default()
    }
}
