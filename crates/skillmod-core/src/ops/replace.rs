//! `skillmod replace <repo> => local <dir> [--local|--user]` and
//! `skillmod replace --remove <repo> [--local|--user]`.

use std::path::PathBuf;

use skillmod_store::{Layer, RepoPath};

use serde::Serialize;
use skillmod_store::layers::resolve_replacement_dir;
use skillmod_store::manifest::ReplaceDecl;

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{
    Content, Txn, after_write, map_names_for, mapping_name, name_available, require_initialized,
    require_layer,
};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::replace`].
#[derive(Clone, Debug)]
pub struct ReplaceRequest {
    /// Repository to redirect; must be declared in the view.
    pub repo: RepoPath,
    /// Working tree. Stored as given; a relative path is interpreted
    /// relative to the manifest's directory (front ends convert paths typed
    /// relative to the current directory before calling).
    pub dir: PathBuf,
    /// Target layer.
    pub layer: Layer,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Inputs to [`Workspace::unreplace`].
#[derive(Clone, Debug)]
pub struct UnreplaceRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Layer holding the replacement.
    pub layer: Layer,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::replace`] and [`Workspace::unreplace`].
#[derive(Clone, Debug, Serialize)]
pub struct ReplaceOutcome {
    /// False if nothing changed.
    pub changed: bool,
    /// Resolved absolute working-tree directory (for `replace`).
    pub resolved_dir: Option<PathBuf>,
    /// Files written.
    pub edits: EditBatch,
}

impl Workspace {
    /// Converts a directory typed relative to `cwd` into the form stored in
    /// `layer`'s manifest: relative to the repository root for the
    /// repository and local layers (so a committed path works on every
    /// clone), absolute for the user layer.
    pub fn replacement_dir_for(
        &self,
        layer: Layer,
        typed: &std::path::Path,
        cwd: &std::path::Path,
    ) -> PathBuf {
        let absolute = crate::util::clean_absolute(&cwd.join(typed));
        match (layer, self.root()) {
            (Layer::Repository | Layer::Local, Some(root)) => {
                let absolute = crate::util::canonical_or_clean(&absolute);
                crate::util::relative_to(&absolute, root)
                    .map(|rel| PathBuf::from(crate::util::to_slash(&rel)))
                    .unwrap_or(absolute)
            }
            _ => absolute,
        }
    }

    /// Adds or changes a local replacement. Every mapping of the repository
    /// in the view is validated against the working tree (same mapping and
    /// skill validation as snapshots; no checksums) before writing.
    pub fn replace(&self, request: ReplaceRequest, task: &Task) -> Result<ReplaceOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let layer = request.layer;
        let keys = self.mutation_key([layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        require_initialized(self, &loaded)?;
        let local_dir = request.dir.to_string_lossy().into_owned();
        if local_dir.trim().is_empty() {
            return Err(CoreError::InvalidRequest(
                "replacement directory is empty".to_owned(),
            ));
        }
        let decl = ReplaceDecl {
            repo: request.repo.clone(),
            local_dir,
            pos: None,
        };
        let resolved = resolve_replacement_dir(&decl, loaded.files.base_dir());
        if !resolved.is_dir() {
            return Err(CoreError::InvalidRequest(format!(
                "replacement directory {} does not exist",
                resolved.display()
            )));
        }
        let mut manifest = loaded.manifest_or_empty();
        let previous = manifest.replacement(&request.repo).cloned();
        manifest.upsert_replace(ReplaceDecl {
            pos: previous.as_ref().and_then(|p| p.pos.clone()),
            ..decl
        });
        let merged = scope
            .merge_with(&[(layer, &manifest)])
            .map_err(|e| match e {
                CoreError::Store(skillmod_store::StoreError::Manifest(_)) => {
                    CoreError::UndeclaredRepo {
                        repo: request.repo.clone(),
                        layer,
                    }
                }
                other => other,
            })?;

        task.report(ProgressEvent::Phase(Phase::Verifying));
        // Validate against the effective replacement (a higher layer's
        // replacement may still win).
        let effective = merged
            .repos
            .get(&request.repo)
            .and_then(|r| r.replace.as_ref())
            .map(|r| r.dir.clone())
            .unwrap_or_else(|| resolved.clone());
        let content = Content::Replacement(effective);
        for map in merged.maps.iter().filter(|m| m.decl.repo == request.repo) {
            mapping_name(&content, &map.decl)?;
        }
        let (named, _) = name_available(self, &merged);
        crate::scope::merge_checked(&named, &merged)?;
        let names = map_names_for(&manifest, &named);
        let edits = Txn::new().run(format!("Replace {} ({layer})", request.repo), |txn| {
            txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            Ok(())
        })?;
        after_write(self, &edits);
        Ok(ReplaceOutcome {
            changed: !edits.is_empty(),
            resolved_dir: Some(resolved),
            edits,
        })
    }

    /// Removes a replacement.
    pub fn unreplace(&self, request: UnreplaceRequest, task: &Task) -> Result<ReplaceOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let layer = request.layer;
        let keys = self.mutation_key([layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        let mut manifest = loaded.manifest_or_empty();
        if manifest.remove_replace(&request.repo).is_none() {
            return Ok(ReplaceOutcome {
                changed: false,
                resolved_dir: None,
                edits: EditBatch::default(),
            });
        }
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (named, _) = name_available(self, &merged);
        let names = map_names_for(&manifest, &named);
        let edits = Txn::new().run(
            format!("Remove replacement of {} ({layer})", request.repo),
            |txn| {
                txn.write_manifest(&loaded, &manifest, names.as_ref())?;
                Ok(())
            },
        )?;
        after_write(self, &edits);
        Ok(ReplaceOutcome {
            changed: !edits.is_empty(),
            resolved_dir: None,
            edits,
        })
    }
}
