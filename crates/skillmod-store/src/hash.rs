//! Tree hashes (`h1:`).
//!
//! The algorithm matches the Go implementation (`internal/modcache/hash.go`)
//! so existing `skill.sum` files stay valid:
//!
//! 1. collect every regular file as `(slash path relative to the tree root,
//!    executable bit, SHA-256 of contents)`;
//! 2. sort by path (byte order);
//! 3. SHA-256 over, for each file,
//!    `path NUL ("x" | "-") NUL lowercase-hex(sha256(contents)) LF`;
//! 4. `"h1:" + standard base64` of that digest.
//!
//! The result is independent of archive format, compression, timestamps,
//! and ownership.

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, StoreError};
use crate::git::SnapshotFile;

/// A tree hash in `h1:<base64>` form.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TreeHash(String);

impl TreeHash {
    /// Validates the `h1:` prefix and base64 payload of a 32-byte digest.
    pub fn parse(value: &str) -> Result<Self> {
        let invalid = |reason: &str| StoreError::InvalidHash {
            input: value.to_owned(),
            reason: reason.to_owned(),
        };
        let payload = value
            .strip_prefix("h1:")
            .ok_or_else(|| invalid("tree hash must start with h1:"))?;
        let digest = STANDARD
            .decode(payload)
            .map_err(|_| invalid("tree hash is not valid base64"))?;
        if digest.len() != 32 {
            return Err(invalid("tree hash is not a 32-byte SHA-256 digest"));
        }
        // Require the canonical encoding so equal hashes are equal strings.
        if STANDARD.encode(&digest) != payload {
            return Err(invalid("tree hash is not canonically encoded"));
        }
        Ok(TreeHash(value.to_owned()))
    }

    /// The `h1:...` text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TreeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for TreeHash {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        TreeHash::parse(&value)
    }
}

impl From<TreeHash> for String {
    fn from(value: TreeHash) -> String {
        value.0
    }
}

/// Hashes an in-memory snapshot.
pub fn hash_files(files: &[SnapshotFile]) -> TreeHash {
    let records = files
        .iter()
        .map(|f| Record {
            name: f.path.clone(),
            executable: f.executable,
            digest: Sha256::digest(&f.data).into(),
        })
        .collect();
    hash_records(records)
}

struct Record {
    name: String,
    executable: bool,
    digest: [u8; 32],
}

fn hash_records(mut records: Vec<Record>) -> TreeHash {
    records.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    let mut hasher = Sha256::new();
    for record in &records {
        hasher.update(record.name.as_bytes());
        hasher.update([0]);
        hasher.update(if record.executable { b"x" } else { b"-" });
        hasher.update([0]);
        hasher.update(hex(&record.digest).as_bytes());
        hasher.update(b"\n");
    }
    TreeHash(format!("h1:{}", STANDARD.encode(hasher.finalize())))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// `sha256:<hex>` of `bytes`.
pub(crate) fn sha256_tagged(bytes: &[u8]) -> String {
    format!("sha256:{}", hex(&Sha256::digest(bytes)))
}

/// Hashes a directory tree on disk. Any non-regular entry (symlink, device,
/// ...) is an error. Used to verify cache entries and to hash local
/// replacements for display (replacements are never checksummed).
pub fn hash_dir(root: &Path) -> Result<TreeHash> {
    let meta = fs::symlink_metadata(root).map_err(|e| StoreError::io(root, e))?;
    if !meta.is_dir() {
        return Err(StoreError::UnsafePath {
            path: root.display().to_string(),
            context: root.display().to_string(),
            reason: "not a directory".to_owned(),
        });
    }
    let mut records = Vec::new();
    walk(root, root, "", &|_, meta| is_executable(meta), &mut records)?;
    Ok(hash_records(records))
}

/// Like [`hash_dir`], but on file systems without an executable bit
/// (Windows) the bit is taken from `executable` (slash paths recorded when
/// the tree was written) instead of from the file system. On Unix the
/// file-system mode is authoritative and `executable` is ignored, so a
/// `chmod` of a cached file still changes the hash.
pub(crate) fn hash_dir_recorded(root: &Path, executable: &[String]) -> Result<TreeHash> {
    if cfg!(unix) {
        return hash_dir(root);
    }
    let meta = fs::symlink_metadata(root).map_err(|e| StoreError::io(root, e))?;
    if !meta.is_dir() {
        return Err(StoreError::UnsafePath {
            path: root.display().to_string(),
            context: root.display().to_string(),
            reason: "not a directory".to_owned(),
        });
    }
    let recorded: std::collections::HashSet<&str> = executable.iter().map(String::as_str).collect();
    let mut records = Vec::new();
    walk(
        root,
        root,
        "",
        &|rel, _| recorded.contains(rel),
        &mut records,
    )?;
    Ok(hash_records(records))
}

type ExecutableFn<'a> = dyn Fn(&str, &fs::Metadata) -> bool + 'a;

fn walk(
    root: &Path,
    dir: &Path,
    prefix: &str,
    executable: &ExecutableFn<'_>,
    records: &mut Vec<Record>,
) -> Result<()> {
    let entries = fs::read_dir(dir).map_err(|e| StoreError::io(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| StoreError::io(dir, e))?;
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(StoreError::UnsafePath {
                path: path.display().to_string(),
                context: root.display().to_string(),
                reason: "file name is not valid UTF-8".to_owned(),
            });
        };
        let rel = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let meta = fs::symlink_metadata(&path).map_err(|e| StoreError::io(&path, e))?;
        if meta.is_dir() {
            walk(root, &path, &rel, executable, records)?;
        } else if meta.is_file() {
            let mut file = fs::File::open(&path).map_err(|e| StoreError::io(&path, e))?;
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = file.read(&mut buf).map_err(|e| StoreError::io(&path, e))?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let executable = executable(&rel, &meta);
            records.push(Record {
                name: rel,
                executable,
                digest: hasher.finalize().into(),
            });
        } else {
            return Err(StoreError::UnsafePath {
                path: rel,
                context: root.display().to_string(),
                reason: "non-regular file (symlink, device, ...)".to_owned(),
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
pub(crate) fn is_executable(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, data: &str, executable: bool) -> SnapshotFile {
        SnapshotFile {
            path: path.to_owned(),
            executable,
            data: data.as_bytes().to_vec(),
        }
    }

    #[test]
    fn matches_go_algorithm() {
        // Computed by hand from the documented algorithm (see module docs):
        // sha256("a\0-\0" + hex(sha256("x")) + "\n").
        let files = vec![file("a", "x", false)];
        let line = format!("a\0-\0{}\n", hex(&Sha256::digest(b"x")));
        let want = format!("h1:{}", STANDARD.encode(Sha256::digest(line.as_bytes())));
        assert_eq!(hash_files(&files).as_str(), want);
    }

    #[test]
    fn order_independent_and_mode_sensitive() {
        let a = vec![file("b/c", "1", false), file("a", "2", false)];
        let b = vec![file("a", "2", false), file("b/c", "1", false)];
        assert_eq!(hash_files(&a), hash_files(&b));
        let c = vec![file("a", "2", true), file("b/c", "1", false)];
        assert_ne!(hash_files(&a), hash_files(&c));
        TreeHash::parse(hash_files(&a).as_str()).unwrap();
    }

    #[test]
    fn dir_hash_equals_file_hash() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("skills/review")).unwrap();
        fs::write(dir.path().join("skills/review/SKILL.md"), "s").unwrap();
        fs::write(dir.path().join("README.md"), "r").unwrap();
        let files = vec![
            file("skills/review/SKILL.md", "s", false),
            file("README.md", "r", false),
        ];
        assert_eq!(hash_dir(dir.path()).unwrap(), hash_files(&files));
        // Empty directories do not contribute.
        fs::create_dir_all(dir.path().join("empty")).unwrap();
        assert_eq!(hash_dir(dir.path()).unwrap(), hash_files(&files));
    }

    #[test]
    fn recorded_executable_bits() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("bin")).unwrap();
        fs::write(dir.path().join("bin/run"), "#!/bin/sh\n").unwrap();
        fs::write(dir.path().join("README.md"), "r").unwrap();
        let recorded = vec!["bin/run".to_owned()];
        let with_exec = hash_files(&[
            file("bin/run", "#!/bin/sh\n", true),
            file("README.md", "r", false),
        ]);
        #[cfg(unix)]
        {
            // The file-system mode wins on Unix: the file is not executable
            // on disk, so the recorded list does not make it so.
            assert_eq!(
                hash_dir_recorded(dir.path(), &recorded).unwrap(),
                hash_dir(dir.path()).unwrap()
            );
            assert_ne!(hash_dir(dir.path()).unwrap(), with_exec);
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                dir.path().join("bin/run"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            assert_eq!(hash_dir_recorded(dir.path(), &recorded).unwrap(), with_exec);
        }
        #[cfg(not(unix))]
        {
            // No executable bit on disk: the recorded list supplies it.
            assert_eq!(hash_dir_recorded(dir.path(), &recorded).unwrap(), with_exec);
            assert_ne!(hash_dir_recorded(dir.path(), &[]).unwrap(), with_exec);
            assert_eq!(
                hash_dir_recorded(dir.path(), &[]).unwrap(),
                hash_dir(dir.path()).unwrap()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn dir_hash_rejects_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("linked"))
            .unwrap();
        let err = hash_dir(dir.path()).unwrap_err();
        assert!(err.to_string().contains("non-regular"), "{err}");
    }

    /// A directory junction (no privilege needed to create one) is as
    /// unsafe as a symlink.
    #[cfg(windows)]
    #[test]
    fn dir_hash_rejects_junction() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "x").unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(dir.path().join("linked"))
            .arg(outside.path())
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let err = hash_dir(dir.path()).unwrap_err();
        assert!(err.to_string().contains("non-regular"), "{err}");
    }

    #[test]
    fn parse_validates() {
        let good = hash_files(&[]);
        TreeHash::parse(good.as_str()).unwrap();
        for bad in ["", "h1:", "h1:tree", "sha256:abc", "h1:AAAA"] {
            assert!(TreeHash::parse(bad).is_err(), "{bad}");
        }
        let json = serde_json::to_string(&good).unwrap();
        let back: TreeHash = serde_json::from_str(&json).unwrap();
        assert_eq!(back, good);
    }
}
