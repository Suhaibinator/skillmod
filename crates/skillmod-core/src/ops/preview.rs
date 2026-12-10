//! Preview as a teammate (spec §5.4.1, data D21): what a teammate's agent
//! would see in this repository after cloning it and running `sync`.
//!
//! The result is a [`TeammatePreview`], a different type from
//! [`crate::ViewOutcome`], so a front end can't show it as the user's own
//! view by mistake. It is computed from the committed `skill.mod` only (as
//! on disk now, which is what the user would commit) and from skill folders
//! committed to the repository (Git `HEAD`). The local layer, the user
//! layer, unmanaged user-level skills, untracked folders, and this user's
//! own links are all left out. It has no actions: it is read-only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use skillmod_project::agents::{AGENTS, resolve_agents};
use skillmod_project::projection::{ProjectionScope, plan_projection};
use skillmod_project::view::{TeammateView, TeammateViewInputs, compute_teammate_view};
use skillmod_project::{AgentId, AgentSpec};
use skillmod_store::manifest::Revision;

use crate::error::{CoreError, Result};
use crate::task::{Phase, ProgressEvent, Task};
use crate::workspace::Workspace;

/// Inputs to [`Workspace::teammate_preview`].
#[derive(Clone, Debug, Default)]
pub struct TeammatePreviewRequest {
    /// Agents to preview; empty means every enabled agent (and, if none is
    /// enabled, every agent in the table).
    pub agents: Vec<AgentId>,
}

/// Result of [`Workspace::teammate_preview`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TeammatePreview {
    /// One preview per requested agent, in table order.
    pub views: Vec<TeammateView>,
    /// Revision of the `skill.mod` the preview was computed from.
    pub committed_revision: Revision,
    /// False when Git couldn't list the committed files (not a Git work
    /// tree, or no commit yet). Then no folder in the agents' project
    /// directories is shown, only the committed layer's skills.
    pub tracked_known: bool,
}

impl Workspace {
    /// Computes the teammate preview for each agent (see the module
    /// documentation). Offline and read-only. Each teammate is assumed to
    /// enable the same agents as this user, plus the previewed agent, so
    /// links land in the directories this user's sync would choose.
    pub fn teammate_preview(
        &self,
        request: TeammatePreviewRequest,
        task: &Task,
    ) -> Result<TeammatePreview> {
        task.check()?;
        task.report(ProgressEvent::Phase(Phase::Reading));
        let root = self.root().ok_or(CoreError::NoRepository)?;
        let root = crate::util::canonical_or_clean(root);
        let enabled = self.skillmod().enabled_agents()?;
        let agents: Vec<&'static AgentSpec> = if request.agents.is_empty() {
            if enabled.is_empty() {
                AGENTS.iter().collect()
            } else {
                enabled.clone()
            }
        } else {
            resolve_agents(&request.agents)?
        };

        // The committed layer alone, named from cached content.
        let scope = self.repo_scope(true)?.ok_or(CoreError::NoRepository)?;
        let committed_revision = scope
            .layer(skillmod_store::Layer::Repository)
            .map(|l| l.doc.revision.clone())
            .unwrap_or_else(Revision::absent);
        let mut committed = Vec::new();
        let mut info = BTreeMap::new();
        self.managed_from(&scope, &mut committed, &mut info);

        let mut project_dirs: Vec<&str> = agents
            .iter()
            .flat_map(|a| a.project_dirs.iter().map(|d| d.path))
            .collect();
        project_dirs.sort_unstable();
        project_dirs.dedup();
        let tracked = committed_files(self.skillmod().git_program(), &root, &project_dirs);
        let tracked_known = tracked.is_some();
        let tracked = tracked.unwrap_or_default();

        let projection_scope = ProjectionScope::Repository { root: root.clone() };
        let ownership = self
            .skillmod()
            .linker()
            .ownership(&projection_scope)
            .ok()
            .into_iter()
            .collect::<Vec<_>>();
        let mut views = Vec::new();
        for agent in &agents {
            task.check()?;
            let mut planned_for: Vec<&AgentSpec> = enabled.clone();
            if !planned_for.iter().any(|a| a.id == agent.id) {
                planned_for.push(agent);
            }
            let plan = plan_projection(&projection_scope, &planned_for);
            let link_dirs: Vec<PathBuf> = plan.dirs.iter().map(|d| d.absolute.clone()).collect();
            views.push(compute_teammate_view(&TeammateViewInputs {
                agent,
                repo_root: &root,
                committed: &committed,
                link_dirs: &link_dirs,
                ownership: &ownership,
                tracked: &tracked,
            })?);
        }
        Ok(TeammatePreview {
            views,
            committed_revision,
            tracked_known,
        })
    }
}

/// Absolute paths of the files committed at `HEAD` under `dirs` (relative
/// project skill directories). `None` if Git can't tell (not a work tree,
/// no commit yet, Git missing).
fn committed_files(git: &Path, root: &Path, dirs: &[&str]) -> Option<BTreeSet<PathBuf>> {
    let output = Command::new(git)
        .arg("-C")
        .arg(root)
        // Paths and pathspecs are relative to `root`, which may be a
        // sub-directory of the work tree.
        .args(["ls-tree", "-r", "-z", "--name-only", "HEAD", "--"])
        .args(dirs)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        output
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| crate::util::join_slash(root, &String::from_utf8_lossy(p)))
            .collect(),
    )
}
