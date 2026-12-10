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
