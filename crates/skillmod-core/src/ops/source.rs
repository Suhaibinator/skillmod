//! Changing a repository's Git URL while keeping its identity and pinned
//! version (spec §8.8, "Change Git URL").
//!
//! The cache keys snapshots by identity and version and binds each entry to
//! one source, so a declaration can't simply be pointed at another URL: the
//! next sync would report a source-binding conflict. [`Workspace::change_url`]
//! fetches the pinned version from the new URL, proves its tree hash equals
//! the checksum recorded for that version, and only then rebinds the cache
//! entry to the new URL and rewrites the manifest. If the content differs,
//! nothing changes.
//!
//! To change the URL and the version together, use
//! [`crate::Workspace::get`] with the new `git` URL and the new version: a
//! new version has no recorded checksum to prove, so it is downloaded and
//! recorded like any new pin. `get` with a new URL and the *same* version
//! runs this operation.

use serde::Serialize;
use skillmod_store::git::GitUrl;
use skillmod_store::hash::hash_files;
use skillmod_store::manifest::RepoDecl;
use skillmod_store::{Layer, RepoPath, ResolvedVersion, TreeHash, Version, VersionQuery};

use crate::edit::{EditBatch, Preconditions};
use crate::error::{CoreError, Result};
use crate::scope::{Loaded, Scope, SumState, Txn, after_write, map_names_for, name_available};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::change_url`].
#[derive(Clone, Debug)]
pub struct ChangeUrlRequest {
    /// Repository identity (unchanged).
    pub repo: RepoPath,
    /// The layer whose declaration changes.
    pub layer: Layer,
    /// The new Git URL.
    pub git: GitUrl,
    /// Use only the new URL's existing mirror (no fetch).
    pub offline: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// What proved the new URL serves the same content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumProof {
    /// The checksum in the layer's sum file.
    SumFile,
    /// No checksum was recorded; the copy downloaded from the old URL
    /// (verified intact) supplied it. The checksum is now also recorded in
    /// the layer's sum file.
    DownloadedCopy,
}

/// What happened to the cached snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheBinding {
    /// The cached copy now belongs to the new URL (its files are
    /// unchanged).
    Rebound,
    /// Nothing was cached; the new URL's snapshot was installed.
    Installed,
    /// The cached copy was already bound to the new URL.
    Unchanged,
}

/// Result of [`Workspace::change_url`].
#[derive(Clone, Debug, Serialize)]
pub struct ChangeUrlOutcome {
    /// Repository.
    pub repo: RepoPath,
    /// The layer changed.
    pub layer: Layer,
    /// The pinned version (unchanged).
    pub version: ResolvedVersion,
    /// Previous URL, redacted.
    pub from: String,
    /// New URL, redacted.
    pub to: String,
    /// The tree hash both URLs serve.
    pub hash: TreeHash,
    /// What proved it.
    pub proof: ChecksumProof,
    /// The cache entry.
    pub cache: CacheBinding,
    /// Other layers here that still declare this repository at the same
    /// version from the old URL. Their next sync reports a source-binding
    /// conflict until they change URL too.
    pub still_on_old_url: Vec<Layer>,
    /// Files written (the manifest, and the sum file when the checksum came
    /// from the downloaded copy).
    pub edits: EditBatch,
}

impl Workspace {
    /// Rebinds a repository identity to a new Git URL in one layer, keeping
    /// its pinned version (see the module documentation). Fails with
    /// [`CoreError::UrlContentMismatch`] if the new URL serves different
    /// content for the version, and with [`CoreError::NoRecordedChecksum`]
    /// if there is nothing to compare with; in both cases nothing changes.
    /// Does not sync.
    pub fn change_url(&self, request: ChangeUrlRequest, task: &Task) -> Result<ChangeUrlOutcome> {
        task.check()?;
        crate::scope::require_layer(self, request.layer)?;
        let keys = self.mutation_key([request.layer]);
        let _guards: Vec<_> = keys.iter().map(|k| self.skillmod().lock_key(k)).collect();
        let _lease = self.cache_lease(task)?;
        let scope = self.scope_of(request.layer)?;
        let loaded = scope
            .layer(request.layer)
            .cloned()
            .ok_or(CoreError::NoRepository)?;
        loaded.check_expect(&request.expect)?;
        self.change_url_in(&scope, &loaded, &request, task)
    }

    /// [`Workspace::change_url`] with the layer already loaded and locked
    /// (shared with `get`).
    pub(crate) fn change_url_in(
        &self,
        scope: &Scope,
        loaded: &Loaded,
        request: &ChangeUrlRequest,
        task: &Task,
    ) -> Result<ChangeUrlOutcome> {
        let layer = loaded.layer();
        let repo = &request.repo;
        let new_url = &request.git;
        let mut manifest = loaded.manifest_or_empty();
        let decl = manifest
            .repo(repo)
            .cloned()
            .ok_or_else(|| CoreError::UndeclaredRepo {
                repo: repo.clone(),
                layer,
            })?;
        if &decl.source == new_url {
            return Err(CoreError::InvalidRequest(format!(
                "{repo} already uses {} in the {layer} layer",
                new_url.redacted()
            )));
        }
        let version = decl.version.clone();
        let store = self.skillmod().store();
        let cache = store.cache();

        // The checksum the new URL must reproduce.
        let mut sums = SumState::for_layer(loaded)?;
        let (expected, proof) = match sums.file.get(repo, &version) {
            Some(hash) => (hash.clone(), ChecksumProof::SumFile),
            None => {
                let entry = cache
                    .lookup(repo, &version)?
                    .filter(|e| e.source_key == decl.source.source_key())
                    .ok_or_else(|| CoreError::NoRecordedChecksum {
                        repo: repo.clone(),
                        version: version.clone(),
                        layer,
                    })?;
                cache.verify(&entry, &task.store_context())?;
                (entry.hash, ChecksumProof::DownloadedCopy)
            }
        };

        task.report(ProgressEvent::Phase(Phase::Resolving));
        let resolved = store.resolve(
            repo,
            new_url,
            &VersionQuery::Exact(version.clone()),
            request.offline,
            &task.store_context(),
        )?;
        task.report(ProgressEvent::Phase(Phase::Downloading));
        let snapshot = store.fetch_snapshot(
            repo,
            new_url,
            &resolved,
            request.offline,
            &task.store_context(),
        )?;
        task.report(ProgressEvent::Phase(Phase::Verifying));
        let actual = hash_files(&snapshot.files);
        if actual != expected {
            return Err(CoreError::UrlContentMismatch {
                repo: repo.clone(),
                version,
                url: new_url.redacted(),
                recorded: expected.to_string(),
                actual: actual.to_string(),
            });
        }

        // The rest of the view must still merge with the new declaration.
        manifest.upsert_repo(RepoDecl {
            source: new_url.clone(),
            ..decl.clone()
        });
        let merged = scope.merge_with(&[(layer, &manifest)])?;
        let (named, _) = name_available(self, &merged);
        let names = map_names_for(&manifest, &named);
        if proof == ChecksumProof::DownloadedCopy {
            sums.record(repo, &version, &actual)?;
        }
        task.check()?;

        task.report(ProgressEvent::Phase(Phase::Writing));
        let rebind = cache.rebind(&snapshot, &task.store_context())?;
        let binding = match &rebind.previous {
            None => CacheBinding::Installed,
            Some(_) if rebind.changed_binding() => CacheBinding::Rebound,
            Some(_) => CacheBinding::Unchanged,
        };
        let description = format!("Change Git URL of {repo} ({layer})");
        let edits = match Txn::new().run(description, |txn| {
            txn.write_manifest(loaded, &manifest, names.as_ref())?;
            txn.write_sum(&sums)?;
            Ok(())
        }) {
            Ok(edits) => edits,
            Err(e) => {
                let _ = cache.undo_rebind(&rebind);
                return Err(e);
            }
        };
        after_write(self, &edits);
        self.record_reachable();
        let still_on_old_url = if binding == CacheBinding::Rebound {
            self.layers_declaring(repo, &version, &decl.source, layer)
        } else {
            Vec::new()
        };
        Ok(ChangeUrlOutcome {
            repo: repo.clone(),
            layer,
            version: resolved,
            from: decl.source.redacted(),
            to: new_url.redacted(),
            hash: actual,
            proof,
            cache: binding,
            still_on_old_url,
            edits,
        })
    }

    /// Layers other than `except` whose manifests declare `repo` at
    /// `version` from (the source of) `url`.
    fn layers_declaring(
        &self,
        repo: &RepoPath,
        version: &Version,
        url: &GitUrl,
        except: Layer,
    ) -> Vec<Layer> {
        self.layers()
            .into_iter()
            .filter(|l| *l != except)
            .filter(|l| {
                self.load(*l).ok().is_some_and(|loaded| {
                    loaded
                        .manifest
                        .as_ref()
                        .and_then(|m| m.repo(repo))
                        .is_some_and(|d| {
                            &d.version == version && d.source.source_key() == url.source_key()
                        })
                })
            })
            .collect()
    }
}
