//! `skillmod disable <name> [--local]`, and its inverse for the app.

use skillmod_store::Layer;

use serde::Serialize;
use skillmod_store::manifest::validate::is_valid_skill_name;

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{Txn, after_write, map_names_for, name_available, require_initialized};
use crate::task::Task;
use crate::workspace::Workspace;

/// Inputs to [`Workspace::disable`] and [`Workspace::enable`].
#[derive(Clone, Debug)]
pub struct DisableRequest {
    /// Skill name (Agent Skills name syntax).
    pub name: String,
    /// [`Layer::Repository`] or [`Layer::Local`]. The user layer is
    /// rejected: it has nothing beneath it, and a repository cannot disable
    /// a user skill.
    pub layer: Layer,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::disable`] and [`Workspace::enable`].
#[derive(Clone, Debug, Serialize)]
pub struct DisableOutcome {
    /// False if the manifest already had the requested state.
    pub changed: bool,
    /// Files written.
    pub edits: EditBatch,
}

impl Workspace {
    /// Adds `disable <name>`. In the local layer this is "disable a
    /// committed skill for myself".
    ///
    /// A layer cannot both map and disable a name: if the same layer maps a
    /// skill with this name, this fails with
    /// [`crate::CoreError::InvalidRequest`] (use [`Workspace::unmap`]).
    pub fn disable(&self, request: DisableRequest, task: &Task) -> Result<DisableOutcome> {
        self.edit_disable(request, true, task)
    }

    /// Removes `disable <name>` (no CLI command; the app's toggle).
    pub fn enable(&self, request: DisableRequest, task: &Task) -> Result<DisableOutcome> {
        self.edit_disable(request, false, task)
    }

    fn edit_disable(
        &self,
        request: DisableRequest,
        add: bool,
        task: &Task,
    ) -> Result<DisableOutcome> {
        task.check()?;
        let layer = request.layer;
        if layer == Layer::User {
            return Err(CoreError::InvalidRequest(
                "disable applies to the repository and local layers; the user layer has nothing beneath it, and a repository cannot disable a user skill".to_owned(),
            ));
        }
        if !is_valid_skill_name(&request.name) {
            return Err(CoreError::InvalidRequest(format!(
                "{:?} is not a valid skill name (1-64 characters of a-z, 0-9 and -, no leading, trailing or doubled -)",
                request.name
            )));
        }
        let root = self.root().ok_or(CoreError::NoRepository)?.to_path_buf();
        let _guard = self.skillmod().lock_key(&root);
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        if add {
            require_initialized(self, &loaded)?;
        }
        let mut manifest = loaded.manifest_or_empty();
        let changed = if add {
            manifest.add_disable(&request.name)
        } else {
            manifest.remove_disable(&request.name)
        };
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (named, _) = name_available(self, &merged);
        if add
            && let Some(own) = named
                .iter()
                .find(|n| n.map.layer == layer && n.name == request.name)
        {
            return Err(CoreError::InvalidRequest(format!(
                "the {layer} layer maps {} itself ({} {}); remove that mapping instead (skillmod map --remove {})",
                request.name, own.map.decl.repo, own.map.decl.dir, request.name
            )));
        }
        if !changed {
            return Ok(DisableOutcome {
                changed: false,
                edits: EditBatch::default(),
            });
        }
        let names = map_names_for(&manifest, &named);
        let verb = if add { "Disable" } else { "Enable" };
        let edits = Txn::new().run(format!("{verb} {} ({layer})", request.name), |txn| {
            txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            Ok(())
        })?;
        after_write(self, &edits);
        Ok(DisableOutcome { changed, edits })
    }
}
