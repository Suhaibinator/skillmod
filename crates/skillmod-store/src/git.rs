//! Git source access.
//!
//! Skillmod shells out to the user's `git` so credential helpers, SSH agents,
//! SSH config and URL rewrites work exactly as they do for ordinary Git
//! commands. Each source URL gets one bare mirror under the VCS cache
//! (`<cache>/vcs/git-<sha256(url)>`), cloned once and refreshed with
//! `fetch --prune --force` (unless offline). The remote `HEAD` is tracked in
//! a private ref (`refs/skillmod/origin-head`) because mirrors do not update
//! their symbolic `HEAD`.
//!
//! Snapshots are taken with `git archive --format=tar <commit>` and streamed
//! through bounds ([`crate::cache::Limits`]): raw archive bytes, extracted
//! bytes, and entry count. Only regular files are accepted; symlinks and
//! submodules are rejected so snapshots are portable.
//!
//! # Remote access
//!
//! The same flow serves every transport: `clone --mirror` (first use) or
//! `fetch` (refresh) talks to the remote; listing, resolving and
//! `git archive` then read only the local mirror. Accepted remotes are
//! HTTPS, `ssh://` and SCP-style (`git@host:org/repo.git`) URLs; see
//! [`GitUrl`].
//!
//! - Credentials: whatever the user's Git uses (credential helpers,
//!   `insteadOf` rewrites, `~/.ssh/config`, the SSH agent). Skillmod never
//!   stores or asks for any.
//! - No prompts: Git runs with `GIT_TERMINAL_PROMPT=0` and no stdin, and
//!   (unless the user chose an SSH command) SSH runs in `BatchMode`, so a
//!   private repository without credentials, or an unknown host key, fails
//!   at once with [`GitFailure::Auth`] or [`GitFailure::HostKey`] instead of
//!   waiting for an answer nobody can give.
//! - Stalls: unless configured otherwise, HTTP transfers that make no
//!   progress for 60 s and SSH connections that cannot connect in 30 s or go
//!   silent for about a minute fail with [`GitFailure::Network`]. There is
//!   no overall deadline (large repositories take as long as they take);
//!   cancellation through the task's [`crate::task::CancelToken`] kills Git
//!   at any point.
//! - Redaction: messages and progress show [`GitUrl::redacted`], and any
//!   `scheme://user:secret@` that appears in Git's error output is reduced
//!   to `scheme://host`.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::cache::Limits;
use crate::error::{GitFailure, Result, StoreError};
use crate::paths::{NodeSet, check_snapshot_file_path};
use crate::process::{Output, Streaming, git_command, run};
use crate::repo_path::RepoPath;
use crate::task::{CancelToken, StoreProgress, TaskContext};
use crate::version::{CommitId, ResolvedVersion, Timestamp, Version, VersionQuery, select_latest};

/// Private ref tracking the remote's `HEAD` in a mirror.
const REMOTE_HEAD_REF: &str = "refs/skillmod/origin-head";

/// `$GIT_DIR/info/attributes` of every mirror. It takes precedence over the
/// archived tree's `.gitattributes` and the user's `core.attributesFile`, so
/// `git archive` emits the committed bytes: no `export-subst` (which expands
/// ref names that change as the mirror's refs change), no `export-ignore`,
/// no filter drivers (Git LFS installs one globally, and its smudge filter
/// uses the network), and no end-of-line, `ident` or encoding conversion.
const MIRROR_ATTRIBUTES: &str = "# Written by skillmod: snapshots are the committed bytes.\n\
    * -export-subst -export-ignore -filter -text -eol -ident -working-tree-encoding\n";

/// A validated Git source location.
///
/// Accepted forms:
/// - `https://host/path` and `ssh://[user@]host/path` (no embedded password;
///   no userinfo at all for HTTPS);
/// - SCP-style `user@host:path` (user and host must not begin with `-`);
/// - `file:///abs/path` (no remote host) and absolute filesystem paths;
/// - `http://` only for loopback hosts (tests and local mirrors).
///
/// Rejected: relative paths (use `replace => local` for development),
/// `git://`, unknown transports, control characters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GitUrl(String);

/// The shape of an accepted URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UrlKind {
    /// `https://`, `ssh://`, `file://`, SCP-style, or an absolute path.
    Secure,
    /// `http://` to a loopback host.
    LoopbackHttp,
}

/// Parts of a `scheme://authority/path` URL.
struct UrlParts<'a> {
    scheme: String,
    userinfo: Option<&'a str>,
    host: String,
    path: &'a str,
}

fn split_url(value: &str) -> Option<UrlParts<'_>> {
    let (scheme, rest) = value.split_once("://")?;
    if scheme.is_empty()
        || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, authority),
    };
    let host = if let Some(bracketed) = hostport.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("").to_owned()
    } else {
        hostport.split(':').next().unwrap_or("").to_owned()
    };
    Some(UrlParts {
        scheme: scheme.to_ascii_lowercase(),
        userinfo,
        host,
        path,
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_loopback(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn has_drive_prefix(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// `[user@]host:path` with `host` and `user` from `[A-Za-z0-9._-]` and a
/// path that does not start with `:` (Go's `scpSourcePattern`).
fn scp_parts(value: &str) -> Option<(Option<&str>, &str)> {
    let (left, path) = value.split_once(':')?;
    if path.len() < 2 || path.starts_with(':') {
        return None;
    }
    let (user, host) = match left.split_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, left),
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !ok(host) || user.is_some_and(|u| !ok(u)) {
        return None;
    }
    Some((user, host))
}

fn classify(value: &str) -> std::result::Result<UrlKind, String> {
    if value.trim().is_empty() {
        return Err("Git source URL cannot be empty".to_owned());
    }
    if value.chars().any(|c| c.is_control()) {
        return Err("Git source contains control characters".to_owned());
    }
    if value.trim() != value {
        return Err("Git source has leading or trailing whitespace".to_owned());
    }
    // Absolute filesystem paths, on any platform.
    if value.starts_with('/') || value.starts_with("\\\\") {
        return Ok(UrlKind::Secure);
    }
    if has_drive_prefix(value) {
        let third = value.as_bytes().get(2).copied();
        return if matches!(third, Some(b'/') | Some(b'\\')) {
            Ok(UrlKind::Secure)
        } else {
            Err(format!(
                "relative Git source {value:?} is not allowed; use an absolute URL or path (or replace => local for development)"
            ))
        };
    }
    if let Some(parts) = split_url(value) {
        let host_dash = || {
            if parts.host.starts_with('-') {
                Err("Git URL host must not begin with '-'".to_owned())
            } else {
                Ok(())
            }
        };
        return match parts.scheme.as_str() {
            "https" => {
                if parts.userinfo.is_some() {
                    return Err(
                        "Git HTTP URL must not embed userinfo; use local Git credentials"
                            .to_owned(),
                    );
                }
                host_dash()?;
                if parts.host.is_empty() {
                    return Err("Git https source has no host".to_owned());
                }
                Ok(UrlKind::Secure)
            }
            "ssh" => {
                if let Some(userinfo) = parts.userinfo {
                    if userinfo.contains(':') {
                        return Err(
                            "Git URL must not embed a password; use local Git credentials"
                                .to_owned(),
                        );
                    }
                    if percent_decode(userinfo).starts_with('-') {
                        return Err("Git URL username must not begin with '-'".to_owned());
                    }
                }
                host_dash()?;
                if parts.host.is_empty() {
                    return Err("Git ssh source has no host".to_owned());
                }
                Ok(UrlKind::Secure)
            }
            "http" => {
                if parts.userinfo.is_some() {
                    return Err(
                        "Git HTTP URL must not embed userinfo; use local Git credentials"
                            .to_owned(),
                    );
                }
                if !is_loopback(&parts.host) {
                    return Err(
                        "unencrypted Git HTTP is only allowed for loopback sources".to_owned()
                    );
                }
                Ok(UrlKind::LoopbackHttp)
            }
            "file" => {
                if parts.userinfo.is_some() {
                    return Err("Git file URLs may not contain userinfo".to_owned());
                }
                let host = parts.host.trim_end_matches('.').to_ascii_lowercase();
                if !host.is_empty() && host != "localhost" {
                    return Err("Git file URLs may not name a remote host".to_owned());
                }
                if parts.path.is_empty() || parts.path == "/" {
                    return Err("Git file URL has no path".to_owned());
                }
                Ok(UrlKind::Secure)
            }
            "git" => Err("insecure git:// sources are not allowed".to_owned()),
            other => Err(format!("unsupported Git transport {other:?}")),
        };
    }
    if !value.contains("://")
        && let Some((user, host)) = scp_parts(value)
    {
        if user.is_some_and(|u| u.starts_with('-')) {
            return Err("Git SSH username must not begin with '-'".to_owned());
        }
        if host.starts_with('-') {
            return Err("Git SSH host must not begin with '-'".to_owned());
        }
        return Ok(UrlKind::Secure);
    }
    if value.contains("://") {
        return Err("invalid Git source URL".to_owned());
    }
    if value.contains("::") {
        return Err("Git remote-helper syntax is not allowed".to_owned());
    }
    Err(format!(
        "relative Git source {value:?} is not allowed; use an absolute URL or path (or replace => local for development)"
    ))
}

impl GitUrl {
    /// Validates `value`.
    pub fn parse(value: &str) -> Result<Self> {
        match classify(value) {
            Ok(_) => Ok(GitUrl(value.to_owned())),
            Err(reason) => Err(StoreError::InvalidGitUrl {
                url: redact(value),
                reason,
            }),
        }
    }

    /// The URL as declared.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The URL with any userinfo removed, safe for messages and metadata.
    pub fn redacted(&self) -> String {
        redact(&self.0)
    }

    /// A non-secret digest binding cache entries to this source
    /// (`sha256:<hex>` of the URL). An identity/version cached from one
    /// source is never silently served for another.
    pub fn source_key(&self) -> String {
        crate::hash::sha256_tagged(self.0.as_bytes())
    }

    fn allows_http(&self) -> bool {
        classify(&self.0) == Ok(UrlKind::LoopbackHttp)
    }
}

/// Removes the userinfo of a `scheme://userinfo@host/...` URL. Other forms
/// (paths, SCP-style `user@host:path`) carry no secret and are unchanged.
fn redact(value: &str) -> String {
    let Some((scheme, rest)) = value.split_once("://") else {
        return value.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    match authority.rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://{host}{path}"),
        None => value.to_owned(),
    }
}

/// Removes the userinfo of every `scheme://userinfo@host` URL inside free
/// text (Git error output). A declared URL never carries a password, but
/// the user's `url.<base>.insteadOf` rewrites and credential helpers can put
/// one into the URL Git actually uses, and Git does not redact every
/// message that prints it.
pub(crate) fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        // The authority ends at a path, query, fragment, quote, or space.
        let end = after
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '\'' | '"' | '<' | '>' | '`') || c.is_whitespace()
            })
            .unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        match authority.rfind('@') {
            Some(i) => out.push_str(&authority[i + 1..]),
            None => out.push_str(authority),
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Classifies Git's (untranslated) error output.
pub(crate) fn classify_failure(stderr: &str) -> GitFailure {
    let text = stderr.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if any(&[
        "host key verification failed",
        "remote host identification has changed",
        "host key for ",
        "no matching host key type found",
    ]) {
        return GitFailure::HostKey;
    }
    if any(&[
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "authentication failed",
        "authentication required",
        "permission denied (",
        "permission denied, please try again",
        "too many authentication failures",
        "http basic: access denied",
        "invalid username or password",
        "invalid credentials",
        "returned error: 401",
        "returned error: 403",
        "access denied",
    ]) {
        return GitFailure::Auth;
    }
    if any(&[
        "repository not found",
        "does not appear to be a git repository",
        "could not be found or you don't have permission",
        "project you were looking for could not be found",
        "repository does not exist",
        "returned error: 404",
        "no such repository",
    ]) || (text.contains("repository '")
        && (text.contains("' not found") || text.contains("' does not exist")))
    {
        return GitFailure::RepositoryNotFound;
    }
    // The host answered with a redirect (a renamed or transferred
    // repository; redirects are never followed) or a client error other
    // than the ones classified above: the host was reached, so this is not
    // a network failure. Proxy authentication (407) and request timeouts
    // (408) remain connectivity problems.
    if let Some(code) = http_status(&text)
        && (300..500).contains(&code)
        && code != 407
        && code != 408
    {
        return GitFailure::Other;
    }
    if any(&[
        "could not resolve host",
        "could not resolve hostname",
        "temporary failure in name resolution",
        "name or service not known",
        "nodename nor servname",
        "failed to connect",
        "couldn't connect",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "timed out after",
        "operation too slow",
        "network is unreachable",
        "no route to host",
        "connection reset",
        "connection closed by",
        "connection to host lost",
        "broken pipe",
        "timeout, server",
        "kex_exchange_identification",
        "ssl certificate",
        "ssl connect",
        "ssl routines",
        "ssl_error",
        "tls connect",
        "gnutls",
        "schannel",
        "secure transport",
        "server certificate verification failed",
        "unable to get local issuer certificate",
        "self signed certificate",
        "self-signed certificate",
        "certificate has expired",
        "proxy connect",
        "received http code 407",
        "early eof",
        "remote end hung up unexpectedly",
        "rpc failed",
        "returned error: 5",
        "unable to access '",
    ]) {
        return GitFailure::Network;
    }
    GitFailure::Other
}

/// The HTTP status in curl's `The requested URL returned error: NNN`.
fn http_status(text: &str) -> Option<u16> {
    const NEEDLE: &str = "returned error: ";
    let start = text.find(NEEDLE)? + NEEDLE.len();
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.len() == 3 {
        digits.parse().ok()
    } else {
        None
    }
}

impl fmt::Display for GitUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

impl TryFrom<String> for GitUrl {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        GitUrl::parse(&value)
    }
}

impl From<GitUrl> for String {
    fn from(value: GitUrl) -> String {
        value.0
    }
}

/// How to run Git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitOptions {
    /// The `git` program; defaults to `git` on `PATH`.
    pub program: PathBuf,
    /// Directory holding bare mirrors (`<cache>/vcs`).
    pub vcs_dir: PathBuf,
    /// Never touch the network; use existing mirrors only.
    pub offline: bool,
    /// Snapshot bounds.
    pub limits: Limits,
}

/// One regular file from a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotFile {
    /// Slash-separated path relative to the repository root; validated (no
    /// `..`, no absolute paths, no NUL or backslash, no case-fold collisions
    /// within the snapshot).
    pub path: String,
    /// Whether any execute bit was set.
    pub executable: bool,
    /// File contents.
    pub data: Vec<u8>,
}

/// An in-memory repository snapshot, ready to install into the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Consumer identity.
    pub repo: RepoPath,
    /// Resolved version and commit.
    pub version: ResolvedVersion,
    /// Redacted source URL.
    pub origin: String,
    /// [`GitUrl::source_key`] of the source.
    pub source_key: String,
    /// The files, sorted by path.
    pub files: Vec<SnapshotFile>,
}

/// One tag of a Git source, as [`GitSource::list_tags`] reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagInfo {
    /// The tag name, e.g. `v1.2.0` or `nightly`.
    pub name: String,
    /// The canonical semantic version when the tag is one (stable or
    /// pre-release); `None` for any other tag.
    pub semantic: Option<Version>,
    /// What a manifest records when this tag is chosen: the semantic
    /// version itself, or for any other tag the pseudo-version of the commit
    /// it points at today (so a later move of the tag never changes the
    /// pin). `pin.tag` is the tag name.
    pub pin: ResolvedVersion,
}

/// Validates snapshot files against `limits`: path grammar, duplicates,
/// case-fold collisions, file/directory conflicts, file count, and total
/// size. Shared by archive extraction and cache installation.
pub(crate) fn validate_files(
    context: &str,
    repo: &RepoPath,
    files: &[SnapshotFile],
    limits: &Limits,
) -> Result<()> {
    if files.len() as u64 > u64::from(limits.max_files) {
        return Err(StoreError::LimitExceeded {
            repo: repo.clone(),
            kind: "files",
            limit: u64::from(limits.max_files),
        });
    }
    let mut nodes = NodeSet::default();
    let mut total: u64 = 0;
    for file in files {
        check_snapshot_file_path(&file.path)
            .and_then(|()| nodes.add_file(&file.path))
            .map_err(|reason| StoreError::UnsafePath {
                path: file.path.clone(),
                context: context.to_owned(),
                reason,
            })?;
        total = total.saturating_add(file.data.len() as u64);
        if total > limits.max_extracted_bytes {
            return Err(StoreError::LimitExceeded {
                repo: repo.clone(),
                kind: "extracted bytes",
                limit: limits.max_extracted_bytes,
            });
        }
    }
    Ok(())
}

/// One Git source.
#[derive(Clone, Debug)]
pub struct GitSource {
    url: GitUrl,
    options: GitOptions,
    /// Set once this handle has cloned or refreshed its mirror, so resolving
    /// and then fetching costs one network round trip.
    refreshed: Arc<AtomicBool>,
}

impl GitSource {
    /// Binds `url` to `options`. Does not touch the network.
    pub fn new(url: GitUrl, options: GitOptions) -> Self {
        GitSource {
            url,
            options,
            refreshed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The source URL.
    pub fn url(&self) -> &GitUrl {
        &self.url
    }

    /// Path of this source's bare mirror (may not exist yet).
    pub fn mirror_dir(&self) -> PathBuf {
        let digest = crate::hash::sha256_tagged(self.url.as_str().as_bytes());
        let hex = digest.trim_start_matches("sha256:");
        self.options.vcs_dir.join(format!("git-{hex}"))
    }

    fn command(&self) -> Command {
        git_command(&self.options.program, self.url.allows_http())
    }

    /// Runs git in `dir` and returns the raw output.
    fn exec(
        &self,
        dir: Option<&Path>,
        args: &[&str],
        cancel: Option<&CancelToken>,
        stdin: Option<Vec<u8>>,
    ) -> Result<Output> {
        let mut command = self.command();
        if let Some(dir) = dir {
            command.arg("-C").arg(dir);
        }
        command.args(args);
        run(command, &self.options.program, cancel, stdin)
    }

    /// Runs git and fails with [`StoreError::Git`] on a non-zero exit.
    fn exec_ok(
        &self,
        operation: &str,
        dir: Option<&Path>,
        args: &[&str],
        task: &TaskContext,
        stdin: Option<Vec<u8>>,
    ) -> Result<Output> {
        let output = self.exec(dir, args, Some(&task.cancel), stdin)?;
        if output.success() {
            Ok(output)
        } else {
            Err(self.git_error(operation, &output))
        }
    }

    fn git_error(&self, operation: &str, output: &Output) -> StoreError {
        self.git_failure(operation, output.status.code(), &output.stderr)
    }

    /// A [`StoreError::Git`] with redacted, classified error output.
    fn git_failure(&self, operation: &str, status: Option<i32>, stderr: &str) -> StoreError {
        let mut stderr = redact_text(&stderr.replace(self.url.as_str(), &self.url.redacted()));
        let failure = classify_failure(&stderr);
        if stderr.is_empty() {
            stderr = "(no error output)".to_owned();
        }
        StoreError::Git {
            operation: operation.to_owned(),
            source_url: self.url.redacted(),
            status,
            stderr,
            failure,
        }
    }

    /// `query` is not in the source. Offline, only the local mirror was
    /// consulted, which may simply be older than the source, so that is
    /// [`StoreError::Offline`] rather than a claim that it doesn't exist.
    fn not_found(&self, repo: &RepoPath, query: &str) -> StoreError {
        if self.options.offline {
            return StoreError::Offline {
                what: format!(
                    "{repo}@{query} (not in the local copy of {})",
                    self.url.redacted()
                ),
            };
        }
        StoreError::NotFound {
            repo: repo.clone(),
            query: query.to_owned(),
            source_url: self.url.redacted(),
        }
    }

    /// Clones or refreshes the mirror (refresh skipped when offline; a
    /// missing mirror while offline is [`StoreError::Offline`]). Serialized
    /// per mirror within the process and across processes.
    pub fn ensure_mirror(&self, task: &TaskContext) -> Result<PathBuf> {
        task.check()?;
        let mirror = self.mirror_dir();
        let vcs = &self.options.vcs_dir;
        let exists = mirror.is_dir();
        if exists && (self.options.offline || self.refreshed.load(Ordering::SeqCst)) {
            return Ok(mirror);
        }
        if !exists && self.options.offline {
            return Err(StoreError::Offline {
                what: format!("Git source {}", self.url.redacted()),
            });
        }
        std::fs::create_dir_all(vcs).map_err(|e| StoreError::io(vcs, e))?;
        let _lock = MirrorLock::acquire(&mirror, task)?;
        if mirror.is_dir() {
            if self.refreshed.load(Ordering::SeqCst) {
                return Ok(mirror);
            }
            remove_stale_git_locks(&mirror);
            task.report(StoreProgress::Fetching {
                url: self.url.redacted(),
            });
            let head_spec = format!("+HEAD:{REMOTE_HEAD_REF}");
            let args = [
                // Automatic maintenance after the fetch runs in the
                // foreground, under the mirror lock (see
                // `remove_stale_git_locks`).
                "-c",
                "gc.autoDetach=false",
                "-c",
                "maintenance.autoDetach=false",
                "fetch",
                "--quiet",
                "--prune",
                "--force",
                "origin",
                "+refs/heads/*:refs/heads/*",
                "+refs/tags/*:refs/tags/*",
                head_spec.as_str(),
            ];
            let output = self.exec(Some(&mirror), &args, Some(&task.cancel), None)?;
            if !output.success() {
                // A source whose HEAD is unborn cannot provide HEAD; retry
                // without it before reporting failure. Failures that say
                // nothing about HEAD (credentials, network, a missing
                // repository) are reported at once.
                let first = self.git_error("fetch", &output);
                if let StoreError::Git { failure, .. } = &first
                    && *failure != GitFailure::Other
                {
                    return Err(first);
                }
                let output = self.exec(
                    Some(&mirror),
                    &args[..args.len() - 1],
                    Some(&task.cancel),
                    None,
                )?;
                if !output.success() {
                    return Err(self.git_error("fetch", &output));
                }
            }
            self.refreshed.store(true, Ordering::SeqCst);
            return Ok(mirror);
        }

        task.report(StoreProgress::Cloning {
            url: self.url.redacted(),
        });
        // Staging directories are named after the mirror, so one left by a
        // killed clone is removed by the next clone (under the same lock).
        let staging_prefix = format!(
            ".{}-clone-",
            mirror.file_name().unwrap_or_default().to_string_lossy()
        );
        remove_abandoned_clones(vcs, &staging_prefix);
        let staging = vcs.join(format!(
            "{staging_prefix}{}",
            crate::fsutil::unique_suffix()
        ));
        let staging_str = staging.to_string_lossy().into_owned();
        let cloned = (|| -> Result<()> {
            self.exec_ok(
                "clone",
                None,
                &[
                    "clone",
                    "--mirror",
                    "--quiet",
                    "--",
                    self.url.as_str(),
                    staging_str.as_str(),
                ],
                task,
                None,
            )?;
            // A mirror records the remote HEAD at clone time but later
            // fetches do not update its symbolic HEAD; keep a private ref
            // that every refresh updates. An empty source has no HEAD.
            let _ = self.exec(
                Some(&staging),
                &["update-ref", REMOTE_HEAD_REF, "HEAD"],
                Some(&task.cancel),
                None,
            )?;
            Ok(())
        })();
        if let Err(e) = cloned {
            let _ = crate::fsutil::remove_tree(&staging);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&staging, &mirror) {
            let _ = crate::fsutil::remove_tree(&staging);
            if !mirror.is_dir() {
                return Err(StoreError::io(&mirror, e));
            }
        }
        self.refreshed.store(true, Ordering::SeqCst);
        Ok(mirror)
    }

    /// Every semantic-version tag that points at a commit, newest first.
    /// Pseudo-version-shaped tags and tags pointing at trees or blobs are
    /// skipped.
    pub fn list_versions(&self, task: &TaskContext) -> Result<Vec<ResolvedVersion>> {
        let mirror = self.ensure_mirror(task)?;
        self.list_in(&mirror, task)
    }

    fn list_in(&self, mirror: &Path, task: &TaskContext) -> Result<Vec<ResolvedVersion>> {
        let mut versions: Vec<ResolvedVersion> = self
            .tags_in(mirror, task)?
            .into_iter()
            .filter(|t| t.semantic.is_some())
            .map(|t| t.pin)
            .collect();
        versions.sort_by(|a, b| b.version.cmp(&a.version));
        Ok(versions)
    }

    /// Every tag that points (directly or through annotated tags) at a
    /// commit, semantic or not, sorted by tag name. Semantic tags pin as
    /// themselves; any other tag pins as the pseudo-version of its commit,
    /// which is what a manifest records for it (see [`TagInfo`]). Tags
    /// pointing at trees or blobs are skipped. Reads only the mirror after
    /// [`GitSource::ensure_mirror`] (so with `offline` it needs no network
    /// once the mirror exists).
    pub fn list_tags(&self, task: &TaskContext) -> Result<Vec<TagInfo>> {
        let mirror = self.ensure_mirror(task)?;
        self.tags_in(&mirror, task)
    }

    fn tags_in(&self, mirror: &Path, task: &TaskContext) -> Result<Vec<TagInfo>> {
        let output = self.exec_ok(
            "for-each-ref",
            Some(mirror),
            &[
                "for-each-ref",
                "--format=%(refname:strip=2)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)",
                "refs/tags",
            ],
            task,
            None,
        )?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut candidates: Vec<(Option<Version>, String, CommitId)> = Vec::new();
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\0').collect();
            if fields.len() != 5 {
                continue;
            }
            let (tag, kind, object, peeled_kind, peeled) =
                (fields[0], fields[1], fields[2], fields[3], fields[4]);
            // A pseudo-version-shaped tag would be confused with the
            // pseudo-version of a commit; such tags are not offered.
            let semantic = match Version::parse(tag) {
                Ok(version) if version.is_pseudo() => continue,
                Ok(version) => Some(version),
                Err(_) => None,
            };
            let commit = match (kind, peeled_kind) {
                ("commit", _) => CommitId::parse(object).ok(),
                ("tag", "commit") => CommitId::parse(peeled).ok(),
                ("tag", "tag") => {
                    self.rev_parse(mirror, &format!("refs/tags/{tag}^{{commit}}"), task)?
                }
                // Git permits tags to point at trees and blobs; they cannot
                // identify an installable revision.
                _ => None,
            };
            if let Some(commit) = commit {
                candidates.push((semantic, tag.to_owned(), commit));
            }
        }
        let times = self.commit_times(mirror, candidates.iter().map(|(_, _, c)| c), task)?;
        let mut tags: Vec<TagInfo> = candidates
            .into_iter()
            .filter_map(|(semantic, tag, revision)| {
                let time = *times.get(&revision)?;
                let version = match &semantic {
                    Some(version) => version.clone(),
                    None => Version::pseudo(time, &revision),
                };
                Some(TagInfo {
                    name: tag.clone(),
                    semantic,
                    pin: ResolvedVersion {
                        version,
                        revision,
                        time,
                        tag: Some(tag),
                    },
                })
            })
            .collect();
        tags.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tags)
    }

    /// Commit times (committer time, seconds) for `commits`.
    fn commit_times<'a>(
        &self,
        mirror: &Path,
        commits: impl Iterator<Item = &'a CommitId>,
        task: &TaskContext,
    ) -> Result<HashMap<CommitId, Timestamp>> {
        let mut input = String::new();
        for commit in commits {
            input.push_str(commit.as_str());
            input.push('\n');
        }
        if input.is_empty() {
            return Ok(HashMap::new());
        }
        let output = self.exec_ok(
            "rev-list",
            Some(mirror),
            &[
                "rev-list",
                "--no-walk=unsorted",
                "--format=%H %ct",
                "--stdin",
            ],
            task,
            Some(input.into_bytes()),
        )?;
        Ok(parse_commit_times(&String::from_utf8_lossy(&output.stdout)))
    }

    fn commit_time(
        &self,
        mirror: &Path,
        commit: &CommitId,
        task: &TaskContext,
    ) -> Result<Timestamp> {
        let times = self.commit_times(mirror, std::iter::once(commit), task)?;
        times.get(commit).copied().ok_or_else(|| StoreError::Git {
            operation: "rev-list".to_owned(),
            source_url: self.url.redacted(),
            status: None,
            stderr: format!("no commit time for {commit}"),
            failure: GitFailure::Other,
        })
    }

    /// `rev-parse --verify --quiet <spec>`: `None` if it does not resolve.
    fn rev_parse(&self, mirror: &Path, spec: &str, task: &TaskContext) -> Result<Option<CommitId>> {
        let output = self.exec(
            Some(mirror),
            &["rev-parse", "--verify", "--quiet", "--end-of-options", spec],
            Some(&task.cancel),
            None,
        )?;
        if !output.success() {
            return Ok(None);
        }
        Ok(CommitId::parse(&output.stdout_text()).ok())
    }

    fn object_type(
        &self,
        mirror: &Path,
        object: &str,
        task: &TaskContext,
    ) -> Result<Option<String>> {
        let output = self.exec(
            Some(mirror),
            &["cat-file", "-t", object],
            Some(&task.cancel),
            None,
        )?;
        Ok(output.success().then(|| output.stdout_text()))
    }

    fn version_for(
        &self,
        mirror: &Path,
        revision: CommitId,
        tag: Option<String>,
        task: &TaskContext,
    ) -> Result<ResolvedVersion> {
        let time = self.commit_time(mirror, &revision, task)?;
        Ok(ResolvedVersion {
            version: Version::pseudo(time, &revision),
            revision,
            time,
            tag,
        })
    }

    /// Resolves a query to an immutable version.
    ///
    /// - [`VersionQuery::Latest`]: see [`crate::version::select_latest`],
    ///   falling back to the remote `HEAD` as a pseudo-version;
    /// - [`VersionQuery::Exact`]: a semantic version must be an existing tag;
    ///   a pseudo-version must name an existing commit whose time matches and
    ///   must be canonical for it;
    /// - [`VersionQuery::Commit`]: must be a commit object;
    /// - [`VersionQuery::Tag`]: must be a valid, existing tag name.
    /// - [`VersionQuery::None`] fails with [`StoreError::UnsupportedQuery`].
    ///
    /// Branches and abbreviated IDs are rejected.
    pub fn resolve(
        &self,
        repo: &RepoPath,
        query: &VersionQuery,
        task: &TaskContext,
    ) -> Result<ResolvedVersion> {
        if let VersionQuery::None = query {
            return Err(StoreError::UnsupportedQuery {
                query: "none".to_owned(),
                reason: "none removes a declaration and does not name a version".to_owned(),
            });
        }
        task.check()?;
        let mirror = self.ensure_mirror(task)?;
        task.report(StoreProgress::Resolving {
            url: self.url.redacted(),
            query: query.to_string(),
        });
        match query {
            VersionQuery::None => unreachable!("handled above"),
            VersionQuery::Latest => {
                let versions = self.list_in(&mirror, task)?;
                let all: Vec<Version> = versions.iter().map(|v| v.version.clone()).collect();
                if let Some(best) = select_latest(&all) {
                    let found = versions.iter().find(|v| &v.version == best);
                    return Ok(found.expect("selected from this list").clone());
                }
                let head = match self.rev_parse(
                    &mirror,
                    &format!("{REMOTE_HEAD_REF}^{{commit}}"),
                    task,
                )? {
                    Some(head) => Some(head),
                    None => self.rev_parse(&mirror, "HEAD^{commit}", task)?,
                };
                match head {
                    Some(head) => self.version_for(&mirror, head, None, task),
                    None => Err(self.not_found(repo, "latest")),
                }
            }
            VersionQuery::Exact(version) if version.is_pseudo() => {
                self.resolve_pseudo(&mirror, repo, version, task)
            }
            VersionQuery::Exact(version) => {
                let spec = format!("refs/tags/{version}^{{commit}}");
                let Some(revision) = self.rev_parse(&mirror, &spec, task)? else {
                    return Err(self.not_found(repo, version.as_str()));
                };
                let time = self.commit_time(&mirror, &revision, task)?;
                Ok(ResolvedVersion {
                    version: version.clone(),
                    revision,
                    time,
                    tag: Some(version.to_string()),
                })
            }
            VersionQuery::Commit(commit) => {
                if self.object_type(&mirror, commit.as_str(), task)?.as_deref() != Some("commit") {
                    return Err(self.not_found(repo, commit.as_str()));
                }
                let spec = format!("{commit}^{{commit}}");
                match self.rev_parse(&mirror, &spec, task)? {
                    Some(revision) if &revision == commit => {
                        self.version_for(&mirror, revision, None, task)
                    }
                    _ => Err(self.not_found(repo, commit.as_str())),
                }
            }
            VersionQuery::Tag(tag) => {
                let unsupported = |reason: &str| StoreError::UnsupportedQuery {
                    query: tag.clone(),
                    reason: reason.to_owned(),
                };
                if tag.len() > 1024 || tag.chars().any(|c| c.is_control()) {
                    return Err(unsupported("not a valid tag name"));
                }
                let reference = format!("refs/tags/{tag}");
                let valid = self.exec(
                    None,
                    &["check-ref-format", reference.as_str()],
                    Some(&task.cancel),
                    None,
                )?;
                if !valid.success() {
                    return Err(unsupported("not a valid tag name"));
                }
                match self.rev_parse(&mirror, &format!("{reference}^{{commit}}"), task)? {
                    Some(revision) => self.version_for(&mirror, revision, Some(tag.clone()), task),
                    None => Err(unsupported(
                        "not an exact tag or full commit object ID; branches and abbreviated commit IDs are unsupported",
                    )),
                }
            }
        }
    }

    fn resolve_pseudo(
        &self,
        mirror: &Path,
        repo: &RepoPath,
        version: &Version,
        task: &TaskContext,
    ) -> Result<ResolvedVersion> {
        let prefix = version.pseudo_revision().unwrap_or_default();
        let invalid = |reason: String| StoreError::UnsupportedQuery {
            query: version.to_string(),
            reason,
        };
        if prefix.len() != 12
            || !prefix
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid(
                "pseudo-version revision must be 12 lower-case hex digits".to_owned(),
            ));
        }
        let output = self.exec(
            Some(mirror),
            &["rev-parse", &format!("--disambiguate={prefix}")],
            Some(&task.cancel),
            None,
        )?;
        let text = if output.success() {
            String::from_utf8_lossy(&output.stdout).into_owned()
        } else {
            String::new()
        };
        let candidates: Vec<&str> = text.split_whitespace().collect();
        let mut types = HashMap::new();
        for candidate in &candidates {
            if let Ok(id) = CommitId::parse(candidate)
                && id.short() == prefix
            {
                let kind = self.object_type(mirror, id.as_str(), task)?;
                types.insert(id, kind.unwrap_or_default());
            }
        }
        let revision = match select_disambiguated_commit(prefix, &candidates, &types) {
            Ok(Some(revision)) => revision,
            Ok(None) => return Err(self.not_found(repo, version.as_str())),
            Err(reason) => return Err(invalid(reason)),
        };
        let time = self.commit_time(mirror, &revision, task)?;
        if version.pseudo_time() != Some(time) {
            return Err(invalid(format!(
                "pseudo-version has timestamp {}, but commit {} has timestamp {}",
                version
                    .pseudo_time()
                    .map(|t| t.to_rfc3339())
                    .unwrap_or_else(|| "?".to_owned()),
                revision.short(),
                time.to_rfc3339()
            )));
        }
        let canonical = Version::pseudo(time, &revision);
        if &canonical != version {
            return Err(invalid(format!(
                "pseudo-version is not canonical for commit {}; want {canonical}",
                revision.short()
            )));
        }
        Ok(ResolvedVersion {
            version: canonical,
            revision,
            time,
            tag: None,
        })
    }

    /// Resolves a version recorded in a manifest exactly (no `latest`).
    pub fn resolve_version(
        &self,
        repo: &RepoPath,
        version: &Version,
        task: &TaskContext,
    ) -> Result<ResolvedVersion> {
        self.resolve(repo, &VersionQuery::Exact(version.clone()), task)
    }

    /// Archives the commit of `version` into a bounded in-memory snapshot.
    pub fn fetch(
        &self,
        repo: &RepoPath,
        version: &ResolvedVersion,
        task: &TaskContext,
    ) -> Result<Snapshot> {
        let mirror = self.ensure_mirror(task)?;
        task.report(StoreProgress::Archiving {
            repo: repo.clone(),
            version: version.version.clone(),
        });
        let revision = version.revision.as_str();
        if self.object_type(&mirror, revision, task)?.as_deref() != Some("commit") {
            return Err(self.not_found(repo, version.version.as_str()));
        }
        let context = format!("{repo}@{}", version.version);
        self.reject_submodules(&mirror, revision, &context, task)?;
        let files = self.archive(&mirror, repo, revision, &context, task)?;
        Ok(Snapshot {
            repo: repo.clone(),
            version: version.clone(),
            origin: self.url.redacted(),
            source_key: self.url.source_key(),
            files,
        })
    }

    /// Submodules appear in `git archive` as empty directories; detect them
    /// from the tree instead.
    fn reject_submodules(
        &self,
        mirror: &Path,
        revision: &str,
        context: &str,
        task: &TaskContext,
    ) -> Result<()> {
        let output = self.exec_ok(
            "ls-tree",
            Some(mirror),
            &["ls-tree", "-r", "-z", "--full-tree", revision],
            task,
            None,
        )?;
        for record in output.stdout.split(|b| *b == 0) {
            if record.starts_with(b"160000 ") {
                let path = record
                    .iter()
                    .position(|b| *b == b'\t')
                    .map(|i| String::from_utf8_lossy(&record[i + 1..]).into_owned())
                    .unwrap_or_default();
                return Err(StoreError::UnsafePath {
                    path,
                    context: context.to_owned(),
                    reason: "submodules are not supported in snapshots".to_owned(),
                });
            }
        }
        Ok(())
    }

    fn archive(
        &self,
        mirror: &Path,
        repo: &RepoPath,
        revision: &str,
        context: &str,
        task: &TaskContext,
    ) -> Result<Vec<SnapshotFile>> {
        task.check()?;
        neutralize_attributes(mirror)?;
        let mut command = self.command();
        command
            .arg("-C")
            .arg(mirror)
            // `git archive` applies end-of-line conversion, and Git for
            // Windows sets core.autocrlf=true system-wide; snapshot bytes
            // (and so tree hashes) must be the same on every platform.
            .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"])
            .args(["archive", "--format=tar", revision]);
        let (process, stdout) = Streaming::spawn(command, &self.options.program)?;
        let limits = self.options.limits;
        let mut reader = LimitedReader {
            inner: stdout,
            count: 0,
            limit: limits.max_archive_bytes,
            exceeded: false,
            cancelled: false,
            cancel: task.cancel.clone(),
        };
        let parsed = read_tar(&mut reader, repo, context, &limits);
        let drained = parsed.and_then(|files| {
            std::io::copy(&mut reader, &mut std::io::sink())
                .map(|_| files)
                .map_err(|e| StoreError::io("git archive", e))
        });
        let files = match drained {
            Ok(files) => files,
            Err(err) => {
                process.abort();
                return Err(if reader.cancelled {
                    StoreError::Cancelled
                } else if reader.exceeded {
                    StoreError::LimitExceeded {
                        repo: repo.clone(),
                        kind: "archive bytes",
                        limit: limits.max_archive_bytes,
                    }
                } else {
                    err
                });
            }
        };
        let (status, stderr) = process.finish(Some(&task.cancel))?;
        if !status.success() {
            return Err(self.git_failure("archive", status.code(), &stderr));
        }
        Ok(files)
    }
}

/// Picks the single commit among `rev-parse --disambiguate` candidates whose
/// 12-digit prefix is exactly `prefix`. `types` maps candidates to their
/// object type. More than one commit is ambiguous (an error); none is
/// `Ok(None)`.
fn select_disambiguated_commit(
    prefix: &str,
    candidates: &[&str],
    types: &HashMap<CommitId, String>,
) -> std::result::Result<Option<CommitId>, String> {
    let mut found: Option<CommitId> = None;
    for candidate in candidates {
        let Ok(id) = CommitId::parse(candidate.trim()) else {
            continue;
        };
        if id.short() != prefix || found.as_ref() == Some(&id) {
            continue;
        }
        if types.get(&id).map(String::as_str) != Some("commit") {
            continue;
        }
        if found.is_some() {
            return Err("pseudo-version revision is ambiguous".to_owned());
        }
        found = Some(id);
    }
    Ok(found)
}

fn parse_commit_times(text: &str) -> HashMap<CommitId, Timestamp> {
    let mut out = HashMap::new();
    for line in text.lines() {
        if line.starts_with("commit ") {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(id), Some(time)) = (parts.next(), parts.next())
            && let (Ok(id), Ok(time)) = (CommitId::parse(id), time.parse::<i64>())
        {
            out.insert(id, Timestamp(time));
        }
    }
    out
}

/// Counts raw archive bytes, enforces the raw-size bound, and polls
/// cancellation on every read.
struct LimitedReader<R> {
    inner: R,
    count: u64,
    limit: u64,
    exceeded: bool,
    cancelled: bool,
    cancel: CancelToken,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            self.cancelled = true;
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.count += n as u64;
        if self.count > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("raw archive limit exceeded"));
        }
        Ok(n)
    }
}

fn read_tar<R: Read>(
    reader: &mut R,
    repo: &RepoPath,
    context: &str,
    limits: &Limits,
) -> Result<Vec<SnapshotFile>> {
    let unsafe_path = |path: String, reason: String| StoreError::UnsafePath {
        path,
        context: context.to_owned(),
        reason,
    };
    let tar_error = |e: std::io::Error| StoreError::io(format!("git archive of {context}"), e);
    let mut archive = tar::Archive::new(reader);
    let mut files = Vec::new();
    let mut nodes = NodeSet::default();
    let mut entries: u64 = 0;
    let mut extracted: u64 = 0;
    for entry in archive.entries().map_err(tar_error)? {
        let mut entry = entry.map_err(tar_error)?;
        entries += 1;
        if entries > u64::from(limits.max_files) {
            return Err(StoreError::LimitExceeded {
                repo: repo.clone(),
                kind: "files",
                limit: u64::from(limits.max_files),
            });
        }
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
            continue;
        }
        let raw = entry.path_bytes().into_owned();
        let name = String::from_utf8(raw).map_err(|e| {
            unsafe_path(
                String::from_utf8_lossy(e.as_bytes()).into_owned(),
                "path is not valid UTF-8".to_owned(),
            )
        })?;
        if kind.is_dir() {
            let dir = name.trim_end_matches('/');
            if dir.is_empty() {
                continue;
            }
            check_snapshot_file_path(dir)
                .and_then(|()| nodes.add_dir(dir))
                .map_err(|reason| unsafe_path(name.clone(), reason))?;
            continue;
        }
        if !kind.is_file() {
            return Err(unsafe_path(
                name,
                "non-regular path (symlink, submodule, device, ...) in snapshot".to_owned(),
            ));
        }
        check_snapshot_file_path(&name)
            .and_then(|()| nodes.add_file(&name))
            .map_err(|reason| unsafe_path(name.clone(), reason))?;
        let size = entry.header().size().map_err(tar_error)?;
        if size > limits.max_extracted_bytes.saturating_sub(extracted) {
            return Err(StoreError::LimitExceeded {
                repo: repo.clone(),
                kind: "extracted bytes",
                limit: limits.max_extracted_bytes,
            });
        }
        let mut data = Vec::with_capacity(size as usize);
        (&mut entry)
            .take(size + 1)
            .read_to_end(&mut data)
            .map_err(tar_error)?;
        if data.len() as u64 != size {
            return Err(unsafe_path(
                name,
                "archive entry has an invalid size".to_owned(),
            ));
        }
        extracted += size;
        let executable = entry
            .header()
            .mode()
            .map(|m| m & 0o111 != 0)
            .unwrap_or(false);
        files.push(SnapshotFile {
            path: name,
            executable,
            data,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Writes [`MIRROR_ATTRIBUTES`] to the mirror unless already there (mirrors
/// cloned by older versions lack it).
fn neutralize_attributes(mirror: &Path) -> Result<()> {
    let path = mirror.join("info").join("attributes");
    match std::fs::read(&path) {
        Ok(bytes) if bytes == MIRROR_ATTRIBUTES.as_bytes() => Ok(()),
        Ok(_) => crate::fsutil::atomic_write(&path, MIRROR_ATTRIBUTES.as_bytes()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            crate::fsutil::atomic_write(&path, MIRROR_ATTRIBUTES.as_bytes())
        }
        Err(e) => Err(StoreError::io(&path, e)),
    }
}

/// Cross-process lock on one mirror (`<mirror>.lock`).
struct MirrorLock {
    _file: std::fs::File,
}

impl MirrorLock {
    /// Waits for the lock; cancelling `task` stops waiting.
    fn acquire(mirror: &Path, task: &TaskContext) -> Result<MirrorLock> {
        let mut name = mirror.as_os_str().to_owned();
        name.push(".lock");
        let path = PathBuf::from(name);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| StoreError::io(&path, e))?;
        crate::fsutil::lock_file(&file, false, &path, task)?;
        Ok(MirrorLock { _file: file })
    }
}

/// Removes clone staging directories named `<prefix>*` in `vcs`. Only
/// called while holding the lock of the mirror they belong to.
fn remove_abandoned_clones(vcs: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(vcs) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(prefix) {
            let _ = crate::fsutil::remove_tree(&entry.path());
        }
    }
}

/// Removes the lock files Git leaves in a mirror when it is killed while
/// updating refs (cancellation, a crash, power loss): `refs/**/*.lock` and
/// top-level ones such as `packed-refs.lock`. Left in place, every later
/// fetch fails with "cannot lock ref". Only called while holding the
/// [`MirrorLock`]; every Git command that writes refs in a mirror runs under
/// it (with automatic maintenance kept in the foreground), so no live Git
/// process owns them.
fn remove_stale_git_locks(mirror: &Path) {
    fn walk(dir: &Path, recurse: bool) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if recurse {
                    walk(&path, true);
                }
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "lock") {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    walk(mirror, false);
    walk(&mirror.join("refs"), true);
}

fn simple_git(program: &Path, dir: Option<&Path>, args: &[&str]) -> Result<Output> {
    let mut command = git_command(program, false);
    if let Some(dir) = dir {
        command.arg("-C").arg(dir);
    }
    command.args(args);
    run(command, program, None, None)
}

/// `git --version` output, for `skillmod env`.
pub fn git_version(program: &Path) -> Result<String> {
    let output = simple_git(program, None, &["--version"])?;
    if !output.success() {
        return Err(StoreError::Git {
            operation: "--version".to_owned(),
            source_url: String::new(),
            status: output.status.code(),
            failure: classify_failure(&output.stderr),
            stderr: output.stderr,
        });
    }
    Ok(output.stdout_text())
}

/// Infers a module identity from `git remote get-url origin` in `dir`
/// (`git@github.com:acme/x.git` and `https://github.com/acme/x.git` both
/// become `github.com/acme/x`). Used by `skillmod init` without arguments.
pub fn infer_module_path(program: &Path, dir: &Path) -> Option<RepoPath> {
    let output = simple_git(program, Some(dir), &["remote", "get-url", "origin"]).ok()?;
    if !output.success() {
        return None;
    }
    identity_from_remote(&output.stdout_text())
}

/// The `host/path` identity of a remote URL, if it has one.
fn identity_from_remote(url: &str) -> Option<RepoPath> {
    let url = url.trim();
    let (host, path) = if let Some(parts) = split_url(url) {
        if !matches!(parts.scheme.as_str(), "https" | "http" | "ssh" | "git") {
            return None;
        }
        (parts.host, parts.path.to_owned())
    } else if has_drive_prefix(url) {
        return None;
    } else {
        let (_, host) = scp_parts(url)?;
        let path = url.split_once(':')?.1.to_owned();
        (host.to_owned(), path)
    };
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if host.is_empty() || path.is_empty() {
        return None;
    }
    RepoPath::new(format!("{}/{path}", host.to_ascii_lowercase())).ok()
}

/// The top-level directory of the Git work tree containing `dir`, if any.
pub fn work_tree_root(program: &Path, dir: &Path) -> Option<PathBuf> {
    let output = simple_git(program, Some(dir), &["rev-parse", "--show-toplevel"]).ok()?;
    if !output.success() {
        return None;
    }
    let text = output.stdout_text();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// The commit time of a revision, truncated to seconds. Exposed for tests.
pub fn commit_time(program: &Path, repository: &Path, revision: &CommitId) -> Result<Timestamp> {
    let mut command = git_command(program, false);
    command.arg("-C").arg(repository).args([
        "rev-list",
        "--no-walk=unsorted",
        "--format=%H %ct",
        revision.as_str(),
    ]);
    let output = run(command, program, None, None)?;
    if !output.success() {
        return Err(StoreError::Git {
            operation: "rev-list".to_owned(),
            source_url: repository.display().to_string(),
            status: output.status.code(),
            failure: classify_failure(&output.stderr),
            stderr: output.stderr,
        });
    }
    parse_commit_times(&String::from_utf8_lossy(&output.stdout))
        .get(revision)
        .copied()
        .ok_or_else(|| StoreError::Git {
            operation: "rev-list".to_owned(),
            source_url: repository.display().to_string(),
            status: None,
            stderr: format!("no commit time for {revision}"),
            failure: GitFailure::Other,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_allowlist() {
        let allowed = [
            "/tmp/acme-skills",
            "C:\\work\\skills",
            "C:/work/skills",
            "\\\\server\\share\\skills",
            "https://github.com/acme/skills.git",
            "ssh://git@github.com/acme/skills.git",
            "ssh://github.com:2222/acme/skills.git",
            "git@github.com:acme/skills.git",
            "github.com:acme/skills.git",
            "file:///tmp/acme-skills.git",
            "file://localhost/tmp/acme-skills.git",
            "http://localhost:8080/acme/skills.git",
            "http://127.0.0.1/acme/skills.git",
            "http://[::1]/acme/skills.git",
        ];
        for url in allowed {
            GitUrl::parse(url).unwrap_or_else(|e| panic!("{url}: {e}"));
        }
        let rejected = [
            "",
            " https://github.com/acme/skills.git",
            "./relative-repository",
            "../skills",
            "relative-repository-that-does-not-exist",
            "C:skills",
            "ext::sh -c 'touch /tmp/pwned'",
            "helper://example.com/acme/skills",
            "-oProxyCommand@github.com:acme/skills.git",
            "git@-oProxyCommand:acme/skills.git",
            "ssh://-oProxyCommand@github.com/acme/skills.git",
            "ssh://%2DoProxyCommand@github.com/acme/skills.git",
            "ssh://git@-oProxyCommand/acme/skills.git",
            "ssh://git:secret@github.com/acme/skills.git",
            "https://token@github.com/acme/skills.git",
            "https://token:secret@github.com/acme/skills.git",
            "git://example.com/acme/skills.git",
            "http://example.com/acme/skills.git",
            "ftp://example.com/acme/skills.git",
            "file://example.com/share/skills.git",
            "https://github.com/acme\n/skills.git",
        ];
        for url in rejected {
            let err = GitUrl::parse(url).expect_err(url);
            assert!(matches!(err, StoreError::InvalidGitUrl { .. }), "{url}");
        }
        let err = GitUrl::parse("../skills").unwrap_err();
        assert!(err.to_string().contains("relative Git source"), "{err}");
    }

    #[test]
    fn redaction_and_source_key() {
        let url = GitUrl::parse("ssh://git@github.com/acme/skills.git").unwrap();
        assert_eq!(url.redacted(), "ssh://github.com/acme/skills.git");
        assert_eq!(url.to_string(), "ssh://github.com/acme/skills.git");
        assert_eq!(url.as_str(), "ssh://git@github.com/acme/skills.git");
        let scp = GitUrl::parse("git@github.com:acme/skills.git").unwrap();
        assert_eq!(scp.redacted(), "git@github.com:acme/skills.git");
        assert!(url.source_key().starts_with("sha256:"));
        assert_eq!(url.source_key().len(), 7 + 64);
        assert_ne!(url.source_key(), scp.source_key());
        assert_eq!(redact("https://a:b@host/x"), "https://host/x");
    }

    #[test]
    fn redacts_userinfo_inside_text() {
        for (input, want) in [
            (
                "fatal: unable to access 'https://x-access-token:ghp_abc@github.com/acme/x.git/': 403",
                "fatal: unable to access 'https://github.com/acme/x.git/': 403",
            ),
            (
                "Cloning into bare repository from http://u:p@127.0.0.1:8080/x\nand ssh://git@host/y",
                "Cloning into bare repository from http://127.0.0.1:8080/x\nand ssh://host/y",
            ),
            ("url https://a:b@host", "url https://host"),
            (
                "no urls here: git@github.com:acme/x.git",
                "no urls here: git@github.com:acme/x.git",
            ),
            ("https://host/path@v1 stays", "https://host/path@v1 stays"),
            ("trailing ://", "trailing ://"),
        ] {
            assert_eq!(redact_text(input), want, "{input}");
        }
    }

    #[test]
    fn classifies_git_failures() {
        use GitFailure::*;
        for (stderr, want) in [
            (
                "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
                Auth,
            ),
            (
                "remote: Invalid username or password.\nfatal: Authentication failed for 'https://github.com/a/b.git/'",
                Auth,
            ),
            (
                "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
                Auth,
            ),
            ("remote: HTTP Basic: Access denied", Auth),
            (
                "fatal: unable to access 'https://h/x/': The requested URL returned error: 403",
                Auth,
            ),
            (
                "Host key verification failed.\nfatal: Could not read from remote repository.",
                HostKey,
            ),
            (
                "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@",
                HostKey,
            ),
            (
                "remote: Repository not found.\nfatal: repository 'https://github.com/a/b.git/' not found",
                RepositoryNotFound,
            ),
            (
                "ERROR: Repository not found.\nfatal: Could not read from remote repository.",
                RepositoryNotFound,
            ),
            (
                "fatal: '/srv/x' does not appear to be a git repository",
                RepositoryNotFound,
            ),
            (
                "fatal: repository '/srv/nowhere' does not exist",
                RepositoryNotFound,
            ),
            (
                "fatal: unable to access 'https://h/x/': Could not resolve host: h",
                Network,
            ),
            (
                "ssh: Could not resolve hostname h: nodename nor servname provided, or not known",
                Network,
            ),
            (
                "ssh: connect to host h port 22: Connection refused",
                Network,
            ),
            (
                "ssh: connect to host h port 22: Operation timed out",
                Network,
            ),
            (
                "fatal: unable to access 'https://h/x/': Operation too slow. Less than 1 bytes/sec transferred the last 60 seconds",
                Network,
            ),
            (
                "fatal: unable to access 'https://h/x/': SSL certificate problem: unable to get local issuer certificate",
                Network,
            ),
            (
                "Timeout, server h not responding.\nfatal: the remote end hung up unexpectedly",
                Network,
            ),
            (
                "fatal: unable to access 'https://h/x/': The requested URL returned error: 502",
                Network,
            ),
            // The host answered: a redirect (renamed or transferred
            // repository; redirects are never followed) or another client
            // error is not a connectivity problem.
            (
                "fatal: unable to access 'https://h/old/x.git/': The requested URL returned error: 301",
                Other,
            ),
            (
                "fatal: unable to access 'https://h/x/': The requested URL returned error: 308",
                Other,
            ),
            (
                "fatal: unable to access 'https://h/x/': The requested URL returned error: 410",
                Other,
            ),
            (
                "fatal: unable to access 'https://h/x/': The requested URL returned error: 407",
                Network,
            ),
            ("fatal: bad object deadbeef", Other),
            ("", Other),
        ] {
            assert_eq!(classify_failure(stderr), want, "{stderr}");
        }
        // A URL that merely contains a keyword does not change the class.
        assert_eq!(
            classify_failure("fatal: bad object in https://github.com/openssl/proxy-tls"),
            Other
        );
    }

    #[test]
    fn loopback_http_enables_http_protocol() {
        assert!(GitUrl::parse("http://localhost/x").unwrap().allows_http());
        assert!(
            !GitUrl::parse("https://example.com/x")
                .unwrap()
                .allows_http()
        );
    }

    #[test]
    fn git_command_is_restricted() {
        let command = git_command(Path::new("git"), false);
        let args: Vec<_> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-c", "http.followRedirects=false"]);
        let env: HashMap<_, _> = command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(env["GIT_ALLOW_PROTOCOL"].as_deref(), Some("file:https:ssh"));
        assert_eq!(env["GIT_NO_REPLACE_OBJECTS"].as_deref(), Some("1"));
        assert_eq!(env["GIT_TERMINAL_PROMPT"].as_deref(), Some("0"));
        assert_eq!(env["GIT_DIR"], None);
        let http = git_command(Path::new("git"), true);
        let env: HashMap<_, _> = http
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(
            env["GIT_ALLOW_PROTOCOL"].as_deref(),
            Some("file:https:ssh:http")
        );
    }

    #[test]
    fn disambiguation_rejects_ambiguous_prefix() {
        let prefix = "0123456789ab";
        let a = format!("{prefix}0000000000000000000000000000");
        let b = format!("{prefix}1111111111111111111111111111");
        let mut types = HashMap::new();
        types.insert(CommitId::parse(&a).unwrap(), "commit".to_owned());
        types.insert(CommitId::parse(&b).unwrap(), "commit".to_owned());
        let err = select_disambiguated_commit(prefix, &[&a, &b], &types).unwrap_err();
        assert!(err.contains("ambiguous"));
        types.insert(CommitId::parse(&b).unwrap(), "tree".to_owned());
        assert_eq!(
            select_disambiguated_commit(prefix, &[&a, &b], &types).unwrap(),
            Some(CommitId::parse(&a).unwrap())
        );
        assert_eq!(
            select_disambiguated_commit(prefix, &[], &types).unwrap(),
            None
        );
    }

    #[test]
    fn remote_identity() {
        for (url, want) in [
            ("git@github.com:acme/x.git", Some("github.com/acme/x")),
            ("https://github.com/acme/x.git", Some("github.com/acme/x")),
            ("https://GitHub.com/Acme/X/", Some("github.com/Acme/X")),
            (
                "ssh://git@github.com:22/acme/x.git",
                Some("github.com/acme/x"),
            ),
            ("/srv/git/x.git", None),
            ("file:///srv/git/x.git", None),
            ("C:/x", None),
        ] {
            assert_eq!(
                identity_from_remote(url).map(|p| p.to_string()).as_deref(),
                want,
                "{url}"
            );
        }
    }

    #[test]
    fn validate_files_rules() {
        let repo = RepoPath::new("example.com/acme/skills").unwrap();
        let file = |p: &str, n: usize| SnapshotFile {
            path: p.to_owned(),
            executable: false,
            data: vec![b'x'; n],
        };
        let limits = Limits::default();
        validate_files("ctx", &repo, &[file("a", 1), file("b/c", 1)], &limits).unwrap();
        for bad in [
            vec![file("../a", 1)],
            vec![file("Skill.md", 1), file("skill.md", 1)],
            vec![file("a", 1), file("a/b", 1)],
        ] {
            assert!(validate_files("ctx", &repo, &bad, &limits).is_err());
        }
        let tight = Limits {
            max_archive_bytes: 10,
            max_extracted_bytes: 3,
            max_files: 1,
        };
        let err = validate_files("ctx", &repo, &[file("a", 1), file("b", 1)], &tight).unwrap_err();
        assert!(matches!(
            err,
            StoreError::LimitExceeded { kind: "files", .. }
        ));
        let err = validate_files("ctx", &repo, &[file("a", 4)], &tight).unwrap_err();
        assert!(matches!(
            err,
            StoreError::LimitExceeded {
                kind: "extracted bytes",
                ..
            }
        ));
    }
}
