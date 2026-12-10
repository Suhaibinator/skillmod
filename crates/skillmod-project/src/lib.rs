//! Everything skillmod knows about skills on disk and the agents that read
//! them.
//!
//! - [`skill`]: `SKILL.md` parsing and validation per the Agent Skills
//!   specification, reporting *every* violation (agents may still load
//!   invalid skills, so the effective view must show why they are invalid);
//! - [`scan`]: bounded discovery of `SKILL.md` files in a snapshot, and
//!   selection by name;
//! - [`agents`]: the versioned, data-driven agent table;
//! - [`settings`]: per-user `settings.toml` (which agents receive
//!   projections);
//! - [`projection`]: choosing projection directories, reconciling links with
//!   ownership state, and verifying them;
//! - [`git_exclude`]: maintaining skillmod's block in `.git/info/exclude`;
//! - [`view`]: the effective view — for one directory and one agent, every
//!   skill the agent will load and where it comes from.
//!
//! This crate deliberately does **not** depend on `skillmod-store`.
//! Repository identities and versions arrive as plain strings in
//! [`view::ManagedSkill`] and friends.

#![warn(missing_docs)]

pub mod agents;
pub mod error;
mod fsutil;
pub mod git_exclude;
pub mod projection;
pub mod scan;
pub mod settings;
pub mod skill;
pub mod view;

pub use agents::{AgentId, AgentSpec, agent_table};
pub use error::{ProjectError, Result};
pub use projection::{LinkRequest, Linker, ProjectionPlan, ProjectionScope};
pub use settings::Settings;
pub use skill::{SkillDoc, SkillMetadata, SkillName, SpecViolation};
pub use view::{EffectiveView, ViewEntry, ViewInputs};
