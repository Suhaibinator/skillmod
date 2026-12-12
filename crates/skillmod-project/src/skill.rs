//! `SKILL.md` parsing and Agent Skills validation.
//!
//! A `SKILL.md` starts with YAML frontmatter between `---` lines (a UTF-8
//! BOM and CRLF are tolerated). The Agent Skills specification requires:
//!
//! - `name`: 1–64 characters of `a-z`, `0-9`, `-`; no leading, trailing, or
//!   consecutive hyphens; equal to the skill's parent directory name;
//! - `description`: 1–1024 characters.
//!
//! Other frontmatter fields are preserved and ignored. Skillmod never
//! rewrites upstream content.
//!
//! The parent-directory rule is satisfied by construction for managed
//! skills, because skillmod projects each skill under its `name`. It is
//! checked only for skills found in agent directories
//! ([`NameCheck::MatchDirectory`]).

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use yaml_rust2::{Yaml, YamlLoader};

use crate::error::{ProjectError, Result};
use crate::fsutil;

/// Maximum `name` length in characters.
pub const MAX_NAME_LEN: usize = 64;
/// Maximum `description` length in characters.
pub const MAX_DESCRIPTION_LEN: usize = 1024;
/// Maximum `SKILL.md` size read (8 MiB).
pub const MAX_SKILL_FILE_BYTES: u64 = 8 << 20;
/// The file name.
pub const SKILL_FILE: &str = "SKILL.md";

/// A valid Agent Skills name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SkillName(String);

impl SkillName {
    /// Validates `value`; on failure returns every violated rule.
    pub fn new(value: &str) -> std::result::Result<Self, Vec<SpecViolation>> {
        let violations = name_violations(value);
        if violations.is_empty() {
            Ok(SkillName(value.to_owned()))
        } else {
            Err(violations)
        }
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SkillName {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        SkillName::new(s).map_err(|v| {
            v.iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        })
    }
}

impl TryFrom<String> for SkillName {
    type Error = String;
    fn try_from(value: String) -> std::result::Result<Self, String> {
        value.parse()
    }
}

impl From<SkillName> for String {
    fn from(value: SkillName) -> String {
        value.0
    }
}

/// One specific way a `SKILL.md` breaks the specification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SpecViolation {
    /// No `SKILL.md` in the directory.
    MissingFile,
    /// The file exceeds [`MAX_SKILL_FILE_BYTES`].
    FileTooLarge {
        /// Size in bytes.
        size: u64,
    },
    /// The file is not UTF-8.
    NotUtf8,
    /// No opening `---` line.
    MissingFrontmatter,
    /// No closing `---` line.
    UnterminatedFrontmatter,
    /// The frontmatter is not a YAML mapping.
    InvalidYaml {
        /// Parser message.
        message: String,
    },
    /// No `name` field.
    NameMissing,
    /// `name` is not a string.
    NameNotString,
    /// `name` is empty.
    NameEmpty,
    /// `name` is longer than [`MAX_NAME_LEN`].
    NameTooLong {
        /// Length in characters.
        len: usize,
    },
    /// `name` contains characters other than `a-z`, `0-9`, `-`.
    NameInvalidCharacters,
    /// `name` starts or ends with `-` or contains `--`.
    NameHyphenPlacement,
    /// `name` differs from the parent directory name.
    NameDirectoryMismatch {
        /// The `name` field.
        name: String,
        /// The directory name.
        directory: String,
    },
    /// No `description` field.
    DescriptionMissing,
    /// `description` is not a string.
    DescriptionNotString,
    /// `description` is empty.
    DescriptionEmpty,
    /// `description` is longer than [`MAX_DESCRIPTION_LEN`].
    DescriptionTooLong {
        /// Length in characters.
        len: usize,
    },
    /// `SKILL.md` exists but could not be read (for example, permission
    /// denied). Reported by the effective view; agents skip such a skill.
    Unreadable {
        /// The I/O error.
        message: String,
    },
}

impl fmt::Display for SpecViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpecViolation::MissingFile => write!(f, "no SKILL.md"),
            SpecViolation::FileTooLarge { size } => {
                write!(f, "SKILL.md is {size} bytes (limit {MAX_SKILL_FILE_BYTES})")
            }
            SpecViolation::NotUtf8 => write!(f, "SKILL.md is not UTF-8"),
            SpecViolation::MissingFrontmatter => write!(f, "missing opening --- frontmatter line"),
            SpecViolation::UnterminatedFrontmatter => {
                write!(f, "missing closing --- frontmatter line")
            }
            SpecViolation::InvalidYaml { message } => {
                write!(f, "invalid YAML frontmatter: {message}")
            }
            SpecViolation::NameMissing => write!(f, "name is missing"),
            SpecViolation::NameNotString => write!(f, "name is not a string"),
            SpecViolation::NameEmpty => write!(f, "name is empty"),
            SpecViolation::NameTooLong { len } => {
                write!(f, "name is {len} characters (limit {MAX_NAME_LEN})")
            }
            SpecViolation::NameInvalidCharacters => {
                write!(f, "name may contain only a-z, 0-9, and -")
            }
            SpecViolation::NameHyphenPlacement => {
                write!(f, "name may not start or end with - or contain --")
            }
            SpecViolation::NameDirectoryMismatch { name, directory } => {
                write!(f, "name {name:?} does not match directory {directory:?}")
            }
            SpecViolation::DescriptionMissing => write!(f, "description is missing"),
            SpecViolation::DescriptionNotString => write!(f, "description is not a string"),
            SpecViolation::DescriptionEmpty => write!(f, "description is empty"),
            SpecViolation::DescriptionTooLong { len } => {
                write!(
                    f,
                    "description is {len} characters (limit {MAX_DESCRIPTION_LEN})"
                )
            }
            SpecViolation::Unreadable { message } => {
                write!(f, "SKILL.md could not be read: {message}")
            }
        }
    }
}

/// Validated metadata of a skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillMetadata {
    /// `name`.
    pub name: SkillName,
    /// `description`, trimmed.
    pub description: String,
    /// Names of other frontmatter fields, in file order (preserved, ignored).
    pub extra_fields: Vec<String>,
}

/// A parsed `SKILL.md`, valid or not.
///
/// Holds whatever could be extracted plus every violation, so the effective
/// view can show an invalid skill's name and description alongside the
/// reasons it is invalid.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDoc {
    /// `name` as written, when it is a string.
    pub name: Option<String>,
    /// `description` as written (trimmed), when it is a string.
    pub description: Option<String>,
    /// Other frontmatter field names.
    pub extra_fields: Vec<String>,
    /// Every violation; empty means valid.
    pub violations: Vec<SpecViolation>,
}

/// Whether to enforce the name-equals-directory rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameCheck {
    /// Do not check (mapped directories in snapshots; projection renames).
    Skip,
    /// Check against the directory's own name (skills in agent directories).
    MatchDirectory,
}

impl SkillDoc {
    /// Parses `SKILL.md` text. Never fails; problems become violations.
    pub fn parse(text: &str) -> SkillDoc {
        let mut doc = SkillDoc::default();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
        if lines.next().map(str::trim) != Some("---") {
            doc.violations.push(SpecViolation::MissingFrontmatter);
            return doc;
        }
        let mut frontmatter = Vec::new();
        let mut closed = false;
        for line in lines {
            if line.trim() == "---" {
                closed = true;
                break;
            }
            frontmatter.push(line);
        }
        if !closed {
            doc.violations.push(SpecViolation::UnterminatedFrontmatter);
            return doc;
        }
        let yaml = frontmatter.join("\n");
        let docs = match YamlLoader::load_from_str(&yaml) {
            Ok(docs) => docs,
            Err(e) => {
                doc.violations.push(SpecViolation::InvalidYaml {
                    message: e.to_string(),
                });
                return doc;
            }
        };
        let empty = yaml_rust2::yaml::Hash::new();
        let map = match docs.first() {
            None | Some(Yaml::Null) => &empty,
            Some(Yaml::Hash(map)) => map,
            Some(_) => {
                doc.violations.push(SpecViolation::InvalidYaml {
                    message: "frontmatter is not a mapping".to_owned(),
                });
                return doc;
            }
        };

        let mut name = None;
        let mut description = None;
        for (key, value) in map {
            match key.as_str() {
                Some("name") => name = Some(value),
                Some("description") => description = Some(value),
                _ => doc.extra_fields.push(yaml_key_text(key)),
            }
        }

        match name {
            None => doc.violations.push(SpecViolation::NameMissing),
            Some(Yaml::Null) => doc.violations.push(SpecViolation::NameEmpty),
            Some(Yaml::String(value)) => {
                // Not trimmed: YAML already drops a plain scalar's blanks, so
                // any left over were quoted and are part of the name agents
                // see.
                doc.violations.extend(name_violations(value));
                doc.name = Some(value.clone());
            }
            Some(_) => doc.violations.push(SpecViolation::NameNotString),
        }

        match description {
            None => doc.violations.push(SpecViolation::DescriptionMissing),
            Some(Yaml::Null) => doc.violations.push(SpecViolation::DescriptionEmpty),
            Some(Yaml::String(value)) => {
                let value = value.trim();
                let len = value.chars().count();
                if len == 0 {
                    doc.violations.push(SpecViolation::DescriptionEmpty);
                } else if len > MAX_DESCRIPTION_LEN {
                    doc.violations
                        .push(SpecViolation::DescriptionTooLong { len });
                }
                doc.description = Some(value.to_owned());
            }
            Some(_) => doc.violations.push(SpecViolation::DescriptionNotString),
        }
        doc
    }

    /// True when there are no violations.
    pub fn is_valid(&self) -> bool {
        self.violations.is_empty()
    }

    /// The validated metadata, when valid.
    pub fn metadata(&self) -> Option<SkillMetadata> {
        if !self.is_valid() {
            return None;
        }
        Some(SkillMetadata {
            name: SkillName::new(self.name.as_deref()?).ok()?,
            description: self.description.clone()?,
            extra_fields: self.extra_fields.clone(),
        })
    }
}

/// Reads and parses `<dir>/SKILL.md` (following symlinks to read it).
///
/// A missing file yields [`SpecViolation::MissingFile`]; only unexpected
/// I/O failures are `Err`.
pub fn read_skill_dir(dir: &Path, check: NameCheck) -> Result<SkillDoc> {
    let path = dir.join(SKILL_FILE);
    let missing = || SkillDoc {
        violations: vec![SpecViolation::MissingFile],
        ..SkillDoc::default()
    };
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(e) if is_missing(&e) => return Ok(missing()),
        Err(e) => return Err(ProjectError::io(path, e)),
    };
    if !meta.is_file() {
        return Ok(missing());
    }
    if meta.len() > MAX_SKILL_FILE_BYTES {
        return Ok(SkillDoc {
            violations: vec![SpecViolation::FileTooLarge { size: meta.len() }],
            ..SkillDoc::default()
        });
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let file = fs::File::open(&path).map_err(|e| ProjectError::io(&path, e))?;
    file.take(MAX_SKILL_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ProjectError::io(&path, e))?;
    if bytes.len() as u64 > MAX_SKILL_FILE_BYTES {
        return Ok(SkillDoc {
            violations: vec![SpecViolation::FileTooLarge {
                size: bytes.len() as u64,
            }],
            ..SkillDoc::default()
        });
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(SkillDoc {
            violations: vec![SpecViolation::NotUtf8],
            ..SkillDoc::default()
        });
    };
    let mut doc = SkillDoc::parse(&text);
    if check == NameCheck::MatchDirectory
        && let (Some(name), Some(directory)) = (doc.name.as_deref(), dir.file_name())
    {
        let directory = directory.to_string_lossy();
        if name != directory {
            doc.violations.push(SpecViolation::NameDirectoryMismatch {
                name: name.to_owned(),
                directory: directory.into_owned(),
            });
        }
    }
    Ok(doc)
}

/// Validates a mapping: `dir` (slash-separated, relative) must stay inside
/// `root` lexically and after resolving symlinks, must contain no symlinks
/// at all, and must hold a valid `SKILL.md`.
///
/// Returns the metadata; any violation is [`crate::ProjectError::InvalidSkill`].
pub fn validate_mapping_dir(root: &Path, dir: &str) -> Result<SkillMetadata> {
    let escapes = || ProjectError::EscapesRoot {
        root: root.to_path_buf(),
        dir: dir.to_owned(),
    };
    let parts = lexical_parts(dir).ok_or_else(escapes)?;
    let mut joined = root.to_path_buf();
    for part in &parts {
        joined.push(part);
    }

    let real_root = fsutil::canonicalize(root).map_err(|e| ProjectError::io(root, e))?;
    // Every existing component below the root must stay inside it once
    // symlinks are resolved; the skill directory itself must exist.
    let real_dir = match fsutil::canonicalize(&joined) {
        Ok(real) => real,
        Err(e) if is_missing(&e) => return Err(ProjectError::MissingSkillFile { dir: joined }),
        Err(e) => return Err(ProjectError::io(joined, e)),
    };
    if !real_dir.starts_with(&real_root) {
        return Err(escapes());
    }
    if !real_dir.is_dir() {
        return Err(ProjectError::MissingSkillFile { dir: joined });
    }
    check_spelling(root, &parts)?;
    reject_symlinks(&joined)?;

    let doc = read_skill_dir(&joined, NameCheck::Skip)?;
    if doc.violations == [SpecViolation::MissingFile] {
        return Err(ProjectError::MissingSkillFile { dir: joined });
    }
    match doc.metadata() {
        Some(meta) => Ok(meta),
        None => Err(ProjectError::InvalidSkill {
            dir: joined,
            violations: doc.violations,
        }),
    }
}

/// Splits a slash-separated relative directory into normal components,
/// resolving `.` and `..` lexically. `None` if it is empty, absolute, or
/// escapes. A backslash is treated as a separator so that a Windows-style
/// path cannot smuggle `..` past the check. `Some(vec![])` is the root
/// itself (`"."`).
fn lexical_parts(dir: &str) -> Option<Vec<String>> {
    if dir.is_empty()
        || dir.starts_with('/')
        || dir.starts_with('\\')
        || Path::new(dir).is_absolute()
        || dir.contains(':')
        || dir.contains('\0')
    {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for part in dir.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other.to_owned()),
        }
    }
    Some(parts)
}

/// Fails with [`ProjectError::MappingSpelling`] unless every component of
/// `parts` below `root` exists on disk with exactly that spelling. A
/// case-insensitive (or normalization-insensitive) file system opens
/// `CRLF` for `crlf`, but the manifest would not resolve on a case-sensitive
/// one.
fn check_spelling(root: &Path, parts: &[String]) -> Result<()> {
    let mut current = root.to_path_buf();
    for part in parts {
        let entries = fs::read_dir(&current).map_err(|e| ProjectError::io(&current, e))?;
        let mut exact = false;
        let mut actual = None;
        for entry in entries {
            let name = entry
                .map_err(|e| ProjectError::io(&current, e))?
                .file_name();
            let name = name.to_string_lossy();
            if name == part.as_str() {
                exact = true;
                break;
            }
            if actual.is_none() && name.to_lowercase() == part.to_lowercase() {
                actual = Some(name.into_owned());
            }
        }
        current.push(part);
        if !exact {
            return Err(ProjectError::MappingSpelling {
                dir: current,
                written: part.clone(),
                actual,
            });
        }
    }
    Ok(())
}

/// Fails with [`ProjectError::SymlinkInSkill`] if `dir` or anything below
/// it is a symlink (or junction).
fn reject_symlinks(dir: &Path) -> Result<()> {
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).map_err(|e| ProjectError::io(&path, e))?;
        if fsutil::is_link(&meta) {
            return Err(ProjectError::SymlinkInSkill { path });
        }
        if meta.is_dir() {
            let entries = fs::read_dir(&path).map_err(|e| ProjectError::io(&path, e))?;
            for entry in entries {
                let entry = entry.map_err(|e| ProjectError::io(&path, e))?;
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

/// True for errors meaning "nothing there".
pub(crate) fn is_missing(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Every rule `value` breaks as a skill name.
fn name_violations(value: &str) -> Vec<SpecViolation> {
    let mut violations = Vec::new();
    let len = value.chars().count();
    if len == 0 {
        violations.push(SpecViolation::NameEmpty);
        return violations;
    }
    if len > MAX_NAME_LEN {
        violations.push(SpecViolation::NameTooLong { len });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        violations.push(SpecViolation::NameInvalidCharacters);
    }
    if value.starts_with('-') || value.ends_with('-') || value.contains("--") {
        violations.push(SpecViolation::NameHyphenPlacement);
    }
    violations
}

/// A display form of a YAML mapping key.
fn yaml_key_text(key: &Yaml) -> String {
    match key {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(i) => i.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Null => "~".to_owned(),
        other => format!("{other:?}"),
    }
}
