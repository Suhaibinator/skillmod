//! Internal file-system helpers shared by manifest, sum, and cache writes.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Result, StoreError};

/// A process-unique suffix for temporary names (no randomness needed: the
/// pid separates processes and the counter separates calls).
pub(crate) fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, n)
}

/// Locks `file` (shared or exclusive), polling so that cancelling `task`
/// is noticed while another process or thread holds a conflicting lock.
pub(crate) fn lock_file(
    file: &fs::File,
    shared: bool,
    path: &Path,
    task: &crate::task::TaskContext,
) -> Result<()> {
    let mut delay = std::time::Duration::from_millis(1);
    loop {
        task.check()?;
        let attempt = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match attempt {
            Ok(()) => return Ok(()),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) => return Err(StoreError::io(path, e)),
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(std::time::Duration::from_millis(50));
    }
}

/// Atomically replaces `path` with `bytes`: write a sibling temp file, fsync,
/// preserve the existing file's permissions (default 0644), rename.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&parent).map_err(|e| StoreError::io(&parent, e))?;
    let existing = match fs::metadata(path) {
        Ok(meta) => Some(meta.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(StoreError::io(path, e)),
    };
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let temp = parent.join(format!(".{file_name}.tmp-{}", unique_suffix()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        match existing {
            Some(perms) => fs::set_permissions(&temp, perms)?,
            None => set_default_file_mode(&temp)?,
        }
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(StoreError::io(path, e));
    }
    sync_dir(&parent);
    Ok(())
}

#[cfg(unix)]
fn set_default_file_mode(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
fn set_default_file_mode(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Best-effort fsync of a directory so a rename is durable.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Recursively clears write permission (cache entries are read-only).
pub(crate) fn make_read_only(root: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(root).map_err(|e| StoreError::io(root, e))?;
    if meta.is_dir() {
        let entries = fs::read_dir(root).map_err(|e| StoreError::io(root, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::io(root, e))?;
            make_read_only(&entry.path())?;
        }
        set_read_only(root, &meta, true)
    } else if meta.is_file() {
        set_read_only(root, &meta, false)
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn set_read_only(path: &Path, meta: &fs::Metadata, dir: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let executable = meta.permissions().mode() & 0o111 != 0;
    let mode = if dir || executable { 0o555 } else { 0o444 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| StoreError::io(path, e))
}

#[cfg(not(unix))]
fn set_read_only(path: &Path, meta: &fs::Metadata, dir: bool) -> Result<()> {
    if dir {
        // Windows directories ignore the read-only attribute for deletion
        // purposes; protecting the files is what matters.
        return Ok(());
    }
    let mut perms = meta.permissions();
    perms.set_readonly(true);
    fs::set_permissions(path, perms).map_err(|e| StoreError::io(path, e))
}

/// Recursively restores owner write permission so a tree can be removed.
pub(crate) fn make_writable(root: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(StoreError::io(root, e)),
    };
    if meta.is_dir() {
        set_writable(root, &meta, true)?;
        let entries = fs::read_dir(root).map_err(|e| StoreError::io(root, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| StoreError::io(root, e))?;
            make_writable(&entry.path())?;
        }
        Ok(())
    } else if meta.is_file() {
        set_writable(root, &meta, false)
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn set_writable(path: &Path, meta: &fs::Metadata, _dir: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() | 0o200;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| StoreError::io(path, e))
}

#[cfg(not(unix))]
fn set_writable(path: &Path, meta: &fs::Metadata, _dir: bool) -> Result<()> {
    let mut perms = meta.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(path, perms).map_err(|e| StoreError::io(path, e))
}

/// Runs `body` with `dir` and (if it exists) `file` made owner-writable,
/// then makes both read-only again, whatever `body` returned. Used to
/// replace one file inside an otherwise read-only cache entry.
pub(crate) fn with_writable<T>(
    dir: &Path,
    file: &Path,
    body: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let dir_meta = fs::symlink_metadata(dir).map_err(|e| StoreError::io(dir, e))?;
    set_writable(dir, &dir_meta, true)?;
    if let Ok(meta) = fs::symlink_metadata(file)
        && meta.is_file()
    {
        set_writable(file, &meta, false)?;
    }
    let result = body();
    let restored = (|| -> Result<()> {
        if let Ok(meta) = fs::symlink_metadata(file)
            && meta.is_file()
        {
            set_read_only(file, &meta, false)?;
        }
        let dir_meta = fs::symlink_metadata(dir).map_err(|e| StoreError::io(dir, e))?;
        set_read_only(dir, &dir_meta, true)
    })();
    let value = result?;
    restored?;
    Ok(value)
}

/// Removes a tree that may contain read-only entries. A missing tree is not
/// an error.
pub(crate) fn remove_tree(root: &Path) -> Result<()> {
    make_writable(root)?;
    match fs::remove_dir_all(root) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StoreError::io(root, e)),
    }
}

/// Lexically cleans `path`: removes `.` components and resolves `..`
/// against preceding normal components. Never touches the file system.
pub(crate) fn clean_path(path: &Path) -> PathBuf {
    let mut out: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(component),
            },
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return PathBuf::from(".");
    }
    out.iter().map(|c| c.as_os_str()).collect()
}

/// Makes `path` absolute (joined to the current directory if relative) and
/// lexically cleaned.
pub(crate) fn absolute_clean(path: &Path) -> PathBuf {
    if path.is_absolute() {
        clean_path(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        clean_path(&cwd.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_path_resolves_dots() {
        assert_eq!(clean_path(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
        assert_eq!(clean_path(Path::new("/../a")), PathBuf::from("/a"));
        assert_eq!(clean_path(Path::new("a/../../b")), PathBuf::from("../b"));
        assert_eq!(clean_path(Path::new("./")), PathBuf::from("."));
    }

    #[test]
    fn atomic_write_creates_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("file.txt");
        atomic_write(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o644
            );
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        atomic_write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    #[test]
    fn read_only_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("tree");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/file"), b"x").unwrap();
        make_read_only(&root).unwrap();
        assert!(
            fs::metadata(root.join("a/file"))
                .unwrap()
                .permissions()
                .readonly()
        );
        remove_tree(&root).unwrap();
        assert!(!root.exists());
    }
}
