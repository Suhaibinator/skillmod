//! Small file-system helpers shared by the modules of this crate.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{ProjectError, Result};

/// A name suffix that is unique within this process and very unlikely to
/// collide with another process.
pub(crate) fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{:x}{:08x}{:x}", std::process::id(), nanos, count)
}

/// Writes `data` to `path` atomically: a sibling temporary file is written,
/// flushed, given `mode` (Unix permission bits; ignored elsewhere), and
/// renamed over `path`. Parent directories are created.
pub(crate) fn write_atomic(path: &Path, data: &[u8], mode: Option<u32>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| ProjectError::io(parent, e))?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let mut temp = None;
    for _ in 0..100 {
        let candidate = parent.join(format!(".{file_name}.tmp-{}", unique_suffix()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                temp = Some((candidate, file));
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(ProjectError::io(candidate, e)),
        }
    }
    let Some((temp_path, mut file)) = temp else {
        return Err(ProjectError::io(
            path,
            io::Error::other("could not allocate a temporary file name"),
        ));
    };
    let result = (|| -> io::Result<()> {
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(ProjectError::io(path, e));
    }
    Ok(())
}

/// Removes a Windows verbatim prefix (`\\?\C:\…` → `C:\…`,
/// `\\?\UNC\server\share` → `\\server\share`) and the NT prefix used inside
/// junctions (`\??\`), so paths from `canonicalize`, `read_link`, and
/// junction targets compare equal. A no-op for other paths.
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    for (prefix, replacement) in [
        (r"\\?\UNC\", r"\\"),
        (r"\??\UNC\", r"\\"),
        (r"\\?\", ""),
        (r"\??\", ""),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return PathBuf::from(format!("{replacement}{rest}"));
        }
    }
    path.to_path_buf()
}

/// `fs::canonicalize` without the Windows verbatim prefix where the path
/// stays valid without it (`dunce`); skillmod-core canonicalizes the same
/// way, so paths from both crates compare equal.
pub(crate) fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// Canonicalizes `path` when it exists; otherwise canonicalizes the longest
/// existing ancestor and appends the rest lexically.
pub(crate) fn canonicalize_lenient(path: &Path) -> PathBuf {
    if let Ok(p) = canonicalize(path) {
        return p;
    }
    let mut rest = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            rest.push(name.to_owned());
        } else {
            break;
        }
        if let Ok(base) = canonicalize(parent) {
            let mut out = base;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        current = parent;
    }
    path.to_path_buf()
}

/// Lexically normalizes `path` (removing `.` and resolving `..` against
/// earlier normal components). Used only for comparison.
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Joins a slash-separated relative path onto `base`.
pub(crate) fn join_slash(base: &Path, relative: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in relative.split('/').filter(|p| !p.is_empty() && *p != ".") {
        out.push(part);
    }
    out
}

/// True if `a` and `b` name the same directory, comparing lexically first
/// and then after resolving symlinks.
pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    let na = lexical_normalize(&strip_verbatim(a));
    let nb = lexical_normalize(&strip_verbatim(b));
    if na == nb {
        return true;
    }
    match (canonicalize(a), canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// True if `path` is a symlink or (on Windows) a junction or other name
/// surrogate reparse point, without following it.
pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_handles_prefixes() {
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\x\y")),
            PathBuf::from(r"C:\x\y")
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\??\C:\x")),
            PathBuf::from(r"C:\x")
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\UNC\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
        assert_eq!(strip_verbatim(Path::new("/a/b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn write_atomic_creates_parents_and_replaces() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a/b/file.txt");
        write_atomic(&path, b"one", Some(0o600)).unwrap();
        write_atomic(&path, b"two", None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn canonicalize_lenient_appends_missing_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonicalize(tmp.path()).unwrap();
        assert_eq!(
            canonicalize_lenient(&tmp.path().join("x/y")),
            base.join("x").join("y")
        );
    }
}
