//! Adopting an unmanaged skill into a manifest (desktop app).

use std::path::PathBuf;

use skillmod_store::git::GitUrl;
use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath, VersionQuery};

use serde::Serialize;
use skillmod_project::SkillName;
use skillmod_project::scan::{ScanLimits, scan_skills};
use skillmod_project::skill::{NameCheck, read_skill_dir};
use skillmod_store::hash::hash_dir;

use super::get::{GetOutcome, GetRequest};
use crate::edit::Preconditions;
use crate::error::{CoreError, Result};
use crate::task::Task;
use crate::workspace::Workspace;

/// Inputs to [`Workspace::adopt`].
///
/// An unmanaged skill is a plain directory in an agent's skill directory.
/// Skillmod only manages skills that come from a Git repository, so
/// adopting means: declare (or reuse) the repository that holds the skill,
/// map its directory, and replace the unmanaged copy with a managed link.
#[derive(Clone, Debug)]
pub struct AdoptRequest {
    /// The unmanaged skill directory (from the effective view).
    pub path: PathBuf,
    /// Repository that holds the skill.
    pub repo: RepoPath,
    /// Version to pin.
    pub query: VersionQuery,
    /// Source URL (required unless the view already declares `repo`).
    pub git: Option<GitUrl>,
    /// Directory of the skill in the repository; when `None`, found by
    /// scanning the snapshot for the unmanaged skill's name.
    pub dir: Option<SkillDir>,
    /// Layer to record it in.
    pub layer: Layer,
    /// Move the unmanaged directory to Skillmod's backups
    /// (`<state>/backups/<workspace>/<timestamp>/<name>`, see
    /// [`Workspace::adopt_backup_path`]) so the managed link can take its
    /// place. Without this the next sync reports an unmanaged collision.
    /// Skillmod never deletes unmanaged content, and never leaves the backup
    /// next to the original or anywhere an agent reads.
    pub move_aside: bool,
    /// Revision expectations.
    pub expect: Preconditions,
}

/// Result of [`Workspace::adopt`].
#[derive(Clone, Debug, Serialize)]
pub struct AdoptOutcome {
    /// The underlying `get`.
    pub get: GetOutcome,
    /// Where the unmanaged copy was moved, if it was.
    pub moved_to: Option<PathBuf>,
    /// True if the snapshot's skill differs from the unmanaged copy
    /// (compared by tree hash), so the user can be warned.
    pub content_differs: bool,
}

impl Workspace {
    /// Where [`Workspace::adopt`] moves an unmanaged skill directory:
    /// `<state>/backups/<workspace folder or "user">/<timestamp>/<name>`.
    /// The state directory is Skillmod's own, outside every directory an
    /// agent reads.
    pub fn adopt_backup_path(&self, path: &std::path::Path) -> PathBuf {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "skill".to_owned());
        let workspace = self
            .root()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "user".to_owned());
        let base = self
            .skillmod()
            .dirs()
            .state
            .join("backups")
            .join(workspace)
            .join(skillmod_store::Timestamp::now().0.to_string());
        // Never reuse a backup folder.
        let mut dir = base.clone();
        let mut n = 1;
        while dir.join(&name).exists() {
            n += 1;
            dir = base.with_file_name(format!(
                "{}-{n}",
                base.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ));
        }
        dir.join(name)
    }

    /// Adopts an unmanaged skill (see [`AdoptRequest`]). Does not sync.
    pub fn adopt(&self, request: AdoptRequest, task: &Task) -> Result<AdoptOutcome> {
        task.check()?;
        let meta = std::fs::symlink_metadata(&request.path)
            .map_err(|e| crate::util::io_err(&request.path, e))?;
        if !meta.is_dir() {
            return Err(CoreError::InvalidRequest(format!(
                "{} is not an unmanaged skill directory",
                request.path.display()
            )));
        }
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        let (resolved, entry) =
            self.fetch_query(&request.repo, &url, &request.query, false, task)?;
        let dir = match request.dir.clone() {
            Some(dir) => dir,
            None => {
                let doc = read_skill_dir(&request.path, NameCheck::Skip)?;
                let name = doc
                    .name
                    .as_deref()
                    .and_then(|n| SkillName::new(n).ok())
                    .or_else(|| {
                        request
                            .path
                            .file_name()
                            .and_then(|n| SkillName::new(&n.to_string_lossy()).ok())
                    })
                    .ok_or_else(|| {
                        CoreError::InvalidRequest(format!(
                            "{} has no valid skill name; give the directory to adopt",
                            request.path.display()
                        ))
                    })?;
                let scan = scan_skills(&entry.dir, ScanLimits::default())?;
                let found = scan.select_by_name(std::slice::from_ref(&name))?;
                SkillDir::new(&found[0].dir)?
            }
        };
        let snapshot_dir = crate::util::join_slash(&entry.dir, dir.as_str());
        let content_differs = match (hash_dir(&request.path), hash_dir(&snapshot_dir)) {
            (Ok(a), Ok(b)) => a != b,
            _ => true,
        };
        let get = self.get(
            GetRequest {
                repo: request.repo.clone(),
                query: VersionQuery::Exact(resolved.version.clone()),
                git: request.git.clone(),
                skills: Vec::new(),
                dirs: vec![dir],
                layer: request.layer,
                offline: false,
                expect: request.expect.clone(),
            },
            task,
        )?;
        let moved_to = if request.move_aside {
            let target = self.adopt_backup_path(&request.path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| crate::util::io_err(parent, e))?;
            }
            std::fs::rename(&request.path, &target)
                .map_err(|e| crate::util::io_err(&request.path, e))?;
            Some(target)
        } else {
            None
        };
        Ok(AdoptOutcome {
            get,
            moved_to,
            content_differs,
        })
    }
}
