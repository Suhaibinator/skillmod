//! Revision preconditions and undoable edit records.
//!
//! Every mutating request carries [`Preconditions`]: the revision of each
//! file the caller based its decision on. The app fills them from the
//! [`crate::WorkspaceSnapshot`] it displayed; the CLI leaves them empty, in
//! which case the operation reads the file and still refuses to write if
//! the file changes between that read and the write.
//!
//! Every successful mutation returns an [`EditBatch`] recording the exact
//! previous bytes of each file it changed, which
//! [`crate::Workspace::undo`] can restore.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use skillmod_store::Layer;
use skillmod_store::manifest::Revision;

/// Expected revisions of manifest files, by layer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preconditions {
    /// Expected manifest revisions. Layers not listed are read fresh.
    pub manifests: BTreeMap<Layer, Revision>,
}

impl Preconditions {
    /// No expectations (CLI).
    pub fn none() -> Self {
        Self::default()
    }

    /// Expects `layer`'s manifest at `revision`.
    pub fn expect(mut self, layer: Layer, revision: Revision) -> Self {
        self.manifests.insert(layer, revision);
        self
    }
}

/// Which file an edit touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "layer", rename_all = "snake_case")]
pub enum EditedFile {
    /// A layer's manifest.
    Manifest(Layer),
    /// A layer's checksum file.
    Sum(Layer),
}

/// One file change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEdit {
    /// What file.
    pub file: EditedFile,
    /// Its path.
    pub path: PathBuf,
    /// Exact previous contents; `None` if the file did not exist.
    pub before: Option<String>,
    /// Revision before.
    pub before_revision: Revision,
    /// Revision after.
    pub after_revision: Revision,
}

/// The files one operation changed, in write order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditBatch {
    /// Short description for an undo menu, e.g. "Map review (local)".
    pub description: String,
    /// The edits. Empty when the operation changed nothing.
    pub edits: Vec<FileEdit>,
}

impl EditBatch {
    /// True if nothing was written.
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    /// The new revision of `layer`'s manifest, if this batch wrote it.
    pub fn manifest_revision(&self, layer: Layer) -> Option<&Revision> {
        self.edits
            .iter()
            .rev()
            .find(|e| e.file == EditedFile::Manifest(layer))
            .map(|e| &e.after_revision)
    }
}
