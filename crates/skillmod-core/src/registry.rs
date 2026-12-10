//! Persistent records of repositories skillmod knows about.
//!
//! Two records live under the state directory:
//!
//! - `<state>/app/repositories.json`: the desktop app's watched
//!   repositories, in the order added (public API on
//!   [`crate::Skillmod`]);
//! - `<state>/projects/<sha256(root)>.reach.json`: every repository a sync
//!   or download has run for, so `cache gc` can find the manifests that
//!   keep snapshots reachable even when nothing is projected. The record
//!   has the Go implementation's shape (`version`, `repo_root`, empty
//!   `links`), so records written by either implementation are read by
//!   both.
//!
//! Both are written atomically; unreadable records surface as problems in
//! `cache gc` rather than being ignored.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::skillmod::WatchedRepo;
use crate::util;

const REACH_SUFFIX: &str = ".reach.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ReachRecord {
    version: u32,
    repo_root: PathBuf,
    links: BTreeMap<String, String>,
}

fn watched_path(state_dir: &Path) -> PathBuf {
    state_dir.join("app").join("repositories.json")
}

fn projects_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("projects")
}

/// Reads the watched-repository list (empty if absent).
pub(crate) fn read_watched(state_dir: &Path) -> Result<Vec<WatchedRepo>> {
    Ok(util::read_json(&watched_path(state_dir))?.unwrap_or_default())
}

/// Writes the watched-repository list.
pub(crate) fn write_watched(state_dir: &Path, repos: &[WatchedRepo]) -> Result<()> {
    util::write_json(&watched_path(state_dir), &repos)
}

/// Records that `root` was synced or downloaded (idempotent).
pub(crate) fn record_reachable(state_dir: &Path, root: &Path) -> Result<()> {
    let root = util::canonical_or_clean(root);
    let digest = util::sha256_hex(root.to_string_lossy().as_bytes());
    let path = projects_dir(state_dir).join(format!("{digest}{REACH_SUFFIX}"));
    let record = ReachRecord {
        version: 1,
        repo_root: root,
        links: BTreeMap::new(),
    };
    if let Ok(Some(existing)) = util::read_json::<ReachRecord>(&path)
        && existing == record
    {
        return Ok(());
    }
    util::write_json(&path, &record)
}

/// Every recorded repository root, plus unreadable-record problems.
pub(crate) fn reachable_roots(state_dir: &Path) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let dir = projects_dir(state_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(util::io_err(&dir, e)),
    };
    let mut roots = Vec::new();
    let mut problems = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| util::io_err(&dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !name.ends_with(REACH_SUFFIX) {
            continue;
        }
        match util::read_json::<ReachRecord>(&entry.path()) {
            Ok(Some(record)) if record.version == 1 && record.repo_root.is_absolute() => {
                roots.push(record.repo_root)
            }
            Ok(_) => problems.push(format!(
                "invalid repository record {}",
                entry.path().display()
            )),
            Err(e) => problems.push(format!("unreadable repository record: {e}")),
        }
    }
    roots.sort();
    roots.dedup();
    Ok((roots, problems))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reach_records_round_trip_and_are_idempotent() {
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        record_reachable(state.path(), repo.path()).unwrap();
        record_reachable(state.path(), repo.path()).unwrap();
        let (roots, problems) = reachable_roots(state.path()).unwrap();
        assert!(problems.is_empty());
        assert_eq!(roots, vec![dunce::canonicalize(repo.path()).unwrap()]);
    }

    #[test]
    fn unreadable_reach_record_is_a_problem() {
        let state = tempfile::tempdir().unwrap();
        let dir = state.path().join("projects");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x.reach.json"), "{").unwrap();
        let (roots, problems) = reachable_roots(state.path()).unwrap();
        assert!(roots.is_empty());
        assert_eq!(problems.len(), 1);
    }
}
