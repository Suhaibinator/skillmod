//! Shared helpers for the integration tests. Every test works inside its
//! own temporary directory; nothing touches the real home directory.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

/// `SKILL.md` text with `name` and `description`.
pub fn skill_text(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n# {name}\n")
}

/// Creates `<parent>/<dir_name>/SKILL.md` declaring `name`.
pub fn write_skill_named(parent: &Path, dir_name: &str, name: &str, description: &str) -> PathBuf {
    let dir = parent.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), skill_text(name, description)).unwrap();
    dir
}

/// Creates `<parent>/<name>/SKILL.md`.
pub fn write_skill(parent: &Path, name: &str, description: &str) -> PathBuf {
    write_skill_named(parent, name, name, description)
}

/// Canonical form of an existing path.
pub fn canon(path: &Path) -> PathBuf {
    // Strips the Windows verbatim prefix like the crate does.
    dunce::canonicalize(path).unwrap()
}

/// A canonical temporary directory (macOS temp dirs live behind
/// `/var -> /private/var`).
pub struct Tmp {
    _dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Tmp {
    pub fn new() -> Tmp {
        let dir = tempfile::tempdir().unwrap();
        let path = canon(dir.path());
        Tmp { _dir: dir, path }
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }

    pub fn mkdir(&self, rel: &str) -> PathBuf {
        let p = self.join(rel);
        fs::create_dir_all(&p).unwrap();
        p
    }
}

/// Creates a directory symlink (Unix) or junction (Windows) using the
/// crate's primitive.
pub fn link(link: &Path, target: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    skillmod_project::projection::create_dir_link(link, target).unwrap();
}

/// True if `git` can be run.
pub fn have_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `git init` in `dir` with an isolated configuration.
pub fn git_init(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["init", "-q"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join(".no-global-gitconfig"))
        .status()
        .unwrap();
    assert!(status.success());
}

/// Every path below `root` (relative, sorted), not following links.
pub fn tree(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            out.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(path);
            }
        }
    }
    out.sort();
    out
}
