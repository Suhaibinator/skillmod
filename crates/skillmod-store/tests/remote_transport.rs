//! Remote transports without the network: smart HTTP through a local
//! `git http-backend`, and SSH (`ssh://` and SCP-style URLs) through a
//! `GIT_SSH_COMMAND` shim. Every remote here is on this machine, and the
//! user's own Git config, credentials and SSH setup are kept out.
//!
//! HTTP here is plain `http://127.0.0.1` (the only `http` skillmod
//! accepts). Git uses the same smart-HTTP client for `https://`; what these
//! tests do not exercise is TLS itself.

#![cfg(unix)]

#[path = "support/remote.rs"]
mod remote;
mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use remote::{HttpServer, ShimMode, git_wrapper, kill_recorded, publish_bare, push_all, ssh_shim};
use skillmod_store::task::{CancelToken, StoreProgress, TaskContext};
use skillmod_store::{
    CommitId, GitFailure, GitOptions, GitSource, GitUrl, Limits, StoreError, VersionQuery,
};
use support::{Temp, TestRepo, repo_path};

const USER: &str = "alice";
const PASSWORD: &str = "s3cret-pass";

fn none() -> TaskContext {
    TaskContext::none()
}

/// A source repository with two release tags and one untagged commit on
/// top, published as a bare repository at `<root>/acme/skills.git`.
struct Fixture {
    temp: Temp,
    repo: TestRepo,
    root: PathBuf,
    bare: PathBuf,
    v1_0: String,
    v1_1: String,
    head: String,
}

impl Fixture {
    fn new() -> Fixture {
        let temp = Temp::new();
        let repo = TestRepo::new(temp.path(), "src");
        repo.skill("skills/review", "review");
        let v1_0 = repo.commit("first", "2025-01-01T00:00:00Z");
        repo.tag("v1.0.0");
        repo.write("skills/review/notes.md", "notes\n");
        let v1_1 = repo.commit("second", "2025-02-01T00:00:00Z");
        repo.tag("v1.1.0");
        repo.skill("skills/lint", "lint");
        let head = repo.commit("third", "2025-03-01T00:00:00Z");
        let root = temp.path().join("server");
        let bare = publish_bare(&repo.dir, &root, "acme/skills.git");
        Fixture {
            temp,
            repo,
            root,
            bare,
            v1_0,
            v1_1,
            head,
        }
    }

    fn path(&self) -> &Path {
        self.temp.path()
    }

    /// A `git` wrapper in `<temp>/<name>` (isolated HOME and config).
    fn git(&self, name: &str, gitconfig: &str, env: &[(&str, &str)]) -> PathBuf {
        git_wrapper(&self.path().join(name), gitconfig, env)
    }

    fn source(&self, url: &str, program: &Path) -> GitSource {
        GitSource::new(
            GitUrl::parse(url).unwrap(),
            GitOptions {
                program: program.to_path_buf(),
                vcs_dir: self.path().join("vcs"),
                offline: false,
                limits: Limits::default(),
            },
        )
    }
}

fn commit(id: &str) -> CommitId {
    CommitId::parse(id).unwrap()
}

fn paths(snapshot: &skillmod_store::Snapshot) -> Vec<&str> {
    snapshot.files.iter().map(|f| f.path.as_str()).collect()
}

/// Lists, resolves `latest`, a tag, and a commit pin, and archives two of
/// them: the whole flow a remote source goes through.
fn exercise_source(fx: &Fixture, git: &GitSource) {
    let id = repo_path("example.com/acme/skills");
    let versions = git.list_versions(&none()).unwrap();
    let names: Vec<&str> = versions.iter().map(|v| v.version.as_str()).collect();
    assert_eq!(names, ["v1.1.0", "v1.0.0"]);

    let latest = git.resolve(&id, &VersionQuery::Latest, &none()).unwrap();
    assert_eq!(latest.version.as_str(), "v1.1.0");
    assert_eq!(latest.revision, commit(&fx.v1_1));

    let tagged = git
        .resolve(&id, &VersionQuery::parse("v1.0.0").unwrap(), &none())
        .unwrap();
    assert_eq!(tagged.revision, commit(&fx.v1_0));

    let pinned = git
        .resolve(&id, &VersionQuery::Commit(commit(&fx.head)), &none())
        .unwrap();
    assert!(pinned.version.is_pseudo(), "{pinned:?}");
    assert_eq!(pinned.revision, commit(&fx.head));
    assert_eq!(pinned.tag, None);

    let snapshot = git.fetch(&id, &tagged, &none()).unwrap();
    assert_eq!(paths(&snapshot), ["skills/review/SKILL.md"]);
    let snapshot = git.fetch(&id, &pinned, &none()).unwrap();
    assert_eq!(
        paths(&snapshot),
        [
            "skills/lint/SKILL.md",
            "skills/review/SKILL.md",
            "skills/review/notes.md"
        ]
    );
    assert_eq!(snapshot.origin, git.url().redacted());
}

fn git_failure(err: &StoreError) -> GitFailure {
    match err {
        StoreError::Git { failure, .. } => *failure,
        other => panic!("expected a Git error, got {other:?}: {other}"),
    }
}

/// No mirror (finished or staged) is left behind by a failed clone.
fn assert_no_mirror(fx: &Fixture) {
    let vcs = fx.path().join("vcs");
    let leftovers: Vec<String> = std::fs::read_dir(&vcs)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.ends_with(".lock"))
                .collect()
        })
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// ----------------------------------------------------------------- HTTP

#[test]
fn http_tags_latest_commit_pin_and_refresh() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    let program = fx.git("git-plain", "", &[]);
    let url = server.url("acme/skills.git");
    let git = fx.source(&url, &program);
    exercise_source(&fx, &git);
    let seen = server.seen();
    assert!(
        seen.iter()
            .any(|r| r.method == "POST" && r.target.ends_with("/git-upload-pack")),
        "{seen:?}"
    );

    // A new release appears on the next refresh (fetch over HTTP).
    fx.repo.tag("v1.2.0");
    push_all(&fx.repo.dir, &fx.bare);
    let fresh = fx.source(&url, &program);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let task = TaskContext {
        cancel: CancelToken::new(),
        progress: Some(Arc::new(move |e| sink.lock().unwrap().push(e))),
    };
    let latest = fresh
        .resolve(
            &repo_path("example.com/acme/skills"),
            &VersionQuery::Latest,
            &task,
        )
        .unwrap();
    assert_eq!(latest.version.as_str(), "v1.2.0");
    assert_eq!(latest.revision, commit(&fx.head));
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, StoreProgress::Fetching { url: u } if *u == url))
    );
}

#[test]
fn http_missing_repository_is_not_found() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    let program = fx.git("git-plain", "", &[]);
    let git = fx.source(&server.url("acme/missing.git"), &program);
    let err = git.list_versions(&none()).unwrap_err();
    assert_eq!(git_failure(&err), GitFailure::RepositoryNotFound, "{err}");
    assert!(!err.is_transient());
    assert!(err.to_string().contains("repository not found"), "{err}");
    assert_no_mirror(&fx);
}

#[test]
fn http_auth_required_fails_fast_without_credentials() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    // No credential helper: Git would have to prompt, and must not.
    let program = fx.git("git-plain", "", &[]);
    let git = fx.source(&server.url("private/acme/skills.git"), &program);
    let started = Instant::now();
    let err = git.list_versions(&none()).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(git_failure(&err), GitFailure::Auth, "{err}");
    assert!(!err.is_transient());
    let message = err.to_string();
    // The app keys its "couldn't sign in" copy on this word.
    assert!(message.contains("Authentication"), "{message}");
    assert!(message.contains("could not read Username"), "{message}");
    assert_no_mirror(&fx);
}

#[test]
fn http_credential_helper_is_used_and_secrets_stay_out_of_errors() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    let url = server.url("private/acme/skills.git");

    let helper = |password: &str| {
        format!(
            "[credential]\n\thelper = \"!f() {{ cat >/dev/null; echo username={USER}; echo password={password}; }}; f\"\n"
        )
    };
    let good = fx.git("git-good", &helper(PASSWORD), &[]);
    exercise_source(&fx, &fx.source(&url, &good));
    assert!(
        server.seen().iter().any(|r| r.authorization.is_some()),
        "credentials were never sent"
    );

    // Wrong password: an authentication failure that does not echo it.
    let vcs = fx.path().join("vcs-bad");
    let bad = GitSource::new(
        GitUrl::parse(&url).unwrap(),
        GitOptions {
            program: fx.git("git-bad", &helper("wr0ng-pass"), &[]),
            vcs_dir: vcs,
            offline: false,
            limits: Limits::default(),
        },
    );
    let err = bad.list_versions(&none()).unwrap_err();
    assert_eq!(git_failure(&err), GitFailure::Auth, "{err}");
    assert!(!err.to_string().contains("wr0ng-pass"), "{err}");
}

#[test]
fn http_credentials_injected_by_url_rewrites_are_redacted() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    // A common CI setup: a token spliced into the URL by `insteadOf`. Here
    // the token is wrong, so the request fails and Git reports the URL.
    let authority = server.authority();
    let config = format!(
        "[url \"http://{USER}:t0ken-secret@{authority}/\"]\n\tinsteadOf = http://{authority}/\n"
    );
    let program = fx.git("git-rewrite", &config, &[]);
    for path in ["private/acme/skills.git", "acme/missing.git"] {
        let git = fx.source(&server.url(path), &program);
        let err = git.list_versions(&none()).unwrap_err();
        let message = err.to_string();
        assert!(!message.contains("t0ken-secret"), "{message}");
        assert!(!format!("{err:?}").contains("t0ken-secret"), "{err:?}");
    }
    assert!(
        server.seen().iter().any(|r| r.authorization.is_some()),
        "the rewrite was not applied"
    );
}

#[test]
fn http_stalled_server_fails_with_a_network_error() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    // Skillmod's own default is 60 s of no progress; shorten it here (the
    // user's environment takes precedence over skillmod's default).
    let program = fx.git(
        "git-impatient",
        "",
        &[
            ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
            ("GIT_HTTP_LOW_SPEED_TIME", "2"),
        ],
    );
    let git = fx.source(&server.url("stall/acme/skills.git"), &program);
    let started = Instant::now();
    let err = git.list_versions(&none()).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(git_failure(&err), GitFailure::Network, "{err}");
    assert!(err.is_transient());
    assert_no_mirror(&fx);
}

#[test]
fn http_cancellation_stops_a_stalled_clone() {
    require_git!();
    let fx = Fixture::new();
    let server = HttpServer::start(&fx.root, USER, PASSWORD);
    let program = fx.git("git-plain", "", &[]);
    let git = fx.source(&server.url("stall/acme/skills.git"), &program);
    let task = TaskContext::none();
    let cancel = task.cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        cancel.cancel();
    });
    let started = Instant::now();
    let err = git.list_versions(&task).unwrap_err();
    canceller.join().unwrap();
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    assert_no_mirror(&fx);
}

// ------------------------------------------------------------------ SSH

/// A wrapper whose SSH command is the shim in `<temp>/<name>`.
fn ssh_git(fx: &Fixture, name: &str, mode: ShimMode) -> (PathBuf, PathBuf) {
    let dir = fx.path().join(name);
    let shim = ssh_shim(&dir, &fx.root, mode);
    let program = git_wrapper(
        &dir,
        "",
        &[
            ("GIT_SSH_COMMAND", shim.to_str().unwrap()),
            // The shim accepts OpenSSH options (-p, -o).
            ("GIT_SSH_VARIANT", "ssh"),
        ],
    );
    (program, dir)
}

fn shim_log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("ssh.log")).unwrap_or_default()
}

#[test]
fn ssh_url_with_user_and_port() {
    require_git!();
    let fx = Fixture::new();
    let (program, dir) = ssh_git(&fx, "ssh-serve", ShimMode::Serve);
    let url = "ssh://git@example.test:2222/acme/skills.git";
    let git = fx.source(url, &program);
    exercise_source(&fx, &git);
    assert_eq!(
        git.url().redacted(),
        "ssh://example.test:2222/acme/skills.git"
    );
    let log = shim_log(&dir);
    assert!(log.contains("-p 2222"), "{log}");
    assert!(log.contains("git@example.test"), "{log}");
    assert!(log.contains("git-upload-pack '/acme/skills.git'"), "{log}");
}

#[test]
fn scp_style_url() {
    require_git!();
    let fx = Fixture::new();
    let (program, dir) = ssh_git(&fx, "ssh-scp", ShimMode::Serve);
    let git = fx.source("git@example.test:acme/skills.git", &program);
    exercise_source(&fx, &git);
    let log = shim_log(&dir);
    assert!(log.contains("git@example.test"), "{log}");
    assert!(log.contains("git-upload-pack 'acme/skills.git'"), "{log}");

    // A second handle refreshes the existing mirror over SSH.
    fx.repo.tag("v1.2.0");
    push_all(&fx.repo.dir, &fx.bare);
    let fresh = fx.source("git@example.test:acme/skills.git", &program);
    let names: Vec<String> = fresh
        .list_versions(&none())
        .unwrap()
        .into_iter()
        .map(|v| v.version.to_string())
        .collect();
    assert_eq!(names, ["v1.2.0", "v1.1.0", "v1.0.0"]);
}

#[test]
fn ssh_auth_failure_is_reported_clearly() {
    require_git!();
    let fx = Fixture::new();
    let (program, _dir) = ssh_git(&fx, "ssh-denied", ShimMode::AuthFailed);
    for url in [
        "ssh://git@example.test/acme/skills.git",
        "git@example.test:acme/skills.git",
    ] {
        let err = fx.source(url, &program).list_versions(&none()).unwrap_err();
        assert_eq!(git_failure(&err), GitFailure::Auth, "{err}");
        assert!(!err.is_transient());
        let message = err.to_string();
        assert!(message.contains("Authentication"), "{message}");
        assert!(
            message.contains("Permission denied (publickey)"),
            "{message}"
        );
    }
    assert_no_mirror(&fx);
}

#[test]
fn ssh_unknown_host_key_is_reported_clearly() {
    require_git!();
    let fx = Fixture::new();
    let (program, _dir) = ssh_git(&fx, "ssh-hostkey", ShimMode::UnknownHostKey);
    let err = fx
        .source("git@example.test:acme/skills.git", &program)
        .list_versions(&none())
        .unwrap_err();
    assert_eq!(git_failure(&err), GitFailure::HostKey, "{err}");
    assert!(!err.is_transient());
    assert!(err.to_string().contains("host key"), "{err}");
}

#[test]
fn ssh_cancellation_kills_a_hung_connection() {
    require_git!();
    let fx = Fixture::new();
    let (program, dir) = ssh_git(&fx, "ssh-hang", ShimMode::Hang);
    let git = fx.source("git@example.test:acme/skills.git", &program);
    let task = TaskContext::none();
    let cancel = task.cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        cancel.cancel();
    });
    let started = Instant::now();
    let err = git.list_versions(&task).unwrap_err();
    let elapsed = started.elapsed();
    canceller.join().unwrap();
    // The hung "ssh" outlives the killed git and still holds its stderr;
    // cancellation must not wait for it.
    kill_recorded(&dir);
    assert!(matches!(err, StoreError::Cancelled), "{err}");
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
    assert_no_mirror(&fx);
}

#[test]
fn ssh_lingering_background_process_does_not_block() {
    require_git!();
    let fx = Fixture::new();
    let (program, dir) = ssh_git(&fx, "ssh-linger", ShimMode::ServeAndLinger);
    let git = fx.source("git@example.test:acme/skills.git", &program);
    let started = Instant::now();
    let result = git.resolve(
        &repo_path("example.com/acme/skills"),
        &VersionQuery::Latest,
        &none(),
    );
    let elapsed = started.elapsed();
    kill_recorded(&dir);
    assert_eq!(result.unwrap().version.as_str(), "v1.1.0");
    // The background process lives 30 s; the clone must not wait for it.
    assert!(elapsed < Duration::from_secs(15), "took {elapsed:?}");
}

#[test]
fn default_ssh_command_fails_fast_on_refused_connection() {
    require_git!();
    if std::process::Command::new("ssh")
        .arg("-V")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        eprintln!("ssh is not installed; skipping");
        return;
    }
    let fx = Fixture::new();
    // Real OpenSSH with skillmod's default options, against a loopback port
    // nothing listens on. OpenSSH takes ~/.ssh from the password database,
    // not $HOME, so the user's own ~/.ssh/config still applies here (a
    // `Host *` ProxyCommand or ProxyJump would change what this tests).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let program = fx.git("git-real-ssh", "", &[]);
    let url = format!("ssh://git@127.0.0.1:{port}/acme/skills.git");
    let started = Instant::now();
    let err = fx
        .source(&url, &program)
        .list_versions(&none())
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(40),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(git_failure(&err), GitFailure::Network, "{err}");
    assert!(err.is_transient());
}
