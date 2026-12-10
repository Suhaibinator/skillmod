//! Discovering skills inside a snapshot or working tree.
//!
//! Front ends let users choose skills by name; the manifest always records
//! the directory. A name that occurs at more than one directory must be
//! selected by directory.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{ProjectError, Result};
use crate::fsutil;
use crate::skill::{NameCheck, SKILL_FILE, SkillDoc, SkillName, read_skill_dir};

/// Bounds for a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanLimits {
    /// Maximum directory depth below the root (root is depth 0). Default 8.
    pub max_depth: usize,
    /// Maximum number of directories visited. Default 10 000.
    pub max_dirs: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        ScanLimits {
            max_depth: 8,
            max_dirs: 10_000,
        }
    }
}

/// One `SKILL.md` found by a scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundSkill {
    /// Slash-separated directory relative to the scan root (`"."` for the
    /// root itself).
    pub dir: String,
    /// The parsed file (may be invalid).
    pub doc: SkillDoc,
}

/// Every skill found under a root.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotScan {
    /// Found skills, sorted by directory.
    pub skills: Vec<FoundSkill>,
    /// True if a limit stopped the scan early.
    pub truncated: bool,
}

/// Walks `root` for `SKILL.md` files, skipping `.git/` and never following
/// symlinks. Directories are scanned beneath a skill too (a repository may
/// nest skills), within the limits.
pub fn scan_skills(root: &Path, limits: ScanLimits) -> Result<SnapshotScan> {
    let meta = fs::metadata(root).map_err(|e| ProjectError::io(root, e))?;
    if !meta.is_dir() {
        return Err(ProjectError::io(
            root,
            std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory"),
        ));
    }
    let mut scan = SnapshotScan::default();
    // Breadth-first, so a directory-count limit cuts the deepest parts of
    // the tree first.
    let mut queue: VecDeque<(PathBuf, Vec<String>)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), Vec::new()));
    let mut visited = 0usize;
    while let Some((dir, rel)) = queue.pop_front() {
        if visited >= limits.max_dirs {
            scan.truncated = true;
            break;
        }
        visited += 1;

        let skill_file = dir.join(SKILL_FILE);
        if let Ok(m) = fs::symlink_metadata(&skill_file)
            && m.is_file()
        {
            scan.skills.push(FoundSkill {
                dir: if rel.is_empty() {
                    ".".to_owned()
                } else {
                    rel.join("/")
                },
                doc: read_skill_dir(&dir, NameCheck::Skip)?,
            });
        }

        let mut children = Vec::new();
        let entries = fs::read_dir(&dir).map_err(|e| ProjectError::io(&dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| ProjectError::io(&dir, e))?;
            let file_type = entry
                .file_type()
                .map_err(|e| ProjectError::io(entry.path(), e))?;
            if !file_type.is_dir() || file_type.is_symlink() {
                continue;
            }
            // Junctions report as directories on some platforms; check
            // explicitly without following.
            if let Ok(m) = fs::symlink_metadata(entry.path())
                && fsutil::is_link(&m)
            {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue; // not representable in a manifest
            };
            if name == ".git" {
                continue;
            }
            children.push(name);
        }
        if rel.len() >= limits.max_depth {
            if !children.is_empty() {
                scan.truncated = true;
            }
            continue;
        }
        children.sort();
        for name in children {
            let mut child_rel = rel.clone();
            child_rel.push(name.clone());
            queue.push_back((dir.join(&name), child_rel));
        }
    }
    if !queue.is_empty() {
        scan.truncated = true;
    }
    scan.skills.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(scan)
}

impl SnapshotScan {
    /// Selects one directory per requested name, in request order. Only
    /// valid skills are candidates. Fails with
    /// [`crate::ProjectError::AmbiguousName`] or
    /// [`crate::ProjectError::NameNotFound`].
    pub fn select_by_name(&self, names: &[SkillName]) -> Result<Vec<&FoundSkill>> {
        let mut selected = Vec::with_capacity(names.len());
        for name in names {
            let candidates: Vec<&FoundSkill> = self
                .skills
                .iter()
                .filter(|s| s.doc.is_valid() && s.doc.name.as_deref() == Some(name.as_str()))
                .collect();
            match candidates.as_slice() {
                [] => {
                    return Err(ProjectError::NameNotFound {
                        name: name.to_string(),
                    });
                }
                [one] => selected.push(*one),
                many => {
                    return Err(ProjectError::AmbiguousName {
                        name: name.to_string(),
                        dirs: many.iter().map(|s| s.dir.clone()).collect(),
                    });
                }
            }
        }
        Ok(selected)
    }

    /// The skill at `dir`, if any.
    pub fn find_dir(&self, dir: &str) -> Option<&FoundSkill> {
        self.skills.iter().find(|s| s.dir == dir)
    }
}
