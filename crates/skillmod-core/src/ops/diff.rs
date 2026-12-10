//! `skillmod diff <repo>@<to> | <repo>@<from> <repo>@<to> [--git URL] [--offline] [--content=false]`.

use serde::Serialize;
use skillmod_store::git::GitUrl;
use skillmod_store::{RepoPath, ResolvedVersion, VersionQuery};

use std::collections::BTreeMap;
use std::path::Path;

use skillmod_project::scan::{ScanLimits, scan_skills};

use crate::error::{CoreError, Result};
use crate::task::{Phase, ProgressEvent, Task};
use crate::util;
use crate::workspace::Workspace;

/// Maximum bytes of patch text per file.
pub const MAX_PATCH_BYTES: usize = 64 << 10;

/// Inputs to [`Workspace::diff`].
#[derive(Clone, Debug)]
pub struct DiffRequest {
    /// Repository.
    pub repo: RepoPath,
    /// Base; `None` means the version currently pinned in the view.
    /// `Some(VersionQuery::None)` compares with nothing: every file and
    /// skill of `to` is added, and the result's `from` repeats `to`.
    pub from: Option<VersionQuery>,
    /// Target.
    pub to: VersionQuery,
    /// Source; defaults to the declaration in the view.
    pub git: Option<GitUrl>,
    /// Source of the base when it differs from `git` (comparing a version
    /// at a new URL with the one at the declared URL); defaults to the
    /// same source as `to`.
    pub from_git: Option<GitUrl>,
    /// Use only caches.
    pub offline: bool,
    /// Include bounded unified-diff text for changed text files.
    pub content: bool,
}

/// Kind of file change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Only in `to`.
    Added,
    /// Only in `from`.
    Removed,
    /// Contents differ.
    Modified,
    /// Only the executable bit differs.
    ModeChanged,
}

/// One changed file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileChange {
    /// Slash path relative to the repository root.
    pub path: String,
    /// Kind.
    pub kind: ChangeKind,
    /// Executable bit before, if present before.
    pub old_executable: Option<bool>,
    /// Executable bit after, if present after.
    pub new_executable: Option<bool>,
    /// True if either side is not valid UTF-8 text.
    pub binary: bool,
    /// Unified diff (with `content`), truncated at [`MAX_PATCH_BYTES`].
    /// Control characters are escaped so output is terminal-safe.
    pub patch: Option<String>,
    /// True if `patch` was truncated.
    pub truncated: bool,
}

/// Kind of skill-level change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillChangeKind {
    /// Skill directory appeared.
    Added,
    /// Skill directory disappeared.
    Removed,
    /// Files changed.
    Changed,
    /// `name` changed (projection path would change).
    Renamed,
    /// `SKILL.md` became invalid.
    BecameInvalid,
}

/// A skill-level summary entry (for "what happens to my skills").
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SkillChange {
    /// Skill directory.
    pub dir: String,
    /// Name before.
    pub name_before: Option<String>,
    /// Name after.
    pub name_after: Option<String>,
    /// Kind.
    pub kind: SkillChangeKind,
    /// True if the view maps this directory.
    pub mapped: bool,
}

/// Result of [`Workspace::diff`].
#[derive(Clone, Debug, Serialize)]
pub struct SnapshotDiff {
    /// Repository.
    pub repo: RepoPath,
    /// Base version.
    pub from: ResolvedVersion,
    /// Target version.
    pub to: ResolvedVersion,
    /// File changes, by path.
    pub files: Vec<FileChange>,
    /// Skill-level summary, by directory.
    pub skills: Vec<SkillChange>,
}

impl Workspace {
    /// Compares two snapshots. Fetches into the cache without touching sum
    /// files. Never modifies manifests or links.
    pub fn diff(&self, request: DiffRequest, task: &Task) -> Result<SnapshotDiff> {
        task.check()?;
        let declared = self.declared(&request.repo);
        let url = request
            .git
            .clone()
            .or_else(|| declared.as_ref().map(|d| d.decl.source.clone()))
            .ok_or_else(|| CoreError::GitUrlRequired {
                repo: request.repo.clone(),
            })?;
        let from_query = match &request.from {
            Some(query) => query.clone(),
            None => match &declared {
                Some(d) => VersionQuery::Exact(d.decl.version.clone()),
                None => {
                    return Err(CoreError::InvalidRequest(format!(
                        "{} is not declared here; give both versions (<repo>@<from> <repo>@<to>)",
                        request.repo
                    )));
                }
            },
        };
        let from_url = request.from_git.clone().unwrap_or_else(|| url.clone());
        let empty_base = from_query == VersionQuery::None;
        let base = if empty_base {
            None
        } else {
            Some(self.fetch_query(&request.repo, &from_url, &from_query, request.offline, task)?)
        };
        let (to, to_entry) =
            self.fetch_query(&request.repo, &url, &request.to, request.offline, task)?;
        let (from, from_dir) = match base {
            Some((from, entry)) => (from, Some(entry.dir)),
            None => (to.clone(), None),
        };

        task.report(ProgressEvent::Phase(Phase::Verifying));
        let old = match &from_dir {
            Some(dir) => read_tree(dir)?,
            None => BTreeMap::new(),
        };
        let new = read_tree(&to_entry.dir)?;
        let mut files = Vec::new();
        let mut paths: Vec<&String> = old.keys().chain(new.keys()).collect();
        paths.sort();
        paths.dedup();
        for path in paths {
            task.check()?;
            let before = old.get(path);
            let after = new.get(path);
            let kind = match (before, after) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Removed,
                (Some(a), Some(b)) if a.data != b.data => ChangeKind::Modified,
                (Some(a), Some(b)) if a.executable != b.executable => ChangeKind::ModeChanged,
                _ => continue,
            };
            let old_text = before.map(|f| std::str::from_utf8(&f.data));
            let new_text = after.map(|f| std::str::from_utf8(&f.data));
            let binary = matches!(old_text, Some(Err(_))) || matches!(new_text, Some(Err(_)));
            let (patch, truncated) =
                if request.content && !binary && kind != ChangeKind::ModeChanged {
                    let a = old_text.and_then(|t| t.ok()).unwrap_or("");
                    let b = new_text.and_then(|t| t.ok()).unwrap_or("");
                    let (patch, truncated) =
                        unified_diff(path, before.is_some(), after.is_some(), a, b);
                    (Some(patch), truncated)
                } else {
                    (None, false)
                };
            files.push(FileChange {
                path: path.clone(),
                kind,
                old_executable: before.map(|f| f.executable),
                new_executable: after.map(|f| f.executable),
                binary,
                patch,
                truncated,
            });
        }

        let limits = ScanLimits::default();
        let old_skills: BTreeMap<String, _> = match &from_dir {
            Some(dir) => scan_skills(dir, limits)?
                .skills
                .into_iter()
                .map(|s| (s.dir.clone(), s))
                .collect(),
            None => BTreeMap::new(),
        };
        let new_skills: BTreeMap<String, _> = scan_skills(&to_entry.dir, limits)?
            .skills
            .into_iter()
            .map(|s| (s.dir.clone(), s))
            .collect();
        let mapped = self.mapped_dirs(&request.repo);
        let mut dirs: Vec<&String> = old_skills.keys().chain(new_skills.keys()).collect();
        dirs.sort();
        dirs.dedup();
        let mut skills = Vec::new();
        for dir in dirs {
            let before = old_skills.get(dir);
            let after = new_skills.get(dir);
            let prefix = if dir == "." {
                String::new()
            } else {
                format!("{dir}/")
            };
            let files_changed = files.iter().any(|f| f.path.starts_with(&prefix));
            let kind = match (before, after) {
                (None, Some(_)) => SkillChangeKind::Added,
                (Some(_), None) => SkillChangeKind::Removed,
                (Some(a), Some(b)) => {
                    if a.doc.is_valid() && !b.doc.is_valid() {
                        SkillChangeKind::BecameInvalid
                    } else if a.doc.name.is_some()
                        && b.doc.name.is_some()
                        && a.doc.name != b.doc.name
                    {
                        SkillChangeKind::Renamed
                    } else if files_changed {
                        SkillChangeKind::Changed
                    } else {
                        continue;
                    }
                }
                (None, None) => continue,
            };
            skills.push(SkillChange {
                dir: dir.clone(),
                name_before: before.and_then(|s| s.doc.name.clone()),
                name_after: after.and_then(|s| s.doc.name.clone()),
                kind,
                mapped: mapped.contains(dir),
            });
        }
        Ok(SnapshotDiff {
            repo: request.repo,
            from,
            to,
            files,
            skills,
        })
    }
}

struct TreeFile {
    data: Vec<u8>,
    executable: bool,
}

/// Every regular file under `root`, keyed by slash path.
fn read_tree(root: &Path) -> Result<BTreeMap<String, TreeFile>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| util::io_err(&dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| util::io_err(&dir, e))?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| util::io_err(&path, e))?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let data = std::fs::read(&path).map_err(|e| util::io_err(&path, e))?;
                let rel = path.strip_prefix(root).unwrap_or(&path);
                out.insert(
                    util::to_slash(rel),
                    TreeFile {
                        data,
                        executable: is_executable(&meta),
                    },
                );
            }
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Escapes control characters (other than tab) so output is terminal-safe.
fn escape_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if c.is_control() && c != '\t' {
            out.push_str(&format!("\\x{:02x}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Line edit script by longest common subsequence; large inputs degrade
/// to "delete all, insert all".
fn diff_ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    // Trim the common prefix and suffix first.
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let am = &a[prefix..a.len() - suffix];
    let bm = &b[prefix..b.len() - suffix];
    let mut ops: Vec<Op> = (0..prefix).map(|i| Op::Equal(i, i)).collect();
    let (n, m) = (am.len(), bm.len());
    if n.saturating_mul(m) > 4_000_000 {
        ops.extend((0..n).map(|i| Op::Delete(prefix + i)));
        ops.extend((0..m).map(|j| Op::Insert(prefix + j)));
    } else {
        // lcs[i][j] = LCS length of am[i..] and bm[j..].
        let width = m + 1;
        let mut lcs = vec![0u32; (n + 1) * width];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i * width + j] = if am[i] == bm[j] {
                    lcs[(i + 1) * width + j + 1] + 1
                } else {
                    lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                ops.push(Op::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if i < n && (j == m || lcs[(i + 1) * width + j] >= lcs[i * width + j + 1]) {
                ops.push(Op::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(Op::Insert(prefix + j));
                j += 1;
            }
        }
    }
    let (sa, sb) = (a.len() - suffix, b.len() - suffix);
    ops.extend((0..suffix).map(|k| Op::Equal(sa + k, sb + k)));
    ops
}

/// A unified diff with three lines of context, truncated at
/// [`MAX_PATCH_BYTES`].
fn unified_diff(path: &str, had_old: bool, has_new: bool, old: &str, new: &str) -> (String, bool) {
    const CONTEXT: usize = 3;
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let ops = diff_ops(&a, &b);
    let mut out = String::new();
    out.push_str(&format!(
        "--- {}\n+++ {}\n",
        if had_old {
            format!("a/{path}")
        } else {
            "/dev/null".to_owned()
        },
        if has_new {
            format!("b/{path}")
        } else {
            "/dev/null".to_owned()
        }
    ));
    // Group changes into hunks.
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal(..)))
        .map(|(i, _)| i)
        .collect();
    let mut k = 0;
    let mut truncated = false;
    while k < changed.len() {
        let start = changed[k].saturating_sub(CONTEXT);
        let mut end = changed[k];
        while k + 1 < changed.len() && changed[k + 1] <= end + 2 * CONTEXT + 1 {
            k += 1;
            end = changed[k];
        }
        let end = (end + CONTEXT + 1).min(ops.len());
        let hunk = &ops[start..end];
        let a_start = hunk.iter().find_map(|op| match op {
            Op::Equal(i, _) | Op::Delete(i) => Some(*i),
            Op::Insert(_) => None,
        });
        let b_start = hunk.iter().find_map(|op| match op {
            Op::Equal(_, j) | Op::Insert(j) => Some(*j),
            Op::Delete(_) => None,
        });
        let a_len = hunk
            .iter()
            .filter(|op| !matches!(op, Op::Insert(_)))
            .count();
        let b_len = hunk
            .iter()
            .filter(|op| !matches!(op, Op::Delete(_)))
            .count();
        let range = |start: Option<usize>, len: usize| match (start, len) {
            (_, 0) => format!("{},0", start.unwrap_or(0)),
            (Some(s), 1) => format!("{}", s + 1),
            (Some(s), len) => format!("{},{len}", s + 1),
            (None, len) => format!("0,{len}"),
        };
        out.push_str(&format!(
            "@@ -{} +{} @@\n",
            range(a_start, a_len),
            range(b_start, b_len)
        ));
        for op in hunk {
            let line = match op {
                Op::Equal(i, _) => format!(" {}\n", escape_line(a[*i])),
                Op::Delete(i) => format!("-{}\n", escape_line(a[*i])),
                Op::Insert(j) => format!("+{}\n", escape_line(b[*j])),
            };
            if out.len() + line.len() > MAX_PATCH_BYTES {
                truncated = true;
                break;
            }
            out.push_str(&line);
        }
        if truncated {
            break;
        }
        k += 1;
    }
    (out, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_shape() {
        let (patch, truncated) =
            unified_diff("SKILL.md", true, true, "a\nb\nc\nd\n", "a\nB\nc\nd\ne\n");
        assert!(!truncated);
        assert_eq!(
            patch,
            "--- a/SKILL.md\n+++ b/SKILL.md\n@@ -1,4 +1,5 @@\n a\n-b\n+B\n c\n d\n+e\n"
        );
    }

    #[test]
    fn added_file_diff() {
        let (patch, _) = unified_diff("x", false, true, "", "one\n");
        assert_eq!(patch, "--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+one\n");
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escape_line("a\u{1b}[31mb"), "a\\x1b[31mb");
    }
}
