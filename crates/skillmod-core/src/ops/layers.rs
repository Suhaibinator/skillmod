//! Moving a skill between the committed and local layers (desktop app).

use skillmod_store::Layer;

use serde::Serialize;

use super::map::find_mapping;
use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{SumState, Txn, after_write, map_names_for, merge_checked, name_available};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::move_skill`].
#[derive(Clone, Debug)]
pub struct MoveRequest {
    /// Skill name (as in the effective view).
    pub name: String,
    /// Source layer ([`Layer::Repository`] or [`Layer::Local`]).
    pub from: Layer,
    /// Target layer (the other one).
    pub to: Layer,
    /// Revision expectations for both manifests.
    pub expect: Preconditions,
}

/// Result of [`Workspace::move_skill`].
#[derive(Clone, Debug, Serialize)]
pub struct MoveOutcome {
    /// True if the repository declaration was copied into the target layer
    /// (with the source layer's version and URL, and its checksum line).
    pub declaration_copied: bool,
    /// True if the source layer's declaration was removed because nothing
    /// in that layer used it any more.
    pub declaration_removed: bool,
    /// Files written (both manifests and possibly sums).
    pub edits: EditBatch,
}

impl Workspace {
    /// Moves a mapping from one repository-scoped layer to the other,
    /// copying the repository declaration if the target layer needs one.
    /// The effective view's content is unchanged unless the target layer
    /// pins a different version, in which case the move is refused with
    /// [`crate::CoreError::InvalidRequest`].
    pub fn move_skill(&self, request: MoveRequest, task: &Task) -> Result<MoveOutcome> {
        task.check()?;
        let (from, to) = (request.from, request.to);
        if !from.is_repository_scoped() || !to.is_repository_scoped() || from == to {
            return Err(CoreError::InvalidRequest(
                "a skill moves between the repository and local layers".to_owned(),
            ));
        }
        let root = self.root().ok_or(CoreError::NoRepository)?.to_path_buf();
        let _guard = self.skillmod().lock_key(&root);
        let scope = self.repo_scope(false)?.ok_or(CoreError::NoRepository)?;
        let from_l = scope.layer(from).cloned().ok_or(CoreError::NoRepository)?;
        let to_l = scope.layer(to).cloned().ok_or(CoreError::NoRepository)?;
        from_l.check_expect(&request.expect)?;
        to_l.check_expect(&request.expect)?;
        if to == Layer::Repository && to_l.manifest.is_none() {
            return Err(CoreError::NotInitialized { root });
        }
        task.report(ProgressEvent::Phase(Phase::Reading));
        let (map, _) = find_mapping(self, &scope, &from_l, &request.name, false, task)?;
        let merged = scope.merge()?;
        let effective =
            merged
                .repos
                .get(&map.repo)
                .cloned()
                .ok_or_else(|| CoreError::UndeclaredRepo {
                    repo: map.repo.clone(),
                    layer: from,
                })?;

        let mut from_m = from_l.manifest_or_empty();
        let mut to_m = to_l.manifest_or_empty();
        from_m.remove_map(&map.repo, &map.dir);
        if let Some(existing) = to_m.repo(&map.repo)
            && existing.version != effective.decl.version
        {
            return Err(CoreError::InvalidRequest(format!(
                "the {to} layer pins {} {} but the skill uses {}; change one version first",
                map.repo, existing.version, effective.decl.version
            )));
        }
        let mut to_sums = SumState::for_layer(&to_l)?;
        let mut declaration_copied = false;
        if to == Layer::Repository && to_m.repo(&map.repo).is_none() {
            to_m.upsert_repo(skillmod_store::manifest::RepoDecl {
                pos: None,
                ..effective.decl.clone()
            });
            declaration_copied = true;
            let owner = scope
                .layer(effective.owner)
                .ok_or(CoreError::NoRepository)?;
            let owner_sums = SumState::for_layer(owner)?;
            if let Some(hash) = owner_sums.file.get(&map.repo, &effective.decl.version) {
                to_sums.record(&map.repo, &effective.decl.version, hash)?;
            }
        }
        to_m.add_map(skillmod_store::manifest::MapDecl {
            pos: None,
            ..map.clone()
        });
        to_m.remove_disable(&request.name);

        // Drop the source layer's declaration when nothing there uses it
        // any more and the target now declares the same version from the
        // same URL (a local declaration that only changes the URL still
        // decides where the skill comes from).
        let mut declaration_removed = false;
        let source_unused = !from_m.maps.iter().any(|m| m.repo == map.repo);
        let target_same = to_m.repo(&map.repo).is_some_and(|d| {
            d.version == effective.decl.version && d.source == effective.decl.source
        });
        if source_unused && target_same && from_m.repo(&map.repo).is_some() {
            let mut candidate = from_m.clone();
            candidate.repos.retain(|r| r.path != map.repo);
            if scope.merge_with(&[(from, &candidate), (to, &to_m)]).is_ok() {
                from_m = candidate;
                declaration_removed = true;
            }
        }

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let merged = scope.merge_with(&[(from, &from_m), (to, &to_m)])?;
        let (named, _) = name_available(self, &merged);
        merge_checked(&named, &merged)?;
        let from_names = map_names_for(&from_m, &named);
        let to_names = map_names_for(&to_m, &named);
        task.report(ProgressEvent::Phase(Phase::Writing));
        let edits = Txn::new().run(format!("Move {} to the {to} layer", request.name), |txn| {
            txn.write_manifest(&to_l, &to_m, to_names.as_ref())?;
            txn.write_sum(&to_sums)?;
            txn.write_manifest(&from_l, &from_m, from_names.as_ref())?;
            Ok(())
        })?;
        after_write(self, &edits);
        Ok(MoveOutcome {
            declaration_copied,
            declaration_removed,
            edits,
        })
    }
}
