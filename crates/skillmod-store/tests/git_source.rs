//! Git source tests against real repositories (ported from Go
//! `internal/source/git_test.go` and `source_additional_test.go`).

mod support;

use std::sync::{Arc, Mutex};

use skillmod_store::git::{commit_time, git_version, infer_module_path, work_tree_root};
use skillmod_store::task::{CancelToken, StoreProgress, TaskContext};
use skillmod_store::{GitFailure, GitUrl, Limits, StoreError, Version, VersionQuery};
use support::{Temp, TestRepo, repo_path, source, version};

fn none() -> TaskContext {
    TaskContext::none()
}

fn q(s: &str) -> VersionQuery {
    VersionQuery::parse(s).unwrap()
}

fn paths(snapshot: &skillmod_store::Snapshot) -> Vec<&str> {
    snapshot.files.iter().map(|f| f.path.as_str()).collect()
}

#[test]
fn resolve_and_fetch_repository_snapshot() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "repository without a skill.mod\n");
    repo.skill("catalog/review", "review");
    repo.commit("initial", "2025-01-02T03:04:05Z");
    repo.tag("v2.0.0");
    repo.write("catalog/review/notes.txt", "new revision\n");
    let full = repo.commit("next", "2025-02-03T04:05:06Z");
    repo.tag("release/next");
    repo.git(&["branch", "work"]);

    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    // Deliberately lacks a /v2 suffix: no path-major rules.
    let id = repo_path("example.com/acme/skills");

    let versions = git.list_versions(&none()).unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version.as_str(), "v2.0.0");
    assert_eq!(versions[0].tag.as_deref(), Some("v2.0.0"));

    let latest = git.resolve(&id, &VersionQuery::Latest, &none()).unwrap();
    assert_eq!(latest.version.as_str(), "v2.0.0");

    let by_tag = git.resolve(&id, &q("release/next"), &none()).unwrap();
    assert!(
        by_tag
            .version
            .as_str()
            .starts_with("v0.0.0-20250203040506-"),
        "{by_tag:?}"
    );
    assert_eq!(by_tag.revision.as_str(), full);
    assert_eq!(by_tag.tag.as_deref(), Some("release/next"));
    assert_eq!(by_tag.time.to_rfc3339(), "2025-02-03T04:05:06Z");

    let by_commit = git.resolve(&id, &q(&full), &none()).unwrap();
    assert_eq!(by_commit.version, by_tag.version);
    assert_eq!(by_commit.revision, by_tag.revision);
    assert_eq!(by_commit.tag, None);

    for (query, want) in [
        ("work", "branches"),
        (&full[..12], "abbreviated commit IDs"),
        ("refs/heads/work", "branches"),
        ("not a valid tag name", "not a valid tag name"),
        ("HEAD", "branches"),
    ] {
        let err = git.resolve(&id, &q(query), &none()).unwrap_err();
        assert!(
            matches!(err, StoreError::UnsupportedQuery { .. }) && err.to_string().contains(want),
            "{query}: {err}"
        );
    }
    let err = git.resolve(&id, &VersionQuery::None, &none()).unwrap_err();
    assert!(matches!(err, StoreError::UnsupportedQuery { .. }));

    let snapshot = git.fetch(&id, &by_tag, &none()).unwrap();
    assert_eq!(snapshot.repo, id);
    assert_eq!(snapshot.version, by_tag);
    assert_eq!(snapshot.source_key, repo.url().source_key());
    assert_eq!(
        paths(&snapshot),
        [
            "README.md",
            "catalog/review/SKILL.md",
            "catalog/review/notes.txt"
        ]
    );

    // A newly added higher tag on an ancestor must not invalidate a
    // pseudo-version that already names this commit.
    repo.tag_at("v9.0.0", "HEAD~1");
    let locked = git.resolve_version(&id, &by_tag.version, &none()).unwrap();
    assert_eq!(locked, ResolvedNoTag::from(&by_tag).0);

    // A Go-style pseudo-version with another base is not canonical.
    let forged = version(&format!(
        "v2.9.1-0.{}-{}",
        by_tag
            .version
            .pseudo_time()
            .unwrap()
            .to_rfc3339()
            .replace(['-', 'T', ':', 'Z'], ""),
        by_tag.revision.short()
    ));
    let fresh = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let err = fresh.resolve_version(&id, &forged, &none()).unwrap_err();
    assert!(err.to_string().contains("not canonical"), "{err}");

    // A pseudo-version whose time does not match the commit is rejected.
    let wrong_time = version(&format!(
        "v0.0.0-20200101000000-{}",
        by_tag.revision.short()
    ));
    let err = fresh
        .resolve_version(&id, &wrong_time, &none())
        .unwrap_err();
    assert!(err.to_string().contains("timestamp"), "{err}");

    // An unknown semantic tag is NotFound.
    let err = fresh
        .resolve_version(&id, &version("v7.0.0"), &none())
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err}");
}

/// Resolving a pseudo-version reports no tag even if it was found by tag.
struct ResolvedNoTag(skillmod_store::ResolvedVersion);

impl From<&skillmod_store::ResolvedVersion> for ResolvedNoTag {
    fn from(v: &skillmod_store::ResolvedVersion) -> Self {
        let mut v = v.clone();
        v.tag = None;
        ResolvedNoTag(v)
    }
}

#[test]
fn full_commit_cannot_be_shadowed_by_hex_tag() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "first\n");
    let first = repo.commit("first", "2025-05-06T07:08:09Z");
    repo.write("README.md", "second\n");
    let second = repo.commit("second", "2025-06-07T08:09:10Z");
    repo.tag_at(&first, &second);

    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git
        .resolve(&repo_path("example.com/acme/skills"), &q(&first), &none())
        .unwrap();
    assert_eq!(resolved.revision.as_str(), first);
}

#[test]
fn pseudo_version_survives_deleted_ancestor_tag_in_fresh_cache() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "tagged base\n");
    repo.commit("tagged base", "2025-07-01T01:02:03Z");
    repo.tag("v3.2.1");
    repo.write("README.md", "locked commit\n");
    let full = repo.commit("locked commit", "2025-07-02T01:02:03Z");

    let id = repo_path("example.com/acme/tag-independent-pseudo");
    let first = source(
        repo.url(),
        &temp.path().join("first-vcs"),
        false,
        Limits::default(),
    );
    let locked = first.resolve(&id, &q(&full), &none()).unwrap();
    assert!(
        locked
            .version
            .as_str()
            .starts_with("v0.0.0-20250702010203-"),
        "{locked:?}"
    );

    repo.git(&["tag", "-d", "v3.2.1"]);
    let second = source(
        repo.url(),
        &temp.path().join("second-vcs"),
        false,
        Limits::default(),
    );
    let resolved = second
        .resolve_version(&id, &locked.version, &none())
        .unwrap();
    assert_eq!(resolved, locked);
}

#[test]
fn pseudo_version_cannot_be_shadowed_by_hex_tag() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "locked commit\n");
    let locked_rev = repo.commit("locked commit", "2025-07-03T01:02:03Z");
    let id = repo_path("example.com/acme/tag-shadow");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let locked = git.resolve(&id, &q(&locked_rev), &none()).unwrap();

    repo.write("README.md", "tag target\n");
    repo.commit("tag target", "2025-07-04T01:02:03Z");
    repo.tag_at(&locked_rev[..12], "HEAD");

    let fresh = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = fresh
        .resolve_version(&id, &locked.version, &none())
        .unwrap();
    assert_eq!(resolved, locked);
}

#[test]
fn replacement_refs_are_ignored() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "locked tree\n");
    let locked = repo.commit("locked commit", "2025-07-05T01:02:03Z");
    repo.write("README.md", "replacement tree\n");
    let replacement = repo.commit("replacement commit", "2025-07-06T01:02:03Z");
    repo.git(&["replace", &locked, &replacement]);

    let id = repo_path("example.com/acme/replacement-ref");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q(&locked), &none()).unwrap();
    assert_eq!(resolved.time.to_rfc3339(), "2025-07-05T01:02:03Z");
    let snapshot = git.fetch(&id, &resolved, &none()).unwrap();
    let readme = snapshot
        .files
        .iter()
        .find(|f| f.path == "README.md")
        .unwrap();
    assert_eq!(readme.data, b"locked tree\n");
}

#[test]
fn latest_prefers_release_and_lists_only_canonical_semver_tags() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "test\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    for tag in [
        "v9.0.0",
        "v10.0.0-rc.1",
        "v11.0",
        "v12.0.0+build",
        "v0.0.0-20250101000000-abcdefabcdef",
    ] {
        repo.tag(tag);
    }
    let id = repo_path("example.com/acme/skills/v42");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let versions: Vec<String> = git
        .list_versions(&none())
        .unwrap()
        .into_iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(versions, ["v10.0.0-rc.1", "v9.0.0"]);
    assert_eq!(
        git.resolve(&id, &VersionQuery::Latest, &none())
            .unwrap()
            .version
            .as_str(),
        "v9.0.0"
    );
    let pre = git.resolve(&id, &q("v10.0.0-rc.1"), &none()).unwrap();
    assert_eq!(pre.version.as_str(), "v10.0.0-rc.1");
    for arbitrary in ["v11.0", "v12.0.0+build"] {
        let resolved = git.resolve(&id, &q(arbitrary), &none()).unwrap();
        assert!(resolved.version.is_pseudo(), "{arbitrary}: {resolved:?}");
    }
}

#[test]
fn latest_falls_back_to_prerelease() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "test\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0-rc.1");
    repo.tag("v1.0.0-rc.2");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let latest = git
        .resolve(&repo_path("example.com/x"), &VersionQuery::Latest, &none())
        .unwrap();
    assert_eq!(latest.version.as_str(), "v1.0.0-rc.2");
}

#[test]
fn annotated_tags_resolve_to_their_commit() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "test\n");
    let head = repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.git(&["tag", "-a", "v1.0.0", "-m", "release"]);
    repo.git(&["tag", "-a", "v1.1.0", "-m", "nested", "v1.0.0"]);
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let versions = git.list_versions(&none()).unwrap();
    assert_eq!(versions.len(), 2);
    for v in &versions {
        assert_eq!(v.revision.as_str(), head, "{v:?}");
    }
}

#[test]
fn semantic_tag_on_non_commit_is_skipped() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "test\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let blob = repo.git(&["hash-object", "-w", "README.md"]);
    repo.tag_at("v9.0.0", &blob);

    let id = repo_path("example.com/acme/non-commit-tag");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let versions = git.list_versions(&none()).unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version.as_str(), "v1.0.0");
    let latest = git.resolve(&id, &VersionQuery::Latest, &none()).unwrap();
    assert_eq!(latest.version.as_str(), "v1.0.0");
    let err = git.resolve(&id, &q("v9.0.0"), &none()).unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err}");
}

#[test]
fn latest_falls_back_to_head_without_semver_tags() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "first\n");
    repo.commit("first", "2025-03-04T05:06:07Z");
    repo.tag("spring-release");
    repo.write("README.md", "head\n");
    let head = repo.commit("head", "2025-04-05T06:07:08Z");

    let id = repo_path("example.com/acme/untagged");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let latest = git.resolve(&id, &VersionQuery::Latest, &none()).unwrap();
    assert_eq!(latest.revision.as_str(), head);
    assert!(
        latest
            .version
            .as_str()
            .starts_with("v0.0.0-20250405060708-"),
        "{latest:?}"
    );
    assert_eq!(latest.tag, None);
}

#[test]
fn latest_on_empty_repository_is_not_found() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let err = git
        .resolve(
            &repo_path("example.com/empty"),
            &VersionQuery::Latest,
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }), "{err}");
}

#[test]
fn refresh_prunes_deleted_semantic_tags() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "tag pruning\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    repo.tag("v2.0.0");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    let versions: Vec<String> = git
        .list_versions(&none())
        .unwrap()
        .into_iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(versions, ["v2.0.0", "v1.0.0"]);

    repo.git(&["tag", "-d", "v2.0.0"]);
    // A new handle refreshes the mirror.
    let git = source(repo.url(), &vcs, false, Limits::default());
    let versions: Vec<String> = git
        .list_versions(&none())
        .unwrap()
        .into_iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(versions, ["v1.0.0"]);
}

#[test]
fn latest_tracks_changed_remote_head() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "old default\n");
    repo.commit("old default", "2025-06-01T01:02:03Z");
    let vcs = temp.path().join("vcs");
    let id = repo_path("example.com/acme/default-head");
    let initial = source(repo.url(), &vcs, false, Limits::default())
        .resolve(&id, &VersionQuery::Latest, &none())
        .unwrap();

    repo.git(&["checkout", "-qb", "next-default"]);
    repo.write("README.md", "new default\n");
    let want = repo.commit("new default", "2025-06-02T01:02:03Z");
    assert_ne!(want, initial.revision.as_str());

    let latest = source(repo.url(), &vcs, false, Limits::default())
        .resolve(&id, &VersionQuery::Latest, &none())
        .unwrap();
    assert_eq!(latest.revision.as_str(), want);
}

#[test]
fn archive_resource_limits() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.skill("catalog/review", "review");
    repo.write("README.md", &"x".repeat(1024));
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let vcs = temp.path().join("vcs");
    let id = repo_path("example.com/acme/limited");
    let resolved = source(repo.url(), &vcs, false, Limits::default())
        .resolve(&id, &q("v1.0.0"), &none())
        .unwrap();

    let cases = [
        (
            Limits {
                max_archive_bytes: 512,
                ..Limits::default()
            },
            "archive bytes",
        ),
        (
            Limits {
                max_extracted_bytes: 8,
                ..Limits::default()
            },
            "extracted bytes",
        ),
        (
            Limits {
                max_files: 1,
                ..Limits::default()
            },
            "files",
        ),
    ];
    for (limits, want) in cases {
        let git = source(repo.url(), &vcs, false, limits);
        let err = git.fetch(&id, &resolved, &none()).unwrap_err();
        match err {
            StoreError::LimitExceeded { kind, .. } => assert_eq!(kind, want),
            other => panic!("{want}: {other}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn symlinks_are_rejected() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("target.txt", "target\n");
    std::os::unix::fs::symlink("target.txt", repo.dir.join("link.txt")).unwrap();
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/symlink");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let err = git.fetch(&id, &resolved, &none()).unwrap_err();
    assert!(
        matches!(err, StoreError::UnsafePath { .. }) && err.to_string().contains("non-regular"),
        "{err}"
    );
}

#[test]
fn submodules_are_rejected() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    let head = repo.commit("initial", "2025-01-01T00:00:00Z");
    // Add a gitlink without needing a reachable submodule repository.
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},vendor/sub"),
    ]);
    repo.git(&["commit", "-qm", "gitlink"]);
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/submodule");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let err = git.fetch(&id, &resolved, &none()).unwrap_err();
    assert!(err.to_string().contains("submodule"), "{err}");
}

#[test]
fn case_colliding_paths_are_rejected() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    // Build a tree with colliding names without relying on a case-sensitive
    // work tree.
    let blob = {
        repo.write("blob.txt", "x\n");
        repo.git(&["hash-object", "-w", "blob.txt"])
    };
    std::fs::remove_file(repo.dir.join("blob.txt")).unwrap();
    for name in ["Skill.md", "skill.md"] {
        repo.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{name}"),
        ]);
    }
    repo.git(&["commit", "-qm", "collide"]);
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/collide");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let err = git.fetch(&id, &resolved, &none()).unwrap_err();
    assert!(err.to_string().contains("collide"), "{err}");
}

#[test]
fn executable_bit_is_preserved() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("scripts/run.sh", "#!/bin/sh\n");
    repo.write("README.md", "x\n");
    repo.git(&["add", "-A"]);
    repo.git(&["update-index", "--chmod=+x", "scripts/run.sh"]);
    repo.git(&["commit", "-qm", "initial"]);
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/exec");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let snapshot = git.fetch(&id, &resolved, &none()).unwrap();
    let exec: Vec<(&str, bool)> = snapshot
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.executable))
        .collect();
    assert_eq!(exec, [("README.md", false), ("scripts/run.sh", true)]);
}

#[test]
fn long_paths_survive_pax_headers() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    let long = format!("{}/SKILL.md", "deeply-nested-directory".repeat(6));
    repo.write(&long, "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/long");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let snapshot = git.fetch(&id, &resolved, &none()).unwrap();
    assert_eq!(paths(&snapshot), [long.as_str()]);
}

#[test]
fn offline_uses_existing_mirror_and_never_clones() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "manifest-free repository\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let vcs = temp.path().join("vcs");
    let id = repo_path("example.com/acme/offline");
    source(repo.url(), &vcs, false, Limits::default())
        .list_versions(&none())
        .unwrap();

    let url = repo.url();
    std::fs::rename(&repo.dir, temp.path().join("unavailable")).unwrap();
    let offline = source(url.clone(), &vcs, true, Limits::default());
    let versions = offline.list_versions(&none()).unwrap();
    assert_eq!(versions.len(), 1);
    let resolved = offline.resolve(&id, &q("v1.0.0"), &none()).unwrap();
    let snapshot = offline.fetch(&id, &resolved, &none()).unwrap();
    assert_eq!(paths(&snapshot), ["README.md"]);

    // Online refresh of a vanished source fails as a Git error that says
    // the repository is missing (retrying unchanged will not help).
    let online = source(url.clone(), &vcs, false, Limits::default());
    let err = online.list_versions(&none()).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Git {
                failure: GitFailure::RepositoryNotFound,
                ..
            }
        ),
        "{err}"
    );
    assert!(!err.is_transient());

    let uncached = source(url, &temp.path().join("empty-vcs"), true, Limits::default());
    let err = uncached.list_versions(&none()).unwrap_err();
    assert!(matches!(err, StoreError::Offline { .. }), "{err}");
    assert!(
        !temp.path().join("empty-vcs").exists()
            || std::fs::read_dir(temp.path().join("empty-vcs"))
                .unwrap()
                .next()
                .is_none()
    );
}

#[test]
fn prefixed_tags_are_arbitrary_tags_and_archive_is_whole_repository() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "repository root\n");
    repo.skill("collections/quality/review", "review");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("collections/quality/v1.0.0");
    repo.tag("v3.0.0");
    let id = repo_path("example.com/acme/quality");
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let versions = git.list_versions(&none()).unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version.as_str(), "v3.0.0");
    let snapshot = git.fetch(&id, &versions[0], &none()).unwrap();
    assert_eq!(
        paths(&snapshot),
        ["README.md", "collections/quality/review/SKILL.md"]
    );
    let prefixed = git
        .resolve(&id, &q("collections/quality/v1.0.0"), &none())
        .unwrap();
    assert!(prefixed.version.is_pseudo());
}

#[test]
fn progress_and_cancellation() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/progress");

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let task = TaskContext {
        cancel: CancelToken::new(),
        progress: Some(Arc::new(move |e: StoreProgress| {
            sink.lock().unwrap().push(e)
        })),
    };
    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let resolved = git.resolve(&id, &q("v1.0.0"), &task).unwrap();
    git.fetch(&id, &resolved, &task).unwrap();
    let events = events.lock().unwrap();
    assert!(
        matches!(events[0], StoreProgress::Cloning { .. }),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StoreProgress::Resolving { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StoreProgress::Archiving { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StoreProgress::Fetching { .. })),
        "one handle refreshes once: {events:?}"
    );

    let cancelled = TaskContext::none();
    cancelled.cancel.cancel();
    let fresh = source(
        repo.url(),
        &temp.path().join("vcs2"),
        false,
        Limits::default(),
    );
    let err = fresh.resolve(&id, &q("v1.0.0"), &cancelled).unwrap_err();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    let err = git.fetch(&id, &resolved, &cancelled).unwrap_err();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
}

#[test]
fn file_url_sources_work() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let url = GitUrl::parse(&format!("file://{}", repo.dir.display())).unwrap();
    let git = source(url, &temp.path().join("vcs"), false, Limits::default());
    let versions = git.list_versions(&none()).unwrap();
    assert_eq!(versions[0].version, Version::parse("v1.0.0").unwrap());
}

#[test]
fn helper_functions() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "work");
    repo.write("README.md", "x\n");
    let head = repo.commit("initial", "2025-08-09T10:11:12Z");
    let program = std::path::Path::new("git");

    assert!(git_version(program).unwrap().starts_with("git version"));
    let time = commit_time(program, &repo.dir, &repo.commit_id(&head)).unwrap();
    assert_eq!(time.to_rfc3339(), "2025-08-09T10:11:12Z");

    std::fs::create_dir_all(repo.dir.join("sub/dir")).unwrap();
    let root = work_tree_root(program, &repo.dir.join("sub/dir")).unwrap();
    assert_eq!(
        std::fs::canonicalize(root).unwrap(),
        std::fs::canonicalize(&repo.dir).unwrap()
    );
    let outside = temp.path().join("not-a-repo");
    std::fs::create_dir_all(&outside).unwrap();
    // The temp directory itself is not inside a Git work tree.
    if work_tree_root(program, temp.path()).is_none() {
        assert_eq!(work_tree_root(program, &outside), None);
    }

    assert_eq!(infer_module_path(program, &repo.dir), None);
    repo.git(&["remote", "add", "origin", "git@github.com:acme/product.git"]);
    assert_eq!(
        infer_module_path(program, &repo.dir).unwrap().as_str(),
        "github.com/acme/product"
    );
    repo.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/acme/other.git",
    ]);
    assert_eq!(
        infer_module_path(program, &repo.dir).unwrap().as_str(),
        "github.com/acme/other"
    );

    let err = git_version(std::path::Path::new("/nonexistent/git-binary")).unwrap_err();
    assert!(matches!(err, StoreError::GitUnavailable { .. }), "{err}");
}

#[test]
fn list_tags_includes_other_tags_pinned_as_commits() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "first\n");
    let first = repo.commit("first", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    repo.git(&["tag", "-a", "nightly", "-m", "annotated"]);
    repo.write("README.md", "second\n");
    let second = repo.commit("second", "2025-02-01T00:00:00Z");
    repo.tag("v2.0.0-rc.1");
    repo.tag("release-2025");
    // Pseudo-version-shaped tags and tags on blobs are not offered.
    repo.tag("v0.0.0-20250101000000-0123456789ab");
    let blob = repo.git(&["hash-object", "-w", "README.md"]);
    repo.tag_at("blob-tag", &blob);

    let git = source(
        repo.url(),
        &temp.path().join("vcs"),
        false,
        Limits::default(),
    );
    let tags = git.list_tags(&none()).unwrap();
    let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["nightly", "release-2025", "v1.0.0", "v2.0.0-rc.1"]);
    let nightly = &tags[0];
    assert_eq!(nightly.semantic, None);
    assert_eq!(nightly.pin.revision.as_str(), first);
    assert!(nightly.pin.version.is_pseudo(), "{:?}", nightly.pin);
    assert!(
        nightly
            .pin
            .version
            .as_str()
            .starts_with("v0.0.0-20250101000000-"),
        "{:?}",
        nightly.pin
    );
    assert_eq!(nightly.pin.tag.as_deref(), Some("nightly"));
    assert_eq!(tags[1].pin.revision.as_str(), second);
    assert_eq!(tags[2].semantic, Some(version("v1.0.0")));
    assert_eq!(tags[2].pin.version, version("v1.0.0"));
    assert_eq!(tags[3].semantic, Some(version("v2.0.0-rc.1")));

    // The semantic subset is what list_versions reports, newest first.
    let versions: Vec<String> = git
        .list_versions(&none())
        .unwrap()
        .into_iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(versions, ["v2.0.0-rc.1", "v1.0.0"]);

    // Offline, the existing mirror answers without a fetch.
    let offline = source(
        repo.url(),
        &temp.path().join("vcs"),
        true,
        Limits::default(),
    );
    assert_eq!(offline.list_tags(&none()).unwrap(), tags);
}

/// Cancellation is honored while another process holds the mirror lock
/// (a long clone or fetch of the same source).
#[test]
fn cancellation_interrupts_waiting_for_the_mirror_lock() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/locked");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    std::fs::create_dir_all(&vcs).unwrap();
    let mut lock_path = git.mirror_dir().into_os_string();
    lock_path.push(".lock");
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    holder.lock().unwrap();
    // Release eventually so a regression fails instead of hanging.
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(6));
        drop(holder);
    });

    let task = TaskContext::none();
    let cancel = task.cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let err = git.resolve(&id, &q("v1.0.0"), &task).unwrap_err();
    let waited = started.elapsed();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    assert!(
        waited < std::time::Duration::from_secs(5),
        "cancellation took {waited:?}"
    );
    release.join().unwrap();
}

/// Git leaves `*.lock` files behind when it is killed while updating refs
/// (cancellation, a crash, power loss). Holding the mirror lock, skillmod
/// knows no other Git process is updating the mirror, so they are stale and
/// must not break every later fetch.
#[test]
fn stale_ref_locks_do_not_break_fetch() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let id = repo_path("example.com/acme/stale");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    git.resolve(&id, &q("v1.0.0"), &none()).unwrap();

    repo.write("README.md", "y\n");
    repo.commit("second", "2025-01-02T00:00:00Z");
    repo.tag("v1.1.0");
    let mirror = git.mirror_dir();
    std::fs::create_dir_all(mirror.join("refs/tags")).unwrap();
    std::fs::write(mirror.join("refs/tags/v1.1.0.lock"), "").unwrap();
    std::fs::write(mirror.join("refs/heads/main.lock"), "").unwrap();
    std::fs::write(mirror.join("packed-refs.lock"), "").unwrap();

    let fresh = source(repo.url(), &vcs, false, Limits::default());
    let resolved = fresh.resolve(&id, &q("v1.1.0"), &none()).unwrap();
    assert_eq!(resolved.revision, repo.commit_id("v1.1.0"));
    assert!(!mirror.join("refs/tags/v1.1.0.lock").exists());
    assert!(!mirror.join("packed-refs.lock").exists());
}

/// A clone staging directory left by a killed process is removed by the
/// next clone of the same source; another source's is left alone.
#[test]
fn abandoned_clone_staging_is_removed() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write("README.md", "x\n");
    repo.commit("initial", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    let name = git
        .mirror_dir()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mine = vcs.join(format!(".{name}-clone-999-1-1"));
    let theirs = vcs.join(".git-0000-clone-999-1-1");
    for dir in [&mine, &theirs] {
        std::fs::create_dir_all(dir.join("objects/pack")).unwrap();
        std::fs::write(dir.join("objects/pack/tmp_pack_x"), "partial").unwrap();
        let mut perms = std::fs::metadata(dir.join("objects/pack/tmp_pack_x"))
            .unwrap()
            .permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(dir.join("objects/pack/tmp_pack_x"), perms).unwrap();
    }
    git.resolve(
        &repo_path("example.com/acme/staging"),
        &q("v1.0.0"),
        &none(),
    )
    .unwrap();
    assert!(!mine.exists());
    assert!(theirs.exists());
    let leftovers: Vec<_> = std::fs::read_dir(&vcs)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("clone"))
        .collect();
    assert_eq!(leftovers, [".git-0000-clone-999-1-1"]);
}
