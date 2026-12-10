//! Per-user `settings.toml`.
//!
//! ```toml
//! version = 1
//! agents = ["claude", "codex"]
//! ```
//!
//! On first use the agent list defaults to the agents whose user
//! configuration directories exist, and it is persisted immediately so the
//! selection never changes silently between runs.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agents::{AGENTS, AgentId, AgentSpec, resolve_agents};
use crate::error::{ProjectError, Result};
use crate::fsutil;
use crate::skill::is_missing;

/// Current settings file version.
pub const SETTINGS_VERSION: u32 = 1;

/// Per-user settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// File format version.
    pub version: u32,
    /// Agents that receive projections, in table order.
    pub agents: Vec<AgentId>,
}

/// How [`Settings::load_or_init`] obtained the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsOrigin {
    /// Read from an existing file.
    Loaded,
    /// Detected and written for the first time.
    Initialized,
}

impl Settings {
    /// Reads `path`; `Ok(None)` if absent. Unknown agent ids are an error.
    pub fn load(path: &Path) -> Result<Option<Settings>> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if is_missing(&e) => return Ok(None),
            Err(e) => return Err(ProjectError::io(path, e)),
        };
        let bad = |message: String| ProjectError::Settings {
            path: path.to_path_buf(),
            message,
        };
        let raw: Settings = toml::from_str(&text).map_err(|e| bad(e.message().to_owned()))?;
        if raw.version != SETTINGS_VERSION {
            return Err(bad(format!(
                "unsupported settings version {} (this skillmod reads version {SETTINGS_VERSION})",
                raw.version
            )));
        }
        let agents = resolve_agents(&raw.agents).map_err(|e| bad(e.to_string()))?;
        Ok(Some(Settings {
            version: SETTINGS_VERSION,
            agents: agents.iter().map(|a| AgentId::new(a.id)).collect(),
        }))
    }

    /// Atomically writes `path`, creating parent directories.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = String::from(
            "# skillmod settings. `agents` lists the agents that receive skill links.\n",
        );
        text.push_str(&toml::to_string(self).map_err(|e| ProjectError::Settings {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?);
        fsutil::write_atomic(path, text.as_bytes(), Some(0o644))
    }

    /// The default: agents from `table` whose
    /// [`AgentSpec::user_config_dir`] exists under `home`. May be empty.
    pub fn detect(home: &Path, table: &[AgentSpec]) -> Settings {
        let agents = table
            .iter()
            .filter(|agent| {
                agent
                    .user_config_dir
                    .known()
                    .is_some_and(|dir| fsutil::join_slash(home, dir).is_dir())
            })
            .map(|agent| AgentId::new(agent.id))
            .collect();
        Settings {
            version: SETTINGS_VERSION,
            agents,
        }
    }

    /// Loads `path`, or detects and persists defaults if it does not exist.
    pub fn load_or_init(
        path: &Path,
        home: &Path,
        table: &[AgentSpec],
    ) -> Result<(Settings, SettingsOrigin)> {
        if let Some(settings) = Settings::load(path)? {
            return Ok((settings, SettingsOrigin::Loaded));
        }
        let settings = Settings::detect(home, table);
        settings.save(path)?;
        Ok((settings, SettingsOrigin::Initialized))
    }

    /// Returns a copy with `enable` added and `disable` removed, in table
    /// order. Unknown ids are an error.
    ///
    /// An id in both lists ends up disabled.
    pub fn with_changes(&self, enable: &[AgentId], disable: &[AgentId]) -> Result<Settings> {
        resolve_agents(enable)?;
        resolve_agents(disable)?;
        let agents = AGENTS
            .iter()
            .map(|a| AgentId::new(a.id))
            .filter(|id| (self.agents.contains(id) || enable.contains(id)) && !disable.contains(id))
            .collect();
        Ok(Settings {
            version: self.version,
            agents,
        })
    }
}
