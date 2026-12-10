//! Hermetic remotes for transport tests (Unix only):
//!
//! - [`HttpServer`]: a tiny HTTP/1.1 server on 127.0.0.1 that runs
//!   `git http-backend` as a CGI program, so Git's smart-HTTP client (the
//!   same `git-remote-http(s)` and curl code HTTPS uses) talks to a real
//!   server. Paths under `/private/` need HTTP Basic credentials; paths under
//!   `/stall/` accept the connection and never answer.
//! - [`ssh_shim`]: a stand-in for `ssh`, installed through
//!   `GIT_SSH_COMMAND`, that runs `git upload-pack` locally (or fails, hangs,
//!   or leaves a background process behind, as asked).
//! - [`git_wrapper`]: a `git` program that pins HOME and the Git config so
//!   the user's own config, credential helpers and SSH setup never leak in.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;

/// Quotes `value` for a POSIX shell.
pub fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn write_executable(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Writes `<dir>/git`, a wrapper that runs the real `git` with HOME set to
/// `<dir>/home`, `gitconfig` as the only (global) config, and `env`
/// exported. Returns the wrapper's path.
pub fn git_wrapper(dir: &Path, gitconfig: &str, env: &[(&str, &str)]) -> PathBuf {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let config = home.join("gitconfig");
    std::fs::write(&config, gitconfig).unwrap();
    let mut script = String::from("#!/bin/sh\n");
    for (key, value) in [
        ("HOME", home.to_str().unwrap()),
        ("GIT_CONFIG_GLOBAL", config.to_str().unwrap()),
        ("GIT_CONFIG_NOSYSTEM", "1"),
    ]
    .iter()
    .chain(env.iter())
    {
        script.push_str(&format!("{key}={}\nexport {key}\n", sh_quote(value)));
    }
    script.push_str("exec git \"$@\"\n");
    let path = dir.join("git");
    write_executable(&path, &script);
    path
}

/// What the SSH shim does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShimMode {
    /// Serve the repository with `git upload-pack`.
    Serve,
    /// Serve, but leave a background process holding Git's stderr (like an
    /// SSH connection-sharing master would).
    ServeAndLinger,
    /// Fail like OpenSSH when no key is accepted.
    AuthFailed,
    /// Fail like OpenSSH in batch mode with an unknown host key.
    UnknownHostKey,
    /// Never answer (a stuck connection or a prompt nobody sees).
    Hang,
}

/// Writes an executable SSH stand-in to `<dir>/ssh` that logs its arguments
/// to `<dir>/ssh.log` and serves repositories below `root`. Background or
/// hung processes record their PID in `<dir>/ssh.pid`.
pub fn ssh_shim(dir: &Path, root: &Path, mode: ShimMode) -> PathBuf {
    let log = dir.join("ssh.log");
    let pid = dir.join("ssh.pid");
    let action = match mode {
        ShimMode::Serve => "",
        ShimMode::ServeAndLinger => "sleep 30 </dev/null >/dev/null &\necho $! > \"$pidfile\"\n",
        ShimMode::AuthFailed => {
            "echo 'git@example.test: Permission denied (publickey).' >&2\nexit 255\n"
        }
        ShimMode::UnknownHostKey => {
            "echo 'No ED25519 host key is known for example.test and you have requested strict checking.' >&2\n\
             echo 'Host key verification failed.' >&2\nexit 255\n"
        }
        ShimMode::Hang => "echo $$ > \"$pidfile\"\nexec sleep 60\n",
    };
    let script = format!(
        r#"#!/bin/sh
log={log}
pidfile={pid}
root={root}
printf '%s\n' "$*" >> "$log"
last=
for arg; do last=$arg; done
{action}
case "$last" in
  "git-upload-pack '"*"'") ;;
  *) echo "ssh shim: unexpected command: $last" >&2; exit 1 ;;
esac
path=${{last#"git-upload-pack '"}}
path=${{path%"'"}}
path=${{path#/}}
exec git upload-pack "$root/$path"
"#,
        log = sh_quote(log.to_str().unwrap()),
        pid = sh_quote(pid.to_str().unwrap()),
        root = sh_quote(root.to_str().unwrap()),
    );
    let path = dir.join("ssh");
    write_executable(&path, &script);
    path
}

/// Kills the process whose PID a shim recorded in `<dir>/ssh.pid`, waiting
/// briefly for the file to appear.
pub fn kill_recorded(dir: &Path) {
    let pidfile = dir.join("ssh.pid");
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&pidfile)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            let _ = Command::new("kill").arg(pid.to_string()).status();
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `git clone --bare <src> <root>/<rel>`.
pub fn publish_bare(src: &Path, root: &Path, rel: &str) -> PathBuf {
    let dest = root.join(rel);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let status = Command::new("git")
        .args(["clone", "--quiet", "--bare", "--"])
        .arg(src)
        .arg(&dest)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success());
    dest
}

/// `git push --tags --force` of everything in `src` to the bare repository.
pub fn push_all(src: &Path, bare: &Path) {
    let status = Command::new("git")
        .arg("-C")
        .arg(src)
        .args(["push", "--quiet", "--force", "--tags"])
        .arg(bare)
        .arg("refs/heads/*:refs/heads/*")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success());
}

/// One request the server received.
#[derive(Clone, Debug)]
pub struct SeenRequest {
    pub method: String,
    pub target: String,
    pub authorization: Option<String>,
}

/// A local smart-HTTP Git server.
pub struct HttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    seen: Arc<Mutex<Vec<SeenRequest>>>,
}

#[derive(Clone)]
struct Config {
    root: PathBuf,
    basic_auth: Option<String>,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<SeenRequest>>>,
}

impl HttpServer {
    /// Serves the bare repositories under `root`. `/private/...` requires
    /// `user:password` via HTTP Basic.
    pub fn start(root: &Path, user: &str, password: &str) -> HttpServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let config = Config {
            root: root.to_path_buf(),
            basic_auth: Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
            )),
            stop: Arc::clone(&stop),
            seen: Arc::clone(&seen),
        };
        let accept = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if config.stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let config = config.clone();
                std::thread::spawn(move || {
                    let _ = handle(stream, &config);
                });
            }
        });
        HttpServer {
            addr,
            stop,
            accept: Some(accept),
            seen,
        }
    }

    /// `http://127.0.0.1:<port>/<path>`.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}/{}", self.addr, path.trim_start_matches('/'))
    }

    /// `127.0.0.1:<port>`.
    pub fn authority(&self) -> String {
        self.addr.to_string()
    }

    /// Requests received so far.
    pub fn seen(&self) -> Vec<SeenRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

fn handle(stream: TcpStream, config: &Config) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Ok(());
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    config.seen.lock().unwrap().push(SeenRequest {
        method: method.clone(),
        target: target.clone(),
        authorization: headers.get("authorization").cloned(),
    });
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));

    if path.starts_with("/stall/") {
        while !config.stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        return Ok(());
    }
    let mut path_info = path.to_owned();
    let mut remote_user = None;
    if let Some(rest) = path.strip_prefix("/private/") {
        if headers.get("authorization") != config.basic_auth.as_ref() {
            let body = "authentication required\n";
            write!(
                writer,
                "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"skillmod-test\"\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            return writer.flush();
        }
        path_info = format!("/{rest}");
        remote_user = Some("alice");
    }

    if headers
        .get("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let body = read_body(&mut reader, &headers)?;

    let mut command = Command::new("git");
    command
        .arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_PROJECT_ROOT", &config.root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", &method)
        .env("PATH_INFO", &path_info)
        .env("QUERY_STRING", query)
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("REMOTE_ADDR", "127.0.0.1")
        .env("SERVER_PROTOCOL", "HTTP/1.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (header, var) in [
        ("content-type", "CONTENT_TYPE"),
        ("content-encoding", "HTTP_CONTENT_ENCODING"),
        ("git-protocol", "HTTP_GIT_PROTOCOL"),
    ] {
        if let Some(value) = headers.get(header) {
            command.env(var, value);
        }
    }
    if let Some(user) = remote_user {
        command.env("REMOTE_USER", user);
    }
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let feeder = std::thread::spawn(move || {
        let _ = stdin.write_all(&body);
    });
    let output = child.wait_with_output()?;
    let _ = feeder.join();

    let raw = output.stdout;
    let (head, body) = match find(&raw, b"\r\n\r\n") {
        Some(i) => (&raw[..i], &raw[i + 4..]),
        None => match find(&raw, b"\n\n") {
            Some(i) => (&raw[..i], &raw[i + 2..]),
            None => (&raw[..0], &raw[..]),
        },
    };
    let mut status = "200 OK".to_owned();
    let mut response_headers = String::new();
    for header in String::from_utf8_lossy(head).lines() {
        let header = header.trim_end();
        match header.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("status") => {
                status = value.trim().to_owned();
            }
            Some(_) => {
                response_headers.push_str(header);
                response_headers.push_str("\r\n");
            }
            None => {}
        }
    }
    write!(
        writer,
        "HTTP/1.1 {status}\r\n{response_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    writer.write_all(body)?;
    writer.flush()
}

fn read_body<R: BufRead>(
    reader: &mut R,
    headers: &HashMap<String, String>,
) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
    {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size)?;
            let size = size.trim().split(';').next().unwrap_or("0");
            let size = usize::from_str_radix(size, 16).unwrap_or(0);
            if size == 0 {
                // Trailers end with an empty line.
                loop {
                    let mut trailer = String::new();
                    if reader.read_line(&mut trailer)? == 0 || trailer.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)?;
        }
    } else if let Some(length) = headers.get("content-length") {
        let length: usize = length.parse().unwrap_or(0);
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(body)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
