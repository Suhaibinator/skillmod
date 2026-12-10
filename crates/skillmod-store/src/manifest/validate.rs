//! Semantic validation of a manifest for its layer.
//!
//! Errors:
//! - `skillmod 1` missing or any other value (every layer; checked by the
//!   parser, since [`Manifest`] does not record the directive);
//! - `module` outside the repository layer;
//! - invalid repository identities, non-canonical versions, unacceptable Git
//!   sources (see [`crate::git::GitUrl`]);
//! - duplicate `repo` for one identity; duplicate `replace` for one repo;
//!   duplicate `map` of one `(repo, dir)`; duplicate `disable` of one name;
//! - a mapping whose directory is absolute, escapes the repository, or is
//!   otherwise not a [`super::SkillDir`];
//! - a mapping that references a repository not declared in the *same*
//!   manifest is **not** an error here (a local mapping may reference a
//!   committed declaration); the merged view checks it
//!   (see [`crate::layers::merge_declarations`]);
//! - an empty `replace` directory;
//! - a `disable` name that breaks the Agent Skills name rule.
//!
//! Warnings:
//! - `disable` in the user layer (it has nothing beneath it);
//! - a `repo` no mapping in the manifest references (allowed: declared
//!   repositories can be listed and downloaded before they are mapped).

use std::collections::HashMap;

use super::{Diagnostic, Diagnostics, Manifest, Position, Severity};
use crate::layers::Layer;

fn at(pos: &Option<Position>) -> String {
    match pos {
        Some(p) => p.to_string(),
        None => "an earlier entry".to_owned(),
    }
}

/// Validates `manifest` for its layer. Returns warnings on success and all
/// diagnostics (errors and warnings) on failure.
pub fn validate(manifest: &Manifest) -> Result<Vec<Diagnostic>, super::Diagnostics> {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut error = |pos: &Option<Position>, message: String| {
        diags.push(Diagnostic {
            severity: Severity::Error,
            pos: pos.clone(),
            message,
        })
    };

    if manifest.module.is_some() && manifest.layer != Layer::Repository {
        error(
            &None,
            format!(
                "module is only allowed in the committed skill.mod, not in the {} layer",
                manifest.layer
            ),
        );
    }

    let mut repos: HashMap<&str, &Option<Position>> = HashMap::new();
    for repo in &manifest.repos {
        if let Some(first) = repos.insert(repo.path.as_str(), &repo.pos) {
            error(
                &repo.pos,
                format!(
                    "duplicate repository {} (first declared at {})",
                    repo.path,
                    at(first)
                ),
            );
        }
    }

    let mut maps: HashMap<(&str, &str), &Option<Position>> = HashMap::new();
    for map in &manifest.maps {
        if let Some(first) = maps.insert((map.repo.as_str(), map.dir.as_str()), &map.pos) {
            error(
                &map.pos,
                format!(
                    "duplicate map of {} {:?} (first declared at {})",
                    map.repo,
                    map.dir.as_str(),
                    at(first)
                ),
            );
        }
    }

    let mut replaces: HashMap<&str, &Option<Position>> = HashMap::new();
    for replace in &manifest.replaces {
        if let Some(first) = replaces.insert(replace.repo.as_str(), &replace.pos) {
            error(
                &replace.pos,
                format!(
                    "duplicate replacement for {} (first declared at {})",
                    replace.repo,
                    at(first)
                ),
            );
        }
        if replace.local_dir.trim().is_empty() {
            error(
                &replace.pos,
                "local replacement directory cannot be empty".to_owned(),
            );
        } else if replace.local_dir.chars().any(|c| c.is_control()) {
            error(
                &replace.pos,
                "local replacement directory contains control characters".to_owned(),
            );
        }
    }

    let mut disables: HashMap<&str, &Option<Position>> = HashMap::new();
    for disable in &manifest.disables {
        if !is_valid_skill_name(&disable.name) {
            error(
                &disable.pos,
                format!(
                    "invalid skill name {:?} in disable: use 1-64 lowercase letters, digits, and single hyphens",
                    disable.name
                ),
            );
        }
        if let Some(first) = disables.insert(disable.name.as_str(), &disable.pos) {
            error(
                &disable.pos,
                format!(
                    "duplicate disable of {:?} (first declared at {})",
                    disable.name,
                    at(first)
                ),
            );
        }
    }

    // Warnings.
    if manifest.layer == Layer::User {
        for disable in &manifest.disables {
            diags.push(Diagnostic {
                severity: Severity::Warning,
                pos: disable.pos.clone(),
                message: format!(
                    "disable {} has no effect in the user layer, which has nothing beneath it",
                    disable.name
                ),
            });
        }
    }
    for repo in &manifest.repos {
        if !manifest.maps.iter().any(|m| m.repo == repo.path) {
            diags.push(Diagnostic {
                severity: Severity::Warning,
                pos: repo.pos.clone(),
                message: format!(
                    "repository {} is declared but no map in this file selects a skill from it",
                    repo.path
                ),
            });
        }
    }

    if diags.iter().any(|d| d.severity == Severity::Error) {
        Err(Diagnostics(diags))
    } else {
        Ok(diags)
    }
}

/// The Agent Skills `name` rule: 1–64 characters of `a-z`, `0-9`, `-`; no
/// leading, trailing, or consecutive hyphens.
///
/// Duplicated from `skillmod-project` on purpose: this crate must not depend
/// on it, and `disable <name>` must be syntax-checked at parse time.
pub fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}
