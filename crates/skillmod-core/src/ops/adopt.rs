//! Adopting an unmanaged skill into a manifest (desktop app).

use std::path::{Path, PathBuf};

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
use crate::util::io_err;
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
            if let Err(e) = move_dir(&request.path, &target) {
                // Put the manifests and sums back: a skill.mod mapping a
                // skill whose place is still taken would only fail the next
                // sync, and the caller gets no edits to undo.
                let _ = self.undo(&get.edits, &Task::new());
                return Err(e);
            }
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

/// Moves directory `from` to `to` (whose parent is created). A rename
/// across volumes (another drive on Windows, another file system on Unix)
/// fails, so then the tree is copied next to `to` first and the original
/// removed only once the copy is complete.
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    let parent = to.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_then_remove(from, to),
        Err(e) => Err(io_err(from, e)),
    }
}

fn copy_then_remove(from: &Path, to: &Path) -> Result<()> {
    let name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staging = to.with_file_name(format!(".{name}.partial-{}", std::process::id()));
    if let Err(e) = copy_tree(from, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    std::fs::rename(&staging, to).map_err(|e| {
        let _ = std::fs::remove_dir_all(&staging);
        io_err(to, e)
    })?;
    std::fs::remove_dir_all(from).map_err(|e| io_err(from, e))
}

/// Copies a directory tree, keeping symbolic links as links.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir(to).map_err(|e| io_err(to, e))?;
    for entry in std::fs::read_dir(from).map_err(|e| io_err(from, e))? {
        let entry = entry.map_err(|e| io_err(from, e))?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|e| io_err(&src, e))?;
        if kind.is_symlink() {
            let target = std::fs::read_link(&src).map_err(|e| io_err(&src, e))?;
            symlink_like(&src, &target, &dst)?;
        } else if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| io_err(&src, e))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn symlink_like(_src: &Path, target: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, dst).map_err(|e| io_err(dst, e))
}

#[cfg(windows)]
fn symlink_like(src: &Path, target: &Path, dst: &Path) -> Result<()> {
    use std::os::windows::fs::FileTypeExt;
    let dir = std::fs::symlink_metadata(src)
        .map(|m| m.file_type().is_symlink_dir())
        .map_err(|e| io_err(src, e))?;
    if dir {
        std::os::windows::fs::symlink_dir(target, dst)
    } else {
        std::os::windows::fs::symlink_file(target, dst)
    }
    .map_err(|e| io_err(dst, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_then_remove_moves_the_whole_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("review");
        std::fs::create_dir_all(from.join("scripts")).unwrap();
        std::fs::write(from.join("SKILL.md"), "---\nname: review\n---\n").unwrap();
        std::fs::write(from.join("scripts/run.sh"), "echo hi\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("SKILL.md", from.join("link")).unwrap();
        let to = tmp.path().join("backups/1/review");
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();

        copy_then_remove(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(
            std::fs::read_to_string(to.join("scripts/run.sh")).unwrap(),
            "echo hi\n"
        );
        #[cfg(unix)]
        assert_eq!(
            std::fs::read_link(to.join("link")).unwrap(),
            Path::new("SKILL.md")
        );
        // No staging folder left behind.
        let left: Vec<_> = std::fs::read_dir(to.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("review")]);
    }
}
