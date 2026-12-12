//! `skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME]... [--json]`
//! and `skillmod download [--repo-only] [--frozen] [--offline]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use skillmod_project::projection::{
    LinkRequest, ProjectionPlan, ProjectionScope, ReconcileReport, ScopeKind, plan_projection,
};
use skillmod_project::{AgentId, AgentSpec, SkillName};
use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath, Timestamp, TreeHash, Version};

use skillmod_store::layers::NamedMap;

use crate::error::{CoreError, ErrorKind, ErrorReport, Result};
use crate::scope::{Content, Scope, SumState, Txn, merge_checked};
use crate::status::{SourceFailure, SyncStatus};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs shared by sync and download.
#[derive(Clone, Debug, Default)]
pub struct SyncRequest {
    /// Read only the committed layer: skip `skill.local.mod` and the user
    /// layer.
    pub repo_only: bool,
    /// Refuse remote content whose checksum is missing from the owning
    /// layer's sum file; never write sum files.
    pub frozen: bool,
    /// Use only the snapshot and VCS caches.
    pub offline: bool,
    /// Override the enabled agents for this call (`--agent`).
    pub agents: Option<Vec<AgentId>>,
    /// Skip the user scope (the app syncs the user layer separately).
    pub skip_user: bool,
    /// Like `frozen`, but only for declarations the committed layer owns:
    /// their checksums must already be in `skill.sum`, and `skill.sum` is
    /// never written. Local and user declarations still record missing
    /// checksums in their own (uncommitted) sum files. This is the mode for
    /// syncs the app starts on its own (spec §9.5); a missing team checksum
    /// is then approved per source with [`crate::Workspace::trust`].
    pub frozen_committed: bool,
    /// Keep going when one declared repository fails (network, sign-in,
    /// offline cache miss, missing or mismatched checksum, source binding,
    /// invalid mapped skill): the other repositories are downloaded and
    /// their skills placed, and the failure is reported for that repository
    /// in [`ScopeSync::repos`]. Links an earlier sync made for the failing
    /// repository's skills are left in place (agents keep what they had)
    /// and listed in [`RepoFailure::kept`]. A scope with failed repositories
    /// is recorded as [`SyncStatus::PartlyFailed`].
    ///
    /// When false, the first failing repository fails the whole scope.
    pub isolate_sources: bool,
}

/// Where a repository's content came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentSource {
    /// The read-only snapshot cache.
    Cache {
        /// Pinned version.
        version: Version,
        /// Tree hash.
        hash: TreeHash,
        /// Downloaded during this call.
        downloaded: bool,
        /// Checksum recorded during this call.
        checksum_added: bool,
        /// The cached copy came from another URL and was moved to the
        /// declared one during this call, after the declared URL was
        /// proven to serve the same tree.
        rebound: bool,
    },
    /// A local replacement working tree.
    Replacement {
        /// The working tree.
        dir: PathBuf,
    },
}

/// One repository of a synced scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SyncedRepo {
    /// Identity.
    pub repo: RepoPath,
    /// Layer owning the declaration.
    pub owner: Layer,
    /// Declared version (also for a repository replaced by a local folder).
    pub version: Version,
    /// What happened to it.
    pub outcome: RepoOutcome,
}

impl SyncedRepo {
    /// The content source, if the repository synced.
    pub fn source(&self) -> Option<&ContentSource> {
        match &self.outcome {
            RepoOutcome::Ok { source } => Some(source),
            _ => None,
        }
    }
}

/// The result for one declared repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RepoOutcome {
    /// Content available and its skills placed.
    Ok {
        /// Where the content came from.
        source: ContentSource,
    },
    /// The source could not be reached: no connection, the host did not
    /// answer, or offline mode without a cached copy
    /// ([`ErrorKind::Offline`], or a retryable [`ErrorKind::Network`]).
    Offline {
        /// Details.
        failure: RepoFailure,
    },
    /// Any other failure; `failure.error.kind` says which
    /// ([`ErrorKind::Auth`], [`ErrorKind::Checksum`], [`ErrorKind::NotFound`],
    /// [`ErrorKind::InvalidSkill`], ...).
    Failed {
        /// Details.
        failure: RepoFailure,
    },
}

impl RepoOutcome {
    fn from_failure(failure: RepoFailure) -> Self {
        let kind = failure.error.kind;
        if kind == ErrorKind::Offline || (kind == ErrorKind::Network && failure.error.retryable) {
            RepoOutcome::Offline { failure }
        } else {
            RepoOutcome::Failed { failure }
        }
    }

    /// True for [`RepoOutcome::Ok`].
    pub fn is_ok(&self) -> bool {
        matches!(self, RepoOutcome::Ok { .. })
    }

    /// The failure, if any.
    pub fn failure(&self) -> Option<&RepoFailure> {
        match self {
            RepoOutcome::Ok { .. } => None,
            RepoOutcome::Offline { failure } | RepoOutcome::Failed { failure } => Some(failure),
        }
    }
}

/// Why one repository's skills were not placed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepoFailure {
    /// The error.
    pub error: ErrorReport,
    /// Directories of this repository mapped in the scope (their skills
    /// were not placed from the declared version).
    pub mapped: Vec<SkillDir>,
    /// Names whose links from an earlier sync were left in place, still
    /// pointing at what they pointed at before.
    pub kept: Vec<String>,
}

/// Whether a sync could reach the network, as far as its results show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Connectivity {
    /// Something was fetched from a source during this sync.
    Online,
    /// Nothing was downloaded, and at least one source could not be reached
    /// (see [`RepoOutcome::Offline`]).
    Offline,
    /// Nothing needed the network (everything was cached or local).
    Unknown,
}

/// One projected skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SyncedSkill {
    /// Name.
    pub name: String,
    /// Layer of the effective mapping.
    pub layer: Layer,
    /// Repository.
    pub repo: RepoPath,
    /// Directory in the repository.
    pub dir: SkillDir,
    /// Link target.
    pub target: PathBuf,
}

/// The result of syncing one scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeSync {
    /// Repository or user.
    pub scope: ScopeKind,
    /// Every declared repository (mapped or not).
    pub repos: Vec<SyncedRepo>,
    /// Projected skills (empty for download).
    pub skills: Vec<SyncedSkill>,
    /// Chosen projection directories (absent for download).
    pub plan: Option<ProjectionPlan>,
    /// Link changes (absent for download).
    pub links: Option<ReconcileReport>,
    /// Sum files written.
    pub sums_written: Vec<PathBuf>,
    /// Non-fatal warnings (inert disables, exclude failures, ...).
    pub warnings: Vec<String>,
}

impl ScopeSync {
    /// Repositories that failed (only with
    /// [`SyncRequest::isolate_sources`]; otherwise a failure fails the
    /// scope).
    pub fn failed_repos(&self) -> impl Iterator<Item = &SyncedRepo> {
        self.repos.iter().filter(|r| !r.outcome.is_ok())
    }

    /// True if some repositories failed and the rest were placed.
    pub fn is_partial(&self) -> bool {
        self.failed_repos().next().is_some()
    }
}

/// Result of [`Workspace::sync`] / [`Workspace::download`]. Each scope
/// succeeds or fails independently; a failed scope leaves manifests as
/// they were and is recorded as unsynced. With
/// [`SyncRequest::isolate_sources`], a scope can also succeed partly: see
/// [`ScopeSync::failed_repos`].
#[derive(Clone, Debug, Serialize)]
pub struct SyncOutcome {
    /// The repository scope (absent in a user-only workspace).
    pub repository: Option<Result<ScopeSync, ErrorReport>>,
    /// The user scope (absent with `repo_only` or `skip_user`).
    pub user: Option<Result<ScopeSync, ErrorReport>>,
}

impl SyncOutcome {
    /// True if every attempted scope succeeded and no repository failed.
    pub fn is_success(&self) -> bool {
        self.scopes()
            .all(|r| r.as_ref().is_ok_and(|s| !s.is_partial()))
    }

    fn scopes(&self) -> impl Iterator<Item = &Result<ScopeSync, ErrorReport>> {
        self.repository.iter().chain(self.user.iter())
    }

    /// Every failed repository of every scope.
    pub fn failed_repos(&self) -> impl Iterator<Item = &SyncedRepo> {
        self.scopes()
            .filter_map(|r| r.as_ref().ok())
            .flat_map(ScopeSync::failed_repos)
    }

    /// Whether the network was reachable, as far as this sync shows (for
    /// the app's offline banner).
    pub fn connectivity(&self) -> Connectivity {
        let downloaded = self.scopes().filter_map(|r| r.as_ref().ok()).any(|s| {
            s.repos.iter().any(|r| {
                matches!(
                    r.source(),
                    Some(
                        ContentSource::Cache {
                            downloaded: true,
                            ..
                        } | ContentSource::Cache { rebound: true, .. }
                    )
                )
            })
        });
        if downloaded {
            return Connectivity::Online;
        }
        let unreachable = self
            .failed_repos()
            .any(|r| matches!(r.outcome, RepoOutcome::Offline { .. }))
            || self.scopes().filter_map(|r| r.as_ref().err()).any(|e| {
                e.kind == ErrorKind::Offline || (e.kind == ErrorKind::Network && e.retryable)
            });
        if unreachable {
            Connectivity::Offline
        } else {
            Connectivity::Unknown
        }
    }
}

impl Workspace {
    /// Reconciles the repository view and the user layer: ensure every
    /// declared snapshot (validating all, mapped or not), record missing
    /// checksums in the owning layer (unless frozen), validate mapped
    /// skills, merge mappings by name, reject name collisions, project
    /// links for the enabled agents, refresh `.git/info/exclude`, and record
    /// the sync status.
    ///
    /// `Err` only for cancellation or failures before any scope starts
    /// (e.g. unreadable settings); per-scope failures are in the outcome.
    pub fn sync(&self, request: SyncRequest, task: &Task) -> Result<SyncOutcome> {
        self.run_scopes(&request, true, task)
    }

    /// Like [`Workspace::sync`] without projection: downloads and validates
    /// declared snapshots and records checksums.
    pub fn download(&self, request: SyncRequest, task: &Task) -> Result<SyncOutcome> {
        self.run_scopes(&request, false, task)
    }

    fn run_scopes(&self, request: &SyncRequest, project: bool, task: &Task) -> Result<SyncOutcome> {
        task.check()?;
        let agents = if project {
            self.skillmod().agents_for(request.agents.as_deref())?
        } else {
            Vec::new()
        };
        let revisions_before = self.revisions()?;
        // Until the reachability record and links are written (see
        // `cache_lease`).
        let _lease = self.cache_lease(task)?;
        let do_user = !request.repo_only && !request.skip_user;
        let mut outcome = SyncOutcome {
            repository: None,
            user: None,
        };
        if let Some(root) = self.root().map(Path::to_path_buf) {
            let _guard = self.skillmod().lock_key(&root);
            let result = self.repo_scope(request.repo_only).and_then(|scope| {
                let scope = scope.ok_or(CoreError::NoRepository)?;
                self.sync_scope(&scope, request, project, &agents, task)
            });
            if let Err(e) = &result
                && e.is_cancelled()
            {
                return Err(CoreError::Cancelled);
            }
            self.record_reachable();
            outcome.repository = Some(result.map_err(|e| e.report()));
        }
        if do_user {
            let _guard = self.skillmod().lock_key(Path::new("user"));
            let result = self
                .user_scope()
                .and_then(|scope| self.sync_scope(&scope, request, project, &agents, task));
            if let Err(e) = &result
                && e.is_cancelled()
            {
                return Err(CoreError::Cancelled);
            }
            outcome.user = Some(result.map_err(|e| e.report()));
        }
        if project {
            let revisions = self.revisions().unwrap_or(revisions_before);
            let first_error = outcome
                .repository
                .iter()
                .chain(outcome.user.iter())
                .find_map(|r| r.as_ref().err().cloned());
            let failures: Vec<SourceFailure> = outcome
                .failed_repos()
                .filter_map(|r| {
                    r.outcome.failure().map(|f| SourceFailure {
                        repo: r.repo.clone(),
                        version: r.version.clone(),
                        owner: r.owner,
                        error: f.error.clone(),
                    })
                })
                .collect();
            let status = match first_error {
                Some(error) => SyncStatus::Failed {
                    at: Timestamp::now(),
                    error,
                    revisions,
                },
                None if !failures.is_empty() => SyncStatus::PartlyFailed {
                    at: Timestamp::now(),
                    failures,
                    revisions,
                },
                None => SyncStatus::Synced {
                    at: Timestamp::now(),
                    revisions,
                },
            };
            // Only a full sync (both scopes, every layer) counts as synced.
            if !(request.repo_only || request.skip_user)
                || !matches!(status, SyncStatus::Synced { .. })
            {
                let _ = crate::status::write_status(&self.status_path(), &status);
            }
        }
        Ok(outcome)
    }

    fn sync_scope(
        &self,
        scope: &Scope,
        request: &SyncRequest,
        project: bool,
        agents: &[&'static AgentSpec],
        task: &Task,
    ) -> Result<ScopeSync> {
        task.report(ProgressEvent::Phase(Phase::Reading));
        let merged = scope.merge()?;
        let mut warnings = scope.manifest_warnings();
        let mut sums: BTreeMap<Layer, SumState> = BTreeMap::new();
        for loaded in &scope.layers {
            sums.insert(loaded.layer(), SumState::for_layer(loaded)?);
        }

        task.report(ProgressEvent::Phase(Phase::Downloading));
        let total = merged.repos.len();
        let mut contents: BTreeMap<RepoPath, Content> = BTreeMap::new();
        let mut sources: BTreeMap<RepoPath, ContentSource> = BTreeMap::new();
        let mut errors: BTreeMap<RepoPath, CoreError> = BTreeMap::new();
        // A failure isolated to one repository, or (without isolation) the
        // scope's error.
        let isolate = |path: &RepoPath, e: CoreError, errors: &mut BTreeMap<_, _>| {
            if e.is_cancelled() || !request.isolate_sources {
                return Err(e);
            }
            errors.entry(path.clone()).or_insert(e);
            Ok(())
        };
        for (index, (path, repo)) in merged.repos.iter().enumerate() {
            task.report(ProgressEvent::Repo {
                repo: path.clone(),
                index,
                total,
            });
            let owner_sums = sums
                .get_mut(&repo.owner)
                .ok_or_else(|| CoreError::InvalidRequest(format!("no {} layer", repo.owner)))?;
            let frozen =
                request.frozen || (request.frozen_committed && repo.owner == Layer::Repository);
            match self.ensure_content(repo, owner_sums, frozen, request.offline, task) {
                Ok((content, source)) => {
                    contents.insert(path.clone(), content);
                    sources.insert(path.clone(), source);
                }
                Err(e) => isolate(path, e, &mut errors)?,
            }
        }

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let mut named = Vec::new();
        for map in &merged.maps {
            let repo = &map.decl.repo;
            if errors.contains_key(repo) {
                continue;
            }
            let Some(content) = contents.get(repo) else {
                return Err(CoreError::InvalidRequest(format!(
                    "no content for {repo} (mapping {})",
                    crate::scope::describe_map(map)
                )));
            };
            match crate::scope::mapping_name(content, &map.decl) {
                Ok(name) => named.push(NamedMap {
                    name,
                    map: map.clone(),
                }),
                Err(e) => isolate(repo, e, &mut errors)?,
            }
        }
        // A repository with an invalid mapping places none of its skills.
        named.retain(|n| !errors.contains_key(&n.map.decl.repo));
        let mappings = merge_checked(&named, &merged)?;
        // With a failed repository its names are unknown, so a disable
        // may only look unused.
        for unused in mappings
            .unused_disables
            .iter()
            .filter(|_| errors.is_empty())
        {
            if unused.layer != Layer::User {
                warnings.push(format!(
                    "disable {} in the {} layer matches no mapping",
                    unused.decl.name, unused.layer
                ));
            }
        }

        let mut sums_written = Vec::new();
        if !request.frozen {
            task.report(ProgressEvent::Phase(Phase::Writing));
            let dirty: Vec<&SumState> = sums.values().filter(|s| s.dirty).collect();
            let batch = Txn::new().run("Record checksums", |txn| {
                for state in &dirty {
                    txn.write_sum(state)?;
                }
                Ok(())
            })?;
            sums_written.extend(batch.edits.into_iter().map(|e| e.path));
        }

        let mapped_dirs = |repo: &RepoPath| -> Vec<SkillDir> {
            merged
                .maps
                .iter()
                .filter(|m| &m.decl.repo == repo)
                .map(|m| m.decl.dir.clone())
                .collect()
        };
        let mut kept: BTreeMap<RepoPath, Vec<String>> = BTreeMap::new();
        let finish = |kept: &BTreeMap<RepoPath, Vec<String>>| -> Vec<SyncedRepo> {
            merged
                .repos
                .iter()
                .map(|(path, repo)| SyncedRepo {
                    repo: path.clone(),
                    owner: repo.owner,
                    version: repo.decl.version.clone(),
                    outcome: match (sources.get(path), errors.get(path)) {
                        (Some(source), None) => RepoOutcome::Ok {
                            source: source.clone(),
                        },
                        (_, error) => RepoOutcome::from_failure(RepoFailure {
                            error: error.map(CoreError::report).unwrap_or_else(|| {
                                CoreError::InvalidRequest(format!("{path} was not synced")).report()
                            }),
                            mapped: mapped_dirs(path),
                            kept: kept.get(path).cloned().unwrap_or_default(),
                        }),
                    },
                })
                .collect()
        };

        let mut skills = Vec::new();
        let mut links = Vec::new();
        for (name, map) in &mappings.active {
            let content = &contents[&map.decl.repo];
            let target = crate::util::join_slash(content.root(), map.decl.dir.as_str());
            let skill_name = SkillName::new(name).map_err(|violations| {
                CoreError::Project(skillmod_project::ProjectError::InvalidSkill {
                    dir: target.clone(),
                    violations,
                })
            })?;
            links.push(LinkRequest {
                name: skill_name,
                target: target.clone(),
            });
            skills.push(SyncedSkill {
                name: name.clone(),
                layer: map.layer,
                repo: map.decl.repo.clone(),
                dir: map.decl.dir.clone(),
                target,
            });
        }

        if !project {
            return Ok(ScopeSync {
                scope: scope.kind,
                repos: finish(&kept),
                skills: Vec::new(),
                plan: None,
                links: None,
                sums_written,
                warnings,
            });
        }

        task.report(ProgressEvent::Phase(Phase::Linking));
        let projection_scope = match scope.kind {
            ScopeKind::Repository => ProjectionScope::Repository {
                root: scope.base.clone(),
            },
            ScopeKind::User => ProjectionScope::User {
                home: self.skillmod().dirs().home.clone(),
            },
        };
        if agents.is_empty() {
            warnings.push(
                "no agents are enabled, so nothing is linked (run `skillmod agents --enable NAME`)"
                    .to_owned(),
            );
        }
        let plan = plan_projection(&projection_scope, agents);
        for double in &plan.double_reads {
            warnings.push(format!(
                "{} reads {} and will see each skill more than once",
                double.agent,
                double.dirs.join(" and ")
            ));
        }
        // A scope with no manifests and no owned links is left alone, so
        // `sync` in an unrelated repository writes nothing there.
        let owned = self.skillmod().linker().ownership(&projection_scope)?;
        if !errors.is_empty() {
            links.extend(self.kept_links(&merged, &errors, &owned, &links, &mut kept));
        }
        let skip = scope.is_empty() && owned.links.is_empty();
        if !skip && scope.kind == ScopeKind::User && !projection_scope.base().is_dir() {
            return Err(CoreError::InvalidRequest(format!(
                "home directory {} does not exist",
                projection_scope.base().display()
            )));
        }
        let report = if skip {
            ReconcileReport::default()
        } else {
            self.skillmod().linker().reconcile(&plan, &links)?
        };
        warnings.extend(report.warnings.iter().cloned());
        Ok(ScopeSync {
            scope: scope.kind,
            repos: finish(&kept),
            skills,
            plan: Some(plan),
            links: Some(report),
            sums_written,
            warnings,
        })
    }
}

impl Workspace {
    /// Links an earlier sync made for the skills of repositories that
    /// failed now, so agents keep what they had: owned links whose target
    /// is inside one of those repositories' cache entries (any version) or
    /// replacement folder, still exists, and whose name is neither placed
    /// by this sync nor disabled. Records the kept names per repository.
    fn kept_links(
        &self,
        merged: &skillmod_store::layers::MergedDeclarations,
        errors: &BTreeMap<RepoPath, CoreError>,
        owned: &skillmod_project::projection::Ownership,
        placed: &[LinkRequest],
        kept: &mut BTreeMap<RepoPath, Vec<String>>,
    ) -> Vec<LinkRequest> {
        let cache = self.skillmod().store().cache();
        let roots: Vec<(RepoPath, Vec<PathBuf>)> = errors
            .keys()
            .map(|repo| {
                let mut dirs = vec![cache.versions_dir(repo)];
                if let Some(replace) = merged.repos.get(repo).and_then(|r| r.replace.as_ref()) {
                    dirs.push(replace.dir.clone());
                }
                let canonical: Vec<PathBuf> = dirs
                    .iter()
                    .map(|d| crate::util::canonical_or_clean(d))
                    .collect();
                dirs.extend(canonical);
                (repo.clone(), dirs)
            })
            .collect();
        let disabled: Vec<&str> = merged
            .disables
            .iter()
            .map(|d| d.decl.name.as_str())
            .collect();
        let mut out: Vec<LinkRequest> = Vec::new();
        for (rel, target) in &owned.links {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            if placed.iter().any(|l| l.name.as_str() == name)
                || out.iter().any(|l| l.name.as_str() == name)
                || disabled.contains(&name)
                || !target.is_dir()
            {
                continue;
            }
            let canonical = crate::util::canonical_or_clean(target);
            let Some((repo, _)) = roots.iter().find(|(_, dirs)| {
                dirs.iter()
                    .any(|d| target.starts_with(d) || canonical.starts_with(d))
            }) else {
                continue;
            };
            let Ok(skill_name) = SkillName::new(name) else {
                continue;
            };
            out.push(LinkRequest {
                name: skill_name,
                target: target.clone(),
            });
            kept.entry(repo.clone()).or_default().push(name.to_owned());
        }
        out
    }
}
