//! Snapshot cache tests (ported from Go `internal/modcache`).

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use skillmod_store::cache::{CacheEntry, LeaseMode, SnapshotCache};
use skillmod_store::hash::{hash_dir, hash_files};
use skillmod_store::task::TaskContext;
use skillmod_store::{
    CommitId, Limits, ResolvedVersion, Snapshot, SnapshotFile, StoreError, Timestamp,
};
use support::{Temp, repo_path, version};

fn none() -> TaskContext {
    TaskContext::none()
}

fn file(path: &str, data: &str) -> SnapshotFile {
    SnapshotFile {
        path: path.to_owned(),
        executable: false,
        data: data.as_bytes().to_vec(),
    }
}

fn snapshot(repo: &str, v: &str, files: Vec<SnapshotFile>, source: &str) -> Snapshot {
    Snapshot {
        repo: repo_path(repo),
        version: ResolvedVersion {
            version: version(v),
            revision: CommitId::parse("0123456789abcdef0123456789abcdef01234567").unwrap(),
            time: Timestamp(1_700_000_000),
            tag: Some(v.to_owned()),
        },
        origin: format!("https://example.com/{source}.git"),
        source_key: format!("sha256:{source}"),
        files,
    }
}

fn simple(repo: &str, v: &str, contents: &str) -> Snapshot {
    snapshot(repo, v, vec![file("skills/review/SKILL.md", contents)], "a")
}

fn cache(temp: &Temp) -> SnapshotCache {
    SnapshotCache::new(temp.path().join("mod"), Limits::default())
}

#[test]
fn install_lookup_and_verify_manifest_free_snapshot() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let mut script = file("skills/review/scripts/check.sh", "#!/bin/sh\n");
    script.executable = true;
    let snap = snapshot(
        "example.com/acme/v1",
        "v1.0.0",
        vec![
            file(
                "skills/review/SKILL.md",
                "---\nname: review\ndescription: Review code\n---\n",
            ),
            script,
        ],
        "a",
    );
    let entry = cache.install(&snap, &none()).unwrap();
    assert_eq!(entry.hash, hash_files(&snap.files));
    assert_eq!(entry.revision, snap.version.revision);
    assert_eq!(entry.commit_time, Timestamp(1_700_000_000));
    assert_eq!(entry.origin, "https://example.com/a.git");
    assert_eq!(entry.source_key, "sha256:a");
    assert_eq!(
        entry.dir,
        temp.path().join("mod/example.com/acme/v1/@v/v1.0.0/files")
    );
    cache.verify(&entry, &none()).unwrap();

    let looked_up = cache
        .lookup(&snap.repo, &snap.version.version)
        .unwrap()
        .unwrap();
    assert_eq!(looked_up, entry);
    assert!(
        cache
            .lookup(&snap.repo, &version("v9.9.9"))
            .unwrap()
            .is_none()
    );

    // No consumer manifest is written next to the files.
    assert!(!entry.dir.parent().unwrap().join("skill.mod").exists());
    assert_eq!(entry.executable, ["skills/review/scripts/check.sh"]);
    // Windows cannot store the executable bit, so a plain directory hash
    // there sees every file as non-executable; `verify` (above) uses the
    // recorded list instead.
    #[cfg(unix)]
    assert_eq!(hash_dir(&entry.dir).unwrap(), entry.hash);
    #[cfg(not(unix))]
    assert_ne!(hash_dir(&entry.dir).unwrap(), entry.hash);

    let script_path = entry.dir.join("skills/review/scripts/check.sh");
    let skill_path = entry.dir.join("skills/review/SKILL.md");
    assert!(
        std::fs::metadata(&script_path)
            .unwrap()
            .permissions()
            .readonly()
    );
    assert!(
        std::fs::metadata(&skill_path)
            .unwrap()
            .permissions()
            .readonly()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&script_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
        assert_eq!(
            std::fs::metadata(&skill_path).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            std::fs::metadata(&entry.dir).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }

    // Tampering is detected.
    support::make_writable(&entry.dir);
    std::fs::write(&skill_path, "tampered").unwrap();
    let err = cache.verify(&entry, &none()).unwrap_err();
    assert!(matches!(err, StoreError::CacheCorrupt { .. }), "{err}");
}

/// On Windows this exercises the read-only attribute (directories are not
/// checked there; see `fsutil::set_read_only`).
#[test]
fn verify_rejects_writable_entries() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let entry = cache
        .install(&simple("example.com/acme/w", "v1.0.0", "x"), &none())
        .unwrap();
    support::make_writable(&entry.dir);
    let err = cache.verify(&entry, &none()).unwrap_err();
    assert!(err.to_string().contains("writable"), "{err}");
}

#[test]
fn root_skill_mod_is_just_repository_content() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let snap = snapshot(
        "example.com/acme/arbitrary",
        "v1.0.0",
        vec![file("skill.mod", "not a consumer manifest\n")],
        "a",
    );
    let entry = cache.install(&snap, &none()).unwrap();
    assert_eq!(
        std::fs::read_to_string(entry.dir.join("skill.mod")).unwrap(),
        "not a consumer manifest\n"
    );
}

#[test]
fn install_is_idempotent_for_identical_content() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let snap = simple("example.com/acme/skills", "v1.0.0", "same");
    let first = cache.install(&snap, &none()).unwrap();
    let second = cache.install(&snap, &none()).unwrap();
    assert_eq!(first, second);
}

#[test]
fn immutable_version_rejects_different_content() {
    let temp = Temp::new();
    let cache = cache(&temp);
    cache
        .install(
            &simple("example.com/acme/skills", "v1.0.0", "first"),
            &none(),
        )
        .unwrap();
    let err = cache
        .install(
            &simple("example.com/acme/skills", "v1.0.0", "second"),
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::ChecksumMismatch { .. }), "{err}");
}

#[test]
fn identity_may_not_switch_sources() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let files = vec![file("skills/review/SKILL.md", "same")];
    cache
        .install(
            &snapshot("example.com/acme/skills", "v1.0.0", files.clone(), "a"),
            &none(),
        )
        .unwrap();
    let err = cache
        .install(
            &snapshot("example.com/acme/skills", "v1.0.0", files, "b"),
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::SourceMismatch { .. }), "{err}");
}

#[test]
fn identity_and_version_are_independent() {
    let temp = Temp::new();
    let cache = cache(&temp);
    // No path-major coupling.
    cache
        .install(
            &simple("example.com/acme/skills/v2", "v1.0.0", "x"),
            &none(),
        )
        .unwrap();
    // Upper-case letters are escaped in paths.
    let entry = cache
        .install(
            &simple("example.com/Acme/Skills", "v1.0.0-RC1", "x"),
            &none(),
        )
        .unwrap();
    assert!(
        entry
            .dir
            .ends_with("example.com/!acme/!skills/@v/v1.0.0-!r!c1/files"),
        "{}",
        entry.dir.display()
    );
}

#[test]
fn install_rejects_unsafe_snapshots() {
    let temp = Temp::new();
    let cache = cache(&temp);
    for files in [
        vec![file("../outside", "x")],
        vec![file("Skill.md", "x"), file("skill.md", "y")],
        vec![file("skills/Σ.md", "x"), file("skills/ς.md", "y")],
        vec![file("skills/Σ/file.md", "x"), file("skills/ς", "y")],
        vec![file("skills", "x"), file("skills/review/SKILL.md", "y")],
        vec![file("/abs", "x")],
    ] {
        let err = cache
            .install(
                &snapshot("example.com/acme/skills", "v1.0.0", files.clone(), "a"),
                &none(),
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::UnsafePath { .. }),
            "{files:?}: {err}"
        );
    }
    let tight = SnapshotCache::new(
        temp.path().join("tight"),
        Limits {
            max_archive_bytes: 1 << 20,
            max_extracted_bytes: 16,
            max_files: 10,
        },
    );
    let err = tight
        .install(
            &snapshot(
                "example.com/acme/skills",
                "v1.0.0",
                vec![file("big", &"x".repeat(17))],
                "a",
            ),
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::LimitExceeded { .. }), "{err}");
    // Nothing was left behind.
    assert!(cache.list().unwrap().entries.is_empty());
}

#[test]
fn concurrent_installs_across_handles_converge() {
    let temp = Temp::new();
    let root = temp.path().join("mod");
    let snap = Arc::new(simple("example.com/acme/convergent", "v1.0.0", "x"));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let root = root.clone();
            let snap = snap.clone();
            std::thread::spawn(move || {
                SnapshotCache::new(root, Limits::default()).install(&snap, &TaskContext::none())
            })
        })
        .collect();
    let entries: Vec<CacheEntry> = handles
        .into_iter()
        .map(|h| h.join().unwrap().unwrap())
        .collect();
    let cache = SnapshotCache::new(root, Limits::default());
    let entry = cache
        .lookup(&snap.repo, &snap.version.version)
        .unwrap()
        .unwrap();
    cache.verify(&entry, &none()).unwrap();
    for e in entries {
        assert_eq!(e.hash, entry.hash);
    }
    let listing = cache.list().unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert!(listing.problems.is_empty(), "{:?}", listing.problems);
}

#[test]
fn list_reports_entries_and_problems() {
    let temp = Temp::new();
    let cache = cache(&temp);
    for v in ["v1.2.0", "v1.10.0", "v1.3.0"] {
        cache
            .install(&simple("example.com/acme/skills", v, v), &none())
            .unwrap();
    }
    cache
        .install(&simple("example.com/acme/other", "v0.1.0", "o"), &none())
        .unwrap();
    let listing = cache.list().unwrap();
    let got: Vec<String> = listing
        .entries
        .iter()
        .map(|e| format!("{}@{}", e.repo, e.version))
        .collect();
    assert_eq!(
        got,
        [
            "example.com/acme/other@v0.1.0",
            "example.com/acme/skills@v1.2.0",
            "example.com/acme/skills@v1.3.0",
            "example.com/acme/skills@v1.10.0",
        ]
    );
    assert!(listing.problems.is_empty());
    for e in &listing.entries {
        assert!(e.dir.ends_with("files"));
    }

    // Unreadable metadata, a stray file, and a misplaced entry.
    let broken = temp.path().join("mod/example.com/acme/broken/@v/v1.0.0");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("metadata.json"), "{").unwrap();
    std::fs::write(temp.path().join("mod/stray.txt"), "x").unwrap();
    let misplaced = temp.path().join("mod/example.com/acme/moved/@v/v1.2.0");
    std::fs::create_dir_all(misplaced.parent().unwrap()).unwrap();
    let source = temp.path().join("mod/example.com/acme/skills/@v/v1.2.0");
    support::make_writable(&source);
    copy_dir(&source, &misplaced);
    // A symlink, or a junction on Windows.
    support::dir_link(&temp.path().join("mod/link"), &std::env::temp_dir());

    let listing = cache.list().unwrap();
    assert_eq!(listing.entries.len(), 4);
    let messages: Vec<String> = listing
        .problems
        .iter()
        .map(|p| format!("{}: {}", p.path.display(), p.message))
        .collect();
    let expected = 4;
    assert_eq!(listing.problems.len(), expected, "{messages:#?}");
    assert!(messages.iter().any(|m| m.contains("unexpected symlink")));
    assert!(messages.iter().any(|m| m.contains("unreadable")));
    assert!(messages.iter().any(|m| m.contains("does not match")));
    assert!(messages.iter().any(|m| m.contains("unexpected file")));

    // A staging directory left by a crash is not a problem.
    std::fs::create_dir_all(
        temp.path()
            .join("mod/example.com/acme/skills/@v/.install-x"),
    )
    .unwrap();
    assert_eq!(cache.list().unwrap().problems.len(), expected);
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn lookup_reports_corrupt_entries() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let dir = cache.entry_dir(&repo_path("example.com/acme/x"), &version("v1.0.0"));
    std::fs::create_dir_all(&dir).unwrap();
    let err = cache
        .lookup(&repo_path("example.com/acme/x"), &version("v1.0.0"))
        .unwrap_err();
    assert!(matches!(err, StoreError::CacheCorrupt { .. }), "{err}");
}

#[test]
fn remove_requires_exclusive_lease_and_prunes() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let entry = cache
        .install(&simple("example.com/acme/gone", "v1.0.0", "bytes"), &none())
        .unwrap();
    let size = cache.entry_size(&entry).unwrap();
    assert!(size >= 5, "{size}");
    {
        let shared = cache.lease(LeaseMode::Shared).unwrap();
        assert_eq!(shared.mode(), LeaseMode::Shared);
        assert!(cache.remove(&entry, &shared).is_err());
    }
    let other = SnapshotCache::new(temp.path().join("other"), Limits::default());
    {
        let foreign = other.lease(LeaseMode::Exclusive).unwrap();
        assert!(cache.remove(&entry, &foreign).is_err());
    }
    let lease = cache.lease(LeaseMode::Exclusive).unwrap();
    assert_eq!(cache.remove(&entry, &lease).unwrap(), size);
    drop(lease);
    assert!(cache.lookup(&entry.repo, &entry.version).unwrap().is_none());
    assert!(!temp.path().join("mod/example.com").exists());
    assert!(temp.path().join("mod").exists());
}

#[test]
fn contains_recognizes_cache_paths() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let entry = cache
        .install(&simple("example.com/acme/c", "v1.0.0", "x"), &none())
        .unwrap();
    assert!(cache.contains(&entry.dir.join("skills/review")));
    assert!(cache.contains(&temp.path().join("mod/../mod/x")));
    assert!(!cache.contains(&temp.path().join("modx")));
    assert!(!cache.contains(&temp.path().join("mod/../elsewhere")));
    if let Ok(canonical) = std::fs::canonicalize(&entry.dir) {
        assert!(cache.contains(&canonical));
    }
}

#[test]
fn exclusive_lease_waits_for_shared_leases_across_threads() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let shared = cache.lease(LeaseMode::Shared).unwrap();
    let nested = cache.lease(LeaseMode::Shared).unwrap();
    let acquired = Arc::new(AtomicBool::new(false));
    let flag = acquired.clone();
    let other = cache.clone();
    let waiter = std::thread::spawn(move || {
        let lease = other.lease(LeaseMode::Exclusive).unwrap();
        flag.store(true, Ordering::SeqCst);
        drop(lease);
    });
    std::thread::sleep(Duration::from_millis(150));
    assert!(!acquired.load(Ordering::SeqCst));
    drop(nested);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!acquired.load(Ordering::SeqCst));
    drop(shared);
    waiter.join().unwrap();
    assert!(acquired.load(Ordering::SeqCst));
}

/// Installing waits while `cache gc --delete` holds the exclusive lease,
/// but cancelling the task stops the wait.
#[test]
fn cancellation_interrupts_waiting_for_a_lease() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let exclusive = cache.lease(LeaseMode::Exclusive).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(6));
        drop(exclusive);
    });
    let task = TaskContext::none();
    let cancel = task.cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let err = cache
        .install(&simple("example.com/acme/wait", "v1.0.0", "x"), &task)
        .unwrap_err();
    let waited = started.elapsed();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    assert!(
        waited < Duration::from_secs(5),
        "cancellation took {waited:?}"
    );
    release.join().unwrap();
    // The cancelled waiter left the lock usable.
    drop(cache.lease(LeaseMode::Exclusive).unwrap());
}

/// Read-only staging directories left by an install that was killed are
/// removed once an exclusive lease (`cache gc --delete`) proves no install
/// is running; a shared lease leaves them alone.
#[test]
fn exclusive_lease_removes_abandoned_install_staging() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let entry = cache
        .install(&simple("example.com/acme/left", "v1.0.0", "x"), &none())
        .unwrap();
    let versions = cache.versions_dir(&entry.repo);
    let staging = versions.join(".install-999-1-1");
    std::fs::create_dir_all(staging.join("files/skills")).unwrap();
    std::fs::write(staging.join("files/skills/SKILL.md"), "partial").unwrap();
    for path in [
        staging.join("files/skills/SKILL.md"),
        staging.join("files/skills"),
        staging.join("files"),
        staging.clone(),
    ] {
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();
    }

    drop(cache.lease(LeaseMode::Shared).unwrap());
    assert!(staging.exists());
    drop(cache.lease(LeaseMode::Exclusive).unwrap());
    assert!(!staging.exists());
    cache.verify(&entry, &none()).unwrap();
}

const HELPER_ENV: &str = "SKILLMOD_CACHE_LEASE_HELPER_ROOT";

/// Not a real test: when spawned with `HELPER_ENV`, holds a shared lease
/// until its stdin closes.
#[test]
fn lease_helper_process() {
    let Ok(root) = std::env::var(HELPER_ENV) else {
        return;
    };
    let cache = SnapshotCache::new(root, Limits::default());
    let _lease = cache.lease(LeaseMode::Shared).unwrap();
    // `println!` would be captured by the test harness; write to the real
    // stdout instead.
    use std::io::Write;
    let mut out = std::io::stdout();
    writeln!(out, "locked").unwrap();
    out.flush().unwrap();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

#[test]
fn exclusive_lease_waits_for_shared_lease_in_another_process() {
    let temp = Temp::new();
    let root = temp.path().join("mod");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "lease_helper_process",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ready = false;
    let mut line = String::new();
    while stdout.read_line(&mut line).unwrap() > 0 {
        // libtest prints `test lease_helper_process ... ` without a newline
        // before the helper's own output.
        if line.trim_end().ends_with("locked") {
            ready = true;
            break;
        }
        line.clear();
    }
    assert!(ready, "helper never reported its lease");

    let acquired = Arc::new(AtomicBool::new(false));
    let flag = acquired.clone();
    let cache = SnapshotCache::new(root, Limits::default());
    let waiter = std::thread::spawn(move || {
        let lease = cache.lease(LeaseMode::Exclusive).unwrap();
        flag.store(true, Ordering::SeqCst);
        drop(lease);
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !acquired.load(Ordering::SeqCst),
        "exclusive lease acquired while another process held a shared lease"
    );
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    waiter.join().unwrap();
    assert!(acquired.load(Ordering::SeqCst));
}

#[test]
fn cancellation_interrupts_waiting_for_a_lease_held_by_another_process() {
    let temp = Temp::new();
    let root = temp.path().join("mod");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "lease_helper_process",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ready = false;
    let mut line = String::new();
    while stdout.read_line(&mut line).unwrap() > 0 {
        if line.trim_end().ends_with("locked") {
            ready = true;
            break;
        }
        line.clear();
    }
    assert!(ready, "helper never reported its lease");

    let cache = SnapshotCache::new(root, Limits::default());
    let task = TaskContext::none();
    let cancel = task.cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let err = cache
        .lease_cancellable(LeaseMode::Exclusive, &task)
        .unwrap_err();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    drop(cache.lease(LeaseMode::Exclusive).unwrap());
}

#[test]
fn rebind_moves_an_entry_to_another_source_only_for_identical_content() {
    let temp = Temp::new();
    let cache = cache(&temp);
    let files = vec![file("skills/review/SKILL.md", "same")];
    let original = cache
        .install(
            &snapshot("example.com/acme/tools", "v1.0.0", files.clone(), "a"),
            &none(),
        )
        .unwrap();

    // Different content from the other source: refused, nothing changes.
    let other = snapshot(
        "example.com/acme/tools",
        "v1.0.0",
        vec![file("skills/review/SKILL.md", "different")],
        "b",
    );
    let err = cache.rebind(&other, &none()).unwrap_err();
    assert!(matches!(err, StoreError::ChecksumMismatch { .. }), "{err}");
    let entry = cache
        .lookup(&repo_path("example.com/acme/tools"), &version("v1.0.0"))
        .unwrap()
        .unwrap();
    assert_eq!(entry, original);

    // Same content: only the binding changes; the files stay verified and
    // read-only.
    let mut same = snapshot("example.com/acme/tools", "v1.0.0", files.clone(), "b");
    same.version.revision = CommitId::parse("89abcdef0123456789abcdef0123456789abcdef").unwrap();
    let rebind = cache.rebind(&same, &none()).unwrap();
    assert!(rebind.changed_binding());
    assert_eq!(rebind.previous.as_ref(), Some(&original));
    let entry = cache
        .lookup(&repo_path("example.com/acme/tools"), &version("v1.0.0"))
        .unwrap()
        .unwrap();
    assert_eq!(entry.source_key, "sha256:b");
    assert_eq!(entry.origin, "https://example.com/b.git");
    assert_eq!(entry.revision, same.version.revision);
    assert_eq!(entry.hash, original.hash);
    assert_eq!(entry.installed_at, original.installed_at);
    cache.verify(&entry, &none()).unwrap();
    let metadata = entry.dir.parent().unwrap().join("metadata.json");
    assert!(
        std::fs::metadata(&metadata)
            .unwrap()
            .permissions()
            .readonly()
    );

    // Rebinding again is a no-op; undo restores the first binding.
    assert!(!cache.rebind(&same, &none()).unwrap().changed_binding());
    cache.undo_rebind(&rebind).unwrap();
    let entry = cache
        .lookup(&repo_path("example.com/acme/tools"), &version("v1.0.0"))
        .unwrap()
        .unwrap();
    assert_eq!(entry, original);

    // Nothing cached yet: the snapshot is installed.
    let fresh = cache
        .rebind(
            &snapshot("example.com/acme/other", "v1.0.0", files, "b"),
            &none(),
        )
        .unwrap();
    assert_eq!(fresh.previous, None);
    assert!(!fresh.changed_binding());
    assert_eq!(
        cache
            .entries_of(&repo_path("example.com/acme/other"))
            .unwrap()
            .len(),
        1
    );
    assert!(
        cache
            .entries_of(&repo_path("example.com/acme/none"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        cache.versions_dir(&repo_path("example.com/acme/other")),
        temp.path().join("mod/example.com/acme/other/@v")
    );
}
