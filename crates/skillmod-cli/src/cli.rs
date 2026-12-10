//! Command-line grammar (clap). Mirrors the command list in
//! `docs/design.md`, plus `hooks status` (not yet in that list); parsing of the few non-flag shapes
//! (`<repo>@<query>`, `replace <repo> => local <dir>`) is done in
//! [`crate::commands`] with the core crate's parsers.

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

/// Treat Agent Skills like dependencies.
#[derive(Debug, Parser)]
#[command(name = "skillmod", version, about = "Treat Agent Skills like dependencies", long_about = None)]
pub struct Cli {
    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Which manifest layer an edit targets. Default: the committed
/// `skill.mod`.
#[derive(Debug, Clone, Copy, Default, Args)]
#[group(multiple = false)]
pub struct LayerFlags {
    /// Edit skill.local.mod (personal, uncommitted).
    #[arg(long)]
    pub local: bool,
    /// Edit the user skill.mod (all repositories).
    #[arg(long)]
    pub user: bool,
}

/// Flags shared by sync and download.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct FetchFlags {
    /// Read only the committed layer.
    #[arg(long)]
    pub repo_only: bool,
    /// Refuse missing checksum entries.
    #[arg(long)]
    pub frozen: bool,
    /// Use only the snapshot and VCS caches.
    #[arg(long)]
    pub offline: bool,
}

/// Every command.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create skill.mod in the current directory.
    Init {
        /// Informational module path (inferred from the origin remote if
        /// omitted).
        module_path: Option<String>,
    },

    /// Declare, re-pin, or remove a repository, optionally mapping skills.
    Get {
        /// <repo>@<tag|commit|latest|none>
        target: String,
        /// Git URL (required for a new repository).
        #[arg(long = "git", value_name = "URL")]
        git: Option<String>,
        /// Map a skill by SKILL.md name (repeatable).
        #[arg(long = "skill", value_name = "NAME")]
        skills: Vec<String>,
        /// Map a skill by directory (repeatable).
        #[arg(long = "map", value_name = "DIR")]
        dirs: Vec<String>,
        /// Target layer.
        #[command(flatten)]
        layer: LayerFlags,
    },

    /// Map a skill directory, or remove a mapping by name.
    Map {
        /// <repo> <dir>, or <name> with --remove.
        #[arg(required = true, num_args = 1..=2)]
        args: Vec<String>,
        /// Remove the mapping of the named skill.
        #[arg(long)]
        remove: bool,
        /// Target layer.
        #[command(flatten)]
        layer: LayerFlags,
    },

    /// Suppress a skill name from a lower layer.
    Disable {
        /// Skill name.
        name: String,
        /// Write skill.local.mod.
        #[arg(long)]
        local: bool,
    },

    /// Download, verify, and link the repository view and the user layer.
    Sync {
        /// Shared fetch flags.
        #[command(flatten)]
        fetch: FetchFlags,
        /// Project for these agents instead of the configured ones.
        #[arg(long = "agent", value_name = "NAME")]
        agents: Vec<String>,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },

    /// Download and verify declared snapshots without linking.
    Download {
        /// Shared fetch flags.
        #[command(flatten)]
        fetch: FetchFlags,
    },

    /// Advance pinned versions.
    Update {
        /// Repositories to update (default: all).
        repos: Vec<String>,
        /// Show changes without writing.
        #[arg(long)]
        dry_run: bool,
    },

    /// Redirect a repository to a local working tree, or remove that.
    Replace {
        /// <repo> => local <dir>, or <repo> with --remove.
        #[arg(required = true, num_args = 1..=4)]
        args: Vec<String>,
        /// Remove the replacement.
        #[arg(long)]
        remove: bool,
        /// Target layer.
        #[command(flatten)]
        layer: LayerFlags,
    },

    /// List declared repositories and skills.
    List {
        /// Repositories only.
        #[arg(long)]
        repos: bool,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Read only the committed layer.
        #[arg(long)]
        repo_only: bool,
        /// Use only caches.
        #[arg(long)]
        offline: bool,
    },

    /// List the skills a repository snapshot contains.
    Skills {
        /// <repo>@<version>
        target: String,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },

    /// Show the effective view: every skill an agent will load here.
    View {
        /// Agent (default: every enabled agent).
        #[arg(long = "agent", value_name = "NAME")]
        agent: Option<String>,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },

    /// Compare two versions of a repository.
    Diff {
        /// <repo>@<to>, or <repo>@<from> <repo>@<to>.
        #[arg(required = true, num_args = 1..=2)]
        targets: Vec<String>,
        /// Git URL.
        #[arg(long = "git", value_name = "URL")]
        git: Option<String>,
        /// Use only caches.
        #[arg(long)]
        offline: bool,
        /// Include file contents (`--content=false` lists paths only).
        #[arg(long, default_value_t = true, action = ArgAction::Set, num_args = 0..=1, default_missing_value = "true")]
        content: bool,
    },

    /// Recheck sums, cache, skills, ownership, and links without changes.
    Verify {
        /// Verify projection for these agents.
        #[arg(long = "agent", value_name = "NAME")]
        agents: Vec<String>,
    },

    /// Remove declarations no mapping uses.
    Tidy {
        /// Target layer.
        #[command(flatten)]
        layer: LayerFlags,
    },

    /// Show or change which agents receive projections.
    Agents {
        /// Enable an agent (repeatable).
        #[arg(long = "enable", value_name = "NAME")]
        enable: Vec<String>,
        /// Disable an agent (repeatable).
        #[arg(long = "disable", value_name = "NAME")]
        disable: Vec<String>,
    },

    /// Manage Git hooks that run `skillmod sync`.
    Hooks {
        /// install, remove, or status.
        #[command(subcommand)]
        action: HooksCommand,
    },

    /// Snapshot cache maintenance.
    Cache {
        /// Subcommand.
        #[command(subcommand)]
        action: CacheCommand,
    },

    /// Print directories and configuration.
    Env {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },

    /// Open the desktop app.
    App {
        /// Repository to focus.
        path: Option<PathBuf>,
    },
}

/// `skillmod hooks ...`.
#[derive(Debug, Subcommand)]
pub enum HooksCommand {
    /// Add post-checkout and post-merge hooks.
    Install,
    /// Remove skillmod's hook blocks.
    Remove,
    /// Show whether skillmod's hooks are installed.
    Status,
}

/// `skillmod cache ...`.
#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// List (and with --delete, remove) unreferenced snapshots.
    Gc {
        /// Delete instead of a dry run.
        #[arg(long)]
        delete: bool,
    },
}
