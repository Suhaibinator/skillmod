//! Process configuration and `skillmod env`.

use std::path::PathBuf;

use serde::Serialize;
use skillmod_project::AgentId;
use skillmod_store::dirs::Overrides;
use skillmod_store::{Limits, UserDirs};

/// How to construct a [`crate::Skillmod`].
#[derive(Clone, Debug, Default)]
pub struct EnvOptions {
    /// Explicit directories; `None` resolves platform defaults and the
    /// `SKILLMODCACHE` / `SKILLMODCONFIG` / `SKILLMODSTATE` overrides.
    pub dirs: Option<UserDirs>,
    /// The `git` program; `None` uses `git` from `PATH`.
    pub git_program: Option<PathBuf>,
    /// Snapshot bounds; `None` uses defaults.
    pub limits: Option<Limits>,
    /// Per-invocation agent override (`--agent`); `None` uses settings.
    pub agents_override: Option<Vec<AgentId>>,
}

/// Output of `skillmod env`.
#[derive(Clone, Debug, Serialize)]
pub struct EnvReport {
    /// skillmod version.
    pub version: String,
    /// Directories in use.
    pub dirs: UserDirs,
    /// Which directories came from environment variables.
    pub overrides: Overrides,
    /// Snapshot cache directory.
    pub snapshot_cache: PathBuf,
    /// VCS mirror directory.
    pub vcs_cache: PathBuf,
    /// User manifest path.
    pub user_manifest: PathBuf,
    /// User checksum path.
    pub user_sum: PathBuf,
    /// Settings file path.
    pub settings_file: PathBuf,
    /// `git` program.
    pub git_program: PathBuf,
    /// `git --version`, or the error running it.
    pub git_version: Result<String, String>,
    /// Agents receiving projections (after any override).
    pub enabled_agents: Vec<AgentId>,
    /// Agent table format version.
    pub agent_table_version: u32,
}
