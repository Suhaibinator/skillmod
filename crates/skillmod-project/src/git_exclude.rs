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
//!
//! Git matches `info/exclude` patterns against the work-tree root, and all
//! linked worktrees share the common directory's file. A skillmod root below
//! the work-tree root, or in a linked worktree, therefore gets its own block
//! labeled with its path (`# BEGIN skillmod /abs/root` ... `# END skillmod
//! /abs/root`) whose entries are anchored at the work-tree root, so roots
//! sharing one file never overwrite each other's entries. A labeled block
//! whose root no longer exists is dropped on the next write.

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
/// returned unchanged, as it is when the block already holds exactly
/// `entries`. An unterminated block's begin marker is dropped but the lines
/// after it are kept, since they may be the user's.
///
/// Labeled blocks (`# BEGIN skillmod <root>`, written for skillmod roots
/// below the work-tree root and for linked worktrees, which share one
/// exclude file) are kept.
pub fn render(existing: &str, entries: &[String]) -> String {
    render_labeled(existing, None, entries, &|_| false)
}

/// [`render`] for the block labeled `label` (`None` is the unlabeled block,
/// which also replaces the Go implementation's block). Other labeled blocks
/// are kept unless `stale(label)` says their root is gone.
pub fn render_labeled(
    existing: &str,
    label: Option<&str>,
    entries: &[String],
    stale: &dyn Fn(&str) -> bool,
) -> String {
    let entries = normalize_entries(entries);
    let begin_line = begin_marker(label);

    // Split keeping terminators so untouched lines stay byte-identical.
    let lines: Vec<&str> = existing.split_inclusive('\n').collect();
    let bare = |line: &str| line.trim_end_matches(['\n', '\r']).to_owned();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    // Blocks of ours removed: (terminated, legacy, body lines).
    let mut removed: Vec<(bool, bool, Vec<String>)> = Vec::new();
    let mut dropped_stale = false;
    let mut i = 0;
    while i < lines.len() {
        let line = bare(lines[i]);
        let found = if line == BEGIN_MARKER {
            Some((None, END_MARKER.to_owned(), false))
        } else if line == LEGACY_BEGIN_MARKER {
            Some((None, LEGACY_END_MARKER.to_owned(), true))
        } else {
            line.strip_prefix(BEGIN_MARKER)
                .and_then(|rest| rest.strip_prefix(' '))
                .filter(|rest| !rest.is_empty())
                .map(|rest| (Some(rest.to_owned()), end_marker(Some(rest)), false))
        };
        let Some((block_label, end, legacy)) = found else {
            kept.push(lines[i]);
            i += 1;
            continue;
        };
        let ours = block_label.as_deref() == label;
        let drop_stale = !ours && block_label.as_deref().is_some_and(stale);
        if !ours && !drop_stale {
            kept.push(lines[i]);
            i += 1;
            continue;
        }
        dropped_stale |= drop_stale;
        // Where the block sat between blank lines (or at the start), one
        // of them was skillmod's separator: drop it, so rewriting blocks in
        // turn does not accumulate blank lines.
        let separated = kept.last().is_none_or(|l| l.trim().is_empty());
        match lines[i + 1..].iter().position(|l| bare(l) == end) {
            Some(offset) => {
                if ours {
                    let body = lines[i + 1..i + 1 + offset].iter().map(|l| bare(l));
                    removed.push((true, legacy, body.collect()));
                }
                i += offset + 2;
                if separated && lines.get(i).is_some_and(|l| l.trim().is_empty()) {
                    i += 1;
                }
            }
            None => {
                if ours {
                    removed.push((false, legacy, Vec::new()));
                }
                i += 1;
            }
        }
    }
    if removed.is_empty() && !dropped_stale && entries.is_empty() {
        return existing.to_owned();
    }
    if !dropped_stale
        && let [(true, false, body)] = removed.as_slice()
        && *body == entries
    {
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
        out.push_str(&begin_line);
        out.push('\n');
        for entry in &entries {
            out.push_str(entry);
            out.push('\n');
        }
        out.push_str(&end_marker(label));
        out.push('\n');
    }
    out
}

fn begin_marker(label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{BEGIN_MARKER} {label}"),
        None => BEGIN_MARKER.to_owned(),
    }
}

fn end_marker(label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{END_MARKER} {label}"),
        None => END_MARKER.to_owned(),
    }
}

/// Anchors, slash-normalizes, escapes, de-duplicates and orders entries.
fn normalize_entries(entries: &[String]) -> Vec<String> {
    let mut local = Vec::new();
    let mut rest = Vec::new();
    for entry in entries {
        let entry = entry.trim().replace('\\', "/");
        let entry = entry.trim_start_matches('/');
        if entry.is_empty() {
            continue;
        }
        let entry = format!("/{}", escape_pattern(entry));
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

/// Escapes gitignore wildcards, so a path is matched literally.
fn escape_pattern(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Where a skillmod root's entries go: the exclude file, the root's path
/// below the work-tree root, and the block label.
struct Placement {
    path: PathBuf,
    prefix: String,
    label: Option<String>,
}

/// Locates the exclude file for the skillmod root `repo_root`. Entries in
/// `info/exclude` are matched against the work-tree root, and every linked
/// worktree shares the common directory's file, so a root below the
/// work-tree root or in a linked worktree gets its own labeled block with
/// prefixed entries; only a root at the top of the main worktree uses the
/// unlabeled block.
fn placement(git_program: &Path, repo_root: &Path) -> Result<Option<Placement>> {
    let run = |absolute: bool| -> Result<Option<String>> {
        let mut command = Command::new(git_program);
        command.arg("-C").arg(repo_root).arg("rev-parse");
        if absolute {
            command.arg("--path-format=absolute");
        }
        let output = command
            .args([
                "--git-path",
                "info/exclude",
                "--git-dir",
                "--git-common-dir",
                "--show-prefix",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| ProjectError::io(git_program, e))?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
    };
    // `--path-format` needs Git 2.31; retry without it.
    let Some(text) = (match run(true)? {
        Some(text) => Some(text),
        None => run(false)?,
    }) else {
        return Ok(None);
    };
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    let absolute = |p: &str| {
        let path = PathBuf::from(p);
        if path.is_absolute() {
            path
        } else {
            repo_root.join(path)
        }
    };
    let (Some(path), Some(git_dir), Some(common_dir)) = (lines.next(), lines.next(), lines.next())
    else {
        return Ok(None);
    };
    if path.is_empty() {
        return Ok(None);
    }
    let prefix = lines.next().unwrap_or("").replace('\\', "/");
    let linked = !fsutil::same_dir(&absolute(git_dir), &absolute(common_dir));
    let label = (linked || !prefix.is_empty()).then(|| {
        fsutil::canonicalize_lenient(repo_root)
            .to_string_lossy()
            .replace('\\', "/")
            .replace(['\n', '\r'], "?")
    });
    Ok(Some(Placement {
        path: absolute(path),
        prefix,
        label,
    }))
}

/// Rewrites the block in the exclude file of `repo_root` atomically.
/// `entries` are anchored at `repo_root`; they are re-anchored at the
/// work-tree root when `repo_root` is below it. Returns `false` (and does
/// nothing) outside a Git work tree, or when the content is already
/// correct.
pub fn write_block(git_program: &Path, repo_root: &Path, entries: &[String]) -> Result<bool> {
    let Some(placement) = placement(git_program, repo_root)? else {
        return Ok(false);
    };
    let path = placement.path;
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
    let prefix = placement.prefix.trim_end_matches('/');
    let entries: Vec<String> = entries
        .iter()
        .map(|entry| {
            let entry = entry.trim().replace('\\', "/");
            let entry = entry.trim_start_matches('/');
            if prefix.is_empty() || entry.is_empty() {
                entry.to_owned()
            } else {
                format!("{prefix}/{entry}")
            }
        })
        .collect();
    // A labeled block whose root is gone (a removed worktree) is dropped.
    // The directory alone is not enough: on Windows `git worktree remove`
    // succeeds but leaves the skill junctions (and their parents) behind.
    let worktrees = worktree_roots(git_program, repo_root);
    let stale = |label: &str| {
        !Path::new(label).is_dir()
            || worktrees.as_ref().is_some_and(|roots| {
                !roots
                    .iter()
                    .any(|root| label == root || label.starts_with(&format!("{root}/")))
            })
    };
    let updated = render_labeled(&existing, placement.label.as_deref(), &entries, &stale);
    if updated == existing {
        return Ok(false);
    }
    let mode = file_mode(&path);
    fsutil::write_atomic(&path, updated.as_bytes(), mode)?;
    Ok(true)
}

/// The work-tree roots Git knows for `repo_root`'s repository, in the
/// same form as block labels. `None` if Git cannot list them.
fn worktree_roots(git_program: &Path, repo_root: &Path) -> Option<Vec<String>> {
    let output = Command::new(git_program)
        .arg("-C")
        .arg(repo_root)
        .args(["worktree", "list", "--porcelain"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let roots = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim_end_matches('\r').strip_prefix("worktree "))
        .map(|root| {
            fsutil::canonicalize_lenient(Path::new(root))
                .to_string_lossy()
                .replace('\\', "/")
                .replace(['\n', '\r'], "?")
        })
        .collect();
    Some(roots)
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
