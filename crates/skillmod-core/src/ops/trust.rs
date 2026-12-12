//! Per-source trust: which declarations have no checksum in the sum file of
//! the layer that owns them, and recording one source's checksum on
//! request (spec §9.5, "Trust and Record Checksum").
//!
//! Syncs the app starts on its own run with
//! [`crate::ops::sync::SyncRequest::frozen_committed`], so a team
//! declaration without a checksum in `skill.sum` is not downloaded and
//! trusted silently. [`Workspace::untrusted_sources`] lists every such
//! declaration; [`Workspace::trust`] records the checksum of exactly one,
//! leaving every other missing checksum missing.

use serde::Serialize;
use skillmod_project::SkillName;
use skillmod_store::layers::MergedRepo;
use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath, TreeHash, Version};

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{Scope, SumState, Txn, after_write, mapping_name, require_layer};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// A declaration whose owning layer's sum file has no checksum for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UntrustedSource {
    /// Repository identity.
    pub repo: RepoPath,
    /// Declared version.
    pub version: Version,
    /// Layer that owns the declaration (and whose sum file lacks the
    /// checksum). [`Layer::Repository`] means `skill.sum`, the team's file.
    pub owner: Layer,
    /// The declaration's Git URL, redacted.
    pub url: String,
    /// The tree hash of a copy already downloaded from the same URL, if
    /// any: what [`Workspace::trust`] would record without downloading.
    pub downloaded: Option<TreeHash>,
    /// Directories of this repository mapped in the view.
    pub mapped: Vec<SkillDir>,
    /// Names of the mapped skills: the `SKILL.md` name when the copy is
    /// downloaded, else the directory's last component.
    pub skills: Vec<String>,
}

/// Inputs to [`Workspace::trust`].
#[derive(Clone, Debug)]
pub struct TrustRequest {
    /// Repository whose checksum to record.
    pub repo: RepoPath,
    /// The layer that declares it; the checksum goes into this layer's sum
    /// file.
    pub layer: Layer,
    /// Use only caches.
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::trust`].
#[derive(Clone, Debug, Serialize)]
pub struct TrustOutcome {
    /// Repository.
    pub repo: RepoPath,
    /// Declared version.
    pub version: Version,
    /// The checksum now recorded.
    pub hash: TreeHash,
    /// True if the snapshot was downloaded during this call.
    pub downloaded: bool,
    /// False if the sum file already had the checksum (nothing written).
    pub recorded: bool,
    /// The sum file write (empty when nothing was recorded).
    pub edits: EditBatch,
}

impl Workspace {
    /// Every declaration in the repository view and the user layer whose
    /// owning layer's sum file has no checksum for its declared version,
    /// repository view first. Declarations replaced by a local folder need
    /// no checksum and are not listed. A view whose manifest can't be read
    /// is skipped (its parse errors are reported by
    /// [`Workspace::snapshot`]). Offline and read-only.
    pub fn untrusted_sources(&self) -> Result<Vec<UntrustedSource>> {
        let mut out = Vec::new();
        let scopes = [
            self.repo_scope(false).ok().flatten(),
            self.user_scope().ok(),
        ];
        for scope in scopes.into_iter().flatten() {
            self.untrusted_in(&scope, &mut out)?;
        }
        Ok(out)
    }

    fn untrusted_in(&self, scope: &Scope, out: &mut Vec<UntrustedSource>) -> Result<()> {
        let Ok(merged) = scope.merge() else {
            return Ok(());
        };
        for (path, repo) in &merged.repos {
            if repo.replace.is_some() {
                continue;
            }
            let Some(loaded) = scope.layer(repo.owner) else {
                continue;
            };
            let sums = SumState::for_layer(loaded)?;
            if sums.file.get(path, &repo.decl.version).is_some() {
                continue;
            }
            let content = self.cached_content(repo)?;
            let mut mapped = Vec::new();
            let mut skills = Vec::new();
            for map in merged.maps.iter().filter(|m| &m.decl.repo == path) {
                mapped.push(map.decl.dir.clone());
                let name = content
                    .as_ref()
                    .and_then(|c| mapping_name(c, &map.decl).ok())
                    .or_else(|| {
                        map.decl
                            .dir
                            .file_name()
                            .filter(|n| SkillName::new(n).is_ok())
                            .map(str::to_owned)
                    });
                skills.extend(name);
            }
            out.push(UntrustedSource {
                repo: path.clone(),
                version: repo.decl.version.clone(),
                owner: repo.owner,
                url: repo.decl.source.redacted(),
                downloaded: match content {
                    Some(crate::scope::Content::Cache(entry)) => Some(entry.hash),
                    _ => None,
                },
                mapped,
                skills,
            });
        }
        Ok(())
    }

    /// Records the checksum of one declaration in its layer's sum file:
    /// downloads the declared version (unless a copy from the same URL is
    /// already cached and intact) and records its tree hash. Every other
    /// missing checksum stays missing. Does nothing if the checksum is
    /// already recorded; a recorded checksum is never replaced. Does not
    /// sync.
    pub fn trust(&self, request: TrustRequest, task: &Task) -> Result<TrustOutcome> {
        task.check()?;
        require_layer(self, request.layer)?;
        let keys = self.mutation_key([request.layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let _lease = self.cache_lease(task)?;
        let layer = request.layer;
        let scope = self.scope_of(layer)?;
        let loaded = scope.layer(layer).cloned().ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        let decl = loaded
            .manifest
            .as_ref()
            .and_then(|m| m.repo(&request.repo))
            .cloned()
            .ok_or_else(|| CoreError::UndeclaredRepo {
                repo: request.repo.clone(),
                layer,
            })?;
        let mut sums = SumState::for_layer(&loaded)?;
        if let Some(hash) = sums.file.get(&decl.path, &decl.version) {
            return Ok(TrustOutcome {
                repo: decl.path.clone(),
                version: decl.version.clone(),
                hash: hash.clone(),
                downloaded: false,
                recorded: false,
                edits: EditBatch::default(),
            });
        }
        task.report(ProgressEvent::Phase(Phase::Downloading));
        let (content, source) = self.ensure_content(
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
        let crate::scope::Content::Cache(entry) = content else {
            return Err(CoreError::InvalidRequest(format!(
                "{} has no downloadable content to trust",
                decl.path
            )));
        };
        task.report(ProgressEvent::Phase(Phase::Writing));
        let description = format!(
            "Trust {} {} ({})",
            decl.path,
            decl.version,
            layer.sum_file_name()
        );
        let edits = Txn::new().run(description, |txn| {
            txn.write_sum(&sums)?;
            Ok(())
        })?;
        after_write(self, &edits);
        self.record_reachable();
        let downloaded = matches!(
            source,
            crate::ops::sync::ContentSource::Cache {
                downloaded: true,
                ..
            }
        );
        Ok(TrustOutcome {
            repo: decl.path.clone(),
            version: decl.version.clone(),
            hash: entry.hash,
            downloaded,
            recorded: !edits.is_empty(),
            edits,
        })
    }
}
