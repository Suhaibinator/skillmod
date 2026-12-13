//! Snapshot bytes must not depend on the platform or on the user's Git
//! end-of-line settings. Git for Windows ships `core.autocrlf=true` in its
//! system configuration, and `git archive` applies end-of-line conversion,
//! so without overriding it a Windows machine would hash every text file
//! differently from macOS and Linux and fail `skill.sum` verification.

mod support;

use std::process::Command;

use skillmod_store::task::TaskContext;
use skillmod_store::{Limits, VersionQuery};
use support::{Temp, TestRepo, repo_path, source};

/// Sets a configuration value in the bare mirror (repository-level config
/// stands in for the user's global or system config, which tests must not
/// touch).
fn mirror_config(mirror: &std::path::Path, key: &str, value: &str) {
    let status = Command::new("git")
        .arg("-C")
        .arg(mirror)
        .args(["config", key, value])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(status.success(), "git config {key} {value}");
}

#[test]
fn archive_ignores_end_of_line_settings() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write(".gitattributes", "*.md text=auto\n");
    repo.write("notes.txt", "one\ntwo\n");
    repo.skill("skills/review", "review");
    repo.commit("initial", "2025-01-02T03:04:05Z");
    repo.tag("v1.0.0");

    let id = repo_path("example.com/acme/eol");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    let none = TaskContext::none();
    let resolved = git
        .resolve(&id, &VersionQuery::parse("v1.0.0").unwrap(), &none)
        .unwrap();
    let plain = git.fetch(&id, &resolved, &none).unwrap();
    for file in &plain.files {
        assert!(
            !file.data.contains(&b'\r'),
            "{} has CR before any EOL settings",
            file.path
        );
    }

    // What Git for Windows' system config and a `core.eol=crlf` user would
    // ask for. Neither may change the snapshot.
    let mirror = git.mirror_dir();
    mirror_config(&mirror, "core.autocrlf", "true");
    mirror_config(&mirror, "core.eol", "crlf");
    let offline = source(repo.url(), &vcs, true, Limits::default());
    let converted = offline.fetch(&id, &resolved, &none).unwrap();
    assert_eq!(converted.files, plain.files);
}

/// Neither the repository's export attributes nor the user's attributes
/// file, filter drivers (Git LFS installs one globally) or `ident` may
/// change snapshot bytes: `export-subst` expands ref names that change as
/// the mirror's refs change, and filters depend on what each user has
/// installed (and may use the network).
#[test]
fn archive_ignores_export_attributes_and_user_filters() {
    require_git!();
    let temp = Temp::new();
    let repo = TestRepo::new(temp.path(), "src");
    repo.write(
        ".gitattributes",
        "version.txt export-subst\n*.bin filter=demo\nnotes.md export-ignore\n",
    );
    repo.write("version.txt", "refs: $Format:%D$\n");
    repo.write("data.bin", "raw\n");
    repo.write("notes.md", "one\ntwo\n");
    repo.write("ident.txt", "$Id$\n");
    repo.skill("skills/review", "review");
    repo.commit("initial", "2025-01-02T03:04:05Z");
    repo.tag("v1.0.0");

    let id = repo_path("example.com/acme/attrs");
    let vcs = temp.path().join("vcs");
    let git = source(repo.url(), &vcs, false, Limits::default());
    let none = TaskContext::none();
    let resolved = git
        .resolve(&id, &VersionQuery::parse("v1.0.0").unwrap(), &none)
        .unwrap();
    let plain = git.fetch(&id, &resolved, &none).unwrap();
    let file = |snapshot: &skillmod_store::Snapshot, path: &str| {
        snapshot
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| String::from_utf8_lossy(&f.data).into_owned())
    };
    // The committed bytes, not an expansion or an export filter.
    assert_eq!(
        file(&plain, "version.txt").as_deref(),
        Some("refs: $Format:%D$\n")
    );
    assert_eq!(file(&plain, "notes.md").as_deref(), Some("one\ntwo\n"));

    // A new tag changes what `%D` would expand to.
    repo.tag("v1.1.0");
    let attributes = temp.path().join("user-attributes");
    std::fs::write(
        &attributes,
        "*.md text eol=crlf\n*.txt ident\nskills/** export-ignore\n",
    )
    .unwrap();
    let mirror = git.mirror_dir();
    mirror_config(&mirror, "core.attributesFile", attributes.to_str().unwrap());
    mirror_config(&mirror, "filter.demo.smudge", "sed s/raw/smudged/");
    mirror_config(&mirror, "filter.demo.required", "true");
    let refreshed = source(repo.url(), &vcs, false, Limits::default());
    refreshed.list_versions(&none).unwrap();
    let converted = refreshed.fetch(&id, &resolved, &none).unwrap();
    assert_eq!(converted.files, plain.files);
}
