//! View models: plain Rust built from core types, unit-tested without a
//! window (architecture.md "App tests").
//!
//! Nothing here decides a domain fact. Statuses, winners, rules, pending
//! skills, turned-off and replaced mappings, and errors all come from
//! `skillmod-core`; this module only maps them to the UX spec's groups,
//! words, icons, and counts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use skillmod_core::EntryAction;
use skillmod_core::ErrorKind;
use skillmod_core::ErrorReport;
use skillmod_core::RepoView;
use skillmod_core::ops::list::{Listing, SkillState};
use skillmod_core::project::agents::{
    AgentFact, AgentSpec, ClashRule, ExtraSourceKind, Fact, ParentClash, SymlinkSupport, Tier,
};
use skillmod_core::project::skill::SpecViolation;
use skillmod_core::project::view::{
    EntryId, EntryStatus, Loaded, Origin, PendingSkill, ShadowRule, ViewEntry,
};
use skillmod_core::store::Layer;
use skillmod_core::workspace::WorkspaceSnapshot;

use crate::format;

// ---------------------------------------------------------------------------
// Groups ("who gets it")

/// The five fixed groups of §5.5, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GroupKind {
    /// Committed `skill.mod`.
    Team,
    /// `skill.local.mod`.
    OnlyMe,
    /// User layer.
    MeEverywhere,
    /// Unmanaged entries.
    Found,
    /// Places Skillmod can't inspect.
    CantInspect,
}

impl GroupKind {
    /// Group header text (uppercase in the UI).
    pub fn title(self) -> &'static str {
        match self {
            GroupKind::Team => "TEAM",
            GroupKind::OnlyMe => "ONLY ME HERE",
            GroupKind::MeEverywhere => "ME EVERYWHERE",
            GroupKind::Found => "FOUND IN FOLDERS",
            GroupKind::CantInspect => "CAN'T BE INSPECTED",
        }
    }

    /// Sentence-case label used inside sentences.
    pub fn label(self) -> &'static str {
        match self {
            GroupKind::Team => "Team",
            GroupKind::OnlyMe => "Only me here",
            GroupKind::MeEverywhere => "Me everywhere",
            GroupKind::Found => "Found in folders",
            GroupKind::CantInspect => "Can't be inspected",
        }
    }

    /// Icon (§12.6 origin icons).
    pub fn icon(self) -> &'static str {
        match self {
            GroupKind::Team => "users",
            GroupKind::OnlyMe => "user",
            GroupKind::MeEverywhere => "globe",
            GroupKind::Found => "folder",
            GroupKind::CantInspect => "circle-help",
        }
    }

    /// Scope-menu choice for this group.
    pub fn scope(self) -> ScopeFilter {
        match self {
            GroupKind::Team => ScopeFilter::Team,
            GroupKind::OnlyMe => ScopeFilter::OnlyMe,
            GroupKind::MeEverywhere => ScopeFilter::MeEverywhere,
            GroupKind::Found => ScopeFilter::Found,
            GroupKind::CantInspect => ScopeFilter::CantInspect,
        }
    }
}

/// Which group an origin belongs to.
pub fn group_of(origin: &Origin) -> GroupKind {
    match origin {
        Origin::RepositoryLayer => GroupKind::Team,
        Origin::LocalLayer => GroupKind::OnlyMe,
        Origin::UserLayer => GroupKind::MeEverywhere,
        Origin::UnmanagedProject
        | Origin::UnmanagedUser
        | Origin::ParentDirectory { .. }
        | Origin::Other { .. } => GroupKind::Found,
        Origin::Plugin => GroupKind::CantInspect,
    }
}

/// Group of a manifest layer.
pub fn group_of_layer(layer: Layer) -> GroupKind {
    match layer {
        Layer::Repository => GroupKind::Team,
        Layer::Local => GroupKind::OnlyMe,
        Layer::User => GroupKind::MeEverywhere,
    }
}

/// The manifest file name a layer is stored in, for secondary text.
pub fn layer_file(layer: Layer) -> &'static str {
    match layer {
        Layer::Repository => "skill.mod",
        Layer::Local => "skill.local.mod",
        Layer::User => "your skills",
    }
}

// ---------------------------------------------------------------------------
// Filters (§5.4)

/// The scope menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ScopeFilter {
    /// Everything.
    #[default]
    All,
    /// Only rows that need attention.
    NeedsAttention,
    /// One group.
    Team,
    /// One group.
    OnlyMe,
    /// One group.
    MeEverywhere,
    /// One group.
    Found,
    /// One group.
    CantInspect,
}

impl ScopeFilter {
    /// Menu label.
    pub fn label(self) -> &'static str {
        match self {
            ScopeFilter::All => "All",
            ScopeFilter::NeedsAttention => "Needs attention",
            ScopeFilter::Team => "Team",
            ScopeFilter::OnlyMe => "Only me here",
            ScopeFilter::MeEverywhere => "Me everywhere",
            ScopeFilter::Found => "Found in folders",
            ScopeFilter::CantInspect => "Can't be inspected",
        }
    }

    /// Menu order.
    pub const MENU: [ScopeFilter; 7] = [
        ScopeFilter::All,
        ScopeFilter::NeedsAttention,
        ScopeFilter::Team,
        ScopeFilter::OnlyMe,
        ScopeFilter::MeEverywhere,
        ScopeFilter::Found,
        ScopeFilter::CantInspect,
    ];
}

/// Toolbar state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    /// Filter field text.
    pub query: String,
    /// Scope menu.
    pub scope: ScopeFilter,
    /// `Show skills not loaded`.
    pub show_not_loaded: bool,
    /// Only these skill names (`Show Affected Skills`, `Show Them`).
    pub only: Option<BTreeSet<String>>,
    /// Which banner set `only` (its button then reads `Show All`).
    pub only_from: Option<OnlyFrom>,
}

/// The banner whose button filtered the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnlyFrom {
    /// *Sync partly failed*'s `Show Affected Skills`.
    PartlyFailed,
    /// *Offline*'s `Show Them`.
    Offline,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            query: String::new(),
            scope: ScopeFilter::All,
            show_not_loaded: true,
            only: None,
            only_from: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Statuses (§2, §12.5)

/// Status color role (§12.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Primary text.
    Normal,
    /// Secondary text.
    Muted,
    /// Warning.
    Warn,
    /// Danger.
    Danger,
    /// Accent.
    Accent,
    /// Informational.
    Info,
    /// OK (inspector only).
    Ok,
}

/// Row status (UI terms).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowStatus {
    /// Active.
    Loaded,
    /// Shadowed by an agent rule.
    Hidden,
    /// Team mapping replaced by an Only me here mapping (Skillmod's rule).
    ReplacedForYou,
    /// Team skill turned off by a local `disable`.
    TurnedOff,
    /// Declared, not linked yet.
    WaitingForSync,
    /// Placement failed.
    CouldntBePlaced,
    /// Team checksum missing.
    WaitingForOk,
    /// Seen twice, fixable.
    LoadedTwice,
    /// Same name as a Me everywhere skill; the agent loads both.
    SameNameAsMine,
    /// Seen twice because of Skillmod's own placement.
    LoadedTwiceExpected,
    /// The winner of a pair the agent shows both of.
    BothShown,
    /// Broken link.
    BrokenLink,
    /// Invalid `SKILL.md`.
    FormatProblem,
    /// A place Skillmod can't inspect.
    CantInspect,
}

impl RowStatus {
    /// Icon (§12.5); `None` for Loaded rows.
    pub fn icon(&self) -> Option<&'static str> {
        Some(match self {
            RowStatus::Loaded => return None,
            RowStatus::Hidden => "eye-off",
            RowStatus::ReplacedForYou => "replace",
            RowStatus::TurnedOff => "circle-slash",
            RowStatus::WaitingForSync => "clock",
            RowStatus::CouldntBePlaced => "circle-x",
            RowStatus::WaitingForOk => "shield-question",
            RowStatus::LoadedTwice
            | RowStatus::LoadedTwiceExpected
            | RowStatus::BothShown
            | RowStatus::SameNameAsMine => "copy",
            RowStatus::BrokenLink => "unlink",
            RowStatus::FormatProblem => "triangle-alert",
            RowStatus::CantInspect => "circle-help",
        })
    }

    /// Status color (§12.5).
    pub fn tone(&self) -> Tone {
        match self {
            RowStatus::Loaded => Tone::Normal,
            RowStatus::Hidden
            | RowStatus::LoadedTwice
            | RowStatus::SameNameAsMine
            | RowStatus::WaitingForOk
            | RowStatus::BothShown => Tone::Warn,
            RowStatus::CouldntBePlaced | RowStatus::BrokenLink | RowStatus::FormatProblem => {
                Tone::Danger
            }
            RowStatus::ReplacedForYou
            | RowStatus::TurnedOff
            | RowStatus::WaitingForSync
            | RowStatus::LoadedTwiceExpected
            | RowStatus::CantInspect => Tone::Muted,
        }
    }

    /// Accessible status phrase.
    pub fn phrase(&self) -> &'static str {
        match self {
            RowStatus::Loaded => "loaded",
            RowStatus::Hidden => "hidden",
            RowStatus::ReplacedForYou => "replaced for you",
            RowStatus::TurnedOff => "turned off",
            RowStatus::WaitingForSync => "waiting for sync",
            RowStatus::CouldntBePlaced => "couldn't be placed",
            RowStatus::WaitingForOk => "waiting for your OK",
            RowStatus::LoadedTwice => "loaded twice",
            RowStatus::SameNameAsMine => "same name as a Me everywhere skill",
            RowStatus::LoadedTwiceExpected => "seen twice (expected)",
            RowStatus::BothShown => "loaded, same name as another skill",
            RowStatus::BrokenLink => "broken link",
            RowStatus::FormatProblem => "format problem",
            RowStatus::CantInspect => "can't be inspected",
        }
    }

    /// Whether the name is dimmed (§12.5).
    pub fn dimmed(&self) -> bool {
        matches!(
            self,
            RowStatus::TurnedOff
                | RowStatus::WaitingForSync
                | RowStatus::CouldntBePlaced
                | RowStatus::WaitingForOk
                | RowStatus::ReplacedForYou
                | RowStatus::Hidden
        )
    }

    /// Rows hidden by `Show skills not loaded` off (§5.4).
    pub fn hideable(&self) -> bool {
        matches!(
            self,
            RowStatus::Hidden
                | RowStatus::ReplacedForYou
                | RowStatus::TurnedOff
                | RowStatus::WaitingForSync
        )
    }

    /// Sort rank within a group (§5.5: problems first).
    fn rank(&self) -> u8 {
        match self {
            RowStatus::CouldntBePlaced => 0,
            RowStatus::BrokenLink => 1,
            RowStatus::FormatProblem => 2,
            RowStatus::WaitingForOk => 3,
            RowStatus::LoadedTwice | RowStatus::BothShown | RowStatus::SameNameAsMine => 4,
            RowStatus::Hidden => 5,
            _ => 6,
        }
    }
}

/// Kinds counted in the attention banner, in banner order (§5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Attention {
    /// Couldn't be placed.
    CouldntBePlaced,
    /// Waiting for your OK.
    WaitingForOk,
    /// Broken link.
    BrokenLink,
    /// Format problem.
    FormatProblem,
    /// Hidden.
    Hidden,
    /// Loaded twice (fixable).
    LoadedTwice,
    /// Same name as a Me everywhere skill, shown both.
    SameNameAsMine,
}

impl Attention {
    fn phrase(self, n: usize) -> String {
        match self {
            Attention::CouldntBePlaced => format!("{n} couldn't be placed"),
            Attention::WaitingForOk => format!("{n} waiting for your OK"),
            Attention::BrokenLink => format!(
                "{n} {}",
                if n == 1 {
                    "broken link"
                } else {
                    "broken links"
                }
            ),
            Attention::FormatProblem => {
                format!(
                    "{n} {}",
                    if n == 1 {
                        "format problem"
                    } else {
                        "format problems"
                    }
                )
            }
            Attention::Hidden => format!("{n} hidden"),
            Attention::LoadedTwice => format!("{n} loaded twice"),
            Attention::SameNameAsMine => format!("{n} same name as a Me everywhere skill"),
        }
    }

    fn danger(self) -> bool {
        matches!(
            self,
            Attention::CouldntBePlaced | Attention::BrokenLink | Attention::FormatProblem
        )
    }
}

// ---------------------------------------------------------------------------
// Rows

/// What a row refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowRef {
    /// An effective-view entry.
    Entry(EntryId),
    /// A managed skill not linked yet.
    Pending(Box<PendingSkill>),
    /// A team mapping that is not in the view (turned off or replaced).
    Mapping {
        /// Skill name.
        name: String,
        /// Repository identity.
        repo: String,
        /// Directory in the repository.
        dir: String,
        /// Layer of the mapping.
        layer: Layer,
    },
    /// A place Skillmod can't inspect (index into `unknown_sources`).
    Unknown(usize),
}

/// One row of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Durable selection key (survives recomputation and agent switches).
    pub key: String,
    /// What it refers to.
    pub refers: RowRef,
    /// Group.
    pub group: GroupKind,
    /// Skill name (or place label).
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Status.
    pub status: RowStatus,
    /// Right column main text.
    pub right: String,
    /// Right column color.
    pub right_tone: Tone,
    /// Right column icon (pencil for local folders).
    pub right_icon: Option<&'static str>,
    /// Appended suffixes, e.g. ` · may not follow link`.
    pub suffixes: Vec<(String, Tone, Option<&'static str>)>,
    /// Tooltip on the right column (full identity, version details).
    pub right_tooltip: Option<String>,
    /// Counts as loaded in the summary and group header.
    pub loaded: bool,
    /// Counts as "not loaded" in the group header.
    pub not_loaded: bool,
    /// Attention kind, if it needs attention.
    pub attention: Option<Attention>,
    /// Accessible label (§13.4).
    pub a11y: String,
    /// Path on disk (for Reveal / Open), if any.
    pub path: Option<PathBuf>,
    /// The entry is a Skillmod link (for the symlink caveat).
    pub skillmod_link: bool,
    /// Italic label (Can't be inspected).
    pub italic: bool,
}

/// A group in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// Which group.
    pub kind: GroupKind,
    /// Secondary header text.
    pub secondary: String,
    /// Loaded entries in the whole group (unfiltered).
    pub loaded: usize,
    /// Not-loaded entries in the whole group (unfiltered).
    pub not_loaded: usize,
    /// For Can't be inspected: number of places.
    pub places: usize,
    /// Visible rows after filtering.
    pub rows: Vec<Row>,
    /// Empty-state body for the Team group.
    pub empty_body: Option<String>,
}

impl Group {
    /// Header count text: `{n} loaded` + ` · {m} not loaded`, or
    /// `{k} places` (§5.5).
    pub fn count_text(&self) -> String {
        if self.kind == GroupKind::CantInspect {
            return format::plural(self.places, "place", "places");
        }
        let mut text = format!("{} loaded", self.loaded);
        if self.not_loaded > 0 {
            text.push_str(&format!(" · {} not loaded", self.not_loaded));
        }
        text
    }
}

/// An info line under the summary (§5.3.1, §5.3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoLine {
    /// Expected duplicates.
    ExpectedDuplicates {
        /// Line text.
        text: String,
        /// `Why?` popover text.
        why: String,
    },
    /// Symlink caveat.
    Symlinks {
        /// Line text.
        text: String,
    },
}

/// The attention banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionBanner {
    /// `⚠  3 things need attention: 1 hidden, …`
    pub text: String,
    /// Danger (else warning).
    pub danger: bool,
    /// Number of entries.
    pub count: usize,
}

/// Summary line (§5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// First line.
    pub first: String,
    /// Tooltip for the `ⓘ` after "should load".
    pub should_load_tooltip: Option<String>,
    /// Second line (tokens), without the inspectable-places sentence.
    pub second: String,
    /// ` Plus skills from {k} places Skillmod can't inspect.`
    pub places: Option<String>,
    /// `{m} changes waiting for sync.`
    pub pending: Option<String>,
}

/// Empty-state of the whole Skills tab (§5.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
}

/// Everything the Skills tab shows for one agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsScreen {
    /// Agent display name.
    pub agent: String,
    /// Summary.
    pub summary: Summary,
    /// Info lines.
    pub info: Vec<InfoLine>,
    /// Attention banner.
    pub attention: Option<AttentionBanner>,
    /// Groups (empty groups omitted, except Team in repositories).
    pub groups: Vec<Group>,
    /// Loaded total (sum of group counts).
    pub loaded: usize,
    /// Number of rows hidden by `Show skills not loaded` off.
    pub hidden_not_loaded: usize,
    /// Line at the end when rows are hidden.
    pub hidden_line: Option<String>,
    /// Message when the filter matches nothing.
    pub no_match: Option<String>,
    /// Whole-tab empty state.
    pub empty: Option<EmptyState>,
    /// Rows changed pending a sync.
    pub pending_changes: usize,
}

impl SkillsScreen {
    /// All visible rows in display order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.groups.iter().flat_map(|g| g.rows.iter())
    }

    /// The visible row with `key`.
    pub fn row(&self, key: &str) -> Option<&Row> {
        self.rows().find(|r| r.key == key)
    }
}

// ---------------------------------------------------------------------------
// Inputs

/// Which workspace a screen is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsKind {
    /// A repository.
    Repo {
        /// Folder name.
        name: String,
        /// Root.
        root: PathBuf,
    },
    /// Me everywhere.
    User,
}

impl WsKind {
    /// True for Me everywhere.
    pub fn is_user(&self) -> bool {
        matches!(self, WsKind::User)
    }
}

/// Facts read from the manifests core parsed (display only).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManifestFacts {
    /// `replace` lines: repo → (layer, local dir as written).
    pub replaces: BTreeMap<String, (Layer, String)>,
    /// Whether `skill.mod` exists.
    pub has_team_file: bool,
    /// Number of `map` lines in `skill.mod`.
    pub team_maps: usize,
    /// Declarations: (layer, repo) → (version, url).
    pub repos: BTreeMap<(Layer, String), (String, String)>,
    /// `disable` lines: (layer, name).
    pub disables: Vec<(Layer, String)>,
    /// Parse errors per layer: (layer, line, message).
    pub errors: Vec<(Layer, Option<u32>, String)>,
    /// `map` lines: (layer, repo, dir).
    pub maps: Vec<(Layer, String, String)>,
}

impl ManifestFacts {
    /// Extracts the facts from a snapshot.
    pub fn from_snapshot(snapshot: &WorkspaceSnapshot) -> Self {
        let mut facts = ManifestFacts::default();
        for layer in &snapshot.layers {
            let doc = &layer.document;
            if doc.layer == Layer::Repository && doc.exists() {
                facts.has_team_file = true;
            }
            match &doc.parsed {
                Ok(Some(manifest)) => {
                    for r in &manifest.replaces {
                        let entry = facts.replaces.entry(r.repo.to_string());
                        // The highest layer wins (local beats committed).
                        let rank = |l: Layer| match l {
                            Layer::Repository => 0,
                            Layer::Local => 1,
                            Layer::User => 2,
                        };
                        match entry {
                            std::collections::btree_map::Entry::Vacant(v) => {
                                v.insert((doc.layer, r.local_dir.clone()));
                            }
                            std::collections::btree_map::Entry::Occupied(mut o) => {
                                if rank(doc.layer) > rank(o.get().0) && doc.layer != Layer::User {
                                    o.insert((doc.layer, r.local_dir.clone()));
                                }
                            }
                        }
                    }
                    if doc.layer == Layer::Repository {
                        facts.team_maps = manifest.maps.len();
                    }
                    for decl in &manifest.repos {
                        facts.repos.insert(
                            (doc.layer, decl.path.to_string()),
                            (decl.version.to_string(), decl.source.redacted()),
                        );
                    }
                    for m in &manifest.maps {
                        facts
                            .maps
                            .push((doc.layer, m.repo.to_string(), m.dir.as_str().to_owned()));
                    }
                    for d in &manifest.disables {
                        facts.disables.push((doc.layer, d.name.clone()));
                    }
                }
                Ok(None) => {}
                Err(diagnostics) => {
                    let first = diagnostics.errors().next();
                    facts.errors.push((
                        doc.layer,
                        first.and_then(|d| d.pos.as_ref().map(|p| p.line)),
                        first.map(|d| d.message.clone()).unwrap_or_default(),
                    ));
                }
            }
        }
        facts
    }

    /// The Git URL a repository is declared with (any layer).
    pub fn url_of(&self, repo: &str) -> Option<&str> {
        self.repos
            .iter()
            .find(|((_, r), _)| r == repo)
            .map(|(_, (_, u))| u.as_str())
    }

    /// The replacement for `repo` relevant to a scope.
    pub fn replacement(&self, repo: &str, user_scope: bool) -> Option<&(Layer, String)> {
        if user_scope {
            return None;
        }
        self.replaces.get(repo).filter(|(l, _)| *l != Layer::User)
    }
}

/// Sync facts for the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncFacts {
    /// The last sync's failure, if the whole sync failed.
    pub failure: Option<ErrorReport>,
    /// Sources that failed in the last sync while the rest were placed.
    pub sources: Vec<crate::banners::FailedSource>,
    /// Team sources whose checksum `skill.sum` lacks (core's untrusted
    /// sources owned by the committed layer).
    pub untrusted: Vec<String>,
    /// Core reported no connection (§9.1 *Offline*).
    pub offline: bool,
    /// Inputs changed since the last sync.
    pub needs_sync: bool,
}

/// Inputs to [`skills_screen`].
pub struct SkillsInput<'a> {
    /// Workspace.
    pub ws: &'a WsKind,
    /// Home directory (for `~/` display).
    pub home: &'a Path,
    /// The agent.
    pub agent: &'static AgentSpec,
    /// Agents enabled in settings.
    pub enabled: &'a [&'static AgentSpec],
    /// The view for this agent.
    pub view: &'a RepoView,
    /// Offline listing of mappings (turned off, replaced).
    pub listing: Option<&'a Listing>,
    /// Manifest facts.
    pub manifests: &'a ManifestFacts,
    /// Sync facts.
    pub sync: &'a SyncFacts,
    /// Toolbar state.
    pub filter: &'a Filter,
}

// ---------------------------------------------------------------------------
// Violations (§5.8.2)

/// Plain-words copy for one violation. `folder` is the entry's folder name.
pub fn violation_text(v: &SpecViolation) -> String {
    match v {
        SpecViolation::MissingFile => "There's no SKILL.md in this folder.".to_owned(),
        SpecViolation::NameMissing | SpecViolation::NameEmpty | SpecViolation::NameNotString => {
            "The name is missing.".to_owned()
        }
        SpecViolation::NameTooLong { len } => {
            format!("The name is {len} characters; the limit is 64.")
        }
        SpecViolation::NameInvalidCharacters => {
            "The name can only use lowercase letters, numbers, and hyphens.".to_owned()
        }
        SpecViolation::NameHyphenPlacement => {
            "The name can't start or end with a hyphen or have two in a row.".to_owned()
        }
        SpecViolation::NameDirectoryMismatch { name, directory } => {
            format!("The name \"{name}\" doesn't match its folder \"{directory}\".")
        }
        SpecViolation::DescriptionMissing
        | SpecViolation::DescriptionEmpty
        | SpecViolation::DescriptionNotString => "The description is missing.".to_owned(),
        SpecViolation::DescriptionTooLong { len } => format!(
            "The description is {} characters; the limit is 1,024.",
            format::thousands(*len as u64)
        ),
        SpecViolation::MissingFrontmatter
        | SpecViolation::UnterminatedFrontmatter
        | SpecViolation::NotUtf8
        | SpecViolation::FileTooLarge { .. } => {
            format!("The header at the top of SKILL.md can't be read: {v}.")
        }
        SpecViolation::InvalidYaml { message } => {
            format!("The header at the top of SKILL.md can't be read: {message}.")
        }
        other => format!("{other}."),
    }
}

/// Like [`violation_text`] but quoting the offending name value (§5.8.2).
pub fn violation_text_with_name(v: &SpecViolation, name: Option<&str>) -> String {
    match (v, name) {
        (SpecViolation::NameInvalidCharacters, Some(n)) => {
            format!("The name \"{n}\" can only use lowercase letters, numbers, and hyphens.")
        }
        (SpecViolation::NameHyphenPlacement, Some(n)) => {
            format!("The name \"{n}\" can't start or end with a hyphen or have two in a row.")
        }
        _ => violation_text(v),
    }
}

/// Violations shown for an entry: name≠folder only for found folders.
pub fn shown_violations(entry: &ViewEntry) -> Vec<&SpecViolation> {
    let EntryStatus::Invalid { violations } = &entry.status else {
        return Vec::new();
    };
    violations
        .iter()
        .filter(|v| {
            !(entry.origin.is_managed() && matches!(v, SpecViolation::NameDirectoryMismatch { .. }))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Sync failure copy (§10 F14 reason table)

/// Short reason for a sync failure.
pub fn short_reason(report: &ErrorReport) -> String {
    short_reason_url(report, None)
}

/// Short reason for a sync failure, with the source's Git URL when known
/// (§9.6 copy names the host and URL).
pub fn short_reason_url(report: &ErrorReport, url: Option<&str>) -> String {
    if let Some(short) = crate::gitcopy::short_for(report, url) {
        return short;
    }
    match report.kind {
        ErrorKind::Network | ErrorKind::Auth => match report.repo.as_deref() {
            Some(r) => format!("Git couldn't reach {}.", format::short_source(r)),
            None => "Can't reach the source.".to_owned(),
        },
        ErrorKind::Checksum if is_missing_checksum(report) => format!(
            "Waiting for your OK: no checksum for {}.",
            report
                .repo
                .as_deref()
                .map(format::short_source)
                .unwrap_or_default()
        ),
        ErrorKind::Checksum => format!(
            "{} doesn't match its recorded checksum. It may have been changed.",
            report
                .repo
                .as_deref()
                .map(format::short_source)
                .unwrap_or_else(|| "A download".to_owned())
        ),
        ErrorKind::Projection => match &report.path {
            Some(p) => format!(
                "{} already exists and wasn't created by Skillmod.",
                p.display()
            ),
            None => "A folder is in the way.".to_owned(),
        },
        ErrorKind::InvalidSkill => "A skill has a format problem.".to_owned(),
        ErrorKind::NameCollision => "Two skills have the same name.".to_owned(),
        ErrorKind::Cancelled => "Cancelled.".to_owned(),
        ErrorKind::Offline => "You're offline.".to_owned(),
        ErrorKind::Manifest => "A skill file has a problem.".to_owned(),
        ErrorKind::NotFound => match &report.path {
            Some(p) => format!("Local folder {} doesn't exist.", p.display()),
            None => "Something it needs wasn't found.".to_owned(),
        },
        _ => "Something went wrong.".to_owned(),
    }
}

/// True when a checksum failure is a missing entry rather than a mismatch
/// (core sets the owning layer only for missing checksums).
pub fn is_missing_checksum(report: &ErrorReport) -> bool {
    report.kind == ErrorKind::Checksum && report.layer.is_some()
}

/// True for security failures that never get a one-click override.
pub fn is_security_failure(report: &ErrorReport) -> bool {
    report.kind == ErrorKind::Checksum && !is_missing_checksum(report)
}

// ---------------------------------------------------------------------------
// Agent facts

/// Display of the symlink fact, when it limits loading.
pub fn symlink_caveat(agent: &AgentSpec) -> Option<&'static str> {
    match agent.symlinks {
        Fact::Unknown => Some("unknown"),
        Fact::Known(SymlinkSupport::Unreliable) => Some("reported as unreliable"),
        _ => None,
    }
}

/// `({source}, checked {date})` provenance for a fact.
pub fn provenance(agent: &AgentSpec, fact: AgentFact) -> String {
    let v = agent.verification.of(fact);
    match v.verified_on {
        Some(date) => format!("{}, checked {date}", v.source),
        None => format!("{}, not yet checked", v.source),
    }
}

/// Tooltip for a rule sentence's `ⓘ`.
pub fn rule_tooltip(agent: &AgentSpec) -> String {
    let v = agent.verification.of(AgentFact::ClashRule);
    match v.verified_on {
        Some(date) => format!("From {}, checked {date}.", v.source),
        None => format!(
            "Not yet checked against {}'s documentation.",
            agent.display_name
        ),
    }
}

/// What wins a same-name pair between the home folder and the repository,
/// from the agent table's clash rule. Mirrors core's `clash_outcome`
/// (positions of the two tiers, not which tier is listed first: Claude
/// Code's tiers are `[Other, User, Project]`).
pub fn user_beats_repository(agent: &AgentSpec) -> Option<bool> {
    match agent.clash_rule {
        Fact::Known(ClashRule::Precedence { tiers }) => {
            let user = tiers.iter().position(|t| *t == Tier::User);
            let project = tiers.iter().position(|t| *t == Tier::Project);
            match (user, project) {
                (Some(u), Some(p)) => Some(u < p),
                (Some(_), None) => Some(true),
                (None, Some(_)) => Some(false),
                (None, None) => None,
            }
        }
        _ => None,
    }
}

fn has_extra(agent: &AgentSpec, kind: ExtraSourceKind) -> bool {
    agent
        .extra_sources
        .known()
        .is_some_and(|s| s.iter().any(|e| e.kind == kind))
}

/// True when the agent's plugins are what it calls extensions (Gemini CLI,
/// §5.5 place table), read from the agent table's description.
fn plugins_are_extensions(agent: &AgentSpec) -> bool {
    agent.extra_sources.known().is_some_and(|s| {
        s.iter()
            .any(|e| e.kind == ExtraSourceKind::Plugin && e.description.contains("extension"))
    })
}

/// The agent's rule sentence for entries in different places it reads
/// (§5.8.1 rule sentences). Never invented: built from the table's clash
/// rule, directory order, and other sources.
pub fn rule_sentence(agent: &AgentSpec) -> String {
    let name = agent.display_name;
    let home_dir = agent
        .user_dirs
        .first()
        .map(|d| format!(" (~/{})", d.path))
        .unwrap_or_default();
    let first_seg = |path: &str| path.split('/').next().unwrap_or("").to_owned();
    match agent.clash_rule {
        Fact::Known(ClashRule::Precedence { tiers }) => {
            if user_beats_repository(agent) == Some(true) {
                // Highest first: `{Agent} uses A first, then B, then C.`
                let words: Vec<String> = tiers
                    .iter()
                    .filter_map(|t| match t {
                        Tier::Other if has_extra(agent, ExtraSourceKind::Managed) => {
                            Some("your organization's skills".to_owned())
                        }
                        Tier::Other => None,
                        Tier::User => Some(format!("the ones in your home folder{home_dir}")),
                        Tier::Project => Some("this repository's".to_owned()),
                    })
                    .collect();
                let mut s = format!("{name} uses {}", words[0]);
                s.push_str(" first");
                for w in &words[1..] {
                    s.push_str(&format!(", then {w}"));
                }
                s.push('.');
                s
            } else {
                let mut s = format!(
                    "{name} prefers this repository's skills over those in your home folder"
                );
                if tiers.contains(&Tier::Other) {
                    if has_extra(agent, ExtraSourceKind::Plugin) {
                        s.push_str(if plugins_are_extensions(agent) {
                            ", then extensions"
                        } else {
                            ", then plugins"
                        });
                    }
                    if has_extra(agent, ExtraSourceKind::BuiltIn) {
                        s.push_str(", then built-in skills");
                    }
                }
                if agent.project_dirs.len() > 1 {
                    s.push_str(&format!(
                        ", and {} over {}",
                        first_seg(agent.project_dirs[0].path),
                        first_seg(agent.project_dirs[1].path)
                    ));
                }
                s.push('.');
                s
            }
        }
        Fact::Known(ClashRule::ShowsAll) => {
            if agent.parent_clash == Fact::Known(ParentClash::AllLoad) {
                format!("{name} shows both, including when one is in a nested folder.")
            } else {
                format!("{name} shows both.")
            }
        }
        Fact::Known(ClashRule::VariesBySurface) => {
            // GitHub Copilot: the CLI's documented first-found order.
            let dirs: Vec<&str> = agent.project_dirs.iter().map(|d| d.path).collect();
            let short = name.rsplit(' ').next().unwrap_or(name);
            format!(
                "{name} CLI uses the first one it finds, looking in {}. Other {short} surfaces may differ.",
                dirs.join(", then ")
            )
        }
        Fact::Unknown => unknown_rule_sentence(agent),
    }
}

/// `Skillmod doesn't know how {Agent} picks between them.`
pub fn unknown_rule_sentence(agent: &AgentSpec) -> String {
    format!(
        "Skillmod doesn't know how {} picks between them.",
        agent.display_name
    )
}

/// Rule sentence for the same name at the repository root and in a nested
/// folder (§5.8.1), from the agent's parent-folder fact.
pub fn nested_rule_sentence(agent: &AgentSpec) -> String {
    let name = agent.display_name;
    match (agent.parent_clash, agent.project_dirs.first()) {
        (Fact::Known(ParentClash::AllLoad), _)
            if agent.clash_rule == Fact::Known(ClashRule::ShowsAll) =>
        {
            rule_sentence(agent)
        }
        (Fact::Known(ParentClash::AllLoad), Some(dir)) => format!(
            "{name} loads both when the same name is in this repository's {0} and in a nested folder's {0}.",
            dir.path
        ),
        (Fact::Known(ParentClash::NearerWins), _) => {
            format!("{name} uses the one in the folder nearer to where it starts.")
        }
        _ => unknown_rule_sentence(agent),
    }
}

/// Rule sentence for a reserved name (§5.8.1), from the agent table's
/// reserved names; `None` when the agent reserves none.
pub fn reserved_rule_sentence(agent: &AgentSpec) -> Option<String> {
    let names: Vec<String> = agent
        .reserved_names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "{} never loads skills named {}.",
            agent.display_name,
            names.join(" or ")
        )
    })
}

/// Facts that are unknown or unverified, in plain words (§9.1 banner).
pub fn unverified_facts(agent: &AgentSpec) -> Vec<&'static str> {
    let mut out = Vec::new();
    let unchecked = |f: AgentFact| agent.verification.of(f).verified_on.is_none();
    if unchecked(AgentFact::Symlinks) {
        out.push("whether it follows links");
    }
    if unchecked(AgentFact::ClashRule) {
        out.push("how it picks between same-name skills");
    }
    if unchecked(AgentFact::WalksParents) {
        out.push("whether it reads parent folders");
    }
    if unchecked(AgentFact::ProjectDirs) || unchecked(AgentFact::UserDirs) {
        out.push("which folders it reads");
    }
    if unchecked(AgentFact::ExtraSources) {
        out.push("other places it loads skills from");
    }
    out
}

/// Label for a place Skillmod can't inspect (§5.5 place labels).
pub fn place_label(kind: ExtraSourceKind) -> &'static str {
    match kind {
        ExtraSourceKind::Plugin => "Plugins",
        ExtraSourceKind::Managed => "Managed by your organization",
        ExtraSourceKind::System => "System skills",
        ExtraSourceKind::BuiltIn => "Built-in skills",
        ExtraSourceKind::AccountSynced => "Synced from your Claude account",
        ExtraSourceKind::Mcp => "MCP servers",
    }
}

/// Label and secondary text of one place Skillmod can't inspect (§5.5).
/// `description` is the agent table's description of the place.
pub fn place_text(
    agent: &AgentSpec,
    kind: ExtraSourceKind,
    description: &str,
    dir: Option<&str>,
) -> (String, String) {
    let an = agent.display_name;
    match kind {
        ExtraSourceKind::Plugin if description.contains("extension") => (
            "Extensions".to_owned(),
            format!("Skills from {an} extensions"),
        ),
        ExtraSourceKind::Plugin => (
            "Plugins".to_owned(),
            format!("Skills that come with {an} plugins you installed"),
        ),
        ExtraSourceKind::BuiltIn => (
            "Built-in skills".to_owned(),
            format!("Skills that ship with {an}"),
        ),
        ExtraSourceKind::Managed => (
            place_label(kind).to_owned(),
            match dir {
                Some(d) => format!("{d} · Skillmod can't read this folder"),
                None => description.to_owned(),
            },
        ),
        ExtraSourceKind::AccountSynced => (
            place_label(kind).to_owned(),
            format!("~/.claude/skills/synced · {an} keeps these in step with your account"),
        ),
        ExtraSourceKind::Mcp => (
            place_label(kind).to_owned(),
            format!("Skills provided by MCP servers you connected to {an}"),
        ),
        ExtraSourceKind::System => (place_label(kind).to_owned(), description.to_owned()),
    }
}

// ---------------------------------------------------------------------------
// Building the screen

fn entry_key(entry: &ViewEntry) -> String {
    format!("entry:{}", entry.location.path.display())
}

/// Key of a pending row.
pub fn pending_key(p: &PendingSkill) -> String {
    format!("pending:{}", p.expected_at.display())
}

fn actions_of(view: &RepoView, id: EntryId) -> &[EntryAction] {
    view.actions
        .iter()
        .find(|a| a.entry == id)
        .map(|a| a.actions.as_slice())
        .unwrap_or(&[])
}

/// The replacement layer core reports for an entry (via its actions).
pub fn replacement_layer(view: &RepoView, id: EntryId) -> Option<Layer> {
    actions_of(view, id).iter().find_map(|a| match a {
        EntryAction::EditReplacement { current, .. } => *current,
        _ => None,
    })
}

/// True if a managed entry is no longer in any manifest (core offers only
/// Resync + Reveal for it).
pub fn removed_from_manifest(view: &RepoView, entry: &ViewEntry) -> bool {
    entry.origin.is_managed()
        && matches!(
            actions_of(view, entry.id).first(),
            Some(EntryAction::Resync)
        )
        && !matches!(entry.status, EntryStatus::BrokenLink { .. })
}

/// Right-column text for the source of a loaded managed entry.
fn source_text(
    view: &RepoView,
    entry: &ViewEntry,
    manifests: &ManifestFacts,
    user_scope: bool,
) -> (String, Option<&'static str>, Option<String>) {
    let Some(link) = &entry.location.link else {
        return (String::new(), None, None);
    };
    let repo = link.repo.clone().unwrap_or_default();
    if let Some(layer) = replacement_layer(view, entry.id) {
        let dir = manifests
            .replaces
            .get(&repo)
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| link.target.display().to_string());
        let text = match layer {
            Layer::Repository => format!("Team local folder {dir}"),
            _ => format!("Your local folder {dir} (only you)"),
        };
        let _ = user_scope;
        return (text, Some("pencil"), Some(repo));
    }
    let version = link
        .version
        .as_deref()
        .map(format::version_str)
        .unwrap_or_default();
    (
        format!("{} {}", format::short_source(&repo), version)
            .trim()
            .to_owned(),
        None,
        Some(repo),
    )
}

/// A row's accessible label (§13.5): `{name}, {status}, {who gets it},
/// {source and version}`. The status carries the right column's detail when
/// it has one (`hidden, Claude Code uses the one from Me everywhere`).
pub fn row_label(
    name: &str,
    status: &RowStatus,
    right: &str,
    group: GroupKind,
    source: &str,
) -> String {
    let phrase = status.phrase();
    let status_text = if *status == RowStatus::Loaded || right == source {
        phrase.to_owned()
    } else {
        match right.split_once(" · ") {
            Some((_, detail)) => format!("{phrase}, {detail}"),
            None => phrase.to_owned(),
        }
    };
    crate::a11y::skill_row(name, &status_text, group.label(), Some(source))
}

/// Builds the Skills tab for one agent.
pub fn skills_screen(input: &SkillsInput<'_>) -> SkillsScreen {
    let view = &input.view.view;
    let agent = input.agent;
    let agent_name = agent.display_name.to_owned();
    let user_scope = input.ws.is_user();
    let repo_root = match input.ws {
        WsKind::Repo { root, .. } => Some(root.as_path()),
        WsKind::User => None,
    };
    let caveat = symlink_caveat(agent);

    let mut rows: Vec<Row> = Vec::new();

    // Pending skills by (group, name), to merge into on-disk rows.
    let mut pending_by_name: BTreeMap<String, &PendingSkill> = BTreeMap::new();
    for p in &view.pending {
        pending_by_name.insert(p.skill.name.as_str().to_owned(), p);
    }
    let mut merged_pending: BTreeSet<String> = BTreeSet::new();
    let mut pending_changes = 0usize;

    let winner_group = |id: EntryId| -> String {
        view.entry(id)
            .map(|w| group_of(&w.origin).label().to_owned())
            .unwrap_or_else(|| "another folder".to_owned())
    };

    // Entries that are the "winner" of a both-shown pair.
    let mut both_shown_winners: BTreeSet<EntryId> = BTreeSet::new();
    for e in &view.entries {
        if let EntryStatus::Duplicate {
            others,
            same_target: false,
            ..
        } = &e.status
        {
            for o in others {
                if view
                    .entry(*o)
                    .is_some_and(|w| w.status == EntryStatus::Active)
                {
                    both_shown_winners.insert(*o);
                }
            }
        }
    }

    // Expected duplicates (§5.3.1): one row per skill, the copy the agent
    // reads first; the other copies are named in its suffix.
    let mut expected_extra: BTreeSet<EntryId> = BTreeSet::new();
    for e in &view.entries {
        if is_expected_duplicate(e)
            && !expected_extra.contains(&e.id)
            && let EntryStatus::Duplicate { others, .. } = &e.status
        {
            for o in others {
                if o.0 > e.id.0 {
                    expected_extra.insert(*o);
                }
            }
        }
    }

    for entry in &view.entries {
        // User-only workspace: only user-level entries (§7).
        if user_scope && entry.location.tier == Tier::Project {
            continue;
        }
        if expected_extra.contains(&entry.id) {
            continue;
        }
        let group = group_of(&entry.origin);
        let managed = entry.origin.is_managed();
        let skillmod_link = managed && entry.location.link.is_some();
        let read_dir = format::read_dir_display(&entry.location.read_dir, repo_root, input.home);
        let mut suffixes = Vec::new();
        let mut right_icon = None;
        let mut right_tooltip = None;
        let mut attention = None;
        let (mut right, mut right_tone): (String, Tone);

        let mut status = match &entry.status {
            EntryStatus::Active if both_shown_winners.contains(&entry.id) => RowStatus::BothShown,
            EntryStatus::Active => RowStatus::Loaded,
            EntryStatus::Shadowed { .. } => RowStatus::Hidden,
            EntryStatus::Duplicate { same_target, .. } => {
                if *same_target && managed {
                    RowStatus::LoadedTwiceExpected
                } else {
                    RowStatus::LoadedTwice
                }
            }
            EntryStatus::BrokenLink { .. } => RowStatus::BrokenLink,
            EntryStatus::Invalid { .. } => {
                if shown_violations(entry).is_empty() {
                    // Only name≠folder on a Skillmod link: the name changed
                    // in a local folder and a sync will rename the link.
                    RowStatus::WaitingForSync
                } else {
                    RowStatus::FormatProblem
                }
            }
        };

        // Right column.
        let loaded_text = || -> (String, Tone, Option<&'static str>, Option<String>) {
            if managed {
                let (t, icon, tip) = source_text(input.view, entry, input.manifests, user_scope);
                (t, Tone::Muted, icon, tip)
            } else {
                match &entry.origin {
                    Origin::ParentDirectory { .. } => (
                        format!("Parent folder · {read_dir}"),
                        Tone::Muted,
                        None,
                        None,
                    ),
                    _ => (read_dir.clone(), Tone::Muted, None, None),
                }
            }
        };
        match &entry.status {
            EntryStatus::Shadowed { winner, .. } => {
                right = format!(
                    "Hidden · {agent_name} uses the one from {}",
                    winner_group(*winner)
                );
                right_tone = Tone::Warn;
                attention = Some(Attention::Hidden);
            }
            EntryStatus::Duplicate { others, .. } if status == RowStatus::LoadedTwice => {
                let other_dir = others
                    .iter()
                    .filter_map(|o| view.entry(*o))
                    .map(|o| format::read_dir_display(&o.location.read_dir, repo_root, input.home))
                    .next()
                    .unwrap_or_default();
                right = format!("Loaded twice · {read_dir} and {other_dir}");
                right_tone = Tone::Warn;
                let other_is_user = others
                    .iter()
                    .filter_map(|o| view.entry(*o))
                    .any(|o| o.location.tier == Tier::User);
                let other_is_project = others
                    .iter()
                    .filter_map(|o| view.entry(*o))
                    .any(|o| o.location.tier == Tier::Project);
                // A repository skill and a Me everywhere skill with the same
                // name: the same wording on both rows and in the banner.
                attention = Some(if other_is_user && entry.location.tier != Tier::User {
                    status = RowStatus::SameNameAsMine;
                    right = "Same name as your Me everywhere skill · both loaded".to_owned();
                    Attention::SameNameAsMine
                } else if other_is_project && entry.location.tier == Tier::User {
                    status = RowStatus::SameNameAsMine;
                    right = "Same name as a skill in this repository · both loaded".to_owned();
                    Attention::SameNameAsMine
                } else {
                    Attention::LoadedTwice
                });
            }
            EntryStatus::BrokenLink { .. } => {
                right = "Broken link".to_owned();
                right_tone = Tone::Danger;
                attention = Some(Attention::BrokenLink);
            }
            EntryStatus::Invalid { .. } if status == RowStatus::FormatProblem => {
                let first = shown_violations(entry)
                    .first()
                    .map(|v| {
                        violation_text_with_name(
                            v,
                            entry.description.as_ref().map(|_| entry.name.as_str()),
                        )
                    })
                    .unwrap_or_default();
                right = format!("Format problem · {}", first.trim_end_matches('.'));
                right_tone = Tone::Danger;
                attention = Some(Attention::FormatProblem);
            }
            EntryStatus::Invalid { violations } => {
                // Rename in a local folder.
                let new = violations.iter().find_map(|v| match v {
                    SpecViolation::NameDirectoryMismatch { name, .. } => Some(name.clone()),
                    _ => None,
                });
                right = match new {
                    Some(n) => format!("Waiting for sync · Name changed to \"{n}\""),
                    None => "Waiting for sync".to_owned(),
                };
                right_tone = Tone::Muted;
                pending_changes += 1;
            }
            _ => {
                let (t, tone, icon, tip) = loaded_text();
                right = t;
                right_tone = tone;
                right_icon = icon;
                right_tooltip = tip;
            }
        }
        if status == RowStatus::LoadedTwiceExpected {
            let (t, _, icon, tip) = loaded_text();
            right = t;
            right_icon = icon;
            right_tooltip = tip;
            let other_dir = match &entry.status {
                EntryStatus::Duplicate { others, .. } => others
                    .iter()
                    .filter_map(|o| view.entry(*o))
                    .map(|o| format::read_dir_display(&o.location.read_dir, repo_root, input.home))
                    .find(|d| *d != read_dir)
                    .unwrap_or_default(),
                _ => String::new(),
            };
            let suffix = match expected_form(entry) {
                ExpectedForm::UsesOne => format!(" · also in {other_dir} (expected)"),
                ExpectedForm::ShowsBoth => " · seen twice (expected)".to_owned(),
                ExpectedForm::Unknown => " · in two folders (expected)".to_owned(),
            };
            suffixes.push((suffix, Tone::Muted, None));
        }
        if status == RowStatus::BothShown {
            let (t, _, icon, tip) = loaded_text();
            right = t;
            right_icon = icon;
            right_tooltip = tip;
            suffixes.push((
                " · same name as another skill, both loaded".to_owned(),
                Tone::Warn,
                None,
            ));
        }

        // Declared differs from disk.
        if managed && matches!(status, RowStatus::Loaded | RowStatus::LoadedTwiceExpected) {
            if removed_from_manifest(input.view, entry) {
                let file = match entry.origin {
                    Origin::RepositoryLayer => "skill.mod",
                    Origin::LocalLayer => "skill.local.mod",
                    _ => "your skills",
                };
                right = format!("In place until sync · removed from {file}");
                right_tone = Tone::Warn;
                pending_changes += 1;
            } else if let Some(p) = pending_by_name.get(&entry.name)
                && group_of(&managed_origin(p)) == group
            {
                let declared = p
                    .skill
                    .source
                    .version
                    .as_deref()
                    .map(format::version_str)
                    .unwrap_or_else(|| "your local folder".to_owned());
                right = format!("In place now · {declared} after sync");
                right_tone = Tone::Warn;
                merged_pending.insert(pending_key(p));
                pending_changes += 1;
            }
        }

        // A team source waiting for the user's OK keeps the links it had
        // (core keeps a failed source's links), but its skills still wait.
        if entry.origin == Origin::RepositoryLayer
            && matches!(status, RowStatus::Loaded | RowStatus::LoadedTwiceExpected)
            && input.manifests.maps.iter().any(|(l, r, dir)| {
                *l == Layer::Repository
                    && dir.rsplit('/').next() == Some(entry.name.as_str())
                    && input.sync.untrusted.iter().any(|u| u == r)
            })
        {
            status = RowStatus::WaitingForOk;
            right = "Waiting for your OK · no checksum from your team".to_owned();
            right_tone = Tone::Warn;
            attention = Some(Attention::WaitingForOk);
        }

        if caveat.is_some() && skillmod_link && entry.loaded != Loaded::No {
            suffixes.push((
                " · may not follow link".to_owned(),
                Tone::Muted,
                Some("link-2-off"),
            ));
        }

        // Expected duplicates have one row per skill, so each counts once.
        let loaded = entry.loaded != Loaded::No && status != RowStatus::WaitingForSync;
        let not_loaded = !loaded;
        if status == RowStatus::WaitingForSync {
            status = RowStatus::WaitingForSync;
        }

        let source = if managed {
            source_text(input.view, entry, input.manifests, user_scope).0
        } else {
            match &entry.origin {
                Origin::ParentDirectory { .. } => format!("Parent folder {read_dir}"),
                _ => read_dir.clone(),
            }
        };
        let a11y = row_label(&entry.name, &status, &right, group, &source);
        rows.push(Row {
            key: entry_key(entry),
            refers: RowRef::Entry(entry.id),
            group,
            name: entry.name.clone(),
            description: entry.description.clone(),
            status,
            right,
            right_tone,
            right_icon,
            suffixes,
            right_tooltip,
            loaded,
            not_loaded,
            attention,
            a11y,
            path: Some(entry.location.path.clone()),
            skillmod_link,
            italic: false,
        });
    }

    // Pending managed skills (Waiting for sync / Couldn't be placed /
    // Waiting for your OK).
    for p in &view.pending {
        let key = pending_key(p);
        if merged_pending.contains(&key) {
            continue;
        }
        let origin = managed_origin(p);
        if user_scope && origin != Origin::UserLayer {
            continue;
        }
        let group = group_of(&origin);
        let repo = p.skill.source.repo.as_str();
        let source_failure = input
            .sync
            .sources
            .iter()
            .find(|f| f.repo == repo)
            .map(|f| f.error.clone());
        let failure = source_failure.or_else(|| {
            input
                .sync
                .failure
                .as_ref()
                .filter(|f| {
                    f.repo.as_deref() == Some(repo)
                        || f.path.as_deref() == Some(p.expected_at.as_path())
                })
                .cloned()
        });
        let untrusted =
            origin == Origin::RepositoryLayer && input.sync.untrusted.iter().any(|r| r == repo);
        let unreachable = |f: &ErrorReport| {
            f.kind == ErrorKind::Offline || (f.kind == ErrorKind::Network && f.retryable)
        };
        let (status, right, tone, attention) = match failure.as_ref() {
            _ if untrusted => (
                RowStatus::WaitingForOk,
                "Waiting for your OK · no checksum from your team".to_owned(),
                Tone::Warn,
                Some(Attention::WaitingForOk),
            ),
            Some(f) if is_missing_checksum(f) => (
                RowStatus::WaitingForOk,
                "Waiting for your OK · no checksum from your team".to_owned(),
                Tone::Warn,
                Some(Attention::WaitingForOk),
            ),
            // Offline, a version not downloaded yet isn't a failure (§9.1).
            Some(f) if input.sync.offline && unreachable(f) => (
                RowStatus::WaitingForSync,
                "Waiting for sync · needs a connection to download".to_owned(),
                Tone::Muted,
                None,
            ),
            Some(f) => (
                RowStatus::CouldntBePlaced,
                format!(
                    "Couldn't be placed · {}",
                    short_reason_url(f, input.manifests.url_of(repo)).trim_end_matches('.')
                ),
                Tone::Danger,
                Some(Attention::CouldntBePlaced),
            ),
            None => {
                pending_changes += 1;
                (
                    RowStatus::WaitingForSync,
                    "Waiting for sync".to_owned(),
                    Tone::Muted,
                    None,
                )
            }
        };
        rows.push(Row {
            a11y: row_label(
                p.skill.name.as_str(),
                &status,
                &right,
                group,
                format!(
                    "{} {}",
                    format::short_source(repo),
                    p.skill
                        .source
                        .version
                        .as_deref()
                        .map(format::version_str)
                        .unwrap_or_default()
                )
                .trim(),
            ),
            key,
            refers: RowRef::Pending(Box::new(p.clone())),
            group,
            name: p.skill.name.as_str().to_owned(),
            description: None,
            status,
            right,
            right_tone: tone,
            right_icon: None,
            suffixes: Vec::new(),
            right_tooltip: Some(p.skill.source.repo.clone()),
            loaded: false,
            not_loaded: true,
            attention,
            path: None,
            skillmod_link: false,
            italic: false,
        });
    }

    // Team mappings that are turned off or replaced for you (core's
    // listing states).
    if let Some(listing) = input.listing {
        let scope = if user_scope {
            None
        } else {
            listing.repository.as_ref()
        };
        if let Some(scope) = scope {
            for skill in &scope.skills {
                if skill.layer != Layer::Repository {
                    continue;
                }
                let Some(name) = &skill.name else { continue };
                let (status, right) = match &skill.state {
                    SkillState::Disabled { .. } => {
                        (RowStatus::TurnedOff, "Turned off for you".to_owned())
                    }
                    SkillState::Overridden { by } if *by == Layer::Local => (
                        RowStatus::ReplacedForYou,
                        "Replaced for you · your Only me here version is used".to_owned(),
                    ),
                    _ => continue,
                };
                rows.push(Row {
                    a11y: row_label(
                        name,
                        &status,
                        &right,
                        GroupKind::Team,
                        &format::short_source(skill.repo.as_str()),
                    ),
                    key: format!("mapping:{}:{name}", status.phrase()),
                    refers: RowRef::Mapping {
                        name: name.clone(),
                        repo: skill.repo.to_string(),
                        dir: skill.dir.to_string(),
                        layer: skill.layer,
                    },
                    group: GroupKind::Team,
                    name: name.clone(),
                    description: skill.description.clone(),
                    status,
                    right,
                    right_tone: Tone::Muted,
                    right_icon: None,
                    suffixes: Vec::new(),
                    right_tooltip: Some(skill.repo.to_string()),
                    loaded: false,
                    not_loaded: true,
                    attention: None,
                    path: None,
                    skillmod_link: false,
                    italic: false,
                });
            }
        }
    }

    // Places Skillmod can't inspect.
    for (i, u) in view.unknown_sources.iter().enumerate() {
        let dir_text = u
            .directory
            .as_ref()
            .map(|d| format::path_display(d, Some(input.home)));
        let (label, secondary) = place_text(agent, u.kind, &u.description, dir_text.as_deref());
        rows.push(Row {
            a11y: format!("{label}, can't be inspected"),
            key: format!("unknown:{i}"),
            refers: RowRef::Unknown(i),
            group: GroupKind::CantInspect,
            name: label.clone(),
            description: Some(secondary),
            status: RowStatus::CantInspect,
            // Where it is or who sets it, not the label again.
            right: match (&u.directory, u.kind) {
                (Some(dir), _) => format::path_display(dir, Some(input.home)),
                (None, ExtraSourceKind::Managed) => "Set by your organization".to_owned(),
                (None, ExtraSourceKind::Plugin) => "Inside plugins".to_owned(),
                (None, ExtraSourceKind::System) => "Part of the agent".to_owned(),
                (None, ExtraSourceKind::BuiltIn) => "Built into the agent".to_owned(),
                (None, ExtraSourceKind::AccountSynced) => "Synced from your account".to_owned(),
                (None, ExtraSourceKind::Mcp) => "From MCP servers".to_owned(),
            },
            right_tone: Tone::Muted,
            right_icon: None,
            suffixes: Vec::new(),
            right_tooltip: None,
            loaded: false,
            not_loaded: false,
            attention: None,
            path: u.directory.clone(),
            skillmod_link: false,
            italic: true,
        });
    }

    // Counts.
    let loaded: usize = rows.iter().filter(|r| r.loaded).count();
    let tokens: u32 = rows
        .iter()
        .filter(|r| r.loaded)
        .filter_map(|r| match r.refers {
            RowRef::Entry(id) => view.entry(id).map(|e| e.context_cost.tokens),
            _ => None,
        })
        .sum();
    let places = view.unknown_sources.len();

    // Summary.
    let ws_name = match input.ws {
        WsKind::Repo { name, .. } => name.clone(),
        WsKind::User => String::new(),
    };
    let should = caveat.is_some() && rows.iter().any(|r| r.loaded && r.skillmod_link);
    let first = if user_scope {
        if loaded == 0 {
            format!("{agent_name} doesn't load any of your skills yet.")
        } else {
            format!(
                "{agent_name} loads {} of your skills in every repository.",
                loaded
            )
        }
    } else if loaded == 0 {
        format!("{agent_name} loads no skills in {ws_name}.")
    } else if should {
        format!(
            "{agent_name} should load {} in {ws_name} ({agent_name} may not follow Skillmod's links).",
            format::plural(loaded, "skill", "skills")
        )
    } else {
        format!(
            "{agent_name} loads {} in {ws_name}.",
            format::plural(loaded, "skill", "skills")
        )
    };
    let second = if loaded == 0 {
        String::new()
    } else {
        format!(
            "They add about {} tokens to every session (estimate).",
            format::tokens(tokens)
        )
    };
    let summary = Summary {
        first,
        should_load_tooltip: should.then(|| {
            format!(
                "Whether {agent_name} follows links is {} ({}).",
                caveat.unwrap_or("unknown"),
                provenance(agent, AgentFact::Symlinks)
            )
        }),
        second,
        places: (places > 0).then(|| {
            format!(
                " Plus skills from {} Skillmod can't inspect.",
                format::plural(places, "place", "places")
            )
        }),
        pending: (pending_changes > 0).then(|| {
            format!(
                "{} waiting for sync.",
                format::plural(pending_changes, "change", "changes")
            )
        }),
    };

    // Info lines.
    let mut info = Vec::new();
    let expected: Vec<&ViewEntry> = view
        .entries
        .iter()
        .filter(|e| is_expected_duplicate(e))
        .filter(|e| !(user_scope && e.location.tier == Tier::Project))
        .collect();
    if let Some(first) = expected.first() {
        let mut dirs: Vec<String> = Vec::new();
        for e in &expected {
            let d = format::read_dir_display(&e.location.read_dir, repo_root, input.home);
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
        let a = dirs.first().cloned().unwrap_or_default();
        let b = dirs.get(1).cloned().unwrap_or_default();
        // The copy the agent reads first, in its precedence order.
        let winning = format::read_dir_display(&first.location.read_dir, repo_root, input.home);
        let placed = crate::sheets::placement_dirs(input.enabled);
        info.push(InfoLine::ExpectedDuplicates {
            text: match expected_form(first) {
                ExpectedForm::UsesOne => format!(
                    "Skillmod puts the same skills in {a} and {b}, and {agent_name} reads both. {agent_name} uses the copies in {winning}; they're identical."
                ),
                ExpectedForm::ShowsBoth => format!(
                    "{agent_name} sees Skillmod's skills twice because it reads both {a} and {b}."
                ),
                ExpectedForm::Unknown => format!(
                    "Skillmod puts the same skills in {a} and {b}, and {agent_name} reads both. Skillmod doesn't know whether {agent_name} lists them once or twice."
                ),
            },
            why: format!(
                "Skillmod puts each skill in the fewest folders that all your enabled agents read: {}. {agent_name} reads more than one of them. This is expected with your current agents.",
                if placed.is_empty() { dirs.join(", ") } else { placed.join(", ") }
            ),
        });
    }
    if let Some(state) = caveat {
        let v = agent.verification.of(AgentFact::Symlinks);
        let checked = v
            .verified_on
            .map(|d| format!("checked {d}"))
            .unwrap_or_else(|| "not yet checked".to_owned());
        info.push(InfoLine::Symlinks {
            text: format!(
                "Skillmod places skills as links. {agent_name}'s support for links is {state} ({}, {checked}). Skills marked \"may not follow link\" might not load.",
                v.source
            ),
        });
    }

    // Attention banner.
    let mut counts: BTreeMap<Attention, usize> = BTreeMap::new();
    for r in &rows {
        if let Some(a) = r.attention {
            *counts.entry(a).or_default() += 1;
        }
    }
    let attention_total: usize = counts.values().sum();
    let attention = (attention_total > 0).then(|| {
        let parts: Vec<String> = counts.iter().map(|(k, n)| k.phrase(*n)).collect();
        AttentionBanner {
            text: format!(
                "{} {} attention: {}",
                format::plural(attention_total, "thing", "things"),
                if attention_total == 1 {
                    "needs"
                } else {
                    "need"
                },
                parts.join(", ")
            ),
            danger: counts.keys().any(|k| k.danger()),
            count: attention_total,
        }
    });

    // Group counts (unfiltered).
    let mut group_loaded: BTreeMap<GroupKind, (usize, usize)> = BTreeMap::new();
    for r in &rows {
        let slot = group_loaded.entry(r.group).or_default();
        if r.loaded {
            slot.0 += 1;
        }
        if r.not_loaded {
            slot.1 += 1;
        }
    }

    // Filtering.
    let query = input.filter.query.trim().to_lowercase();
    let mut hidden_not_loaded = 0;
    let mut visible: Vec<Row> = Vec::new();
    for r in rows.iter() {
        let group_ok = match input.filter.scope {
            ScopeFilter::All => true,
            ScopeFilter::NeedsAttention => r.attention.is_some(),
            other => r.group.scope() == other,
        };
        if !group_ok {
            continue;
        }
        if let Some(only) = &input.filter.only
            && !only.contains(&r.name)
        {
            continue;
        }
        if !query.is_empty() {
            let hay = format!(
                "{} {} {} {} {}",
                r.name,
                r.description.as_deref().unwrap_or(""),
                r.right,
                r.right_tooltip.as_deref().unwrap_or(""),
                r.path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            )
            .to_lowercase();
            if !hay.contains(&query) {
                continue;
            }
        }
        if !input.filter.show_not_loaded && r.status.hideable() {
            hidden_not_loaded += 1;
            continue;
        }
        visible.push(r.clone());
    }
    visible.sort_by(|a, b| {
        (a.group, a.status.rank(), &a.name, &a.key).cmp(&(
            b.group,
            b.status.rank(),
            &b.name,
            &b.key,
        ))
    });

    let mut groups: Vec<Group> = Vec::new();
    let kinds: &[GroupKind] = if user_scope {
        &[
            GroupKind::MeEverywhere,
            GroupKind::Found,
            GroupKind::CantInspect,
        ]
    } else {
        &[
            GroupKind::Team,
            GroupKind::OnlyMe,
            GroupKind::MeEverywhere,
            GroupKind::Found,
            GroupKind::CantInspect,
        ]
    };
    let filtering =
        !query.is_empty() || input.filter.scope != ScopeFilter::All || input.filter.only.is_some();
    for &kind in kinds {
        let group_rows: Vec<Row> = visible
            .iter()
            .filter(|r| r.group == kind)
            .cloned()
            .collect();
        let (l, nl) = group_loaded.get(&kind).copied().unwrap_or_default();
        let total_in_group = rows.iter().filter(|r| r.group == kind).count();
        let keep = !group_rows.is_empty() || (kind == GroupKind::Team && !filtering);
        if !keep {
            continue;
        }
        let secondary = match kind {
            GroupKind::Team => {
                "skill.mod · everyone who clones this repository, once committed".to_owned()
            }
            GroupKind::OnlyMe => {
                "skill.local.mod · only you, in this repository, never committed".to_owned()
            }
            GroupKind::MeEverywhere => {
                "your skills in every repository on this computer".to_owned()
            }
            GroupKind::Found => "not managed by Skillmod".to_owned(),
            GroupKind::CantInspect => format!("{agent_name} may load skills from these places"),
        };
        let empty_body = (kind == GroupKind::Team && total_in_group == 0).then(|| {
            if !input.manifests.has_team_file {
                if rows.iter().any(|r| r.group == GroupKind::Found && r.loaded) {
                    format!(
                        "No team skills yet. Skills below were found in {agent_name}'s folders but aren't managed by Skillmod."
                    )
                } else {
                    "No team skills yet.".to_owned()
                }
            } else {
                "skill.mod doesn't list any skills yet.".to_owned()
            }
        });
        groups.push(Group {
            kind,
            secondary,
            loaded: l,
            not_loaded: nl,
            places: if kind == GroupKind::CantInspect {
                places
            } else {
                0
            },
            rows: group_rows,
            empty_body,
        });
    }

    // Places Skillmod can't inspect are always listed; they don't make a
    // list non-empty.
    let any_rows = rows.iter().any(|r| r.group != GroupKind::CantInspect);
    let empty = if !any_rows {
        Some(if user_scope {
            EmptyState {
                title: "No skills for you everywhere yet".to_owned(),
                body: "Skills you add here follow you into every repository.".to_owned(),
            }
        } else if !input.manifests.has_team_file {
            EmptyState {
                title: "No skills here yet".to_owned(),
                body: "Add skills from any Git repository. You choose whether your team gets them or only you.".to_owned(),
            }
        } else {
            EmptyState {
                title: "No skills here yet".to_owned(),
                body: "skill.mod doesn't list any skills yet.".to_owned(),
            }
        })
    } else {
        None
    };

    let no_match = if any_rows && visible.is_empty() && hidden_not_loaded == 0 {
        if input.filter.scope == ScopeFilter::NeedsAttention && query.is_empty() {
            Some(format!("Nothing needs attention for {agent_name}."))
        } else if !query.is_empty() {
            Some(format!(
                "No skills match \"{}\".",
                input.filter.query.trim()
            ))
        } else {
            None
        }
    } else {
        None
    };

    SkillsScreen {
        agent: agent_name.clone(),
        summary,
        info,
        attention,
        groups,
        loaded,
        hidden_not_loaded,
        hidden_line: (hidden_not_loaded > 0).then(|| {
            format!(
                "{} not shown because {agent_name} won't load them.",
                format::plural(hidden_not_loaded, "skill", "skills")
            )
        }),
        no_match,
        empty,
        pending_changes,
    }
}

fn managed_origin(p: &PendingSkill) -> Origin {
    use skillmod_core::project::view::ManagedOrigin;
    match p.skill.origin {
        ManagedOrigin::RepositoryLayer => Origin::RepositoryLayer,
        ManagedOrigin::LocalLayer => Origin::LocalLayer,
        ManagedOrigin::UserLayer => Origin::UserLayer,
    }
}

/// The group of a pending skill.
pub fn pending_group(p: &PendingSkill) -> GroupKind {
    group_of(&managed_origin(p))
}

/// Attention keys for the sidebar union (§4.2): distinct entries that need
/// attention for at least one agent.
pub fn attention_keys(screen: &SkillsScreen, all_rows: &[Row]) -> BTreeSet<String> {
    let _ = screen;
    all_rows
        .iter()
        .filter(|r| r.attention.is_some())
        .map(|r| r.key.clone())
        .collect()
}

/// Shadow rule explanation (Technical details only).
pub fn shadow_rule_text(rule: &ShadowRule) -> String {
    rule.describe()
}

/// The three forms of an expected duplicate (§5.3.1), from the agent's
/// rule for identical copies (core's duplicate resolution).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedForm {
    /// The agent uses one copy, by its documented folder order (GitHub
    /// Copilot CLI: first found wins).
    UsesOne,
    /// The agent lists both.
    ShowsBoth,
    /// Unknown (e.g. Cursor).
    Unknown,
}

/// True for Skillmod's own link seen in two folders the agent reads.
pub fn is_expected_duplicate(e: &ViewEntry) -> bool {
    e.origin.is_managed()
        && matches!(
            e.status,
            EntryStatus::Duplicate {
                same_target: true,
                ..
            }
        )
}

/// The form for an expected duplicate entry.
pub fn expected_form(e: &ViewEntry) -> ExpectedForm {
    use skillmod_core::project::view::DuplicateResolution;
    match &e.status {
        EntryStatus::Duplicate { resolution, .. } => match resolution {
            DuplicateResolution::LoadsAll => ExpectedForm::ShowsBoth,
            DuplicateResolution::VariesBySurface => ExpectedForm::UsesOne,
            DuplicateResolution::Unknown => ExpectedForm::Unknown,
        },
        _ => ExpectedForm::Unknown,
    }
}

#[cfg(test)]
mod batch1_tests {
    use super::*;
    use skillmod_core::project::agents::AGENTS;

    fn agent(id: &str) -> &'static AgentSpec {
        AGENTS.iter().find(|a| a.id == id).expect("agent")
    }

    #[test]
    fn claude_user_beats_repository_by_tier_position() {
        // Claude Code's tiers are [Other, User, Project]: Other is listed
        // first, but the home folder still wins over the repository.
        assert_eq!(user_beats_repository(agent("claude")), Some(true));
        assert_eq!(user_beats_repository(agent("gemini")), Some(false));
        assert_eq!(user_beats_repository(agent("codex")), None);
    }

    #[test]
    fn rule_sentences_follow_the_agent_table() {
        assert_eq!(
            rule_sentence(agent("claude")),
            "Claude Code uses your organization's skills first, then the ones in your home folder (~/.claude/skills), then this repository's."
        );
        let gemini = rule_sentence(agent("gemini"));
        assert!(
            gemini.starts_with(
                "Gemini CLI prefers this repository's skills over those in your home folder"
            ),
            "{gemini}"
        );
        assert!(gemini.contains("then extensions"), "{gemini}");
        assert!(gemini.ends_with("and .agents over .gemini."), "{gemini}");
        assert_eq!(
            rule_sentence(agent("codex")),
            format!(
                "{} shows both, including when one is in a nested folder.",
                agent("codex").display_name
            )
        );
        let copilot = rule_sentence(agent("copilot"));
        assert!(
            copilot.contains("CLI uses the first one it finds, looking in .github/skills, then .agents/skills, then .claude/skills."),
            "{copilot}"
        );
        assert!(copilot.ends_with("surfaces may differ."), "{copilot}");
        assert_eq!(
            rule_sentence(agent("cursor")),
            format!(
                "Skillmod doesn't know how {} picks between them.",
                agent("cursor").display_name
            )
        );
    }

    #[test]
    fn reserved_names_sentence() {
        assert_eq!(
            reserved_rule_sentence(agent("claude")).as_deref(),
            Some("Claude Code never loads skills named \"synced\" or \"anthropic-skills\".")
        );
        assert_eq!(reserved_rule_sentence(agent("codex")), None);
    }

    #[test]
    fn place_text_for_new_source_kinds() {
        let claude = agent("claude");
        assert_eq!(
            place_text(claude, ExtraSourceKind::AccountSynced, "", None),
            (
                "Synced from your Claude account".to_owned(),
                "~/.claude/skills/synced · Claude Code keeps these in step with your account"
                    .to_owned()
            )
        );
        assert_eq!(
            place_text(claude, ExtraSourceKind::Mcp, "", None).1,
            "Skills provided by MCP servers you connected to Claude Code"
        );
        assert_eq!(
            place_text(claude, ExtraSourceKind::Managed, "x", Some("/Library/x")).1,
            "/Library/x · Skillmod can't read this folder"
        );
        let gemini = agent("gemini");
        let (label, text) = place_text(
            gemini,
            ExtraSourceKind::Plugin,
            "skills from extensions",
            None,
        );
        assert_eq!(label, "Extensions");
        assert_eq!(
            text,
            format!("Skills from {} extensions", gemini.display_name)
        );
        assert_eq!(
            place_text(claude, ExtraSourceKind::Plugin, "plugins", None).0,
            "Plugins"
        );
    }
}
