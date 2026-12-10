//! The effective view enriched with the actions the app offers.
//!
//! The desktop app's primary screen for a repository is the effective view
//! for a selected agent, and every management action starts from there.
//! [`RepoView`] pairs the project-layer [`EffectiveView`] with, for each
//! entry, the actions that apply to it ([`EntryAction`]). Each action names
//! the [`crate::Workspace`] operation that performs it; the UI dispatches
//! it with a [`crate::Preconditions`] built from the snapshot it showed.

use std::path::PathBuf;

use serde::Serialize;
use skillmod_project::AgentId;
use skillmod_project::view::{EffectiveView, EntryId};
use skillmod_store::{Layer, RepoPath, Version};

use crate::status::SyncStatus;

/// One thing the user can do to an entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum EntryAction {
    /// Pick another version of the entry's repository
    /// ([`crate::Workspace::versions`], then [`crate::Workspace::get`]).
    ChangeVersion {
        /// Repository.
        repo: RepoPath,
        /// Layer owning the declaration.
        layer: Layer,
        /// Current version.
        current: Version,
    },
    /// Show what changes between the current and another version
    /// ([`crate::Workspace::diff`]).
    ShowDiff {
        /// Repository.
        repo: RepoPath,
        /// Current version.
        from: Version,
    },
    /// Move the mapping between the committed and local layers
    /// ([`crate::Workspace::move_skill`]).
    MoveToLayer {
        /// Skill name.
        name: String,
        /// Current layer.
        from: Layer,
        /// Target layer.
        to: Layer,
    },
    /// Disable a committed skill for oneself (`disable` in the local layer,
    /// [`crate::Workspace::disable`]).
    DisableForMe {
        /// Skill name.
        name: String,
    },
    /// Remove a `disable` ([`crate::Workspace::enable`]).
    Enable {
        /// Skill name.
        name: String,
        /// Layer holding the disable.
        layer: Layer,
    },
    /// Remove the mapping ([`crate::Workspace::unmap`]).
    Remove {
        /// Skill name.
        name: String,
        /// Layer holding the mapping.
        layer: Layer,
    },
    /// Bring an unmanaged skill under a manifest
    /// ([`crate::Workspace::adopt`]).
    Adopt {
        /// The unmanaged skill directory.
        path: PathBuf,
    },
    /// Re-create links (broken or pending managed links;
    /// [`crate::Workspace::sync`]).
    Resync,
    /// Point the repository at a local working tree, or stop doing so
    /// ([`crate::Workspace::replace`] / [`crate::Workspace::unreplace`]).
    EditReplacement {
        /// Repository.
        repo: RepoPath,
        /// Layer of the existing replacement, if any.
        current: Option<Layer>,
    },
    /// Open the skill's directory or `SKILL.md` in the OS (UI-only).
    Reveal {
        /// Path to reveal.
        path: PathBuf,
    },
}

/// Actions for one entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EntryActions {
    /// The entry.
    pub entry: EntryId,
    /// Applicable actions, most relevant first (the first is the suggested
    /// fix for entries that are not active).
    pub actions: Vec<EntryAction>,
}

/// The effective view for one agent, with actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepoView {
    /// The view.
    pub view: EffectiveView,
    /// Actions per entry (entries with no actions are omitted).
    pub actions: Vec<EntryActions>,
}

/// How one agent resolves a user/repository name clash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClashOutcome {
    /// The user skill wins.
    UserWins,
    /// The repository (or local) skill wins.
    RepositoryWins,
    /// The agent loads both.
    BothLoaded,
    /// Depends on the agent's surface.
    VariesBySurface,
    /// Not known.
    Unknown,
}

/// A user-layer skill and a repository-view skill share a name. Skillmod
/// reports it and how each enabled agent resolves it; it does not resolve
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UserRepoClash {
    /// The shared name.
    pub name: String,
    /// The repository-view skill's layer (repository or local).
    pub repository_layer: Layer,
    /// Per enabled agent.
    pub resolutions: Vec<(AgentId, ClashOutcome)>,
}

/// Result of [`crate::Workspace::view`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ViewOutcome {
    /// One view per requested agent, in table order.
    pub views: Vec<RepoView>,
    /// User/repository clashes across the requested agents.
    pub clashes: Vec<UserRepoClash>,
    /// Sync status at the time of the view.
    pub sync_status: SyncStatus,
}
