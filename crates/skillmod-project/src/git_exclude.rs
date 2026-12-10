//! Maintaining skillmod's block in a repository's `.git/info/exclude`.
//!
//! Skillmod adds `skill.local.mod`, `skill.local.sum`, and every link it
//! creates inside a repository to `.git/info/exclude`, so personal
//! configuration is never committed by accident and the team's `.gitignore`
//! is never edited. The entries live between two marker lines; everything
//! outside the markers is preserved byte-for-byte.
//!
//! ```text
//! # BEGIN skillmod
//! /skill.local.mod
//! /skill.local.sum
//! /.claude/skills/review
//! # END skillmod
//! ```

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{ProjectError, Result};
use crate::fsutil;
use crate::skill::is_missing;

/// First line of the managed block.
pub const BEGIN_MARKER: &str = "# BEGIN skillmod";
/// Last line of the managed block.
pub const END_MARKER: &str = "# END skillmod";
/// Marker used by the Go implementation; recognized and replaced.
pub const LEGACY_BEGIN_MARKER: &str = "# BEGIN skillmod generated skill links";
/// Marker used by the Go implementation; recognized and replaced.
pub const LEGACY_END_MARKER: &str = "# END skillmod generated skill links";

/// Entries always present in the block.
pub const LOCAL_LAYER_ENTRIES: &[&str] = &["/skill.local.mod", "/skill.local.sum"];

/// The exclude file for the work tree at `repo_root`
/// (`git rev-parse --git-path info/exclude`, which handles worktrees and
/// `GIT_DIR`). `None` if `repo_root` is not in a Git work tree.
///
/// Failing to start `git` at all is an error, so callers can report it; a
/// `git` that runs and fails means "not a work tree".
pub fn exclude_path(git_program: &Path, repo_root: &Path) -> Result<Option<PathBuf>> {
    let output = Command::new(git_program)
        .arg("-C")
        .arg(repo_root)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| ProjectError::io(git_program, e))?;
    let output = if output.status.success() {
        output
    } else {
        // `--path-format` needs Git 2.31; retry without it.
        let output = Command::new(git_program)
            .arg("-C")
            .arg(repo_root)
            .args(["rev-parse", "--git-path", "info/exclude"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| ProjectError::io(git_program, e))?;
        if !output.status.success() {
            return Ok(None);
        }
        output
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim_end_matches(['\n', '\r']);
    if text.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(text);
    Ok(Some(if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    }))
}

/// Returns `existing` with the managed block replaced by `entries`
/// (anchored, slash-separated, sorted, de-duplicated). Pure; used by
/// [`write_block`] and unit tests.
///
/// [`LOCAL_LAYER_ENTRIES`] that are present come first, in that order,
/// followed by the remaining entries sorted, as in the module example. The
/// block is placed at the end of the file, after one blank line. Blank
/// lines at the end of the content outside the block are dropped (the
/// separator skillmod added); everything else outside the block is kept
/// byte-for-byte, including line endings. An empty `entries` removes the
/// block. If the file has no block and `entries` is empty, `existing` is
/// returned unchanged. An unterminated block's begin marker is dropped but
/// the lines after it are kept, since they may be the user's.
pub fn render(existing: &str, entries: &[String]) -> String {
    let entries = normalize_entries(entries);

    // Split keeping terminators so untouched lines stay byte-identical.
    let lines: Vec<&str> = existing.split_inclusive('\n').collect();
    let bare = |line: &str| line.trim_end_matches(['\n', '\r']).to_owned();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut found_block = false;
    let mut i = 0;
    while i < lines.len() {
        let line = bare(lines[i]);
        let end = if line == BEGIN_MARKER {
            Some(END_MARKER)
        } else if line == LEGACY_BEGIN_MARKER {
            Some(LEGACY_END_MARKER)
        } else {
            None
        };
        if let Some(end) = end {
            found_block = true;
            match lines[i + 1..].iter().position(|l| bare(l) == end) {
                Some(offset) => i += offset + 2,
                None => i += 1,
            }
            continue;
        }
        kept.push(lines[i]);
        i += 1;
    }
    if !found_block && entries.is_empty() {
        return existing.to_owned();
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut out: String = kept.concat();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !entries.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(BEGIN_MARKER);
        out.push('\n');
        for entry in &entries {
            out.push_str(entry);
            out.push('\n');
        }
        out.push_str(END_MARKER);
        out.push('\n');
    }
    out
}

/// Anchors, slash-normalizes, de-duplicates and orders entries.
fn normalize_entries(entries: &[String]) -> Vec<String> {
    let mut local = Vec::new();
    let mut rest = Vec::new();
    for entry in entries {
        let entry = entry.trim().replace('\\', "/");
        let entry = entry.trim_start_matches('/');
        if entry.is_empty() {
            continue;
        }
        let entry = format!("/{entry}");
        if LOCAL_LAYER_ENTRIES.contains(&entry.as_str()) {
            local.push(entry);
        } else {
            rest.push(entry);
        }
    }
    let mut out: Vec<String> = LOCAL_LAYER_ENTRIES
        .iter()
        .filter(|e| local.iter().any(|l| l == *e))
        .map(|e| (*e).to_owned())
        .collect();
    rest.sort();
    rest.dedup();
    out.extend(rest);
    out
}

/// Rewrites the block in the exclude file of `repo_root` atomically.
/// Returns `false` (and does nothing) outside a Git work tree, or when the
/// content is already correct.
pub fn write_block(git_program: &Path, repo_root: &Path, entries: &[String]) -> Result<bool> {
    let Some(path) = exclude_path(git_program, repo_root)? else {
        return Ok(false);
    };
    let existing = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| {
            ProjectError::io(
                &path,
                std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8; not editing it"),
            )
        })?,
        Err(e) if is_missing(&e) => String::new(),
        Err(e) => return Err(ProjectError::io(path, e)),
    };
    let updated = render(&existing, entries);
    if updated == existing {
        return Ok(false);
    }
    let mode = file_mode(&path);
    fsutil::write_atomic(&path, updated.as_bytes(), mode)?;
    Ok(true)
}

/// The permission bits of an existing file (0o644 for a new one).
fn file_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(
            std::fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o7777)
                .unwrap_or(0o644),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}
