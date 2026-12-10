//! Operations, one module per command group. Each module defines its
//! request and outcome types and an `impl Workspace` block.
//!
//! | CLI command | Method | Module |
//! |---|---|---|
//! | `init` | [`crate::Skillmod::init`] | `skillmod` |
//! | `get` | [`crate::Workspace::get`] | [`get`] |
//! | `map`, `map --remove` | [`crate::Workspace::map`], [`crate::Workspace::unmap`] | [`map`] |
//! | `disable` | [`crate::Workspace::disable`], [`crate::Workspace::enable`] | [`disable`] |
//! | `sync`, `download` | [`crate::Workspace::sync`], [`crate::Workspace::download`] | [`sync`] |
//! | `update` | [`crate::Workspace::update`] | [`update`] |
//! | `replace`, `replace --remove` | [`crate::Workspace::replace`], [`crate::Workspace::unreplace`] | [`replace`] |
//! | `list` | [`crate::Workspace::list`] | [`list`] |
//! | `skills` | [`crate::Workspace::skills`] | [`skills`] |
//! | `view` | [`crate::Workspace::view`] | [`view`] |
//! | `diff` | [`crate::Workspace::diff`] | [`diff`] |
//! | `verify` | [`crate::Workspace::verify`] | [`verify`] |
//! | `tidy` | [`crate::Workspace::tidy`] | [`tidy`] |
//! | `agents` | [`crate::Skillmod::agents`] | `skillmod` |
//! | `hooks install/remove` | [`crate::Workspace::hooks`] | [`hooks`] |
//! | `hooks status` | [`crate::Workspace::hooks_status`] | [`hooks`] |
//! | `cache gc` | [`crate::Skillmod::cache_gc`] | `skillmod` |
//! | `env` | [`crate::Skillmod::env`] | `skillmod` |
//!
//! Desktop-app-only actions:
//!
//! | Action | Method | Module |
//! |---|---|---|
//! | list versions for a picker | [`crate::Workspace::versions`] | [`skills`] |
//! | search versions, other tags | [`crate::Workspace::version_catalog`] | [`skills`] |
//! | pin a specific commit | [`crate::Workspace::resolve_commit`] | [`skills`] |
//! | change a repository's Git URL | [`crate::Workspace::change_url`] (also `get` with a new `--git` and the same version) | [`source`] |
//! | preview as a teammate | [`crate::Workspace::teammate_preview`] | [`preview`] |
//! | list sources missing a checksum | [`crate::Workspace::untrusted_sources`] | [`trust`] |
//! | trust one source's checksum | [`crate::Workspace::trust`] | [`trust`] |
//! | hooks state for a toggle | [`crate::Workspace::hooks_status`] | [`hooks`] |
//! | move a skill between committed and local | [`crate::Workspace::move_skill`] | [`layers`] |
//! | adopt an unmanaged skill | [`crate::Workspace::adopt`] | [`adopt`] |
//! | undo an edit | [`crate::Workspace::undo`] | `workspace` |
//!
//! Every mutating operation validates the *resulting* manifests (and, where
//! names are involved, the resulting merged view) before writing anything,
//! writes manifests atomically under [`crate::Preconditions`], and returns
//! an [`crate::EditBatch`]. Mutations never sync implicitly: front ends call
//! [`crate::Workspace::sync`] afterwards (the app does so automatically).

pub mod adopt;
pub mod diff;
pub mod disable;
pub mod get;
pub mod hooks;
pub mod layers;
pub mod list;
pub mod map;
pub mod preview;
pub mod replace;
pub mod skills;
pub mod source;
pub mod sync;
pub mod tidy;
pub mod trust;
pub mod update;
pub mod verify;
pub mod view;

use serde::Serialize;
use skillmod_store::manifest::SkillDir;
use skillmod_store::{Layer, RepoPath};

/// A mapping with its resolved skill name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MappedSkill {
    /// `SKILL.md` name.
    pub name: String,
    /// Repository.
    pub repo: RepoPath,
    /// Directory in the repository.
    pub dir: SkillDir,
    /// Layer holding the mapping.
    pub layer: Layer,
}
