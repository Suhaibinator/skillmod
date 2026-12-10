//! `skillmod view [--agent NAME] [--json]`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use skillmod_project::agents::{AGENTS, ClashRule, Fact, Tier, resolve_agents};
use skillmod_project::projection::{Ownership, ProjectionScope, ScopeKind};
use skillmod_project::view::{
    EffectiveView, EntryStatus, ManagedOrigin, ManagedSkill, ManagedSource, Origin, ViewInputs,
    compute_view,
};
use skillmod_project::{AgentId, AgentSpec, SkillName};
use skillmod_store::Layer;
use skillmod_store::layers::{LayeredMap, MergedRepo, NamedMap, merge_mappings};

use crate::error::Result;
use crate::repo_view::{
    ClashOutcome, EntryAction, EntryActions, RepoView, UserRepoClash, ViewOutcome,
};
use crate::scope::{Scope, mapping_name};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// What core knows about one managed skill, for actions.
#[derive(Clone, Debug)]
pub(crate) struct ManagedInfo {
    map: LayeredMap,
    repo: MergedRepo,
}

/// Inputs to [`Workspace::view`].
#[derive(Clone, Debug, Default)]
pub struct ViewRequest {
    /// Agents to compute views for; empty means every enabled agent (and,
    /// if none is enabled, every agent in the table).
    pub agents: Vec<AgentId>,
    /// Directory the agent would start in; defaults to the repository root.
    pub start_dir: Option<PathBuf>,
}

impl Workspace {
    /// Computes the effective view for each agent, with actions and
    /// user/repository clash reports.
    ///
    /// Offline and read-only: managed skills come from the merged manifests
    /// and cached snapshots only; a mapping whose snapshot is not cached
    /// appears as pending. Never modifies anything.
    pub fn view(&self, request: ViewRequest, task: &Task) -> Result<ViewOutcome> {
        task.check()?;
        task.report(ProgressEvent::Phase(Phase::Reading));
        let agents: Vec<&'static AgentSpec> = if request.agents.is_empty() {
            let enabled = self.skillmod().enabled_agents()?;
            if enabled.is_empty() {
                AGENTS.iter().collect()
            } else {
                enabled
            }
        } else {
            resolve_agents(&request.agents)?
        };

        let mut managed = Vec::new();
        let mut repo_info: BTreeMap<String, ManagedInfo> = BTreeMap::new();
        let mut user_info: BTreeMap<String, ManagedInfo> = BTreeMap::new();
        if let Ok(Some(scope)) = self.repo_scope(false) {
            self.managed_from(&scope, &mut managed, &mut repo_info);
        }
        if let Ok(scope) = self.user_scope() {
            self.managed_from(&scope, &mut managed, &mut user_info);
        }

        let home = self.skillmod().dirs().home.clone();
        let mut ownership: Vec<Ownership> = Vec::new();
        if let Some(root) = self.root()
            && let Ok(record) = self
                .skillmod()
                .linker()
                .ownership(&ProjectionScope::Repository {
                    root: root.to_path_buf(),
                })
        {
            ownership.push(record);
        }
        if let Ok(record) = self
            .skillmod()
            .linker()
            .ownership(&ProjectionScope::User { home: home.clone() })
        {
            ownership.push(record);
        }

        let start_dir = request
            .start_dir
            .as_ref()
            .and_then(|d| crate::util::canonicalize(d).ok())
            .filter(|d| self.root().is_some_and(|root| d.starts_with(root)));
        let mut views = Vec::new();
        for agent in &agents {
            task.check()?;
            let view = compute_view(&ViewInputs {
                agent,
                home: &home,
                repo_root: self.root(),
                start_dir: start_dir.as_deref(),
                managed: &managed,
                ownership: &ownership,
            })?;
            let actions = actions_for(&view, &repo_info, &user_info);
            views.push(RepoView { view, actions });
        }

        let mut clashes = Vec::new();
        for (name, info) in &repo_info {
            if user_info.contains_key(name) {
                clashes.push(UserRepoClash {
                    name: name.clone(),
                    repository_layer: info.map.layer,
                    resolutions: agents
                        .iter()
                        .map(|a| (AgentId::new(a.id), clash_outcome(a)))
                        .collect(),
                });
            }
        }
        Ok(ViewOutcome {
            views,
            clashes,
            sync_status: self.sync_status()?,
        })
    }

    /// Active managed skills of one view, named from cached content (or
    /// the directory name when the snapshot is not cached yet).
    pub(crate) fn managed_from(
        &self,
        scope: &Scope,
        managed: &mut Vec<ManagedSkill>,
        info: &mut BTreeMap<String, ManagedInfo>,
    ) {
        let Ok(merged) = scope.merge() else {
            return;
        };
        let cache = self.skillmod().store().cache();
        let mut named = Vec::new();
        let mut targets: BTreeMap<(String, String), PathBuf> = BTreeMap::new();
        for map in &merged.maps {
            let Some(repo) = merged.repos.get(&map.decl.repo) else {
                continue;
            };
            let content = self.cached_content(repo).ok().flatten();
            let (name, root) = match &content {
                Some(content) => match mapping_name(content, &map.decl) {
                    Ok(name) => (name, content.root().to_path_buf()),
                    Err(_) => continue,
                },
                None => {
                    let Some(name) = map.decl.dir.file_name() else {
                        continue;
                    };
                    if SkillName::new(name).is_err() {
                        continue;
                    }
                    (
                        name.to_owned(),
                        cache
                            .entry_dir(&repo.decl.path, &repo.decl.version)
                            .join("files"),
                    )
                }
            };
            targets.insert(
                (map.decl.repo.to_string(), map.decl.dir.to_string()),
                crate::util::join_slash(&root, map.decl.dir.as_str()),
            );
            named.push(NamedMap {
                name,
                map: map.clone(),
            });
        }
        let mappings = merge_mappings(&named, &merged.disables);
        for (name, map) in &mappings.active {
            let Some(repo) = merged.repos.get(&map.decl.repo) else {
                continue;
            };
            let Ok(skill_name) = SkillName::new(name) else {
                continue;
            };
            let origin = match (scope.kind, map.layer) {
                (ScopeKind::User, _) | (_, Layer::User) => ManagedOrigin::UserLayer,
                (_, Layer::Local) => ManagedOrigin::LocalLayer,
                _ => ManagedOrigin::RepositoryLayer,
            };
            let target = targets
                .get(&(map.decl.repo.to_string(), map.decl.dir.to_string()))
                .cloned()
                .unwrap_or_default();
            managed.push(ManagedSkill {
                name: skill_name,
                origin,
                source: ManagedSource {
                    repo: map.decl.repo.to_string(),
                    version: repo
                        .replace
                        .is_none()
                        .then(|| repo.decl.version.to_string()),
                    dir: map.decl.dir.to_string(),
                    replacement: repo.replace.as_ref().map(|r| r.dir.clone()),
                },
                target,
            });
            info.insert(
                name.clone(),
                ManagedInfo {
                    map: map.clone(),
                    repo: repo.clone(),
                },
            );
        }
    }
}

/// How `agent` resolves a user/repository clash.
fn clash_outcome(agent: &AgentSpec) -> ClashOutcome {
    match agent.clash_rule {
        Fact::Known(ClashRule::Precedence { tiers }) => {
            let user = tiers.iter().position(|t| *t == Tier::User);
            let project = tiers.iter().position(|t| *t == Tier::Project);
            match (user, project) {
                (Some(u), Some(p)) if u < p => ClashOutcome::UserWins,
                (Some(_), Some(_)) => ClashOutcome::RepositoryWins,
                (Some(_), None) => ClashOutcome::UserWins,
                (None, Some(_)) => ClashOutcome::RepositoryWins,
                (None, None) => ClashOutcome::Unknown,
            }
        }
        Fact::Known(ClashRule::ShowsAll) => ClashOutcome::BothLoaded,
        Fact::Known(ClashRule::VariesBySurface) => ClashOutcome::VariesBySurface,
        Fact::Unknown => ClashOutcome::Unknown,
    }
}

/// The actions for every entry; the first action of a non-active entry is
/// the suggested fix.
fn actions_for(
    view: &EffectiveView,
    repo_info: &BTreeMap<String, ManagedInfo>,
    user_info: &BTreeMap<String, ManagedInfo>,
) -> Vec<EntryActions> {
    let mut out = Vec::new();
    for entry in &view.entries {
        let reveal = EntryAction::Reveal {
            path: entry.location.path.clone(),
        };
        let broken = matches!(entry.status, EntryStatus::BrokenLink { .. });
        let mut actions: Vec<EntryAction> = Vec::new();
        let info = match entry.origin {
            Origin::RepositoryLayer | Origin::LocalLayer => repo_info.get(&entry.name),
            Origin::UserLayer => user_info.get(&entry.name),
            _ => None,
        };
        if entry.origin.is_managed() {
            let Some(info) = info else {
                // Owned but no longer in any manifest: a sync prunes it.
                actions.push(EntryAction::Resync);
                actions.push(reveal);
                out.push(EntryActions {
                    entry: entry.id,
                    actions,
                });
                continue;
            };
            let name = entry.name.clone();
            let layer = info.map.layer;
            let repo = info.map.decl.repo.clone();
            let change_version =
                (info.repo.replace.is_none()).then(|| EntryAction::ChangeVersion {
                    repo: repo.clone(),
                    layer: info.repo.owner,
                    current: info.repo.decl.version.clone(),
                });
            let remove = EntryAction::Remove {
                name: name.clone(),
                layer,
            };
            let disable_for_me = (layer == Layer::Repository)
                .then(|| EntryAction::DisableForMe { name: name.clone() });
            match &entry.status {
                EntryStatus::BrokenLink { .. } => actions.push(EntryAction::Resync),
                EntryStatus::Invalid { .. } => actions.extend(change_version.clone()),
                EntryStatus::Shadowed { .. } | EntryStatus::Duplicate { .. }
                    if !matches!(
                        entry.status,
                        EntryStatus::Duplicate {
                            same_target: true,
                            ..
                        }
                    ) =>
                {
                    actions.extend(disable_for_me.clone());
                    actions.push(remove.clone());
                }
                _ => {}
            }
            actions.extend(change_version);
            if info.repo.replace.is_none() {
                actions.push(EntryAction::ShowDiff {
                    repo: repo.clone(),
                    from: info.repo.decl.version.clone(),
                });
            }
            match layer {
                Layer::Repository => actions.push(EntryAction::MoveToLayer {
                    name: name.clone(),
                    from: Layer::Repository,
                    to: Layer::Local,
                }),
                Layer::Local => actions.push(EntryAction::MoveToLayer {
                    name: name.clone(),
                    from: Layer::Local,
                    to: Layer::Repository,
                }),
                Layer::User => {}
            }
            actions.extend(disable_for_me);
            actions.push(remove);
            actions.push(EntryAction::EditReplacement {
                repo,
                current: info.repo.replace.as_ref().map(|r| r.layer),
            });
            actions.push(reveal);
        } else {
            match entry.origin {
                Origin::UnmanagedProject | Origin::UnmanagedUser if !broken => {
                    actions.push(EntryAction::Adopt {
                        path: entry.location.path.clone(),
                    });
                }
                _ => {}
            }
            actions.push(reveal);
        }
        let mut unique: Vec<EntryAction> = Vec::new();
        for action in actions {
            if !unique.contains(&action) {
                unique.push(action);
            }
        }
        out.push(EntryActions {
            entry: entry.id,
            actions: unique,
        });
    }
    out
}
