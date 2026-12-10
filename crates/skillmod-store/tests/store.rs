//! `Store::ensure` end to end against real Git repositories: owning-layer
//! checksums, frozen mode, offline mode, moved tags, and source binding.

mod support;

use skillmod_store::layers::{LayeredMap, NamedMap, merge_declarations, merge_mappings};
use skillmod_store::manifest::{RepoDecl, read_manifest};
use skillmod_store::task::TaskContext;
use skillmod_store::{
    EnsureRequest, GitUrl, Layer, Store, StoreError, SumCheck, SumEntry, SumFile, VersionQuery,
};
use support::{Temp, TestRepo, repo_path, version};

fn none() -> TaskContext {
    TaskContext::none()
}

fn decl(repo: &TestRepo, path: &str, v: &str) -> RepoDecl {
    RepoDecl {
        path: repo_path(path),
        version: version(v),
        source: repo.url(),
        pos: None,
    }
}

fn request<'a>(decl: &'a RepoDecl, sums: &'a SumFile) -> EnsureRequest<'a> {
    EnsureRequest {
        decl,
        owner: Layer::Repository,
        sums,
        frozen: false,
        offline: false,
    }
}

fn tools_repo(temp: &Temp) -> TestRepo {
    let repo = TestRepo::new(temp.path(), "tools");
    repo.skill("skills/review", "review");
    repo.write("README.md", "tools\n");
    repo.commit("v1", "2025-01-01T00:00:00Z");
    repo.tag("v1.0.0");
    repo
}

#[test]
fn ensure_downloads_records_and_reuses() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");

    let mut sums = SumFile::new();
    let first = store.ensure(request(&decl, &sums), &none()).unwrap();
    assert!(first.downloaded);
    assert_eq!(first.checksum, SumCheck::Absent);
    assert!(first.entry.dir.join("skills/review/SKILL.md").is_file());
    assert_eq!(first.entry.origin, repo.url().redacted());

    // The caller records the checksum in the owning layer's sum file.
    sums.add(SumEntry {
        repo: decl.path.clone(),
        version: decl.version.clone(),
        hash: first.entry.hash.clone(),
    })
    .unwrap();

    let second = store
        .ensure(
            EnsureRequest {
                frozen: true,
                ..request(&decl, &sums)
            },
            &none(),
        )
        .unwrap();
    assert!(!second.downloaded);
    assert_eq!(second.checksum, SumCheck::Match);
    assert_eq!(second.entry, first.entry);

    // Offline after a warm cache, even with the source gone.
    std::fs::rename(&repo.dir, temp.path().join("gone")).unwrap();
    let offline = store
        .ensure(
            EnsureRequest {
                offline: true,
                frozen: true,
                ..request(&decl, &sums)
            },
            &none(),
        )
        .unwrap();
    assert!(!offline.downloaded);
}

#[test]
fn frozen_requires_the_owning_layer_sum_before_fetching() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let empty = SumFile::new();

    let err = store
        .ensure(
            EnsureRequest {
                owner: Layer::Local,
                frozen: true,
                ..request(&decl, &empty)
            },
            &none(),
        )
        .unwrap_err();
    match err {
        StoreError::MissingChecksum { layer, .. } => assert_eq!(layer, Layer::Local),
        other => panic!("{other}"),
    }
    // Nothing was fetched or installed.
    assert!(!store.dirs().vcs_cache().exists());
    assert!(store.cache().list().unwrap().entries.is_empty());

    // A sum recorded by another layer does not authenticate this one; the
    // caller passes only the owning layer's file. With the right file,
    // frozen succeeds.
    let mut owning = SumFile::new();
    let unfrozen = store.ensure(request(&decl, &empty), &none()).unwrap();
    owning
        .add(SumEntry {
            repo: decl.path.clone(),
            version: decl.version.clone(),
            hash: unfrozen.entry.hash.clone(),
        })
        .unwrap();
    store
        .ensure(
            EnsureRequest {
                owner: Layer::Local,
                frozen: true,
                ..request(&decl, &owning)
            },
            &none(),
        )
        .unwrap();

    // Frozen with a warm cache but an empty sum file still refuses.
    let err = store
        .ensure(
            EnsureRequest {
                frozen: true,
                ..request(&decl, &empty)
            },
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::MissingChecksum { .. }), "{err}");
}

#[test]
fn moved_tag_is_rejected() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let first_store = support::store(&temp.path().join("first"));
    let ensured = first_store
        .ensure(request(&decl, &SumFile::new()), &none())
        .unwrap();
    let mut sums = SumFile::new();
    sums.add(SumEntry {
        repo: decl.path.clone(),
        version: decl.version.clone(),
        hash: ensured.entry.hash.clone(),
    })
    .unwrap();

    repo.write(
        "skills/review/SKILL.md",
        "---\nname: review\ndescription: changed\n---\n",
    );
    repo.commit("rewrite", "2025-02-01T00:00:00Z");
    repo.move_tag("v1.0.0");

    // The warm cache keeps serving the authenticated snapshot.
    let cached = first_store.ensure(request(&decl, &sums), &none()).unwrap();
    assert_eq!(cached.entry.hash, ensured.entry.hash);

    // A fresh machine fetches the moved tag and refuses it before
    // installing anything.
    let fresh = support::store(&temp.path().join("fresh"));
    let err = fresh.ensure(request(&decl, &sums), &none()).unwrap_err();
    assert!(matches!(err, StoreError::ChecksumMismatch { .. }), "{err}");
    assert!(fresh.cache().list().unwrap().entries.is_empty());
}

#[test]
fn cached_entry_from_another_source_is_rebound_only_for_identical_content() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let original = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let first = store
        .ensure(request(&original, &SumFile::new()), &none())
        .unwrap();

    // The same repository under another URL serves the same tree.
    let fork_url = GitUrl::parse(&format!("file://{}", repo.dir.display())).unwrap();
    let fork = RepoDecl {
        source: fork_url.clone(),
        ..original.clone()
    };
    // Offline it can't be proven: refused.
    let err = store
        .ensure(
            EnsureRequest {
                offline: true,
                ..request(&fork, &SumFile::new())
            },
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::SourceMismatch { .. }), "{err}");
    // Online, the cached copy moves to the declared URL.
    let rebound = store
        .ensure(request(&fork, &SumFile::new()), &none())
        .unwrap();
    assert!(rebound.rebound);
    assert!(!rebound.downloaded);
    assert_eq!(rebound.entry.hash, first.entry.hash);
    assert_eq!(rebound.entry.source_key, fork_url.source_key());

    // A URL serving different content for the version is refused, and the
    // cached copy stays bound to the URL it had.
    let other = TestRepo::new(temp.path(), "impostor");
    other.skill("skills/review", "review");
    other.write("README.md", "something else\n");
    other.commit("v1", "2025-01-01T00:00:00Z");
    other.tag("v1.0.0");
    let impostor = RepoDecl {
        source: other.url(),
        ..original.clone()
    };
    let err = store
        .ensure(request(&impostor, &SumFile::new()), &none())
        .unwrap_err();
    assert!(matches!(err, StoreError::SourceMismatch { .. }), "{err}");
    let entry = store
        .cache()
        .lookup(&original.path, &original.version)
        .unwrap()
        .unwrap();
    assert_eq!(entry.source_key, fork_url.source_key());
}

#[test]
fn offline_cold_cache_fails_cleanly() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let err = store
        .ensure(
            EnsureRequest {
                offline: true,
                ..request(&decl, &SumFile::new())
            },
            &none(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::Offline { .. }), "{err}");
    assert!(err.is_transient());

    // With a warm VCS mirror (but no snapshot), offline can still install.
    store.list_versions(&repo.url(), false, &none()).unwrap();
    let ensured = store
        .ensure(
            EnsureRequest {
                offline: true,
                ..request(&decl, &SumFile::new())
            },
            &none(),
        )
        .unwrap();
    assert!(ensured.downloaded);
}

#[test]
fn recorded_sum_mismatch_fails_before_install() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let wrong = skillmod_store::hash::hash_files(&[]);
    let mut sums = SumFile::new();
    sums.add(SumEntry {
        repo: decl.path.clone(),
        version: decl.version.clone(),
        hash: wrong,
    })
    .unwrap();
    let err = store.ensure(request(&decl, &sums), &none()).unwrap_err();
    assert!(matches!(err, StoreError::ChecksumMismatch { .. }), "{err}");
    assert!(store.cache().list().unwrap().entries.is_empty());
}

#[test]
fn tampered_cache_entry_fails_closed() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    let store = support::store(temp.path());
    let decl = decl(&repo, "github.com/acme/tools", "v1.0.0");
    let ensured = store
        .ensure(request(&decl, &SumFile::new()), &none())
        .unwrap();
    let skill = ensured.entry.dir.join("skills/review/SKILL.md");
    support::make_writable(&ensured.entry.dir);
    std::fs::write(&skill, "tampered").unwrap();
    let err = store
        .ensure(request(&decl, &SumFile::new()), &none())
        .unwrap_err();
    assert!(matches!(err, StoreError::CacheCorrupt { .. }), "{err}");
}

#[test]
fn pseudo_version_declarations_and_unpinned_fetches() {
    require_git!();
    let temp = Temp::new();
    let repo = tools_repo(&temp);
    repo.write("NEW.md", "new\n");
    repo.commit("next", "2025-03-04T05:06:07Z");
    let store = support::store(temp.path());
    let id = repo_path("github.com/acme/tools");

    let head = repo.head();
    let pinned = store
        .resolve(
            &id,
            &repo.url(),
            &VersionQuery::parse(&head).unwrap(),
            false,
            &none(),
        )
        .unwrap();
    assert!(
        pinned
            .version
            .as_str()
            .starts_with("v0.0.0-20250304050607-")
    );
    let decl = RepoDecl {
        path: id.clone(),
        version: pinned.version.clone(),
        source: repo.url(),
        pos: None,
    };
    let ensured = store
        .ensure(request(&decl, &SumFile::new()), &none())
        .unwrap();
    assert!(ensured.entry.dir.join("NEW.md").is_file());
    assert_eq!(ensured.entry.revision.as_str(), head);

    // `skills` / `diff` style fetches of undeclared versions.
    let v1 = store
        .resolve(
            &id,
            &repo.url(),
            &VersionQuery::parse("v1.0.0").unwrap(),
            false,
            &none(),
        )
        .unwrap();
    let entry = store
        .fetch_unpinned(&id, &repo.url(), &v1, false, &none())
        .unwrap();
    assert!(!entry.dir.join("NEW.md").exists());
    let again = store
        .fetch_unpinned(&id, &repo.url(), &v1, true, &none())
        .unwrap();
    assert_eq!(again, entry);
    let snapshot = store
        .fetch_snapshot(&id, &repo.url(), &v1, true, &none())
        .unwrap();
    assert_eq!(snapshot.files.len(), 2);

    let versions = store.list_versions(&repo.url(), false, &none()).unwrap();
    assert_eq!(versions.len(), 1);
}

#[test]
fn layered_repository_view_end_to_end() {
    require_git!();
    let temp = Temp::new();
    let tools = tools_repo(&temp);
    tools.skill("skills/notes", "notes");
    tools.commit("v1.1", "2025-01-02T00:00:00Z");
    tools.tag("v1.1.0");

    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let url = tools.dir.display().to_string();
    std::fs::write(
        project.join("skill.mod"),
        format!(
            "module github.com/acme/product\nskillmod 1\n\nrepo github.com/acme/tools v1.0.0 from git {url:?}\n\nmap github.com/acme/tools \"skills/review\"\n\ndisable notes\n"
        ),
    )
    .unwrap();
    std::fs::write(
        project.join("skill.local.mod"),
        format!(
            "skillmod 1\nrepo github.com/acme/tools v1.1.0 from git {url:?}\nmap github.com/acme/tools \"skills/notes\"\n"
        ),
    )
    .unwrap();

    let committed = read_manifest(Layer::Repository, &project.join("skill.mod")).unwrap();
    let local = read_manifest(Layer::Local, &project.join("skill.local.mod")).unwrap();
    let committed = committed.manifest_or_empty().unwrap();
    let local = local.manifest_or_empty().unwrap();
    let merged = merge_declarations(Some(&committed), Some(&local), &project).unwrap();
    let tools_decl = &merged.repos[&repo_path("github.com/acme/tools")];
    assert_eq!(tools_decl.owner, Layer::Local);
    assert_eq!(tools_decl.decl.version.as_str(), "v1.1.0");

    // Only the local layer's sums may authenticate the local declaration.
    let store: Store = support::store(temp.path());
    let local_sums = SumFile::read(&project.join("skill.local.sum")).unwrap();
    let ensured = store
        .ensure(
            EnsureRequest {
                decl: &tools_decl.decl,
                owner: tools_decl.owner,
                sums: &local_sums,
                frozen: false,
                offline: false,
            },
            &none(),
        )
        .unwrap();

    // Phase 2: names come from SKILL.md (here: the directory name).
    let named: Vec<NamedMap> = merged
        .maps
        .iter()
        .map(|m: &LayeredMap| {
            assert!(
                ensured
                    .entry
                    .dir
                    .join(m.decl.dir.as_str())
                    .join("SKILL.md")
                    .is_file()
            );
            NamedMap {
                name: m.decl.dir.file_name().unwrap().to_owned(),
                map: m.clone(),
            }
        })
        .collect();
    let mappings = merge_mappings(&named, &merged.disables);
    let active: Vec<&str> = mappings.active.keys().map(String::as_str).collect();
    assert_eq!(active, ["notes", "review"]);
    assert_eq!(mappings.active["notes"].layer, Layer::Local);
    assert!(mappings.collisions.is_empty());
}
