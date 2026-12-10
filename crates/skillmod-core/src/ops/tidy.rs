//! `skillmod tidy [--local|--user]`.

use skillmod_store::{Layer, RepoPath};

use serde::Serialize;

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{SumState, Txn, after_write, map_names_for, name_available, require_layer};
use crate::task::Task;
use crate::workspace::Workspace;

/// Inputs to [`Workspace::tidy`].
#[derive(Clone, Debug)]
pub struct TidyRequest {
    /// Layer to tidy.
    pub layer: Layer,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::tidy`].
#[derive(Clone, Debug, Serialize)]
pub struct TidyOutcome {
    /// Declarations removed.
    pub removed_repos: Vec<RepoPath>,
    /// Replacements removed with them.
    pub removed_replaces: Vec<RepoPath>,
    /// Sum lines removed (entries not matching a remaining declaration).
    pub removed_sums: usize,
    /// Files written.
    pub edits: EditBatch,
}

impl Workspace {
    /// Removes declarations in `layer` that no mapping in the same view
    /// references (for the repository and local layers, the merged
    /// repository view; for the user layer, the user view), their
    /// replacements, and sum lines for versions no longer declared in that
    /// layer. Offline; no names need resolving.
    pub fn tidy(&self, request: TidyRequest, task: &Task) -> Result<TidyOutcome> {
        task.check()?;
        let layer = request.layer;
        require_layer(self, layer)?;
        let keys = self.mutation_key([layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        // Read the sum file first: a malformed one fails before anything
        // is written.
        let mut sums = SumState::for_layer(&loaded)?;
        let mut manifest = loaded.manifest_or_empty();
        let referenced: Vec<RepoPath> = scope
            .layers
            .iter()
            .filter_map(|l| l.manifest.as_ref())
            .flat_map(|m| m.maps.iter().map(|map| map.repo.clone()))
            .collect();
        let mut removed_repos = Vec::new();
        let mut removed_replaces = Vec::new();
        let unused: Vec<RepoPath> = manifest
            .repos
            .iter()
            .filter(|r| !referenced.contains(&r.path))
            .map(|r| r.path.clone())
            .collect();
        for repo in unused {
            let removed = manifest.remove_repo(&repo);
            if removed.replace.is_some() {
                removed_replaces.push(repo.clone());
            }
            removed_repos.push(repo);
        }
        let declared: Vec<(RepoPath, skillmod_store::Version)> = manifest
            .repos
            .iter()
            .map(|r| (r.path.clone(), r.version.clone()))
            .collect();
        let removed_sums = sums.file.retain(|e| {
            declared
                .iter()
                .any(|(p, v)| *p == e.repo && *v == e.version)
        });
        sums.dirty = removed_sums > 0;
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (named, _) = name_available(self, &merged);
        let names = map_names_for(&manifest, &named);
        let edits = Txn::new().run(format!("Tidy ({layer})"), |txn| {
            if !removed_repos.is_empty() {
                txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            }
            txn.write_sum(&sums)?;
            Ok(())
        })?;
        after_write(self, &edits);
        Ok(TidyOutcome {
            removed_repos,
            removed_replaces,
            removed_sums,
            edits,
        })
    }
}
