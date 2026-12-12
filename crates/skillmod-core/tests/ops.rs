//! Core operations the desktop app relies on: revision preconditions,
//! undo/redo, moving skills between layers, adopting unmanaged skills,
//! versions, and persisted sync status.

use skillmod_core::ops::adopt::AdoptRequest;
use skillmod_core::ops::disable::DisableRequest;
use skillmod_core::ops::get::{GetRequest, RepoChange};
use skillmod_core::ops::layers::MoveRequest;
use skillmod_core::ops::map::MapRequest;
use skillmod_core::ops::skills::VersionsRequest;
use skillmod_core::ops::sync::SyncRequest;
use skillmod_core::ops::update::UpdateRequest;
use skillmod_core::project::AgentId;
use skillmod_core::store::manifest::{Manifest, SkillDir};
use skillmod_core::store::{GitUrl, Layer, RepoPath, VersionQuery};
use skillmod_core::{CoreError, Preconditions, SyncStatus, Task};

mod support;

use support::{Fixture, git, skill, write};

#[test]
fn stale_preconditions_are_refused_and_nothing_is_written() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let snapshot = ws.snapshot().unwrap();
    let seen = snapshot.layers[0].document.revision.clone();

    // Someone edits skill.mod outside the app.
    let path = fx.consumer.join("skill.mod");
    let external = format!(
        "{}\n# edited elsewhere\n",
        std::fs::read_to_string(&path).unwrap()
    );
    std::fs::write(&path, &external).unwrap();

    let err = ws
        .disable(
            DisableRequest {
                name: "review".to_owned(),
                layer: Layer::Repository,
                expect: Preconditions::none().expect(Layer::Repository, seen),
            },
            &Task::new(),
        )
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
    assert_eq!(err.report().kind, skillmod_core::ErrorKind::Conflict);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
}

#[test]
fn undo_restores_exact_bytes_and_redo_reapplies() {
    let fx = Fixture::new();
    let ws = fx.init();
    let path = fx.consumer.join("skill.mod");
    let before = std::fs::read_to_string(&path).unwrap();
    let batch = fx.get(&ws, Layer::Repository, &["skills/review"]);
    assert_eq!(batch.edits.len(), 2, "manifest and sum");
    let after = std::fs::read_to_string(&path).unwrap();

    let redo = ws.undo(&batch, &Task::new()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert!(!fx.consumer.join("skill.sum").exists());

    let again = ws.undo(&redo, &Task::new()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after);

    // After an external edit, undo refuses and writes nothing.
    std::fs::write(&path, "skillmod 1\n").unwrap();
    let err = ws.undo(&again, &Task::new()).unwrap_err();
    assert!(matches!(err, CoreError::Conflict { .. }), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "skillmod 1\n");
}

#[test]
fn local_map_of_a_team_source_never_records_the_team_checksum() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    // A teammate committed skill.mod without skill.sum: the team's version
    // is waiting for someone's OK.
    std::fs::remove_file(fx.consumer.join("skill.sum")).unwrap();
    let ws = fx.workspace();
    let outcome = ws
        .map(
            MapRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                dir: SkillDir::new("skills/lint").unwrap(),
                layer: Layer::Local,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert_eq!(outcome.skill.name, "lint");
    assert_eq!(outcome.edits.edits.len(), 1, "only skill.local.mod");
    assert!(!fx.consumer.join("skill.sum").exists());
    assert!(!fx.consumer.join("skill.local.sum").exists());
    let local = std::fs::read_to_string(fx.consumer.join("skill.local.mod")).unwrap();
    assert!(
        local.contains("map example.com/acme/tools \"skills/lint\""),
        "{local}"
    );
    assert!(!local.contains("repo "), "{local}");
}

#[test]
fn changing_version_replaces_the_old_checksum_line() {
    let fx = Fixture::new();
    write(
        &fx.source.join("skills/review/SKILL.md"),
        &skill("review", "Reviews, better"),
    );
    git(&fx.source, &["commit", "-q", "-am", "v2"]);
    git(&fx.source, &["tag", "v1.1.0"]);
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let sum = fx.consumer.join("skill.sum");
    assert!(std::fs::read_to_string(&sum).unwrap().contains(" v1.0.0 "));
    let outcome = ws
        .get(
            GetRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::parse("v1.1.0").unwrap(),
                git: None,
                skills: Vec::new(),
                dirs: Vec::new(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(matches!(outcome.change, RepoChange::Updated { .. }));
    let text = std::fs::read_to_string(&sum).unwrap();
    assert!(text.contains(" v1.1.0 "), "{text}");
    assert!(!text.contains(" v1.0.0 "), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
    // Undo restores both files exactly.
    ws.undo(&outcome.edits, &Task::new()).unwrap();
    assert!(std::fs::read_to_string(&sum).unwrap().contains(" v1.0.0 "));
}

#[test]
fn update_replaces_the_old_checksum_line() {
    let fx = Fixture::new();
    write(
        &fx.source.join("skills/review/SKILL.md"),
        &skill("review", "Reviews, better"),
    );
    git(&fx.source, &["commit", "-q", "-am", "v1.1"]);
    git(&fx.source, &["tag", "v1.1.0"]);
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let sum = fx.consumer.join("skill.sum");
    let before = std::fs::read_to_string(&sum).unwrap();
    assert!(before.contains(" v1.0.0 "), "{before}");

    let outcome = ws.update(UpdateRequest::default(), &Task::new()).unwrap();
    assert_eq!(outcome.changes.len(), 1);
    let text = std::fs::read_to_string(&sum).unwrap();
    assert!(text.contains(" v1.1.0 "), "{text}");
    assert!(!text.contains(" v1.0.0 "), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
    // Undo restores the old line exactly.
    ws.undo(&outcome.edits, &Task::new()).unwrap();
    assert_eq!(std::fs::read_to_string(&sum).unwrap(), before);
}

#[test]
fn move_skill_between_committed_and_local() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review", "skills/lint"]);

    let moved = ws
        .move_skill(
            MoveRequest {
                name: "lint".to_owned(),
                from: Layer::Repository,
                to: Layer::Local,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(!moved.declaration_copied);
    let committed = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    let local = std::fs::read_to_string(fx.consumer.join("skill.local.mod")).unwrap();
    assert!(!committed.contains("skills/lint"), "{committed}");
    assert!(
        local.contains("map example.com/acme/tools \"skills/lint\""),
        "{local}"
    );
    // The local file is excluded from Git immediately.
    let exclude = std::fs::read_to_string(fx.consumer.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("/skill.local.mod"), "{exclude}");

    ws.move_skill(
        MoveRequest {
            name: "lint".to_owned(),
            from: Layer::Local,
            to: Layer::Repository,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    let committed = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(committed.contains("skills/lint"), "{committed}");
    // Mappings are written in skill-name order when names are known.
    let lint = committed.find("skills/lint").unwrap();
    let review = committed.find("skills/review").unwrap();
    assert!(lint < review, "{committed}");
}

#[test]
fn moving_to_committed_keeps_a_local_source_override() {
    let fx = Fixture::new();
    let ws = fx.init();
    // The team declares tools from `tools`; this clone overrides the same
    // version with a fork and maps `lint` from it.
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    git(&fx.root, &["clone", "-q", "tools", "fork"]);
    let fork = GitUrl::parse(&fx.root.join("fork").to_string_lossy()).unwrap();
    ws.get(
        GetRequest {
            repo: RepoPath::new("example.com/acme/tools").unwrap(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: Some(fork.clone()),
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/lint").unwrap()],
            layer: Layer::Local,
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    let tools = RepoPath::new("example.com/acme/tools").unwrap();
    // The local declaration wins when there is one, else the committed one.
    let effective = || {
        [
            ("skill.local.mod", Layer::Local),
            ("skill.mod", Layer::Repository),
        ]
        .into_iter()
        .find_map(|(file, layer)| {
            let text = std::fs::read_to_string(fx.consumer.join(file)).ok()?;
            let parsed = Manifest::parse(layer, None, &text).unwrap();
            parsed.manifest.repo(&tools).map(|d| d.source.clone())
        })
        .unwrap()
    };
    assert_eq!(effective(), fork);

    let moved = ws
        .move_skill(
            MoveRequest {
                name: "lint".to_owned(),
                from: Layer::Local,
                to: Layer::Repository,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(!moved.declaration_removed);
    assert_eq!(effective(), fork, "the move switched the source");
}

#[test]
fn local_only_declaration_is_copied_when_moving_to_committed() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Local, &["skills/review"]);
    let moved = ws
        .move_skill(
            MoveRequest {
                name: "review".to_owned(),
                from: Layer::Local,
                to: Layer::Repository,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(moved.declaration_copied);
    assert!(moved.declaration_removed);
    let committed = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(
        committed.contains("repo example.com/acme/tools v1.0.0"),
        "{committed}"
    );
    let sums = std::fs::read_to_string(fx.consumer.join("skill.sum")).unwrap();
    assert!(sums.contains("example.com/acme/tools v1.0.0 h1:"), "{sums}");
}

/// When the unmanaged copy can't be moved aside (here the backups folder is
/// read-only; across volumes a plain rename fails the same way), adopt
/// fails without leaving skill.mod mapping a skill whose place is still
/// taken.
#[cfg(unix)]
#[test]
fn adopt_that_cannot_move_aside_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let ws = fx.init();
    let mod_path = fx.consumer.join("skill.mod");
    let before = std::fs::read_to_string(&mod_path).unwrap();
    let unmanaged = fx.consumer.join(".claude/skills/review");
    write(&unmanaged.join("SKILL.md"), &skill("review", "Reviews"));
    let backups = fx.root.join("state/backups/consumer");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = ws.adopt(
        AdoptRequest {
            path: unmanaged.clone(),
            repo: RepoPath::new("example.com/acme/tools").unwrap(),
            query: VersionQuery::Latest,
            git: Some(GitUrl::parse(&fx.source.to_string_lossy()).unwrap()),
            dir: None,
            layer: Layer::Repository,
            move_aside: true,
            expect: Preconditions::none(),
        },
        &Task::new(),
    );
    std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err(), "{result:?}");
    assert!(unmanaged.join("SKILL.md").exists());
    assert_eq!(std::fs::read_to_string(&mod_path).unwrap(), before);
    assert!(!fx.consumer.join("skill.sum").exists());
}

#[test]
fn adopt_an_unmanaged_skill() {
    let fx = Fixture::new();
    let ws = fx.init();
    let unmanaged = fx.consumer.join(".claude/skills/review");
    write(&unmanaged.join("SKILL.md"), &skill("review", "Reviews"));
    let outcome = ws
        .adopt(
            AdoptRequest {
                path: unmanaged.clone(),
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::Latest,
                git: Some(GitUrl::parse(&fx.source.to_string_lossy()).unwrap()),
                dir: None,
                layer: Layer::Repository,
                move_aside: true,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert_eq!(outcome.get.change, RepoChange::Added);
    assert_eq!(outcome.get.mapped[0].dir.as_str(), "skills/review");
    assert!(!outcome.content_differs);
    let moved = outcome.moved_to.unwrap();
    assert!(moved.join("SKILL.md").exists());
    assert!(!unmanaged.exists());
    // The backup is under Skillmod's state directory, never next to the
    // original or inside a skills folder.
    assert!(
        moved.starts_with(fx.root.join("state").join("backups").join("consumer")),
        "{}",
        moved.display()
    );
    assert_eq!(moved.file_name().unwrap(), "review");
    assert!(!moved.starts_with(&fx.consumer));

    let synced = ws
        .sync(
            SyncRequest {
                agents: Some(vec![AgentId::new("claude")]),
                ..SyncRequest::default()
            },
            &Task::new(),
        )
        .unwrap();
    assert!(synced.is_success(), "{synced:?}");
    assert!(
        std::fs::symlink_metadata(&unmanaged)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn versions_and_sync_status() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    git(&fx.source, &["commit", "-q", "--allow-empty", "-m", "v1.1"]);
    git(&fx.source, &["tag", "v1.1.0"]);
    let versions = ws
        .versions(
            VersionsRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                git: None,
                offline: false,
            },
            &Task::new(),
        )
        .unwrap();
    let list: Vec<String> = versions
        .versions
        .iter()
        .map(|v| v.version.to_string())
        .collect();
    assert!(list.contains(&"v1.0.0".to_owned()) && list.contains(&"v1.1.0".to_owned()));
    assert_eq!(versions.latest.unwrap().version.as_str(), "v1.1.0");
    assert_eq!(
        versions.update_candidate.unwrap().version.as_str(),
        "v1.1.0"
    );

    assert_eq!(ws.sync_status().unwrap(), SyncStatus::Never);
    let outcome = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(outcome.is_success());
    let revisions = ws.revisions().unwrap();
    assert!(!ws.sync_status().unwrap().needs_sync(&revisions));

    // Breaking the manifest: the sync fails, is recorded, and the file stays.
    let path = fx.consumer.join("skill.mod");
    std::fs::write(&path, "skillmod 1\nmap example.com/acme/other \"x\"\n").unwrap();
    let outcome = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(!outcome.is_success());
    assert!(matches!(
        ws.sync_status().unwrap(),
        SyncStatus::Failed { .. }
    ));
    assert!(
        ws.sync_status()
            .unwrap()
            .needs_sync(&ws.revisions().unwrap())
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("example.com/acme/other")
    );

    // Watched repositories.
    let added = fx
        .skillmod
        .add_watched_repository(&fx.consumer.join(".git"))
        .unwrap();
    assert_eq!(added.root, fx.consumer);
    fx.skillmod.add_watched_repository(&fx.consumer).unwrap();
    assert_eq!(fx.skillmod.watched_repositories().unwrap().len(), 1);
    assert!(fx.skillmod.remove_watched_repository(&fx.consumer).unwrap());
    assert!(fx.skillmod.watched_repositories().unwrap().is_empty());
}

#[test]
fn cancelled_task_stops_before_writing() {
    let fx = Fixture::new();
    let ws = fx.init();
    let task = Task::new();
    task.cancel_token().cancel();
    let err = ws
        .get(
            GetRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::Latest,
                git: Some(GitUrl::parse(&fx.source.to_string_lossy()).unwrap()),
                skills: Vec::new(),
                dirs: Vec::new(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &task,
        )
        .unwrap_err();
    assert!(err.is_cancelled());
    let manifest = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(!manifest.contains("example.com/acme/tools"));
}

/// Runs `cache gc --delete` on another thread the first time `when` sees a
/// matching progress event, and waits up to a second for it, so the
/// collection runs in the middle of the operation unless the operation
/// holds a cache lease that makes it wait.
fn gc_during(
    skillmod: &skillmod_core::Skillmod,
    when: fn(&skillmod_core::ProgressEvent) -> bool,
) -> (Task, std::sync::mpsc::Receiver<()>) {
    let skillmod = skillmod.clone();
    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let task = Task::new().with_progress(move |event| {
        if !when(&event) || started.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let skillmod = skillmod.clone();
        let done_tx = done_tx.clone();
        let (ran_tx, ran_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            skillmod
                .cache_gc(
                    skillmod_core::skillmod::GcRequest { delete: true },
                    &Task::new(),
                )
                .unwrap();
            let _ = ran_tx.send(());
            let _ = done_tx.send(());
        });
        let _ = ran_rx.recv_timeout(std::time::Duration::from_secs(1));
    });
    (task, done_rx)
}

#[test]
fn cache_gc_during_get_keeps_the_new_snapshot() {
    let fx = Fixture::new();
    let ws = fx.init();
    let repo = RepoPath::new("example.com/acme/tools").unwrap();
    let (task, gc_done) = gc_during(&fx.skillmod, |event| {
        matches!(
            event,
            skillmod_core::ProgressEvent::Phase(skillmod_core::task::Phase::Verifying)
        )
    });
    ws.get(
        GetRequest {
            repo: repo.clone(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: Some(GitUrl::parse(&fx.source.to_string_lossy()).unwrap()),
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/review").unwrap()],
            layer: Layer::Repository,
            offline: false,
            expect: Preconditions::none(),
        },
        &task,
    )
    .unwrap();
    gc_done
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    let version = skillmod_core::store::Version::parse("v1.0.0").unwrap();
    let entry = fx.skillmod.store().cache().lookup(&repo, &version).unwrap();
    assert!(
        entry.is_some_and(|e| e.dir.join("skills/review/SKILL.md").is_file()),
        "cache gc deleted the snapshot get had just downloaded"
    );
}

#[test]
fn cache_gc_during_the_first_sync_keeps_the_linked_snapshot() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    // The repository has never been synced or downloaded from this
    // computer (for example a fresh clone): nothing records it yet.
    std::fs::remove_dir_all(fx.root.join("state/projects")).unwrap();
    let (task, gc_done) = gc_during(&fx.skillmod, |event| {
        matches!(
            event,
            skillmod_core::ProgressEvent::Phase(skillmod_core::task::Phase::Linking)
        )
    });
    let outcome = ws
        .sync(
            SyncRequest {
                repo_only: true,
                ..Default::default()
            },
            &task,
        )
        .unwrap();
    assert!(outcome.repository.unwrap().is_ok());
    gc_done
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    let linked = fx.consumer.join(".claude/skills/review/SKILL.md");
    assert!(
        std::fs::read_to_string(&linked).is_ok(),
        "cache gc deleted the snapshot sync had just linked"
    );
}

#[test]
fn a_mapping_spelled_with_different_case_is_an_invalid_skill() {
    let fx = Fixture::new();
    let ws = fx.init();
    let err = ws
        .get(
            GetRequest {
                repo: RepoPath::new("example.com/acme/tools").unwrap(),
                query: VersionQuery::parse("v1.0.0").unwrap(),
                git: Some(GitUrl::parse(&fx.source.to_string_lossy()).unwrap()),
                skills: Vec::new(),
                dirs: vec![SkillDir::new("skills/Review").unwrap()],
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap_err();
    // Case-insensitive file systems find the folder but refuse the
    // spelling; case-sensitive ones find no SKILL.md. Either way it is the
    // mapping that is wrong.
    let report = err.report();
    assert_eq!(report.kind, skillmod_core::ErrorKind::InvalidSkill, "{err}");
    assert!(report.path.is_some(), "{err}");
}
