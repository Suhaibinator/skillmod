//! Shared helpers for integration tests: real Git repositories in temporary
//! directories, run with a fixed identity and no system or global config.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use skillmod_store::{
    CommitId, GitOptions, GitSource, GitUrl, Limits, RepoPath, Store, UserDirs, Version,
};

/// Whether `git` can be run. Tests that need it return early otherwise.
pub fn have_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Skips the calling test when Git is unavailable.
#[macro_export]
macro_rules! require_git {
    () => {
        if !support::have_git() {
            eprintln!("git is not installed; skipping");
            return;
        }
    };
}

/// A source repository with a working tree.
pub struct TestRepo {
    pub dir: PathBuf,
    home: PathBuf,
}

impl TestRepo {
    /// `git init` in `<parent>/<name>` with a fixed identity.
    pub fn new(parent: &Path, name: &str) -> TestRepo {
        let dir = parent.join(name);
        let home = parent.join(format!(".home-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let repo = TestRepo { dir, home };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn command(&self, args: &[&str], date: Option<&str>) -> Command {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("gitconfig"))
            .env("HOME", &self.home)
            .env("GIT_AUTHOR_NAME", "Skillmod Test")
            .env("GIT_AUTHOR_EMAIL", "skillmod@example.invalid")
            .env("GIT_COMMITTER_NAME", "Skillmod Test")
            .env("GIT_COMMITTER_EMAIL", "skillmod@example.invalid")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        let date = date.unwrap_or("2025-01-01T00:00:00Z");
        command
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date);
        command
    }

    /// Runs git and returns trimmed stdout; panics on failure.
    pub fn git(&self, args: &[&str]) -> String {
        let output = self.command(args, None).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Writes a file relative to the work tree.
    pub fn write(&self, path: &str, contents: &str) {
        let full = self.dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, contents).unwrap();
    }

    /// Writes a `SKILL.md` for `name` under `dir`.
    pub fn skill(&self, dir: &str, name: &str) {
        self.write(
            &format!("{dir}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: The {name} skill\n---\n"),
        );
    }

    /// Commits everything at `date` (RFC 3339) and returns the commit ID.
    pub fn commit(&self, message: &str, date: &str) -> String {
        self.git(&["add", "-A"]);
        let output = self
            .command(
                &["commit", "-q", "--allow-empty", "-m", message],
                Some(date),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "commit failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        self.head()
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn tag(&self, name: &str) {
        self.git(&["tag", name]);
    }

    pub fn tag_at(&self, name: &str, target: &str) {
        self.git(&["tag", name, target]);
    }

    /// Moves a tag to HEAD.
    pub fn move_tag(&self, name: &str) {
        self.git(&["tag", "-f", name]);
    }

    pub fn url(&self) -> GitUrl {
        GitUrl::parse(self.dir.to_str().unwrap()).unwrap()
    }

    pub fn commit_id(&self, rev: &str) -> CommitId {
        CommitId::parse(&self.git(&["rev-parse", rev])).unwrap()
    }
}

/// A fresh set of user directories under `root`.
pub fn user_dirs(root: &Path) -> UserDirs {
    UserDirs::new(
        root.join("home"),
        root.join("cache"),
        root.join("config"),
        root.join("state"),
    )
}

pub fn store(root: &Path) -> Store {
    Store::new(user_dirs(root), "git", Limits::default())
}

pub fn source(url: GitUrl, vcs: &Path, offline: bool, limits: Limits) -> GitSource {
    GitSource::new(
        url,
        GitOptions {
            program: PathBuf::from("git"),
            vcs_dir: vcs.to_path_buf(),
            offline,
            limits,
        },
    )
}

pub fn repo_path(s: &str) -> RepoPath {
    RepoPath::new(s).unwrap()
}

pub fn version(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// Restores write permission so `TempDir` can clean up read-only cache
/// entries.
pub fn make_writable(root: &Path) {
    fn walk(path: &Path) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(path, perms);
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(path)
        {
            for entry in entries.flatten() {
                walk(&entry.path());
            }
        }
    }
    walk(root);
}

/// A `file://` URL for an absolute local path: `file:///tmp/x` on Unix,
/// `file:///C:/x` on Windows (a drive letter right after `//` would be
/// read as a host).
pub fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

/// Creates a directory symlink (Unix) or a directory junction (Windows,
/// via `mklink /J`, which needs no special privilege).
pub fn dir_link(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // cmd reads a `/` inside a path as the start of an option.
        let link: PathBuf = link.components().collect();
        let target: PathBuf = target.components().collect();
        let status = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J {}", link.display());
    }
}

/// A temporary directory that makes its contents writable before removal.
pub struct Temp(pub tempfile::TempDir);

impl Temp {
    pub fn new() -> Temp {
        Temp(tempfile::tempdir().unwrap())
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        make_writable(self.0.path());
    }
}
