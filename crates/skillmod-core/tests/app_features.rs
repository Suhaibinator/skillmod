//! Core support for the desktop app's next features: changing a Git URL,
//! the teammate preview, per-source trust, per-source sync outcomes, the
//! hooks toggle, and the fuller version picker.

mod support;

use std::path::Path;

use skillmod_core::ops::get::{GetRequest, RepoChange};
use skillmod_core::ops::hooks::{HooksAction, HooksState};
use skillmod_core::ops::preview::TeammatePreviewRequest;
use skillmod_core::ops::skills::{
    CommitPinRequest, LatestRule, PinSource, VersionCatalogRequest, VersionFilter, VersionKind,
};
use skillmod_core::ops::source::{CacheBinding, ChangeUrlRequest, ChecksumProof};
use skillmod_core::ops::sync::{Connectivity, RepoOutcome, SyncRequest};
use skillmod_core::ops::trust::TrustRequest;
use skillmod_core::ops::update::UpdateRequest;
use skillmod_core::project::view::Origin;
use skillmod_core::store::manifest::SkillDir;
use skillmod_core::store::{GitUrl, Layer, RepoPath, Version, VersionQuery};
use skillmod_core::{CoreError, ErrorKind, Preconditions, SyncStatus, Task, Workspace};
use support::{Fixture, git, skill, write};

fn tools() -> RepoPath {
    RepoPath::new("example.com/acme/tools").unwrap()
}

fn extra() -> RepoPath {
    RepoPath::new("example.com/acme/extra").unwrap()
}

fn url(path: &Path) -> GitUrl {
    GitUrl::parse(&path.to_string_lossy()).unwrap()
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// Where tests clone the fork. The backslash (a separator on Windows, a
/// plain character on Unix) makes skill.mod escape the path on every
/// platform, as it always must on Windows.
const FORK: &str = r"forks\Upstream";

/// `path` as skill.mod writes a source: a double-quoted string with `\`
/// and `"` escaped.
fn quoted(path: &Path) -> String {
    let mut out = String::from('"');
    for c in path.to_string_lossy().chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// A second source repository, `extra`, tagged `v1.0.0` with `triage`.
fn extra_source(fx: &Fixture) -> std::path::PathBuf {
    let dir = fx.root.join("extra");
    write(
        &dir.join("skills/triage/SKILL.md"),
        &skill("triage", "Triages issues"),
    );
    git(&fx.root, &["init", "-q", "extra"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "v1"]);
    git(&dir, &["tag", "v1.0.0"]);
    dir
}

fn get_extra(ws: &Workspace, source: &Path) {
    ws.get(
        GetRequest {
            repo: extra(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: Some(url(source)),
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/triage").unwrap()],
            layer: Layer::Repository,
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
}

fn change_url(
    ws: &Workspace,
    to: &Path,
) -> Result<skillmod_core::ops::source::ChangeUrlOutcome, CoreError> {
    ws.change_url(
        ChangeUrlRequest {
            repo: tools(),
            layer: Layer::Repository,
            git: url(to),
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
}

// ---------------------------------------------------------------------------
// Feature 1: change Git URL

#[test]
fn change_url_proves_the_content_rebinds_the_cache_and_syncs() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    git(&fx.root, &["clone", "-q", "tools", FORK]);
    let fork = fx.root.join(FORK);
    let mod_path = fx.consumer.join("skill.mod");
    let sum_path = fx.consumer.join("skill.sum");
    let sum_before = read(&sum_path);

    let outcome = change_url(&ws, &fork).unwrap();
    assert_eq!(outcome.cache, CacheBinding::Rebound);
    assert_eq!(outcome.proof, ChecksumProof::SumFile);
    assert_eq!(outcome.version.version, v("v1.0.0"));
    assert!(outcome.still_on_old_url.is_empty());
    let manifest = read(&mod_path);
    assert!(manifest.contains(&quoted(&fork)), "{manifest}");
    assert!(!manifest.contains(&quoted(&fx.source)), "{manifest}");
    assert_eq!(
        read(&sum_path),
        sum_before,
        "same version, same checksum line"
    );
    let entry = fx
        .skillmod
        .store()
        .cache()
        .lookup(&tools(), &v("v1.0.0"))
        .unwrap()
        .unwrap();
    assert_eq!(entry.source_key, url(&fork).source_key());

    let synced = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(synced.is_success(), "{synced:?}");
    assert!(fx.consumer.join(".claude/skills/review").exists());

    // Undo puts the old URL back; the next sync proves the old URL still
    // serves the same tree and moves the cached copy back.
    ws.undo(&outcome.edits, &Task::new()).unwrap();
    assert!(read(&mod_path).contains(&quoted(&fx.source)));
    let synced = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(synced.is_success(), "{synced:?}");
    let repo = &synced.repository.unwrap().unwrap().repos[0];
    assert!(matches!(
        repo.source(),
        Some(skillmod_core::ops::sync::ContentSource::Cache { rebound: true, .. })
    ));
}

#[test]
fn change_url_to_different_content_changes_nothing() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let impostor = fx.root.join("impostor");
    write(
        &impostor.join("skills/review/SKILL.md"),
        &skill("review", "Something else entirely"),
    );
    git(&fx.root, &["init", "-q", "impostor"]);
    git(&impostor, &["add", "-A"]);
    git(&impostor, &["commit", "-q", "-m", "v1"]);
    git(&impostor, &["tag", "v1.0.0"]);
    let mod_before = read(&fx.consumer.join("skill.mod"));
    let sum_before = read(&fx.consumer.join("skill.sum"));
    let cache = fx.skillmod.store().cache();
    let entry_before = cache.lookup(&tools(), &v("v1.0.0")).unwrap().unwrap();

    let err = change_url(&ws, &impostor).unwrap_err();
    assert!(matches!(err, CoreError::UrlContentMismatch { .. }), "{err}");
    let report = err.report();
    assert_eq!(report.kind, ErrorKind::Checksum);
    assert_eq!(report.layer, None);
    assert!(report.hint.is_some());
    assert_eq!(read(&fx.consumer.join("skill.mod")), mod_before);
    assert_eq!(read(&fx.consumer.join("skill.sum")), sum_before);
    assert_eq!(
        cache.lookup(&tools(), &v("v1.0.0")).unwrap().unwrap(),
        entry_before
    );
}

#[test]
fn change_url_needs_something_to_compare_with() {
    let fx = Fixture::new();
    let ws = fx.init();
    git(&fx.root, &["clone", "-q", "tools", "fork"]);
    // Declared by hand, never downloaded, no checksum.
    let mod_path = fx.consumer.join("skill.mod");
    let text = format!(
        "{}\nrepo example.com/acme/tools v1.0.0 from git {}\n",
        read(&mod_path),
        fx.source.display()
    );
    std::fs::write(&mod_path, &text).unwrap();
    let err = change_url(&ws, &fx.root.join("fork")).unwrap_err();
    assert!(matches!(err, CoreError::NoRecordedChecksum { .. }), "{err}");
    assert_eq!(read(&mod_path), text);

    // Same URL again is a request error.
    let err = change_url(&ws, &fx.source).unwrap_err();
    assert!(matches!(err, CoreError::InvalidRequest(_)), "{err}");
}

#[test]
fn get_with_a_new_url_and_the_same_version_changes_the_url() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    git(&fx.root, &["clone", "-q", "tools", FORK]);
    let fork = fx.root.join(FORK);
    let outcome = ws
        .get(
            GetRequest {
                repo: tools(),
                query: VersionQuery::parse("v1.0.0").unwrap(),
                git: Some(url(&fork)),
                skills: Vec::new(),
                dirs: Vec::new(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(
        matches!(&outcome.change, RepoChange::SourceChanged { from } if from.contains("tools")),
        "{:?}",
        outcome.change
    );
    assert!(read(&fx.consumer.join("skill.mod")).contains(&quoted(&fork)));
}

// ---------------------------------------------------------------------------
// Feature 2: teammate preview

#[test]
fn teammate_preview_uses_the_committed_layer_and_committed_folders_only() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    fx.get(&ws, Layer::Local, &["skills/lint"]);
    // A user-layer skill and an unmanaged user-level skill.
    let extra_dir = extra_source(&fx);
    ws.get(
        GetRequest {
            repo: extra(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: Some(url(&extra_dir)),
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/triage").unwrap()],
            layer: Layer::User,
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    write(
        &fx.root.join("home/.claude/skills/mine/SKILL.md"),
        &skill("mine", "Personal"),
    );
    let synced = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(synced.is_success(), "{synced:?}");
    // A committed folder and an untracked one.
    write(
        &fx.consumer.join(".claude/skills/team-notes/SKILL.md"),
        &skill("team-notes", "Committed notes"),
    );
    git(
        &fx.consumer,
        &["add", "skill.mod", ".claude/skills/team-notes"],
    );
    git(&fx.consumer, &["commit", "-q", "-m", "team"]);
    write(
        &fx.consumer.join(".claude/skills/scratch/SKILL.md"),
        &skill("scratch", "Untracked"),
    );

    let preview = ws
        .teammate_preview(
            TeammatePreviewRequest {
                agents: vec![skillmod_core::project::AgentId::new("claude")],
            },
            &Task::new(),
        )
        .unwrap();
    assert!(preview.tracked_known);
    assert_eq!(
        preview.committed_revision,
        ws.snapshot().unwrap().layers[0].document.revision
    );
    let view = &preview.views[0];
    let names: Vec<(&str, &Origin)> = view
        .view
        .entries
        .iter()
        .map(|e| (e.name.as_str(), &e.origin))
        .collect();
    assert_eq!(
        names,
        [
            ("review", &Origin::RepositoryLayer),
            ("team-notes", &Origin::UnmanagedProject)
        ]
    );
    assert_eq!(view.planned.len(), 1);
    assert!(view.not_downloaded.is_empty());
    assert!(
        view.left_out
            .iter()
            .any(|p| p.ends_with(".claude/skills/scratch"))
    );
    assert!(
        view.left_out
            .iter()
            .any(|p| p.ends_with(".claude/skills/lint"))
    );

    // The real view still has everything.
    let real = ws.view(Default::default(), &Task::new()).unwrap();
    let real_names: Vec<&str> = real.views[0]
        .view
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    for name in ["review", "lint", "triage", "mine", "scratch"] {
        assert!(real_names.contains(&name), "{real_names:?}");
    }
}

#[test]
fn teammate_preview_needs_a_repository() {
    let fx = Fixture::new();
    let ws = fx.skillmod.open(&fx.root.join("home")).unwrap();
    let err = ws
        .teammate_preview(TeammatePreviewRequest::default(), &Task::new())
        .unwrap_err();
    assert!(matches!(err, CoreError::NoRepository), "{err}");
}

// ---------------------------------------------------------------------------
// Features 3 and 4: per-source trust and per-source sync outcomes

#[test]
fn trust_records_one_source_at_a_time_and_sync_isolates_the_rest() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let extra_dir = extra_source(&fx);
    get_extra(&ws, &extra_dir);
    // A teammate committed skill.mod without skill.sum.
    let sum_path = fx.consumer.join("skill.sum");
    std::fs::remove_file(&sum_path).unwrap();

    let untrusted = ws.untrusted_sources().unwrap();
    let repos: Vec<&RepoPath> = untrusted.iter().map(|u| &u.repo).collect();
    assert_eq!(repos, [&extra(), &tools()]);
    assert!(untrusted.iter().all(|u| u.owner == Layer::Repository));
    assert_eq!(untrusted[1].skills, ["review"]);
    assert!(untrusted[1].downloaded.is_some(), "the copy is cached");

    // An automatic sync: frozen for the team's layer, isolated per source.
    let automatic = SyncRequest {
        frozen_committed: true,
        isolate_sources: true,
        ..SyncRequest::default()
    };
    let outcome = ws.sync(automatic.clone(), &Task::new()).unwrap();
    assert!(!outcome.is_success());
    let scope = outcome.repository.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(scope.failed_repos().count(), 2);
    for repo in &scope.repos {
        let RepoOutcome::Failed { failure } = &repo.outcome else {
            panic!("{repo:?}");
        };
        assert_eq!(failure.error.kind, ErrorKind::Checksum);
        assert_eq!(failure.error.layer, Some(Layer::Repository));
    }
    assert!(!sum_path.exists(), "automatic sync never writes skill.sum");
    assert!(
        matches!(ws.sync_status().unwrap(), SyncStatus::PartlyFailed { failures, .. } if failures.len() == 2)
    );

    // Trust one source only.
    let trusted = ws
        .trust(
            TrustRequest {
                repo: tools(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(trusted.recorded);
    assert!(!trusted.downloaded, "the cached copy was used");
    let sums = read(&sum_path);
    assert!(sums.contains("example.com/acme/tools v1.0.0 h1:"), "{sums}");
    assert!(!sums.contains("example.com/acme/extra"), "{sums}");
    let untrusted = ws.untrusted_sources().unwrap();
    assert_eq!(untrusted.len(), 1);
    assert_eq!(untrusted[0].repo, extra());

    // Trusting again changes nothing.
    let again = ws
        .trust(
            TrustRequest {
                repo: tools(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap();
    assert!(!again.recorded);
    assert!(again.edits.is_empty());

    // The trusted source is placed; the other still waits.
    let outcome = ws.sync(automatic, &Task::new()).unwrap();
    let scope = outcome.repository.as_ref().unwrap().as_ref().unwrap();
    let states: Vec<(String, bool)> = scope
        .repos
        .iter()
        .map(|r| (r.repo.to_string(), r.outcome.is_ok()))
        .collect();
    assert_eq!(
        states,
        [
            ("example.com/acme/extra".to_owned(), false),
            ("example.com/acme/tools".to_owned(), true)
        ]
    );
    assert!(fx.consumer.join(".claude/skills/review").exists());
    assert!(!fx.consumer.join(".claude/skills/triage").exists());
    assert_eq!(outcome.connectivity(), Connectivity::Unknown);

    // Undeclared repositories can't be trusted.
    let err = ws
        .trust(
            TrustRequest {
                repo: RepoPath::new("example.com/acme/none").unwrap(),
                layer: Layer::Repository,
                offline: false,
                expect: Preconditions::none(),
            },
            &Task::new(),
        )
        .unwrap_err();
    assert!(matches!(err, CoreError::UndeclaredRepo { .. }), "{err}");
}

#[test]
fn an_unreachable_source_keeps_its_old_links_and_reports_offline() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let extra_dir = extra_source(&fx);
    get_extra(&ws, &extra_dir);
    let synced = ws.sync(SyncRequest::default(), &Task::new()).unwrap();
    assert!(synced.is_success(), "{synced:?}");
    let triage = fx.consumer.join(".claude/skills/triage");
    let old_target = std::fs::read_link(&triage).unwrap();

    // extra moves to a version that isn't downloaded; sync offline.
    write(
        &extra_dir.join("skills/triage/SKILL.md"),
        &skill("triage", "Triages issues, v2"),
    );
    git(&extra_dir, &["commit", "-q", "-am", "v2"]);
    git(&extra_dir, &["tag", "v2.0.0"]);
    let mod_path = fx.consumer.join("skill.mod");
    let text = read(&mod_path).replace(
        "example.com/acme/extra v1.0.0",
        "example.com/acme/extra v2.0.0",
    );
    std::fs::write(&mod_path, text).unwrap();

    let request = SyncRequest {
        offline: true,
        isolate_sources: true,
        ..SyncRequest::default()
    };
    let outcome = ws.sync(request, &Task::new()).unwrap();
    assert_eq!(outcome.connectivity(), Connectivity::Offline);
    let scope = outcome.repository.as_ref().unwrap().as_ref().unwrap();
    assert!(scope.is_partial());
    let failed: Vec<_> = scope.failed_repos().collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].repo, extra());
    assert_eq!(failed[0].version, v("v2.0.0"));
    let RepoOutcome::Offline { failure } = &failed[0].outcome else {
        panic!("{:?}", failed[0].outcome);
    };
    assert_eq!(failure.error.kind, ErrorKind::Offline);
    assert_eq!(failure.mapped, [SkillDir::new("skills/triage").unwrap()]);
    assert_eq!(failure.kept, ["triage"]);
    // review is placed; triage keeps its v1.0.0 link.
    assert_eq!(scope.skills.len(), 1);
    assert!(fx.consumer.join(".claude/skills/review").exists());
    assert_eq!(std::fs::read_link(&triage).unwrap(), old_target);

    // Without isolation the same failure fails the whole scope.
    let outcome = ws
        .sync(
            SyncRequest {
                offline: true,
                ..SyncRequest::default()
            },
            &Task::new(),
        )
        .unwrap();
    let err = outcome.repository.unwrap().unwrap_err();
    assert_eq!(err.kind, ErrorKind::Offline);
    assert!(matches!(
        ws.sync_status().unwrap(),
        SyncStatus::Failed { .. }
    ));
}

#[test]
fn a_dry_run_update_reports_unreachable_sources_and_checks_the_rest() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let extra_dir = extra_source(&fx);
    get_extra(&ws, &extra_dir);
    git(&fx.source, &["tag", "v1.1.0"]);
    std::fs::remove_dir_all(&extra_dir).unwrap();
    let outcome = ws
        .update(
            UpdateRequest {
                dry_run: true,
                ..UpdateRequest::default()
            },
            &Task::new(),
        )
        .unwrap();
    assert_eq!(outcome.changes.len(), 1);
    assert_eq!(outcome.changes[0].repo, tools());
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].repo, extra());
    // Applying still fails as a whole.
    assert!(ws.update(UpdateRequest::default(), &Task::new()).is_err());
}

// ---------------------------------------------------------------------------
// Feature 5: hooks status

#[test]
fn hooks_status_follows_install_remove_and_foreign_hooks() {
    let fx = Fixture::new();
    let ws = fx.init();
    let status = ws.hooks_status().unwrap();
    assert_eq!(status.state, HooksState::NotInstalled);
    assert!(!status.foreign);
    assert!(status.hooks.iter().all(|h| !h.exists));

    ws.hooks(HooksAction::Install).unwrap();
    let status = ws.hooks_status().unwrap();
    assert_eq!(status.state, HooksState::Installed);
    assert!(!status.foreign);

    // Someone else's hook content next to skillmod's block.
    let merge = status.dir.join("post-merge");
    let text = format!("{}echo mine\n", read(&merge));
    std::fs::write(&merge, text).unwrap();
    let status = ws.hooks_status().unwrap();
    assert_eq!(status.state, HooksState::Installed);
    assert!(status.foreign);
    assert!(status.hooks[1].foreign_content);

    // Remove keeps the foreign hook; only post-checkout had the block left.
    ws.hooks(HooksAction::Remove).unwrap();
    let status = ws.hooks_status().unwrap();
    assert_eq!(status.state, HooksState::NotInstalled);
    assert!(status.foreign);
    assert!(status.hooks[1].exists);
    assert!(!status.hooks[0].exists);

    // Only one hook with the block: partly installed.
    ws.hooks(HooksAction::Install).unwrap();
    std::fs::remove_file(status.dir.join("post-checkout")).unwrap();
    assert_eq!(
        ws.hooks_status().unwrap().state,
        HooksState::PartlyInstalled
    );
}

#[test]
fn hooks_install_refuses_a_hook_that_is_not_a_shell_script() {
    let fx = Fixture::new();
    let ws = fx.init();
    let dir = ws.hooks_status().unwrap().dir;
    let python = "#!/usr/bin/env python3\nprint(\"my hook\")\n";
    write(&dir.join("post-merge"), python);

    let err = ws.hooks(HooksAction::Install).unwrap_err();
    assert!(matches!(err, CoreError::InvalidRequest(_)), "{err}");
    assert!(err.to_string().contains("python3"), "{err}");
    // Nothing changed: not the Python hook, and not post-checkout either.
    assert_eq!(read(&dir.join("post-merge")), python);
    assert!(!dir.join("post-checkout").exists());

    // Shell hooks (with or without a shebang, through env) are fine.
    for text in [
        "#!/usr/bin/env bash\necho mine\n",
        "#! /bin/zsh -e\necho mine\n",
        "echo mine\n",
    ] {
        write(&dir.join("post-merge"), text);
        ws.hooks(HooksAction::Install).unwrap();
        assert!(read(&dir.join("post-merge")).contains("skillmod sync"));
        ws.hooks(HooksAction::Remove).unwrap();
        assert_eq!(read(&dir.join("post-merge")), text);
    }
}

#[cfg(unix)]
#[test]
fn hooks_install_and_remove_keep_a_symlinked_hook_a_symlink() {
    let fx = Fixture::new();
    let ws = fx.init();
    let dir = ws.hooks_status().unwrap().dir;
    let block = hook_block_text(&ws);
    std::fs::create_dir_all(&dir).unwrap();
    let script = fx.consumer.join("scripts/pc.sh");
    let mine = "#!/bin/sh\necho tracked\n";
    write(&script, mine);
    std::os::unix::fs::symlink(&script, dir.join("post-checkout")).unwrap();

    // Install would have to edit a file outside the hooks directory (here a
    // tracked script teammates share): it refuses and changes nothing.
    let err = ws.hooks(HooksAction::Install).unwrap_err();
    assert!(matches!(err, CoreError::InvalidRequest(_)), "{err}");
    let link = std::fs::symlink_metadata(dir.join("post-checkout")).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(read(&script), mine);
    assert!(!dir.join("post-merge").exists());

    // A block someone put in the linked script by hand is removed in place,
    // through the link.
    let with_block = format!("{mine}{block}");
    write(&script, &with_block);
    ws.hooks(HooksAction::Remove).unwrap();
    let link = std::fs::symlink_metadata(dir.join("post-checkout")).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(read(&script), mine);
}

/// skillmod's block as `hooks install` writes it into a new hook.
#[cfg(unix)]
fn hook_block_text(ws: &Workspace) -> String {
    let dir = ws.hooks_status().unwrap().dir;
    let scratch = dir.join("post-merge");
    assert!(!scratch.exists());
    ws.hooks(HooksAction::Install).unwrap();
    let text = read(&scratch);
    ws.hooks(HooksAction::Remove).unwrap();
    assert!(!scratch.exists());
    text.strip_prefix("#!/bin/sh\n").unwrap().to_owned()
}

#[cfg(unix)]
#[test]
fn hooks_install_makes_a_hook_with_the_block_executable_again() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let ws = fx.init();
    ws.hooks(HooksAction::Install).unwrap();
    let dir = ws.hooks_status().unwrap().dir;
    let merge = dir.join("post-merge");
    std::fs::set_permissions(&merge, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        ws.hooks_status().unwrap().state,
        HooksState::PartlyInstalled
    );

    ws.hooks(HooksAction::Install).unwrap();
    assert_eq!(ws.hooks_status().unwrap().state, HooksState::Installed);
}

#[test]
fn hooks_install_puts_the_block_before_a_final_exec() {
    let fx = Fixture::new();
    let ws = fx.init();
    let dir = ws.hooks_status().unwrap().dir;
    let lfs = "#!/bin/sh\nexec 2>&1\nexec git lfs post-merge \"$@\"\n";
    let exits = "#!/bin/sh\necho mine\nexit 0";
    write(&dir.join("post-merge"), lfs);
    write(&dir.join("post-checkout"), exits);

    ws.hooks(HooksAction::Install).unwrap();
    let merge = read(&dir.join("post-merge"));
    let block = merge.find("skillmod sync").unwrap();
    assert!(
        block < merge.find("exec git lfs").unwrap(),
        "the block must run before exec replaces the shell:\n{merge}"
    );
    assert!(merge.find("exec 2>&1").unwrap() < block, "{merge}");
    let checkout = read(&dir.join("post-checkout"));
    assert!(
        checkout.find("skillmod sync").unwrap() < checkout.find("exit 0").unwrap(),
        "{checkout}"
    );
    assert_eq!(ws.hooks_status().unwrap().state, HooksState::Installed);

    // Removing restores both hooks byte for byte.
    ws.hooks(HooksAction::Remove).unwrap();
    assert_eq!(read(&dir.join("post-merge")), lfs);
    assert_eq!(read(&dir.join("post-checkout")), exits);
}

// ---------------------------------------------------------------------------
// Feature 8: version picker

#[test]
fn version_catalog_lists_filters_and_explains_latest() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    git(&fx.source, &["tag", "v1.1.0"]);
    git(&fx.source, &["tag", "v2.0.0-rc.1"]);
    git(&fx.source, &["tag", "nightly"]);
    let catalog = |filter: VersionFilter| {
        ws.version_catalog(
            VersionCatalogRequest {
                repo: tools(),
                git: None,
                offline: false,
                filter,
            },
            &Task::new(),
        )
        .unwrap()
    };
    let all = catalog(VersionFilter::default());
    let listed: Vec<(&str, VersionKind, bool, bool)> = all
        .choices
        .iter()
        .map(|c| (c.tag.as_str(), c.kind, c.current, c.other_major))
        .collect();
    assert_eq!(
        listed,
        [
            ("v1.1.0", VersionKind::Stable, false, false),
            ("v1.0.0", VersionKind::Stable, true, false),
            ("v2.0.0-rc.1", VersionKind::PreRelease, false, true),
            ("nightly", VersionKind::OtherTag, false, false),
        ]
    );
    assert_eq!(all.total, 4);
    assert_eq!(all.current, Some(v("v1.0.0")));
    let latest = all.latest.as_ref().unwrap();
    assert_eq!(latest.pin.version, v("v1.1.0"));
    assert_eq!(latest.rule, LatestRule::NewestStable);
    assert_eq!(
        all.update_candidate.as_ref().map(|u| u.version.clone()),
        Some(v("v1.1.0"))
    );
    let nightly = &all.choices[3];
    assert!(nightly.pin.version.is_pseudo());
    assert_eq!(nightly.pin.tag.as_deref(), Some("nightly"));
    assert_eq!(nightly.pin.revision, all.choices[1].pin.revision);

    let rc = catalog(VersionFilter {
        search: "RC".to_owned(),
        kinds: Vec::new(),
    });
    assert_eq!(rc.choices.len(), 1);
    assert_eq!(rc.total, 4);
    let other = catalog(VersionFilter {
        search: String::new(),
        kinds: vec![VersionKind::OtherTag],
    });
    assert_eq!(other.choices.len(), 1);
    let by_commit = catalog(VersionFilter {
        search: nightly.pin.revision.as_str()[..8].to_owned(),
        kinds: vec![VersionKind::Stable],
    });
    assert_eq!(
        by_commit.choices.len(),
        2,
        "v1.0.0 and v1.1.0 share the commit"
    );

    // Offline reads the mirror without fetching.
    git(&fx.source, &["tag", "v1.2.0"]);
    let offline = ws
        .version_catalog(
            VersionCatalogRequest {
                repo: tools(),
                git: None,
                offline: true,
                filter: VersionFilter::default(),
            },
            &Task::new(),
        )
        .unwrap();
    assert_eq!(offline.total, 4);
}

#[test]
fn latest_without_version_tags_is_the_newest_commit() {
    let fx = Fixture::new();
    let ws = fx.init();
    git(&fx.source, &["tag", "-d", "v1.0.0"]);
    git(&fx.source, &["tag", "nightly"]);
    let catalog = ws
        .version_catalog(
            VersionCatalogRequest {
                repo: tools(),
                git: Some(url(&fx.source)),
                offline: false,
                filter: VersionFilter::default(),
            },
            &Task::new(),
        )
        .unwrap();
    let latest = catalog.latest.unwrap();
    assert_eq!(latest.rule, LatestRule::Head);
    assert!(latest.pin.version.is_pseudo());
    assert_eq!(catalog.current, None);
}

#[test]
fn resolve_commit_prefers_cached_data_and_refuses_short_ids() {
    let fx = Fixture::new();
    let ws = fx.init();
    fx.get(&ws, Layer::Repository, &["skills/review"]);
    let first = git(&fx.source, &["rev-parse", "HEAD"]).trim().to_owned();
    let request = |commit: &str, offline: bool| CommitPinRequest {
        repo: tools(),
        git: None,
        commit: commit.to_owned(),
        offline,
    };

    let err = ws
        .resolve_commit(request(&first[..12], false), &Task::new())
        .unwrap_err();
    assert!(err.to_string().contains("full commit ID"), "{err}");
    let err = ws
        .resolve_commit(request("not-a-commit", false), &Task::new())
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidRequest(_)), "{err}");

    // The v1.0.0 snapshot is that commit: no Git needed.
    let pin = ws
        .resolve_commit(request(&first, true), &Task::new())
        .unwrap();
    assert_eq!(pin.found_in, PinSource::Cache);
    assert!(pin.pin.version.is_pseudo());
    assert_eq!(pin.pin.revision.as_str(), first);
    assert_eq!(pin.tags, ["v1.0.0"]);

    // A new commit: not in the local mirror (offline can't tell whether it
    // exists), found after fetching, then in the mirror.
    write(&fx.source.join("README.md"), "more\n");
    git(&fx.source, &["add", "-A"]);
    git(&fx.source, &["commit", "-q", "-m", "next"]);
    let next = git(&fx.source, &["rev-parse", "HEAD"]).trim().to_owned();
    let err = ws
        .resolve_commit(request(&next, true), &Task::new())
        .unwrap_err();
    assert_eq!(err.report().kind, ErrorKind::Offline, "{err}");
    let pin = ws
        .resolve_commit(request(&next, false), &Task::new())
        .unwrap();
    assert_eq!(pin.found_in, PinSource::Network);
    assert!(pin.tags.is_empty());
    let pin = ws
        .resolve_commit(request(&next, true), &Task::new())
        .unwrap();
    assert_eq!(pin.found_in, PinSource::Mirror);
}
