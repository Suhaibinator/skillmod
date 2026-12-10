//! Fixtures shared by the GPUI tests: a source repository with skills, a
//! consumer repository, and a headless app window over them.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use skillmod_app::{AppOptions, SkillmodApp};
use skillmod_core::env::EnvOptions;
use skillmod_core::ops::get::GetRequest;
use skillmod_core::ops::sync::SyncRequest;
use skillmod_core::project::AgentId;
use skillmod_core::skillmod::AgentsRequest;
use skillmod_core::store::manifest::SkillDir;
use skillmod_core::store::{GitUrl, Layer, RepoPath, UserDirs, VersionQuery};
use skillmod_core::{Preconditions, Skillmod, Task};

pub fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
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
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub struct Fixture {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub skillmod: Skillmod,
    pub consumer: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(self.root.join("cache"))
            .status();
    }
}

/// A source with `review` and `lint` tagged v1.0.0, and a consumer
/// repository. With `setup`, Claude Code is enabled and the consumer's team
/// file maps `review`, synced and committed.
pub fn fixture(setup: bool) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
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
        "---\nname: review\ndescription: Reviews diffs\n---\n",
    );
    write(
        &source.join("skills/lint/SKILL.md"),
        "---\nname: lint\ndescription: Lints code\n---\n",
    );
    git(&root, &["init", "-q", "tools"]);
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "v1"]);
    git(&source, &["tag", "v1.0.0"]);
    let consumer = root.join("product");
    git(&root, &["init", "-q", "product"]);
    write(&consumer.join("README.md"), "x\n");
    if setup {
        skillmod
            .agents(AgentsRequest {
                enable: vec![AgentId::new("claude")],
                disable: Vec::new(),
            })
            .unwrap();
        skillmod
            .init(&consumer, Default::default(), &Task::new())
            .unwrap();
        let ws = skillmod.open(&consumer).unwrap();
        ws.get(
            GetRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::parse("v1.0.0").unwrap(),
                git: Some(GitUrl::parse(&source.to_string_lossy()).unwrap()),
                skills: Vec::new(),
                dirs: vec![SkillDir::new("skills/review").unwrap()],
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
        ws.sync(SyncRequest::default(), &Task::new()).unwrap();
        git(
            &consumer,
            &["add", "-A", "skill.mod", "skill.sum", "README.md"],
        );
        git(&consumer, &["commit", "-q", "-m", "skills"]);
        skillmod.add_watched_repository(&consumer).unwrap();
    }
    Fixture {
        _tmp: tmp,
        root,
        skillmod,
        consumer,
    }
}

pub fn open<'a>(
    cx: &'a mut TestAppContext,
    fx: &Fixture,
) -> (Entity<SkillmodApp>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_component::init(cx);
        skillmod_app::actions::bind_keys(cx);
    });
    let skillmod = fx.skillmod.clone();
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<SkillmodApp>>>> = Default::default();
    let out = slot.clone();
    let (_root, vcx) = cx.add_window_view(move |window, cx| {
        let app = cx.new(|cx| {
            SkillmodApp::new(
                skillmod,
                AppOptions {
                    open_path: None,
                    no_background_polling: true,
                },
                window,
                cx,
            )
        });
        window.focus(&app.read(cx).focus);
        *out.borrow_mut() = Some(app.clone());
        gpui_component::Root::new(app, window, cx)
    });
    let view = slot.borrow_mut().take().unwrap();
    settle(vcx);
    (view, vcx)
}

pub fn app_prefs(fx: &Fixture) -> skillmod_app::prefs::Prefs {
    skillmod_app::prefs::Prefs::load(&fx.skillmod.dirs().state)
}

/// Lets background core work finish (it does real Git and file I/O).
pub fn settle(cx: &mut VisualTestContext) {
    for _ in 0..40 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    cx.run_until_parked();
}
