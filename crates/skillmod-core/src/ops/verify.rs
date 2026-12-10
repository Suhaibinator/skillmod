//! `skillmod verify [--agent NAME]...`.

use std::path::PathBuf;

use serde::Serialize;
use skillmod_project::AgentId;
use skillmod_project::projection::{LinkProblem, ScopeKind};
use skillmod_store::{Layer, RepoPath};

use std::collections::BTreeMap;

use skillmod_project::projection::{LinkRequest, ProjectionScope, plan_projection};
use skillmod_project::{AgentSpec, SkillName};
use skillmod_store::SumFile;
use skillmod_store::layers::NamedMap;

use crate::error::{CoreError, ErrorReport, Result};
use crate::scope::{Content, Scope, describe_map, mapping_name};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::verify`].
#[derive(Clone, Debug, Default)]
pub struct VerifyRequest {
    /// Override the enabled agents.
    pub agents: Option<Vec<AgentId>>,
}

/// One problem.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerifyProblem {
    /// A manifest does not parse.
    Manifest {
        /// Layer.
        layer: Layer,
        /// Details.
        error: ErrorReport,
    },
    /// A remote declaration has no checksum in its owning layer.
    MissingChecksum {
        /// Repository.
        repo: RepoPath,
        /// Owning layer.
        layer: Layer,
    },
    /// A snapshot is not in the cache.
    NotCached {
        /// Repository.
        repo: RepoPath,
    },
    /// A cache entry's tree no longer matches its checksum or metadata.
    CacheMismatch {
        /// Repository.
        repo: RepoPath,
        /// Details.
        error: ErrorReport,
    },
    /// A mapped skill is invalid or missing.
    Skill {
        /// Repository.
        repo: RepoPath,
        /// Directory.
        dir: String,
        /// Details.
        error: ErrorReport,
    },
    /// Two effective skills share a name.
    NameCollision {
        /// Details.
        error: ErrorReport,
    },
    /// Links or ownership differ from the expected projection.
    Link {
        /// Scope.
        scope: ScopeKind,
        /// The discrepancy.
        problem: LinkProblem,
    },
    /// A local replacement directory is missing.
    Replacement {
        /// Repository.
        repo: RepoPath,
        /// Directory.
        dir: PathBuf,
    },
}

/// Result of [`Workspace::verify`].
#[derive(Clone, Debug, Serialize)]
pub struct VerifyReport {
    /// Repositories checked.
    pub repos_checked: usize,
    /// Skills checked.
    pub skills_checked: usize,
    /// Problems found.
    pub problems: Vec<VerifyProblem>,
}

impl VerifyReport {
    /// True if no problems were found.
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

impl Workspace {
    /// Rechecks sums, cache trees, mapped skill metadata, ownership state,
    /// and link targets for the repository view and the user layer, without
    /// modifying anything and without network access.
    pub fn verify(&self, request: VerifyRequest, task: &Task) -> Result<VerifyReport> {
        task.check()?;
        let agents = self.skillmod().agents_for(request.agents.as_deref())?;
        let mut report = VerifyReport {
            repos_checked: 0,
            skills_checked: 0,
            problems: Vec::new(),
        };
        task.report(ProgressEvent::Phase(Phase::Verifying));
        if self.root().is_some() {
            match self.repo_scope(false) {
                Ok(Some(scope)) => self.verify_scope(&scope, &agents, &mut report, task)?,
                Ok(None) => {}
                Err(e) => push_manifest_problem(&mut report, &e),
            }
        }
        match self.user_scope() {
            Ok(scope) => self.verify_scope(&scope, &agents, &mut report, task)?,
            Err(e) => push_manifest_problem(&mut report, &e),
        }
        Ok(report)
    }

    fn verify_scope(
        &self,
        scope: &Scope,
        agents: &[&'static AgentSpec],
        report: &mut VerifyReport,
        task: &Task,
    ) -> Result<()> {
        let merged = match scope.merge() {
            Ok(merged) => merged,
            Err(e) => {
                report.problems.push(VerifyProblem::Manifest {
                    layer: scope.layers[0].layer(),
                    error: e.report(),
                });
                return Ok(());
            }
        };
        let mut sums: BTreeMap<Layer, SumFile> = BTreeMap::new();
        for loaded in &scope.layers {
            match SumFile::read(&loaded.files.sum) {
                Ok(file) => {
                    sums.insert(loaded.layer(), file);
                }
                Err(e) => report.problems.push(VerifyProblem::Manifest {
                    layer: loaded.layer(),
                    error: CoreError::from(e).report(),
                }),
            }
        }
        let cache = self.skillmod().store().cache();
        let mut contents: BTreeMap<RepoPath, Content> = BTreeMap::new();
        for (path, repo) in &merged.repos {
            task.check()?;
            report.repos_checked += 1;
            if let Some(replace) = &repo.replace {
                if replace.dir.is_dir() {
                    contents.insert(path.clone(), Content::Replacement(replace.dir.clone()));
                } else {
                    report.problems.push(VerifyProblem::Replacement {
                        repo: path.clone(),
                        dir: replace.dir.clone(),
                    });
                }
                continue;
            }
            let recorded = sums
                .get(&repo.owner)
                .and_then(|s| s.get(path, &repo.decl.version))
                .cloned();
            if recorded.is_none() {
                report.problems.push(VerifyProblem::MissingChecksum {
                    repo: path.clone(),
                    layer: repo.owner,
                });
            }
            let entry = match cache.lookup(path, &repo.decl.version) {
                Ok(Some(entry)) => entry,
                Ok(None) => {
                    report
                        .problems
                        .push(VerifyProblem::NotCached { repo: path.clone() });
                    continue;
                }
                Err(e) => {
                    report.problems.push(VerifyProblem::CacheMismatch {
                        repo: path.clone(),
                        error: CoreError::from(e).report(),
                    });
                    continue;
                }
            };
            let mismatch = |error: CoreError| VerifyProblem::CacheMismatch {
                repo: path.clone(),
                error: error.report(),
            };
            if entry.source_key != repo.decl.source.source_key() {
                report.problems.push(mismatch(CoreError::Store(
                    skillmod_store::StoreError::SourceMismatch {
                        repo: path.clone(),
                        version: repo.decl.version.clone(),
                        cached: entry.origin.clone(),
                        declared: repo.decl.source.redacted(),
                    },
                )));
                continue;
            }
            if let Err(e) = cache.verify(&entry, &task.store_context()) {
                if matches!(e, skillmod_store::StoreError::Cancelled) {
                    return Err(CoreError::Cancelled);
                }
                report.problems.push(mismatch(e.into()));
                continue;
            }
            if let Some(recorded) = recorded
                && recorded != entry.hash
            {
                report.problems.push(mismatch(CoreError::Store(
                    skillmod_store::StoreError::ChecksumMismatch {
                        repo: path.clone(),
                        version: repo.decl.version.clone(),
                        recorded: recorded.to_string(),
                        actual: entry.hash.to_string(),
                    },
                )));
                continue;
            }
            contents.insert(path.clone(), Content::Cache(entry));
        }

        let mut named = Vec::new();
        for map in &merged.maps {
            report.skills_checked += 1;
            let Some(content) = contents.get(&map.decl.repo) else {
                continue;
            };
            match mapping_name(content, &map.decl) {
                Ok(name) => named.push(NamedMap {
                    name,
                    map: map.clone(),
                }),
                Err(e) => report.problems.push(VerifyProblem::Skill {
                    repo: map.decl.repo.clone(),
                    dir: map.decl.dir.to_string(),
                    error: e.report(),
                }),
            }
        }
        let mappings = skillmod_store::layers::merge_mappings(&named, &merged.disables);
        for collision in &mappings.collisions {
            report.problems.push(VerifyProblem::NameCollision {
                error: CoreError::NameCollision {
                    name: collision.name.clone(),
                    first: describe_map(&collision.first),
                    second: describe_map(&collision.second),
                }
                .report(),
            });
        }
        for c in &mappings.contradictions {
            report.problems.push(VerifyProblem::Manifest {
                layer: c.by.layer,
                error: CoreError::InvalidRequest(format!(
                    "the {} layer both maps {} and disables {:?}",
                    c.by.layer,
                    describe_map(&c.map),
                    c.by.decl.name
                ))
                .report(),
            });
        }

        let mut links = Vec::new();
        for (name, map) in &mappings.active {
            let Some(content) = contents.get(&map.decl.repo) else {
                continue;
            };
            let Ok(name) = SkillName::new(name) else {
                continue;
            };
            links.push(LinkRequest {
                name,
                target: crate::util::join_slash(content.root(), map.decl.dir.as_str()),
            });
        }
        let projection_scope = match scope.kind {
            ScopeKind::Repository => ProjectionScope::Repository {
                root: scope.base.clone(),
            },
            ScopeKind::User => ProjectionScope::User {
                home: self.skillmod().dirs().home.clone(),
            },
        };
        if !projection_scope.base().is_dir() {
            return Ok(());
        }
        let plan = plan_projection(&projection_scope, agents);
        match self.skillmod().linker().verify(&plan, &links) {
            Ok(problems) => {
                report
                    .problems
                    .extend(problems.into_iter().map(|problem| VerifyProblem::Link {
                        scope: scope.kind,
                        problem,
                    }))
            }
            Err(e) => report.problems.push(VerifyProblem::Manifest {
                layer: scope.layers[0].layer(),
                error: CoreError::from(e).report(),
            }),
        }
        Ok(())
    }
}

fn push_manifest_problem(report: &mut VerifyReport, error: &CoreError) {
    let layer = match error {
        CoreError::InvalidManifest { layer, .. } => *layer,
        _ => Layer::Repository,
    };
    report.problems.push(VerifyProblem::Manifest {
        layer,
        error: error.report(),
    });
}
