//! Running `git` child processes with cancellation, bounded stderr, and a
//! sanitized environment.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::error::{Result, StoreError};
use crate::task::CancelToken;

/// Maximum standard error kept from a Git process.
const STDERR_LIMIT: usize = 64 << 10;

/// How long to keep reading a finished process's pipes. A grandchild that
/// outlives Git (an SSH connection-sharing master, a helper) can hold them
/// open indefinitely; whatever arrived by then is kept.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// The SSH command used when the user has not chosen one (no
/// `GIT_SSH_COMMAND`, `GIT_SSH`, or `core.sshCommand`). It keeps the user's
/// `~/.ssh/config`, keys, agent and `known_hosts`, and adds:
/// - `BatchMode=yes`: never prompt for a passphrase, password or unknown
///   host key; fail instead (nobody can answer a prompt from the app or a
///   Git hook);
/// - `ConnectTimeout` and `ServerAlive*`: a host that does not answer, or a
///   connection that goes silent, fails within about a minute;
/// - `ControlMaster=no`: no backgrounded connection-sharing master that
///   would outlive Git while holding its output pipes.
pub(crate) const DEFAULT_SSH_COMMAND: &str = "ssh -o BatchMode=yes -o ConnectTimeout=30 \
     -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -o ControlMaster=no";

/// HTTP(S) stall detection used when the user has not configured
/// `http.lowSpeedLimit`/`http.lowSpeedTime` or the matching environment
/// variables: a transfer averaging under 1 byte/s for 60 s is aborted.
/// Servers send keep-alive packets while preparing large packs, so this
/// only fires on a dead connection.
const DEFAULT_LOW_SPEED: (&str, &str) = ("1", "60");

/// Variables that make Git operate on a repository other than the one named
/// with `-C` (`git rev-parse --local-env-vars`), plus ones skillmod sets
/// itself. Removing them matters when skillmod runs from a Git hook, where
/// `GIT_DIR` and friends point at the user's repository.
const SCRUBBED_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
    "GIT_ALLOW_PROTOCOL",
];

/// A Git command with skillmod's safety settings:
/// - `http.followRedirects=false`;
/// - `GIT_ALLOW_PROTOCOL` restricted to `file:https:ssh` (plus `http` for an
///   explicitly loopback source), so an untrusted locator can never reach a
///   custom `git-remote-*` helper;
/// - replacement refs ignored (`GIT_NO_REPLACE_OBJECTS=1`), so a locked
///   commit always archives its own tree;
/// - no terminal prompts (`GIT_TERMINAL_PROMPT=0`, stdin closed), so a
///   private repository without credentials fails at once instead of
///   waiting for input; credential helpers and `askpass` programs the user
///   configured still run;
/// - [`DEFAULT_SSH_COMMAND`] and HTTP stall detection, unless the user
///   configured their own (see [`UserTransport`]);
/// - untranslated messages (`LC_MESSAGES=C`), so failures can be
///   classified ([`crate::error::GitFailure`]).
pub(crate) fn git_command(program: &Path, allow_http: bool) -> Command {
    let mut command = Command::new(program);
    command.arg("-c").arg("http.followRedirects=false");
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    let protocols = if allow_http {
        "file:https:ssh:http"
    } else {
        "file:https:ssh"
    };
    command
        .env("GIT_ALLOW_PROTOCOL", protocols)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("LC_ALL")
        .env_remove("LANGUAGE")
        .env("LC_MESSAGES", "C")
        .stdin(Stdio::null());
    apply_transport_defaults(&mut command, UserTransport::get(program));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Adds skillmod's SSH command and HTTP stall detection where the user has
/// not chosen their own.
fn apply_transport_defaults(command: &mut Command, user: UserTransport) {
    if !user.ssh_command {
        command.env("GIT_SSH_COMMAND", DEFAULT_SSH_COMMAND);
    }
    if !user.low_speed {
        command
            .env("GIT_HTTP_LOW_SPEED_LIMIT", DEFAULT_LOW_SPEED.0)
            .env("GIT_HTTP_LOW_SPEED_TIME", DEFAULT_LOW_SPEED.1);
    }
}

/// Transport settings the user chose themselves, which skillmod must not
/// override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserTransport {
    /// `GIT_SSH_COMMAND`, `GIT_SSH`, or `core.sshCommand` is set.
    pub(crate) ssh_command: bool,
    /// An `http.lowSpeed*` setting or `GIT_HTTP_LOW_SPEED_*` is set.
    pub(crate) low_speed: bool,
}

impl UserTransport {
    /// Reads the environment and the user's global and system Git config
    /// (once per `program` per process).
    fn get(program: &Path) -> UserTransport {
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, UserTransport>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        if let Some(found) = cache.lock().ok().and_then(|c| c.get(program).copied()) {
            return found;
        }
        let env = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
        let mut found = UserTransport {
            ssh_command: env("GIT_SSH_COMMAND") || env("GIT_SSH"),
            low_speed: env("GIT_HTTP_LOW_SPEED_LIMIT") || env("GIT_HTTP_LOW_SPEED_TIME"),
        };
        let configured = configured_keys(program);
        found.ssh_command |= configured.iter().any(|k| k == "core.sshcommand");
        found.low_speed |= configured
            .iter()
            .any(|k| k.starts_with("http.") && k.contains("lowspeed"));
        if let Ok(mut cache) = cache.lock() {
            cache.insert(program.to_path_buf(), found);
        }
        found
    }
}

/// Lower-cased names of the transport keys set in the user's global or
/// system Git config. Errors count as "nothing set".
fn configured_keys(program: &Path) -> Vec<String> {
    let mut command = Command::new(program);
    command
        .args([
            "config",
            "--name-only",
            "--get-regexp",
            r"^(core\.sshcommand|http\..*lowspeed(limit|time))$",
        ])
        // Outside any repository: only the user's global and system config.
        .current_dir(std::env::temp_dir())
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    match command.output() {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// The result of a finished process.
#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

impl Output {
    pub(crate) fn success(&self) -> bool {
        self.status.success()
    }

    pub(crate) fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

fn spawn_error(program: &Path, source: std::io::Error) -> StoreError {
    StoreError::GitUnavailable {
        program: program.to_path_buf(),
        source,
    }
}

/// A pipe being read on a background thread.
///
/// Collecting never blocks indefinitely: a process killed on cancellation,
/// or one that left a grandchild holding the pipe, would otherwise keep the
/// caller waiting for an end-of-file that may not come. The thread is then
/// left to finish on its own when the pipe finally closes.
struct Drain {
    kept: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

impl Drain {
    fn collect(self, wait: Duration) -> Vec<u8> {
        // Timing out (or a reader that panicked) keeps what was read so far.
        let _ = self.done.recv_timeout(wait);
        std::mem::take(&mut *self.kept.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn drain_bounded<R: Read + Send + 'static>(mut reader: R, limit: usize) -> Drain {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (tx, done) = channel();
    let shared = Arc::clone(&kept);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut kept = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let room = limit.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        let _ = tx.send(());
    });
    Drain { kept, done }
}

/// How long to wait for pipe readers once the process is gone.
fn pipe_wait(status: &Result<ExitStatus>) -> Duration {
    if status.is_ok() {
        PIPE_GRACE
    } else {
        Duration::ZERO
    }
}

/// Waits for `child`, polling `cancel`. On cancellation the child is killed
/// and [`StoreError::Cancelled`] returned.
fn wait_cancellable(child: &mut Child, cancel: Option<&CancelToken>) -> Result<ExitStatus> {
    let mut delay = Duration::from_millis(1);
    loop {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(StoreError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(e) => return Err(StoreError::io("git", e)),
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_millis(25));
    }
}

/// Runs `command` to completion, capturing stdout (unbounded: callers only
/// use this for small outputs) and bounded stderr.
pub(crate) fn run(
    mut command: Command,
    program: &Path,
    cancel: Option<&CancelToken>,
    stdin: Option<Vec<u8>>,
) -> Result<Output> {
    if let Some(cancel) = cancel {
        cancel.check()?;
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().map_err(|e| spawn_error(program, e))?;
    // The writer ends by itself: it finishes, or fails once the process
    // exits and the pipe breaks.
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }
    let stdout = drain_bounded(child.stdout.take().expect("piped stdout"), usize::MAX);
    let stderr = drain_bounded(child.stderr.take().expect("piped stderr"), STDERR_LIMIT);
    let status = wait_cancellable(&mut child, cancel);
    let wait = pipe_wait(&status);
    let stdout = stdout.collect(wait);
    let stderr = stderr.collect(wait);
    Ok(Output {
        status: status?,
        stdout,
        stderr: String::from_utf8_lossy(&stderr).trim().to_owned(),
    })
}

/// A spawned process whose stdout the caller streams.
pub(crate) struct Streaming {
    child: Child,
    stderr: Option<Drain>,
}

impl Streaming {
    pub(crate) fn spawn(
        mut command: Command,
        program: &Path,
    ) -> Result<(Streaming, std::process::ChildStdout)> {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| spawn_error(program, e))?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = drain_bounded(child.stderr.take().expect("piped stderr"), STDERR_LIMIT);
        Ok((
            Streaming {
                child,
                stderr: Some(stderr),
            },
            stdout,
        ))
    }

    /// Kills the process and reaps it.
    pub(crate) fn abort(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Not collected: a grandchild may still hold the pipe.
        self.stderr.take();
    }

    /// Waits for the process to exit after its stdout reached EOF.
    pub(crate) fn finish(mut self, cancel: Option<&CancelToken>) -> Result<(ExitStatus, String)> {
        let status = wait_cancellable(&mut self.child, cancel);
        let wait = pipe_wait(&status);
        let stderr = self
            .stderr
            .take()
            .map(|d| d.collect(wait))
            .unwrap_or_default();
        Ok((status?, String::from_utf8_lossy(&stderr).trim().to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(command: &Command) -> HashMap<String, Option<String>> {
        command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn transport_defaults_respect_user_choices() {
        let mut command = Command::new("git");
        apply_transport_defaults(&mut command, UserTransport::default());
        let env = env_of(&command);
        let ssh = env["GIT_SSH_COMMAND"].clone().unwrap();
        for option in [
            "BatchMode=yes",
            "ConnectTimeout=",
            "ServerAliveInterval=",
            "ControlMaster=no",
        ] {
            assert!(ssh.contains(option), "{ssh}");
        }
        assert!(ssh.starts_with("ssh "), "{ssh}");
        assert_eq!(env["GIT_HTTP_LOW_SPEED_LIMIT"].as_deref(), Some("1"));
        assert_eq!(env["GIT_HTTP_LOW_SPEED_TIME"].as_deref(), Some("60"));

        let mut command = Command::new("git");
        apply_transport_defaults(
            &mut command,
            UserTransport {
                ssh_command: true,
                low_speed: true,
            },
        );
        let env = env_of(&command);
        assert!(!env.contains_key("GIT_SSH_COMMAND"));
        assert!(!env.contains_key("GIT_HTTP_LOW_SPEED_LIMIT"));
    }

    #[test]
    fn messages_are_untranslated() {
        let env = env_of(&git_command(Path::new("git"), false));
        assert_eq!(env["LC_MESSAGES"].as_deref(), Some("C"));
        assert_eq!(env["LC_ALL"], None);
        assert_eq!(env["LANGUAGE"], None);
    }
}
