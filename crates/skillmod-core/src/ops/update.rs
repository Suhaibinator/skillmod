//! `skillmod update [repo ...] [--dry-run]`.

use serde::Serialize;
use skillmod_store::manifest::Manifest;
use skillmod_store::{Layer, RepoPath, StoreError, Version};

use std::collections::BTreeMap;

use skillmod_store::layers::MergedRepo;
use skillmod_store::version::select_update;

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{
    Content, Loaded, Scope, SumState, Txn, after_write, map_names_for, mapping_name,
    name_available, require_layer,
};
use crate::status::SourceFailure;
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::update`].
#[derive(Clone, Debug, Default)]
pub struct UpdateRequest {
    /// Repositories to update; empty means every declaration in scope.
    pub repos: Vec<RepoPath>,
    /// Layers to update. Empty means: in a repository, the repository and
    /// local layers; in a user-only workspace, the user layer. Each
    /// declaration is updated in the layer that declares it.
    pub layers: Vec<Layer>,
    /// Compute changes without writing.
    pub dry_run: bool,
    /// Use only cached mirrors.
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// One version change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VersionChange {
    /// Repository.
    pub repo: RepoPath,
    /// Layer of the declaration.
    pub layer: Layer,
    /// Old version.
    pub from: Version,
    /// New version.
    pub to: Version,
}

/// Result of [`Workspace::update`].
#[derive(Clone, Debug, Serialize)]
pub struct UpdateOutcome {
    /// Changes (applied unless dry run).
    pub changes: Vec<VersionChange>,
    /// Repositories already at the newest qualifying version.
    pub current: Vec<RepoPath>,
    /// Dry run only: repositories whose versions couldn't be listed
    /// (offline, sign-in, not found, ...). The others are still checked;
    /// without `dry_run`, the first such failure fails the update.
    pub failed: Vec<SourceFailure>,
    /// Files written (empty for dry run).
    pub edits: EditBatch,
}

/// Per scope: the edited layers (with their new manifests and sums) and
/// the new snapshots' content.
type ScopePlan = (
    Scope,
    Vec<(Loaded, Manifest, SumState)>,
    BTreeMap<RepoPath, Content>,
);

impl Workspace {
    /// Advances pins per [`skillmod_store::version::select_update`]:
    /// semantic pins within their major; commit and non-semantic-tag pins to
    /// the highest stable tag. Validates every mapping of an updated
    /// repository against the new snapshot (downloading it and recording its
    /// checksum) before writing. Naming a repository not declared in scope
    /// is an error.
    pub fn update(&self, request: UpdateRequest, task: &Task) -> Result<UpdateOutcome> {
        task.check()?;
        let layers: Vec<Layer> = if request.layers.is_empty() {
            if self.root().is_some() {
                vec![Layer::Repository, Layer::Local]
            } else {
                vec![Layer::User]
            }
        } else {
            let mut layers = request.layers.clone();
            layers.sort();
            layers.dedup();
            layers
        };
        for layer in &layers {
            require_layer(self, *layer)?;
        }
        let keys = self.mutation_key(layers.iter().copied());
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let _lease = self.cache_lease(task)?;

        let mut scopes: Vec<Scope> = Vec::new();
        if layers.iter().any(|l| l.is_repository_scoped()) {
            scopes.push(self.repo_scope(false)?.ok_or(CoreError::NoRepository)?);
        }
        if layers.contains(&Layer::User) {
            scopes.push(self.user_scope()?);
        }

        let store = self.skillmod().store();
        let mut versions_by_source: BTreeMap<String, Vec<Version>> = BTreeMap::new();
        let mut changes = Vec::new();
        let mut current = Vec::new();
        let mut failed: Vec<SourceFailure> = Vec::new();
        let mut found: Vec<RepoPath> = Vec::new();
        // Per scope: new manifests by layer, sums by layer, new contents.
        let mut plans: Vec<ScopePlan> = Vec::new();

        for scope in scopes {
            let mut edited = Vec::new();
            let mut new_contents: BTreeMap<RepoPath, Content> = BTreeMap::new();
            for loaded in scope.layers.iter().filter(|l| layers.contains(&l.layer())) {
                loaded.check_expect(&request.expect)?;
                let Some(original) = &loaded.manifest else {
                    continue;
                };
                let layer = loaded.layer();
                let mut manifest = original.clone();
                let mut sums = SumState::for_layer(loaded)?;
                for decl in manifest.repos.iter_mut() {
                    if !request.repos.is_empty() && !request.repos.contains(&decl.path) {
                        continue;
                    }
                    found.push(decl.path.clone());
                    task.check()?;
                    task.report(ProgressEvent::Phase(Phase::Resolving));
                    let key = decl.source.source_key();
                    if !versions_by_source.contains_key(&key) {
                        let listed = match store.list_versions(
                            &decl.source,
                            request.offline,
                            &task.store_context(),
                        ) {
                            Ok(listed) => listed,
                            // A check for updates reports each source that
                            // can't be listed and goes on with the others.
                            Err(e) if request.dry_run && !matches!(e, StoreError::Cancelled) => {
                                failed.push(SourceFailure {
                                    repo: decl.path.clone(),
                                    version: decl.version.clone(),
                                    owner: layer,
                                    error: CoreError::from(e).report(),
                                });
                                continue;
                            }
                            Err(e) => return Err(e.into()),
                        };
                        versions_by_source
                            .insert(key.clone(), listed.into_iter().map(|v| v.version).collect());
                    }
                    let available = &versions_by_source[&key];
                    let Some(next) = select_update(&decl.version, available).cloned() else {
                        current.push(decl.path.clone());
                        continue;
                    };
                    let from = std::mem::replace(&mut decl.version, next.clone());
                    changes.push(VersionChange {
                        repo: decl.path.clone(),
                        layer,
                        from: from.clone(),
                        to: next,
                    });
                    if request.dry_run {
                        continue;
                    }
                    // As in `get`: a layer declares a repository once, so the
                    // superseded version's checksum line has no other user in
                    // this layer's sum file; drop it in the same write.
                    if sums.file.remove(&decl.path, &from) {
                        sums.dirty = true;
                    }
                    task.report(ProgressEvent::Phase(Phase::Downloading));
                    let (content, _) = self.ensure_content(
                        &MergedRepo {
                            decl: decl.clone(),
                            owner: layer,
                            replace: None,
                        },
                        &mut sums,
                        false,
                        request.offline,
                        task,
                    )?;
                    new_contents.insert(decl.path.clone(), content);
                }
                edited.push((loaded.clone(), manifest, sums));
            }
            plans.push((scope, edited, new_contents));
        }

        for repo in &request.repos {
            if !found.contains(repo) {
                return Err(CoreError::UndeclaredRepo {
                    repo: repo.clone(),
                    layer: layers[0],
                });
            }
        }
        current.sort();
        current.dedup();
        if request.dry_run || changes.is_empty() {
            return Ok(UpdateOutcome {
                changes,
                current,
                failed,
                edits: EditBatch::default(),
            });
        }

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let mut writes = Vec::new();
        for (scope, edited, new_contents) in &plans {
            let replaced: Vec<(Layer, &Manifest)> =
                edited.iter().map(|(l, m, _)| (l.layer(), m)).collect();
            let merged = scope.merge_with(&replaced)?;
            // Every mapping served by an updated snapshot must still be valid.
            for map in &merged.maps {
                let Some(repo) = merged.repos.get(&map.decl.repo) else {
                    continue;
                };
                if repo.replace.is_some() {
                    continue;
                }
                if let Some(content) = new_contents.get(&map.decl.repo)
                    && edited.iter().any(|(l, m, _)| {
                        l.layer() == repo.owner
                            && m.repo(&map.decl.repo).map(|d| &d.version)
                                == Some(&repo.decl.version)
                    })
                {
                    mapping_name(content, &map.decl)?;
                }
            }
            let (named, _) = name_available(self, &merged);
            crate::scope::merge_checked(&named, &merged)?;
            for (loaded, manifest, sums) in edited {
                let names = map_names_for(manifest, &named);
                writes.push((loaded.clone(), manifest.clone(), names, sums.clone()));
            }
        }

        task.report(ProgressEvent::Phase(Phase::Writing));
        let description = if changes.len() == 1 {
            format!("Update {} to {}", changes[0].repo, changes[0].to)
        } else {
            format!("Update {} repositories", changes.len())
        };
        let edits = Txn::new().run(description, |txn| {
            for (loaded, manifest, names, sums) in &writes {
                txn.write_manifest(loaded, manifest, names.as_ref())?;
                txn.write_sum(sums)?;
            }
            Ok(())
        })?;
        after_write(self, &edits);
        self.record_reachable();
        Ok(UpdateOutcome {
            changes,
            current,
            failed,
            edits,
        })
    }
}
