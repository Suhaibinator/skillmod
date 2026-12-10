//! Opt-in tests against real GitHub over HTTPS. They are ignored by default
//! and also need `SKILLMOD_LIVE_GIT=1`, so `--include-ignored` in an
//! offline CI job does not fail:
//!
//! ```sh
//! SKILLMOD_LIVE_GIT=1 cargo test -p skillmod-store --test live_github -- --ignored --nocapture
//! ```
//!
//! The `user_config` tests run the user's real `git` with their own config
//! and credentials, exactly as skillmod does (so an `insteadOf` rewrite may
//! send them over SSH). The `plain_https` tests isolate Git from the user's
//! config, so they use HTTPS with no credentials at all.

#[cfg(unix)]
#[path = "support/remote.rs"]
mod remote;
mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use skillmod_store::task::TaskContext;
use skillmod_store::{GitFailure, GitOptions, GitSource, GitUrl, Limits, StoreError, VersionQuery};
use support::{Temp, repo_path};

/// A public repository of Agent Skills.
const PUBLIC_SKILLS: &str = "https://github.com/anthropics/skills.git";

fn enabled() -> bool {
    if std::env::var_os("SKILLMOD_LIVE_GIT").is_some_and(|v| v == "1") {
        return true;
    }
    eprintln!("set SKILLMOD_LIVE_GIT=1 to run live Git tests; skipping");
    false
}

fn source(url: &str, temp: &Temp, program: PathBuf) -> GitSource {
    GitSource::new(
        GitUrl::parse(url).unwrap(),
        GitOptions {
            program,
            vcs_dir: temp.path().join("vcs"),
            offline: false,
            limits: Limits::default(),
        },
    )
}

/// The user's own `git`.
fn user_git(_temp: &Temp) -> PathBuf {
    PathBuf::from("git")
}

/// `git` with an empty HOME and no global or system config: no
/// credentials, no URL rewrites, no SSH.
#[cfg(unix)]
fn isolated_git(temp: &Temp) -> PathBuf {
    remote::git_wrapper(&temp.path().join("isolated"), "", &[])
}

fn public_repository(program: fn(&Temp) -> PathBuf) {
    if !enabled() {
        return;
    }
    let temp = Temp::new();
    let git = source(PUBLIC_SKILLS, &temp, program(&temp));
    let id = repo_path("github.com/anthropics/skills");
    let task = TaskContext::none();

    let started = Instant::now();
    let versions = git.list_versions(&task).unwrap();
    eprintln!(
        "cloned {PUBLIC_SKILLS} in {:?}; {} semantic-version tags",
        started.elapsed(),
        versions.len()
    );

    let latest = git.resolve(&id, &VersionQuery::Latest, &task).unwrap();
    eprintln!("latest = {} ({})", latest.version, latest.revision);

    // Pin the exact commit from a cold cache, as a teammate would.
    let cold = Temp::new();
    let pinned = source(PUBLIC_SKILLS, &cold, program(&cold))
        .resolve(&id, &VersionQuery::Commit(latest.revision.clone()), &task)
        .unwrap();
    assert_eq!(pinned.revision, latest.revision);
    if latest.tag.is_none() {
        assert_eq!(pinned.version, latest.version);
    }

    let snapshot = git.fetch(&id, &latest, &task).unwrap();
    let skills: Vec<&str> = snapshot
        .files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| p.ends_with("/SKILL.md"))
        .collect();
    eprintln!(
        "snapshot: {} files, {} SKILL.md (e.g. {:?})",
        snapshot.files.len(),
        skills.len(),
        &skills[..skills.len().min(5)]
    );
    assert!(!skills.is_empty(), "no SKILL.md in {PUBLIC_SKILLS}");
    assert_eq!(snapshot.origin, "https://github.com/anthropics/skills.git");
}

fn missing_repository(program: fn(&Temp) -> PathBuf, allowed: &[GitFailure]) {
    if !enabled() {
        return;
    }
    let temp = Temp::new();
    let git = source(
        "https://github.com/anthropics/skillmod-live-test-no-such-repository.git",
        &temp,
        program(&temp),
    );
    let started = Instant::now();
    let err = git.list_versions(&TaskContext::none()).unwrap_err();
    let elapsed = started.elapsed();
    eprintln!("missing repository failed in {elapsed:?}: {err}");
    assert!(elapsed < Duration::from_secs(60), "took {elapsed:?}");
    match err {
        StoreError::Git { failure, .. } => assert!(allowed.contains(&failure), "{failure:?}"),
        other => panic!("{other}"),
    }
}

#[test]
#[ignore = "network: set SKILLMOD_LIVE_GIT=1 and run with --ignored"]
fn live_public_repository_user_config() {
    public_repository(user_git);
}

#[test]
#[ignore = "network: set SKILLMOD_LIVE_GIT=1 and run with --ignored"]
fn live_missing_repository_user_config() {
    // Depending on the user's credentials GitHub says "not found" or asks
    // for credentials.
    missing_repository(
        user_git,
        &[GitFailure::Auth, GitFailure::RepositoryNotFound],
    );
}

#[cfg(unix)]
#[test]
#[ignore = "network: set SKILLMOD_LIVE_GIT=1 and run with --ignored"]
fn live_public_repository_plain_https() {
    public_repository(isolated_git);
}

#[cfg(unix)]
#[test]
#[ignore = "network: set SKILLMOD_LIVE_GIT=1 and run with --ignored"]
fn live_missing_repository_plain_https_needs_credentials() {
    // Without credentials GitHub answers 401 for unknown (or private)
    // repositories; with prompts disabled that fails at once.
    missing_repository(isolated_git, &[GitFailure::Auth]);
}
