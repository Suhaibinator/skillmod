//! The data-driven agent table.
//!
//! Agents are described by data, not code paths: adding an agent means
//! adding an [`AgentSpec`] to [`AGENTS`]. Every fact records where it came
//! from and when it was last verified ([`AgentVerification`], one
//! [`Verification`] per fact); facts the agent's documentation does not
//! state are [`Fact::Unknown`] and are never guessed. Each fact must be
//! re-verified against the agent's current documentation before release, and
//! its `verified_on` date set only then. The table was last re-verified on
//! [`VERIFIED_ON`].

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{ProjectError, Result};

/// Bumped whenever the table's meaning changes (not for data additions).
///
/// Version 2 added [`AgentSpec::parent_clash`],
/// [`AgentSpec::recursive_skill_dirs`] and [`AgentSpec::reserved_names`].
/// Version 3 added [`ExtraSourceKind::AccountSynced`] and
/// [`ExtraSourceKind::Mcp`] (previously recorded as `Managed` and
/// `Plugin`).
pub const AGENT_TABLE_VERSION: u32 = 3;

/// The date every fact in [`AGENTS`] was last checked against the agents'
/// own documentation.
pub const VERIFIED_ON: &str = "2026-12-09";

/// Identifier of an agent, as used in `settings.toml` and `--agent`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(pub String);

impl AgentId {
    /// Wraps an id without checking it exists (see [`find_agent`]).
    pub fn new(id: impl Into<String>) -> Self {
        AgentId(id.into())
    }

    /// The id text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A fact about an agent that may not be known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fact<T> {
    /// Verified (or taken from the design document pending verification).
    Known(T),
    /// Not known. Consumers must surface this, not assume a default.
    Unknown,
}

impl<T> Fact<T> {
    /// The value when known.
    pub fn known(&self) -> Option<&T> {
        match self {
            Fact::Known(v) => Some(v),
            Fact::Unknown => None,
        }
    }
}

/// Where a skill directory is rooted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DirBase {
    /// Relative to a project directory (the repository root, and its
    /// sub-directories up to the start directory when the agent walks
    /// parents).
    Project,
    /// Relative to the user's home directory.
    Home,
}

/// One skill directory an agent reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct SkillDirSpec {
    /// Base.
    pub base: DirBase,
    /// Slash-separated path relative to the base, e.g. `.claude/skills`.
    pub path: &'static str,
}

/// The precedence tiers used by [`ClashRule::Precedence`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tier {
    /// Project directories (including walked parents).
    Project,
    /// User directories.
    User,
    /// Extra sources (plugins, system and managed directories). Ranked where
    /// a [`ClashRule::Precedence`] lists it (Claude Code puts its managed
    /// directory first); when not listed, below every listed tier.
    Other,
}

/// How an agent resolves two skills with the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ClashRule {
    /// The first tier in `tiers` that has the name wins; within a tier the
    /// directory listed first in [`AgentSpec::project_dirs`] /
    /// [`AgentSpec::user_dirs`] wins. Copies in project directories at
    /// different depths (start directory versus walked parents) follow
    /// [`AgentSpec::parent_clash`]. Losers are *shadowed*.
    Precedence {
        /// Tiers, highest priority first.
        tiers: &'static [Tier],
    },
    /// The agent loads every copy; all but the first are *duplicates*.
    ShowsAll,
    /// Behavior differs between the agent's surfaces (IDE, CLI, ...).
    VariesBySurface,
}

/// Whether the agent follows symlinked skill directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymlinkSupport {
    /// Follows symlinks (and junctions on Windows).
    Follows,
    /// Ignores symlinked skills.
    Ignores,
    /// Reported to work inconsistently.
    Unreliable,
}

/// How an agent that walks parent directories treats same-name skills in
/// project directories at different depths (the start directory, its
/// ancestors, the repository root).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParentClash {
    /// The copy nearest the start directory wins; the others are shadowed.
    NearerWins,
    /// Every copy loads (possibly under a directory-qualified name).
    AllLoad,
}

/// Kinds of skill sources other than plain directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExtraSourceKind {
    /// Skills shipped inside agent plugins or editor extensions.
    Plugin,
    /// Organization-managed skills (enterprise or admin settings).
    Managed,
    /// A system-wide directory.
    System,
    /// Skills built into the agent.
    BuiltIn,
    /// Skills synced from the user's account with the agent's vendor (for
    /// example claude.ai skills synced into Claude Code).
    AccountSynced,
    /// Skills provided by MCP servers the agent is connected to.
    Mcp,
}

/// A source the agent may load beyond its project and user directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ExtraSource {
    /// Kind.
    pub kind: ExtraSourceKind,
    /// Human description.
    pub description: &'static str,
    /// Absolute directory, when there is one skillmod can read. `None`
    /// means skillmod cannot inspect it and the effective view lists it as
    /// unknown.
    pub directory: Option<&'static str>,
}

/// Provenance of one fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Verification {
    /// Where the fact came from (URL or document).
    pub source: &'static str,
    /// ISO date the fact was last checked against the agent's own
    /// documentation; `None` if never.
    pub verified_on: Option<&'static str>,
}

/// The facts an [`AgentSpec`] records, for looking up their provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentFact {
    /// [`AgentSpec::user_config_dir`].
    UserConfigDir,
    /// [`AgentSpec::project_dirs`].
    ProjectDirs,
    /// [`AgentSpec::user_dirs`].
    UserDirs,
    /// [`AgentSpec::walks_parents`].
    WalksParents,
    /// [`AgentSpec::clash_rule`].
    ClashRule,
    /// [`AgentSpec::symlinks`].
    Symlinks,
    /// [`AgentSpec::extra_sources`].
    ExtraSources,
    /// [`AgentSpec::parent_clash`].
    ParentClash,
    /// [`AgentSpec::recursive_skill_dirs`].
    RecursiveSkillDirs,
}

impl AgentFact {
    /// Every fact, in declaration order.
    pub const ALL: [AgentFact; 9] = [
        AgentFact::UserConfigDir,
        AgentFact::ProjectDirs,
        AgentFact::UserDirs,
        AgentFact::WalksParents,
        AgentFact::ClashRule,
        AgentFact::Symlinks,
        AgentFact::ExtraSources,
        AgentFact::ParentClash,
        AgentFact::RecursiveSkillDirs,
    ];

    /// The field name (`walks_parents`, ...), as used in view caveats.
    pub fn field_name(self) -> &'static str {
        match self {
            AgentFact::UserConfigDir => "user_config_dir",
            AgentFact::ProjectDirs => "project_dirs",
            AgentFact::UserDirs => "user_dirs",
            AgentFact::WalksParents => "walks_parents",
            AgentFact::ClashRule => "clash_rule",
            AgentFact::Symlinks => "symlinks",
            AgentFact::ExtraSources => "extra_sources",
            AgentFact::ParentClash => "parent_clash",
            AgentFact::RecursiveSkillDirs => "recursive_skill_dirs",
        }
    }
}

/// Provenance of every fact of one agent: one [`Verification`] per fact,
/// so facts can be re-verified (and dated) independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AgentVerification {
    /// Provenance of [`AgentSpec::user_config_dir`].
    pub user_config_dir: Verification,
    /// Provenance of [`AgentSpec::project_dirs`].
    pub project_dirs: Verification,
    /// Provenance of [`AgentSpec::user_dirs`].
    pub user_dirs: Verification,
    /// Provenance of [`AgentSpec::walks_parents`].
    pub walks_parents: Verification,
    /// Provenance of [`AgentSpec::clash_rule`].
    pub clash_rule: Verification,
    /// Provenance of [`AgentSpec::symlinks`].
    pub symlinks: Verification,
    /// Provenance of [`AgentSpec::extra_sources`].
    pub extra_sources: Verification,
    /// Provenance of [`AgentSpec::parent_clash`].
    pub parent_clash: Verification,
    /// Provenance of [`AgentSpec::recursive_skill_dirs`] (and of
    /// [`AgentSpec::reserved_names`]).
    pub recursive_skill_dirs: Verification,
}

impl AgentVerification {
    /// The provenance of `fact`.
    pub fn of(&self, fact: AgentFact) -> Verification {
        match fact {
            AgentFact::UserConfigDir => self.user_config_dir,
            AgentFact::ProjectDirs => self.project_dirs,
            AgentFact::UserDirs => self.user_dirs,
            AgentFact::WalksParents => self.walks_parents,
            AgentFact::ClashRule => self.clash_rule,
            AgentFact::Symlinks => self.symlinks,
            AgentFact::ExtraSources => self.extra_sources,
            AgentFact::ParentClash => self.parent_clash,
            AgentFact::RecursiveSkillDirs => self.recursive_skill_dirs,
        }
    }

    /// The same provenance for every fact.
    pub const fn uniform(v: Verification) -> Self {
        AgentVerification {
            user_config_dir: v,
            project_dirs: v,
            user_dirs: v,
            walks_parents: v,
            clash_rule: v,
            symlinks: v,
            extra_sources: v,
            parent_clash: v,
            recursive_skill_dirs: v,
        }
    }

    /// True if any fact has been verified against the agent's own
    /// documentation.
    pub fn any_verified(&self) -> bool {
        AgentFact::ALL
            .iter()
            .any(|f| self.of(*f).verified_on.is_some())
    }
}

/// One agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AgentSpec {
    /// Stable id (`settings.toml`, `--agent`).
    pub id: &'static str,
    /// Display name.
    pub display_name: &'static str,
    /// User configuration directory relative to home; its existence enables
    /// the agent by default on first use.
    pub user_config_dir: Fact<&'static str>,
    /// Project-level skill directories, in precedence order.
    pub project_dirs: &'static [SkillDirSpec],
    /// User-level skill directories, in precedence order.
    pub user_dirs: &'static [SkillDirSpec],
    /// Whether project directories are also read in parent directories up
    /// to the repository root.
    pub walks_parents: Fact<bool>,
    /// Same-name resolution.
    pub clash_rule: Fact<ClashRule>,
    /// Symlink support.
    pub symlinks: Fact<SymlinkSupport>,
    /// Plugins, managed, system, built-in sources. `Unknown` when nobody
    /// has established which other sources the agent reads; `Known(&[])`
    /// means it reads none.
    pub extra_sources: Fact<&'static [ExtraSource]>,
    /// Same-name resolution between project directories at different depths
    /// when [`AgentSpec::walks_parents`] is true.
    pub parent_clash: Fact<ParentClash>,
    /// Whether a skill directory's sub-directories without `SKILL.md` are
    /// searched for skills (category folders). `Unknown` means only
    /// immediate sub-directories are treated as skills.
    pub recursive_skill_dirs: Fact<bool>,
    /// Entry names (compared ASCII case-insensitively) the agent never loads
    /// as skills from its skill directories, e.g. Claude Code's `synced`
    /// folder. The effective view omits them.
    pub reserved_names: &'static [&'static str],
    /// Free-form notes shown in the app.
    pub notes: &'static str,
    /// Provenance of each fact.
    pub verification: AgentVerification,
}

impl AgentSpec {
    /// The skill directories this agent reads in `base`'s scope.
    pub fn dirs(&self, base: DirBase) -> &'static [SkillDirSpec] {
        match base {
            DirBase::Project => self.project_dirs,
            DirBase::Home => self.user_dirs,
        }
    }

    /// True if `name` is one of [`AgentSpec::reserved_names`].
    pub fn is_reserved_name(&self, name: &str) -> bool {
        self.reserved_names
            .iter()
            .any(|r| r.eq_ignore_ascii_case(name))
    }

    /// Facts recorded as [`Fact::Unknown`]. [`AgentFact::ParentClash`] is
    /// listed only when the agent is known to walk parent directories.
    pub fn unknown_facts(&self) -> Vec<AgentFact> {
        let mut out = Vec::new();
        if self.user_config_dir.known().is_none() {
            out.push(AgentFact::UserConfigDir);
        }
        if self.walks_parents.known().is_none() {
            out.push(AgentFact::WalksParents);
        }
        if self.clash_rule.known().is_none() {
            out.push(AgentFact::ClashRule);
        }
        if self.symlinks.known().is_none() {
            out.push(AgentFact::Symlinks);
        }
        if self.extra_sources.known().is_none() {
            out.push(AgentFact::ExtraSources);
        }
        if self.walks_parents == Fact::Known(true) && self.parent_clash.known().is_none() {
            out.push(AgentFact::ParentClash);
        }
        if self.recursive_skill_dirs.known().is_none() {
            out.push(AgentFact::RecursiveSkillDirs);
        }
        out
    }
}

const fn project(path: &'static str) -> SkillDirSpec {
    SkillDirSpec {
        base: DirBase::Project,
        path,
    }
}

const fn home(path: &'static str) -> SkillDirSpec {
    SkillDirSpec {
        base: DirBase::Home,
        path,
    }
}

/// A fact checked against the agent's own documentation on [`VERIFIED_ON`].
const fn checked(source: &'static str) -> Verification {
    Verification {
        source,
        verified_on: Some(VERIFIED_ON),
    }
}

// Sources, as checked on 2026-12-09. Where a URL redirected, both the
// documented URL and the page it now serves are given.
const CLAUDE_SKILLS: &str = "https://code.claude.com/docs/en/skills";
const CLAUDE_SETTINGS: &str =
    "https://code.claude.com/docs/en/settings (user settings in ~/.claude/settings.json)";
const CODEX_SKILLS: &str = "https://developers.openai.com/codex/skills (now served at https://learn.chatgpt.com/docs/build-skills)";
const CODEX_CONFIG: &str = "https://developers.openai.com/codex/skills (now served at https://learn.chatgpt.com/docs/build-skills; names ~/.codex/config.toml)";
const GEMINI_SKILLS: &str = "https://geminicli.com/docs/cli/skills/ (source: github.com/google-gemini/gemini-cli docs/cli/skills.md)";
const GEMINI_SETTINGS: &str = "https://geminicli.com/docs/cli/settings/ (user settings in ~/.gemini/settings.json; source: github.com/google-gemini/gemini-cli docs/cli/settings.md)";
const COPILOT_SKILLS: &str = "https://docs.github.com/en/copilot/concepts/agents/about-agent-skills and https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#skill-locations";
const COPILOT_CONFIG: &str =
    "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference";
const CURSOR_SKILLS: &str = "https://cursor.com/docs/context/skills (now served at https://docs.grok.com/build/agents-window/skills)";
const CURSOR_HOME: &str = "https://docs.grok.com/build/agents-window/customize-cursor (what each surface reads from your home folder)";

/// Claude Code's enterprise skills: `.claude/skills` inside the managed
/// settings directory for the platform.
const CLAUDE_MANAGED_SKILLS_DIR: &str = if cfg!(target_os = "macos") {
    "/Library/Application Support/ClaudeCode/.claude/skills"
} else if cfg!(windows) {
    "C:/Program Files/ClaudeCode/.claude/skills"
} else {
    "/etc/claude-code/.claude/skills"
};

/// The agent table, in table order (ties in projection planning are broken
/// by this order).
pub static AGENTS: &[AgentSpec] = &[
    AgentSpec {
        id: "claude",
        display_name: "Claude Code",
        user_config_dir: Fact::Known(".claude"),
        project_dirs: &[project(".claude/skills")],
        user_dirs: &[home(".claude/skills")],
        walks_parents: Fact::Known(true),
        // Enterprise over personal, and personal over project.
        clash_rule: Fact::Known(ClashRule::Precedence {
            tiers: &[Tier::Other, Tier::User, Tier::Project],
        }),
        symlinks: Fact::Known(SymlinkSupport::Follows),
        extra_sources: Fact::Known(&[
            ExtraSource {
                kind: ExtraSourceKind::Managed,
                description: "Enterprise skills in the managed settings directory",
                directory: Some(CLAUDE_MANAGED_SKILLS_DIR),
            },
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills provided by enabled Claude Code plugins (namespaced as plugin-name:skill-name, so they never clash)",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::BuiltIn,
                description: "Bundled Claude Code skills (a skill of yours with the same name replaces them)",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::AccountSynced,
                description: "Skills synced from your claude.ai account into ~/.claude/skills/synced (they lose a name clash and run as anthropic-skills:name)",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Mcp,
                description: "Skills provided by MCP servers",
                directory: None,
            },
        ]),
        // "A project-root skill and a nested skill: both load"; the
        // nested copy runs under a directory-qualified name.
        parent_clash: Fact::Known(ParentClash::AllLoad),
        recursive_skill_dirs: Fact::Unknown,
        reserved_names: &["synced", "anthropic-skills"],
        notes: "Enterprise skills beat personal skills, which beat project skills. Reads .claude/skills from the start directory up to the repository root (the worktree root in a linked worktree); same-name skills at different depths both load. Skills in .claude/skills below the start directory load only once Claude works on files there, and skills from --add-dir directories are per session; neither is shown. The synced and anthropic-skills names are reserved.",
        verification: AgentVerification {
            user_config_dir: checked(CLAUDE_SETTINGS),
            project_dirs: checked(CLAUDE_SKILLS),
            user_dirs: checked(CLAUDE_SKILLS),
            walks_parents: checked(CLAUDE_SKILLS),
            clash_rule: checked(CLAUDE_SKILLS),
            symlinks: checked(CLAUDE_SKILLS),
            extra_sources: checked(
                "https://code.claude.com/docs/en/skills and https://code.claude.com/docs/en/managed-settings (managed settings directory per platform)",
            ),
            parent_clash: checked(CLAUDE_SKILLS),
            recursive_skill_dirs: checked(
                "https://code.claude.com/docs/en/skills (documents <skill-name>/SKILL.md and the reserved synced and anthropic-skills names; silent on category sub-folders, so recursion is unknown)",
            ),
        },
    },
    AgentSpec {
        id: "codex",
        display_name: "Codex",
        user_config_dir: Fact::Known(".codex"),
        project_dirs: &[project(".agents/skills")],
        user_dirs: &[home(".agents/skills")],
        walks_parents: Fact::Known(true),
        clash_rule: Fact::Known(ClashRule::ShowsAll),
        symlinks: Fact::Known(SymlinkSupport::Follows),
        extra_sources: Fact::Known(&[
            ExtraSource {
                kind: ExtraSourceKind::System,
                description: "Codex system skills",
                directory: Some("/etc/codex/skills"),
            },
            ExtraSource {
                kind: ExtraSourceKind::BuiltIn,
                description: "Skills bundled with Codex, such as skill-creator and skill-installer",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills provided by installed plugins",
                directory: None,
            },
        ]),
        parent_clash: Fact::Known(ParentClash::AllLoad),
        recursive_skill_dirs: Fact::Unknown,
        reserved_names: &[],
        notes: "Shows both skills on a name clash. Reads .agents/skills from the start directory up to the repository root when inside a Git repository. [[skills.config]] entries in ~/.codex/config.toml can disable skills; skillmod does not read them.",
        verification: AgentVerification {
            user_config_dir: checked(CODEX_CONFIG),
            project_dirs: checked(CODEX_SKILLS),
            user_dirs: checked(CODEX_SKILLS),
            walks_parents: checked(CODEX_SKILLS),
            clash_rule: checked(CODEX_SKILLS),
            symlinks: checked(CODEX_SKILLS),
            extra_sources: checked(CODEX_SKILLS),
            parent_clash: checked(CODEX_SKILLS),
            recursive_skill_dirs: checked(
                "https://learn.chatgpt.com/docs/build-skills (silent on category sub-folders; recursion unknown)",
            ),
        },
    },
    AgentSpec {
        id: "gemini",
        display_name: "Gemini CLI",
        user_config_dir: Fact::Known(".gemini"),
        // `.agents` beats `.gemini` within a tier, so it is listed first.
        project_dirs: &[project(".agents/skills"), project(".gemini/skills")],
        user_dirs: &[home(".agents/skills"), home(".gemini/skills")],
        walks_parents: Fact::Unknown,
        // Workspace over user over extension over built-in.
        clash_rule: Fact::Known(ClashRule::Precedence {
            tiers: &[Tier::Project, Tier::User, Tier::Other],
        }),
        symlinks: Fact::Known(SymlinkSupport::Follows),
        extra_sources: Fact::Known(&[
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills bundled in installed Gemini CLI extensions",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::BuiltIn,
                description: "Built-in Gemini CLI skills",
                directory: None,
            },
        ]),
        parent_clash: Fact::Unknown,
        recursive_skill_dirs: Fact::Unknown,
        reserved_names: &[],
        notes: "Workspace beats user; .agents beats .gemini within a tier; extension and built-in skills rank lowest. The docs do not say whether parent directories are read.",
        verification: AgentVerification {
            user_config_dir: checked(GEMINI_SETTINGS),
            project_dirs: checked(GEMINI_SKILLS),
            user_dirs: checked(GEMINI_SKILLS),
            walks_parents: checked(
                "https://geminicli.com/docs/cli/skills/ (silent on parent directories; unknown)",
            ),
            clash_rule: checked(GEMINI_SKILLS),
            symlinks: checked(
                "https://geminicli.com/docs/cli/cli-reference/ (`gemini skills link` links local skills via symlink for immediate use; source: github.com/google-gemini/gemini-cli docs/cli/cli-reference.md and docs/cli/using-agent-skills.md)",
            ),
            extra_sources: checked(GEMINI_SKILLS),
            parent_clash: checked(
                "https://geminicli.com/docs/cli/skills/ (silent on parent directories; unknown)",
            ),
            recursive_skill_dirs: checked(
                "https://geminicli.com/docs/cli/skills/ (silent on category sub-folders; unknown)",
            ),
        },
    },
    AgentSpec {
        id: "copilot",
        display_name: "GitHub Copilot",
        user_config_dir: Fact::Known(".copilot"),
        // Copilot CLI's documented priority order.
        project_dirs: &[
            project(".github/skills"),
            project(".agents/skills"),
            project(".claude/skills"),
        ],
        user_dirs: &[home(".copilot/skills"), home(".agents/skills")],
        walks_parents: Fact::Unknown,
        clash_rule: Fact::Known(ClashRule::VariesBySurface),
        symlinks: Fact::Unknown,
        extra_sources: Fact::Known(&[
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills from installed Copilot plugins",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::BuiltIn,
                description: "Skills bundled with Copilot",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Managed,
                description: "Skills hosted by your organization or enterprise",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills contributed by VS Code extensions",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Mcp,
                description: "Skills provided by MCP servers (VS Code)",
                directory: None,
            },
        ]),
        parent_clash: Fact::Unknown,
        recursive_skill_dirs: Fact::Unknown,
        reserved_names: &[],
        notes: "Supported locations and same-name handling depend on the surface. Copilot CLI: first found wins, in the order .github, .agents, .claude, parent .github/skills, ~/.copilot, ~/.agents, plugins, COPILOT_SKILLS_DIRS, --add-dir, built-in. VS Code: depends on the agent harness. Only Copilot CLI's ~/.copilot is used to detect Copilot.",
        verification: AgentVerification {
            user_config_dir: checked(COPILOT_CONFIG),
            project_dirs: checked(COPILOT_SKILLS),
            user_dirs: checked(COPILOT_SKILLS),
            walks_parents: checked(
                "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#skill-locations (Copilot CLI reads parent .github/skills only, bound not stated) and https://code.visualstudio.com/docs/agent-customization/overview (VS Code: per harness and setting); not representable, so unknown",
            ),
            clash_rule: checked(
                "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#skill-locations (CLI: first found wins) and https://code.visualstudio.com/docs/agents/reference/agent-skills-reference (VS Code: per harness)",
            ),
            symlinks: checked(
                "https://docs.github.com/en/copilot/concepts/agents/about-agent-skills and https://code.visualstudio.com/docs/agents/reference/agent-skills-reference (silent on symlinks; unknown)",
            ),
            extra_sources: checked(
                "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#skill-locations and https://code.visualstudio.com/docs/agent-customization/agent-skills",
            ),
            parent_clash: checked(
                "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#skill-locations (Copilot CLI ranks start-directory folders above parent .github/skills; other surfaces not documented, so unknown)",
            ),
            recursive_skill_dirs: checked(
                "https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-skills (each skill has its own directory; silent on category sub-folders; unknown)",
            ),
        },
    },
    AgentSpec {
        id: "cursor",
        display_name: "Cursor",
        user_config_dir: Fact::Known(".cursor"),
        project_dirs: &[
            project(".agents/skills"),
            project(".cursor/skills"),
            project(".claude/skills"),
            project(".codex/skills"),
        ],
        user_dirs: &[
            home(".agents/skills"),
            home(".cursor/skills"),
            home(".claude/skills"),
            home(".codex/skills"),
        ],
        walks_parents: Fact::Unknown,
        clash_rule: Fact::Unknown,
        symlinks: Fact::Known(SymlinkSupport::Unreliable),
        extra_sources: Fact::Known(&[
            ExtraSource {
                kind: ExtraSourceKind::BuiltIn,
                description: "Built-in skills such as /review and /create-skill",
                directory: None,
            },
            ExtraSource {
                kind: ExtraSourceKind::Plugin,
                description: "Skills from installed plugins, including your team marketplace",
                directory: None,
            },
        ]),
        parent_clash: Fact::Unknown,
        recursive_skill_dirs: Fact::Known(true),
        reserved_names: &[],
        notes: "Symlink support has been unreliable. Searches skill directories recursively, so category folders work. Skills in .cursor/skills or .agents/skills folders below the repository root apply only to files there and are not shown. Facts are for the editor (Agents Window) and the legacy cursor-agent CLI; the Grok Build Terminal UI reads .grok/skills instead.",
        verification: AgentVerification {
            user_config_dir: checked(CURSOR_HOME),
            project_dirs: checked(CURSOR_SKILLS),
            user_dirs: checked(CURSOR_SKILLS),
            walks_parents: checked(
                "https://docs.grok.com/build/agents-window/skills (documents nested folders inside the repository, silent on parents of the opened folder; unknown)",
            ),
            clash_rule: checked(
                "https://docs.grok.com/build/agents-window/skills (silent on same-name skills; unknown)",
            ),
            symlinks: checked(
                "secondary source, not official docs (official docs are silent): https://forum.cursor.com/t/cursor-doesnt-follow-symlinks-to-discover-skills/149693 and https://forum.cursor.com/t/discovery-of-symlinked-skills-not-working-for-all-cases-in-cli/163569 (June 2026, unresolved)",
            ),
            extra_sources: checked(CURSOR_SKILLS),
            parent_clash: checked(
                "https://docs.grok.com/build/agents-window/skills (silent; unknown)",
            ),
            recursive_skill_dirs: checked(
                "https://docs.grok.com/build/agents-window/skills#nested-skill-directories",
            ),
        },
    },
];

/// The agent table.
pub fn agent_table() -> &'static [AgentSpec] {
    AGENTS
}

/// Looks up an agent by id.
pub fn find_agent(id: &str) -> Option<&'static AgentSpec> {
    AGENTS.iter().find(|a| a.id == id)
}

/// Looks up several agents, failing on the first unknown id with
/// [`ProjectError::UnknownAgent`]. Preserves table order and removes
/// duplicates.
pub fn resolve_agents(ids: &[AgentId]) -> Result<Vec<&'static AgentSpec>> {
    for id in ids {
        if find_agent(id.as_str()).is_none() {
            return Err(ProjectError::UnknownAgent {
                id: id.0.clone(),
                known: AGENTS.iter().map(|a| a.id.to_owned()).collect(),
            });
        }
    }
    Ok(AGENTS
        .iter()
        .filter(|a| ids.iter().any(|id| id.as_str() == a.id))
        .collect())
}
