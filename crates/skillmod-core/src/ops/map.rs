//! `skillmod map <repo> <dir> [--local|--user]` and
//! `skillmod map --remove <name> [--local|--user]`.

use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath};

use serde::Serialize;
use skillmod_store::layers::NamedMap;
use skillmod_store::manifest::MapDecl;

use super::MappedSkill;
use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{
    Content, Loaded, Scope, SumState, Txn, after_write, map_names_for, mapping_name, merge_checked,
    name_available, require_initialized, require_layer,
};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::map`].
#[derive(Clone, Debug)]
pub struct MapRequest {
    /// Repository; must be declared in the view the layer belongs to (a
    /// local mapping may use a committed declaration; a user mapping needs a
    /// user declaration).
    pub repo: RepoPath,
    /// Skill directory in the repository.
    pub dir: SkillDir,
    /// Target layer.
    pub layer: Layer,
    /// Use only caches.
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Inputs to [`Workspace::unmap`].
#[derive(Clone, Debug)]
pub struct UnmapRequest {
    /// Skill name to unmap.
    pub name: String,
    /// Layer holding the mapping.
    pub layer: Layer,
    /// Use only caches (names are resolved from snapshots).
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::map`] and [`Workspace::unmap`].
#[derive(Clone, Debug, Serialize)]
pub struct MapOutcome {
    /// The mapping added or removed.
    pub skill: MappedSkill,
    /// Files written.
    pub edits: EditBatch,
}

impl Workspace {
    /// Adds a mapping after validating the directory's `SKILL.md` in the
    /// snapshot (downloading it if needed) and checking the resulting view
    /// for name collisions. Mapping in the local layer a name the committed
    /// layer disables re-enables it.
    pub fn map(&self, request: MapRequest, task: &Task) -> Result<MapOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let layer = request.layer;
        let keys = self.mutation_key([layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let _lease = self.cache_lease(task)?;
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        require_initialized(self, &loaded)?;
        let mut manifest = loaded.manifest_or_empty();
        let map = MapDecl {
            repo: request.repo.clone(),
            dir: request.dir.clone(),
            pos: None,
        };
        manifest.add_map(map.clone());

        // The repository must be declared in this layer's view.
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
        let effective =
            merged
                .repos
                .get(&request.repo)
                .cloned()
                .ok_or_else(|| CoreError::UndeclaredRepo {
                    repo: request.repo.clone(),
                    layer,
                })?;

        task.report(ProgressEvent::Phase(Phase::Downloading));
        let owner = scope
            .layer(effective.owner)
            .ok_or(CoreError::NoRepository)?;
        let mut sums = SumState::for_layer(owner)?;
        // A checksum belongs to the layer that declares the repository. A
        // mapping in another layer (a local mapping of a committed
        // declaration) only validates the snapshot: it never records a
        // checksum in that layer's sum file, so trusting the declaration
        // stays with its owner (an absent checksum still blocks a frozen
        // sync).
        let records_sum = effective.owner == layer;
        let (content, _) =
            self.ensure_content(&effective, &mut sums, false, request.offline, task)?;

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let name = mapping_name(&content, &map)?;
        if manifest.disables.iter().any(|d| d.name == name) {
            return Err(CoreError::InvalidRequest(format!(
                "the {layer} layer disables {name:?}; remove that disable before mapping it in the same layer"
            )));
        }
        let (mut named, _) = name_available(self, &merged);
        named.retain(|n| n.map.decl.repo != request.repo);
        for m in merged.maps.iter().filter(|m| m.decl.repo == request.repo) {
            named.push(NamedMap {
                name: mapping_name(&content, &m.decl)?,
                map: m.clone(),
            });
        }
        merge_checked(&named, &merged)?;
        let names = map_names_for(&manifest, &named);

        task.report(ProgressEvent::Phase(Phase::Writing));
        let edits = Txn::new().run(format!("Map {name} ({layer})"), |txn| {
            txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            if records_sum {
                txn.write_sum(&sums)?;
            }
            Ok(())
        })?;
        after_write(self, &edits);
        self.record_reachable();
        Ok(MapOutcome {
            skill: MappedSkill {
                name,
                repo: request.repo,
                dir: request.dir,
                layer,
            },
            edits,
        })
    }

    /// Removes the mapping whose skill is named `name` from the layer.
    /// [`crate::CoreError::NotMapped`] if the layer has none.
    pub fn unmap(&self, request: UnmapRequest, task: &Task) -> Result<MapOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let layer = request.layer;
        let keys = self.mutation_key([layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        let (map, _) = find_mapping(self, &scope, &loaded, &request.name, request.offline, task)?;
        let mut manifest = loaded.manifest_or_empty();
        manifest.remove_map(&map.repo, &map.dir);
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (named, _) = name_available(self, &merged);
        let names = map_names_for(&manifest, &named);
        let edits = Txn::new().run(format!("Remove {} ({layer})", request.name), |txn| {
            txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            Ok(())
        })?;
        after_write(self, &edits);
        Ok(MapOutcome {
            skill: MappedSkill {
                name: request.name,
                repo: map.repo,
                dir: map.dir,
                layer,
            },
            edits,
        })
    }
}

/// Finds the mapping in `loaded` whose skill is named `name`: by the
/// `SKILL.md` name where the content is available (downloading it unless
/// offline), else by the directory's last segment.
pub(crate) fn find_mapping(
    ws: &Workspace,
    scope: &Scope,
    loaded: &Loaded,
    name: &str,
    offline: bool,
    task: &Task,
) -> Result<(MapDecl, Option<Content>)> {
    let layer = loaded.layer();
    let not_mapped = || CoreError::NotMapped {
        name: name.to_owned(),
        layer,
    };
    let Some(manifest) = &loaded.manifest else {
        return Err(not_mapped());
    };
    let merged = scope.merge()?;
    let mut fallback = None;
    for map in &manifest.maps {
        task.check()?;
        let Some(repo) = merged.repos.get(&map.repo) else {
            continue;
        };
        let content = match ws.cached_content(repo)? {
            Some(content) => Some(content),
            None if !offline => {
                let owner = scope.layer(repo.owner).ok_or(CoreError::NoRepository)?;
                let mut sums = SumState::for_layer(owner)?;
                ws.ensure_content(repo, &mut sums, false, false, task)
                    .ok()
                    .map(|(c, _)| c)
            }
            None => None,
        };
        let resolved = content.as_ref().and_then(|c| mapping_name(c, map).ok());
        match resolved {
            Some(found) if found == name => return Ok((map.clone(), content)),
            Some(_) => {}
            None => {
                if map.dir.file_name() == Some(name) && fallback.is_none() {
                    fallback = Some((map.clone(), content));
                }
            }
        }
    }
    fallback.ok_or_else(not_mapped)
}
