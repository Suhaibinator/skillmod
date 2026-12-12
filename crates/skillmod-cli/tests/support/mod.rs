//! Shared helpers for end-to-end CLI tests.
//!
//! Every test gets its own temporary root holding a fake `HOME`, the
//! `SKILLMODCACHE` / `SKILLMODCONFIG` / `SKILLMODSTATE` directories, and any
//! Git repositories it builds. The built `skillmod` binary runs with an
//! environment that points only there, with `GIT_CONFIG_NOSYSTEM=1`, so
//! nothing touches the developer's real configuration.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub const SKILLMOD: &str = env!("CARGO_BIN_EXE_skillmod");

/// A test sandbox.
pub struct Sandbox {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub cache: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    extra_env: Vec<(String, String)>,
}

impl Sandbox {
    /// A sandbox whose fake home has `.claude` and `.codex`, so first-use
    /// detection enables Claude Code and Codex.
    pub fn new() -> Self {
        let sandbox = Self::bare();
        std::fs::create_dir_all(sandbox.home.join(".claude")).unwrap();
        std::fs::create_dir_all(sandbox.home.join(".codex")).unwrap();
        sandbox
    }

    /// A sandbox whose fake home has no agent directories.
    pub fn bare() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Sandbox {
            _tmp: tmp,
            cache: root.join("cache"),
            config: root.join("config"),
            state: root.join("state"),
            home,
            root,
            extra_env: Vec::new(),
        }
    }

    pub fn set_env(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.extra_env.push((
            key.to_owned(),
            value.as_ref().to_string_lossy().into_owned(),
        ));
    }

    /// A new empty directory under the sandbox.
    pub fn dir(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A consumer repository (a Git work tree) under the sandbox.
    pub fn consumer(&self, name: &str) -> PathBuf {
        let dir = self.dir(name);
        git(self, &dir, &["init", "-q"]);
        dir
    }

    fn command(&self, program: impl AsRef<OsStr>, dir: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("SKILLMODCACHE", &self.cache)
            .env("SKILLMODCONFIG", &self.config)
            .env("SKILLMODSTATE", &self.state)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("SKILLMOD_APP", "");
        // Windows programs (Git included) need a few system variables to
        // start at all, and skillmod and Git read the home directory from
        // `USERPROFILE` there, so point it at the sandbox too.
        #[cfg(windows)]
        {
            for key in [
                "SystemRoot",
                "SystemDrive",
                "windir",
                "ComSpec",
                "PATHEXT",
                "TEMP",
                "TMP",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            command.env("USERPROFILE", &self.home);
        }
        for (key, value) in &self.extra_env {
            command.env(key, value);
        }
        command
    }

    /// Runs `skillmod args...` in `dir`.
    pub fn run(&self, dir: &Path, args: &[&str]) -> Output {
        self.command(SKILLMOD, dir).args(args).output().unwrap()
    }

    /// Runs and asserts success; returns stdout.
    pub fn ok(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.run(dir, args);
        assert!(
            output.status.success(),
            "skillmod {args:?} failed ({:?})\nstdout:\n{}\nstderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs and asserts failure; returns (exit code, stdout, stderr).
    pub fn fail(&self, dir: &Path, args: &[&str]) -> (i32, String, String) {
        let output = self.run(dir, args);
        assert!(
            !output.status.success(),
            "skillmod {args:?} unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// Runs with `--json` output parsed.
    pub fn json(&self, dir: &Path, args: &[&str]) -> serde_json::Value {
        let stdout = self.ok(dir, args);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("skillmod {args:?}: invalid JSON ({e}):\n{stdout}"))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // The snapshot cache is read-only; make it removable.
        make_writable(&self.cache);
    }
}

/// Makes a read-only cache tree writable (so tests can tamper with or
/// delete it).
pub fn make_writable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            return;
        }
        let mode = if meta.is_dir() { 0o755 } else { 0o644 };
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(path)
        {
            for entry in entries.flatten() {
                make_writable(&entry.path());
            }
        }
    }
    #[cfg(not(unix))]
    {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(path, perms);
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(path)
        {
            for entry in entries.flatten() {
                make_writable(&entry.path());
            }
        }
    }
}

/// Runs `git args...` in `dir` with a fixed identity and dates; returns
/// stdout.
pub fn git(sandbox: &Sandbox, dir: &Path, args: &[&str]) -> String {
    let output = sandbox
        .command("git", dir)
        .env("GIT_AUTHOR_NAME", "Skillmod Test")
        .env("GIT_AUTHOR_EMAIL", "skillmod@example.test")
        .env("GIT_COMMITTER_NAME", "Skillmod Test")
        .env("GIT_COMMITTER_EMAIL", "skillmod@example.test")
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} in {} failed:\n{}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Writes a file, creating parents.
pub fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// `value` as skill.mod writes it: a double-quoted string with `\` and
/// `"` escaped, so a Windows path's backslashes come out doubled.
pub fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// A `SKILL.md` body.
pub fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n")
}

/// A source repository of skills.
pub struct SourceRepo {
    pub path: PathBuf,
}

impl SourceRepo {
    /// Creates `<sandbox>/<name>` as a Git repository.
    pub fn new(sandbox: &Sandbox, name: &str) -> Self {
        let path = sandbox.dir(name);
        git(sandbox, &path, &["init", "-q"]);
        SourceRepo { path }
    }

    pub fn url(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// Writes `<dir>/SKILL.md`.
    pub fn skill(&self, dir: &str, name: &str, description: &str) -> &Self {
        write(
            &self.path.join(dir).join("SKILL.md"),
            &skill_md(name, description),
        );
        self
    }

    pub fn file(&self, rel: &str, contents: &str) -> &Self {
        write(&self.path.join(rel), contents);
        self
    }

    /// Commits everything; returns the commit id.
    pub fn commit(&self, sandbox: &Sandbox, message: &str) -> String {
        git(sandbox, &self.path, &["add", "-A"]);
        git(
            sandbox,
            &self.path,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        git(sandbox, &self.path, &["rev-parse", "HEAD"])
            .trim()
            .to_owned()
    }

    pub fn tag(&self, sandbox: &Sandbox, tag: &str) -> &Self {
        git(sandbox, &self.path, &["tag", tag]);
        self
    }

    /// Moves `tag` to the current HEAD.
    pub fn move_tag(&self, sandbox: &Sandbox, tag: &str) -> &Self {
        git(sandbox, &self.path, &["tag", "-f", tag]);
        self
    }
}

/// The Go tests' fixture: `odd/layout/SKILL.md` named `upstream-name`,
/// tagged `v1.0.0`.
pub fn tagged_source(sandbox: &Sandbox) -> SourceRepo {
    tagged_source_in(sandbox, "source")
}

/// [`tagged_source`] at `<sandbox>/<name>`.
pub fn tagged_source_in(sandbox: &Sandbox, name: &str) -> SourceRepo {
    let source = SourceRepo::new(sandbox, name);
    source.skill(
        "odd/layout",
        "upstream-name",
        "Works without an upstream manifest",
    );
    source.commit(sandbox, "initial");
    source.tag(sandbox, "v1.0.0");
    source
}

/// Deletes the whole cache (snapshots and VCS mirrors).
pub fn wipe_cache(sandbox: &Sandbox) {
    make_writable(&sandbox.cache);
    let _ = std::fs::remove_dir_all(&sandbox.cache);
}

/// Target of the link at `path` (panics if not a link). A Windows
/// junction's `\\?\` prefix is dropped, as skillmod drops it.
pub fn link_target(path: &Path) -> PathBuf {
    let target = std::fs::read_link(path)
        .unwrap_or_else(|e| panic!("{} is not a link: {e}", path.display()));
    dunce::simplified(&target).to_path_buf()
}

/// Removes a directory link without touching its target. Windows
/// junctions are directories to the file system, so `remove_file` cannot
/// delete them.
pub fn remove_link(path: &Path) {
    #[cfg(windows)]
    let result = std::fs::remove_dir(path);
    #[cfg(not(windows))]
    let result = std::fs::remove_file(path);
    result.unwrap_or_else(|e| panic!("remove link {}: {e}", path.display()));
}

pub fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}
