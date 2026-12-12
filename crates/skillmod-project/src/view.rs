//! The effective view.
//!
//! For a repository (or a directory in it) and one agent, the effective view
//! lists every skill the agent will load there, whether or not skillmod
//! manages it, and where each one comes from. It is computed from the agent
//! table without running the agent, and it never modifies anything.
//!
//! Inputs are plain data ([`ViewInputs`]): the agent's [`AgentSpec`], the
//! home and repository directories, the skills skillmod *intends* to manage
//! ([`ManagedSkill`], supplied by the caller from the merged manifests), and
//! the ownership records from [`crate::projection::Linker`]. A link on disk
//! is attributed to a manifest layer only if the ownership record says
//! skillmod created it.
//!
//! Algorithm outline:
//!
//! 1. enumerate the directories the agent reads, in precedence order:
//!    project directories at the start directory, then (if the agent walks
//!    parents) each ancestor up to the repository root, then user
//!    directories, then inspectable extra sources;
//! 2. read each immediate sub-directory, skipping hidden and
//!    [`AgentSpec::reserved_names`] entries and descending into category
//!    folders (no `SKILL.md`) for agents that search recursively: resolve
//!    links, parse `SKILL.md` with
//!    [`crate::skill::NameCheck::MatchDirectory`], classify origin;
//! 3. group entries by name and apply the agent's [`crate::agents::ClashRule`]
//!    (and, across project depths, [`AgentSpec::parent_clash`]) to mark
//!    shadowed and duplicate entries (unknown rules are reported as
//!    duplicates with [`DuplicateResolution::Unknown`]);
//! 4. estimate context cost and total the loaded entries;
//! 5. list non-inspectable sources as [`UnknownSource`]s and unknown agent
//!    facts as [`Caveat`]s.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::{
    AgentFact, AgentId, AgentSpec, ClashRule, DirBase, ExtraSourceKind, Fact, ParentClash,
    SymlinkSupport, Tier,
};
use crate::error::{ProjectError, Result};
use crate::fsutil;
use crate::projection::{Ownership, ScopeKind, read_dir_link, resolve_link_target};
use crate::skill::{
    NameCheck, SKILL_FILE, SkillDoc, SkillName, SpecViolation, is_missing, read_skill_dir,
};

/// Label the UI must show next to any token figure.
pub const ESTIMATE_LABEL: &str = "estimate";

/// Which manifest layer a managed skill comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedOrigin {
    /// Committed `skill.mod`.
    RepositoryLayer,
    /// `skill.local.mod`.
    LocalLayer,
    /// User `skill.mod`.
    UserLayer,
}

/// Where a managed skill's content comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedSource {
    /// Logical repository identity, e.g. `github.com/acme/tools`.
    pub repo: String,
    /// Pinned version; `None` when a local replacement is in effect.
    pub version: Option<String>,
    /// The mapped directory within the repository.
    pub dir: String,
    /// Local replacement working tree, if any.
    pub replacement: Option<PathBuf>,
}

/// A skill skillmod intends to project (from the merged manifests).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedSkill {
    /// Name (the projected directory name).
    pub name: SkillName,
    /// Layer.
    pub origin: ManagedOrigin,
    /// Content source.
    pub source: ManagedSource,
    /// Absolute link target (cache or replacement directory).
    pub target: PathBuf,
}

/// Inputs to [`compute_view`].
#[derive(Clone, Copy, Debug)]
pub struct ViewInputs<'a> {
    /// The agent.
    pub agent: &'a AgentSpec,
    /// Home directory (user-level directories are relative to it).
    pub home: &'a Path,
    /// Repository root; `None` for a user-only view outside any repository.
    pub repo_root: Option<&'a Path>,
    /// The directory the agent would be started in; defaults to
    /// `repo_root`. Must be inside `repo_root`.
    pub start_dir: Option<&'a Path>,
    /// Managed skills of the repository view and the user view.
    pub managed: &'a [ManagedSkill],
    /// Ownership records for the repository scope and the user scope.
    pub ownership: &'a [Ownership],
}

/// Index of an entry within one [`EffectiveView`]. Not stable across
/// recomputations; use [`ViewEntry::location`]`.path` as a durable key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntryId(pub u32);

/// Where an entry comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// A skillmod-owned link from the committed manifest.
    RepositoryLayer,
    /// A skillmod-owned link from `skill.local.mod`.
    LocalLayer,
    /// A skillmod-owned link from the user manifest.
    UserLayer,
    /// Not managed by skillmod, in a project directory of the repository
    /// root (or start directory).
    UnmanagedProject,
    /// Not managed by skillmod, in a user directory.
    UnmanagedUser,
    /// In a project directory of an ancestor between the start directory
    /// and the repository root.
    ParentDirectory {
        /// The ancestor whose skill directory holds it.
        dir: PathBuf,
    },
    /// From an agent plugin (only when the plugin location is inspectable).
    Plugin,
    /// Another agent-specific source, e.g. a system directory.
    Other {
        /// Human description of the source.
        source: String,
    },
}

impl Origin {
    /// True for the three managed origins.
    pub fn is_managed(&self) -> bool {
        matches!(
            self,
            Origin::RepositoryLayer | Origin::LocalLayer | Origin::UserLayer
        )
    }
}

/// A link's resolution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    /// The link target as stored.
    pub target: PathBuf,
    /// Whether the target exists.
    pub target_exists: bool,
    /// For managed links: repository identity.
    pub repo: Option<String>,
    /// For managed links: pinned version (`None` for replacements).
    pub version: Option<String>,
    /// For managed links: mapped directory in the repository.
    pub dir: Option<String>,
}

/// Where the agent finds an entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    /// The skill directory the agent reads (e.g. `<repo>/.claude/skills`).
    pub read_dir: PathBuf,
    /// The entry itself (`<read_dir>/<name>`).
    pub path: PathBuf,
    /// Precedence tier of `read_dir`.
    pub tier: Tier,
    /// Present when `path` is a link.
    pub link: Option<LinkInfo>,
}

/// Why an entry lost to another of the same name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShadowRule {
    /// A higher tier wins (e.g. Claude Code: personal beats project).
    Tier {
        /// Winning tier.
        winner: Tier,
        /// Losing tier.
        loser: Tier,
    },
    /// Same tier; the directory listed earlier wins
    /// (e.g. Gemini CLI: `.agents` beats `.gemini`).
    DirectoryOrder,
    /// Same tier; the nearer project directory wins.
    NearerDirectory,
}

impl ShadowRule {
    /// One-line explanation for display.
    pub fn describe(&self) -> String {
        match self {
            ShadowRule::Tier { winner, loser } => format!(
                "{} skills take precedence over {} skills",
                tier_label(*winner),
                tier_label(*loser)
            ),
            ShadowRule::DirectoryOrder => {
                "a skill directory listed earlier in the agent's precedence order wins".to_owned()
            }
            ShadowRule::NearerDirectory => {
                "the skill directory nearer the start directory wins".to_owned()
            }
        }
    }
}

/// How an agent treats multiple copies of a name when no shadowing applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateResolution {
    /// The agent loads every copy (e.g. Codex).
    LoadsAll,
    /// Behavior differs by surface (e.g. GitHub Copilot).
    VariesBySurface,
    /// Not known for this agent.
    Unknown,
}

/// Status of an entry. When several apply, the first in this order wins:
/// broken link, invalid, shadowed, duplicate, active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryStatus {
    /// Loaded.
    Active,
    /// Not loaded because another entry of the same name wins.
    Shadowed {
        /// The winning entry.
        winner: EntryId,
        /// The rule applied.
        rule: ShadowRule,
    },
    /// Seen more than once by this agent (including the same skill
    /// projected into two directories the agent reads).
    Duplicate {
        /// The other entries with the same name.
        others: Vec<EntryId>,
        /// What the agent does about it.
        resolution: DuplicateResolution,
        /// True if every copy resolves to the same target directory.
        same_target: bool,
    },
    /// A link whose target does not exist.
    BrokenLink {
        /// The missing target.
        target: PathBuf,
    },
    /// `SKILL.md` breaks the specification. Agents may still load it.
    Invalid {
        /// Every violation.
        violations: Vec<SpecViolation>,
    },
}

/// Whether the agent loads an entry at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loaded {
    /// Yes.
    Yes,
    /// No (shadowed, broken).
    No,
    /// Unknown (invalid skills; unknown clash rules).
    Maybe,
}

/// Estimated tokens added to every session. Always labelled
/// [`ESTIMATE_LABEL`] in UIs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TokenEstimate {
    /// Approximate token count.
    pub tokens: u32,
}

/// Estimates the startup context cost of a skill's name and description:
/// `ceil((len(name) + len(description) + 16) / 4)` UTF-8 bytes per token,
/// where 16 approximates per-entry framing. Deliberately simple and
/// documented as an estimate.
pub fn estimate_context_cost(name: &str, description: &str) -> TokenEstimate {
    let bytes = name.len() + description.len() + 16;
    TokenEstimate {
        tokens: bytes.div_ceil(4) as u32,
    }
}

/// One skill the agent sees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewEntry {
    /// Index in [`EffectiveView::entries`].
    pub id: EntryId,
    /// `name` from `SKILL.md`, or the directory name when it has none.
    pub name: String,
    /// `description` from `SKILL.md`, if any.
    pub description: Option<String>,
    /// Origin.
    pub origin: Origin,
    /// Location.
    pub location: Location,
    /// Status.
    pub status: EntryStatus,
    /// Whether it is loaded at startup.
    pub loaded: Loaded,
    /// Estimated startup cost of this entry.
    pub context_cost: TokenEstimate,
}

/// Totals over the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewTotals {
    /// Number of entries.
    pub entries: u32,
    /// Entries with [`EntryStatus::Active`].
    pub active: u32,
    /// Shadowed entries.
    pub shadowed: u32,
    /// Duplicate entries.
    pub duplicates: u32,
    /// Broken links.
    pub broken: u32,
    /// Invalid skills.
    pub invalid: u32,
    /// Sum over entries with [`Loaded::Yes`].
    pub startup_cost: TokenEstimate,
    /// Sum over entries with [`Loaded::Yes`] or [`Loaded::Maybe`].
    pub startup_cost_upper: TokenEstimate,
}

/// A source the agent may load that skillmod cannot inspect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownSource {
    /// Kind.
    pub kind: ExtraSourceKind,
    /// Description from the agent table.
    pub description: String,
    /// Directory, when known but unreadable.
    pub directory: Option<PathBuf>,
}

/// An agent fact the table records as unknown, which limits the view's
/// accuracy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caveat {
    /// Which fact (`walks_parents`, `clash_rule`, `symlinks`, ...).
    pub fact: String,
    /// Human explanation of the consequence.
    pub message: String,
}

/// A managed skill that has no correct link where the agent reads (the
/// scope is not synced, or projection failed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSkill {
    /// The skill.
    pub skill: ManagedSkill,
    /// Where the link is expected.
    pub expected_at: PathBuf,
}

/// The effective view for one agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveView {
    /// Agent id.
    pub agent: AgentId,
    /// Agent display name.
    pub agent_name: String,
    /// Repository root, if any.
    pub repo_root: Option<PathBuf>,
    /// Start directory used.
    pub start_dir: Option<PathBuf>,
    /// Directories read, in precedence order.
    pub read_dirs: Vec<PathBuf>,
    /// Entries, in precedence order.
    pub entries: Vec<ViewEntry>,
    /// Totals.
    pub totals: ViewTotals,
    /// Sources the agent may load that skillmod cannot inspect.
    pub unknown_sources: Vec<UnknownSource>,
    /// Unknown agent facts.
    pub caveats: Vec<Caveat>,
    /// Managed skills not (correctly) projected.
    pub pending: Vec<PendingSkill>,
}

impl EffectiveView {
    /// The entry with `id`.
    pub fn entry(&self, id: EntryId) -> Option<&ViewEntry> {
        self.entries.get(id.0 as usize)
    }

    /// Entries named `name`, in precedence order.
    pub fn entries_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a ViewEntry> + 'a {
        self.entries.iter().filter(move |e| e.name == name)
    }
}

/// Computes the effective view. Reads the file system; never writes.
pub fn compute_view(inputs: &ViewInputs<'_>) -> Result<EffectiveView> {
    compute_view_in(inputs, None, None).map(|(view, _)| view)
}

/// Inputs to [`compute_teammate_view`].
#[derive(Clone, Copy, Debug)]
pub struct TeammateViewInputs<'a> {
    /// The agent.
    pub agent: &'a AgentSpec,
    /// Repository root. The teammate's agent is assumed to start there.
    pub repo_root: &'a Path,
    /// The committed layer's active skills (origin
    /// [`ManagedOrigin::RepositoryLayer`]), with `target` set to where
    /// their content is on this computer (a cache or replacement
    /// directory). A target that does not exist is reported in
    /// [`TeammateView::not_downloaded`] instead of being shown.
    pub committed: &'a [ManagedSkill],
    /// Absolute project skill directories a teammate's sync would place
    /// links in (from [`crate::projection::plan_projection`]).
    pub link_dirs: &'a [PathBuf],
    /// Ownership records on this computer, so skillmod's own links here
    /// (this user's projection) are left out.
    pub ownership: &'a [Ownership],
    /// Absolute paths of the files and links committed to the repository
    /// (for example from `git ls-tree -r HEAD`). An entry on this computer is
    /// kept only if it, or a file below it, is in this set.
    pub tracked: &'a BTreeSet<PathBuf>,
}

/// What a teammate's agent would see in this repository after cloning it
/// and running `sync`: the committed layer's skills, linked as a sync would
/// link them, plus skill folders committed to the repository.
///
/// It is deliberately a different type from [`EffectiveView`]: it describes
/// another computer. It never includes this user's local layer, user layer,
/// unmanaged user-level skills, untracked folders, or anything read from
/// this computer's user directories, and every extra source of the agent
/// is listed as unknown (it depends on the teammate's own setup).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeammateView {
    /// The predicted view. Its entries use the ordinary data model, but
    /// entries listed in [`TeammateView::planned`] are links a teammate's
    /// sync would create: their `location.path` need not exist here.
    /// `pending` is always empty.
    pub view: EffectiveView,
    /// Entries that are links the teammate's sync would create (origin
    /// [`Origin::RepositoryLayer`]).
    pub planned: Vec<EntryId>,
    /// Committed skills whose content is not on this computer (not
    /// downloaded yet), so they could not be inspected. A teammate would
    /// still get them.
    pub not_downloaded: Vec<ManagedSkill>,
    /// Paths where a teammate's sync would place a committed skill's link
    /// but a committed folder already exists. Their sync would refuse to
    /// overwrite it, so the folder is shown instead.
    pub collisions: Vec<PathBuf>,
    /// Entries in the agent's project directories on this computer that
    /// were left out: untracked folders and links, and skillmod's links for
    /// this user.
    pub left_out: Vec<PathBuf>,
}

/// Computes [`TeammateView`]. Reads the file system; never writes.
pub fn compute_teammate_view(inputs: &TeammateViewInputs<'_>) -> Result<TeammateView> {
    let view_inputs = ViewInputs {
        agent: inputs.agent,
        home: inputs.repo_root,
        repo_root: Some(inputs.repo_root),
        start_dir: None,
        managed: inputs.committed,
        ownership: inputs.ownership,
    };
    let (view, teammate) = compute_view_in(&view_inputs, None, Some(inputs))?;
    let extra = teammate.expect("teammate mode returns teammate details");
    Ok(TeammateView {
        view,
        planned: extra.planned,
        not_downloaded: extra.not_downloaded,
        collisions: extra.collisions,
        left_out: extra.left_out,
    })
}

/// Details gathered while computing a teammate view.
#[derive(Default)]
pub(crate) struct TeammateExtra {
    planned: Vec<EntryId>,
    not_downloaded: Vec<ManagedSkill>,
    collisions: Vec<PathBuf>,
    left_out: Vec<PathBuf>,
}

/// True if `path` or anything below it is in `tracked`.
fn is_tracked(tracked: &BTreeSet<PathBuf>, path: &Path) -> bool {
    tracked
        .range(path.to_path_buf()..)
        .next()
        .is_some_and(|first| first.starts_with(path))
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Project => "project",
        Tier::User => "user",
        Tier::Other => "other-source",
    }
}

/// How a read directory's unmanaged entries are attributed.
#[derive(Clone, Debug)]
enum DirKind {
    /// Project directory at the start directory or repository root.
    Project,
    /// Project directory of an ancestor between them.
    Parent(PathBuf),
    /// User directory.
    User,
    /// An inspectable extra source.
    Extra(ExtraSourceKind, String),
}

#[derive(Clone, Debug)]
struct ReadDir {
    path: PathBuf,
    tier: Tier,
    kind: DirKind,
    /// 0 for the start directory, then 1, 2, ... outwards (project tier).
    distance: usize,
}

/// One entry under construction.
struct Draft {
    entry: ViewEntry,
    dir_index: usize,
    order: usize,
    participates: bool,
    /// A link a teammate's sync would create (teammate preview only).
    planned: bool,
}

/// [`compute_view`] with absolute extra-source directories re-rooted under
/// `system_root` (tests use this so they never read the real `/etc`).
///
/// With `teammate`, computes the teammate preview instead (see
/// [`compute_teammate_view`]) and also returns its details.
pub(crate) fn compute_view_in(
    inputs: &ViewInputs<'_>,
    system_root: Option<&Path>,
    teammate: Option<&TeammateViewInputs<'_>>,
) -> Result<(EffectiveView, Option<TeammateExtra>)> {
    let agent = inputs.agent;
    let mut extra = teammate.map(|_| TeammateExtra::default());
    let home = fsutil::canonicalize_lenient(inputs.home);
    let (repo_root, start_dir) = match inputs.repo_root {
        Some(root_in) => {
            let root = fsutil::canonicalize(root_in).map_err(|e| ProjectError::io(root_in, e))?;
            let start = match inputs.start_dir {
                Some(s) => fsutil::canonicalize(s).map_err(|e| ProjectError::io(s, e))?,
                None => root.clone(),
            };
            if !start.starts_with(&root) {
                return Err(ProjectError::EscapesRoot {
                    root,
                    dir: start.display().to_string(),
                });
            }
            (Some(root), Some(start))
        }
        None => (None, None),
    };

    let mut unknown_sources = Vec::new();
    let mut read_dirs: Vec<ReadDir> = Vec::new();
    let mut push_dir = |dir: ReadDir| {
        if !read_dirs.iter().any(|d| d.path == dir.path) {
            read_dirs.push(dir);
        }
    };

    // 1. Directories in precedence order.
    if let (Some(root), Some(start)) = (&repo_root, &start_dir) {
        let mut bases = vec![start.clone()];
        if agent.walks_parents == Fact::Known(true) {
            // Agents walk up to the Git work-tree root, which may be above
            // skillmod's root (a skill.mod in a monorepo sub-directory).
            let top = work_tree_root(root);
            let mut current = start.as_path();
            while current != top.as_path() {
                match current.parent() {
                    Some(parent) if parent.starts_with(&top) => {
                        bases.push(parent.to_path_buf());
                        current = parent;
                    }
                    _ => break,
                }
            }
        }
        for (distance, base) in bases.iter().enumerate() {
            let kind = if base == start || base == root {
                DirKind::Project
            } else {
                DirKind::Parent(base.clone())
            };
            for spec in agent.project_dirs {
                push_dir(ReadDir {
                    path: fsutil::join_slash(base, spec.path),
                    tier: Tier::Project,
                    kind: kind.clone(),
                    distance,
                });
            }
        }
    }
    // A teammate's user directories are on their computer, not this one.
    for spec in agent.user_dirs.iter().filter(|_| teammate.is_none()) {
        push_dir(ReadDir {
            path: fsutil::join_slash(&home, spec.path),
            tier: Tier::User,
            kind: DirKind::User,
            distance: 0,
        });
    }
    if let Fact::Known(sources) = agent.extra_sources {
        for source in sources {
            let directory = if teammate.is_some() {
                // Depends on the teammate's own computer.
                None
            } else {
                source.directory
            };
            let Some(dir) = directory else {
                unknown_sources.push(UnknownSource {
                    kind: source.kind,
                    description: source.description.to_owned(),
                    directory: None,
                });
                continue;
            };
            let path = if let Some(rest) = dir.strip_prefix("~/") {
                fsutil::join_slash(&home, rest)
            } else if let Some(sys) = system_root {
                // Drop a Windows drive (`C:`) so the path stays under `sys`.
                let rest = match dir.split_once(':') {
                    Some((drive, rest)) if drive.len() == 1 => rest,
                    _ => dir,
                };
                fsutil::join_slash(sys, rest)
            } else {
                PathBuf::from(dir)
            };
            push_dir(ReadDir {
                path,
                tier: Tier::Other,
                kind: DirKind::Extra(source.kind, source.description.to_owned()),
                distance: 0,
            });
        }
    }

    // 2. Read every directory.
    let mut drafts: Vec<Draft> = Vec::new();
    let mut nested_skill_folders: Vec<PathBuf> = Vec::new();
    let mut downloaded: BTreeSet<String> = BTreeSet::new();
    // Directories the agent would read but this process cannot.
    let mut unreadable: Vec<(PathBuf, String)> = Vec::new();
    for (dir_index, dir) in read_dirs.iter().enumerate() {
        let first_of_dir = drafts.len();
        if let (Some(teammate), Some(extra)) = (teammate, extra.as_mut()) {
            planned_entries(
                teammate,
                dir,
                dir_index,
                &mut drafts,
                extra,
                &mut downloaded,
            )?;
        }
        let names = match list_names(agent, &dir.path) {
            Ok(names) => names,
            Err(e) if is_missing(&e) && drafts.len() > first_of_dir => Vec::new(),
            Err(e) if is_missing(&e) => continue,
            Err(e) => {
                if let DirKind::Extra(kind, description) = &dir.kind {
                    unknown_sources.push(UnknownSource {
                        kind: *kind,
                        description: format!("{description} (unreadable: {e})"),
                        directory: Some(dir.path.clone()),
                    });
                    continue;
                }
                unreadable.push((dir.path.clone(), e.to_string()));
                continue;
            }
        };
        // (path, directory name, depth below `dir`), depth-first in name
        // order.
        let mut stack: Vec<(PathBuf, String, usize)> = names
            .into_iter()
            .rev()
            .map(|n| (dir.path.join(&n), n, 0))
            .collect();
        while let Some((path, dir_name, depth)) = stack.pop() {
            if agent.recursive_skill_dirs == Fact::Known(true)
                && depth < MAX_SKILL_DIR_DEPTH
                && is_category_folder(&path)
            {
                let children = match list_names(agent, &path) {
                    Ok(children) => children,
                    Err(e) => {
                        unreadable.push((path.clone(), e.to_string()));
                        continue;
                    }
                };
                stack.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|n| (path.join(&n), n, depth + 1)),
                );
                continue;
            }
            let Some(draft) = read_entry(inputs, dir, dir_index, &path, &dir_name, drafts.len())?
            else {
                continue;
            };
            if let (Some(teammate), Some(extra)) = (teammate, extra.as_mut()) {
                let own_link = draft.entry.location.link.is_some()
                    && owned_link(inputs.ownership, &path).is_some();
                if own_link || !is_tracked(teammate.tracked, &path) {
                    extra.left_out.push(path);
                    continue;
                }
                // A committed folder where the teammate's sync would place a
                // link: their sync refuses, and the folder is what they see.
                if let Some(index) = drafts[first_of_dir..]
                    .iter()
                    .position(|d| d.entry.location.path == path)
                {
                    drafts.remove(first_of_dir + index);
                    extra.collisions.push(path.clone());
                }
            }
            if agent.recursive_skill_dirs == Fact::Unknown
                && draft.entry.location.link.is_none()
                && holds_skill_folders(&path)
            {
                nested_skill_folders.push(path.clone());
            }
            drafts.push(draft);
        }
        if teammate.is_some() {
            // Planned links and folders on disk, in name order like a
            // directory listing.
            drafts[first_of_dir..]
                .sort_by(|a, b| a.entry.location.path.cmp(&b.entry.location.path));
        }
    }
    for (index, draft) in drafts.iter_mut().enumerate() {
        draft.order = index;
        draft.entry.id = EntryId(index as u32);
    }
    if let Some(extra) = extra.as_mut() {
        extra.planned = drafts
            .iter()
            .filter(|d| d.planned)
            .map(|d| d.entry.id)
            .collect();
    }

    // Symlink support limits whether linked entries load.
    let link_loaded = match agent.symlinks {
        Fact::Known(SymlinkSupport::Follows) => Loaded::Yes,
        Fact::Known(SymlinkSupport::Ignores) => Loaded::No,
        Fact::Known(SymlinkSupport::Unreliable) | Fact::Unknown => Loaded::Maybe,
    };
    for draft in &mut drafts {
        if draft.entry.location.link.is_some() {
            draft.entry.loaded = min_loaded(draft.entry.loaded, link_loaded);
            if link_loaded == Loaded::No {
                draft.participates = false;
            }
        }
    }

    // 3. Same-name resolution.
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, draft) in drafts.iter().enumerate() {
        if draft.participates {
            groups.entry(draft.entry.name.clone()).or_default().push(i);
        }
    }
    for members in groups.values().filter(|m| m.len() > 1) {
        resolve_group(agent, &read_dirs, &mut drafts, members);
    }

    let entries: Vec<ViewEntry> = drafts.into_iter().map(|d| d.entry).collect();

    // 4. Totals.
    let mut totals = ViewTotals {
        entries: entries.len() as u32,
        ..ViewTotals::default()
    };
    for entry in &entries {
        match entry.status {
            EntryStatus::Active => totals.active += 1,
            EntryStatus::Shadowed { .. } => totals.shadowed += 1,
            EntryStatus::Duplicate { .. } => totals.duplicates += 1,
            EntryStatus::BrokenLink { .. } => totals.broken += 1,
            EntryStatus::Invalid { .. } => totals.invalid += 1,
        }
        match entry.loaded {
            Loaded::Yes => {
                totals.startup_cost.tokens += entry.context_cost.tokens;
                totals.startup_cost_upper.tokens += entry.context_cost.tokens;
            }
            Loaded::Maybe => totals.startup_cost_upper.tokens += entry.context_cost.tokens,
            Loaded::No => {}
        }
    }

    // 5. Caveats and pending managed skills.
    let mut caveats = caveats(agent);
    if !nested_skill_folders.is_empty() {
        let list = nested_skill_folders
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        caveats.push(Caveat {
            fact: AgentFact::RecursiveSkillDirs.field_name().to_owned(),
            message: format!(
                "Whether {} looks for skills inside sub-folders of a skill directory is unknown; these folders have no SKILL.md but contain skills that are not shown: {list}.",
                agent.display_name
            ),
        });
    }
    for (path, error) in unreadable {
        caveats.push(Caveat {
            fact: "unreadable".to_owned(),
            message: format!(
                "{} could not be read ({error}); skills in it are not shown.",
                path.display()
            ),
        });
    }
    let pending = if teammate.is_some() {
        Vec::new()
    } else {
        for skill in inputs.managed {
            if agent.is_reserved_name(skill.name.as_str()) {
                caveats.push(Caveat {
                    fact: "reserved_names".to_owned(),
                    message: format!(
                        "{} never loads a skill named {}, because the name is reserved; skillmod still links it for other agents.",
                        agent.display_name, skill.name
                    ),
                });
            }
        }
        pending_skills(inputs, &entries, repo_root.as_deref(), &home)
    };

    let view = EffectiveView {
        agent: AgentId::new(agent.id),
        agent_name: agent.display_name.to_owned(),
        repo_root,
        start_dir,
        read_dirs: read_dirs.into_iter().map(|d| d.path).collect(),
        entries,
        totals,
        unknown_sources,
        caveats,
        pending,
    };
    Ok((view, extra))
}

/// Adds the links a teammate's sync would create in `dir` (if it is one of
/// the link directories) as planned entries.
fn planned_entries(
    teammate: &TeammateViewInputs<'_>,
    dir: &ReadDir,
    dir_index: usize,
    drafts: &mut Vec<Draft>,
    extra: &mut TeammateExtra,
    downloaded: &mut BTreeSet<String>,
) -> Result<()> {
    if dir.tier != Tier::Project
        || !teammate
            .link_dirs
            .iter()
            .any(|d| fsutil::same_dir(d, &dir.path) || d == &dir.path)
    {
        return Ok(());
    }
    for skill in teammate.committed {
        let name = skill.name.as_str();
        if !skill.target.is_dir() {
            if downloaded.insert(name.to_owned()) {
                extra.not_downloaded.push(skill.clone());
            }
            continue;
        }
        downloaded.insert(name.to_owned());
        let doc = read_skill_dir(&skill.target, NameCheck::Skip)?;
        let missing_file = doc.violations.contains(&SpecViolation::MissingFile);
        let (status, loaded) = if doc.is_valid() {
            (EntryStatus::Active, Loaded::Yes)
        } else {
            (
                EntryStatus::Invalid {
                    violations: doc.violations.clone(),
                },
                if missing_file {
                    Loaded::No
                } else {
                    Loaded::Maybe
                },
            )
        };
        let order = drafts.len();
        drafts.push(Draft {
            entry: ViewEntry {
                id: EntryId(order as u32),
                name: name.to_owned(),
                description: doc.description.clone(),
                origin: Origin::RepositoryLayer,
                location: Location {
                    read_dir: dir.path.clone(),
                    path: dir.path.join(name),
                    tier: dir.tier,
                    link: Some(LinkInfo {
                        target: skill.target.clone(),
                        target_exists: true,
                        repo: Some(skill.source.repo.clone()),
                        version: skill.source.version.clone(),
                        dir: Some(skill.source.dir.clone()),
                    }),
                },
                status,
                loaded,
                context_cost: if missing_file {
                    TokenEstimate::default()
                } else {
                    estimate_context_cost(name, doc.description.as_deref().unwrap_or(""))
                },
            },
            dir_index,
            order,
            participates: !missing_file,
            planned: true,
        });
    }
    Ok(())
}

/// How deep [`AgentSpec::recursive_skill_dirs`] agents are followed into
/// category folders.
const MAX_SKILL_DIR_DEPTH: usize = 8;

/// The non-hidden entry names of `dir` the agent may treat as skills, sorted.
fn list_names(agent: &AgentSpec, dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for item in fs::read_dir(dir)? {
        let name = item?.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && !agent.is_reserved_name(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// True for a real (not linked) directory without `SKILL.md`: a category
/// folder to agents that search skill directories recursively.
fn is_category_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        && fs::symlink_metadata(path.join(SKILL_FILE)).is_err()
}

/// True if `path` is a category folder with at least one immediate
/// sub-directory holding `SKILL.md`.
fn holds_skill_folders(path: &Path) -> bool {
    is_category_folder(path)
        && fs::read_dir(path).is_ok_and(|items| {
            items
                .flatten()
                .any(|item| item.path().join(SKILL_FILE).is_file())
        })
}

/// Builds the entry for `path`, or `None` if it is not a skill candidate
/// (a regular file, or a link to a file).
fn read_entry(
    inputs: &ViewInputs<'_>,
    dir: &ReadDir,
    dir_index: usize,
    path: &Path,
    dir_name: &str,
    order: usize,
) -> Result<Option<Draft>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if is_missing(&e) => return Ok(None),
        Err(e) => return Err(ProjectError::io(path, e)),
    };
    let is_link = fsutil::is_link(&meta);
    let mut link = None;
    let mut broken_target = None;
    if is_link {
        let raw = read_dir_link(path)?.unwrap_or_default();
        let resolved = resolve_link_target(path, &raw);
        let target_exists = match fs::metadata(path) {
            Ok(m) if m.is_dir() => true,
            Ok(_) => return Ok(None), // a link to a file is not a skill
            Err(_) => false,
        };
        if !target_exists {
            broken_target = Some(resolved);
        }
        link = Some(LinkInfo {
            target: raw,
            target_exists,
            repo: None,
            version: None,
            dir: None,
        });
    } else if !meta.is_dir() {
        return Ok(None);
    }

    let doc = if broken_target.is_some() {
        SkillDoc::default()
    } else {
        match read_skill_dir(path, NameCheck::MatchDirectory) {
            Ok(doc) => doc,
            // The agent cannot read it either; show it rather than fail.
            Err(ProjectError::Io { source, .. }) => SkillDoc {
                violations: vec![SpecViolation::Unreadable {
                    message: source.to_string(),
                }],
                ..SkillDoc::default()
            },
            Err(e) => return Err(e),
        }
    };

    // Origin: a link is managed only if an ownership record says skillmod
    // created it and it still points where skillmod left it.
    let mut origin = match &dir.kind {
        DirKind::Project => Origin::UnmanagedProject,
        DirKind::Parent(base) => Origin::ParentDirectory { dir: base.clone() },
        DirKind::User => Origin::UnmanagedUser,
        DirKind::Extra(ExtraSourceKind::Plugin, _) => Origin::Plugin,
        DirKind::Extra(_, description) => Origin::Other {
            source: description.clone(),
        },
    };
    if is_link && let Some((kind, owned_target)) = owned_link(inputs.ownership, path) {
        let raw = link.as_ref().map(|l| l.target.clone()).unwrap_or_default();
        if fsutil::same_dir(&resolve_link_target(path, &raw), &owned_target) {
            let managed = find_managed(inputs.managed, kind, dir_name, &owned_target);
            origin = match (managed, kind) {
                (Some(m), _) => managed_origin(m.origin),
                (None, ScopeKind::Repository) => Origin::RepositoryLayer,
                (None, ScopeKind::User) => Origin::UserLayer,
            };
            if let (Some(m), Some(info)) = (managed, link.as_mut()) {
                info.repo = Some(m.source.repo.clone());
                info.version = m.source.version.clone();
                info.dir = Some(m.source.dir.clone());
            }
        }
    }

    // A local replacement whose skill directory is itself in a projection
    // directory: skillmod creates no link there, but it is the managed skill.
    if !is_link {
        let layer = match &dir.kind {
            DirKind::Project => Some(ScopeKind::Repository),
            DirKind::User => Some(ScopeKind::User),
            _ => None,
        };
        if let Some(m) = layer.and_then(|kind| native_managed(inputs.managed, kind, dir_name, path))
        {
            origin = managed_origin(m.origin);
        }
    }

    let missing_file = doc.violations.iter().any(|v| {
        matches!(
            v,
            SpecViolation::MissingFile | SpecViolation::Unreadable { .. }
        )
    });
    let (status, loaded) = if let Some(target) = &broken_target {
        (
            EntryStatus::BrokenLink {
                target: target.clone(),
            },
            Loaded::No,
        )
    } else if !doc.is_valid() {
        (
            EntryStatus::Invalid {
                violations: doc.violations.clone(),
            },
            if missing_file {
                Loaded::No
            } else {
                Loaded::Maybe
            },
        )
    } else {
        (EntryStatus::Active, Loaded::Yes)
    };
    let name = doc.name.clone().unwrap_or_else(|| dir_name.to_owned());
    let context_cost = if broken_target.is_some() || missing_file {
        TokenEstimate::default()
    } else {
        estimate_context_cost(&name, doc.description.as_deref().unwrap_or(""))
    };
    Ok(Some(Draft {
        entry: ViewEntry {
            id: EntryId(order as u32),
            name,
            description: doc.description.clone(),
            origin,
            location: Location {
                read_dir: dir.path.clone(),
                path: path.to_path_buf(),
                tier: dir.tier,
                link,
            },
            status,
            loaded,
            context_cost,
        },
        dir_index,
        order,
        participates: broken_target.is_none() && !missing_file,
        planned: false,
    }))
}

/// The scope kind and recorded target if some ownership record owns `path`.
fn owned_link(records: &[Ownership], path: &Path) -> Option<(ScopeKind, PathBuf)> {
    for record in records {
        for (rel, target) in &record.links {
            if fsutil::join_slash(&record.root, rel) == path {
                return Some((record.kind, target.clone()));
            }
        }
    }
    None
}

fn find_managed<'a>(
    managed: &'a [ManagedSkill],
    kind: ScopeKind,
    dir_name: &str,
    owned_target: &Path,
) -> Option<&'a ManagedSkill> {
    let in_scope = |m: &&ManagedSkill| {
        m.name.as_str() == dir_name
            && match kind {
                ScopeKind::Repository => matches!(
                    m.origin,
                    ManagedOrigin::RepositoryLayer | ManagedOrigin::LocalLayer
                ),
                ScopeKind::User => m.origin == ManagedOrigin::UserLayer,
            }
    };
    managed
        .iter()
        .filter(in_scope)
        .find(|m| fsutil::same_dir(&m.target, owned_target))
        .or_else(|| managed.iter().find(in_scope))
}

/// The managed skill whose target *is* the real directory `path`.
fn native_managed<'a>(
    managed: &'a [ManagedSkill],
    kind: ScopeKind,
    dir_name: &str,
    path: &Path,
) -> Option<&'a ManagedSkill> {
    managed.iter().find(|m| {
        m.name.as_str() == dir_name
            && match kind {
                ScopeKind::Repository => matches!(
                    m.origin,
                    ManagedOrigin::RepositoryLayer | ManagedOrigin::LocalLayer
                ),
                ScopeKind::User => m.origin == ManagedOrigin::UserLayer,
            }
            && fsutil::same_dir(&m.target, path)
    })
}

/// The Git work-tree root containing `dir`: the nearest directory, from
/// `dir` up, holding a `.git` entry (a directory, or a file in a linked
/// worktree or submodule). `dir` itself if there is none.
fn work_tree_root(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|d| fs::symlink_metadata(d.join(".git")).is_ok())
        .unwrap_or(dir)
        .to_path_buf()
}

fn managed_origin(origin: ManagedOrigin) -> Origin {
    match origin {
        ManagedOrigin::RepositoryLayer => Origin::RepositoryLayer,
        ManagedOrigin::LocalLayer => Origin::LocalLayer,
        ManagedOrigin::UserLayer => Origin::UserLayer,
    }
}

fn loaded_rank(l: Loaded) -> u8 {
    match l {
        Loaded::No => 0,
        Loaded::Maybe => 1,
        Loaded::Yes => 2,
    }
}

fn min_loaded(a: Loaded, b: Loaded) -> Loaded {
    if loaded_rank(a) <= loaded_rank(b) {
        a
    } else {
        b
    }
}

/// Applies the agent's clash rule to entries sharing a name (`members` in
/// precedence-enumeration order).
fn resolve_group(agent: &AgentSpec, dirs: &[ReadDir], drafts: &mut [Draft], members: &[usize]) {
    let ids: Vec<EntryId> = members.iter().map(|&i| drafts[i].entry.id).collect();
    let same_target = {
        let mut reals = members
            .iter()
            .map(|&i| fsutil::canonicalize(&drafts[i].entry.location.path).ok());
        let first = reals.next().flatten();
        first.is_some() && reals.all(|r| r == first)
    };
    let others_of = |id: EntryId| ids.iter().copied().filter(|o| *o != id).collect::<Vec<_>>();
    let mark_duplicates =
        |drafts: &mut [Draft], resolution: DuplicateResolution, from: &[usize]| {
            for &i in from {
                let draft = &mut drafts[i];
                if resolution != DuplicateResolution::LoadsAll {
                    draft.entry.loaded = min_loaded(draft.entry.loaded, Loaded::Maybe);
                }
                if draft.entry.status == EntryStatus::Active {
                    draft.entry.status = EntryStatus::Duplicate {
                        others: others_of(draft.entry.id),
                        resolution,
                        same_target,
                    };
                }
            }
        };

    match agent.clash_rule {
        Fact::Known(ClashRule::Precedence { tiers }) => {
            let tier_rank = |t: Tier| tiers.iter().position(|x| *x == t).unwrap_or(tiers.len());
            let rank = |i: usize| (tier_rank(drafts[i].entry.location.tier), drafts[i].order);
            let winner = *members.iter().min_by_key(|&&i| rank(i)).expect("non-empty");
            let winner_id = drafts[winner].entry.id;
            let winner_tier = drafts[winner].entry.location.tier;
            let winner_dir = drafts[winner].dir_index;
            let winner_loaded = drafts[winner].entry.loaded;
            let mut same_dir_losers = Vec::new();
            let mut depth_duplicates = Vec::new();
            for &i in members.iter().filter(|&&i| i != winner) {
                let loser_dir = drafts[i].dir_index;
                if loser_dir == winner_dir {
                    // Two directories in one skill directory declaring the
                    // same name: the table does not say which wins.
                    same_dir_losers.push(i);
                    continue;
                }
                let loser_tier = drafts[i].entry.location.tier;
                let rule = if loser_tier != winner_tier {
                    ShadowRule::Tier {
                        winner: winner_tier,
                        loser: loser_tier,
                    }
                } else if dirs[loser_dir].distance != dirs[winner_dir].distance {
                    match agent.parent_clash {
                        Fact::Known(ParentClash::NearerWins) => ShadowRule::NearerDirectory,
                        Fact::Known(ParentClash::AllLoad) => {
                            depth_duplicates.push(i);
                            continue;
                        }
                        Fact::Unknown => {
                            same_dir_losers.push(i);
                            continue;
                        }
                    }
                } else {
                    ShadowRule::DirectoryOrder
                };
                let draft = &mut drafts[i];
                // If the winner may not load (it is invalid), the loser
                // might.
                let cap = if winner_loaded == Loaded::Yes {
                    Loaded::No
                } else {
                    Loaded::Maybe
                };
                draft.entry.loaded = min_loaded(draft.entry.loaded, cap);
                if draft.entry.status == EntryStatus::Active {
                    draft.entry.status = EntryStatus::Shadowed {
                        winner: winner_id,
                        rule,
                    };
                }
            }
            mark_duplicates(drafts, DuplicateResolution::LoadsAll, &depth_duplicates);
            mark_duplicates(drafts, DuplicateResolution::Unknown, &same_dir_losers);
        }
        Fact::Known(ClashRule::ShowsAll) => {
            mark_duplicates(drafts, DuplicateResolution::LoadsAll, &members[1..]);
        }
        Fact::Known(ClashRule::VariesBySurface) => {
            mark_duplicates(drafts, DuplicateResolution::VariesBySurface, &members[1..]);
        }
        Fact::Unknown => {
            mark_duplicates(drafts, DuplicateResolution::Unknown, &members[1..]);
        }
    }
}

fn caveats(agent: &AgentSpec) -> Vec<Caveat> {
    let name = agent.display_name;
    let mut out = Vec::new();
    if agent.walks_parents == Fact::Unknown {
        out.push(Caveat {
            fact: "walks_parents".to_owned(),
            message: format!(
                "Whether {name} also reads skill directories of parent directories up to the repository root is unknown; only the start directory's skill directories are shown."
            ),
        });
    }
    if agent.walks_parents == Fact::Known(true) && agent.parent_clash == Fact::Unknown {
        out.push(Caveat {
            fact: AgentFact::ParentClash.field_name().to_owned(),
            message: format!(
                "How {name} resolves skills with the same name in the start directory and its parent directories is unknown; such skills are shown as duplicates."
            ),
        });
    }
    if agent.clash_rule == Fact::Unknown {
        out.push(Caveat {
            fact: "clash_rule".to_owned(),
            message: format!(
                "How {name} resolves skills with the same name is unknown; same-name skills are shown as duplicates."
            ),
        });
    }
    match agent.symlinks {
        Fact::Unknown => out.push(Caveat {
            fact: "symlinks".to_owned(),
            message: format!(
                "Whether {name} follows symlinked skill directories is unknown; linked skills, including skillmod's, may not load."
            ),
        }),
        Fact::Known(SymlinkSupport::Unreliable) => out.push(Caveat {
            fact: "symlinks".to_owned(),
            message: format!(
                "{name}'s support for symlinked skill directories has been unreliable; linked skills, including skillmod's, may not load."
            ),
        }),
        Fact::Known(SymlinkSupport::Ignores) => out.push(Caveat {
            fact: "symlinks".to_owned(),
            message: format!("{name} ignores symlinked skill directories; linked skills do not load."),
        }),
        Fact::Known(SymlinkSupport::Follows) => {}
    }
    if agent.extra_sources.known().is_none() {
        out.push(Caveat {
            fact: "extra_sources".to_owned(),
            message: format!(
                "Whether {name} loads skills from other sources (built-in, plugins, extensions, or managed skills) is unknown; such skills are not shown."
            ),
        });
    }
    out
}

/// Managed skills without a link to their target where the agent reads.
fn pending_skills(
    inputs: &ViewInputs<'_>,
    entries: &[ViewEntry],
    repo_root: Option<&Path>,
    home: &Path,
) -> Vec<PendingSkill> {
    let mut out = Vec::new();
    for skill in inputs.managed {
        let (base, dir_base, kind) = match skill.origin {
            ManagedOrigin::RepositoryLayer | ManagedOrigin::LocalLayer => match repo_root {
                Some(root) => (root, DirBase::Project, ScopeKind::Repository),
                None => continue,
            },
            ManagedOrigin::UserLayer => (home, DirBase::Home, ScopeKind::User),
        };
        let linked = entries.iter().any(|e| {
            e.location.path.file_name().and_then(|n| n.to_str()) == Some(skill.name.as_str())
                && match e.location.link.as_ref() {
                    Some(l) => {
                        l.target_exists
                            && fsutil::same_dir(
                                &resolve_link_target(&e.location.path, &l.target),
                                &skill.target,
                            )
                    }
                    // A replacement directory inside a projection directory.
                    None => fsutil::same_dir(&e.location.path, &skill.target),
                }
        });
        // The agent never lists a reserved name, so there is no entry to
        // find; that is reported as a caveat instead.
        if linked || inputs.agent.is_reserved_name(skill.name.as_str()) {
            continue;
        }
        // Prefer the agent directory skillmod already projects into.
        let dirs = inputs.agent.dirs(dir_base);
        let projected = dirs.iter().find(|d| {
            inputs.ownership.iter().any(|o| {
                o.kind == kind
                    && o.root == base
                    && o.links
                        .keys()
                        .any(|rel| rel.rsplit_once('/').map(|(p, _)| p) == Some(d.path))
            })
        });
        let Some(dir) = projected.or(dirs.first()) else {
            continue;
        };
        out.push(PendingSkill {
            skill: skill.clone(),
            expected_at: fsutil::join_slash(base, dir.path).join(skill.name.as_str()),
        });
    }
    out
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
