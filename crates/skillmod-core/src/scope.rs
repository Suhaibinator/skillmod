//! Shared machinery for operations: loading layers, merging a view,
//! locating snapshot content, naming mappings, checksum files, and
//! revision-checked multi-file writes with rollback.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use skillmod_project::projection::ScopeKind;
use skillmod_project::skill::validate_mapping_dir;
use skillmod_store::cache::{CacheEntry, CacheLease, LeaseMode};
use skillmod_store::layers::{
    LayerFiles, LayeredMap, MergedDeclarations, MergedMappings, MergedRepo, NamedMap,
    merge_declarations, merge_mappings, user_declarations,
};
use skillmod_store::manifest::{
    Manifest, ManifestDocument, MapDecl, MapNames, Revision, map_key, read_manifest,
    write_manifest, write_raw_if_unchanged,
};
use skillmod_store::store::EnsureRequest;
use skillmod_store::{Layer, RepoPath, SumCheck, SumEntry, SumFile, TreeHash};

use crate::edit::{EditBatch, EditedFile, FileEdit, Preconditions};
use crate::error::{CoreError, Result};
use crate::ops::sync::ContentSource;
use crate::task::Task;
use crate::util;
use crate::workspace::{Workspace, map_conflict};

/// One layer read from disk, parsed.
#[derive(Clone, Debug)]
pub(crate) struct Loaded {
    pub files: LayerFiles,
    pub doc: ManifestDocument,
    /// `None` when the file is absent.
    pub manifest: Option<Manifest>,
}

impl Loaded {
    pub fn layer(&self) -> Layer {
        self.files.layer
    }

    /// The manifest, or an empty one for an absent file.
    pub fn manifest_or_empty(&self) -> Manifest {
        self.manifest
            .clone()
            .unwrap_or_else(|| Manifest::new(self.layer()))
    }

    /// Fails with a conflict if the caller expected another revision.
    pub fn check_expect(&self, expect: &Preconditions) -> Result<()> {
        if let Some(expected) = expect.manifests.get(&self.layer())
            && expected != &self.doc.revision
        {
            return Err(CoreError::Conflict {
                layer: self.layer(),
                path: self.files.manifest.clone(),
                expected: expected.clone(),
                actual: self.doc.revision.clone(),
            });
        }
        Ok(())
    }
}

/// The layers of one view (repository + local, or user).
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    pub kind: ScopeKind,
    /// Repository root, or the config directory for the user view.
    pub base: PathBuf,
    /// Lowest layer first.
    pub layers: Vec<Loaded>,
}

impl Scope {
    pub fn layer(&self, layer: Layer) -> Option<&Loaded> {
        self.layers.iter().find(|l| l.layer() == layer)
    }

    pub fn manifest(&self, layer: Layer) -> Option<&Manifest> {
        self.layer(layer).and_then(|l| l.manifest.as_ref())
    }

    /// True if no layer of the view has a manifest file.
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(|l| l.manifest.is_none())
    }

    /// Merges the current manifests.
    pub fn merge(&self) -> Result<MergedDeclarations> {
        self.merge_with(&[])
    }

    /// Merges with some layers' manifests replaced (to validate an edit
    /// before writing it).
    pub fn merge_with(&self, replaced: &[(Layer, &Manifest)]) -> Result<MergedDeclarations> {
        let pick = |layer: Layer| -> Option<&Manifest> {
            replaced
                .iter()
                .find(|(l, _)| *l == layer)
                .map(|(_, m)| *m)
                .or_else(|| self.manifest(layer))
        };
        let merged = match self.kind {
            ScopeKind::Repository => merge_declarations(
                pick(Layer::Repository),
                if self.layer(Layer::Local).is_some() {
                    pick(Layer::Local)
                } else {
                    None
                },
                &self.base,
            )?,
            ScopeKind::User => match pick(Layer::User) {
                Some(manifest) => user_declarations(manifest, &self.base)?,
                None => MergedDeclarations::default(),
            },
        };
        Ok(merged)
    }

    /// Human warnings from parsing (inert disables, unmapped repos, ...).
    pub fn manifest_warnings(&self) -> Vec<String> {
        self.layers
            .iter()
            .flat_map(|l| l.doc.warnings.iter().map(|w| w.to_string()))
            .collect()
    }
}

impl Workspace {
    /// Reads and parses one layer; a parse failure is an error.
    pub(crate) fn load(&self, layer: Layer) -> Result<Loaded> {
        let files = self.layer_files(layer)?;
        let doc = read_manifest(layer, &files.manifest)?;
        let manifest = match &doc.parsed {
            Ok(manifest) => manifest.clone(),
            Err(diagnostics) => {
                return Err(CoreError::InvalidManifest {
                    layer,
                    path: files.manifest.clone(),
                    diagnostics: diagnostics.clone(),
                });
            }
        };
        Ok(Loaded {
            files,
            doc,
            manifest,
        })
    }

    /// The repository view (`None` in a user-only workspace).
    pub(crate) fn repo_scope(&self, repo_only: bool) -> Result<Option<Scope>> {
        let Some(root) = self.root() else {
            return Ok(None);
        };
        let mut layers = vec![self.load(Layer::Repository)?];
        if !repo_only {
            layers.push(self.load(Layer::Local)?);
        }
        Ok(Some(Scope {
            kind: ScopeKind::Repository,
            base: root.to_path_buf(),
            layers,
        }))
    }

    /// The user view.
    pub(crate) fn user_scope(&self) -> Result<Scope> {
        Ok(Scope {
            kind: ScopeKind::User,
            base: self.skillmod().dirs().config.clone(),
            layers: vec![self.load(Layer::User)?],
        })
    }

    /// The view `layer` belongs to.
    pub(crate) fn scope_of(&self, layer: Layer) -> Result<Scope> {
        match layer {
            Layer::User => self.user_scope(),
            _ => self.repo_scope(false)?.ok_or(CoreError::NoRepository),
        }
    }

    /// Where a merged repository's content is, if available without
    /// network access (a replacement, or a cache entry bound to the same
    /// source).
    pub(crate) fn cached_content(&self, repo: &MergedRepo) -> Result<Option<Content>> {
        if let Some(replace) = &repo.replace {
            return Ok(Some(Content::Replacement(replace.dir.clone())));
        }
        let cache = self.skillmod().store().cache();
        Ok(cache
            .lookup(&repo.decl.path, &repo.decl.version)?
            .filter(|e| e.source_key == repo.decl.source.source_key())
            .map(Content::Cache))
    }

    /// Ensures a merged repository's content: a replacement directory must
    /// exist; a remote snapshot is authenticated by the owning layer's sums
    /// (recording an absent checksum unless frozen).
    pub(crate) fn ensure_content(
        &self,
        repo: &MergedRepo,
        sums: &mut SumState,
        frozen: bool,
        offline: bool,
        task: &Task,
    ) -> Result<(Content, ContentSource)> {
        task.check()?;
        if let Some(replace) = &repo.replace {
            if !replace.dir.is_dir() {
                return Err(CoreError::InvalidRequest(format!(
                    "replacement directory {} for {} does not exist",
                    replace.dir.display(),
                    repo.decl.path
                )));
            }
            return Ok((
                Content::Replacement(replace.dir.clone()),
                ContentSource::Replacement {
                    dir: replace.dir.clone(),
                },
            ));
        }
        let ensured = self.skillmod().store().ensure(
            EnsureRequest {
                decl: &repo.decl,
                owner: repo.owner,
                sums: &sums.file,
                frozen,
                offline,
            },
            &task.store_context(),
        )?;
        let mut checksum_added = false;
        if ensured.checksum == SumCheck::Absent && !frozen {
            checksum_added =
                sums.record(&repo.decl.path, &repo.decl.version, &ensured.entry.hash)?;
        }
        let source = ContentSource::Cache {
            version: repo.decl.version.clone(),
            hash: ensured.entry.hash.clone(),
            downloaded: ensured.downloaded,
            checksum_added,
            rebound: ensured.rebound,
        };
        Ok((Content::Cache(ensured.entry), source))
    }

    /// A shared cache lease for an operation that ensures snapshots and
    /// then writes manifests, links, or the reachability record. Hold it
    /// until [`Workspace::record_reachable`] has run: otherwise a
    /// concurrent `cache gc --delete` can see a just-ensured snapshot as
    /// unreferenced and delete it. Waiting for a running collection stops
    /// when `task` is cancelled.
    pub(crate) fn cache_lease(&self, task: &Task) -> Result<CacheLease> {
        Ok(self
            .skillmod()
            .store()
            .cache()
            .lease_cancellable(LeaseMode::Shared, &task.store_context())?)
    }

    /// Records that the repository was used, so `cache gc` keeps its
    /// snapshots (best effort).
    pub(crate) fn record_reachable(&self) {
        if let Some(root) = self.root() {
            let _ = crate::registry::record_reachable(&self.skillmod().dirs().state, root);
        }
    }
}

/// Where a repository's files are.
#[derive(Clone, Debug)]
pub(crate) enum Content {
    Cache(CacheEntry),
    Replacement(PathBuf),
}

impl Content {
    pub fn root(&self) -> &Path {
        match self {
            Content::Cache(entry) => &entry.dir,
            Content::Replacement(dir) => dir,
        }
    }
}

/// Describes a mapping for error messages.
pub(crate) fn describe_map(map: &LayeredMap) -> String {
    format!(
        "{} {:?} ({} layer)",
        map.decl.repo,
        map.decl.dir.as_str(),
        map.layer
    )
}

/// Reads the `SKILL.md` name of a mapping in `content`. Every mapping
/// rule applies (relative, no escape, no symlinks, valid `SKILL.md`).
pub(crate) fn mapping_name(content: &Content, map: &MapDecl) -> Result<String> {
    let metadata = validate_mapping_dir(content.root(), map.dir.as_str())?;
    Ok(metadata.name.as_str().to_owned())
}

/// Names whatever mappings can be named without network access; the rest
/// are returned separately.
pub(crate) fn name_available(
    ws: &Workspace,
    merged: &MergedDeclarations,
) -> (Vec<NamedMap>, Vec<(LayeredMap, CoreError)>) {
    let mut contents: BTreeMap<RepoPath, Option<Content>> = BTreeMap::new();
    let mut named = Vec::new();
    let mut failed = Vec::new();
    for map in &merged.maps {
        let content = contents.entry(map.decl.repo.clone()).or_insert_with(|| {
            merged
                .repos
                .get(&map.decl.repo)
                .and_then(|repo| ws.cached_content(repo).ok().flatten())
        });
        match content {
            Some(content) => match mapping_name(content, &map.decl) {
                Ok(name) => named.push(NamedMap {
                    name,
                    map: map.clone(),
                }),
                Err(e) => failed.push((map.clone(), e)),
            },
            None => failed.push((
                map.clone(),
                CoreError::Store(skillmod_store::StoreError::Offline {
                    what: format!("{}@{}", map.decl.repo, version_of(merged, &map.decl.repo)),
                }),
            )),
        }
    }
    (named, failed)
}

fn version_of(merged: &MergedDeclarations, repo: &RepoPath) -> String {
    merged
        .repos
        .get(repo)
        .map(|r| r.decl.version.to_string())
        .unwrap_or_default()
}

/// Merges named mappings and turns collisions and contradictions into
/// errors.
pub(crate) fn merge_checked(
    named: &[NamedMap],
    merged: &MergedDeclarations,
) -> Result<MergedMappings> {
    let mappings = merge_mappings(named, &merged.disables);
    if let Some(collision) = mappings.collisions.first() {
        return Err(CoreError::NameCollision {
            name: collision.name.clone(),
            first: describe_map(&collision.first),
            second: describe_map(&collision.second),
        });
    }
    if let Some(contradiction) = mappings.contradictions.first() {
        return Err(CoreError::InvalidRequest(format!(
            "the {} layer both maps {} and disables {:?}; remove one of them",
            contradiction.by.layer,
            describe_map(&contradiction.map),
            contradiction.by.decl.name
        )));
    }
    Ok(mappings)
}

/// `MapNames` for `manifest` when every mapping's name is known from
/// `named`; `None` otherwise (the canonical `(repo, dir)` order is used).
pub(crate) fn map_names_for(manifest: &Manifest, named: &[NamedMap]) -> Option<MapNames> {
    let mut names = MapNames::new();
    for map in &manifest.maps {
        let name = named
            .iter()
            .find(|n| n.map.decl.repo == map.repo && n.map.decl.dir == map.dir)?;
        names.insert(map_key(map), name.name.clone());
    }
    Some(names)
}

/// A checksum file being edited.
#[derive(Clone, Debug)]
pub(crate) struct SumState {
    pub layer: Layer,
    pub path: PathBuf,
    pub revision: Revision,
    pub text: Option<String>,
    pub file: SumFile,
    pub dirty: bool,
}

impl SumState {
    pub fn load(layer: Layer, path: &Path) -> Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(util::io_err(path, e)),
        };
        let revision = bytes
            .as_deref()
            .map(Revision::of_bytes)
            .unwrap_or_else(Revision::absent);
        let text = bytes.map(|b| String::from_utf8_lossy(&b).into_owned());
        let file = match &text {
            Some(text) => SumFile::parse(path, text)?,
            None => SumFile::new(),
        };
        Ok(SumState {
            layer,
            path: path.to_path_buf(),
            revision,
            text,
            file,
            dirty: false,
        })
    }

    pub fn for_layer(loaded: &Loaded) -> Result<Self> {
        Self::load(loaded.layer(), &loaded.files.sum)
    }

    /// Records a hash; `true` if a line was added.
    pub fn record(
        &mut self,
        repo: &RepoPath,
        version: &skillmod_store::Version,
        hash: &TreeHash,
    ) -> Result<bool> {
        let added = self.file.add(SumEntry {
            repo: repo.clone(),
            version: version.clone(),
            hash: hash.clone(),
        })?;
        self.dirty |= added;
        Ok(added)
    }
}

/// Revision-checked writes of several files; on failure, files already
/// written are restored.
pub(crate) struct Txn {
    edits: Vec<FileEdit>,
}

impl Txn {
    pub fn new() -> Self {
        Txn { edits: Vec::new() }
    }

    /// Writes `manifest` over `loaded` if it differs from what was read.
    pub fn write_manifest(
        &mut self,
        loaded: &Loaded,
        manifest: &Manifest,
        names: Option<&MapNames>,
    ) -> Result<bool> {
        if loaded.manifest.as_ref() == Some(manifest) {
            return Ok(false);
        }
        let layer = loaded.layer();
        let after = write_manifest(
            &loaded.files.manifest,
            manifest,
            names,
            &loaded.doc.revision,
        )
        .map_err(|e| map_conflict(e, layer))?;
        if after == loaded.doc.revision {
            return Ok(false);
        }
        self.edits.push(FileEdit {
            file: EditedFile::Manifest(layer),
            path: loaded.files.manifest.clone(),
            before: loaded.doc.text.clone(),
            before_revision: loaded.doc.revision.clone(),
            after_revision: after,
        });
        Ok(true)
    }

    /// Writes a checksum file if it changed.
    pub fn write_sum(&mut self, sums: &SumState) -> Result<bool> {
        if !sums.dirty {
            return Ok(false);
        }
        let text = sums.file.format();
        if sums.text.as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        let after = write_raw_if_unchanged(&sums.path, Some(text.as_bytes()), &sums.revision)
            .map_err(|e| map_conflict(e, sums.layer))?;
        self.edits.push(FileEdit {
            file: EditedFile::Sum(sums.layer),
            path: sums.path.clone(),
            before: sums.text.clone(),
            before_revision: sums.revision.clone(),
            after_revision: after,
        });
        Ok(true)
    }

    /// Restores every file written so far (best effort).
    pub fn rollback(&mut self) {
        for edit in self.edits.drain(..).rev() {
            let _ = write_raw_if_unchanged(
                &edit.path,
                edit.before.as_deref().map(str::as_bytes),
                &edit.after_revision,
            );
        }
    }

    /// Runs `body`, rolling back on error.
    pub fn run(
        mut self,
        description: impl Into<String>,
        body: impl FnOnce(&mut Txn) -> Result<()>,
    ) -> Result<EditBatch> {
        match body(&mut self) {
            Ok(()) => Ok(EditBatch {
                description: description.into(),
                edits: self.edits,
            }),
            Err(e) => {
                self.rollback();
                Err(e)
            }
        }
    }
}

/// After writing, refreshes the exclude block if the local layer changed.
pub(crate) fn after_write(ws: &Workspace, batch: &EditBatch) {
    if batch.edits.iter().any(|e| {
        matches!(
            e.file,
            EditedFile::Manifest(Layer::Local) | EditedFile::Sum(Layer::Local)
        )
    }) {
        ws.refresh_exclude();
    }
}

/// Errors unless `layer` is valid for this workspace.
pub(crate) fn require_layer(ws: &Workspace, layer: Layer) -> Result<()> {
    if layer.is_repository_scoped() && ws.root().is_none() {
        return Err(CoreError::NoRepository);
    }
    Ok(())
}

/// Errors with [`CoreError::NotInitialized`] when writing the committed
/// layer of a repository without `skill.mod`.
pub(crate) fn require_initialized(ws: &Workspace, loaded: &Loaded) -> Result<()> {
    if loaded.layer() == Layer::Repository && loaded.manifest.is_none() {
        return Err(CoreError::NotInitialized {
            root: ws.root().map(Path::to_path_buf).unwrap_or_default(),
        });
    }
    Ok(())
}
