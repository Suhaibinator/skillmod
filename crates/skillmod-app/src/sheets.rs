//! Sheet state and the operations behind them (§8, §9.5, F1, F15–F18).
//!
//! Rendering lives in `sheets_ui.rs`. Every core call here runs on the
//! background executor; results are applied only if the same sheet is still
//! open (sheet ids).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{AppContext, Context, Window};
use skillmod_core::ops::diff::{DiffRequest, SkillChangeKind, SnapshotDiff};
use skillmod_core::ops::skills::{SkillsRequest, VersionList, VersionsRequest};
use skillmod_core::ops::verify::{VerifyProblem, VerifyReport, VerifyRequest};
use skillmod_core::project::AgentSpec;
use skillmod_core::project::agents::{AGENTS, Fact};
use skillmod_core::project::projection::{LinkProblem, ProjectionScope, plan_projection};
use skillmod_core::store::Timestamp;
use skillmod_core::store::{GitUrl, Layer, RepoPath, VersionQuery};
use skillmod_core::{CancelToken, Task, WorkspaceRevisions};

use crate::app::{Intent, Root, SkillmodApp, file_label};
use crate::format;
use crate::model::violation_text;
use crate::prefs::ScopeChoice;
use skillmod_core::project::SpecViolation;

static NEXT_SHEET: AtomicU64 = AtomicU64::new(1);

pub use crate::settings::SettingsTab;

/// Async state of a sheet section.
#[derive(Clone, Debug, Default)]
pub enum Load<T> {
    /// Nothing requested.
    #[default]
    Idle,
    /// Running, with progress copy.
    Busy(String),
    /// Done.
    Ready(T),
    /// Failed (inline error copy).
    Failed(String),
}

impl<T> Load<T> {
    /// The value, if ready.
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// True while running.
    pub fn busy(&self) -> bool {
        matches!(self, Load::Busy(_))
    }
}

/// One entry of the version picker (§8.2).
#[derive(Clone, Debug, PartialEq)]
pub struct VersionOption {
    /// Label (`Latest — v1.3.0`, `v1.2.0`).
    pub label: String,
    /// Stored query (always resolved, never "latest").
    pub query: String,
    /// Secondary text (date, resolution).
    pub detail: String,
    /// The current pin.
    pub current: bool,
    /// Different major than the current pin.
    pub major: bool,
    /// Pre-release.
    pub prerelease: bool,
    /// Already downloaded on this computer (filled in when the picker
    /// draws, from the cache).
    pub downloaded: bool,
}

/// Builds version options from core's list.
pub fn version_options(list: &VersionList, current: Option<&str>) -> Vec<VersionOption> {
    let mut out = Vec::new();
    let current_major = current.and_then(|c| {
        list.versions
            .iter()
            .find(|v| v.version.to_string() == c)
            .map(|v| v.version.major())
    });
    if let Some(l) = &list.latest {
        let v = format::version(&l.version);
        // The label already names a stable version; don't repeat it.
        let detail = if l.version.is_pseudo() {
            format!(
                "newest commit {} (no version tags)",
                l.revision.to_string().chars().take(7).collect::<String>()
            )
        } else if l.version.is_stable() {
            String::new()
        } else {
            format!("newest pre-release {v}")
        };
        out.push(VersionOption {
            label: format!("Latest — {v}"),
            query: l.version.to_string(),
            detail,
            current: false,
            major: false,
            prerelease: false,
            downloaded: false,
        });
    }
    let mut versions = list.versions.clone();
    versions.sort_by(|a, b| b.version.cmp(&a.version));
    for v in versions {
        let text = v.version.to_string();
        out.push(VersionOption {
            label: format::version(&v.version),
            current: current == Some(text.as_str()),
            major: current_major.is_some_and(|m| m != v.version.major()),
            prerelease: !v.version.is_stable(),
            downloaded: false,
            detail: format::short_date(v.time),
            query: text,
        });
    }
    out
}

/// Derived identity and URL for a typed source (§8.1). Stopgap for D22:
/// core doesn't expose identity derivation yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedSource {
    /// Identity (`None` for local paths: the user must name it).
    pub identity: Option<String>,
    /// Git URL.
    pub url: String,
    /// Typed as a host path (the URL was derived, not given).
    pub derived_url: bool,
}

/// Derives identity and URL from user input.
pub fn derive_source(text: &str, home: &Path) -> Result<DerivedSource, String> {
    let t = text.trim();
    let bad = || "That isn't a Git URL or host path.".to_owned();
    if t.is_empty() {
        return Err(bad());
    }
    let clean = |s: &str| {
        s.trim_end_matches('/')
            .trim_end_matches(".git")
            .trim_end_matches('/')
            .to_owned()
    };
    if let Some(rest) = t
        .strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"))
    {
        let id = clean(rest);
        if !id.contains('/') {
            return Err(bad());
        }
        return Ok(DerivedSource {
            identity: Some(id),
            url: t.to_owned(),
            derived_url: false,
        });
    }
    if let Some(rest) = t.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
        let (host, path) = rest.split_once('/').ok_or_else(bad)?;
        let host = host.split(':').next().unwrap_or(host);
        return Ok(DerivedSource {
            identity: Some(format!("{host}/{}", clean(path))),
            url: t.to_owned(),
            derived_url: false,
        });
    }
    if let Some(rest) = t.strip_prefix("git@") {
        let (host, path) = rest.split_once(':').ok_or_else(bad)?;
        return Ok(DerivedSource {
            identity: Some(format!("{host}/{}", clean(path))),
            url: t.to_owned(),
            derived_url: false,
        });
    }
    if t.starts_with("file://") {
        return Ok(DerivedSource {
            identity: None,
            url: t.to_owned(),
            derived_url: false,
        });
    }
    if t.starts_with('/') || t.starts_with('~') {
        let path = format::expand_home(t, home);
        return Ok(DerivedSource {
            identity: None,
            url: path.display().to_string(),
            derived_url: false,
        });
    }
    let first = t.split('/').next().unwrap_or("");
    if first.contains('.') && t.contains('/') && !t.contains(' ') {
        let id = clean(t);
        return Ok(DerivedSource {
            url: format!("https://{id}.git"),
            identity: Some(id),
            derived_url: true,
        });
    }
    Err(bad())
}

/// True for URLs teammates can't reach.
pub fn is_local_url(url: &str) -> bool {
    url.starts_with("file://") || url.starts_with('/')
}

/// The folders Skillmod places project links in for the enabled agents.
pub fn placement_dirs(enabled: &[&'static AgentSpec]) -> Vec<String> {
    let scope = ProjectionScope::Repository {
        root: PathBuf::from("/"),
    };
    plan_projection(&scope, enabled)
        .dirs
        .into_iter()
        .map(|d| d.relative)
        .collect()
}

/// A skill found in a source (§8.1 section 3).
#[derive(Clone, Debug, PartialEq)]
pub struct SkillOption {
    /// Folder in the source.
    pub dir: String,
    /// Name (falls back to the folder name).
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Format problems (§5.8.2 copy); any disables the checkbox.
    pub problems: Vec<String>,
    /// `Already in {group}`.
    pub already: Option<&'static str>,
    /// Other folders share this name.
    pub shared_name: bool,
}

/// Add skills sheet state.
#[derive(Clone, Debug)]
pub struct AddSkillsSheet {
    /// Target workspace.
    pub root: Root,
    /// Workspace label.
    pub ws_name: String,
    /// Source as typed.
    pub source: String,
    /// Parse result.
    pub derived: Option<Result<DerivedSource, String>>,
    /// `Edit` disclosure open.
    pub edit_open: bool,
    /// Identity override (Edit / local paths).
    pub identity_override: String,
    /// URL override (Edit).
    pub url_override: String,
    /// Versions.
    pub versions: Load<Vec<VersionOption>>,
    /// Chosen version (index into versions).
    pub version: Option<usize>,
    /// Skills found.
    pub skills: Load<(Vec<SkillOption>, bool)>,
    /// Selected folders.
    pub selected: BTreeSet<String>,
    /// Scope.
    pub scope: ScopeChoice,
    /// "Teammates have this exact path too".
    pub team_path_ok: bool,
    /// Add by folder path open.
    pub by_path: bool,
    /// Skill-list filter.
    pub filter: String,
    /// Sources declared anywhere (identity, url).
    pub known: Vec<(String, String)>,
    /// Declarations in this view: (layer, identity, url).
    pub declared: Vec<(Layer, String, String)>,
    /// Pinned versions in this view: (layer, identity, version).
    pub pins: Vec<(Layer, String, String)>,
    /// Mappings in this view: (layer, identity, dir).
    pub mapped: Vec<(Layer, String, String)>,
    /// `skill.mod` exists.
    pub has_team_file: bool,
    /// Cancel for the running lookup.
    pub cancel: Option<CancelToken>,
}

impl AddSkillsSheet {
    /// Identity to save (override wins).
    pub fn identity(&self) -> Option<String> {
        if !self.identity_override.trim().is_empty() {
            return Some(self.identity_override.trim().to_owned());
        }
        self.derived.as_ref()?.as_ref().ok()?.identity.clone()
    }

    /// URL to save.
    pub fn url(&self) -> Option<String> {
        if !self.url_override.trim().is_empty() {
            return Some(self.url_override.trim().to_owned());
        }
        let derived = self.derived.as_ref()?.as_ref().ok()?;
        // A host path names the source; when it is already declared, its
        // recorded URL is the one to use.
        if derived.derived_url
            && let Some((_, url)) = self.existing()
        {
            return Some(url);
        }
        if derived.derived_url
            && let Some(id) = &derived.identity
            && let Some((_, url)) = self.known.iter().find(|(r, _)| r == id)
        {
            return Some(url.clone());
        }
        Some(derived.url.clone())
    }

    /// The layer the scope writes.
    pub fn layer(&self) -> Layer {
        if self.root.is_none() {
            return Layer::User;
        }
        scope_layer(self.scope)
    }

    /// A declaration of the identity in this view: (layer, url).
    pub fn existing(&self) -> Option<(Layer, String)> {
        let id = self.identity()?;
        self.declared
            .iter()
            .find(|(_, i, _)| *i == id)
            .map(|(l, _, u)| (*l, u.clone()))
    }

    /// The version this view uses for the source now (a local pin wins).
    pub fn current_pin(&self) -> Option<String> {
        let id = self.identity()?;
        let pin = |layer: Layer| {
            self.pins
                .iter()
                .find(|(l, i, _)| *l == layer && *i == id)
                .map(|(_, _, v)| v.clone())
        };
        match self.layer() {
            Layer::User => pin(Layer::User),
            _ => pin(Layer::Local).or_else(|| pin(Layer::Repository)),
        }
    }

    /// The team's pin when adding Only me here from a source only the
    /// team declares.
    fn team_only_pin(&self) -> Option<String> {
        if self.layer() != Layer::Local || self.url_conflict().is_some() {
            return None;
        }
        let id = self.identity()?;
        let has = |layer: Layer| {
            self.declared
                .iter()
                .any(|(l, i, _)| *l == layer && *i == id)
        };
        if has(Layer::Local) || !has(Layer::Repository) {
            return None;
        }
        self.pins
            .iter()
            .find(|(l, i, _)| *l == Layer::Repository && *i == id)
            .map(|(_, _, v)| v.clone())
    }

    /// Only me here at the team's version: write only `map` lines, so the
    /// team's declaration and checksum (and any wait for your OK) still
    /// apply.
    pub fn inherits_team(&self) -> bool {
        let Some(team) = self.team_only_pin() else {
            return false;
        };
        self.chosen().is_some_and(|c| c.query == team)
    }

    /// Only me here at another version than the team's: says that this
    /// also replaces the team's version for you.
    pub fn override_note(&self) -> Option<String> {
        let team = self.team_only_pin()?;
        let chosen = self.chosen()?;
        if chosen.query == team {
            return None;
        }
        let source = format::short_source(&self.identity()?);
        Some(format!(
            "This also switches {source} from the team's {} to {} for you in this repository, for every skill from it. Skillmod records {}'s checksum in skill.local.sum.",
            format::version_str(&team),
            format::version_str(&chosen.query),
            format::version_str(&chosen.query),
        ))
    }

    /// Blocking: same identity with a different URL.
    pub fn url_conflict(&self) -> Option<String> {
        let (layer, other) = self.existing()?;
        let url = self.url()?;
        let same = other == url || other.trim_end_matches(".git") == url.trim_end_matches(".git");
        (!same).then(|| {
            format!(
                "{} is already in {} from {other}. To switch to {url}, use Change Git URL… on the Sources tab. To add a fork next to it, give it its own name.",
                self.identity().unwrap_or_default(),
                file_label(layer)
            )
        })
    }

    /// Team + local-only URL warning applies.
    pub fn team_path_warning(&self) -> Option<String> {
        let url = self.url()?;
        (self.layer() == Layer::Repository && is_local_url(&url)).then(|| {
            format!(
                "Teammates can't reach {url}. Use a URL they can clone, or add it only for you."
            )
        })
    }

    /// Primary button copy.
    pub fn primary_label(&self) -> String {
        let n = self.selected.len();
        if n == 0 {
            return "Add Skills".to_owned();
        }
        let skills = if n == 1 { "Skill" } else { "Skills" };
        match self.layer() {
            Layer::Local => format!("Add {n} {skills} Only for Me Here"),
            Layer::Repository => format!("Add {n} {skills} to Team"),
            Layer::User => format!("Add {n} {skills} for Me Everywhere"),
        }
    }

    /// Why the primary button is disabled, if it is.
    pub fn blocked(&self) -> Option<&'static str> {
        if self.selected.is_empty() {
            return Some("Select at least one skill");
        }
        if self.url_conflict().is_some() {
            return Some("This name is already used for another URL");
        }
        if self.team_path_warning().is_some() && !self.team_path_ok {
            return Some("Teammates can't reach this path");
        }
        if self.identity().is_none() {
            return Some("Choose a name for this source");
        }
        None
    }

    /// The chosen version.
    pub fn chosen(&self) -> Option<&VersionOption> {
        self.versions.ready()?.get(self.version?)
    }

    /// Group label of a layer.
    pub fn group_of(layer: Layer) -> &'static str {
        match layer {
            Layer::Repository => "Team",
            Layer::Local => "Only me here",
            Layer::User => "Me everywhere",
        }
    }
}

/// Layer for a scope choice.
pub fn scope_layer(scope: ScopeChoice) -> Layer {
    match scope {
        ScopeChoice::OnlyMe => Layer::Local,
        ScopeChoice::Team => Layer::Repository,
        ScopeChoice::MeEverywhere => Layer::User,
    }
}

/// Trust and Record Checksum (§9.5): one source.
#[derive(Clone, Debug)]
pub struct TrustSheet {
    /// Workspace.
    pub root: Root,
    /// Source.
    pub repo: String,
    /// Version (as declared).
    pub version: String,
    /// URL.
    pub url: String,
    /// Skills used from it.
    pub skills: Vec<String>,
    /// The version in the last commit's `skill.sum`, if an earlier one.
    pub from: Option<String>,
    /// Download and review (`Downloading … to check it…`). Without an
    /// earlier version the review compares with nothing: every file is new.
    pub review: Load<SnapshotDiff>,
    /// A failed download: its next steps and details.
    pub failure: Option<Failure>,
    /// `{source} {version}` is already downloaded from another URL (a
    /// blocking problem, with `Change Git URL…`).
    pub conflict: Option<String>,
    /// Skill folders whose file list is open (`Show`).
    pub expanded: BTreeSet<String>,
    /// File whose diff is open.
    pub open_file: Option<String>,
    /// The downloaded content's checksum (the real `h1:` line).
    pub hash: Option<String>,
    /// Other waiting sources (`{source} {version}`), a reminder.
    pub others: Vec<String>,
}

impl TrustSheet {
    /// How the review lists skills: against the last commit's version, or
    /// all new for a source new to skill.mod.
    pub fn review_mode(&self) -> ReviewMode {
        if self.from.is_some() {
            ReviewMode::Compared
        } else {
            ReviewMode::AllNew
        }
    }

    /// The review's rows.
    pub fn review_rows(&self) -> Vec<ReviewRow> {
        match self.review.ready() {
            Some(d) => review_rows(d, &self.skills, self.review_mode()),
            None => Vec::new(),
        }
    }

    /// Blocking problems (§9.5): the binding conflict, and a used skill
    /// that has a format problem or is gone in this version.
    pub fn blocking(&self) -> Vec<String> {
        let mut out: Vec<String> = self.conflict.clone().into_iter().collect();
        if let Some(diff) = self.review.ready() {
            out.extend(review_blocking(diff));
        }
        out
    }
}

/// The version of `repo` recorded in a `skill.sum` text (the last commit's).
pub fn sum_version_of(text: &str, repo: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        (parts.next()? == repo).then(|| parts.next().map(str::to_owned))?
    })
}

/// The `Compared` line of the Trust sheet (§9.5).
pub fn trust_compared_line(from: Option<&str>) -> String {
    match from {
        Some(v) => format!(
            "with {}, the version in the last commit's skill.sum",
            format::version_str(v)
        ),
        None => {
            "nothing: this source is new to skill.mod. Look through its files before you trust it."
                .to_owned()
        }
    }
}

/// Change version sheet state (§8.3).
#[derive(Clone, Debug)]
pub struct ChangeVersionSheet {
    /// Workspace.
    pub root: Root,
    /// Workspace name.
    pub ws_name: String,
    /// Source identity.
    pub repo: String,
    /// Layer owning the current declaration.
    pub layer: Layer,
    /// Where to apply.
    pub apply: Layer,
    /// Current version text.
    pub current: Option<String>,
    /// Skills used from the source.
    pub used: Vec<String>,
    /// Versions.
    pub versions: Load<Vec<VersionOption>>,
    /// Chosen version.
    pub version: Option<usize>,
    /// Review.
    pub review: Load<SnapshotDiff>,
    /// Git URL (for a local override declaration).
    pub url: Option<String>,
    /// Skill folders whose file list is open (`Show`).
    pub expanded: BTreeSet<String>,
    /// File whose diff is open.
    pub open_file: Option<String>,
    /// Change Git URL (§8.8); `None` for Change version.
    pub change_url: Option<ChangeUrlFields>,
    /// The running review's cancel token: a new pick cancels it, so a
    /// slower result for an earlier pick never replaces the current one.
    pub review_cancel: Option<CancelToken>,
}

/// The parts of the Change version sheet only Change Git URL has (§8.8).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeUrlFields {
    /// What is typed in `New URL`.
    pub typed: String,
    /// The field check (`That's the current URL.`, not a URL).
    pub check: Option<String>,
    /// The URL whose versions are listed.
    pub looked_up: Option<String>,
    /// `✓ Found …` or the §9.6 inline failure with its next steps.
    pub found: Option<Result<String, Failure>>,
    /// The chosen version is already downloaded from another URL (D22).
    pub conflict: Option<String>,
    /// The current version couldn't be had from the current URL: the
    /// review lists the chosen version's files, uncompared.
    pub uncompared: bool,
    /// "Teammates have this exact path too" (a local path with Team).
    pub team_path_ok: bool,
    /// The local folder in use for this source (`replace`), if any.
    pub local_folder: Option<String>,
    /// Your own Only me here declaration of this source (its URL), when
    /// this sheet changes the team's.
    pub own_override: Option<String>,
    /// Declarations in this view: (layer, identity, url).
    pub declared: Vec<(Layer, String, String)>,
}

impl ChangeUrlFields {
    /// The URL `New URL` stands for now (as typed, derived), if valid.
    pub fn new_url(&self, home: &Path) -> Option<DerivedSource> {
        derive_source(&self.typed, home).ok()
    }

    /// Another identity in this view already uses the new URL (§8.8 info).
    pub fn same_url_info(&self, repo: &str, home: &Path) -> Option<String> {
        let url = self.new_url(home)?.url;
        let norm = |u: &str| {
            u.trim()
                .trim_end_matches('/')
                .trim_end_matches(".git")
                .to_ascii_lowercase()
        };
        let (layer, other, _) = self
            .declared
            .iter()
            .find(|(_, id, u)| id != repo && norm(u) == norm(&url))?;
        Some(format!(
            "{url} is already in {} as {other}. Using it here as well gives the same repository two names.",
            file_label(*layer)
        ))
    }

    /// The new URL's own name differs from the source's (a fork).
    pub fn is_fork(&self, repo: &str, home: &Path) -> bool {
        self.new_url(home)
            .is_some_and(|d| d.identity.as_deref() != Some(repo))
    }
}

/// The last two path segments of a Git URL (`me/tools`).
pub fn url_short(url: &str) -> String {
    let t = url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .trim_end_matches('/');
    let t = t
        .rsplit_once(':')
        .filter(|(a, _)| a.starts_with("git@"))
        .map(|(_, b)| b)
        .unwrap_or(t);
    let mut parts: Vec<&str> = t.split('/').filter(|p| !p.is_empty()).collect();
    let n = parts.len();
    if n >= 2 {
        parts.drain(..n - 2);
    }
    parts.join("/")
}

/// The field check of `New URL` (§8.8); `None` when the text can be looked up.
pub fn change_url_check(typed: &str, current: Option<&str>, home: &Path) -> Option<String> {
    if typed.trim().is_empty() {
        return Some(String::new());
    }
    let derived = match derive_source(typed, home) {
        Ok(d) => d,
        Err(e) => return Some(e),
    };
    let norm = |u: &str| {
        u.trim()
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .to_ascii_lowercase()
    };
    if current.is_some_and(|c| norm(c) == norm(&derived.url)) {
        return Some("That's the current URL.".to_owned());
    }
    None
}

fn s_current_is(choice: &VersionOption) -> bool {
    choice.current
}

/// `+a −b` line counts of a unified diff.
pub fn patch_counts(patch: Option<&str>) -> (usize, usize) {
    let Some(patch) = patch else { return (0, 0) };
    let mut add = 0;
    let mut del = 0;
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

/// Files of a diff under a skill folder.
pub fn skill_files<'a>(
    diff: &'a SnapshotDiff,
    dir: &str,
) -> Vec<&'a skillmod_core::ops::diff::FileChange> {
    let prefix = if dir == "." {
        String::new()
    } else {
        format!("{dir}/")
    };
    diff.files
        .iter()
        .filter(|f| f.path.starts_with(&prefix))
        .collect()
}

/// True when the skill's `SKILL.md` description line changed.
pub fn description_changed(diff: &SnapshotDiff, dir: &str) -> bool {
    let path = if dir == "." {
        "SKILL.md".to_owned()
    } else {
        format!("{dir}/SKILL.md")
    };
    diff.files
        .iter()
        .find(|f| f.path == path)
        .and_then(|f| f.patch.as_deref())
        .is_some_and(|p| {
            p.lines().any(|l| {
                (l.starts_with('+') || l.starts_with('-'))
                    && !l.starts_with("+++")
                    && !l.starts_with("---")
                    && l[1..].trim_start().starts_with("description:")
            })
        })
}

/// Review copy for one skill: `Changed · 3 files (+24 −6)`, plus
/// `Description changed` when it did.
pub fn review_text(
    diff: &SnapshotDiff,
    change: &skillmod_core::ops::diff::SkillChange,
    v: &str,
) -> String {
    let base = change_text(change.kind, v, change.name_after.as_deref());
    if change.kind != SkillChangeKind::Changed {
        return base;
    }
    let files = skill_files(diff, &change.dir);
    let (add, del) = files.iter().fold((0, 0), |(a, d), f| {
        let (x, y) = patch_counts(f.patch.as_deref());
        (a + x, d + y)
    });
    let mut text = format!("Changed · {}", format::plural(files.len(), "file", "files"));
    if add + del > 0 {
        text.push_str(&format!(" (+{add} −{del})"));
    }
    if description_changed(diff, &change.dir) {
        text.push_str(" · Description changed");
    }
    text
}

impl ChangeVersionSheet {
    /// Cancels the running review, if any (its result is dropped).
    pub fn cancel_review(&mut self) {
        if let Some(c) = self.review_cancel.take() {
            c.cancel();
        }
    }

    /// What the switch writes, per file (§8.4 file summary).
    pub fn files_summary(&self) -> Vec<(String, String)> {
        let Some(chosen) = self.chosen() else {
            return Vec::new();
        };
        let to = format::version_str(&chosen.query);
        let (manifest, sum) = match self.apply {
            Layer::Repository => ("skill.mod", "skill.sum"),
            Layer::Local => ("skill.local.mod", "skill.local.sum"),
            Layer::User => ("Your skills file", "Your checksums"),
        };
        let mut out = Vec::new();
        let same_layer = self.apply == self.layer;
        // Change Git URL writes the URL: both `repo` lines name theirs.
        let new_url = self
            .change_url
            .as_ref()
            .and_then(|c| c.looked_up.as_deref());
        let from_git = |url: Option<&str>| match url {
            Some(u) => format!(" from git \"{u}\""),
            None => String::new(),
        };
        let (old_git, new_git) = match new_url {
            Some(u) => (from_git(self.url.as_deref()), from_git(Some(u))),
            None => (String::new(), String::new()),
        };
        if let (true, Some(from)) = (same_layer, self.current.as_deref()) {
            out.push((
                manifest.to_owned(),
                format!(
                    "− repo {} {}{old_git}",
                    self.repo,
                    format::version_str(from)
                ),
            ));
        }
        out.push((
            manifest.to_owned(),
            format!("+ repo {} {to}{new_git}", self.repo),
        ));
        out.push((sum.to_owned(), format!("+ {} {to} h1:…", self.repo)));
        if let (true, Some(from)) = (same_layer, self.current.as_deref()) {
            out.push((
                sum.to_owned(),
                format!("− {} {} h1:…", self.repo, format::version_str(from)),
            ));
        }
        out
    }

    /// The chosen version.
    pub fn chosen(&self) -> Option<&VersionOption> {
        self.versions.ready()?.get(self.version?)
    }

    /// How the review lists skills.
    pub fn review_mode(&self) -> ReviewMode {
        if self.change_url.as_ref().is_some_and(|c| c.uncompared) {
            ReviewMode::NotCompared
        } else {
            ReviewMode::Compared
        }
    }

    /// The `WHAT CHANGES` header (§8.3; §8.8 names both sources, and only
    /// the new one when it couldn't compare).
    pub fn review_head(&self) -> Option<String> {
        let diff = self.review.ready()?;
        let v = format::version(&diff.to.version);
        let new_short = self
            .change_url
            .as_ref()
            .and_then(|c| c.looked_up.as_deref())
            .map(url_short);
        Some(match (&self.change_url, new_short) {
            (Some(c), Some(short)) if c.uncompared => format!("WHAT CHANGES   {short} {v}"),
            (Some(_), Some(short)) => format!(
                "WHAT CHANGES   {} {} → {short} {v}",
                self.url.as_deref().map(url_short).unwrap_or_default(),
                format::version(&diff.from.version)
            ),
            _ => format!(
                "WHAT CHANGES   {} → {v}",
                format::version(&diff.from.version)
            ),
        })
    }

    /// The review's rows.
    pub fn review_rows(&self) -> Vec<ReviewRow> {
        match self.review.ready() {
            Some(d) => review_rows(d, &self.used, self.review_mode()),
            None => Vec::new(),
        }
    }

    /// Change Git URL to a local path for the Team (§8.1's warning).
    pub fn team_path_warning(&self, home: &Path) -> Option<String> {
        let c = self.change_url.as_ref()?;
        let url = c.new_url(home)?.url;
        (self.root.is_some() && self.apply == Layer::Repository && is_local_url(&url)).then(|| {
            format!(
                "Teammates can't reach {url}. Use a URL they can clone, or add it only for you."
            )
        })
    }

    /// The local-path warning applies and its box isn't checked.
    pub fn team_path_blocked(&self, home: &Path) -> bool {
        self.team_path_warning(home).is_some()
            && !self.change_url.as_ref().is_some_and(|c| c.team_path_ok)
    }

    /// Blocking problems from the review.
    pub fn blocking(&self) -> Vec<String> {
        let conflict: Vec<String> = self
            .change_url
            .as_ref()
            .and_then(|c| c.conflict.clone())
            .into_iter()
            .collect();
        let Some(diff) = self.review.ready() else {
            return conflict;
        };
        let mut out = conflict;
        out.extend(self.review_blocking(diff));
        out
    }

    fn review_blocking(&self, diff: &SnapshotDiff) -> Vec<String> {
        review_blocking(diff)
    }

    /// Warnings from the review.
    pub fn warnings(&self) -> Vec<String> {
        let Some(diff) = self.review.ready() else {
            return Vec::new();
        };
        let v = format::version(&diff.to.version);
        let mut out: Vec<String> = diff
            .skills
            .iter()
            .filter(|s| s.mapped && s.kind == SkillChangeKind::Renamed)
            .map(|s| {
                format!(
                    "{} was renamed to \"{}\" in {v}. It will appear under the new name.",
                    s.name_before.clone().unwrap_or_else(|| s.dir.clone()),
                    s.name_after.clone().unwrap_or_default()
                )
            })
            .collect();
        if diff.from.version.major() != diff.to.version.major() && !diff.to.version.is_pseudo() {
            out.push("This is a new major version and may include breaking changes.".to_owned());
        }
        out
    }

    /// Primary button copy.
    pub fn primary_label(&self) -> String {
        let v = self
            .chosen()
            .map(|c| format::version_str(&c.query))
            .unwrap_or_else(|| "…".to_owned());
        // Change Git URL before versions at a new URL are listed: the
        // scope only, never Change version's wording.
        if let Some(c) = &self.change_url
            && (c.looked_up.is_none() || self.chosen().is_none())
        {
            return match (self.root.is_some(), self.layer, self.apply) {
                (true, Layer::Repository, Layer::Repository) => "Switch Team".to_owned(),
                (true, Layer::Repository, Layer::Local) => "Use Only for Me Here".to_owned(),
                _ => "Switch".to_owned(),
            };
        }
        if let Some(url) = self
            .change_url
            .as_ref()
            .and_then(|c| c.looked_up.as_deref())
        {
            let short = url_short(url);
            return match (self.root.is_some(), self.layer, self.apply) {
                (true, Layer::Repository, Layer::Repository) => {
                    format!("Switch Team to {short} {v}")
                }
                (true, Layer::Repository, Layer::Local) => {
                    format!("Use {short} {v} Only for Me Here")
                }
                _ => format!("Switch to {short} {v}"),
            };
        }
        match (self.root.is_some(), self.apply) {
            (false, _) | (_, Layer::User) => format!("Switch to {v}"),
            (true, Layer::Repository) => format!("Switch Team to {v}"),
            (true, Layer::Local) => format!("Switch to {v} Only for Me Here"),
        }
    }
}

/// The §8.3 blocking problems of a review: a used skill removed or with a
/// format problem in the new version.
pub fn review_blocking(diff: &SnapshotDiff) -> Vec<String> {
    let v = format::version(&diff.to.version);
    diff.skills
        .iter()
        .filter(|s| s.mapped)
        .filter_map(|s| {
            let name = s.name_before.clone().unwrap_or_else(|| s.dir.clone());
            match s.kind {
                SkillChangeKind::Removed => Some(format!(
                    "{} doesn't exist in {v}. Remove {name} first, or pick another version.",
                    s.dir
                )),
                SkillChangeKind::BecameInvalid => {
                    Some(format!("{name} has a format problem in {v}."))
                }
                _ => None,
            }
        })
        .collect()
}

/// How a review lists its skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewMode {
    /// Two versions compared (§8.3).
    Compared,
    /// Change Git URL couldn't get the current version from the current
    /// URL: the chosen version's files are listed as new and each used
    /// skill reads `Not compared`.
    NotCompared,
    /// Trust for a source new to skill.mod: every skill and file is new.
    AllNew,
}

/// One row of the review list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewRow {
    /// Skill name.
    pub name: String,
    /// What the row says (`Changed · 1 file (+1 −1)`, `No changes`, …).
    pub text: String,
    /// A skill this view uses (above `Not used here`).
    pub used: bool,
    /// The skill's change, if the diff has one.
    pub change: Option<skillmod_core::ops::diff::SkillChange>,
}

/// The review list's rows (§8.3): used skills alphabetically (changed or
/// not), then the others by kind and name. Uncompared, only used skills.
pub fn review_rows(diff: &SnapshotDiff, used_names: &[String], mode: ReviewMode) -> Vec<ReviewRow> {
    use skillmod_core::ops::diff::SkillChange;
    let v = format::version(&diff.to.version);
    let (mut used, mut other): (Vec<&SkillChange>, Vec<&SkillChange>) =
        diff.skills.iter().partition(|c| c.mapped);
    let name_of = |c: &SkillChange| {
        c.name_before
            .clone()
            .or(c.name_after.clone())
            .unwrap_or_else(|| c.dir.clone())
    };
    let kind_rank = |k: SkillChangeKind| match k {
        SkillChangeKind::Removed | SkillChangeKind::BecameInvalid => 0,
        SkillChangeKind::Renamed => 1,
        SkillChangeKind::Changed => 2,
        SkillChangeKind::Added => 3,
    };
    used.sort_by_key(|c| name_of(c));
    other.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then(name_of(a).cmp(&name_of(b)))
    });
    let text_of = |c: Option<&SkillChange>| match (mode, c) {
        (ReviewMode::NotCompared, _) => "Not compared".to_owned(),
        (ReviewMode::AllNew, Some(_)) => "New".to_owned(),
        (ReviewMode::AllNew, None) => format!("Not in {v}"),
        (ReviewMode::Compared, Some(c)) => review_text(diff, c, &v),
        (ReviewMode::Compared, None) => "No changes".to_owned(),
    };
    let mut rows: Vec<ReviewRow> = used
        .iter()
        .map(|c| ReviewRow {
            name: name_of(c),
            text: text_of(Some(c)),
            used: true,
            change: Some((*c).clone()),
        })
        .collect();
    for u in used_names {
        if !used.iter().any(|c| {
            c.name_before.as_deref() == Some(u.as_str())
                || c.name_after.as_deref() == Some(u.as_str())
                || c.dir.rsplit('/').next() == Some(u.as_str())
        }) {
            rows.push(ReviewRow {
                name: u.clone(),
                text: text_of(None),
                used: true,
                change: None,
            });
        }
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    if mode != ReviewMode::NotCompared {
        rows.extend(other.iter().map(|c| ReviewRow {
            name: name_of(c),
            text: text_of(Some(c)),
            used: false,
            change: Some((*c).clone()),
        }));
    }
    rows
}

/// Per-skill review line (§8.3).
pub fn change_text(kind: SkillChangeKind, v: &str, after: Option<&str>) -> String {
    match kind {
        SkillChangeKind::Added => format!("New in {v}"),
        SkillChangeKind::Removed => format!("Removed in {v}"),
        SkillChangeKind::Changed => "Changed".to_owned(),
        SkillChangeKind::Renamed => format!("Renamed to \"{}\"", after.unwrap_or("")),
        SkillChangeKind::BecameInvalid => format!("Format problem in {v}"),
    }
}

/// Use a local folder sheet (§8.5).
#[derive(Clone, Debug)]
pub struct LocalFolderSheet {
    /// Workspace.
    pub root: Root,
    /// Source.
    pub repo: String,
    /// Current version text.
    pub version: String,
    /// Apply to.
    pub apply: Layer,
    /// Folder as typed.
    pub typed: String,
    /// Folders used from the source: (dir, name).
    pub used: Vec<(String, String)>,
    /// Validation: found names or blocking lines.
    pub check: Option<Result<Vec<String>, Vec<String>>>,
    /// What will be saved.
    pub saved_as: Option<String>,
}

/// Validates a local folder against the folders used from the source. A
/// file-existence check only; core validates fully on write.
pub fn check_local_folder(
    folder: &Path,
    used: &[(String, String)],
) -> Result<Vec<String>, Vec<String>> {
    if !folder.is_dir() {
        return Err(vec![format!("✕ {} isn't a folder.", folder.display())]);
    }
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for (dir, name) in used {
        let md = folder.join(dir).join("SKILL.md");
        if md.is_file() {
            found.push(name.clone());
        } else {
            missing.push(format!("✕ {dir} is missing in this folder."));
        }
    }
    if missing.is_empty() {
        Ok(found)
    } else {
        Err(missing)
    }
}

/// Manage with Skillmod sheet (§8.6).
#[derive(Clone, Debug)]
pub struct AdoptSheet {
    /// Workspace.
    pub root: Root,
    /// The folder found.
    pub path: PathBuf,
    /// Skill name.
    pub name: String,
    /// Source typed.
    pub source: String,
    /// Parse result.
    pub derived: Option<Result<DerivedSource, String>>,
    /// Identity override.
    pub identity_override: String,
    /// Versions.
    pub versions: Load<Vec<VersionOption>>,
    /// Chosen.
    pub version: Option<usize>,
    /// Scope.
    pub scope: ScopeChoice,
    /// Known sources.
    pub known: Vec<(String, String)>,
}

impl AdoptSheet {
    /// Identity.
    pub fn identity(&self) -> Option<String> {
        if !self.identity_override.trim().is_empty() {
            return Some(self.identity_override.trim().to_owned());
        }
        self.derived.as_ref()?.as_ref().ok()?.identity.clone()
    }

    /// Layer.
    pub fn layer(&self) -> Layer {
        if self.root.is_none() {
            return Layer::User;
        }
        scope_layer(self.scope)
    }

    /// Primary copy.
    pub fn primary_label(&self) -> &'static str {
        match self.layer() {
            Layer::Repository => "Manage for Team",
            Layer::Local => "Manage Only for Me Here",
            Layer::User => "Manage for Me Everywhere",
        }
    }
}

/// One line of the Verify sheet (§8.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyLine {
    /// Check name.
    pub check: &'static str,
    /// Glyph: ✓ ⚠ ✕.
    pub glyph: &'static str,
    /// Summary.
    pub summary: String,
    /// Affected items.
    pub items: Vec<String>,
}

/// Groups verify problems into the five checks, in order.
pub fn verify_lines(report: &VerifyReport, home: &Path) -> Vec<VerifyLine> {
    let mut checks: [(&'static str, Vec<String>, bool); 5] = [
        ("Checksums", Vec::new(), true),
        ("Downloaded copies", Vec::new(), true),
        ("Skill format", Vec::new(), true),
        ("Skillmod's links", Vec::new(), false),
        ("Link targets", Vec::new(), false),
    ];
    let p = |path: &Path| format::path_display(path, Some(home));
    for problem in &report.problems {
        match problem {
            VerifyProblem::Manifest { layer, error } => {
                checks[0]
                    .1
                    .push(format!("{}: {}", file_label(*layer), error.message))
            }
            VerifyProblem::MissingChecksum { repo, layer } => checks[0].1.push(format!(
                "{} has no checksum in {}",
                format::short_source(repo.as_str()),
                match layer {
                    Layer::Repository => "skill.sum",
                    Layer::Local => "skill.local.sum",
                    Layer::User => "your skills' checksum file",
                }
            )),
            VerifyProblem::NotCached { repo } => checks[1].1.push(format!(
                "{} isn't downloaded",
                format::short_source(repo.as_str())
            )),
            VerifyProblem::CacheMismatch { repo, error } => checks[1].1.push(format!(
                "{} changed since download: {}",
                format::short_source(repo.as_str()),
                error.message
            )),
            VerifyProblem::Skill { dir, error, .. } => {
                checks[2].1.push(format!("{dir} — {}", error.message))
            }
            VerifyProblem::NameCollision { error } => checks[2].1.push(error.message.clone()),
            VerifyProblem::Link { problem, .. } => match problem {
                LinkProblem::Missing { path } => {
                    checks[3].1.push(format!("{} is missing", p(path)))
                }
                LinkProblem::NotALink { path } => checks[3]
                    .1
                    .push(format!("{} is a folder, not a link", p(path))),
                LinkProblem::NotOwned { path } => checks[3]
                    .1
                    .push(format!("{} isn't recorded as Skillmod's", p(path))),
                LinkProblem::StaleOwnership { path } => checks[3]
                    .1
                    .push(format!("{} is recorded but no longer needed", p(path))),
                LinkProblem::WrongTarget {
                    path,
                    expected,
                    actual,
                } => checks[4].1.push(format!(
                    "{} → {} (expected {})",
                    p(path),
                    p(actual),
                    p(expected)
                )),
                LinkProblem::DanglingTarget { path, target } => {
                    checks[4]
                        .1
                        .push(format!("{} → {} (missing)", p(path), p(target)))
                }
            },
            VerifyProblem::Replacement { dir, .. } => checks[4]
                .1
                .push(format!("Local folder {} is missing", p(dir))),
        }
    }
    checks
        .into_iter()
        .map(|(check, items, danger)| {
            let n = items.len();
            let glyph = if n == 0 {
                "✓"
            } else if danger {
                "✕"
            } else {
                "⚠"
            };
            let summary = if n == 0 {
                let sources = format::plural(report.repos_checked, "source", "sources");
                let skills = format::plural(report.skills_checked, "skill", "skills");
                match check {
                    "Checksums" => format!("{sources} checked, all match"),
                    "Downloaded copies" => format!("{sources} checked, unchanged since download"),
                    "Skill format" => format!("{skills} checked, no problems"),
                    "Skillmod's links" => format!("{skills} checked, all links present"),
                    _ => format!("{skills} checked, all point where expected"),
                }
            } else {
                format::plural(n, "problem", "problems")
            };
            VerifyLine {
                check,
                glyph,
                summary,
                items,
            }
        })
        .collect()
}

/// True when every problem is one a sync can fix.
pub fn sync_can_repair(report: &VerifyReport) -> bool {
    !report.problems.is_empty()
        && report.problems.iter().all(|p| {
            matches!(
                p,
                VerifyProblem::Link {
                    problem: LinkProblem::Missing { .. }
                        | LinkProblem::WrongTarget { .. }
                        | LinkProblem::NotOwned { .. }
                        | LinkProblem::StaleOwnership { .. }
                        | LinkProblem::DanglingTarget { .. },
                    ..
                }
            )
        })
}

/// What a confirmation does.
#[derive(Clone, Debug)]
pub enum ConfirmAction {
    /// Run an edit.
    Intent(Root, Intent),
    /// Stop watching a repository.
    StopWatching(PathBuf),
    /// Enable or disable an agent.
    AgentToggle(&'static str, bool),
    /// Delete unused downloads.
    CleanDownloads,
}

/// Sheet contents.
#[derive(Clone, Debug)]
pub enum SheetKind {
    /// F1.
    Welcome {
        /// Step 1 or 2.
        step: u8,
        /// Rows: (agent id, found, checked).
        agents: Vec<(&'static str, bool, bool)>,
        /// Launched with a path.
        open_path: Option<PathBuf>,
    },
    /// Not a Git repository alert.
    NotGit,
    /// §8.4.
    Confirm {
        /// Title.
        title: String,
        /// Paragraphs.
        body: Vec<String>,
        /// File summary: (file, line).
        files: Vec<(String, String)>,
        /// Primary label.
        primary: String,
        /// Destructive style.
        destructive: bool,
        /// Action.
        action: ConfirmAction,
    },
    /// §8.7.
    Conflict {
        /// Workspace.
        root: Root,
        /// The intent to retry.
        intent: Intent,
        /// Layer.
        layer: Layer,
        /// Text the app had.
        before: String,
        /// Text now.
        after: String,
        /// Show what changed.
        show: bool,
    },
    /// F17 undo conflict.
    UndoConflict {
        /// Edit label.
        label: String,
        /// File.
        file: String,
        /// Core message.
        message: String,
        /// Before.
        before: String,
        /// After.
        after: String,
        /// Expanded.
        show: bool,
    },
    /// Generic error.
    Error {
        /// Title.
        title: String,
        /// Body.
        body: String,
        /// Details (copyable).
        details: String,
    },
    /// §4.5.
    ShowChanges {
        /// Diff text.
        diff: String,
        /// The raw diff is shown (`Show Diff`).
        show_diff: bool,
    },
    /// §8.1.
    AddSkills(Box<AddSkillsSheet>),
    /// §8.3.
    ChangeVersion(Box<ChangeVersionSheet>),
    /// §8.5.
    LocalFolder(Box<LocalFolderSheet>),
    /// §8.6.
    Adopt(Box<AdoptSheet>),
    /// §8.9.
    Verify {
        /// Workspace label.
        name: String,
        /// Workspace.
        root: Root,
        /// Result.
        report: Load<VerifyReport>,
    },
    /// §9.5 trust (one source).
    Trust(Box<TrustSheet>),
    /// Clean up downloads (§16 Storage) dry-run result.
    CleanDownloads {
        /// Result.
        report: Load<(usize, u64)>,
    },
}

/// An open sheet.
#[derive(Clone, Debug)]
pub struct Sheet {
    /// Identity (async results check it).
    pub id: u64,
    /// Contents.
    pub kind: SheetKind,
    /// `{file} changed while this was open.` (F18 step 4).
    pub stale: Option<String>,
    /// Revisions the sheet was opened against.
    pub base: Option<(Root, WorkspaceRevisions)>,
    /// Operation error shown above the buttons.
    pub error: Option<String>,
    /// Operation running (primary disabled).
    pub busy: bool,
}

impl Sheet {
    fn new(kind: SheetKind) -> Self {
        Sheet {
            id: NEXT_SHEET.fetch_add(1, Ordering::Relaxed),
            kind,
            stale: None,
            base: None,
            error: None,
            busy: false,
        }
    }

    /// The review's open file lists and open file (Change version, Change
    /// Git URL, Trust).
    pub fn review_files_mut(&mut self) -> Option<(&mut BTreeSet<String>, &mut Option<String>)> {
        match &mut self.kind {
            SheetKind::ChangeVersion(s) => Some((&mut s.expanded, &mut s.open_file)),
            SheetKind::Trust(s) => Some((&mut s.expanded, &mut s.open_file)),
            _ => None,
        }
    }

    /// The loaded review and its open file.
    pub fn review_diff(&self) -> Option<(&SnapshotDiff, Option<&str>)> {
        match &self.kind {
            SheetKind::ChangeVersion(s) => Some((s.review.ready()?, s.open_file.as_deref())),
            SheetKind::Trust(s) => Some((s.review.ready()?, s.open_file.as_deref())),
            _ => None,
        }
    }

    /// F1 welcome.
    pub fn welcome(home: &Path, open_path: Option<PathBuf>) -> Self {
        let agents = AGENTS
            .iter()
            .map(|a| {
                let found = match a.user_config_dir {
                    Fact::Known(dir) => home.join(dir).is_dir(),
                    _ => false,
                };
                (a.id, found, found)
            })
            .collect();
        Sheet::new(SheetKind::Welcome {
            step: 1,
            agents,
            open_path,
        })
    }

    /// Not a Git repository.
    pub fn not_git() -> Self {
        Sheet::new(SheetKind::NotGit)
    }

    /// §8.7.
    pub fn conflict(
        root: Root,
        intent: Intent,
        layer: Layer,
        before: String,
        after: String,
    ) -> Self {
        Sheet::new(SheetKind::Conflict {
            root,
            intent,
            layer,
            before,
            after,
            show: false,
        })
    }

    /// F17 undo conflict.
    pub fn undo_conflict(
        label: String,
        file: String,
        message: String,
        before: String,
        after: String,
    ) -> Self {
        Sheet::new(SheetKind::UndoConflict {
            label,
            file,
            message,
            before,
            after,
            show: false,
        })
    }

    /// Error alert.
    pub fn error(title: String, body: String, details: String) -> Self {
        Sheet::new(SheetKind::Error {
            title,
            body,
            details,
        })
    }

    /// Show Changes.
    pub fn show_changes(diff: String) -> Self {
        Sheet::new(SheetKind::ShowChanges {
            diff,
            show_diff: false,
        })
    }

    /// A confirmation.
    pub fn confirm(
        title: String,
        body: Vec<String>,
        files: Vec<(String, String)>,
        primary: &str,
        destructive: bool,
        action: ConfirmAction,
    ) -> Self {
        Sheet::new(SheetKind::Confirm {
            title,
            body,
            files,
            primary: primary.to_owned(),
            destructive,
            action,
        })
    }

    /// The welcome sheet can't be dismissed with Esc.
    pub fn is_welcome(&self) -> bool {
        matches!(self.kind, SheetKind::Welcome { .. })
    }

    /// Sheets that close when their edit succeeds.
    pub fn closes_on_success(&self) -> bool {
        matches!(
            self.kind,
            SheetKind::AddSkills(_)
                | SheetKind::ChangeVersion(_)
                | SheetKind::LocalFolder(_)
                | SheetKind::Adopt(_)
                | SheetKind::Confirm { .. }
                | SheetKind::Trust(_)
        )
    }

    /// Sheets that show operation errors inline.
    pub fn accepts_error(&self) -> bool {
        self.closes_on_success()
    }

    /// Sets the inline error.
    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
        self.busy = false;
    }

    /// F18 step 4: the sheet's workspace changed outside the app.
    pub fn mark_stale_if_changed(
        &mut self,
        root: &Root,
        revisions: &WorkspaceRevisions,
        ours: bool,
    ) {
        let Some((base_root, base)) = &self.base else {
            return;
        };
        if base_root != root || base == revisions {
            return;
        }
        if ours {
            self.base = Some((root.clone(), revisions.clone()));
        } else {
            self.stale = Some(if root.is_some() {
                "skill.mod".to_owned()
            } else {
                "Your skills file".to_owned()
            });
        }
    }

    /// Text field changed.
    pub fn on_input(&mut self, key: &str, text: &str) {
        match (&mut self.kind, key) {
            (SheetKind::AddSkills(s), "add-source") => {
                if s.source != text {
                    s.source = text.to_owned();
                    s.derived = None;
                    s.versions = Load::Idle;
                    s.version = None;
                    s.skills = Load::Idle;
                    s.selected.clear();
                    s.identity_override.clear();
                    s.url_override.clear();
                    s.team_path_ok = false;
                }
            }
            (SheetKind::AddSkills(s), "add-identity") => s.identity_override = text.to_owned(),
            (SheetKind::AddSkills(s), "add-url") => s.url_override = text.to_owned(),
            (SheetKind::AddSkills(s), "add-filter") => s.filter = text.to_owned(),
            (SheetKind::Adopt(s), "adopt-source") => {
                if s.source != text {
                    s.source = text.to_owned();
                    s.derived = None;
                    s.versions = Load::Idle;
                    s.version = None;
                }
            }
            (SheetKind::Adopt(s), "adopt-identity") => s.identity_override = text.to_owned(),
            (SheetKind::ChangeVersion(s), "cu-url") => {
                if let Some(c) = s.change_url.as_mut()
                    && c.typed != text
                {
                    c.typed = text.to_owned();
                    c.check = None;
                    c.team_path_ok = false;
                    c.found = None;
                    c.looked_up = None;
                    c.conflict = None;
                    s.versions = Load::Idle;
                    s.version = None;
                    s.cancel_review();
                    s.review = Load::Idle;
                    s.expanded.clear();
                    s.open_file = None;
                }
            }
            _ => {}
        }
    }
}

/// A unified line diff (small inputs: manifests).
pub fn line_diff(before: &str, after: &str) -> Vec<(char, String)> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            out.push((' ', a[i].to_owned()));
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push(('+', b[j].to_owned()));
            j += 1;
        } else {
            out.push(('-', a[i].to_owned()));
            i += 1;
        }
    }
    out
}

/// Friendly copy for a failed lookup (§8.1 inline errors, §9.6 inline
/// form).
pub fn lookup_error(report: &skillmod_core::ErrorReport, url: &str) -> String {
    lookup_failure(report, url).message
}

/// A failed lookup or download in a sheet: the §9.6 inline text, its next
/// steps, and what `Copy Details` copies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    /// Inline text.
    pub message: String,
    /// Next steps.
    pub steps: Vec<crate::gitcopy::NextStep>,
    /// Core's full message and hint.
    pub details: String,
}

impl Failure {
    /// A failure with only text (no Git access kind).
    pub fn text(message: impl Into<String>) -> Self {
        let message = message.into();
        Failure {
            details: message.clone(),
            message,
            steps: Vec::new(),
        }
    }
}

/// What `Copy Details` copies for a core error.
pub fn error_details(report: &skillmod_core::ErrorReport) -> String {
    match &report.hint {
        Some(h) => format!("{}\n{h}", report.message),
        None => report.message.clone(),
    }
}

/// [`lookup_error`] with the §9.6 next steps for the error's kind.
pub fn lookup_failure(report: &skillmod_core::ErrorReport, url: &str) -> Failure {
    use skillmod_core::ErrorKind;
    let details = error_details(report);
    if report.kind == ErrorKind::Offline {
        return Failure {
            message: "You're offline. Adding skills needs a connection, unless this version is already downloaded.".to_owned(),
            steps: Vec::new(),
            details,
        };
    }
    let source = report
        .repo
        .as_deref()
        .map(format::short_source)
        .unwrap_or_else(|| format::short_source(url.trim_end_matches(".git")));
    let (message, steps) = match crate::gitcopy::for_report(
        report,
        url,
        &source,
        "This",
        crate::gitcopy::Context::Sheet,
    ) {
        Some(c) if c.inline.is_empty() => (c.short, c.steps),
        Some(c) => (c.inline, c.steps),
        None => (report.message.clone(), Vec::new()),
    };
    Failure {
        message,
        steps,
        details,
    }
}

impl SkillmodApp {
    /// The core workspace the open sheet targets.
    fn sheet_workspace(&self) -> Option<skillmod_core::Workspace> {
        let root = match &self.sheet.as_ref()?.kind {
            SheetKind::AddSkills(s) => s.root.clone(),
            SheetKind::ChangeVersion(s) => s.root.clone(),
            SheetKind::LocalFolder(s) => s.root.clone(),
            SheetKind::Adopt(s) => s.root.clone(),
            _ => return None,
        };
        self.ws(&root)?.workspace.clone()
    }

    fn sheet_id(&self) -> Option<u64> {
        self.sheet.as_ref().map(|s| s.id)
    }

    fn base_for(&self, root: &Root) -> Option<(Root, WorkspaceRevisions)> {
        let data = self.ws(root)?.data.as_ref()?;
        Some((root.clone(), data.snapshot.revisions.clone()))
    }

    /// Runs a background job and applies it if the sheet is still open.
    /// The job gets a task whose cancel token is kept with the sheet:
    /// closing the sheet (`Esc`, `Cancel`, another sheet) cancels the Git
    /// work it started.
    pub fn sheet_job<T: Send + 'static>(
        &mut self,
        job: impl FnOnce(&Task) -> T + Send + 'static,
        apply: impl FnOnce(&mut Sheet, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.sheet_job_task(Task::new(), job, apply, cx);
    }

    /// [`Self::sheet_job`] with a task made by the caller (which keeps its
    /// token for an in-sheet `Cancel`).
    pub fn sheet_job_task<T: Send + 'static>(
        &mut self,
        task: Task,
        job: impl FnOnce(&Task) -> T + Send + 'static,
        apply: impl FnOnce(&mut Sheet, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.sheet_id() else { return };
        self.spawned += 1;
        let token = task.cancel_token();
        self.sheet_tokens.push((id, token.clone()));
        let job_task = cx.background_spawn(async move { job(&task) });
        cx.spawn(async move |this, cx| {
            let value = job_task.await;
            this.update(cx, |app, cx| {
                // A cancelled lookup's result is dropped: `Cancel` already
                // put the sheet back.
                if token.is_cancelled() {
                    return;
                }
                if let Some(sheet) = app.sheet.as_mut()
                    && sheet.id == id
                {
                    apply(sheet, value);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancels the background work of sheets that are no longer open.
    pub fn reap_sheet_jobs(&mut self) {
        let open = self.sheet_id();
        self.sheet_tokens.retain(|(id, token)| {
            if Some(*id) == open && !token.is_cancelled() {
                true
            } else {
                token.cancel();
                false
            }
        });
    }

    /// Closes the open sheet and cancels the work it started.
    pub fn close_sheet(&mut self) {
        self.sheet.take();
        self.picker = crate::picker::PickerUi::default();
        self.reap_sheet_jobs();
    }

    /// The open sheet's source, for the picker's downloaded marks:
    /// (identity, URL the versions were listed from).
    pub fn picker_source(&self) -> Option<(String, String)> {
        match &self.sheet.as_ref()?.kind {
            SheetKind::ChangeVersion(s) => {
                let url = match &s.change_url {
                    Some(c) => c.looked_up.clone()?,
                    None => s.url.clone()?,
                };
                Some((s.repo.clone(), url))
            }
            SheetKind::AddSkills(s) => {
                let d = s.derived.as_ref()?.as_ref().ok()?;
                Some((d.identity.clone()?, d.url.clone()))
            }
            _ => None,
        }
    }

    /// Versions of a source already downloaded from that URL (§8.2
    /// `download` icon), as stored queries.
    pub fn downloaded_versions(&self, repo: &str, url: &str) -> BTreeSet<String> {
        let (Ok(r), Ok(u)) = (RepoPath::new(repo), GitUrl::parse(url)) else {
            return BTreeSet::new();
        };
        let key = u.source_key();
        self.skillmod
            .store()
            .cache()
            .entries_of(&r)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|e| e.source_key == key)
                    .map(|e| format::version_str(&e.version.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Cancels the open sheet's running lookups and downloads, keeping it
    /// open (an in-sheet `Cancel`).
    pub fn cancel_sheet_jobs(&mut self) {
        let open = self.sheet_id();
        self.sheet_tokens.retain(|(id, token)| {
            if Some(*id) == open {
                token.cancel();
            }
            false
        });
    }

    /// Sources declared in any watched workspace: (identity, url).
    pub fn known_sources(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for ws in &self.workspaces {
            if let Some(d) = &ws.data {
                for ((_, repo), (_, url)) in &d.manifests.repos {
                    if !out.iter().any(|(r, _)| r == repo) {
                        out.push((repo.clone(), url.clone()));
                    }
                }
            }
        }
        out
    }

    // ------------------------------------------------------------------
    // Add skills (§8.1)

    /// Opens Add skills for the selected workspace.
    pub fn open_add_skills(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        let Some(ws) = self.ws(&root) else { return };
        let data = ws.data.clone();
        let scope = if root.is_none() {
            ScopeChoice::MeEverywhere
        } else {
            self.prefs
                .ws(root.as_deref())
                .last_scope
                .unwrap_or_default()
        };
        let mut declared = Vec::new();
        let mut pins = Vec::new();
        let mut mapped = Vec::new();
        let mut has_team_file = false;
        if let Some(d) = &data {
            for ((layer, repo), (version, url)) in &d.manifests.repos {
                declared.push((*layer, repo.clone(), url.clone()));
                pins.push((*layer, repo.clone(), version.clone()));
            }
            mapped = d.manifests.maps.clone();
            has_team_file = d.manifests.has_team_file;
        }
        let sheet = AddSkillsSheet {
            root: root.clone(),
            ws_name: ws.name.clone(),
            source: String::new(),
            derived: None,
            edit_open: false,
            identity_override: String::new(),
            url_override: String::new(),
            versions: Load::Idle,
            version: None,
            skills: Load::Idle,
            selected: BTreeSet::new(),
            scope,
            team_path_ok: false,
            by_path: false,
            filter: String::new(),
            known: self.known_sources(),
            declared,
            pins,
            mapped,
            has_team_file,
            cancel: None,
        };
        let mut s = Sheet::new(SheetKind::AddSkills(Box::new(sheet)));
        s.base = self.base_for(&root);
        self.sheet = Some(s);
        self.inputs.clear();
        let input = self.input(
            "add-source",
            "github.com/owner/repo or a Git URL",
            "",
            window,
            cx,
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        self.input("add-identity", "example.com/you/tools", "", window, cx);
        self.input("add-url", "https://…", "", window, cx);
        self.input("add-filter", "Filter…", "", window, cx);
        self.input(
            "add-path",
            "Folder inside the source, e.g. skills/review",
            "",
            window,
            cx,
        );
        cx.notify();
    }

    /// Prefills the source field (recent sources).
    pub fn add_skills_use_source(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.inputs.get("add-source").cloned() {
            input.update(cx, |i, cx| i.set_value(source.clone(), window, cx));
        }
        if let Some(sheet) = self.sheet.as_mut() {
            sheet.on_input("add-source", &source);
        }
        self.add_skills_find(cx);
    }

    /// `Add as Separate Source…` (§8.8): closes Change Git URL and opens
    /// Add skills with the URL filled in and `Name in skill.mod` open.
    pub fn add_as_separate_source(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = match self.sheet.as_ref().map(|s| &s.kind) {
            Some(SheetKind::ChangeVersion(s)) => Some(s.root.clone()),
            _ => None,
        };
        self.close_sheet();
        if let Some(root) = root {
            self.selected = root;
        }
        self.open_add_skills(window, cx);
        if let Some(input) = self.inputs.get("add-source").cloned() {
            input.update(cx, |i, cx| i.set_value(url.clone(), window, cx));
        }
        let home = self.home.clone();
        if let Some(sheet) = self.sheet.as_mut() {
            sheet.on_input("add-source", &url);
            if let SheetKind::AddSkills(s) = &mut sheet.kind {
                s.derived = Some(derive_source(&url, &home));
                s.edit_open = true;
            }
        }
        if let Some(input) = self.inputs.get("add-identity").cloned() {
            input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    /// `Find Skills`: parse, then list versions.
    pub fn add_skills_find(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        let Some(workspace) = self.sheet_workspace() else {
            return;
        };
        let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        let derived = derive_source(&s.source, &home);
        s.derived = Some(derived.clone());
        let Ok(derived) = derived else { return };
        if derived.identity.is_none() {
            s.edit_open = true;
        }
        let Some(identity) = s.identity() else { return };
        if s.url_conflict().is_some() {
            return;
        }
        let url = s.url().unwrap_or_default();
        let declared = s.existing().is_some();
        s.versions = Load::Busy(format!(
            "Looking up versions of {}…",
            format::short_source(&identity)
        ));
        s.version = None;
        s.skills = Load::Idle;
        if let Some(c) = s.cancel.take() {
            c.cancel();
        }
        let task = Task::new();
        s.cancel = Some(task.cancel_token());
        self.sheet_job_task(
            task,
            move |task| {
                let repo = RepoPath::new(&identity).map_err(|e| e.to_string())?;
                let git = if declared {
                    None
                } else {
                    Some(GitUrl::parse(&url).map_err(|e| e.to_string())?)
                };
                workspace
                    .versions(
                        VersionsRequest {
                            repo,
                            git,
                            offline: false,
                        },
                        task,
                    )
                    .map_err(|e| lookup_error(&e.report(), &url))
            },
            |sheet, result| {
                if let SheetKind::AddSkills(s) = &mut sheet.kind {
                    s.cancel = None;
                    match result {
                        Ok(list) => {
                            // A source this view already uses starts at the
                            // version in use, so adding a skill never
                            // switches versions unless the user picks one.
                            let current = s.current_pin();
                            let options = version_options(&list, current.as_deref());
                            s.version = Some(options.iter().position(|o| o.current).unwrap_or(0));
                            s.versions = Load::Ready(options);
                        }
                        Err(e) => s.versions = Load::Failed(e),
                    }
                }
            },
            cx,
        );
        self.add_skills_scan(cx);
    }

    /// Lists skills for the chosen version (runs after versions load).
    pub fn add_skills_scan(&mut self, cx: &mut Context<Self>) {
        // Wait for versions: re-scheduled by `add_skills_pick_version`.
        let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            ..
        }) = self.sheet.as_ref()
        else {
            return;
        };
        if s.versions.busy() {
            // Poll until versions are ready (they arrive on the foreground).
            let id = self.sheet_id();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                this.update(cx, |app, cx| {
                    if app.sheet_id() == id {
                        app.add_skills_scan(cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        let Some(choice) = s.chosen().cloned() else {
            return;
        };
        self.add_skills_pick_version(None, Some(choice), cx);
    }

    /// Picks a version (index) and rescans skills.
    pub fn add_skills_pick_version(
        &mut self,
        index: Option<usize>,
        choice: Option<VersionOption>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.sheet_workspace() else {
            return;
        };
        let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if let Some(i) = index {
            s.version = Some(i);
        }
        let Some(choice) = choice.or_else(|| s.chosen().cloned()) else {
            return;
        };
        let Some(identity) = s.identity() else { return };
        let url = s.url().unwrap_or_default();
        let declared = s.existing().is_some();
        let mapped: Vec<(Layer, String)> = s
            .mapped
            .iter()
            .filter(|(_, r, _)| *r == identity)
            .map(|(l, _, d)| (*l, d.clone()))
            .collect();
        s.selected.clear();
        s.skills = Load::Busy(format!(
            "Downloading {} {}…",
            format::short_source(&identity),
            format::version_str(&choice.query)
        ));
        // A slower scan for an earlier pick never replaces this one's.
        if let Some(c) = s.cancel.take() {
            c.cancel();
        }
        let task = Task::new();
        s.cancel = Some(task.cancel_token());
        self.sheet_job_task(
            task,
            move |task| {
                let repo = RepoPath::new(&identity).map_err(|e| e.to_string())?;
                let git = if declared {
                    None
                } else {
                    Some(GitUrl::parse(&url).map_err(|e| e.to_string())?)
                };
                let query = VersionQuery::parse(&choice.query).map_err(|e| e.to_string())?;
                let found = workspace
                    .skills(
                        SkillsRequest {
                            repo,
                            query,
                            git,
                            offline: false,
                        },
                        task,
                    )
                    .map_err(|e| lookup_error(&e.report(), &url))?;
                let mut options: Vec<SkillOption> = found
                    .skills
                    .iter()
                    .map(|f| {
                        let name = f.doc.name.clone().unwrap_or_else(|| {
                            f.dir.rsplit('/').next().unwrap_or(&f.dir).to_owned()
                        });
                        let problems = f
                            .doc
                            .violations
                            .iter()
                            .filter(|v| !matches!(v, SpecViolation::NameDirectoryMismatch { .. }))
                            .map(violation_text)
                            .collect();
                        let already = mapped
                            .iter()
                            .find(|(_, d)| *d == f.dir)
                            .map(|(l, _)| AddSkillsSheet::group_of(*l));
                        SkillOption {
                            dir: f.dir.clone(),
                            name,
                            description: f.doc.description.clone(),
                            problems,
                            already,
                            shared_name: false,
                        }
                    })
                    .collect();
                let names: Vec<String> = options.iter().map(|o| o.name.clone()).collect();
                for o in &mut options {
                    o.shared_name = names.iter().filter(|n| **n == o.name).count() > 1;
                }
                Ok((options, found.truncated))
            },
            |sheet, result: Result<(Vec<SkillOption>, bool), String>| {
                if let SheetKind::AddSkills(s) = &mut sheet.kind {
                    s.cancel = None;
                    s.skills = match result {
                        Ok(v) => Load::Ready(v),
                        Err(e) => Load::Failed(e),
                    };
                }
            },
            cx,
        );
    }

    /// Toggles a skill checkbox (radio behavior for shared names).
    pub fn add_skills_toggle(&mut self, dir: &str, cx: &mut Context<Self>) {
        if let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            ..
        }) = self.sheet.as_mut()
        {
            let Some((options, _)) = s.skills.ready() else {
                return;
            };
            let Some(opt) = options.iter().find(|o| o.dir == dir).cloned() else {
                return;
            };
            if !opt.problems.is_empty() || opt.already.is_some() {
                return;
            }
            if !s.selected.remove(dir) {
                if opt.shared_name {
                    let others: Vec<String> = options
                        .iter()
                        .filter(|o| o.name == opt.name && o.dir != dir)
                        .map(|o| o.dir.clone())
                        .collect();
                    for o in others {
                        s.selected.remove(&o);
                    }
                }
                s.selected.insert(dir.to_owned());
            }
        }
        cx.notify();
    }

    /// `Add by Folder Path…` → `Check`.
    pub fn add_skills_by_path(&mut self, cx: &mut Context<Self>) {
        let path = self.input_text("add-path", cx);
        if let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            error,
            ..
        }) = self.sheet.as_mut()
        {
            let dir = path.trim().trim_matches('/').to_owned();
            if dir.is_empty() {
                return;
            }
            if let Err(e) = skillmod_core::store::manifest::SkillDir::new(&dir) {
                *error = Some(format!(
                    "The folder must be inside {}. ({e})",
                    s.identity().unwrap_or_default()
                ));
                return;
            }
            if let Load::Ready((options, _)) = &mut s.skills {
                if let Some(o) = options.iter().find(|o| o.dir == dir) {
                    if o.problems.is_empty() && o.already.is_none() {
                        s.selected.insert(dir);
                    }
                } else {
                    // Not found by the bounded scan: add it; core
                    // validates on write.
                    options.push(SkillOption {
                        name: dir.rsplit('/').next().unwrap_or(&dir).to_owned(),
                        dir: dir.clone(),
                        description: None,
                        problems: Vec::new(),
                        already: None,
                        shared_name: false,
                    });
                    s.selected.insert(dir);
                }
            }
        }
        cx.notify();
    }

    /// Primary button of Add skills.
    pub fn add_skills_commit(&mut self, add_source_only: bool, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::AddSkills(s),
            busy,
            stale,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if stale.is_some() || (!add_source_only && s.blocked().is_some()) {
            return;
        }
        let Some(identity) = s.identity() else { return };
        let Some(choice) = s.chosen().cloned() else {
            return;
        };
        let layer = s.layer();
        let declared_in_target = s
            .declared
            .iter()
            .any(|(l, r, _)| *l == layer && *r == identity);
        let options = s.skills.ready().map(|(o, _)| o.clone()).unwrap_or_default();
        let dirs: Vec<String> = if add_source_only {
            Vec::new()
        } else {
            s.selected.iter().cloned().collect()
        };
        let names: Vec<String> = dirs
            .iter()
            .map(|d| {
                options
                    .iter()
                    .find(|o| &o.dir == d)
                    .map(|o| o.name.clone())
                    .unwrap_or_else(|| d.clone())
            })
            .collect();
        let map_only = !add_source_only && s.inherits_team();
        let intent = Intent::Get {
            repo: identity,
            query: choice.query.clone(),
            git: if declared_in_target || map_only {
                None
            } else {
                s.url()
            },
            dirs,
            names,
            layer,
            change_version: false,
            map_only,
        };
        *busy = true;
        let root = if layer == Layer::User {
            None
        } else {
            s.root.clone()
        };
        let scope = s.scope;
        let ws_root = s.root.clone();
        if ws_root.is_some() {
            self.remember_scope(&ws_root, scope);
        }
        self.run_intent(&root, intent, cx);
    }

    // ------------------------------------------------------------------
    // Confirmations (§8.4)

    fn link_of(&self, root: &Root, name: &str) -> Option<(String, String)> {
        let data = self.ws(root)?.data.as_ref()?;
        data.views.iter().find_map(|v| {
            v.view.entries.iter().find_map(|e| {
                (e.name == name)
                    .then_some(e.location.link.as_ref())
                    .flatten()
                    .and_then(|l| Some((l.repo.as_ref()?.to_string(), l.dir.clone()?)))
            })
        })
    }

    /// Share with team / Move to Only me here.
    pub fn confirm_move(&mut self, root: &Root, name: String, from: Layer, to: Layer) {
        let map_line = self
            .link_of(root, &name)
            .map(|(repo, dir)| format!("map {repo} \"{dir}\""))
            .unwrap_or_else(|| format!("map … \"{name}\""));
        let files = vec![
            (file_label(to).to_owned(), format!("+ {map_line}")),
            (file_label(from).to_owned(), format!("− {map_line}")),
        ];
        let intent = Intent::Move {
            name: name.clone(),
            from,
            to,
        };
        let sheet = if to == Layer::Repository {
            Sheet::confirm(
                format!("Share \"{name}\" with your team?"),
                vec!["It moves from skill.local.mod to skill.mod. Teammates get it after you commit skill.mod and skill.sum and they pull. Skillmod doesn't commit for you.".to_owned()],
                files,
                "Share with Team",
                false,
                ConfirmAction::Intent(root.clone(), intent),
            )
        } else {
            Sheet::confirm(
                format!("Move \"{name}\" to Only me here?"),
                vec!["It's removed from skill.mod and added to skill.local.mod. You keep it; teammates lose it once you commit skill.mod. To stop getting it yourself while your team keeps it, use Turn Off for Me Here instead.".to_owned()],
                files,
                "Move to Only Me Here",
                false,
                ConfirmAction::Intent(root.clone(), intent),
            )
        };
        self.open_with_base(sheet, root);
    }

    fn open_with_base(&mut self, mut sheet: Sheet, root: &Root) {
        sheet.base = self.base_for(root);
        self.sheet = Some(sheet);
    }

    /// Remove a skill.
    pub fn confirm_remove(&mut self, root: &Root, name: String, layer: Layer) {
        let (title, body, primary) = match layer {
            Layer::Repository => (
                format!("Remove \"{name}\" from the team?"),
                "Teammates lose it once you commit skill.mod. The downloaded copy stays until you clean up downloads.",
                "Remove",
            ),
            Layer::Local => (
                format!("Remove \"{name}\"?"),
                "Only affects you, in this repository. skill.local.mod isn't in Git, so Undo is available only until you quit Skillmod.",
                "Remove",
            ),
            Layer::User => (
                format!("Remove \"{name}\" from every repository?"),
                "It's removed from your skills on this computer. Repositories that list it for their team are not affected. This file isn't in Git, so Undo is available only until you quit Skillmod.",
                "Remove",
            ),
        };
        let files = self
            .link_of(root, &name)
            .map(|(repo, dir)| {
                vec![(
                    file_label(layer).to_owned(),
                    format!("− map {repo} \"{dir}\""),
                )]
            })
            .unwrap_or_default();
        let target = if layer == Layer::User {
            None
        } else {
            root.clone()
        };
        let sheet = Sheet::confirm(
            title,
            vec![body.to_owned()],
            files,
            primary,
            true,
            ConfirmAction::Intent(target, Intent::Remove { name, layer }),
        );
        self.open_with_base(sheet, root);
    }

    /// Remove a source and its skills.
    pub fn confirm_remove_source(&mut self, root: &Root, repo: String, layer: Layer) {
        let skills: Vec<String> = self
            .ws(root)
            .and_then(|w| w.data.as_ref())
            .map(|d| {
                d.manifests
                    .maps
                    .iter()
                    .filter(|(l, r, _)| *l == layer && *r == repo)
                    .map(|(_, _, dir)| dir.rsplit('/').next().unwrap_or(dir).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let group = AddSkillsSheet::group_of(layer);
        let mut body = Vec::new();
        if !skills.is_empty() {
            body.push(format!(
                "This also removes {}: {}.",
                format::plural(skills.len(), "skill", "skills"),
                skills.join(", ")
            ));
        }
        body.push(match layer {
            Layer::Repository => "Teammates lose them once you commit skill.mod.".to_owned(),
            _ => "This file isn't in Git, so Undo is available only until you quit Skillmod."
                .to_owned(),
        });
        let sheet = Sheet::confirm(
            format!("Remove {} from {group}?", format::short_source(&repo)),
            body,
            vec![(file_label(layer).to_owned(), format!("− repo {repo}"))],
            "Remove Source",
            true,
            ConfirmAction::Intent(
                root.clone(),
                Intent::RemoveSource {
                    repo,
                    layer,
                    skills,
                },
            ),
        );
        self.open_with_base(sheet, root);
    }

    /// Remove unused sources (tidy).
    pub fn confirm_tidy(&mut self, root: &Root, layer: Layer, unused: Vec<String>) {
        let sheet = Sheet::confirm(
            format!(
                "Remove {}?",
                format::plural(unused.len(), "unused source", "unused sources")
            ),
            vec![unused.join(", "), "No skill uses them.".to_owned()],
            unused
                .iter()
                .map(|r| (file_label(layer).to_owned(), format!("− repo {r}")))
                .collect(),
            "Remove",
            true,
            ConfirmAction::Intent(root.clone(), Intent::Tidy { layer }),
        );
        self.open_with_base(sheet, root);
    }

    /// Stop using a local folder.
    pub fn confirm_stop_local(&mut self, root: &Root, repo: String, layer: Layer) {
        let data = self.ws(root).and_then(|w| w.data.clone());
        let dir = data
            .as_ref()
            .and_then(|d| d.manifests.replaces.get(&repo).map(|(_, dir)| dir.clone()))
            .unwrap_or_default();
        let version = data
            .as_ref()
            .and_then(|d| {
                d.manifests
                    .repos
                    .iter()
                    .filter(|((_, r), _)| *r == repo)
                    .map(|(_, (v, _))| format::version_str(v))
                    .next()
            })
            .unwrap_or_else(|| "the pinned version".to_owned());
        let target = if layer == Layer::User {
            None
        } else {
            root.clone()
        };
        let sheet = Sheet::confirm(
            format!("Stop using {dir} for {}?", format::short_source(&repo)),
            vec![format!(
                "Your files in {dir} are not changed. Skills come from {version} again."
            )],
            vec![(
                file_label(layer).to_owned(),
                format!("− replace {repo} => {dir}"),
            )],
            &format!("Go Back to {version}"),
            false,
            ConfirmAction::Intent(target, Intent::Unreplace { repo, layer, dir }),
        );
        self.open_with_base(sheet, root);
    }

    /// Stop watching a repository.
    pub fn confirm_stop_watching(&mut self, root: &Path) {
        self.sheet = Some(self.stop_watching_sheet(root));
    }

    /// The §8.4 Stop Watching confirmation. If Skillmod's Git hooks are
    /// installed, it says they stay (§16.2).
    pub fn stop_watching_sheet(&self, root: &Path) -> Sheet {
        // Q9: core's remove_watched_repository does not remove links, so the
        // copy says what actually happens.
        let name = format::folder_name(root);
        let mut body = vec!["Skillmod stops syncing it. Links it already placed there stay until you remove them. Your skill.mod and skill.local.mod files are not changed.".to_owned()];
        if self.hooks.get(root).is_some_and(|h| h.any_installed()) {
            body.push(format!(
                "Skillmod's Git hooks stay in {name}. Turn them off first if you don't want them."
            ));
        }
        Sheet::confirm(
            format!("Stop watching {name}?"),
            body,
            Vec::new(),
            "Stop Watching",
            false,
            ConfirmAction::StopWatching(root.to_path_buf()),
        )
    }

    /// F15 confirmation.
    pub fn confirm_agent_toggle(&mut self, id: &'static str, enable: bool) {
        if let Some(sheet) = self.agent_toggle_sheet(id, enable) {
            self.sheet = Some(sheet);
        }
    }

    /// The F15 confirmation for enabling or disabling an agent.
    pub fn agent_toggle_sheet(&self, id: &'static str, enable: bool) -> Option<Sheet> {
        let agent = AGENTS.iter().find(|a| a.id == id)?;
        let mut after: Vec<&'static AgentSpec> = self.enabled.clone();
        if enable {
            after.push(agent);
        } else {
            after.retain(|a| a.id != id);
        }
        let dirs = if enable {
            placement_dirs(&after)
        } else {
            let now = placement_dirs(&self.enabled);
            let later = placement_dirs(&after);
            now.into_iter().filter(|d| !later.contains(d)).collect()
        };
        let dirs = if dirs.is_empty() {
            "the folders it reads".to_owned()
        } else {
            dirs.join(" and ")
        };
        let repos = self.workspaces.len().saturating_sub(1);
        let (title, body, primary) = if enable {
            (
                format!("Start placing skills for {}?", agent.display_name),
                format!(
                    "Skillmod will add links in {dirs} in {} and your home folder.",
                    format::plural(repos, "repository", "repositories")
                ),
                "Start",
            )
        } else {
            (
                format!("Stop placing skills for {}?", agent.display_name),
                format!(
                    "Skillmod removes the links it created in {dirs} that no other enabled agent needs."
                ),
                "Stop",
            )
        };
        Some(Sheet::confirm(
            title,
            vec![body],
            Vec::new(),
            primary,
            false,
            ConfirmAction::AgentToggle(id, enable),
        ))
    }

    /// Runs the confirmation's action.
    pub fn run_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.as_mut() else {
            return;
        };
        if sheet.stale.is_some() || sheet.busy {
            return;
        }
        let SheetKind::Confirm { action, .. } = &sheet.kind else {
            return;
        };
        let action = action.clone();
        match action {
            ConfirmAction::Intent(root, intent) => {
                sheet.busy = true;
                self.run_intent(&root, intent, cx);
            }
            ConfirmAction::StopWatching(path) => {
                self.close_sheet();
                self.stop_watching(&path, cx);
            }
            ConfirmAction::AgentToggle(id, enable) => {
                self.close_sheet();
                self.set_agent_enabled(id, enable, cx);
            }
            ConfirmAction::CleanDownloads => {
                self.close_sheet();
                self.clean_downloads(true, cx);
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Change version (§8.3)

    /// Opens Change version.
    pub fn open_change_version(
        &mut self,
        root: &Root,
        repo: String,
        layer: Layer,
        preselect: Option<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.ws(root) else { return };
        let data = ws.data.clone();
        let current = data.as_ref().and_then(|d| {
            d.manifests
                .repos
                .get(&(layer, repo.clone()))
                .map(|(v, _)| v.clone())
        });
        let url = data.as_ref().and_then(|d| {
            d.manifests
                .repos
                .iter()
                .find(|((_, r), _)| *r == repo)
                .map(|(_, (_, u))| u.clone())
        });
        let used = data
            .as_ref()
            .map(|d| {
                d.manifests
                    .maps
                    .iter()
                    .filter(|(_, r, _)| *r == repo)
                    .map(|(_, _, dir)| dir.rsplit('/').next().unwrap_or(dir).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let sheet = ChangeVersionSheet {
            root: root.clone(),
            ws_name: ws.name.clone(),
            repo: repo.clone(),
            layer,
            apply: if root.is_none() { Layer::User } else { layer },
            current: current.clone(),
            used,
            versions: Load::Busy(format!(
                "Looking up versions of {}…",
                format::short_source(&repo)
            )),
            version: None,
            review: Load::Idle,
            url,
            expanded: BTreeSet::new(),
            open_file: None,
            change_url: None,
            review_cancel: None,
        };
        self.open_with_base(Sheet::new(SheetKind::ChangeVersion(Box::new(sheet))), root);
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        self.sheet_job(
            move |task| {
                let r = RepoPath::new(&repo).map_err(|e| e.to_string())?;
                workspace
                    .versions(
                        VersionsRequest {
                            repo: r,
                            git: None,
                            offline: false,
                        },
                        task,
                    )
                    .map_err(|e| lookup_error(&e.report(), &repo))
            },
            move |sheet, result| {
                if let SheetKind::ChangeVersion(s) = &mut sheet.kind {
                    match result {
                        Ok(list) => {
                            let options = version_options(&list, current.as_deref());
                            let pick = preselect
                                .as_ref()
                                .and_then(|p| options.iter().position(|o| &o.query == p));
                            s.versions = Load::Ready(options);
                            s.version = pick;
                        }
                        Err(e) => s.versions = Load::Failed(e),
                    }
                }
            },
            cx,
        );
        // A preselected version starts its review once versions load.
        self.change_version_review_when_ready(cx);
    }

    fn change_version_review_when_ready(&mut self, cx: &mut Context<Self>) {
        let id = self.sheet_id();
        cx.spawn(async move |this, cx| {
            for _ in 0..600 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let done = this
                    .update(cx, |app, cx| {
                        if app.sheet_id() != id {
                            return true;
                        }
                        let Some(Sheet {
                            kind: SheetKind::ChangeVersion(s),
                            ..
                        }) = app.sheet.as_ref()
                        else {
                            return true;
                        };
                        if s.versions.busy() {
                            return false;
                        }
                        if let Some(i) = s.version {
                            app.change_version_pick(i, cx);
                        }
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Picks a version and loads the review.
    pub fn change_version_pick(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        s.version = Some(index);
        s.expanded.clear();
        s.open_file = None;
        s.cancel_review();
        let Some(choice) = s.chosen().cloned() else {
            return;
        };
        let from = s.current.clone().unwrap_or_default();
        s.review = Load::Busy(format!(
            "Comparing {} and {}…",
            format::version_str(&from),
            format::version_str(&choice.query)
        ));
        let repo = s.repo.clone();
        let root = s.root.clone();
        let new_url = s.change_url.as_ref().and_then(|c| c.looked_up.clone());
        let old_url = s.url.clone();
        if let Some(url) = &new_url {
            // Already downloaded from another URL (D22): checked against the
            // download cache before comparing, so the review never rebinds.
            let conflict = self.binding_conflict(&repo, &choice.query, url, s_current_is(&choice));
            if let Some(Sheet {
                kind: SheetKind::ChangeVersion(s),
                ..
            }) = self.sheet.as_mut()
                && let Some(c) = s.change_url.as_mut()
            {
                c.conflict = conflict.clone();
                if conflict.is_some() {
                    s.review = Load::Idle;
                    cx.notify();
                    return;
                }
            }
            if let Some(Sheet {
                kind: SheetKind::ChangeVersion(s),
                ..
            }) = self.sheet.as_mut()
            {
                s.review = Load::Busy(format!(
                    "Comparing {} {} and {} {}…",
                    format::short_source(&repo),
                    format::version_str(&from),
                    url_short(url),
                    format::version_str(&choice.query)
                ));
            }
        }
        let Some(workspace) = self.ws(&root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let task = Task::new();
        if let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            ..
        }) = self.sheet.as_mut()
        {
            s.review_cancel = Some(task.cancel_token());
        }
        self.sheet_job_task(
            task,
            move |task| {
                let r = RepoPath::new(&repo).map_err(|e| e.to_string())?;
                let to = VersionQuery::parse(&choice.query).map_err(|e| e.to_string())?;
                let git = match &new_url {
                    Some(u) => Some(GitUrl::parse(u).map_err(|e| e.to_string())?),
                    None => None,
                };
                // Change Git URL compares the current version at the
                // current URL with the chosen one at the new URL (D12).
                let from_git = match (&new_url, &old_url) {
                    (Some(_), Some(u)) => GitUrl::parse(u).ok(),
                    _ => None,
                };
                let request = |from: Option<VersionQuery>| DiffRequest {
                    repo: r.clone(),
                    from,
                    to: to.clone(),
                    git: git.clone(),
                    from_git: from_git.clone(),
                    offline: false,
                    content: true,
                };
                match workspace.diff(request(None), task) {
                    Ok(d) => Ok((d, false)),
                    Err(e) if e.is_cancelled() => Err(String::new()),
                    // The current version can't be had from the current URL
                    // (the repository moved away, or the cached copy is
                    // bound elsewhere): list the chosen version's files as
                    // new, and say it wasn't compared.
                    Err(_) if git.is_some() && from_git.is_some() => workspace
                        .diff(request(Some(VersionQuery::None)), task)
                        .map(|d| (d, true))
                        .map_err(|e| {
                            lookup_error(&e.report(), new_url.as_deref().unwrap_or(&repo))
                        }),
                    Err(e) => Err(lookup_error(&e.report(), &repo)),
                }
            },
            |sheet, result| {
                if let SheetKind::ChangeVersion(s) = &mut sheet.kind {
                    s.review_cancel = None;
                    s.review = match result {
                        Ok((d, uncompared)) => {
                            if let Some(c) = s.change_url.as_mut() {
                                c.uncompared = uncompared;
                            }
                            Load::Ready(d)
                        }
                        Err(e) => Load::Failed(e),
                    };
                }
            },
            cx,
        );
    }

    /// `⌘Enter` (§8.3, §8.8): applies Change Version or Change Git URL when
    /// its primary button is enabled.
    pub fn sheet_apply(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            busy,
            stale,
            ..
        }) = self.sheet.as_ref()
        else {
            return;
        };
        let ok = s.review.ready().is_some()
            && s.blocking().is_empty()
            && !s.team_path_blocked(&self.home)
            && !*busy
            && stale.is_none();
        if ok {
            self.picker = crate::picker::PickerUi::default();
            self.change_version_commit(cx);
        }
    }

    /// Primary of Change version.
    pub fn change_version_commit(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            busy,
            stale,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if stale.is_some() || !s.blocking().is_empty() || s.team_path_blocked(&self.home) {
            return;
        }
        let Some(choice) = s.chosen().cloned() else {
            return;
        };
        if let Some(url) = s.change_url.as_ref().and_then(|c| c.looked_up.clone()) {
            let intent = Intent::ChangeUrl {
                repo: s.repo.clone(),
                url,
                query: choice.query,
                layer: s.apply,
                old_url: s.url.clone().unwrap_or_default(),
            };
            *busy = true;
            let root = s.root.clone();
            self.run_intent(&root, intent, cx);
            return;
        }
        let declared_in_target = s.apply == s.layer;
        let intent = Intent::Get {
            repo: s.repo.clone(),
            query: choice.query,
            git: if declared_in_target {
                None
            } else {
                s.url.clone()
            },
            dirs: Vec::new(),
            names: Vec::new(),
            layer: s.apply,
            change_version: true,
            map_only: false,
        };
        *busy = true;
        let root = s.root.clone();
        self.run_intent(&root, intent, cx);
    }

    // ------------------------------------------------------------------
    // Change Git URL (§8.8)

    /// The layer whose manifest declares `repo` (Team first), for the
    /// entry points that only know the source.
    pub fn declaring_layer(&self, root: &Root, repo: &str) -> Layer {
        if root.is_none() {
            return Layer::User;
        }
        let Some(data) = self.ws(root).and_then(|w| w.data.clone()) else {
            return Layer::Repository;
        };
        [Layer::Repository, Layer::Local, Layer::User]
            .into_iter()
            .find(|l| data.manifests.repos.contains_key(&(*l, repo.to_owned())))
            .unwrap_or(Layer::Repository)
    }

    /// Opens Change Git URL for a declared source; `prefill` comes from
    /// §8.1 or an error that names a URL.
    pub fn open_change_url(
        &mut self,
        root: &Root,
        repo: String,
        layer: Layer,
        prefill: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.ws(root) else { return };
        let data = ws.data.clone();
        let decl = data
            .as_ref()
            .and_then(|d| d.manifests.repos.get(&(layer, repo.clone())).cloned());
        let used = data
            .as_ref()
            .map(|d| {
                d.manifests
                    .maps
                    .iter()
                    .filter(|(l, r, _)| *l == layer && *r == repo)
                    .map(|(_, _, dir)| dir.rsplit('/').next().unwrap_or(dir).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let typed = prefill.unwrap_or_default();
        let sheet = ChangeVersionSheet {
            root: root.clone(),
            ws_name: ws.name.clone(),
            repo: repo.clone(),
            layer,
            apply: if root.is_none() { Layer::User } else { layer },
            current: decl.as_ref().map(|(v, _)| v.clone()),
            used,
            versions: Load::Idle,
            version: None,
            review: Load::Idle,
            url: decl.map(|(_, u)| u),
            expanded: BTreeSet::new(),
            open_file: None,
            review_cancel: None,
            change_url: Some(ChangeUrlFields {
                typed: typed.clone(),
                local_folder: data
                    .as_ref()
                    .and_then(|d| d.manifests.replacement(&repo, root.is_none()))
                    .map(|(_, dir)| dir.clone()),
                own_override: (layer == Layer::Repository)
                    .then(|| {
                        data.as_ref().and_then(|d| {
                            d.manifests
                                .repos
                                .get(&(Layer::Local, repo.clone()))
                                .map(|(_, u)| u.clone())
                        })
                    })
                    .flatten(),
                declared: data
                    .as_ref()
                    .map(|d| {
                        d.manifests
                            .repos
                            .iter()
                            .map(|((l, r), (_, u))| (*l, r.clone(), u.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
                ..ChangeUrlFields::default()
            }),
        };
        self.open_with_base(Sheet::new(SheetKind::ChangeVersion(Box::new(sheet))), root);
        self.inputs.clear();
        let input = self.input(
            "cu-url",
            "github.com/owner/repo or a Git URL",
            &typed,
            window,
            cx,
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// `Find Versions` (or `Enter` in `New URL`): versions at the new URL.
    pub fn change_url_find(&mut self, cx: &mut Context<Self>) {
        let typed = self.input_text("cu-url", cx);
        let home = self.home.clone();
        let offline = self.offline;
        let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        let current = s.url.clone();
        let Some(c) = s.change_url.as_mut() else {
            return;
        };
        c.typed = typed.clone();
        c.found = None;
        c.looked_up = None;
        c.conflict = None;
        c.check = change_url_check(&typed, current.as_deref(), &home);
        if c.check.is_some() || offline {
            cx.notify();
            return;
        }
        let Ok(derived) = derive_source(&typed, &home) else {
            return;
        };
        let url = derived.url;
        let host = crate::gitcopy::url_parts(&url).host;
        s.versions = Load::Busy(format!("Looking up versions at {host}…"));
        s.version = None;
        s.cancel_review();
        s.review = Load::Idle;
        let repo = s.repo.clone();
        let current_version = s.current.clone();
        let root = s.root.clone();
        let Some(workspace) = self.ws(&root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let job_url = url.clone();
        self.sheet_job(
            move |task| {
                let r = RepoPath::new(&repo).map_err(|e| Failure::text(e.to_string()))?;
                let git = GitUrl::parse(&job_url).map_err(|e| Failure::text(e.to_string()))?;
                workspace
                    .versions(
                        VersionsRequest {
                            repo: r,
                            git: Some(git),
                            offline: false,
                        },
                        task,
                    )
                    .map_err(|e| lookup_failure(&e.report(), &job_url))
            },
            move |sheet, result| {
                let SheetKind::ChangeVersion(s) = &mut sheet.kind else {
                    return;
                };
                let Some(c) = s.change_url.as_mut() else {
                    return;
                };
                match result {
                    Ok(list) => {
                        let options = version_options(&list, current_version.as_deref());
                        let short = url_short(&url);
                        let tagged = list.versions.len();
                        c.found = Some(Ok(if tagged == 0 {
                            format!("✓ Found {short}. It has no tags yet; you can pin a commit.")
                        } else {
                            format!(
                                "✓ Found {} at {short}.",
                                format::plural(tagged, "version", "versions")
                            )
                        }));
                        c.looked_up = Some(url.clone());
                        // Default: Latest (newest stable, else newest).
                        s.version = options
                            .iter()
                            .position(|o| !o.prerelease)
                            .or((!options.is_empty()).then_some(0));
                        s.versions = Load::Ready(options);
                    }
                    Err(e) => {
                        c.found = Some(Err(e));
                        s.versions = Load::Idle;
                    }
                }
            },
            cx,
        );
        self.change_version_review_when_ready(cx);
        cx.notify();
    }

    /// `Cancel` beside `Looking up versions at {host}…`: stops the lookup;
    /// the field keeps its text.
    pub fn change_url_cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel_sheet_jobs();
        if let Some(Sheet {
            kind: SheetKind::ChangeVersion(s),
            ..
        }) = self.sheet.as_mut()
        {
            s.versions = Load::Idle;
            s.review = Load::Idle;
            if let Some(c) = s.change_url.as_mut() {
                c.found = None;
                c.looked_up = None;
            }
        }
        cx.notify();
    }

    /// The D22 binding check: `{repo} {version}` downloaded from another URL.
    fn binding_conflict(
        &self,
        repo: &str,
        query: &str,
        url: &str,
        chosen_is_current: bool,
    ) -> Option<String> {
        let r = RepoPath::new(repo).ok()?;
        let key = GitUrl::parse(url).ok()?.source_key();
        let entries = self.skillmod.store().cache().entries_of(&r).ok()?;
        let wanted = format::version_str(query);
        let other = entries.iter().find(|e| {
            format::version_str(&e.version.to_string()) == wanted && e.source_key != key
        })?;
        let mut text = format!(
            "{} {wanted} was already downloaded from {}. Skillmod won't mix two sources under one name and version. Pick another version, or add the fork as its own source with its own name.",
            format::short_source(repo),
            other.origin
        );
        if chosen_is_current {
            text.push_str(" If the repository only moved, switch when the next version is tagged at the new address.");
        }
        Some(text)
    }

    // ------------------------------------------------------------------
    // Local folder (§8.5)

    /// Opens Use a local folder.
    pub fn open_local_folder(
        &mut self,
        root: &Root,
        repo: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = self.ws(root).and_then(|w| w.data.clone()) else {
            return;
        };
        let version = data
            .manifests
            .repos
            .iter()
            .find(|((_, r), _)| *r == repo)
            .map(|(_, (v, _))| format::version_str(v))
            .unwrap_or_default();
        let used = data
            .manifests
            .maps
            .iter()
            .filter(|(_, r, _)| *r == repo)
            .map(|(_, _, d)| (d.clone(), d.rsplit('/').next().unwrap_or(d).to_owned()))
            .collect();
        let sheet = LocalFolderSheet {
            root: root.clone(),
            repo,
            version,
            apply: if root.is_none() {
                Layer::User
            } else {
                Layer::Local
            },
            typed: String::new(),
            used,
            check: None,
            saved_as: None,
        };
        self.open_with_base(Sheet::new(SheetKind::LocalFolder(Box::new(sheet))), root);
        self.inputs.clear();
        self.input("local-folder", "../tools", "", window, cx);
        cx.notify();
    }

    /// Re-validates the local folder field.
    pub fn local_folder_check(&mut self, cx: &mut Context<Self>) {
        let typed = self.input_text("local-folder", cx);
        let home = self.home.clone();
        let Some(Sheet {
            kind: SheetKind::LocalFolder(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        s.typed = typed.clone();
        if typed.trim().is_empty() {
            s.check = None;
            s.saved_as = None;
            return;
        }
        let cwd = s.root.clone().unwrap_or_else(|| home.clone());
        let expanded = format::expand_home(typed.trim(), &home);
        let absolute = if expanded.is_absolute() {
            expanded.clone()
        } else {
            cwd.join(&expanded)
        };
        s.check = Some(check_local_folder(&absolute, &s.used));
        let root = s.root.clone();
        let apply = s.apply;
        let saved = self.ws(&root).and_then(|w| w.workspace.as_ref()).map(|w| {
            w.replacement_dir_for(apply, &expanded, &cwd)
                .display()
                .to_string()
        });
        if let Some(Sheet {
            kind: SheetKind::LocalFolder(s),
            ..
        }) = self.sheet.as_mut()
        {
            s.saved_as = saved;
        }
        cx.notify();
    }

    /// `Choose…`.
    pub fn local_folder_choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |app, window, cx| {
                    if let Some(input) = app.inputs.get("local-folder").cloned() {
                        input.update(cx, |i, cx| {
                            i.set_value(path.display().to_string(), window, cx)
                        });
                    }
                    app.local_folder_check(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Primary of Use a local folder.
    pub fn local_folder_commit(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::LocalFolder(s),
            busy,
            stale,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if stale.is_some() || !matches!(s.check, Some(Ok(_))) {
            return;
        }
        let Some(dir) = s.saved_as.clone() else {
            return;
        };
        *busy = true;
        let intent = Intent::Replace {
            repo: s.repo.clone(),
            dir,
            layer: s.apply,
        };
        let root = if s.apply == Layer::User {
            None
        } else {
            s.root.clone()
        };
        self.run_intent(&root, intent, cx);
    }

    // ------------------------------------------------------------------
    // Adopt (§8.6)

    /// Opens Manage with Skillmod.
    pub fn open_adopt(
        &mut self,
        root: &Root,
        path: PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside_repo = root.as_ref().is_some_and(|r| path.starts_with(r));
        let scope = if !inside_repo {
            ScopeChoice::MeEverywhere
        } else {
            self.prefs
                .ws(root.as_deref())
                .last_scope
                .unwrap_or_default()
        };
        let sheet = AdoptSheet {
            root: root.clone(),
            path,
            name,
            source: String::new(),
            derived: None,
            identity_override: String::new(),
            versions: Load::Idle,
            version: None,
            scope,
            known: self.known_sources(),
        };
        self.open_with_base(Sheet::new(SheetKind::Adopt(Box::new(sheet))), root);
        self.inputs.clear();
        self.input(
            "adopt-source",
            "github.com/owner/repo or a Git URL",
            "",
            window,
            cx,
        );
        self.input("adopt-identity", "example.com/you/tools", "", window, cx);
        cx.notify();
    }

    /// Looks up versions for the adopt source.
    pub fn adopt_find(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        let Some(Sheet {
            kind: SheetKind::Adopt(s),
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        let derived = derive_source(&s.source, &home);
        s.derived = Some(derived.clone());
        let Ok(derived) = derived else { return };
        let Some(identity) = s.identity() else { return };
        let url = derived.url.clone();
        let declared = s.known.iter().any(|(r, _)| *r == identity);
        s.versions = Load::Busy(format!(
            "Looking up versions of {}…",
            format::short_source(&identity)
        ));
        let root = s.root.clone();
        let Some(workspace) = self.ws(&root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        self.sheet_job(
            move |task| {
                let repo = RepoPath::new(&identity).map_err(|e| e.to_string())?;
                let git = if declared {
                    None
                } else {
                    Some(GitUrl::parse(&url).map_err(|e| e.to_string())?)
                };
                let first = workspace.versions(
                    VersionsRequest {
                        repo: repo.clone(),
                        git: git.clone(),
                        offline: false,
                    },
                    task,
                );
                // Declared elsewhere but not in this view: retry with the URL.
                let list = match first {
                    Err(_) if git.is_none() => workspace.versions(
                        VersionsRequest {
                            repo,
                            git: Some(GitUrl::parse(&url).map_err(|e| e.to_string())?),
                            offline: false,
                        },
                        task,
                    ),
                    other => other,
                };
                list.map_err(|e| lookup_error(&e.report(), &url))
            },
            |sheet, result| {
                if let SheetKind::Adopt(s) = &mut sheet.kind {
                    match result {
                        Ok(list) => {
                            s.versions = Load::Ready(version_options(&list, None));
                            s.version = Some(0);
                        }
                        Err(e) => s.versions = Load::Failed(e),
                    }
                }
            },
            cx,
        );
    }

    /// Primary of adopt.
    pub fn adopt_commit(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::Adopt(s),
            busy,
            stale,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if stale.is_some() {
            return;
        }
        let Some(identity) = s.identity() else { return };
        let Some(choice) = s.versions.ready().and_then(|v| v.get(s.version?)).cloned() else {
            return;
        };
        let url = s
            .derived
            .as_ref()
            .and_then(|d| d.as_ref().ok())
            .map(|d| d.url.clone());
        let layer = s.layer();
        let intent = Intent::Adopt {
            path: s.path.clone(),
            name: s.name.clone(),
            repo: identity,
            query: choice.query,
            git: url,
            layer,
        };
        *busy = true;
        let root = if layer == Layer::User {
            None
        } else {
            s.root.clone()
        };
        if s.root.is_some() {
            let r = s.root.clone();
            let scope = s.scope;
            self.remember_scope(&r, scope);
        }
        self.run_intent(&root, intent, cx);
    }

    // ------------------------------------------------------------------
    // Verify (§8.9), trust (§9.5), updates, downloads

    /// Runs Verify for the selected workspace.
    pub fn open_verify(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        let Some(ws) = self.ws(&root) else { return };
        let Some(workspace) = ws.workspace.clone() else {
            return;
        };
        let name = ws.name.clone();
        self.sheet = Some(Sheet::new(SheetKind::Verify {
            name: name.clone(),
            root: root.clone(),
            report: Load::Busy("Verifying…".to_owned()),
        }));
        let task = Task::new();
        let (aid, _) = self.start_activity_pub(
            format!("Verifying {name}"),
            root.clone(),
            Some(task.cancel_token()),
        );
        let agents = Some(
            self.enabled
                .iter()
                .map(|a| skillmod_core::project::AgentId::new(a.id))
                .collect(),
        );
        let home = self.home.clone();
        self.spawned += 1;
        let job =
            cx.background_spawn(async move { workspace.verify(VerifyRequest { agents }, &task) });
        let id = self.sheet_id();
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                let detail = match &result {
                    Ok(r) => verify_lines(r, &home)
                        .iter()
                        .map(|l| format!("{} {} — {}", l.glyph, l.check, l.summary))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Err(e) => e.report().message,
                };
                app.finish_activity_pub(
                    aid,
                    result.as_ref().is_ok_and(|r| r.ok()),
                    format!("Verified {name}"),
                    Some(detail),
                );
                if app.sheet_id() == id
                    && let Some(Sheet {
                        kind: SheetKind::Verify { report, .. },
                        ..
                    }) = app.sheet.as_mut()
                {
                    *report = match result {
                        Ok(r) => Load::Ready(r),
                        Err(e) => Load::Failed(e.report().message),
                    };
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens the trust sheet for one team source; opening downloads the
    /// version into the download cache to check it (§9.5).
    pub fn open_trust(&mut self, root: &Root, repo: String, cx: &mut Context<Self>) {
        let Some(ws) = self.ws(root) else { return };
        let data = ws.data.clone();
        let (version, url) = data
            .as_ref()
            .and_then(|d| {
                d.manifests
                    .repos
                    .get(&(Layer::Repository, repo.clone()))
                    .cloned()
            })
            .unwrap_or_default();
        let skills = data
            .as_ref()
            .map(|d| {
                d.manifests
                    .maps
                    .iter()
                    .filter(|(l, r, _)| *l == Layer::Repository && *r == repo)
                    .map(|(_, _, dir)| dir.rsplit('/').next().unwrap_or(dir).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        let others = self
            .waiting_sources(ws)
            .into_iter()
            .filter(|w| w.repo != repo)
            .map(|w| {
                format!(
                    "{} {}",
                    format::short_source(&w.repo),
                    format::version_str(&w.version)
                )
            })
            .collect();
        let git = self.skillmod.git_program().to_path_buf();
        // The last commit's line for this source, even for the same version
        // (a line removed locally since): compare with what's committed.
        let from = root
            .as_deref()
            .and_then(|r| crate::gitstatus::head_file(&git, r, "skill.sum"))
            .and_then(|text| sum_version_of(&text, &repo));
        let v = format::version_str(&version);
        // Already downloaded from another URL: blocking, nothing to fetch.
        let conflict = RepoPath::new(&repo).ok().and_then(|r| {
            let key = GitUrl::parse(&url).ok()?.source_key();
            let entries = self.skillmod.store().cache().entries_of(&r).ok()?;
            let other = entries.iter().find(|e| {
                format::version_str(&e.version.to_string()) == v && e.source_key != key
            })?;
            Some(format!(
                "{} {v} was already downloaded from a different URL ({}).",
                format::short_source(&repo),
                other.origin
            ))
        });
        let sheet = TrustSheet {
            root: root.clone(),
            repo: repo.clone(),
            version: v.clone(),
            url: url.clone(),
            skills,
            from: from.clone(),
            review: if conflict.is_some() {
                Load::Idle
            } else {
                Load::Busy(format!(
                    "Downloading {} {v} to check it…",
                    format::short_source(&repo)
                ))
            },
            failure: None,
            conflict: conflict.clone(),
            expanded: BTreeSet::new(),
            open_file: None,
            hash: None,
            others,
        };
        self.open_with_base(Sheet::new(SheetKind::Trust(Box::new(sheet))), root);
        if conflict.is_some() {
            cx.notify();
            return;
        }
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let offline = self.offline;
        self.sheet_job(
            move |task| {
                let r = RepoPath::new(&repo).map_err(|e| Failure::text(e.to_string()))?;
                let to = VersionQuery::parse(&version).map_err(|e| Failure::text(e.to_string()))?;
                // A source new to skill.mod compares with nothing: every
                // file and skill is listed as new.
                let from_q = match &from {
                    Some(f) => VersionQuery::parse(f).map_err(|e| Failure::text(e.to_string()))?,
                    None => VersionQuery::None,
                };
                let diff = workspace
                    .diff(
                        DiffRequest {
                            repo: r.clone(),
                            from: Some(from_q),
                            to,
                            git: None,
                            from_git: None,
                            offline,
                            content: true,
                        },
                        task,
                    )
                    .map_err(|e| {
                        let report = e.report();
                        if offline || report.kind == skillmod_core::ErrorKind::Offline {
                            Failure::text(format!(
                                "You're offline. Skillmod needs to download {} {} to check it.",
                                format::short_source(&repo),
                                format::version_str(&version)
                            ))
                        } else {
                            lookup_failure(&report, &url)
                        }
                    })?;
                let hash = workspace.untrusted_sources().ok().and_then(|list| {
                    list.into_iter()
                        .find(|u| u.repo == r)
                        .and_then(|u| u.downloaded)
                        .map(|h| h.to_string())
                });
                Ok((diff, hash))
            },
            |sheet, result: Result<(SnapshotDiff, Option<String>), Failure>| {
                if let SheetKind::Trust(t) = &mut sheet.kind {
                    match result {
                        Ok((diff, hash)) => {
                            t.review = Load::Ready(diff);
                            t.hash = hash;
                        }
                        Err(f) => {
                            t.review = Load::Failed(f.message.clone());
                            t.failure = Some(f);
                        }
                    }
                }
            },
            cx,
        );
        cx.notify();
    }

    /// `Trust and Record in skill.sum`: core records this one source's
    /// checksum (never another's), then a frozen sync places it.
    pub fn trust_commit(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::Trust(t),
            busy,
            stale,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        if stale.is_some()
            || !matches!(t.review, Load::Ready(_))
            || *busy
            || !t.blocking().is_empty()
        {
            return;
        }
        let root = t.root.clone();
        // Core's trust records whatever skill.mod declares now; record only
        // the version (and URL) this sheet reviewed. If skill.mod moved on,
        // review again instead (§9.5: the user has seen that source's URL,
        // version, commit, and skills).
        if self.refresh_trust_sheet(&root, cx) {
            return;
        }
        let Some(Sheet {
            kind: SheetKind::Trust(t),
            busy,
            ..
        }) = self.sheet.as_mut()
        else {
            return;
        };
        *busy = true;
        let intent = Intent::Trust {
            repo: t.repo.clone(),
            version: t.version.clone(),
            layer: Layer::Repository,
        };
        self.run_intent(&root, intent, cx);
    }

    /// If the open Trust sheet no longer matches what the team's skill.mod
    /// declares for its source (as last loaded), opens it again for the
    /// declared version, or closes it when the source is gone. Returns true
    /// if the sheet changed.
    pub fn refresh_trust_sheet(&mut self, root: &Root, cx: &mut Context<Self>) -> bool {
        let Some(Sheet {
            kind: SheetKind::Trust(t),
            ..
        }) = self.sheet.as_ref()
        else {
            return false;
        };
        if &t.root != root {
            return false;
        }
        let repo = t.repo.clone();
        let reviewed = (t.version.clone(), t.url.clone());
        let Some(data) = self.ws(root).and_then(|w| w.data.clone()) else {
            return false;
        };
        match data.manifests.repos.get(&(Layer::Repository, repo.clone())) {
            Some((version, url)) if (format::version_str(version), url.clone()) == reviewed => {
                false
            }
            Some(_) => {
                self.open_trust(root, repo, cx);
                true
            }
            None => {
                self.close_sheet();
                cx.notify();
                true
            }
        }
    }

    /// `Check for Updates` (dry-run update over every layer).
    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        if self.offline {
            self.toast("You're offline.".to_owned(), Vec::new());
            cx.notify();
            return;
        }
        let root = self.selected.clone();
        let Some(ws) = self.ws(&root) else { return };
        let Some(workspace) = ws.workspace.clone() else {
            return;
        };
        let task = Task::new();
        let (aid, _) = self.start_activity_pub(
            format!("Checking for updates in {}", ws.name),
            root.clone(),
            Some(task.cancel_token()),
        );
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            workspace.update(
                skillmod_core::ops::update::UpdateRequest {
                    repos: Vec::new(),
                    layers: Vec::new(),
                    dry_run: true,
                    offline: false,
                    expect: skillmod_core::Preconditions::none(),
                },
                &task,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                match result {
                    Ok(outcome) => {
                        let list: Vec<(String, Layer, String)> = outcome
                            .changes
                            .iter()
                            .map(|c| (c.repo.to_string(), c.layer, c.to.to_string()))
                            .collect();
                        let n = list.len();
                        app.updates
                            .insert(crate::prefs::ws_key(root.as_deref()), list);
                        app.updates_at
                            .insert(crate::prefs::ws_key(root.as_deref()), Timestamp::now());
                        app.finish_activity_pub(aid, true, "Checked for updates".to_owned(), None);
                        if n == 0 {
                            app.toast("Everything is up to date.".to_owned(), Vec::new());
                        } else {
                            app.toast(
                                format!("{} available", format::plural(n, "update", "updates")),
                                Vec::new(),
                            );
                        }
                    }
                    Err(e) => {
                        app.finish_activity_pub(
                            aid,
                            false,
                            "Couldn't check for updates".to_owned(),
                            Some(e.report().message),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Clean up downloads: dry run (sheet) or delete.
    pub fn clean_downloads(&mut self, delete: bool, cx: &mut Context<Self>) {
        let skillmod = self.skillmod.clone();
        if !delete {
            self.sheet = Some(Sheet::new(SheetKind::CleanDownloads {
                report: Load::Busy("Looking for unused downloads…".to_owned()),
            }));
        }
        let job = move |task: &Task| {
            skillmod
                .cache_gc(skillmod_core::skillmod::GcRequest { delete }, task)
                .map(|r| (r.candidates.len(), r.bytes))
                .map_err(|e| e.report().message)
        };
        if delete {
            self.spawned += 1;
            let task = cx.background_spawn(async move { job(&Task::new()) });
            cx.spawn(async move |this, cx| {
                let r = task.await;
                this.update(cx, |app, cx| {
                    match r {
                        Ok((n, bytes)) => app.toast(
                            format!(
                                "Deleted {} ({}).",
                                format::plural(n, "download", "downloads"),
                                human_bytes(bytes)
                            ),
                            Vec::new(),
                        ),
                        Err(e) => {
                            app.sheet = Some(Sheet::error(
                                "Couldn't clean up downloads".to_owned(),
                                e.clone(),
                                e,
                            ))
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        } else {
            self.sheet_job(
                job,
                |sheet, r| {
                    if let SheetKind::CleanDownloads { report } = &mut sheet.kind {
                        *report = match r {
                            Ok(v) => Load::Ready(v),
                            Err(e) => Load::Failed(e),
                        };
                    }
                },
                cx,
            );
        }
    }

    // ------------------------------------------------------------------
    // Welcome (F1)

    /// Step 1 `Continue`.
    pub fn welcome_continue(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet {
            kind: SheetKind::Welcome {
                agents, open_path, ..
            },
            ..
        }) = self.sheet.as_ref()
        else {
            return;
        };
        let enable: Vec<_> = agents
            .iter()
            .filter(|(_, _, c)| *c)
            .map(|(id, _, _)| skillmod_core::project::AgentId::new(*id))
            .collect();
        let disable: Vec<_> = agents
            .iter()
            .filter(|(_, _, c)| !*c)
            .map(|(id, _, _)| skillmod_core::project::AgentId::new(*id))
            .collect();
        let open_path = open_path.clone();
        let skillmod = self.skillmod.clone();
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            skillmod
                .agents(skillmod_core::skillmod::AgentsRequest { enable, disable })
                .map(|_| ())
                .map_err(|e| e.report().message)
        });
        cx.spawn(async move |this, cx| {
            let r = job.await;
            this.update(cx, |app, cx| {
                match r {
                    Ok(()) => {
                        app.enabled = app.skillmod.enabled_agents().unwrap_or_default();
                        app.prefs.welcome_pending = false;
                        app.save_prefs();
                        if let Some(path) = open_path {
                            app.close_sheet();
                            app.first_add_note = true;
                            app.pending_open = Some(path);
                        } else if let Some(Sheet {
                            kind: SheetKind::Welcome { step, .. },
                            ..
                        }) = app.sheet.as_mut()
                        {
                            *step = 2;
                        }
                        app.reload_all(true, cx);
                    }
                    Err(e) => {
                        if let Some(s) = app.sheet.as_mut() {
                            s.error = Some(format!("Couldn't save settings: {e}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Step 2 `Skip for Now`.
    pub fn welcome_skip(&mut self, cx: &mut Context<Self>) {
        self.close_sheet();
        self.prefs.first_add_note_dismissed = false;
        self.save_prefs();
        self.select(None, cx);
    }

    /// Enter pressed in a sheet field.
    pub fn sheet_enter(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "add-source" => self.add_skills_find(cx),
            "add-path" => self.add_skills_by_path(cx),
            "adopt-source" => self.adopt_find(cx),
            "local-folder" => self.local_folder_check(cx),
            "cu-url" => self.change_url_find(cx),
            _ => {}
        }
        cx.notify();
    }

    /// Reloads after the stale strip's `Reload`.
    pub fn sheet_reload(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.as_mut() else {
            return;
        };
        let root = sheet.base.as_ref().map(|(r, _)| r.clone());
        sheet.stale = None;
        if let Some(root) = root {
            let base = self.base_for(&root);
            if let Some(sheet) = self.sheet.as_mut() {
                sheet.base = base;
            }
            self.reload(&root, false, cx);
        }
        cx.notify();
    }
}

/// `1.2 MB`.
pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} bytes")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_identity_and_url() {
        let home = Path::new("/Users/me");
        let d = derive_source("github.com/acme/tools", home).unwrap();
        assert_eq!(d.identity.as_deref(), Some("github.com/acme/tools"));
        assert_eq!(d.url, "https://github.com/acme/tools.git");
        let d = derive_source("https://github.com/acme/tools.git", home).unwrap();
        assert_eq!(d.identity.as_deref(), Some("github.com/acme/tools"));
        let d = derive_source("git@github.com:acme/tools.git", home).unwrap();
        assert_eq!(d.identity.as_deref(), Some("github.com/acme/tools"));
        let d = derive_source("ssh://git@example.com:22/x/y.git", home).unwrap();
        assert_eq!(d.identity.as_deref(), Some("example.com/x/y"));
        let d = derive_source("/srv/git/tools", home).unwrap();
        assert_eq!(d.identity, None);
        assert!(derive_source("tools", home).is_err());
    }

    #[test]
    fn line_diff_marks_changes() {
        let d = line_diff("a\nb\nc", "a\nc\nd");
        assert_eq!(
            d,
            vec![
                (' ', "a".to_owned()),
                ('-', "b".to_owned()),
                (' ', "c".to_owned()),
                ('+', "d".to_owned())
            ]
        );
    }

    fn sheet(scope: ScopeChoice, chosen: &str) -> AddSkillsSheet {
        let url = "https://example.com/acme/tools.git".to_owned();
        let option = |v: &str| VersionOption {
            label: v.to_owned(),
            query: v.to_owned(),
            detail: String::new(),
            current: false,
            major: false,
            prerelease: false,
            downloaded: false,
        };
        AddSkillsSheet {
            root: Some(PathBuf::from("/r")),
            ws_name: "r".to_owned(),
            source: "example.com/acme/tools".to_owned(),
            derived: Some(Ok(DerivedSource {
                identity: Some("example.com/acme/tools".to_owned()),
                url: url.clone(),
                derived_url: true,
            })),
            edit_open: false,
            identity_override: String::new(),
            url_override: String::new(),
            versions: Load::Ready(vec![option("v1.3.0"), option("v1.2.0")]),
            version: Some(if chosen == "v1.3.0" { 0 } else { 1 }),
            skills: Load::Idle,
            selected: BTreeSet::from(["skills/triage".to_owned()]),
            scope,
            team_path_ok: false,
            by_path: false,
            filter: String::new(),
            known: Vec::new(),
            declared: vec![(Layer::Repository, "example.com/acme/tools".to_owned(), url)],
            pins: vec![(
                Layer::Repository,
                "example.com/acme/tools".to_owned(),
                "v1.2.0".to_owned(),
            )],
            mapped: Vec::new(),
            has_team_file: true,
            cancel: None,
        }
    }

    #[test]
    fn only_me_here_from_a_team_source_inherits_its_declaration() {
        // Same version as the team: map only, no override.
        let s = sheet(ScopeChoice::OnlyMe, "v1.2.0");
        assert_eq!(s.current_pin().as_deref(), Some("v1.2.0"));
        assert!(s.inherits_team());
        assert!(s.override_note().is_none());
        // Another version: an override, and the sheet says so.
        let s = sheet(ScopeChoice::OnlyMe, "v1.3.0");
        assert!(!s.inherits_team());
        let note = s.override_note().unwrap();
        assert!(
            note.contains("team's v1.2.0") && note.contains("v1.3.0"),
            "{note}"
        );
        // Team scope never inherits.
        assert!(!sheet(ScopeChoice::Team, "v1.2.0").inherits_team());
    }

    #[test]
    fn bytes() {
        assert_eq!(human_bytes(12), "12 bytes");
        assert_eq!(human_bytes(1_500_000), "1.5 MB");
    }
}

#[cfg(test)]
mod batch1_tests {
    use super::*;

    #[test]
    fn url_short_is_the_last_two_segments() {
        assert_eq!(url_short("https://github.com/me/tools.git"), "me/tools");
        assert_eq!(url_short("git@github.com:me/tools.git"), "me/tools");
        assert_eq!(url_short("ssh://git@host/a/b/c"), "b/c");
    }

    #[test]
    fn change_url_field_checks() {
        let home = Path::new("/home/me");
        let current = Some("https://github.com/acme/tools.git");
        assert_eq!(
            change_url_check("https://github.com/acme/tools", current, home).as_deref(),
            Some("That's the current URL.")
        );
        assert_eq!(
            change_url_check("nonsense", current, home).as_deref(),
            Some("That isn't a Git URL or host path.")
        );
        assert_eq!(
            change_url_check("https://github.com/me/tools.git", current, home),
            None
        );
    }

    #[test]
    fn trust_compares_with_the_committed_sum() {
        let sum = "example.com/acme/tools v1.0.0 h1:abc\nother/x v2.0.0 h1:def\n";
        assert_eq!(
            sum_version_of(sum, "example.com/acme/tools").as_deref(),
            Some("v1.0.0")
        );
        assert_eq!(sum_version_of(sum, "missing/x"), None);
        assert_eq!(
            trust_compared_line(Some("v1.2.0")),
            "with v1.2.0, the version in the last commit's skill.sum"
        );
        assert_eq!(
            trust_compared_line(None),
            "nothing: this source is new to skill.mod. Look through its files before you trust it."
        );
    }
}
