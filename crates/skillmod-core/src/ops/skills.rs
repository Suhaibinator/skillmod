//! `skillmod skills <repo>@<version> [--json]`, and version listing for the
//! app's version picker.

use serde::Serialize;
use skillmod_project::scan::FoundSkill;
use skillmod_store::git::GitUrl;
use skillmod_store::{CommitId, RepoPath, ResolvedVersion, StoreError, Version, VersionQuery};

use skillmod_project::scan::{ScanLimits, scan_skills};
use skillmod_store::cache::CacheEntry;
use skillmod_store::layers::MergedRepo;
use skillmod_store::version::{select_latest, select_update};

use crate::error::{CoreError, Result};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::skills`].
#[derive(Clone, Debug)]
pub struct SkillsRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Version query (`latest` allowed).
    pub query: VersionQuery,
    /// Source; defaults to the declaration in the view (repository view
    /// first, then user).
    pub git: Option<GitUrl>,
    /// Use only caches.
    pub offline: bool,
}

/// Result of [`Workspace::skills`].
#[derive(Clone, Debug, Serialize)]
pub struct SnapshotSkills {
    /// Repository.
    pub repo: RepoPath,
    /// Resolved version.
    pub version: ResolvedVersion,
    /// Skills found (valid and invalid), by directory.
    pub skills: Vec<FoundSkill>,
    /// True if the scan hit a bound.
    pub truncated: bool,
    /// Directories already mapped in the view, for marking in a picker.
    pub mapped_dirs: Vec<String>,
}

/// Inputs to [`Workspace::versions`].
#[derive(Clone, Debug)]
pub struct VersionsRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Source; defaults to the declaration in the view.
    pub git: Option<GitUrl>,
    /// Use only cached mirrors.
    pub offline: bool,
}

/// Result of [`Workspace::versions`].
#[derive(Clone, Debug, Serialize)]
pub struct VersionList {
    /// Repository.
    pub repo: RepoPath,
    /// Semantic tags, newest first.
    pub versions: Vec<ResolvedVersion>,
    /// What `latest` resolves to now.
    pub latest: Option<ResolvedVersion>,
    /// What `update` would choose for the current pin, if any.
    pub update_candidate: Option<ResolvedVersion>,
}

/// A kind of version in [`VersionCatalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    /// A semantic version tag without a pre-release part (`v1.2.0`).
    Stable,
    /// A semantic version tag with a pre-release part (`v2.0.0-rc.1`).
    PreRelease,
    /// Any other tag (`nightly`). Pinned as the commit it points at.
    OtherTag,
}

/// Which versions [`Workspace::version_catalog`] returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionFilter {
    /// Case-insensitive text matched against the tag name, the version a
    /// manifest would record, and (four or more hex digits) the start of
    /// the commit ID. Empty matches everything.
    pub search: String,
    /// Kinds to include; empty includes every kind.
    pub kinds: Vec<VersionKind>,
}

impl VersionFilter {
    fn matches(&self, choice: &VersionChoice) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&choice.kind) {
            return false;
        }
        let needle = self.search.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        let hex = needle.len() >= 4 && needle.bytes().all(|b| b.is_ascii_hexdigit());
        choice.tag.to_ascii_lowercase().contains(&needle)
            || choice
                .pin
                .version
                .as_str()
                .to_ascii_lowercase()
                .contains(&needle)
            || (hex && choice.pin.revision.as_str().starts_with(&needle))
    }
}

/// Inputs to [`Workspace::version_catalog`].
#[derive(Clone, Debug)]
pub struct VersionCatalogRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Source; defaults to the declaration in the view.
    pub git: Option<GitUrl>,
    /// Read the existing local mirror only (no fetch). Fails with
    /// [`skillmod_store::StoreError::Offline`] if the source was never
    /// fetched on this computer.
    pub offline: bool,
    /// Which versions to return.
    pub filter: VersionFilter,
}

/// One version a picker can offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VersionChoice {
    /// The tag name.
    pub tag: String,
    /// Kind.
    pub kind: VersionKind,
    /// What choosing it records in a manifest: the tag's version, or for
    /// [`VersionKind::OtherTag`] the pseudo-version of the commit the tag
    /// points at now (`pin.tag` keeps the tag name).
    pub pin: ResolvedVersion,
    /// It is the version declared in the view now.
    pub current: bool,
    /// It is a semantic version with a different major than the current
    /// semantic pin.
    pub other_major: bool,
}

/// How `latest` resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LatestRule {
    /// The greatest stable tag.
    NewestStable,
    /// No stable tag: the greatest pre-release.
    NewestPreRelease,
    /// No semantic tag: the newest commit (remote `HEAD`).
    Head,
}

/// What `latest` resolves to now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LatestChoice {
    /// The resolved pin.
    pub pin: ResolvedVersion,
    /// Why.
    pub rule: LatestRule,
}

/// Result of [`Workspace::version_catalog`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VersionCatalog {
    /// Repository.
    pub repo: RepoPath,
    /// The source listed, redacted.
    pub url: String,
    /// The version declared in the view, if any.
    pub current: Option<Version>,
    /// What `latest` resolves to (`None` if it can't be resolved, e.g. an
    /// empty repository, or `HEAD` while offline).
    pub latest: Option<LatestChoice>,
    /// What `update` would choose for the current pin.
    pub update_candidate: Option<ResolvedVersion>,
    /// Matching versions: stable tags newest first, then pre-releases
    /// newest first, then other tags by name.
    pub choices: Vec<VersionChoice>,
    /// Number of versions before filtering.
    pub total: usize,
}

/// Inputs to [`Workspace::resolve_commit`].
#[derive(Clone, Debug)]
pub struct CommitPinRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Source; defaults to the declaration in the view.
    pub git: Option<GitUrl>,
    /// The commit ID as the user typed it. Must be a full 40- (or 64-)
    /// digit ID; short IDs are refused.
    pub commit: String,
    /// Never use the network.
    pub offline: bool,
}

/// Where [`Workspace::resolve_commit`] found the commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PinSource {
    /// A downloaded snapshot of that commit (no Git needed).
    Cache,
    /// The local mirror of the source, without fetching.
    Mirror,
    /// The source, after fetching.
    Network,
}

/// Result of [`Workspace::resolve_commit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommitPin {
    /// The pin a manifest records: the commit's pseudo-version.
    pub pin: ResolvedVersion,
    /// Tags pointing at the commit, as far as the local mirror knows.
    pub tags: Vec<String>,
    /// Where the commit was found.
    pub found_in: PinSource,
}

impl Workspace {
    /// Lists a repository's versions for a picker: stable tags,
    /// pre-releases, and other tags (each with the commit it pins), with a
    /// text search and a kind filter, plus what `latest` resolves to and
    /// why. With `offline`, reads the local mirror without fetching.
    pub fn version_catalog(
        &self,
        request: VersionCatalogRequest,
        task: &Task,
    ) -> Result<VersionCatalog> {
        task.check()?;
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        let current = declared
            .as_ref()
            .filter(|d| d.decl.source.source_key() == url.source_key())
            .map(|d| d.decl.version.clone());
        task.report(ProgressEvent::Phase(Phase::Resolving));
        let store = self.skillmod().store();
        let tags = store.list_tags(&url, request.offline, &task.store_context())?;
        let current_major = current
            .as_ref()
            .filter(|v| !v.is_pseudo())
            .map(|v| v.major());
        let mut all: Vec<VersionChoice> = tags
            .into_iter()
            .map(|t| {
                let kind = match &t.semantic {
                    Some(v) if v.is_stable() => VersionKind::Stable,
                    Some(_) => VersionKind::PreRelease,
                    None => VersionKind::OtherTag,
                };
                VersionChoice {
                    current: current.as_ref() == Some(&t.pin.version),
                    other_major: t
                        .semantic
                        .as_ref()
                        .zip(current_major)
                        .is_some_and(|(v, major)| v.major() != major),
                    kind,
                    tag: t.name,
                    pin: t.pin,
                }
            })
            .collect();
        let rank = |k: VersionKind| match k {
            VersionKind::Stable => 0,
            VersionKind::PreRelease => 1,
            VersionKind::OtherTag => 2,
        };
        all.sort_by(|a, b| {
            rank(a.kind).cmp(&rank(b.kind)).then_with(|| match a.kind {
                VersionKind::OtherTag => a.tag.cmp(&b.tag),
                _ => b.pin.version.cmp(&a.pin.version),
            })
        });
        let semantic: Vec<Version> = all
            .iter()
            .filter(|c| c.kind != VersionKind::OtherTag)
            .map(|c| c.pin.version.clone())
            .collect();
        let find = |v: &Version| {
            all.iter()
                .find(|c| c.kind != VersionKind::OtherTag && &c.pin.version == v)
                .map(|c| c.pin.clone())
        };
        let latest = match select_latest(&semantic) {
            Some(v) => find(v).map(|pin| LatestChoice {
                rule: if v.is_stable() {
                    LatestRule::NewestStable
                } else {
                    LatestRule::NewestPreRelease
                },
                pin,
            }),
            None => store
                .resolve(
                    &request.repo,
                    &url,
                    &VersionQuery::Latest,
                    // The mirror was just refreshed (or offline was asked).
                    true,
                    &task.store_context(),
                )
                .ok()
                .map(|pin| LatestChoice {
                    pin,
                    rule: LatestRule::Head,
                }),
        };
        let update_candidate = current
            .as_ref()
            .and_then(|v| select_update(v, &semantic))
            .and_then(find);
        let total = all.len();
        all.retain(|c| request.filter.matches(c));
        Ok(VersionCatalog {
            repo: request.repo,
            url: url.redacted(),
            current,
            latest,
            update_candidate,
            choices: all,
            total,
        })
    }

    /// Resolves a full commit ID to the pin a manifest records (its
    /// pseudo-version), for "A specific commit…". Looks in downloaded
    /// snapshots first, then the local mirror, and only then (unless
    /// `offline`) fetches. Short or malformed IDs are refused with
    /// [`CoreError::InvalidRequest`]; a commit the source doesn't have is
    /// [`skillmod_store::StoreError::NotFound`].
    pub fn resolve_commit(&self, request: CommitPinRequest, task: &Task) -> Result<CommitPin> {
        task.check()?;
        let typed = request.commit.trim();
        let hex = !typed.is_empty() && typed.bytes().all(|b| b.is_ascii_hexdigit());
        let commit = match CommitId::parse(typed) {
            Ok(commit) => commit,
            Err(_) if hex && typed.len() < 40 => {
                return Err(CoreError::InvalidRequest(
                    "Use the full commit ID (40 characters). Short IDs can become ambiguous."
                        .to_owned(),
                ));
            }
            Err(_) => {
                return Err(CoreError::InvalidRequest(format!(
                    "{typed:?} is not a commit ID (expected 40 hexadecimal characters)"
                )));
            }
        };
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        let store = self.skillmod().store();
        let tags_at = |offline: bool| -> Vec<String> {
            store
                .list_tags(&url, offline, &task.store_context())
                .map(|tags| {
                    tags.into_iter()
                        .filter(|t| t.pin.revision == commit)
                        .map(|t| t.name)
                        .collect()
                })
                .unwrap_or_default()
        };
        let cached = store
            .cache()
            .entries_of(&request.repo)?
            .into_iter()
            .find(|e| e.revision == commit && e.source_key == url.source_key());
        if let Some(entry) = cached {
            return Ok(CommitPin {
                pin: ResolvedVersion {
                    version: Version::pseudo(entry.commit_time, &commit),
                    revision: commit.clone(),
                    time: entry.commit_time,
                    tag: None,
                },
                tags: tags_at(true),
                found_in: PinSource::Cache,
            });
        }
        task.report(ProgressEvent::Phase(Phase::Resolving));
        let query = VersionQuery::Commit(commit.clone());
        match store.resolve(&request.repo, &url, &query, true, &task.store_context()) {
            Ok(pin) => {
                return Ok(CommitPin {
                    pin,
                    tags: tags_at(true),
                    found_in: PinSource::Mirror,
                });
            }
            Err(e) if request.offline => return Err(e.into()),
            Err(StoreError::Offline { .. } | StoreError::NotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        let pin = store.resolve(&request.repo, &url, &query, false, &task.store_context())?;
        Ok(CommitPin {
            pin,
            tags: tags_at(true),
            found_in: PinSource::Network,
        })
    }

    /// Resolves a version, downloads its snapshot into the cache (without
    /// touching sum files), and scans it for skills.
    pub fn skills(&self, request: SkillsRequest, task: &Task) -> Result<SnapshotSkills> {
        task.check()?;
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        let (version, entry) =
            self.fetch_query(&request.repo, &url, &request.query, request.offline, task)?;
        task.report(ProgressEvent::Phase(Phase::Verifying));
        let scan = scan_skills(&entry.dir, ScanLimits::default())?;
        let mapped_dirs = self.mapped_dirs(&request.repo);
        Ok(SnapshotSkills {
            repo: request.repo,
            version,
            skills: scan.skills,
            truncated: scan.truncated,
            mapped_dirs,
        })
    }

    /// Lists a repository's versions.
    pub fn versions(&self, request: VersionsRequest, task: &Task) -> Result<VersionList> {
        task.check()?;
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        task.report(ProgressEvent::Phase(Phase::Resolving));
        let versions =
            self.skillmod()
                .store()
                .list_versions(&url, request.offline, &task.store_context())?;
        let plain: Vec<skillmod_store::Version> =
            versions.iter().map(|v| v.version.clone()).collect();
        let pick = |v: Option<&skillmod_store::Version>| {
            v.and_then(|v| versions.iter().find(|r| &r.version == v).cloned())
        };
        let latest = match pick(select_latest(&plain)) {
            Some(latest) => Some(latest),
            None => self
                .skillmod()
                .store()
                .resolve(
                    &request.repo,
                    &url,
                    &VersionQuery::Latest,
                    request.offline,
                    &task.store_context(),
                )
                .ok(),
        };
        let update_candidate = declared
            .as_ref()
            .and_then(|d| pick(select_update(&d.decl.version, &plain)));
        Ok(VersionList {
            repo: request.repo,
            versions,
            latest,
            update_candidate,
        })
    }

    /// The effective declaration of `repo`: the repository view first, then
    /// the user view. Invalid manifests are skipped.
    pub(crate) fn declared(&self, repo: &RepoPath) -> Option<MergedRepo> {
        let repo_view = self
            .repo_scope(false)
            .ok()
            .flatten()
            .and_then(|s| s.merge().ok())
            .and_then(|m| m.repos.get(repo).cloned());
        repo_view.or_else(|| {
            self.user_scope()
                .ok()
                .and_then(|s| s.merge().ok())
                .and_then(|m| m.repos.get(repo).cloned())
        })
    }

    /// Directories of `repo` mapped in either view.
    pub(crate) fn mapped_dirs(&self, repo: &RepoPath) -> Vec<String> {
        let mut dirs: Vec<String> = Vec::new();
        let scopes = [
            self.repo_scope(false).ok().flatten(),
            self.user_scope().ok(),
        ];
        for scope in scopes.into_iter().flatten() {
            for loaded in &scope.layers {
                if let Some(manifest) = &loaded.manifest {
                    dirs.extend(
                        manifest
                            .maps
                            .iter()
                            .filter(|m| &m.repo == repo)
                            .map(|m| m.dir.to_string()),
                    );
                }
            }
        }
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// Resolves a query and makes its snapshot available, preferring an
    /// existing cache entry for an exact version (no network needed).
    pub(crate) fn fetch_query(
        &self,
        repo: &RepoPath,
        url: &skillmod_store::GitUrl,
        query: &VersionQuery,
        offline: bool,
        task: &Task,
    ) -> Result<(ResolvedVersion, CacheEntry)> {
        let store = self.skillmod().store();
        if let VersionQuery::Exact(version) = query
            && let Some(entry) = store.cache().lookup(repo, version)?
            && entry.source_key == url.source_key()
        {
            store.cache().verify(&entry, &task.store_context())?;
            let resolved = ResolvedVersion {
                version: entry.version.clone(),
                revision: entry.revision.clone(),
                time: entry.commit_time,
                tag: (!entry.version.is_pseudo()).then(|| entry.version.to_string()),
            };
            return Ok((resolved, entry));
        }
        if *query == VersionQuery::None {
            return Err(CoreError::InvalidRequest(
                "@none is only meaningful for `get`".to_owned(),
            ));
        }
        task.report(ProgressEvent::Phase(Phase::Resolving));
        let resolved = store.resolve(repo, url, query, offline, &task.store_context())?;
        task.report(ProgressEvent::Phase(Phase::Downloading));
        let entry = store.fetch_unpinned(repo, url, &resolved, offline, &task.store_context())?;
        Ok((resolved, entry))
    }
}
