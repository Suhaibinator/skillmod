//! [`Workspace`]: one repository plus the user layer, or the user layer
//! alone.
//!
//! Operations are defined in the [`crate::ops`] modules as
//! `impl Workspace` blocks; this module holds the handle and the
//! cheap, offline inspection methods the desktop app polls.

use std::path::{Path, PathBuf};

use skillmod_project::AgentId;
use skillmod_project::settings::Settings;
use skillmod_store::Layer;
use skillmod_store::layers::LayerFiles;
use skillmod_store::manifest::{ManifestDocument, Revision};

use skillmod_store::StoreError;
use skillmod_store::manifest::{read_manifest, write_raw_if_unchanged};

use crate::edit::{EditBatch, EditedFile, FileEdit};
use crate::error::{CoreError, Result};
use crate::skillmod::Skillmod;
use crate::status::{LayerRevisions, SyncStatus, WorkspaceRevisions};
use crate::task::Task;
use crate::util;

/// Turns a store-level revision conflict into [`CoreError::Conflict`] for
/// `layer`.
pub(crate) fn map_conflict(error: StoreError, layer: Layer) -> CoreError {
    match error {
        StoreError::Conflict {
            path,
            expected,
            actual,
        } => CoreError::Conflict {
            layer,
            path,
            expected,
            actual,
        },
        other => CoreError::Store(other),
    }
}

/// A repository (optional) plus the user layer.
///
/// Cheap to clone; `Send + Sync`. Holds no file handles: every method reads
/// current disk state.
#[derive(Clone)]
pub struct Workspace {
    skillmod: Skillmod,
    root: Option<PathBuf>,
}

/// One layer as currently on disk.
#[derive(Clone, Debug)]
pub struct LayerState {
    /// Paths of the manifest and sum file.
    pub files: LayerFiles,
    /// The manifest as read (may be absent or invalid).
    pub document: ManifestDocument,
    /// Revision of the sum file.
    pub sum_revision: Revision,
}

/// Everything the app shows without network access.
#[derive(Clone, Debug)]
pub struct WorkspaceSnapshot {
    /// Repository root, if any.
    pub root: Option<PathBuf>,
    /// Whether the root is a Git work tree (hooks and exclude apply).
    pub is_git: bool,
    /// Repository, local (when in a repository), and user layers.
    pub layers: Vec<LayerState>,
    /// Revisions of every input.
    pub revisions: WorkspaceRevisions,
    /// Last sync result for this workspace.
    pub sync_status: SyncStatus,
    /// Current settings.
    pub settings: Settings,
    /// Agents receiving projections.
    pub enabled_agents: Vec<AgentId>,
}

impl Workspace {
    pub(crate) fn new(skillmod: Skillmod, root: Option<PathBuf>) -> Self {
        Workspace { skillmod, root }
    }

    /// Repository root, or `None` for a user-only workspace.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The process handle.
    pub fn skillmod(&self) -> &Skillmod {
        &self.skillmod
    }

    /// File locations of a layer. [`crate::CoreError::NoRepository`] for
    /// repository-scoped layers in a user-only workspace.
    pub fn layer_files(&self, layer: Layer) -> Result<LayerFiles> {
        match layer {
            Layer::Repository | Layer::Local => {
                let root = self.root.as_deref().ok_or(CoreError::NoRepository)?;
                Ok(LayerFiles::in_repository(layer, root))
            }
            Layer::User => Ok(LayerFiles::user(&self.skillmod.dirs().config)),
        }
    }

    /// Reads one layer.
    pub fn read_layer(&self, layer: Layer) -> Result<LayerState> {
        let files = self.layer_files(layer)?;
        let document = read_manifest(layer, &files.manifest)?;
        let sum_revision = Revision::of_file(&files.sum)?;
        Ok(LayerState {
            files,
            document,
            sum_revision,
        })
    }

    /// The layers this workspace has, lowest first.
    pub(crate) fn layers(&self) -> Vec<Layer> {
        if self.root.is_some() {
            vec![Layer::Repository, Layer::Local, Layer::User]
        } else {
            vec![Layer::User]
        }
    }

    /// True if the root is inside a Git work tree.
    pub fn is_git(&self) -> bool {
        self.root.as_deref().is_some_and(|root| {
            skillmod_store::git::work_tree_root(self.skillmod.git_program(), root).is_some()
        })
    }

    /// Reads every layer, settings, and sync status. No network.
    pub fn snapshot(&self) -> Result<WorkspaceSnapshot> {
        let layers = self
            .layers()
            .into_iter()
            .map(|layer| self.read_layer(layer))
            .collect::<Result<Vec<_>>>()?;
        let settings = self.skillmod.settings()?;
        let enabled_agents = self
            .skillmod
            .enabled_agents()?
            .iter()
            .map(|a| AgentId::new(a.id))
            .collect();
        Ok(WorkspaceSnapshot {
            root: self.root.clone(),
            is_git: self.is_git(),
            layers,
            revisions: self.revisions()?,
            sync_status: self.sync_status()?,
            settings,
            enabled_agents,
        })
    }

    fn layer_revisions(&self, layer: Layer) -> Result<LayerRevisions> {
        let files = self.layer_files(layer)?;
        Ok(LayerRevisions {
            manifest: Revision::of_file(&files.manifest)?,
            sum: Revision::of_file(&files.sum)?,
        })
    }

    /// Revisions of every input that affects sync (cheap; used to decide
    /// whether a watcher event needs a re-sync).
    pub fn revisions(&self) -> Result<WorkspaceRevisions> {
        let (repository, local) = if self.root.is_some() {
            (
                Some(self.layer_revisions(Layer::Repository)?),
                Some(self.layer_revisions(Layer::Local)?),
            )
        } else {
            (None, None)
        };
        Ok(WorkspaceRevisions {
            repository,
            local,
            user: self.layer_revisions(Layer::User)?,
            settings: Revision::of_file(&self.skillmod.dirs().settings_file())?,
        })
    }

    pub(crate) fn status_path(&self) -> PathBuf {
        crate::status::status_path(&self.skillmod.dirs().app_state_dir(), self.root.as_deref())
    }

    /// The persisted result of the last sync, compared with current
    /// revisions.
    pub fn sync_status(&self) -> Result<SyncStatus> {
        crate::status::read_status(&self.status_path())
    }

    /// Files and directories a watcher should observe for this workspace
    /// (see [`crate::watch`]).
    pub fn watch_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(root) = &self.root {
            paths.push(root.clone());
        }
        paths.push(self.skillmod.dirs().config.clone());
        paths
    }

    /// Reverts an edit batch by restoring each file's previous bytes,
    /// provided every file is still at the batch's `after` revision
    /// (all-or-nothing check before writing). Returns the inverse batch
    /// (redo). Does not sync.
    pub fn undo(&self, batch: &EditBatch, task: &Task) -> Result<EditBatch> {
        task.check()?;
        let key = self.mutation_key(batch.edits.iter().map(|e| edited_layer(e.file)));
        let _guards: Vec<_> = key.iter().map(|k| self.skillmod.lock_key(k)).collect();
        // Check every file first so nothing is written on a conflict.
        let mut currents = Vec::new();
        for edit in &batch.edits {
            let layer = edited_layer(edit.file);
            let bytes = match std::fs::read(&edit.path) {
                Ok(bytes) => Some(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(util::io_err(&edit.path, e)),
            };
            let actual = bytes
                .as_deref()
                .map(Revision::of_bytes)
                .unwrap_or_else(Revision::absent);
            if actual != edit.after_revision {
                return Err(CoreError::Conflict {
                    layer,
                    path: edit.path.clone(),
                    expected: edit.after_revision.clone(),
                    actual,
                });
            }
            currents.push(bytes.map(|b| String::from_utf8_lossy(&b).into_owned()));
        }
        let mut inverse = Vec::new();
        for (edit, current) in batch.edits.iter().zip(currents).rev() {
            let layer = edited_layer(edit.file);
            let after = write_raw_if_unchanged(
                &edit.path,
                edit.before.as_deref().map(str::as_bytes),
                &edit.after_revision,
            )
            .map_err(|e| map_conflict(e, layer))?;
            inverse.push(FileEdit {
                file: edit.file,
                path: edit.path.clone(),
                before: current,
                before_revision: edit.after_revision.clone(),
                after_revision: after,
            });
        }
        if batch
            .edits
            .iter()
            .any(|e| edited_layer(e.file) == Layer::Local)
        {
            self.refresh_exclude();
        }
        Ok(EditBatch {
            description: format!("Undo {}", batch.description),
            edits: inverse,
        })
    }

    /// Lock keys for mutating the given layers (root before user).
    pub(crate) fn mutation_key(&self, layers: impl IntoIterator<Item = Layer>) -> Vec<PathBuf> {
        let mut repo = false;
        let mut user = false;
        for layer in layers {
            match layer {
                Layer::User => user = true,
                _ => repo = true,
            }
        }
        let mut keys = Vec::new();
        if repo && let Some(root) = &self.root {
            keys.push(root.clone());
        }
        if user {
            keys.push(PathBuf::from("user"));
        }
        keys
    }

    /// Refreshes `.git/info/exclude` (best effort) after the local layer
    /// was written, so it is never committed by accident.
    pub(crate) fn refresh_exclude(&self) {
        if let Some(root) = &self.root {
            let _ = self.skillmod.linker().refresh_git_exclude(root);
        }
    }
}

fn edited_layer(file: EditedFile) -> Layer {
    match file {
        EditedFile::Manifest(layer) | EditedFile::Sum(layer) => layer,
    }
}
