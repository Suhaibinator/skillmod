//! `skillmod get <repo>@<tag|commit|latest|none> [--git URL] [--skill NAME]... [--map DIR]... [--local|--user]`

use serde::Serialize;
use skillmod_project::SkillName;
use skillmod_store::git::GitUrl;
use skillmod_store::manifest::{RemovedRepo, SkillDir};
use skillmod_store::{Layer, RepoPath, ResolvedVersion, Version, VersionQuery};

use skillmod_project::scan::{ScanLimits, scan_skills};
use skillmod_store::layers::{LayeredMap, MergedRepo, NamedMap};
use skillmod_store::manifest::{MapDecl, RepoDecl};

use super::MappedSkill;
use super::source::ChangeUrlRequest;
use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{
    SumState, Txn, after_write, map_names_for, mapping_name, merge_checked, name_available,
    require_initialized, require_layer,
};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::get`].
#[derive(Clone, Debug)]
pub struct GetRequest {
    /// Repository identity.
    pub repo: RepoPath,
    /// Version query. [`VersionQuery::None`] removes the declaration from
    /// `layer` together with that layer's mappings and replacement for it.
    pub query: VersionQuery,
    /// Git URL. Required for a repository new to the view. When omitted,
    /// the source is reused from the same layer's declaration, or (for the
    /// local layer) from the committed layer's declaration.
    pub git: Option<GitUrl>,
    /// Skills to map, selected by `SKILL.md` name from a scan of the
    /// resolved snapshot. A name found at several directories is an error
    /// asking for `dirs` instead.
    pub skills: Vec<SkillName>,
    /// Skill directories to map.
    pub dirs: Vec<SkillDir>,
    /// Target layer.
    pub layer: Layer,
    /// Use only caches.
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// What happened to the declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum RepoChange {
    /// Newly declared in the layer.
    Added,
    /// Version changed.
    Updated {
        /// Previous version.
        from: Version,
    },
    /// Same version as before.
    Unchanged,
    /// Removed (`@none`).
    Removed,
    /// Same version, new Git URL: the new URL was proven to serve the same
    /// content and the cached copy rebound to it (see
    /// [`crate::Workspace::change_url`]).
    SourceChanged {
        /// Previous URL, redacted.
        from: String,
    },
}

/// Result of [`Workspace::get`].
#[derive(Clone, Debug, Serialize)]
pub struct GetOutcome {
    /// Declaration change.
    pub change: RepoChange,
    /// The resolved version (absent for `@none`).
    pub resolved: Option<ResolvedVersion>,
    /// Mappings added.
    pub mapped: Vec<MappedSkill>,
    /// What `@none` removed.
    #[serde(skip)]
    pub removed: Option<RemovedRepo>,
    /// Files written (manifest, and the layer's sum file with the new
    /// snapshot's checksum).
    pub edits: EditBatch,
}

impl Workspace {
    /// Declares, re-pins, or removes a repository in a layer, optionally
    /// mapping skills from it.
    ///
    /// Resolves the query (network unless offline), downloads the snapshot
    /// into the cache, validates every requested mapping against it, checks
    /// that the resulting view has no name collisions, then writes the
    /// manifest and records the snapshot's checksum in the layer's sum file.
    /// Does not sync.
    pub fn get(&self, request: GetRequest, task: &Task) -> Result<GetOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let keys = self.mutation_key([request.layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let _lease = self.cache_lease(task)?;
        let layer = request.layer;
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        require_initialized(self, &loaded)?;
        let mut manifest = loaded.manifest_or_empty();
        let repo = request.repo.clone();

        if request.query == VersionQuery::None {
            if !request.skills.is_empty() || !request.dirs.is_empty() {
                return Err(CoreError::InvalidRequest(
                    "@none removes a repository; it cannot also map skills".to_owned(),
                ));
            }
            let removed = manifest.remove_repo(&repo);
            if removed.decl.is_none() && removed.maps.is_empty() && removed.replace.is_none() {
                return Err(CoreError::UndeclaredRepo { repo, layer });
            }
            // The rest of the view must still merge (e.g. a local mapping
            // may rely on this declaration).
            let merged = scope.merge_with(&[(layer, &manifest)])?;
            let (named, _) = name_available(self, &merged);
            let names = map_names_for(&manifest, &named);
            let edits = Txn::new().run(format!("Remove {repo} ({layer})"), |txn| {
                txn.write_manifest(&loaded, &manifest, names.as_ref())?;
                Ok(())
            })?;
            after_write(self, &edits);
            return Ok(GetOutcome {
                change: RepoChange::Removed,
                resolved: None,
                mapped: Vec::new(),
                removed: Some(removed),
                edits,
            });
        }

        // The Git source: explicit, else this layer's, else (local) the
        // committed layer's.
        let previous = manifest.repo(&repo).cloned();
        let source = match (&request.git, &previous) {
            (Some(url), _) => url.clone(),
            (None, Some(decl)) => decl.source.clone(),
            (None, None) => match (layer, scope.manifest(Layer::Repository)) {
                (Layer::Local, Some(committed)) => committed
                    .repo(&repo)
                    .map(|d| d.source.clone())
                    .ok_or_else(|| CoreError::GitUrlRequired { repo: repo.clone() })?,
                _ => return Err(CoreError::GitUrlRequired { repo: repo.clone() }),
            },
        };

        // A new URL for the version already pinned here: prove the content
        // is the same and rebind, instead of tripping over the cached copy's
        // source binding.
        if let (Some(url), Some(prev)) = (&request.git, &previous)
            && &prev.source != url
            && request.query == VersionQuery::Exact(prev.version.clone())
            && request.skills.is_empty()
            && request.dirs.is_empty()
        {
            let changed = self.change_url_in(
                &scope,
                &loaded,
                &ChangeUrlRequest {
                    repo: repo.clone(),
                    layer,
                    git: url.clone(),
                    offline: request.offline,
                    expect: request.expect.clone(),
                },
                task,
            )?;
            return Ok(GetOutcome {
                change: RepoChange::SourceChanged { from: changed.from },
                resolved: Some(changed.version),
                mapped: Vec::new(),
                removed: None,
                edits: changed.edits,
            });
        }

        task.report(ProgressEvent::Phase(Phase::Resolving));
        let store = self.skillmod().store();
        let resolved = store.resolve(
            &repo,
            &source,
            &request.query,
            request.offline,
            &task.store_context(),
        )?;
        let decl = RepoDecl {
            path: repo.clone(),
            version: resolved.version.clone(),
            source: source.clone(),
            pos: None,
        };

        task.report(ProgressEvent::Phase(Phase::Downloading));
        let mut sums = SumState::for_layer(&loaded)?;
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

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let mut dirs: Vec<SkillDir> = Vec::new();
        if !request.skills.is_empty() {
            let scan = scan_skills(content.root(), ScanLimits::default())?;
            for found in scan.select_by_name(&request.skills)? {
                dirs.push(SkillDir::new(&found.dir)?);
            }
        }
        for dir in &request.dirs {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }

        let change = match &previous {
            None => RepoChange::Added,
            Some(prev) if prev.version != decl.version => RepoChange::Updated {
                from: prev.version.clone(),
            },
            Some(_) => RepoChange::Unchanged,
        };
        // A layer declares a repository once, so the superseded version's
        // checksum line has no other user in this layer's sum file; drop it
        // in the same write (what `tidy` would do later).
        if let RepoChange::Updated { from } = &change
            && sums.file.remove(&repo, from)
        {
            sums.dirty = true;
        }
        manifest.upsert_repo(RepoDecl {
            pos: previous.as_ref().and_then(|p| p.pos.clone()),
            ..decl.clone()
        });
        let mut mapped = Vec::new();
        for dir in &dirs {
            let map = MapDecl {
                repo: repo.clone(),
                dir: dir.clone(),
                pos: None,
            };
            let name = mapping_name(&content, &map)?;
            manifest.add_map(map);
            mapped.push(MappedSkill {
                name,
                repo: repo.clone(),
                dir: dir.clone(),
                layer,
            });
        }
        // Every mapping of this repository in this layer must still be
        // valid in the new snapshot.
        let mut named_here: Vec<NamedMap> = Vec::new();
        for map in manifest.maps.iter().filter(|m| m.repo == repo) {
            named_here.push(NamedMap {
                name: mapping_name(&content, map)?,
                map: LayeredMap {
                    decl: map.clone(),
                    layer,
                },
            });
        }

        // The resulting view must merge and have no name collisions.
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (mut named, _) = name_available(self, &merged);
        // Names of this layer's mappings of `repo` come from the snapshot
        // just validated, whatever the view's effective version is.
        named.retain(|n| !(n.map.layer == layer && n.map.decl.repo == repo));
        named.extend(named_here.iter().cloned());
        merge_checked(&named, &merged)?;
        let names = map_names_for(&manifest, &named);

        task.report(ProgressEvent::Phase(Phase::Writing));
        let description = match &change {
            RepoChange::Added => format!("Add {repo}@{} ({layer})", decl.version),
            RepoChange::Updated { from } => {
                format!("Update {repo} {from} → {} ({layer})", decl.version)
            }
            _ => format!("Get {repo}@{} ({layer})", decl.version),
        };
        let edits = Txn::new().run(description, |txn| {
            txn.write_manifest(&loaded, &manifest, names.as_ref())?;
            txn.write_sum(&sums)?;
            Ok(())
        })?;
        after_write(self, &edits);
        self.record_reachable();
        Ok(GetOutcome {
            change,
            resolved: Some(resolved),
            mapped,
            removed: None,
            edits,
        })
    }
}
