//! File watching for the desktop app.
//!
//! The app watches the manifests of its repositories and the user layer and
//! re-syncs when they change, including after `git pull` or a branch switch.
//! [`Watcher`] observes the directories returned by
//! [`crate::Workspace::watch_paths`] non-recursively (a repository root,
//! the config directory) so atomic-rename writes and checkouts are seen,
//! filters events to skillmod's files, coalesces bursts within the debounce
//! window, and delivers one [`WatchEvent`] per target.
//!
//! Events are hints. The receiver should compare
//! [`crate::Workspace::revisions`] with the last synced revisions
//! ([`crate::SyncStatus::needs_sync`]) before re-syncing; that also makes the
//! app's own writes harmless.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::error::{CoreError, Result};
use crate::skillmod::Skillmod;

/// Files of a repository target.
const REPOSITORY_FILES: &[&str] = &[
    "skill.mod",
    "skill.local.mod",
    "skill.sum",
    "skill.local.sum",
];
/// Files of the user target.
const USER_FILES: &[&str] = &["skill.mod", "skill.sum", "settings.toml"];

type Targets = Arc<Mutex<HashMap<WatchTarget, PathBuf>>>;

/// What to watch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WatchTarget {
    /// A repository root: `skill.mod`, `skill.local.mod`, their sums.
    Repository(PathBuf),
    /// The user layer and settings in the config directory.
    User,
}

/// Something relevant changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEvent {
    /// The target that changed.
    pub target: WatchTarget,
    /// The changed files (best effort).
    pub paths: Vec<PathBuf>,
}

/// A debounced manifest watcher (backed by `notify`).
///
/// The callback runs on the watcher's own thread; it should only forward
/// the event (e.g. into a channel the UI polls).
pub struct Watcher {
    skillmod: Skillmod,
    debounce: Duration,
    targets: Targets,
    watcher: RecommendedWatcher,
    /// Dropping the sender stops the debounce thread.
    _stop: mpsc::Sender<(WatchTarget, PathBuf)>,
}

/// Default coalescing window.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(250);

impl Watcher {
    /// Starts a watcher that delivers events to `on_event`.
    pub fn new(
        skillmod: &Skillmod,
        debounce: Duration,
        on_event: impl Fn(WatchEvent) + Send + 'static,
    ) -> Result<Self> {
        let targets: Targets = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = mpsc::channel::<(WatchTarget, PathBuf)>();
        let callback_targets = Arc::clone(&targets);
        let callback_tx = tx.clone();
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else {
                return;
            };
            let targets = callback_targets
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for path in &event.paths {
                for target in matching_targets(&targets, path) {
                    let _ = callback_tx.send((target, path.clone()));
                }
            }
        })
        .map_err(watch_error)?;

        std::thread::Builder::new()
            .name("skillmod-watch".to_owned())
            .spawn(move || debounce_loop(rx, debounce, on_event))
            .map_err(|e| crate::util::io_err(Path::new("skillmod-watch"), e))?;

        Ok(Watcher {
            skillmod: skillmod.clone(),
            debounce,
            targets,
            watcher,
            _stop: tx,
        })
    }

    /// Starts watching `target` (idempotent).
    pub fn watch(&mut self, target: WatchTarget) -> Result<()> {
        let dir = match &target {
            WatchTarget::Repository(root) => root.clone(),
            WatchTarget::User => self.skillmod.dirs().config.clone(),
        };
        if self.lock().contains_key(&target) {
            return Ok(());
        }
        if matches!(target, WatchTarget::User) {
            std::fs::create_dir_all(&dir).map_err(|e| crate::util::io_err(&dir, e))?;
        }
        let dir = crate::util::canonicalize(&dir).unwrap_or(dir);
        let already = self.lock().values().any(|d| d == &dir);
        if !already {
            self.watcher
                .watch(&dir, RecursiveMode::NonRecursive)
                .map_err(watch_error)?;
        }
        self.lock().insert(target, dir);
        Ok(())
    }

    /// Stops watching `target`.
    pub fn unwatch(&mut self, target: &WatchTarget) -> Result<()> {
        let Some(dir) = self.lock().remove(target) else {
            return Ok(());
        };
        let still_used = self.lock().values().any(|d| d == &dir);
        if !still_used {
            let _ = self.watcher.unwatch(&dir);
        }
        Ok(())
    }

    /// Currently watched targets.
    pub fn targets(&self) -> Vec<WatchTarget> {
        self.lock().keys().cloned().collect()
    }

    /// The coalescing window.
    pub fn debounce(&self) -> Duration {
        self.debounce
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<WatchTarget, PathBuf>> {
        self.targets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn watch_error(error: notify::Error) -> CoreError {
    let path = error.paths.first().cloned().unwrap_or_default();
    CoreError::Io {
        path,
        source: std::io::Error::other(error.to_string()),
    }
}

/// The targets an event path belongs to.
fn matching_targets(targets: &HashMap<WatchTarget, PathBuf>, path: &Path) -> Vec<WatchTarget> {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return Vec::new();
    };
    let parent = path
        .parent()
        .map(|p| crate::util::canonicalize(p).unwrap_or(p.to_path_buf()));
    targets
        .iter()
        .filter(|(target, dir)| {
            let files = match target {
                WatchTarget::Repository(_) => REPOSITORY_FILES,
                WatchTarget::User => USER_FILES,
            };
            files.contains(&name.as_str()) && parent.as_deref() == Some(dir.as_path())
        })
        .map(|(target, _)| target.clone())
        .collect()
}

/// Coalesces events per target until `debounce` passes without a new one.
fn debounce_loop(
    rx: mpsc::Receiver<(WatchTarget, PathBuf)>,
    debounce: Duration,
    on_event: impl Fn(WatchEvent),
) {
    let mut pending: BTreeMap<String, (WatchTarget, Vec<PathBuf>, Instant)> = BTreeMap::new();
    loop {
        let timeout = pending
            .values()
            .map(|(_, _, last)| (*last + debounce).saturating_duration_since(Instant::now()))
            .min()
            .unwrap_or(Duration::from_secs(3600));
        match rx.recv_timeout(timeout) {
            Ok((target, path)) => {
                let key = format!("{target:?}");
                let slot = pending
                    .entry(key)
                    .or_insert_with(|| (target, Vec::new(), Instant::now()));
                if !slot.1.contains(&path) {
                    slot.1.push(path);
                }
                slot.2 = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        let due: Vec<String> = pending
            .iter()
            .filter(|(_, (_, _, last))| now.duration_since(*last) >= debounce)
            .map(|(k, _)| k.clone())
            .collect();
        for key in due {
            if let Some((target, paths, _)) = pending.remove(&key) {
                on_event(WatchEvent { target, paths });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::EnvOptions;

    #[test]
    fn coalesces_manifest_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let dirs = skillmod_store::UserDirs::new(
            base.join("home"),
            base.join("cache"),
            base.join("config"),
            base.join("state"),
        );
        let skillmod = Skillmod::new(EnvOptions {
            dirs: Some(dirs),
            ..EnvOptions::default()
        })
        .unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = Watcher::new(&skillmod, Duration::from_millis(100), move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        watcher
            .watch(WatchTarget::Repository(repo.clone()))
            .unwrap();
        watcher
            .watch(WatchTarget::Repository(repo.clone()))
            .unwrap();
        assert_eq!(watcher.targets().len(), 1);
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(repo.join("unrelated.txt"), "x").unwrap();
        std::fs::write(repo.join("skill.mod"), "skillmod 1\n").unwrap();
        std::fs::write(repo.join("skill.mod"), "skillmod 1\n\n").unwrap();
        let event = rx.recv_timeout(Duration::from_secs(10)).expect("an event");
        assert_eq!(event.target, WatchTarget::Repository(repo.clone()));
        assert!(event.paths.iter().all(|p| p.ends_with("skill.mod")));
        watcher.unwatch(&WatchTarget::Repository(repo)).unwrap();
        assert!(watcher.targets().is_empty());
    }
}
