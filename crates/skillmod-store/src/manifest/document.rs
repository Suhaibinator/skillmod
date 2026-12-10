//! Reading and writing manifest files with optimistic concurrency.
//!
//! Every read returns a [`Revision`] (a digest of the exact bytes, or
//! [`Revision::absent`] for a missing file). Every write names the revision
//! the caller based its edit on and is refused with
//! [`crate::StoreError::Conflict`] if the file changed since. This is how both the
//! CLI and the desktop app guarantee they never overwrite an external edit.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::format::MapNames;
use super::{Diagnostic, Diagnostics, MAX_MANIFEST_BYTES, Manifest, Position, Severity};
use crate::error::{Result, StoreError};
use crate::layers::Layer;

/// Identifies the exact contents of a file at the time it was read.
///
/// `"absent"` for a file that does not exist, otherwise `"sha256:<hex>"` of
/// the raw bytes. Revisions are compared for equality only.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Revision(pub String);

impl Revision {
    /// The revision of a missing file.
    pub fn absent() -> Self {
        Revision("absent".to_owned())
    }

    /// The revision of `bytes`.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Revision(crate::hash::sha256_tagged(bytes))
    }

    /// Reads the current revision of `path` without parsing it.
    pub fn of_file(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Revision::of_bytes(&bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Revision::absent()),
            Err(e) => Err(StoreError::io(path, e)),
        }
    }

    /// True for [`Revision::absent`].
    pub fn is_absent(&self) -> bool {
        self.0 == "absent"
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A manifest file as read from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestDocument {
    /// Which layer the file is.
    pub layer: Layer,
    /// Absolute path of the file.
    pub path: PathBuf,
    /// Revision of the bytes that were read.
    pub revision: Revision,
    /// The raw text (`None` when absent). Kept so edits can be undone
    /// byte-for-byte.
    pub text: Option<String>,
    /// The parsed manifest, or the diagnostics that prevented parsing.
    /// `Ok(None)` when the file is absent.
    pub parsed: std::result::Result<Option<Manifest>, Diagnostics>,
    /// Non-fatal diagnostics from a successful parse.
    pub warnings: Vec<Diagnostic>,
}

impl ManifestDocument {
    /// True if the file exists.
    pub fn exists(&self) -> bool {
        !self.revision.is_absent()
    }

    /// The parsed manifest, or a fresh empty one for an absent file.
    /// Returns [`crate::StoreError::Manifest`] when the file failed to parse.
    pub fn manifest_or_empty(&self) -> Result<Manifest> {
        match &self.parsed {
            Ok(Some(manifest)) => Ok(manifest.clone()),
            Ok(None) => Ok(Manifest::new(self.layer)),
            Err(diagnostics) => Err(StoreError::Manifest(diagnostics.clone())),
        }
    }
}

/// Reads and parses `path` as a manifest for `layer`.
///
/// A missing file is not an error (`revision` is absent). A file that fails
/// to parse is not an `Err` either: the diagnostics are returned in
/// [`ManifestDocument::parsed`] so a GUI can display them next to the file.
/// `Err` is reserved for I/O failures and files over
/// [`super::MAX_MANIFEST_BYTES`].
pub fn read_manifest(layer: Layer, path: &Path) -> Result<ManifestDocument> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ManifestDocument {
                layer,
                path: path.to_path_buf(),
                revision: Revision::absent(),
                text: None,
                parsed: Ok(None),
                warnings: Vec::new(),
            });
        }
        Err(e) => return Err(StoreError::io(path, e)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| StoreError::io(path, e))?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(StoreError::Manifest(Diagnostics(vec![Diagnostic {
            severity: Severity::Error,
            pos: Some(Position {
                file: Some(path.to_path_buf()),
                line: 1,
                column: 1,
            }),
            message: format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
        }])));
    }
    let revision = Revision::of_bytes(&bytes);
    let (text, parsed, warnings) = match String::from_utf8(bytes) {
        Ok(text) => match Manifest::parse(layer, Some(path), &text) {
            Ok(parsed) => (text, Ok(Some(parsed.manifest)), parsed.warnings),
            Err(diagnostics) => (text, Err(diagnostics), Vec::new()),
        },
        Err(err) => {
            let text = String::from_utf8_lossy(err.as_bytes()).into_owned();
            let diagnostics = Diagnostics(vec![Diagnostic {
                severity: Severity::Error,
                pos: Some(Position {
                    file: Some(path.to_path_buf()),
                    line: 1,
                    column: 1,
                }),
                message: "manifest is not valid UTF-8".to_owned(),
            }]);
            (text, Err(diagnostics), Vec::new())
        }
    };
    Ok(ManifestDocument {
        layer,
        path: path.to_path_buf(),
        revision,
        text: Some(text),
        parsed,
        warnings,
    })
}

fn check_revision(path: &Path, expected: &Revision) -> Result<()> {
    let actual = Revision::of_file(path)?;
    if &actual != expected {
        return Err(StoreError::Conflict {
            path: path.to_path_buf(),
            expected: expected.clone(),
            actual,
        });
    }
    Ok(())
}

/// Validates `manifest`, formats it canonically, and atomically replaces
/// `path` (temp file + fsync + rename, preserving permissions; parent
/// directories are created).
///
/// With `names` covering every mapping, mappings are written in skill-name
/// order ([`Manifest::format_with_names`]); otherwise in `(repo, dir)` order
/// ([`Manifest::format`]).
///
/// Refuses with [`crate::StoreError::Conflict`] if the on-disk revision is not
/// `expected`. Returns the new revision.
pub fn write_manifest(
    path: &Path,
    manifest: &Manifest,
    names: Option<&MapNames>,
    expected: &Revision,
) -> Result<Revision> {
    if let Err(diagnostics) = super::validate::validate(manifest) {
        return Err(StoreError::Manifest(diagnostics));
    }
    let text = match names {
        Some(names) => manifest.format_with_names(names),
        None => manifest.format(),
    };
    // Never write something this crate cannot read back.
    if let Err(diagnostics) = Manifest::parse(manifest.layer, Some(path), &text) {
        return Err(StoreError::Manifest(diagnostics));
    }
    check_revision(path, expected)?;
    crate::fsutil::atomic_write(path, text.as_bytes())?;
    Ok(Revision::of_bytes(text.as_bytes()))
}

/// Atomically replaces `path` with `bytes`, or deletes it when `bytes` is
/// `None`, if and only if its current revision is `expected`.
///
/// Used to undo an edit by restoring the exact previous bytes.
pub fn write_raw_if_unchanged(
    path: &Path,
    bytes: Option<&[u8]>,
    expected: &Revision,
) -> Result<Revision> {
    check_revision(path, expected)?;
    match bytes {
        Some(bytes) => {
            crate::fsutil::atomic_write(path, bytes)?;
            Ok(Revision::of_bytes(bytes))
        }
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(Revision::absent()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Revision::absent()),
            Err(e) => Err(StoreError::io(path, e)),
        },
    }
}
