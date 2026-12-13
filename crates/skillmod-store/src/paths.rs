//! Internal path grammars ported from `golang.org/x/mod/module`
//! (`CheckImportPath`, `CheckFilePath`) and the case-fold collision key used
//! by `golang.org/x/mod/zip`.

use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Import,
    File,
}

const BAD_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn import_path_ok(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '+')
}

fn file_name_ok(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || "!#$%&()+,-.=@[]^_{}~ ".contains(c)
    } else {
        c.is_alphabetic()
    }
}

fn check_elem(elem: &str, kind: Kind) -> Result<(), String> {
    if elem.is_empty() {
        return Err("empty path element".to_owned());
    }
    if elem.bytes().all(|b| b == b'.') {
        return Err(format!("invalid path element {elem:?}"));
    }
    if elem.ends_with('.') {
        return Err(format!("trailing dot in path element {elem:?}"));
    }
    // Windows strips trailing spaces from path elements as it does trailing
    // dots, so such a file would be written (and hashed) under another name.
    if elem.ends_with(' ') {
        return Err(format!("trailing space in path element {elem:?}"));
    }
    for c in elem.chars() {
        let ok = match kind {
            Kind::Import => import_path_ok(c),
            Kind::File => file_name_ok(c),
        };
        if !ok {
            return Err(format!("invalid character {c:?} in path element {elem:?}"));
        }
    }
    let short = elem.split('.').next().unwrap_or(elem);
    if BAD_WINDOWS_NAMES
        .iter()
        .any(|bad| bad.eq_ignore_ascii_case(short))
    {
        return Err(format!("{elem:?} is a reserved file name on Windows"));
    }
    if let Some(tilde) = short.rfind('~')
        && tilde + 1 < short.len()
        && short[tilde + 1..].bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "trailing tilde and digits in path element {elem:?}"
        ));
    }
    Ok(())
}

fn check_path(path: &str, kind: Kind) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty string".to_owned());
    }
    if path.starts_with('-') && kind != Kind::File {
        return Err("leading dash".to_owned());
    }
    if path.contains("//") {
        return Err("double slash".to_owned());
    }
    if path.ends_with('/') {
        return Err("trailing slash".to_owned());
    }
    for elem in path.split('/') {
        check_elem(elem, kind)?;
    }
    Ok(())
}

/// Go's `module.CheckImportPath` plus the skillmod rule that no element may
/// begin with a dot.
pub(crate) fn check_repo_path(path: &str) -> Result<(), String> {
    check_path(path, Kind::Import)?;
    for elem in path.split('/') {
        if elem.starts_with('.') {
            return Err(format!("path element {elem:?} begins with a dot"));
        }
    }
    Ok(())
}

/// Validates a slash-separated file path inside a snapshot (Go's
/// `cleanArchiveName` + `module.CheckFilePath`).
pub(crate) fn check_snapshot_file_path(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty path".to_owned());
    }
    if name.contains('\0') {
        return Err("contains NUL".to_owned());
    }
    if name.contains('\\') {
        return Err("contains a backslash".to_owned());
    }
    if name.starts_with('/') {
        return Err("absolute path".to_owned());
    }
    if name.split('/').any(|e| e == "..") {
        return Err("escapes the repository root".to_owned());
    }
    if name.split('/').any(|e| e == ".") {
        return Err("not a clean path".to_owned());
    }
    check_path(name, Kind::File)
}

/// `!`-escapes upper-case ASCII letters (Go's module path escaping).
pub(crate) fn bang_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for c in value.chars() {
        if c.is_ascii_uppercase() {
            out.push('!');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// A collision key: two paths with the same key collide on case-insensitive
/// file systems.
pub(crate) fn fold_path(name: &str) -> String {
    name.chars().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut upper = c.to_uppercase();
    let base = match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    };
    let mut lower = base.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Tracks every file and directory of a tree to detect duplicates,
/// case-fold collisions, and file/directory conflicts.
#[derive(Default)]
pub(crate) struct NodeSet {
    nodes: HashMap<String, (String, bool)>,
}

impl NodeSet {
    fn record(&mut self, name: &str, dir: bool) -> Result<(), String> {
        let key = fold_path(name);
        if let Some((previous, was_dir)) = self.nodes.get(&key) {
            if previous != name {
                return Err(format!(
                    "paths {previous:?} and {name:?} collide on case-insensitive file systems"
                ));
            }
            if *was_dir != dir {
                return Err(format!("path {name:?} is both a file and a directory"));
            }
            if !dir {
                return Err(format!("duplicate path {name:?}"));
            }
            return Ok(());
        }
        self.nodes.insert(key, (name.to_owned(), dir));
        Ok(())
    }

    /// Records a regular file and all of its parent directories.
    pub(crate) fn add_file(&mut self, name: &str) -> Result<(), String> {
        self.add_parents(name)?;
        self.record(name, false)
    }

    /// Records a directory and all of its parents.
    pub(crate) fn add_dir(&mut self, name: &str) -> Result<(), String> {
        self.add_parents(name)?;
        self.record(name, true)
    }

    fn add_parents(&mut self, name: &str) -> Result<(), String> {
        let mut end = 0;
        while let Some(i) = name[end..].find('/') {
            let parent = &name[..end + i];
            self.record(parent, true)?;
            end += i + 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_paths() {
        for ok in [
            "github.com/acme/v1",
            "github.com/acme/v1.2",
            "local/tools",
            "a",
            "example.com/x+y",
        ] {
            assert!(check_repo_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../tools",
            "acme//tools",
            "acme/.hidden",
            "/abs",
            "trailing/",
            "-dash",
            "a/b.",
            "a/con",
            "a/CON.txt",
            "a/b~1",
            "a b",
            "a/ü",
            ".",
        ] {
            assert!(check_repo_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn snapshot_file_paths() {
        for ok in [
            "README.md",
            "skills/review/SKILL.md",
            ".github/x",
            "a b/c d.md",
            "notes/todo .md",
            "ñ/x",
        ] {
            assert!(check_snapshot_file_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../outside",
            "/absolute",
            "a/../b",
            "a\\b",
            "a//b",
            "a/./b",
            "a/",
            "x*y",
            "a/aux.txt",
            "a\0b",
            // Windows drops trailing spaces (like trailing dots) from path
            // elements, so these would be written under another name.
            "notes/todo.md ",
            "docs /x",
        ] {
            assert!(check_snapshot_file_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn escape() {
        assert_eq!(bang_escape("GitHub.com/Acme/V1"), "!git!hub.com/!acme/!v1");
    }

    #[test]
    fn folding_detects_sigma() {
        assert_eq!(fold_path("skills/Σ.md"), fold_path("skills/ς.md"));
        assert_eq!(fold_path("Skill.md"), fold_path("skill.md"));
        let mut set = NodeSet::default();
        set.add_file("skills/Σ/file.md").unwrap();
        assert!(set.add_file("skills/ς").is_err());
        let mut set = NodeSet::default();
        set.add_file("skills").unwrap();
        assert!(set.add_file("skills/review/SKILL.md").is_err());
        let mut set = NodeSet::default();
        set.add_file("a/b").unwrap();
        set.add_file("a/c").unwrap();
        assert!(set.add_file("a/b").is_err());
    }
}
