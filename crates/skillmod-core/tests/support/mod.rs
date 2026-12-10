//! Shared fixture for core integration tests: a temp root with fake user
//! directories, a `tools` source repository tagged `v1.0.0` with `review`
//! and `lint`, and an empty `consumer` repository.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use skillmod_core::env::EnvOptions;
use skillmod_core::ops::get::GetRequest;
use skillmod_core::store::manifest::SkillDir;
use skillmod_core::store::{GitUrl, Layer, RepoPath, UserDirs, VersionQuery};
use skillmod_core::{Preconditions, Skillmod, Task, Workspace};

pub struct Fixture {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub skillmod: Skillmod,
    pub source: PathBuf,
    pub consumer: PathBuf,
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.test")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.test")
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn skill(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n")
}

impl Fixture {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let dirs = UserDirs::new(
            home,
            root.join("cache"),
            root.join("config"),
            root.join("state"),
        );
        let skillmod = Skillmod::new(EnvOptions {
            dirs: Some(dirs),
            ..EnvOptions::default()
        })
        .unwrap();
        let source = root.join("tools");
        write(
            &source.join("skills/review/SKILL.md"),
            &skill("review", "Reviews"),
        );
        write(
            &source.join("skills/lint/SKILL.md"),
            &skill("lint", "Lints"),
        );
        git(&root, &["init", "-q", "tools"]);
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "v1"]);
        git(&source, &["tag", "v1.0.0"]);
        let consumer = root.join("consumer");
        git(&root, &["init", "-q", "consumer"]);
        Fixture {
            _tmp: tmp,
            root,
            skillmod,
            source,
            consumer,
        }
    }

    pub fn workspace(&self) -> Workspace {
        self.skillmod.open(&self.consumer).unwrap()
    }

    pub fn init(&self) -> Workspace {
        self.skillmod
            .init(&self.consumer, Default::default(), &Task::new())
            .unwrap();
        self.workspace()
    }

    pub fn get(&self, ws: &Workspace, layer: Layer, dirs: &[&str]) -> skillmod_core::EditBatch {
        ws.get(
            GetRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::parse("v1.0.0").unwrap(),
                git: Some(GitUrl::parse(&self.source.to_string_lossy()).unwrap()),
                skills: Vec::new(),
                dirs: dirs.iter().map(|d| SkillDir::new(d).unwrap()).collect(),
                layer,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap()
        .edits
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // The snapshot cache is read-only; make it removable (portable
        // `chmod -R u+w`, also clearing the Windows read-only attribute).
        fn writable(path: &Path) {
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
                    writable(&entry.path());
                }
            }
        }
        writable(&self.root.join("cache"));
    }
}
