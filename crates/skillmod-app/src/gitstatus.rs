//! STOPGAP for UX data request D20 ("Not committed" indicator).
//!
//! skillmod-core does not yet report whether `skill.mod` / `skill.sum`
//! differ from `HEAD`. Until it does, the app asks Git directly with
//! read-only commands. `--no-optional-locks` keeps `git status` from
//! refreshing the index, so nothing in the repository is modified (D20:
//! "Must not modify the index or working tree"). Move this into core when
//! D20 is implemented there; nothing else in the app runs Git.

use std::path::Path;
use std::process::Command;

const TEAM_FILES: [&str; 2] = ["skill.mod", "skill.sum"];

fn git(program: &Path, root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `Some(true)` if `skill.mod` or `skill.sum` differs from `HEAD` or is
/// untracked; `Some(false)` if both match; `None` if Git can't tell (not a
/// repository, Git missing). Never reports `skill.local.*` files.
pub fn not_committed(program: &Path, root: &Path) -> Option<bool> {
    let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    args.extend(TEAM_FILES);
    let out = git(program, root, &args)?;
    Some(out.lines().any(|l| !l.trim().is_empty()))
}

/// A read-only line diff of the team files against `HEAD` (untracked files
/// are shown in full as additions).
pub fn team_diff(program: &Path, root: &Path) -> String {
    let mut text = String::new();
    let mut args = vec!["diff", "--no-ext-diff", "--no-color", "HEAD", "--"];
    args.extend(TEAM_FILES);
    if let Some(diff) = git(program, root, &args) {
        text.push_str(&diff);
    } else {
        // No HEAD yet: diff against the empty tree.
        let mut args = vec!["diff", "--no-ext-diff", "--no-color", "--cached", "--"];
        args.extend(TEAM_FILES);
        if let Some(diff) = git(program, root, &args) {
            text.push_str(&diff);
        }
    }
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "--"];
    args.extend(TEAM_FILES);
    if let Some(untracked) = git(program, root, &args) {
        for file in untracked.lines().filter(|l| !l.is_empty()) {
            text.push_str(&format!("new file {file} (not in Git yet)\n"));
            if let Ok(content) = std::fs::read_to_string(root.join(file)) {
                for line in content.lines() {
                    text.push_str(&format!("+{line}\n"));
                }
            }
        }
    }
    text
}

/// A file's text at `HEAD` (read-only `git show`); `None` when it isn't
/// committed or Git can't tell.
pub fn head_file(program: &Path, root: &Path, file: &str) -> Option<String> {
    git(program, root, &["show", &format!("HEAD:{file}")])
}

/// The copyable command from §4.5.
pub const COMMIT_COMMAND: &str = "git add skill.mod skill.sum && git commit";

/// One file's changes in a team diff, in plain words (§4.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSummary {
    /// `skill.mod` or `skill.sum`.
    pub file: String,
    /// The file isn't in Git yet.
    pub new_file: bool,
    /// Plain-language lines, e.g. `acme/tools v1.2.0 → v1.3.0`.
    pub lines: Vec<String>,
    /// Raw diff lines without Git headers: (`+`, `-` or ` `, text).
    pub raw: Vec<(char, String)>,
}

/// Splits [`team_diff`] output per file and describes each change.
pub fn summarize(diff: &str) -> Vec<FileSummary> {
    let mut files: Vec<FileSummary> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let file = rest.rsplit(" b/").next().unwrap_or(rest).to_owned();
            files.push(FileSummary {
                file,
                new_file: false,
                lines: Vec::new(),
                raw: Vec::new(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("new file ")
            && let Some(file) = rest.strip_suffix(" (not in Git yet)")
        {
            files.push(FileSummary {
                file: file.to_owned(),
                new_file: true,
                lines: Vec::new(),
                raw: Vec::new(),
            });
            continue;
        }
        let Some(current) = files.last_mut() else {
            continue;
        };
        if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("index ")
            || line.starts_with("@@")
        {
            continue;
        }
        if line.starts_with("new file mode") || line.starts_with("deleted file mode") {
            current.new_file |= line.starts_with("new file mode");
            continue;
        }
        let kind = line.chars().next().unwrap_or(' ');
        let text = if kind == '+' || kind == '-' || kind == ' ' {
            line[1..].to_owned()
        } else {
            line.to_owned()
        };
        let kind = if kind == '+' || kind == '-' {
            kind
        } else {
            ' '
        };
        current.raw.push((kind, text));
    }
    for f in &mut files {
        f.lines = describe(&f.raw);
    }
    files
}

fn short(repo: &str) -> String {
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() >= 3 {
        parts[parts.len() - 2..].join("/")
    } else {
        repo.to_owned()
    }
}

fn describe(raw: &[(char, String)]) -> Vec<String> {
    use std::collections::BTreeMap;
    // repo -> (removed version, added version)
    let mut repos: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    let mut sums: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut other = Vec::new();
    for (kind, text) in raw.iter().filter(|(k, _)| *k != ' ') {
        let added = *kind == '+';
        let words: Vec<&str> = text.split_whitespace().collect();
        match words.as_slice() {
            ["repo", repo, version, ..] => {
                let e = repos.entry((*repo).to_owned()).or_default();
                if added {
                    e.1 = Some((*version).to_owned())
                } else {
                    e.0 = Some((*version).to_owned())
                }
            }
            ["map", repo, dir, ..] => {
                let dir = dir.trim_matches('"');
                let name = dir.rsplit('/').next().unwrap_or(dir);
                other.push(if added {
                    format!("+ adds {name} (from {})", short(repo))
                } else {
                    format!("− removes {name} (from {})", short(repo))
                });
            }
            ["disable", name, ..] => other.push(if added {
                format!("+ turns off {name} for the team")
            } else {
                format!("− no longer turns off {name}")
            }),
            ["replace", repo, ..] => other.push(if added {
                format!("+ uses a local folder for {}", short(repo))
            } else {
                format!("− stops using a local folder for {}", short(repo))
            }),
            [repo, version, hash] if hash.starts_with("h1:") => {
                let e = sums.entry((*repo).to_owned()).or_default();
                if added {
                    e.1.push((*version).to_owned())
                } else {
                    e.0.push((*version).to_owned())
                }
            }
            [] | ["skillmod", ..] => {}
            _ if text.trim_start().starts_with("//") || text.trim_start().starts_with('#') => {}
            _ => other.push(format!("{} {}", if added { "+" } else { "−" }, text.trim())),
        }
    }
    let mut out = Vec::new();
    for (repo, (from, to)) in repos {
        let s = short(&repo);
        out.push(match (from, to) {
            (Some(a), Some(b)) if a != b => format!("{s} {a} → {b}"),
            (Some(_), Some(_)) => format!("{s}: source line changed"),
            (None, Some(b)) => format!("+ adds source {s} {b}"),
            (Some(a), None) => format!("− removes source {s} {a}"),
            (None, None) => continue,
        });
    }
    out.extend(other);
    for (repo, (removed, added)) in sums {
        let s = short(&repo);
        for v in added {
            out.push(format!("+ checksum for {s} {v}"));
        }
        for v in removed {
            out.push(format!("− checksum for {s} {v}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_team_changes_in_plain_words() {
        let diff = "diff --git a/skill.mod b/skill.mod\nindex 1..2 100644\n--- a/skill.mod\n+++ b/skill.mod\n@@ -1,4 +1,5 @@\n skillmod 1\n-repo example.com/acme/tools v1.2.0 from git \"x\"\n+repo example.com/acme/tools v1.3.0 from git \"x\"\n+map example.com/acme/tools \"skills/triage\"\ndiff --git a/skill.sum b/skill.sum\n--- a/skill.sum\n+++ b/skill.sum\n@@ -1 +1 @@\n-example.com/acme/tools v1.2.0 h1:aaa=\n+example.com/acme/tools v1.3.0 h1:bbb=\n";
        let files = summarize(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].file, "skill.mod");
        assert_eq!(
            files[0].lines,
            vec![
                "acme/tools v1.2.0 → v1.3.0",
                "+ adds triage (from acme/tools)"
            ]
        );
        assert_eq!(
            files[1].lines,
            vec![
                "+ checksum for acme/tools v1.3.0",
                "− checksum for acme/tools v1.2.0"
            ]
        );
        assert!(files[0].raw.iter().all(|(_, t)| !t.starts_with("@@")));
        let untracked = summarize(
            "new file skill.mod (not in Git yet)\n+skillmod 1\n+repo example.com/a/b v1.0.0 from git \"u\"\n",
        );
        assert!(untracked[0].new_file);
        assert_eq!(untracked[0].lines, vec!["+ adds source a/b v1.0.0"]);
    }
}
