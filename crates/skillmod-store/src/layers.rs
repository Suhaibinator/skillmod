//! Layers and the repository + local merge.
//!
//! | Layer | Manifest | Checksums | Projected into |
//! |---|---|---|---|
//! | [`Layer::Repository`] | `<repo>/skill.mod` | `<repo>/skill.sum` | repository skill dirs |
//! | [`Layer::Local`] | `<repo>/skill.local.mod` | `<repo>/skill.local.sum` | repository skill dirs |
//! | [`Layer::User`] | `<config>/skill.mod` | `<config>/skill.sum` | user skill dirs |
//!
//! The repository and local layers merge into one *repository view*; the
//! local layer has higher priority. The user layer is never merged with
//! anything: it forms its own *user view*.
//!
//! Merging happens in two phases because mappings and disables are keyed by
//! skill **name**, and names live in `SKILL.md` inside snapshots:
//!
//! 1. [`merge_declarations`] merges `repo` (by identity) and `replace` (by
//!    repository) declarations and records which layer owns each, without
//!    touching the network. Mappings and disables pass through tagged with
//!    their layer.
//! 2. After the caller has fetched snapshots and read each mapping's
//!    `SKILL.md` name, [`merge_mappings`] merges mappings and disables by
//!    name: a local `map` re-enables a name (overriding a committed
//!    `disable`), and a local `disable` removes a committed mapping.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::manifest::{
    Diagnostic, Diagnostics, DisableDecl, Manifest, MapDecl, ReplaceDecl, RepoDecl, Severity,
};
use crate::repo_path::RepoPath;

/// One of the three manifest layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    /// Committed `skill.mod`.
    Repository,
    /// Uncommitted `skill.local.mod` (personal, per repository).
    Local,
    /// The per-user `skill.mod` in the config directory.
    User,
}

impl Layer {
    /// Manifest file name within its directory.
    pub fn manifest_file_name(self) -> &'static str {
        match self {
            Layer::Repository | Layer::User => "skill.mod",
            Layer::Local => "skill.local.mod",
        }
    }

    /// Checksum file name within its directory.
    pub fn sum_file_name(self) -> &'static str {
        match self {
            Layer::Repository | Layer::User => "skill.sum",
            Layer::Local => "skill.local.sum",
        }
    }

    /// True for the two layers that live inside a repository.
    pub fn is_repository_scoped(self) -> bool {
        matches!(self, Layer::Repository | Layer::Local)
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Layer::Repository => "repository",
            Layer::Local => "local",
            Layer::User => "user",
        })
    }
}

/// Manifest and checksum file locations for one layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerFiles {
    /// The layer.
    pub layer: Layer,
    /// Manifest path.
    pub manifest: PathBuf,
    /// Checksum path.
    pub sum: PathBuf,
}

impl LayerFiles {
    /// Files of a repository-scoped layer rooted at `repo_root`.
    pub fn in_repository(layer: Layer, repo_root: &Path) -> Self {
        LayerFiles {
            layer,
            manifest: repo_root.join(layer.manifest_file_name()),
            sum: repo_root.join(layer.sum_file_name()),
        }
    }

    /// Files of the user layer in `config_dir`.
    pub fn user(config_dir: &Path) -> Self {
        LayerFiles {
            layer: Layer::User,
            manifest: config_dir.join(Layer::User.manifest_file_name()),
            sum: config_dir.join(Layer::User.sum_file_name()),
        }
    }

    /// The directory that relative `replace` paths resolve against.
    pub fn base_dir(&self) -> &Path {
        self.manifest.parent().unwrap_or(Path::new("."))
    }
}

/// A `replace` after merging, with its directory resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedReplace {
    /// The directive.
    pub decl: ReplaceDecl,
    /// Layer that supplied it.
    pub layer: Layer,
    /// Absolute working-tree directory.
    pub dir: PathBuf,
}

/// A `repo` after merging.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedRepo {
    /// The effective declaration.
    pub decl: RepoDecl,
    /// The layer that supplied it; only that layer's sum file may
    /// authenticate it.
    pub owner: Layer,
    /// The effective replacement, if any. Replacements bypass the cache
    /// and checksums.
    pub replace: Option<MergedReplace>,
}

/// A `map` tagged with its layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayeredMap {
    /// The directive.
    pub decl: MapDecl,
    /// Layer that supplied it.
    pub layer: Layer,
}

/// A `disable` tagged with its layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayeredDisable {
    /// The directive.
    pub decl: DisableDecl,
    /// Layer that supplied it.
    pub layer: Layer,
}

/// Result of phase 1.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedDeclarations {
    /// Effective repositories by identity.
    pub repos: BTreeMap<RepoPath, MergedRepo>,
    /// Every mapping from every merged layer, lowest layer first.
    pub maps: Vec<LayeredMap>,
    /// Every disable from every merged layer, lowest layer first.
    pub disables: Vec<LayeredDisable>,
}

/// Phase 1 for the repository view. `None` means the layer's file is
/// absent. `repo_root` resolves relative replacement paths.
///
/// Fails if a mapping references a repository no merged layer declares.
pub fn merge_declarations(
    repository: Option<&Manifest>,
    local: Option<&Manifest>,
    repo_root: &Path,
) -> Result<MergedDeclarations> {
    let layers: Vec<(Layer, &Manifest)> = [(Layer::Repository, repository), (Layer::Local, local)]
        .into_iter()
        .filter_map(|(layer, manifest)| manifest.map(|m| (layer, m)))
        .collect();
    merge_layers(&layers, repo_root)
}

/// Merges `layers` (lowest priority first); every layer's relative
/// replacement paths resolve against `base_dir`.
fn merge_layers(layers: &[(Layer, &Manifest)], base_dir: &Path) -> Result<MergedDeclarations> {
    let mut merged = MergedDeclarations::default();
    let mut replaces: BTreeMap<RepoPath, MergedReplace> = BTreeMap::new();
    for (layer, manifest) in layers {
        for decl in &manifest.repos {
            merged.repos.insert(
                decl.path.clone(),
                MergedRepo {
                    decl: decl.clone(),
                    owner: *layer,
                    replace: None,
                },
            );
        }
        for decl in &manifest.replaces {
            replaces.insert(
                decl.repo.clone(),
                MergedReplace {
                    decl: decl.clone(),
                    layer: *layer,
                    dir: resolve_replacement_dir(decl, base_dir),
                },
            );
        }
        merged
            .maps
            .extend(manifest.maps.iter().map(|decl| LayeredMap {
                decl: decl.clone(),
                layer: *layer,
            }));
        merged
            .disables
            .extend(manifest.disables.iter().map(|decl| LayeredDisable {
                decl: decl.clone(),
                layer: *layer,
            }));
    }

    let mut errors = Vec::new();
    for (repo, replace) in replaces {
        match merged.repos.get_mut(&repo) {
            Some(target) => target.replace = Some(replace),
            None => errors.push(Diagnostic {
                severity: Severity::Error,
                pos: replace.decl.pos.clone(),
                message: format!(
                    "replace names repository {repo}, which no {} declares; add a repo line for it",
                    layer_scope(replace.layer)
                ),
            }),
        }
    }
    for map in &merged.maps {
        if !merged.repos.contains_key(&map.decl.repo) {
            errors.push(Diagnostic {
                severity: Severity::Error,
                pos: map.decl.pos.clone(),
                message: format!(
                    "map {} {:?} references repository {}, which no {} declares; add a repo line for it",
                    map.decl.repo,
                    map.decl.dir.as_str(),
                    map.decl.repo,
                    layer_scope(map.layer)
                ),
            });
        }
    }
    if !errors.is_empty() {
        errors.sort_by(|a, b| a.pos.cmp(&b.pos));
        return Err(StoreError::Manifest(Diagnostics(errors)));
    }
    Ok(merged)
}

fn layer_scope(layer: Layer) -> &'static str {
    match layer {
        Layer::Repository | Layer::Local => "skill.mod or skill.local.mod",
        Layer::User => "user skill.mod",
    }
}

/// Phase 1 for the user view (a single layer; nothing is merged).
pub fn user_declarations(user: &Manifest, config_dir: &Path) -> Result<MergedDeclarations> {
    merge_layers(&[(Layer::User, user)], config_dir)
}

/// A mapping whose `SKILL.md` name the caller has read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedMap {
    /// The `name` from the mapped directory's `SKILL.md`.
    pub name: String,
    /// The mapping.
    pub map: LayeredMap,
}

/// Why a name is not active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suppressed {
    /// The mapping that would otherwise be active.
    pub map: LayeredMap,
    /// The `disable` that suppresses it.
    pub by: LayeredDisable,
}

/// Two mappings in the *same* layer resolve to the same name. This is an
/// error that names both sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameCollision {
    /// The shared name.
    pub name: String,
    /// The first mapping.
    pub first: LayeredMap,
    /// The second mapping.
    pub second: LayeredMap,
}

/// Result of phase 2.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedMappings {
    /// Effective mappings by name.
    pub active: BTreeMap<String, LayeredMap>,
    /// Mappings overridden by a higher layer's mapping of the same name
    /// (e.g. a local mapping replacing a committed one).
    pub overridden: Vec<(LayeredMap, LayeredMap)>,
    /// Mappings suppressed by a `disable`.
    pub suppressed: Vec<Suppressed>,
    /// Disables that matched nothing (inert; reported as warnings).
    pub unused_disables: Vec<LayeredDisable>,
    /// Same-layer name collisions. Callers must treat a non-empty list as an
    /// error.
    pub collisions: Vec<NameCollision>,
    /// A layer that both maps and disables the same name. `map` is the
    /// mapping (which stays active: a `disable` only affects lower layers)
    /// and `by` the contradicting `disable`. Callers must treat a non-empty
    /// list as an error, like [`MergedMappings::collisions`].
    pub contradictions: Vec<Suppressed>,
}

/// Phase 2: merges named mappings and disables by name, higher layer
/// winning (see module docs).
pub fn merge_mappings(named: &[NamedMap], disables: &[LayeredDisable]) -> MergedMappings {
    let mut out = MergedMappings::default();

    // Group mappings by name, preserving input order (lowest layer first).
    let mut by_name: BTreeMap<&str, Vec<&LayeredMap>> = BTreeMap::new();
    for item in named {
        by_name
            .entry(item.name.as_str())
            .or_default()
            .push(&item.map);
    }
    let mut used_disables = vec![false; disables.len()];

    for (name, maps) in &by_name {
        // Same-layer collisions: every extra mapping in a layer collides with
        // the first one of that layer.
        let mut first_in_layer: BTreeMap<Layer, &LayeredMap> = BTreeMap::new();
        let mut representatives: Vec<&LayeredMap> = Vec::new();
        for map in maps {
            match first_in_layer.get(&map.layer) {
                Some(first) => out.collisions.push(NameCollision {
                    name: (*name).to_owned(),
                    first: (*first).clone(),
                    second: (*map).clone(),
                }),
                None => {
                    first_in_layer.insert(map.layer, map);
                    representatives.push(map);
                }
            }
        }
        // The candidate is the highest layer's mapping.
        representatives.sort_by_key(|m| m.layer);
        let candidate = *representatives.last().expect("at least one mapping");
        for lower in &representatives[..representatives.len() - 1] {
            out.overridden.push(((*lower).clone(), candidate.clone()));
        }

        // Disables of this name.
        let matching: Vec<usize> = disables
            .iter()
            .enumerate()
            .filter(|(_, d)| d.decl.name == *name)
            .map(|(i, _)| i)
            .collect();
        for &i in &matching {
            if first_in_layer.contains_key(&disables[i].layer) {
                out.contradictions.push(Suppressed {
                    map: first_in_layer[&disables[i].layer].clone(),
                    by: disables[i].clone(),
                });
                used_disables[i] = true;
            }
        }
        // The highest disable strictly above the candidate suppresses it.
        let suppressor = matching
            .iter()
            .copied()
            .filter(|&i| disables[i].layer > candidate.layer)
            .max_by_key(|&i| disables[i].layer);
        match suppressor {
            Some(i) => {
                used_disables[i] = true;
                out.suppressed.push(Suppressed {
                    map: candidate.clone(),
                    by: disables[i].clone(),
                });
            }
            None => {
                out.active.insert((*name).to_owned(), candidate.clone());
            }
        }
    }

    out.unused_disables = disables
        .iter()
        .zip(used_disables)
        .filter(|(_, used)| !used)
        .map(|(d, _)| d.clone())
        .collect();
    out
}

/// Resolves a `replace` directory against the directory of the manifest
/// that declared it. The result is absolute and lexically cleaned; the
/// directory need not exist.
pub fn resolve_replacement_dir(decl: &ReplaceDecl, base_dir: &Path) -> PathBuf {
    let dir = Path::new(&decl.local_dir);
    if dir.is_absolute() {
        crate::fsutil::absolute_clean(dir)
    } else {
        // `join` also handles rooted-but-driveless paths on Windows.
        crate::fsutil::absolute_clean(&base_dir.join(dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::GitUrl;
    use crate::manifest::SkillDir;
    use crate::version::Version;

    fn repo_decl(path: &str, version: &str) -> RepoDecl {
        RepoDecl {
            path: RepoPath::new(path).unwrap(),
            version: Version::parse(version).unwrap(),
            source: GitUrl::parse(&format!("https://{path}.git")).unwrap(),
            pos: None,
        }
    }

    fn map_decl(repo: &str, dir: &str) -> MapDecl {
        MapDecl {
            repo: RepoPath::new(repo).unwrap(),
            dir: SkillDir::new(dir).unwrap(),
            pos: None,
        }
    }

    fn manifest(layer: Layer, repos: &[(&str, &str)], maps: &[(&str, &str)]) -> Manifest {
        let mut m = Manifest::new(layer);
        m.repos = repos.iter().map(|(p, v)| repo_decl(p, v)).collect();
        m.maps = maps.iter().map(|(r, d)| map_decl(r, d)).collect();
        m
    }

    fn named(name: &str, layer: Layer, repo: &str, dir: &str) -> NamedMap {
        NamedMap {
            name: name.to_owned(),
            map: LayeredMap {
                decl: map_decl(repo, dir),
                layer,
            },
        }
    }

    fn disable(name: &str, layer: Layer) -> LayeredDisable {
        LayeredDisable {
            decl: DisableDecl {
                name: name.to_owned(),
                pos: None,
            },
            layer,
        }
    }

    const TOOLS: &str = "github.com/acme/tools";

    #[test]
    fn local_declaration_overrides_and_owns_checksum() {
        let committed = manifest(Layer::Repository, &[(TOOLS, "v1.2.0")], &[(TOOLS, "team")]);
        let local = manifest(Layer::Local, &[(TOOLS, "v1.3.0")], &[(TOOLS, "mine")]);
        let merged =
            merge_declarations(Some(&committed), Some(&local), Path::new("/repo")).unwrap();
        let repo = &merged.repos[&RepoPath::new(TOOLS).unwrap()];
        assert_eq!(repo.decl.version.as_str(), "v1.3.0");
        assert_eq!(repo.owner, Layer::Local);
        assert_eq!(merged.maps.len(), 2);
        assert_eq!(merged.maps[0].layer, Layer::Repository);
        assert_eq!(merged.maps[1].layer, Layer::Local);

        let merged = merge_declarations(Some(&committed), None, Path::new("/repo")).unwrap();
        assert_eq!(
            merged.repos[&RepoPath::new(TOOLS).unwrap()].owner,
            Layer::Repository
        );
    }

    #[test]
    fn local_map_may_use_committed_declaration() {
        let committed = manifest(Layer::Repository, &[(TOOLS, "v1.2.0")], &[]);
        let local = manifest(Layer::Local, &[], &[(TOOLS, "skills/review")]);
        let merged =
            merge_declarations(Some(&committed), Some(&local), Path::new("/repo")).unwrap();
        assert_eq!(merged.maps.len(), 1);
    }

    #[test]
    fn undeclared_references_are_errors() {
        let local = manifest(Layer::Local, &[], &[("github.com/acme/missing", "x")]);
        let err = merge_declarations(None, Some(&local), Path::new("/repo")).unwrap_err();
        assert!(err.to_string().contains("github.com/acme/missing"), "{err}");

        let mut local = Manifest::new(Layer::Local);
        local.replaces.push(ReplaceDecl {
            repo: RepoPath::new(TOOLS).unwrap(),
            local_dir: "../tools".to_owned(),
            pos: None,
        });
        let err = merge_declarations(None, Some(&local), Path::new("/repo")).unwrap_err();
        assert!(matches!(err, StoreError::Manifest(_)), "{err}");
    }

    #[test]
    fn replacements_merge_by_repository_and_resolve_paths() {
        let mut committed = manifest(Layer::Repository, &[(TOOLS, "v1.2.0")], &[]);
        committed.replaces.push(ReplaceDecl {
            repo: RepoPath::new(TOOLS).unwrap(),
            local_dir: "../team-tools".to_owned(),
            pos: None,
        });
        let mut local = Manifest::new(Layer::Local);
        local.replaces.push(ReplaceDecl {
            repo: RepoPath::new(TOOLS).unwrap(),
            local_dir: "../my tools".to_owned(),
            pos: None,
        });
        let root = std::env::temp_dir().join("repo");
        let merged = merge_declarations(Some(&committed), Some(&local), &root).unwrap();
        let replace = merged.repos[&RepoPath::new(TOOLS).unwrap()]
            .replace
            .as_ref()
            .unwrap();
        assert_eq!(replace.layer, Layer::Local);
        assert_eq!(
            replace.dir,
            crate::fsutil::clean_path(&std::env::temp_dir().join("my tools"))
        );
        assert!(replace.dir.is_absolute());
    }

    #[test]
    fn user_layer_stands_alone() {
        let mut user = manifest(Layer::User, &[(TOOLS, "v1.0.0")], &[(TOOLS, "notes")]);
        user.replaces.push(ReplaceDecl {
            repo: RepoPath::new(TOOLS).unwrap(),
            local_dir: "work/tools".to_owned(),
            pos: None,
        });
        let config = std::env::temp_dir().join("config");
        let merged = user_declarations(&user, &config).unwrap();
        let repo = &merged.repos[&RepoPath::new(TOOLS).unwrap()];
        assert_eq!(repo.owner, Layer::User);
        assert_eq!(
            repo.replace.as_ref().unwrap().dir,
            config.join("work").join("tools")
        );
        assert_eq!(merged.maps[0].layer, Layer::User);
    }

    #[test]
    fn local_map_overrides_committed_map_of_same_name() {
        let named = [
            named("review", Layer::Repository, TOOLS, "team"),
            named("review", Layer::Local, TOOLS, "mine"),
        ];
        let merged = merge_mappings(&named, &[]);
        assert_eq!(merged.active["review"].decl.dir.as_str(), "mine");
        assert_eq!(merged.overridden.len(), 1);
        assert_eq!(merged.overridden[0].0.decl.dir.as_str(), "team");
        assert!(merged.collisions.is_empty() && merged.contradictions.is_empty());
    }

    #[test]
    fn local_disable_removes_committed_mapping() {
        let named = [named("review", Layer::Repository, TOOLS, "team")];
        let merged = merge_mappings(&named, &[disable("review", Layer::Local)]);
        assert!(merged.active.is_empty());
        assert_eq!(merged.suppressed.len(), 1);
        assert_eq!(merged.suppressed[0].by.layer, Layer::Local);
        assert!(merged.unused_disables.is_empty());
    }

    #[test]
    fn local_map_re_enables_committed_disable() {
        let named = [named("notes", Layer::Local, TOOLS, "notes")];
        let merged = merge_mappings(&named, &[disable("notes", Layer::Repository)]);
        assert_eq!(merged.active["notes"].layer, Layer::Local);
        assert!(merged.suppressed.is_empty());
        // The committed disable suppressed nothing.
        assert_eq!(merged.unused_disables.len(), 1);
    }

    #[test]
    fn same_layer_collision_is_reported() {
        let named = [
            named("review", Layer::Repository, TOOLS, "a"),
            named("review", Layer::Repository, "github.com/acme/other", "b"),
        ];
        let merged = merge_mappings(&named, &[]);
        assert_eq!(merged.collisions.len(), 1);
        assert_eq!(merged.collisions[0].first.decl.dir.as_str(), "a");
        assert_eq!(merged.collisions[0].second.decl.dir.as_str(), "b");
        assert_eq!(merged.active["review"].decl.dir.as_str(), "a");
    }

    #[test]
    fn map_and_disable_in_one_layer_is_a_contradiction() {
        let named = [named("review", Layer::Local, TOOLS, "a")];
        let merged = merge_mappings(&named, &[disable("review", Layer::Local)]);
        assert_eq!(merged.contradictions.len(), 1);
        assert!(merged.active.contains_key("review"));
        assert!(merged.unused_disables.is_empty());
    }

    #[test]
    fn unused_disables_are_reported() {
        let named = [named("review", Layer::Repository, TOOLS, "a")];
        let merged = merge_mappings(
            &named,
            &[
                disable("missing", Layer::Local),
                disable("other", Layer::Repository),
            ],
        );
        assert_eq!(merged.active.len(), 1);
        let unused: Vec<_> = merged
            .unused_disables
            .iter()
            .map(|d| d.decl.name.as_str())
            .collect();
        assert_eq!(unused, ["missing", "other"]);
    }

    #[test]
    fn layer_file_names() {
        let files = LayerFiles::in_repository(Layer::Local, Path::new("/repo"));
        assert_eq!(files.manifest, Path::new("/repo/skill.local.mod"));
        assert_eq!(files.sum, Path::new("/repo/skill.local.sum"));
        assert_eq!(files.base_dir(), Path::new("/repo"));
        let user = LayerFiles::user(Path::new("/config"));
        assert_eq!(user.manifest, Path::new("/config/skill.mod"));
        assert_eq!(user.sum, Path::new("/config/skill.sum"));
        assert!(Layer::Local.is_repository_scoped());
        assert!(!Layer::User.is_repository_scoped());
        assert_eq!(Layer::Local.to_string(), "local");
    }
}
