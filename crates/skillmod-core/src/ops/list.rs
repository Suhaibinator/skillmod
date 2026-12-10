//! `skillmod list [--repos] [--json] [--repo-only] [--offline]`.

use std::path::PathBuf;

use serde::Serialize;
use skillmod_store::git::GitUrl;
use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath, TreeHash, Version};

use std::collections::BTreeMap;

use skillmod_project::skill::validate_mapping_dir;
use skillmod_store::layers::{LayeredMap, NamedMap, merge_mappings};

use crate::error::{CoreError, ErrorReport, Result};
use crate::scope::{Content, Scope, SumState, describe_map};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::list`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ListRequest {
    /// List repositories only (`--repos`); skip resolving skill names.
    pub repos_only: bool,
    /// Read only the committed layer.
    pub repo_only: bool,
    /// Do not download missing snapshots; names of uncached mappings are
    /// reported as unresolved.
    pub offline: bool,
}

/// Cache state of a declared repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CacheState {
    /// Installed in the cache.
    Cached {
        /// Tree hash.
        hash: TreeHash,
    },
    /// Not yet downloaded.
    Missing,
    /// A local replacement is in effect.
    Replaced {
        /// Working tree.
        dir: PathBuf,
    },
}

/// One declared repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedRepo {
    /// Identity.
    pub repo: RepoPath,
    /// Pinned version.
    pub version: Version,
    /// Source.
    pub source: GitUrl,
    /// Layer owning the declaration.
    pub owner: Layer,
    /// A lower layer's declaration this one overrides, if any.
    pub overrides: Option<(Layer, Version)>,
    /// Cache state.
    pub cache: CacheState,
    /// Whether any effective mapping uses it.
    pub mapped: bool,
}

/// Effective state of one mapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SkillState {
    /// Projected.
    Active,
    /// Suppressed by a `disable` in `by`.
    Disabled {
        /// Layer of the disable.
        by: Layer,
    },
    /// Replaced by a same-name mapping in a higher layer.
    Overridden {
        /// Layer of the winning mapping.
        by: Layer,
    },
    /// Name unknown (snapshot not cached offline, or invalid).
    Unresolved {
        /// Why.
        error: ErrorReport,
    },
}

/// One mapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedSkill {
    /// Name, if resolved.
    pub name: Option<String>,
    /// Description, if resolved.
    pub description: Option<String>,
    /// Repository.
    pub repo: RepoPath,
    /// Directory.
    pub dir: SkillDir,
    /// Layer of the mapping.
    pub layer: Layer,
    /// Effective state.
    pub state: SkillState,
}

/// One scope's listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeListing {
    /// Declared repositories, by identity.
    pub repos: Vec<ListedRepo>,
    /// Mappings, by name then layer (empty with `repos_only`).
    pub skills: Vec<ListedSkill>,
    /// Disables that match nothing.
    pub unused_disables: Vec<(Layer, String)>,
}

/// Result of [`Workspace::list`].
#[derive(Clone, Debug, Serialize)]
pub struct Listing {
    /// Repository view (absent in a user-only workspace).
    pub repository: Option<ScopeListing>,
    /// User view (absent with `repo_only`).
    pub user: Option<ScopeListing>,
}

/// A mapping's `(name, description)`, or why it could not be read.
type NameResult = std::result::Result<(String, String), ErrorReport>;

impl Workspace {
    /// Lists declarations and mappings with their effective state. Never
    /// writes manifests, sums, or links (it may populate the cache unless
    /// offline).
    pub fn list(&self, request: ListRequest, task: &Task) -> Result<Listing> {
        task.check()?;
        task.report(ProgressEvent::Phase(Phase::Reading));
        let repository = match self.repo_scope(request.repo_only)? {
            Some(scope) => Some(self.list_scope(&scope, &request, task)?),
            None => None,
        };
        let user = if request.repo_only {
            None
        } else {
            Some(self.list_scope(&self.user_scope()?, &request, task)?)
        };
        self.record_reachable();
        Ok(Listing { repository, user })
    }

    fn list_scope(
        &self,
        scope: &Scope,
        request: &ListRequest,
        task: &Task,
    ) -> Result<ScopeListing> {
        let merged = scope.merge()?;
        let mut contents: BTreeMap<RepoPath, std::result::Result<Content, ErrorReport>> =
            BTreeMap::new();
        let mut skills = Vec::new();
        let mut unused_disables = Vec::new();
        let mut active_repos: Vec<RepoPath> = Vec::new();

        if !request.repos_only {
            for map in &merged.maps {
                if contents.contains_key(&map.decl.repo) {
                    continue;
                }
                task.check()?;
                let Some(repo) = merged.repos.get(&map.decl.repo) else {
                    continue;
                };
                let content = match self.cached_content(repo)? {
                    Some(content) => Ok(content),
                    None if request.offline => {
                        Err(CoreError::Store(skillmod_store::StoreError::Offline {
                            what: format!("{}@{}", repo.decl.path, repo.decl.version),
                        })
                        .report())
                    }
                    None => {
                        let owner = scope.layer(repo.owner).ok_or(CoreError::NoRepository)?;
                        // Sums are consulted, never written.
                        let mut sums = SumState::for_layer(owner)?;
                        self.ensure_content(repo, &mut sums, false, false, task)
                            .map(|(c, _)| c)
                            .map_err(|e| {
                                if e.is_cancelled() {
                                    CoreError::Cancelled.report()
                                } else {
                                    e.report()
                                }
                            })
                    }
                };
                if let Err(report) = &content
                    && report.kind == crate::ErrorKind::Cancelled
                {
                    return Err(CoreError::Cancelled);
                }
                contents.insert(map.decl.repo.clone(), content);
            }

            let mut named = Vec::new();
            let mut resolved: Vec<(LayeredMap, NameResult)> = Vec::new();
            for map in &merged.maps {
                let result = match contents.get(&map.decl.repo) {
                    Some(Ok(content)) => {
                        validate_mapping_dir(content.root(), map.decl.dir.as_str())
                            .map(|m| (m.name.as_str().to_owned(), m.description))
                            .map_err(|e| CoreError::from(e).report())
                    }
                    Some(Err(report)) => Err(report.clone()),
                    None => Err(CoreError::UndeclaredRepo {
                        repo: map.decl.repo.clone(),
                        layer: map.layer,
                    }
                    .report()),
                };
                if let Ok((name, _)) = &result {
                    named.push(NamedMap {
                        name: name.clone(),
                        map: map.clone(),
                    });
                }
                resolved.push((map.clone(), result));
            }
            let mappings = merge_mappings(&named, &merged.disables);
            for (map, result) in resolved {
                let (name, description, state) = match result {
                    Err(error) => (None, None, SkillState::Unresolved { error }),
                    Ok((name, description)) => {
                        let state = if mappings.active.get(&name) == Some(&map) {
                            active_repos.push(map.decl.repo.clone());
                            SkillState::Active
                        } else if let Some(s) = mappings.suppressed.iter().find(|s| s.map == map) {
                            SkillState::Disabled { by: s.by.layer }
                        } else if let Some((_, winner)) =
                            mappings.overridden.iter().find(|(lower, _)| *lower == map)
                        {
                            SkillState::Overridden { by: winner.layer }
                        } else if let Some(c) = mappings.collisions.iter().find(|c| c.second == map)
                        {
                            SkillState::Unresolved {
                                error: CoreError::NameCollision {
                                    name: c.name.clone(),
                                    first: describe_map(&c.first),
                                    second: describe_map(&c.second),
                                }
                                .report(),
                            }
                        } else {
                            SkillState::Active
                        };
                        (Some(name), Some(description), state)
                    }
                };
                skills.push(ListedSkill {
                    name,
                    description,
                    repo: map.decl.repo.clone(),
                    dir: map.decl.dir.clone(),
                    layer: map.layer,
                    state,
                });
            }
            skills.sort_by(|a, b| {
                let key = |s: &ListedSkill| {
                    (s.name.clone().unwrap_or_else(|| s.dir.to_string()), s.layer)
                };
                key(a).cmp(&key(b))
            });
            unused_disables = mappings
                .unused_disables
                .iter()
                .map(|d| (d.layer, d.decl.name.clone()))
                .collect();
        }

        let mut repos = Vec::new();
        for (path, repo) in &merged.repos {
            let overrides = if repo.owner == Layer::Local {
                scope
                    .manifest(Layer::Repository)
                    .and_then(|m| m.repo(path))
                    .map(|d| (Layer::Repository, d.version.clone()))
            } else {
                None
            };
            let cache = match self.cached_content(repo)? {
                Some(Content::Replacement(dir)) => CacheState::Replaced { dir },
                Some(Content::Cache(entry)) => CacheState::Cached { hash: entry.hash },
                None => CacheState::Missing,
            };
            let mapped = if request.repos_only {
                merged.maps.iter().any(|m| &m.decl.repo == path)
            } else {
                active_repos.contains(path)
            };
            repos.push(ListedRepo {
                repo: path.clone(),
                version: repo.decl.version.clone(),
                source: repo.decl.source.clone(),
                owner: repo.owner,
                overrides,
                cache,
                mapped,
            });
        }
        Ok(ScopeListing {
            repos,
            skills,
            unused_disables,
        })
    }
}
