//! The window's state and every operation it runs.
//!
//! Threading (architecture.md "Threading model for the GUI"): core is
//! synchronous and never runs on the UI thread. Every read and write goes
//! through [`SkillmodApp::spawn_core`], which runs the closure on GPUI's
//! background executor and applies the result on the foreground. Syncs are
//! queued per workspace (one at a time, latest wins) and cancellable.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable, Task as GpuiTask,
    Window,
};
use gpui_component::input::{InputEvent, InputState};
use skillmod_core::ops::adopt::AdoptRequest;
use skillmod_core::ops::disable::DisableRequest;
use skillmod_core::ops::get::GetRequest;
use skillmod_core::ops::layers::MoveRequest;
use skillmod_core::ops::list::{ListRequest, Listing};
use skillmod_core::ops::map::{MapRequest, UnmapRequest};
use skillmod_core::ops::replace::{ReplaceRequest, UnreplaceRequest};
use skillmod_core::ops::sync::{Connectivity, SyncOutcome, SyncRequest};
use skillmod_core::ops::tidy::TidyRequest;
use skillmod_core::ops::trust::UntrustedSource;
use skillmod_core::ops::view::ViewRequest;
use skillmod_core::project::AgentId;
use skillmod_core::project::agents::{AGENTS, AgentSpec, find_agent};
use skillmod_core::repo_view::UserRepoClash;
use skillmod_core::status::SourceFailure;
use skillmod_core::store::manifest::{Revision, SkillDir};
use skillmod_core::store::{GitUrl, Layer, RepoPath, Timestamp, VersionQuery};
use skillmod_core::task::{Phase, ProgressEvent};
use skillmod_core::workspace::WorkspaceSnapshot;
use skillmod_core::{
    CancelToken, CoreError, EditBatch, ErrorKind, ErrorReport, Preconditions, RepoView, Skillmod,
    SyncStatus, Task, WatchEvent, WatchTarget, Watcher, Workspace, WorkspaceRevisions,
};

use crate::format;
use crate::gitstatus;
use crate::model::{
    Filter, GroupKind, ManifestFacts, Row, SkillsInput, SkillsScreen, SyncFacts, WsKind,
    skills_screen,
};
use crate::prefs::{Prefs, ScopeChoice, Tab};
use crate::sheets::Sheet;
use crate::theme;

/// `None` is Me everywhere; `Some(root)` a repository.
pub type Root = Option<PathBuf>;

/// Everything loaded for one workspace (read on a background thread).
#[derive(Clone)]
pub struct WsData {
    /// Manifests, revisions, settings, sync status.
    pub snapshot: WorkspaceSnapshot,
    /// One view per agent in table order.
    pub views: Vec<RepoView>,
    /// User/repository clashes.
    pub clashes: Vec<UserRepoClash>,
    /// Offline listing (turned off / replaced mappings, sources).
    pub listing: Option<Listing>,
    /// Display facts from the manifests.
    pub manifests: ManifestFacts,
    /// D20 stopgap.
    pub not_committed: Option<bool>,
    /// Inputs changed since the last sync.
    pub needs_sync: bool,
    /// Paths whose change should refresh the view (SKILL.md files in found
    /// and local folders, the folders agents read, Git HEAD and index).
    pub poll_paths: Vec<PathBuf>,
    /// Declarations whose owning layer's sum file has no checksum (core's
    /// `untrusted_sources`; offline and read-only).
    pub untrusted: Vec<UntrustedSource>,
}

impl WsData {
    /// The view for an agent id.
    pub fn view(&self, agent: &str) -> Option<&RepoView> {
        self.views.iter().find(|v| v.view.agent.as_str() == agent)
    }
}

/// An undoable edit.
#[derive(Clone, Debug)]
pub struct UndoEntry {
    /// Plain-words label (`Add review to Team`).
    pub label: String,
    /// The batch to restore.
    pub batch: EditBatch,
    /// Adopt only: (backup, original). Undo moves the folder back once the
    /// sync after it has removed Skillmod's link (§8.6, Q6).
    pub restore: Option<(PathBuf, PathBuf)>,
    /// The text the edit left in each file (absent: the file was removed),
    /// so an undo conflict's `Show What Changed` compares with it (F17).
    pub written: BTreeMap<PathBuf, String>,
}

/// A finished edit: its batch, where an adopted folder was moved, and the
/// text it left in each file.
type IntentDone = (EditBatch, Option<PathBuf>, BTreeMap<PathBuf, String>);

/// The text each file of `batch` holds now, if it is still what the batch
/// wrote (read right after the write, in the background).
fn written_texts(batch: &EditBatch) -> BTreeMap<PathBuf, String> {
    batch
        .edits
        .iter()
        .filter_map(|e| {
            let bytes = std::fs::read(&e.path).ok()?;
            (Revision::of_bytes(&bytes) == e.after_revision)
                .then(|| (e.path.clone(), String::from_utf8_lossy(&bytes).into_owned()))
        })
        .collect()
}

/// One workspace in the sidebar.
pub struct Ws {
    /// Root.
    pub root: Root,
    /// Label.
    pub name: String,
    /// Core handle (`None` if the folder is missing).
    pub workspace: Option<Workspace>,
    /// Last loaded data.
    pub data: Option<Arc<WsData>>,
    /// Load error.
    pub load_error: Option<String>,
    /// A load is running.
    pub loading: bool,
    /// Folder missing.
    pub missing: bool,
    /// Running sync activity id.
    pub sync_running: Option<u64>,
    /// The sync a banner's `Retry` started (it reads `Retrying…` only for
    /// that one, not for automatic syncs).
    pub retry_sync: Option<u64>,
    /// A sync was requested while one ran (value: automatic).
    pub resync_queued: Option<bool>,
    /// Failure of the last sync run in this session (the whole sync).
    pub session_failure: Option<ErrorReport>,
    /// Sources that failed in the last sync run in this session while the
    /// rest were placed (`None`: none run yet, use the persisted status).
    pub session_partial: Option<Vec<SourceFailure>>,
    /// `Show {m} more` in the checksum banner.
    pub checksum_expanded: bool,
    /// Last sync was cancelled.
    pub cancelled: bool,
    /// Undo stack.
    pub undo: Vec<UndoEntry>,
    /// Redo stack.
    pub redo: Vec<UndoEntry>,
    /// Selected agent id.
    pub agent: Option<String>,
    /// Tab.
    pub tab: Tab,
    /// Toolbar.
    pub filter: Filter,
    /// Collapsed groups.
    pub collapsed: BTreeSet<GroupKind>,
    /// Selected row key.
    pub selected: Option<String>,
    /// Message when the selection vanished on an agent switch (F4 step 3).
    pub selection_note: Option<String>,
    /// Name and group of the selected row, so the selection survives a
    /// status change (row keys include the status or path).
    pub selected_hint: Option<(String, GroupKind)>,
    /// Names to select once the next load shows them (after an add).
    pub select_after_load: Vec<String>,
    /// Adopt backups to move back after the next sync: (backup, original).
    pub pending_restore: Vec<(PathBuf, PathBuf)>,
    /// Load generation (ignore stale results).
    pub load_gen: u64,
    /// Preview generation (ignore stale preview results). Separate from
    /// `load_gen`: starting or stopping the preview never drops a reload.
    pub preview_gen: u64,
    /// Last poll fingerprint.
    pub fingerprint: Option<u64>,
    /// Our own last write (suppress "changed outside" toasts).
    pub last_self_write: Option<Instant>,
    /// Preview as a teammate (P1), while it runs.
    pub preview: Option<crate::preview::PreviewState>,
}

impl Ws {
    fn new(root: Root, skillmod: &Skillmod, prefs: &Prefs) -> Self {
        let (workspace, missing) = match &root {
            None => (Some(skillmod.user()), false),
            Some(path) => match skillmod.open_root(path) {
                Ok(ws) => (Some(ws), false),
                Err(_) => (None, true),
            },
        };
        let wp = prefs.ws(root.as_deref());
        let name = root
            .as_deref()
            .map(format::folder_name)
            .unwrap_or_else(|| "Me everywhere".to_owned());
        let collapsed = wp
            .collapsed
            .iter()
            .filter_map(|t| {
                [
                    GroupKind::Team,
                    GroupKind::OnlyMe,
                    GroupKind::MeEverywhere,
                    GroupKind::Found,
                    GroupKind::CantInspect,
                ]
                .into_iter()
                .find(|g| g.title() == t)
            })
            .collect();
        Ws {
            root,
            name,
            workspace,
            data: None,
            load_error: None,
            loading: false,
            missing,
            sync_running: None,
            retry_sync: None,
            resync_queued: None,
            session_failure: None,
            session_partial: None,
            checksum_expanded: false,
            cancelled: false,
            undo: Vec::new(),
            redo: Vec::new(),
            agent: wp.agent,
            tab: wp.tab,
            filter: Filter::default(),
            collapsed,
            selected: None,
            selection_note: None,
            selected_hint: None,
            select_after_load: Vec::new(),
            pending_restore: Vec::new(),
            load_gen: 0,
            preview_gen: 0,
            fingerprint: None,
            last_self_write: None,
            preview: None,
        }
    }

    /// Workspace kind for models.
    pub fn kind(&self) -> WsKind {
        match &self.root {
            Some(root) => WsKind::Repo {
                name: self.name.clone(),
                root: root.clone(),
            },
            None => WsKind::User,
        }
    }

    /// Sources that failed in the last sync while the rest were placed:
    /// this session's, else the persisted partial status.
    pub fn partial_failures(&self) -> Vec<SourceFailure> {
        if let Some(p) = &self.session_partial {
            return p.clone();
        }
        if self.session_failure.is_some() {
            return Vec::new();
        }
        match self.data.as_ref().map(|d| &d.snapshot.sync_status) {
            Some(SyncStatus::PartlyFailed { failures, .. }) => failures.clone(),
            _ => Vec::new(),
        }
    }

    /// The failure to show: this session's, else the persisted one.
    pub fn failure(&self) -> Option<ErrorReport> {
        if let Some(f) = &self.session_failure {
            return Some(f.clone());
        }
        if self.session_partial.is_some() {
            return None;
        }
        match self.data.as_ref().map(|d| &d.snapshot.sync_status) {
            Some(SyncStatus::Failed { error, .. }) if error.kind != ErrorKind::Cancelled => {
                Some(error.clone())
            }
            _ => None,
        }
    }
}

/// Activity entry state.
#[derive(Clone, Debug, PartialEq)]
pub enum ActivityState {
    /// Running (with current step text).
    Running,
    /// Finished.
    Done,
    /// Failed.
    Failed(ErrorReport),
    /// Cancelled.
    Cancelled,
}

/// One row of the Activity popover.
#[derive(Clone)]
pub struct Activity {
    /// Id.
    pub id: u64,
    /// Label (`Syncing product`).
    pub label: String,
    /// Workspace.
    pub root: Root,
    /// State.
    pub state: ActivityState,
    /// Step text, updated from progress events.
    pub step: Arc<Mutex<String>>,
    /// Cancel.
    pub cancel: Option<CancelToken>,
    /// When it finished or started.
    pub at: Timestamp,
    /// Extra lines (verify results, backup paths).
    pub detail: Option<String>,
    /// Retry a failed sync.
    pub retry_sync: bool,
    /// How many identical results this entry stands for (repeated
    /// automatic syncs that failed the same way are merged).
    pub repeats: u32,
}

/// A toast button.
#[derive(Clone, Debug, PartialEq)]
pub enum ToastAction {
    /// Undo the last edit of a workspace.
    Undo(Root),
    /// Redo.
    Redo(Root),
    /// Show Changes sheet.
    ShowChanges(Root),
    /// Reveal a path.
    Reveal(PathBuf),
    /// Open Add Skills.
    AddSkills(Root),
}

impl ToastAction {
    /// Button label.
    pub fn label(&self) -> &'static str {
        match self {
            ToastAction::Undo(_) => "Undo",
            ToastAction::Redo(_) => "Redo",
            ToastAction::ShowChanges(_) => "Show Changes",
            ToastAction::Reveal(_) => "Reveal",
            ToastAction::AddSkills(_) => "Add Skills…",
        }
    }
}

/// A toast (§9.3).
#[derive(Clone, Debug)]
pub struct Toast {
    /// Id.
    pub id: u64,
    /// Text.
    pub text: String,
    /// Buttons.
    pub actions: Vec<ToastAction>,
    /// Expiry.
    pub until: Instant,
}

/// A manifest edit the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Local `disable`.
    TurnOff {
        /// Skill.
        name: String,
    },
    /// Remove a `disable`.
    TurnOn {
        /// Skill.
        name: String,
        /// Layer.
        layer: Layer,
    },
    /// Move between committed and local.
    Move {
        /// Skill.
        name: String,
        /// From.
        from: Layer,
        /// To.
        to: Layer,
    },
    /// Remove a mapping.
    Remove {
        /// Skill.
        name: String,
        /// Layer.
        layer: Layer,
    },
    /// Remove a source and its skills.
    RemoveSource {
        /// Repository.
        repo: String,
        /// Layer.
        layer: Layer,
        /// Skills that go with it (for copy).
        skills: Vec<String>,
    },
    /// `get`.
    Get {
        /// Repository.
        repo: String,
        /// Version query text.
        query: String,
        /// Git URL, if the target layer doesn't declare it yet.
        git: Option<String>,
        /// Directories to map.
        dirs: Vec<String>,
        /// Names for copy.
        names: Vec<String>,
        /// Target layer.
        layer: Layer,
        /// This is a version change, not an add.
        change_version: bool,
        /// Write only `map` lines: the view already declares the source in
        /// a lower layer at this version, so its declaration and checksum
        /// stay with that layer.
        map_only: bool,
    },
    /// `replace`.
    Replace {
        /// Repository.
        repo: String,
        /// Folder as typed.
        dir: String,
        /// Layer.
        layer: Layer,
    },
    /// `replace --remove`.
    Unreplace {
        /// Repository.
        repo: String,
        /// Layer.
        layer: Layer,
        /// Folder (copy).
        dir: String,
    },
    /// `tidy`.
    Tidy {
        /// Layer.
        layer: Layer,
    },
    /// `adopt` (moves the existing folder aside).
    Adopt {
        /// The unmanaged folder.
        path: PathBuf,
        /// Skill name (copy).
        name: String,
        /// Repository identity.
        repo: String,
        /// Version query.
        query: String,
        /// Git URL when not declared.
        git: Option<String>,
        /// Target layer.
        layer: Layer,
    },
    /// Record one source's checksum (§9.5).
    Trust {
        /// Repository.
        repo: String,
        /// Declared version (copy).
        version: String,
        /// Layer whose sum file gets the line.
        layer: Layer,
    },
    /// Change Git URL (§8.8): the `repo` line with a new URL (and version).
    ChangeUrl {
        /// Repository identity (unchanged).
        repo: String,
        /// New URL.
        url: String,
        /// Version query (resolved).
        query: String,
        /// Layer to write.
        layer: Layer,
        /// The URL it had (copy).
        old_url: String,
    },
}

impl Intent {
    /// Layers whose manifests the edit writes.
    pub fn layers(&self) -> Vec<Layer> {
        match self {
            Intent::TurnOff { .. } => vec![Layer::Local],
            Intent::TurnOn { layer, .. }
            | Intent::Remove { layer, .. }
            | Intent::RemoveSource { layer, .. }
            | Intent::Get { layer, .. }
            | Intent::Replace { layer, .. }
            | Intent::Unreplace { layer, .. }
            | Intent::Tidy { layer }
            | Intent::Trust { layer, .. }
            | Intent::ChangeUrl { layer, .. }
            | Intent::Adopt { layer, .. } => vec![*layer],
            Intent::Move { from, to, .. } => vec![*from, *to],
        }
    }

    /// The undo label (F17).
    pub fn label(&self) -> String {
        match self {
            Intent::TurnOff { name } => format!("Turn off {name} for you"),
            Intent::TurnOn { name, .. } => format!("Turn {name} back on"),
            Intent::Move { name, to, .. } if *to == Layer::Local => {
                format!("Move {name} to Only me here")
            }
            Intent::Move { name, .. } => format!("Share {name} with the team"),
            Intent::Remove { name, layer } => match layer {
                Layer::Repository => format!("Remove {name} from Team"),
                Layer::Local => format!("Remove {name}"),
                Layer::User => format!("Remove {name} from every repository"),
            },
            Intent::RemoveSource { repo, .. } => {
                format!("Remove {}", format::short_source(repo))
            }
            Intent::Get {
                repo,
                query,
                names,
                layer,
                change_version,
                ..
            } => {
                if *change_version {
                    format!(
                        "Switch {} to {}",
                        format::short_source(repo),
                        format::version_str(query)
                    )
                } else {
                    let who = match layer {
                        Layer::Repository => "to Team",
                        Layer::Local => "only for me here",
                        Layer::User => "for me everywhere",
                    };
                    format!("Add {} {who}", join_names(names))
                }
            }
            Intent::Replace { repo, .. } => {
                format!("Use a local folder for {}", format::short_source(repo))
            }
            Intent::Unreplace { repo, .. } => {
                format!(
                    "Stop using a local folder for {}",
                    format::short_source(repo)
                )
            }
            Intent::Tidy { .. } => "Remove unused sources".to_owned(),
            Intent::Adopt { name, .. } => format!("Manage {name} with Skillmod"),
            Intent::Trust { repo, version, .. } => format!(
                "Trust {} {}",
                format::short_source(repo),
                format::version_str(version)
            ),
            Intent::ChangeUrl { repo, .. } => {
                format!("Change Git URL of {}", format::short_source(repo))
            }
        }
    }

    /// True if the edit touches the committed files.
    pub fn touches_team(&self) -> bool {
        self.layers().contains(&Layer::Repository)
    }
}

fn join_names(names: &[String]) -> String {
    match names.len() {
        0 => "skills".to_owned(),
        1 => names[0].clone(),
        2 => format!("{} and {}", names[0], names[1]),
        n => format!("{}, {} and {} more", names[0], names[1], n - 2),
    }
}

/// Toast copy for a successful edit (§8, F3–F8).
pub fn edit_toast(
    intent: &Intent,
    team_version: Option<String>,
    moved_to: Option<&Path>,
) -> String {
    const COMMIT: &str = "Teammates get it after you commit skill.mod and skill.sum.";
    match intent {
        Intent::TurnOff { name } => format!(
            "Turned off {name} for you in this repository (all your agents). Your team still has it."
        ),
        Intent::TurnOn { name, .. } => format!("Turned {name} back on for you in this repository."),
        Intent::Move { name, to, .. } if *to == Layer::Local => format!(
            "Moved {name} to Only me here. Teammates lose it after you commit skill.mod."
        ),
        Intent::Move { name, .. } => format!(
            "Shared {name} with the team. Teammates get it after you commit skill.mod and skill.sum."
        ),
        Intent::Remove { name, layer } => match layer {
            Layer::Repository => format!(
                "Removed {name} from the team's skill.mod. Teammates lose it after you commit skill.mod and skill.sum."
            ),
            Layer::Local => format!("Removed {name} for you, in this repository."),
            Layer::User => format!("Removed {name} from every repository."),
        },
        Intent::RemoveSource { repo, layer, .. } => {
            let s = format::short_source(repo);
            match layer {
                Layer::Repository => format!(
                    "Removed {s} from the team's skill.mod. Teammates lose its skills after you commit skill.mod and skill.sum."
                ),
                _ => format!("Removed {s}."),
            }
        }
        Intent::Get {
            repo,
            query,
            names,
            layer,
            change_version,
            ..
        } => {
            let s = format::short_source(repo);
            let v = format::version_str(query);
            if *change_version {
                match layer {
                    Layer::Repository => format!(
                        "{s} is now {v} in skill.mod. Teammates switch after you commit skill.mod and skill.sum."
                    ),
                    Layer::Local => format!(
                        "You now use {s} {v} in this repository. The team stays on {}.",
                        team_version.unwrap_or_else(|| "its version".to_owned())
                    ),
                    Layer::User => format!("{s} is now {v} in every repository."),
                }
            } else {
                let n = join_names(names);
                match layer {
                    Layer::Repository if names.is_empty() => format!(
                        "Added {s} {v} to Team without skills. {COMMIT}"
                    ),
                    Layer::Repository => format!("Added {n} to Team. {COMMIT}"),
                    Layer::Local => format!("Added {n} only for you, in this repository."),
                    Layer::User => format!("Added {n} for you in every repository."),
                }
            }
        }
        Intent::Replace { repo, dir, layer } => {
            let s = format::short_source(repo);
            match layer {
                Layer::Repository => format!(
                    "Everyone on the team now uses {dir} for {s}. Teammates get it after you commit skill.mod and skill.sum."
                ),
                _ => format!("You now use your local folder {dir} for {s}."),
            }
        }
        Intent::Unreplace { repo, dir, layer } => {
            let s = format::short_source(repo);
            match layer {
                Layer::Repository => format!(
                    "Stopped using {dir} for {s}. Teammates switch after you commit skill.mod and skill.sum."
                ),
                _ => format!("Stopped using {dir} for {s}. Your files there are not changed."),
            }
        }
        Intent::Tidy { layer } => match layer {
            Layer::Repository => {
                "Removed unused sources from skill.mod. Teammates get it after you commit skill.mod and skill.sum.".to_owned()
            }
            _ => "Removed unused sources.".to_owned(),
        },
        Intent::Trust { repo, version, .. } => format!(
            "Recorded the checksum for {} {} in skill.sum. Commit it so teammates get the same verified content.",
            format::short_source(repo),
            format::version_str(version)
        ),
        Intent::ChangeUrl {
            repo,
            url,
            layer,
            old_url,
            ..
        } => {
            let s = format::short_source(repo);
            match layer {
                Layer::Repository => format!(
                    "{s} now comes from {url} in skill.mod. Teammates switch after you commit skill.mod and skill.sum."
                ),
                Layer::Local => format!(
                    "You now get {s} from {url} in this repository. The team still uses {old_url}."
                ),
                Layer::User => format!("{s} now comes from {url} in every repository."),
            }
        }
        Intent::Adopt { name, layer, .. } => {
            let mut s = match moved_to {
                Some(p) => format!(
                    "\"{name}\" is now managed by Skillmod. Your copy was moved to {}.",
                    p.display()
                ),
                None => format!("\"{name}\" is now managed by Skillmod."),
            };
            if *layer == Layer::Repository {
                s.push_str(" Commit skill.mod, skill.sum, and the folder removal to share it.");
            }
            s
        }
    }
}

/// Runs an intent against core (background thread).
pub fn execute_intent(
    ws: &Workspace,
    intent: &Intent,
    expect: Preconditions,
    task: &Task,
) -> Result<(EditBatch, Option<PathBuf>), CoreError> {
    // "This creates skill.mod in {repo}" (§8.1): Team writes into a
    // repository without skill.mod run `init` first, and the two edits are
    // merged into one undo entry.
    let creates_team_file = intent.layers().contains(&Layer::Repository)
        && !matches!(
            intent,
            Intent::Move {
                from: Layer::Repository,
                ..
            }
        )
        && ws
            .layer_files(Layer::Repository)
            .is_ok_and(|f| !f.manifest.exists());
    if creates_team_file && let Some(root) = ws.root() {
        let init = ws.skillmod().init(root, Default::default(), task)?;
        let mut expect = expect;
        if let Some(edit) = init.edits.edits.first() {
            expect
                .manifests
                .insert(Layer::Repository, edit.after_revision.clone());
        }
        let (mut batch, moved) = match execute_intent_inner(ws, intent, expect, task) {
            Ok(v) => v,
            Err(e) => {
                // Leave nothing behind: put the files back as they were.
                let _ = ws.undo(&init.edits, task);
                return Err(e);
            }
        };
        for init_edit in init.edits.edits {
            match batch.edits.iter_mut().find(|e| e.path == init_edit.path) {
                Some(e) => {
                    e.before = init_edit.before;
                    e.before_revision = init_edit.before_revision;
                }
                None => batch.edits.insert(0, init_edit),
            }
        }
        return Ok((batch, moved));
    }
    execute_intent_inner(ws, intent, expect, task)
}

fn execute_intent_inner(
    ws: &Workspace,
    intent: &Intent,
    expect: Preconditions,
    task: &Task,
) -> Result<(EditBatch, Option<PathBuf>), CoreError> {
    let repo_path = |r: &str| RepoPath::new(r).map_err(CoreError::from);
    if let Intent::Adopt {
        path,
        repo,
        query,
        git,
        layer,
        ..
    } = intent
    {
        let git = match git {
            Some(url) => Some(GitUrl::parse(url).map_err(CoreError::from)?),
            None => None,
        };
        let outcome = ws.adopt(
            AdoptRequest {
                path: path.clone(),
                repo: repo_path(repo)?,
                query: VersionQuery::parse(query).map_err(CoreError::from)?,
                git,
                dir: None,
                layer: *layer,
                move_aside: true,
                expect,
            },
            task,
        )?;
        return Ok((outcome.get.edits, outcome.moved_to));
    }
    let batch = match intent {
        Intent::TurnOff { name } => {
            ws.disable(
                DisableRequest {
                    name: name.clone(),
                    layer: Layer::Local,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::TurnOn { name, layer } => {
            ws.enable(
                DisableRequest {
                    name: name.clone(),
                    layer: *layer,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Move { name, from, to } => {
            ws.move_skill(
                MoveRequest {
                    name: name.clone(),
                    from: *from,
                    to: *to,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Remove { name, layer } => {
            ws.unmap(
                UnmapRequest {
                    name: name.clone(),
                    layer: *layer,
                    offline: false,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::RemoveSource { repo, layer, .. } => {
            ws.get(
                GetRequest {
                    repo: repo_path(repo)?,
                    query: VersionQuery::None,
                    git: None,
                    skills: Vec::new(),
                    dirs: Vec::new(),
                    layer: *layer,
                    offline: true,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Get {
            repo,
            dirs,
            layer,
            map_only: true,
            ..
        } => {
            // One batch for Undo: each file's first "before" and last
            // "after".
            let mut batch = EditBatch::default();
            for dir in dirs {
                let outcome = ws.map(
                    MapRequest {
                        repo: repo_path(repo)?,
                        dir: SkillDir::new(dir).map_err(CoreError::from)?,
                        layer: *layer,
                        offline: false,
                        expect: if batch.is_empty() {
                            expect.clone()
                        } else {
                            Preconditions::none()
                        },
                    },
                    task,
                );
                let outcome = match outcome {
                    Ok(outcome) => outcome,
                    Err(e) => {
                        if !batch.is_empty() {
                            let _ = ws.undo(&batch, task);
                        }
                        return Err(e);
                    }
                };
                batch.description = outcome.edits.description.clone();
                for edit in outcome.edits.edits {
                    match batch.edits.iter_mut().find(|e| e.path == edit.path) {
                        Some(existing) => existing.after_revision = edit.after_revision,
                        None => batch.edits.push(edit),
                    }
                }
            }
            batch
        }
        Intent::Get {
            repo,
            query,
            git,
            dirs,
            layer,
            ..
        } => {
            let git = match git {
                Some(url) => Some(GitUrl::parse(url).map_err(CoreError::from)?),
                None => None,
            };
            let dirs = dirs
                .iter()
                .map(|d| SkillDir::new(d).map_err(CoreError::from))
                .collect::<Result<Vec<_>, _>>()?;
            ws.get(
                GetRequest {
                    repo: repo_path(repo)?,
                    query: VersionQuery::parse(query).map_err(CoreError::from)?,
                    git,
                    skills: Vec::new(),
                    dirs,
                    layer: *layer,
                    offline: false,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Replace { repo, dir, layer } => {
            ws.replace(
                ReplaceRequest {
                    repo: repo_path(repo)?,
                    dir: PathBuf::from(dir),
                    layer: *layer,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Unreplace { repo, layer, .. } => {
            ws.unreplace(
                UnreplaceRequest {
                    repo: repo_path(repo)?,
                    layer: *layer,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Tidy { layer } => {
            ws.tidy(
                TidyRequest {
                    layer: *layer,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Trust { repo, layer, .. } => {
            ws.trust(
                skillmod_core::ops::trust::TrustRequest {
                    repo: repo_path(repo)?,
                    layer: *layer,
                    offline: false,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::ChangeUrl {
            repo,
            url,
            query,
            layer,
            ..
        } => {
            ws.get(
                GetRequest {
                    repo: repo_path(repo)?,
                    query: VersionQuery::parse(query).map_err(CoreError::from)?,
                    git: Some(GitUrl::parse(url).map_err(CoreError::from)?),
                    skills: Vec::new(),
                    dirs: Vec::new(),
                    layer: *layer,
                    offline: false,
                    expect,
                },
                task,
            )?
            .edits
        }
        Intent::Adopt { .. } => unreachable!("handled above"),
    };
    Ok((batch, None))
}

/// Loads everything a workspace shows (background thread).
pub fn load_data(ws: &Workspace, git: &Path) -> Result<WsData, String> {
    let task = Task::new();
    let snapshot = ws.snapshot().map_err(|e| e.report().message)?;
    let ids: Vec<AgentId> = AGENTS.iter().map(|a| AgentId::new(a.id)).collect();
    let outcome = ws
        .view(
            ViewRequest {
                agents: ids,
                start_dir: None,
            },
            &task,
        )
        .map_err(|e| e.report().message)?;
    let listing = ws
        .list(
            ListRequest {
                offline: true,
                ..ListRequest::default()
            },
            &task,
        )
        .ok();
    let manifests = ManifestFacts::from_snapshot(&snapshot);
    let needs_sync = snapshot.sync_status.needs_sync(&snapshot.revisions);
    let not_committed = ws
        .root()
        .filter(|_| snapshot.is_git)
        .and_then(|root| gitstatus::not_committed(git, root));
    let mut poll_paths = Vec::new();
    if let Some(root) = ws.root() {
        poll_paths.push(root.join(".git").join("HEAD"));
        poll_paths.push(root.join(".git").join("index"));
    }
    for v in &outcome.views {
        for dir in &v.view.read_dirs {
            if !poll_paths.contains(dir) {
                poll_paths.push(dir.clone());
            }
        }
        for e in &v.view.entries {
            let p = e.location.path.join("SKILL.md");
            if !poll_paths.contains(&p) {
                poll_paths.push(p);
            }
        }
    }
    let untrusted = ws.untrusted_sources().unwrap_or_default();
    Ok(WsData {
        snapshot,
        views: outcome.views,
        clashes: outcome.clashes,
        listing,
        manifests,
        not_committed,
        needs_sync,
        poll_paths,
        untrusted,
    })
}

/// Fingerprint of mtimes and sizes (cheap stat calls, background thread).
pub fn fingerprint(paths: &[PathBuf]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in paths {
        match std::fs::metadata(p) {
            Ok(m) => {
                m.len().hash(&mut h);
                m.modified().ok().hash(&mut h);
            }
            Err(_) => 0u8.hash(&mut h),
        }
    }
    h.finish()
}

/// Human step text for a progress event (§4.3 "Syncing… {current step}").
pub fn step_text(event: &ProgressEvent) -> Option<String> {
    match event {
        ProgressEvent::Phase(Phase::Reading) => Some("Reading skill files".to_owned()),
        ProgressEvent::Phase(Phase::Resolving) => Some("Looking up versions".to_owned()),
        ProgressEvent::Phase(Phase::Downloading) => Some("Downloading".to_owned()),
        ProgressEvent::Phase(Phase::Verifying) => Some("Checking downloads".to_owned()),
        ProgressEvent::Phase(Phase::Linking) => Some("Putting skills in place".to_owned()),
        ProgressEvent::Phase(Phase::Writing) => Some("Saving".to_owned()),
        ProgressEvent::Repo { repo, index, total } => Some(format!(
            "Downloading {} ({} of {total})",
            format::short_source(repo.as_str()),
            index + 1
        )),
        ProgressEvent::Message(m) => Some(m.clone()),
        _ => None,
    }
}

/// The window's root view.
pub struct SkillmodApp {
    /// Core handle.
    pub skillmod: Skillmod,
    /// Home directory (display and agent folders).
    pub home: PathBuf,
    /// Preferences.
    pub prefs: Prefs,
    /// Workspaces: index 0 is Me everywhere.
    pub workspaces: Vec<Ws>,
    /// Selected workspace.
    pub selected: Root,
    /// Enabled agents (from settings).
    pub enabled: Vec<&'static AgentSpec>,
    /// Open sheet.
    pub sheet: Option<Sheet>,
    /// Cancel tokens of the background work sheets started, by sheet id.
    pub sheet_tokens: Vec<(u64, skillmod_core::CancelToken)>,
    /// The copy button that reads `Copied` now (§9.5, §9.6).
    pub copied: Option<String>,
    /// The open version picker (§8.2).
    pub picker: crate::picker::PickerUi,
    /// Toasts.
    pub toasts: Vec<Toast>,
    /// Activity.
    pub activity: Vec<Activity>,
    /// Activity popover open.
    pub activity_open: bool,
    /// Command palette open.
    pub palette_open: bool,
    /// Palette selection.
    pub palette_index: usize,
    /// The Settings window (§16).
    pub settings: crate::settings::SettingsState,
    /// Git hooks per repository (§16.2).
    pub hooks: BTreeMap<PathBuf, crate::hooks::HooksRow>,
    /// The main window (for actions started from Settings).
    pub main_window: Option<gpui::AnyWindowHandle>,
    /// Paces announcements (§13.5).
    pub announcer: crate::a11y::Announcer,
    announce_task: Option<GpuiTask<()>>,
    filter_announce_task: Option<GpuiTask<()>>,
    /// The last sheet error announced (sheet id, text).
    last_sheet_error: Option<(u64, String)>,
    /// The last sheet lookup announced (sheet id, text).
    last_sheet_lookup: Option<(u64, String)>,
    /// Announcements waiting for the next frame (queued without a context).
    pending_announcements: Vec<crate::a11y::Announcement>,
    /// Panes and dividers (the user's sizes are in `prefs.layout`).
    pub panes: crate::divider::Panes,
    /// What the menu bar shows now.
    pub menu_state: crate::actions::MenuState,
    /// First-add note visible.
    pub first_add_note: bool,
    /// Root focus.
    pub focus: FocusHandle,
    /// Filter field.
    pub filter_input: Entity<InputState>,
    /// Palette field.
    pub palette_input: Entity<InputState>,
    /// Sheet text fields (created per sheet).
    pub inputs: BTreeMap<&'static str, Entity<InputState>>,
    /// Whether the window is narrow (inspector as slide-over).
    pub narrow: bool,
    /// The main pane's shown width (descriptions hide below 640, §5.5).
    pub main_width: f32,
    /// The main pane's focus target holds focus this frame (its ring shows).
    pub main_focused: bool,
    frame_save_task: Option<GpuiTask<()>>,
    watcher: Option<Watcher>,
    watch_rx: Receiver<WatchEvent>,
    next_id: u64,
    tick_count: u64,
    polling: bool,
    _tick: Option<GpuiTask<()>>,
    /// Number of background core calls started (tests).
    pub spawned: u64,
    /// Update check results per workspace key: (repo, layer, new version).
    pub updates: BTreeMap<String, Vec<(String, Layer, String)>>,
    /// When updates were last checked, per workspace key.
    pub updates_at: BTreeMap<String, Timestamp>,
    /// A path to add once a window is available (F1 step 4).
    pub pending_open: Option<PathBuf>,
    /// Core reported no connection on the last sync (§9.1 *Offline*).
    pub offline: bool,
    /// When the connection was last probed while offline.
    pub last_probe: Option<Instant>,
    /// Workspaces whose next sync probes the network even while offline.
    pub probe_next: BTreeSet<Root>,
    /// Files the app itself wrote, with the revision it left them at (the
    /// last [`OWN_WRITES_KEPT`]). A change to a revision listed here is the
    /// app's own; any other is an edit outside Skillmod (F18).
    pub own_writes: Vec<(PathBuf, Revision)>,
    /// Edits and undos running (their writes may land before their result
    /// is recorded in `own_writes`).
    pub writes_running: u32,
}

/// How many of the app's own writes are remembered.
const OWN_WRITES_KEPT: usize = 256;

/// A path with its parent directory resolved, so the watcher's paths and
/// core's compare equal (e.g. `/var` and `/private/var` on macOS).
fn file_key(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(parent)
            .map(|p| p.join(name))
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

/// `skill.sum`, `skill.local.sum` (syncs write these, never manifests).
fn is_sum_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "sum")
}

/// Construction options.
#[derive(Clone, Debug, Default)]
pub struct AppOptions {
    /// Repository given on the command line (`skillmod app <path>`).
    pub open_path: Option<PathBuf>,
    /// Disable the watcher and polling (tests drive refreshes explicitly).
    pub no_background_polling: bool,
}

impl Focusable for SkillmodApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SkillmodApp {
    /// Creates the app state and starts loading.
    pub fn new(
        skillmod: Skillmod,
        options: AppOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let home = skillmod.dirs().home.clone();
        let mut prefs = Prefs::load(&skillmod.dirs().state);
        theme::apply(prefs.appearance, Some(window), cx);
        window.set_rem_size(gpui::px(16.0 * prefs.text_scale));
        let first_run = !skillmod.dirs().settings_file().exists() || prefs.welcome_pending;
        if first_run && !prefs.welcome_pending {
            prefs.welcome_pending = true;
            prefs.save(&skillmod.dirs().state);
        }

        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter skills…"));
        cx.subscribe(
            &filter_input,
            |this: &mut Self, input, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    if let Some(ws) = this.current_mut() {
                        ws.filter.query = text;
                    }
                    this.announce_filter_soon(cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let palette_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Type a command or search skills…"));
        cx.subscribe_in(
            &palette_input,
            window,
            |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.palette_index = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.palette_run_selected(window, cx);
                }
                _ => {}
            },
        )
        .detach();

        let (tx, watch_rx) = channel();
        let watcher = if options.no_background_polling {
            None
        } else {
            Watcher::new(
                &skillmod,
                skillmod_core::watch::DEFAULT_DEBOUNCE,
                move |e| {
                    let _ = tx.send(e);
                },
            )
            .ok()
        };

        // The window frame is remembered (restored by main, clamped to the
        // screen); the layout itself is saved with the other preferences.
        // A move or resize is saved once the window rests for 500 ms, so a
        // crash loses at most the last half second.
        cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            let b = window.bounds();
            this.prefs.window = Some([
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            ]);
            this.frame_save_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::layout::KEY_SAVE_DELAY)
                    .await;
                this.update(cx, |app, _| app.save_prefs()).ok();
            }));
        })
        .detach();
        // Saved when the app quits, and when the window closes (its red
        // button drops this view, and with it the quit subscription; a
        // pending keyboard-resize save would be dropped too).
        cx.on_app_quit(|this: &mut Self, _| {
            this.save_prefs();
            async {}
        })
        .detach();
        cx.on_release(|this: &mut Self, _| this.save_prefs())
            .detach();
        let settings_tab = prefs.settings_tab;
        let mut app = SkillmodApp {
            home,
            prefs,
            workspaces: Vec::new(),
            selected: None,
            enabled: Vec::new(),
            sheet: None,
            toasts: Vec::new(),
            activity: Vec::new(),
            activity_open: false,
            palette_open: false,
            palette_index: 0,
            settings: crate::settings::SettingsState {
                tab: settings_tab,
                ..Default::default()
            },
            hooks: BTreeMap::new(),
            main_window: Some(window.window_handle()),
            announcer: crate::a11y::Announcer::default(),
            announce_task: None,
            filter_announce_task: None,
            last_sheet_error: None,
            pending_announcements: Vec::new(),
            last_sheet_lookup: None,
            panes: crate::divider::Panes::new(cx),
            menu_state: crate::actions::MenuState::default(),
            first_add_note: false,
            focus: cx.focus_handle(),
            filter_input,
            palette_input,
            inputs: BTreeMap::new(),
            narrow: false,
            main_width: 0.,
            main_focused: false,
            frame_save_task: None,
            watcher,
            watch_rx,
            next_id: 1,
            tick_count: 0,
            polling: !options.no_background_polling,
            _tick: None,
            spawned: 0,
            sheet_tokens: Vec::new(),
            copied: None,
            picker: crate::picker::PickerUi::default(),
            updates: BTreeMap::new(),
            updates_at: BTreeMap::new(),
            pending_open: None,
            offline: false,
            last_probe: None,
            probe_next: BTreeSet::new(),
            own_writes: Vec::new(),
            writes_running: 0,
            skillmod,
        };
        app.enabled = if first_run {
            Vec::new()
        } else {
            app.skillmod.enabled_agents().unwrap_or_default()
        };

        // Workspaces: Me everywhere + watched repositories.
        app.workspaces
            .push(Ws::new(None, &app.skillmod, &app.prefs));
        let mut roots: Vec<PathBuf> = app
            .skillmod
            .watched_repositories()
            .unwrap_or_default()
            .into_iter()
            .map(|w| w.root)
            .collect();
        // Remembered sidebar order.
        let order = app.prefs.order.clone();
        roots.sort_by_key(|r| order.iter().position(|o| o == r).unwrap_or(usize::MAX));
        for root in roots {
            app.workspaces
                .push(Ws::new(Some(root), &app.skillmod, &app.prefs));
        }
        if let Some(w) = app.watcher.as_mut() {
            let _ = w.watch(WatchTarget::User);
            for ws in &app.workspaces {
                if let Some(root) = &ws.root
                    && !ws.missing
                {
                    let _ = w.watch(WatchTarget::Repository(root.clone()));
                }
            }
        }

        // Launch restores the last selected workspace (or Me everywhere).
        let remembered = app.prefs.selected.clone();
        app.selected =
            remembered.filter(|r| app.workspaces.iter().any(|w| w.root.as_ref() == Some(r)));

        if first_run {
            app.sheet = Some(Sheet::welcome(&app.home, options.open_path.clone()));
        } else if let Some(path) = options.open_path.clone() {
            app.add_repository(&path, window, cx);
        }

        // Initial loads, then automatic sync where needed.
        let roots: Vec<Root> = app.workspaces.iter().map(|w| w.root.clone()).collect();
        for root in roots {
            app.reload(&root, true, cx);
        }
        if app.polling {
            app.start_tick(cx);
        }
        app
    }

    // ------------------------------------------------------------------
    // Accessors

    /// Index of a workspace.
    pub fn index_of(&self, root: &Root) -> Option<usize> {
        self.workspaces.iter().position(|w| &w.root == root)
    }

    /// Workspace by root.
    pub fn ws(&self, root: &Root) -> Option<&Ws> {
        self.workspaces.iter().find(|w| &w.root == root)
    }

    /// Mutable workspace by root.
    pub fn ws_mut(&mut self, root: &Root) -> Option<&mut Ws> {
        self.workspaces.iter_mut().find(|w| &w.root == root)
    }

    /// Remembers a file the app wrote, at the revision it left it.
    fn remember_write(&mut self, path: &Path, revision: Revision) {
        let key = file_key(path);
        self.own_writes
            .retain(|(p, r)| !(p == &key && r == &revision));
        self.own_writes.push((key, revision));
        if self.own_writes.len() > OWN_WRITES_KEPT {
            let extra = self.own_writes.len() - OWN_WRITES_KEPT;
            self.own_writes.drain(..extra);
        }
    }

    /// Remembers every file of an edit batch the app wrote.
    fn remember_batch(&mut self, batch: &EditBatch) {
        for edit in &batch.edits {
            self.remember_write(&edit.path, edit.after_revision.clone());
        }
    }

    /// True if the app itself left `path` at `revision`.
    pub fn is_own_write(&self, path: &Path, revision: &Revision) -> bool {
        let key = file_key(path);
        self.own_writes
            .iter()
            .any(|(p, r)| p == &key && r == revision)
    }

    /// True if a watched file now holds what the app wrote (or what a
    /// running edit or sync of the app may just have written).
    fn file_change_is_ours(&self, path: &Path, syncing: bool) -> bool {
        if self.writes_running > 0 || (syncing && is_sum_file(path)) {
            return true;
        }
        Revision::of_file(path).is_ok_and(|r| self.is_own_write(path, &r))
    }

    /// True if every difference between `base` and `now` is the app's own
    /// write: its edits and undos (by revision), a sync's checksum files,
    /// its own settings changes. An edit outside Skillmod made during or
    /// just after a sync is not (F18).
    pub fn changes_are_ours(
        &self,
        ws: &Ws,
        base: &WorkspaceRevisions,
        now: &WorkspaceRevisions,
    ) -> bool {
        let writing = self.writes_running > 0;
        let syncing = ws.sync_running.is_some();
        let layers = [
            (
                Layer::Repository,
                base.repository.as_ref(),
                now.repository.as_ref(),
            ),
            (Layer::Local, base.local.as_ref(), now.local.as_ref()),
            (Layer::User, Some(&base.user), Some(&now.user)),
        ];
        for (layer, before, after) in layers {
            if before == after {
                continue;
            }
            let Some(after) = after else { return false };
            let files = ws
                .workspace
                .as_ref()
                .and_then(|w| w.layer_files(layer).ok());
            let own = |path: Option<&Path>, revision: &Revision| {
                path.is_some_and(|p| self.is_own_write(p, revision))
            };
            if before.map(|b| &b.manifest) != Some(&after.manifest)
                && !writing
                && !own(
                    files.as_ref().map(|f| f.manifest.as_path()),
                    &after.manifest,
                )
            {
                return false;
            }
            if before.map(|b| &b.sum) != Some(&after.sum)
                && !writing
                && !syncing
                && !own(files.as_ref().map(|f| f.sum.as_path()), &after.sum)
            {
                return false;
            }
        }
        base.settings == now.settings
            || syncing
            || ws
                .last_self_write
                .is_some_and(|t| t.elapsed() < Duration::from_millis(3000))
    }

    /// The selected workspace.
    pub fn current(&self) -> Option<&Ws> {
        self.ws(&self.selected.clone())
    }

    /// The selected workspace, mutably.
    pub fn current_mut(&mut self) -> Option<&mut Ws> {
        let root = self.selected.clone();
        self.ws_mut(&root)
    }

    /// The agent shown in a workspace: remembered, else the first enabled,
    /// else the first in the table.
    pub fn agent_for(&self, ws: &Ws) -> &'static AgentSpec {
        ws.agent
            .as_deref()
            .and_then(find_agent)
            .or_else(|| self.enabled.first().copied())
            .unwrap_or(&AGENTS[0])
    }

    /// Builds the Skills screen of a workspace for an agent.
    pub fn screen_for(
        &self,
        ws: &Ws,
        agent: &'static AgentSpec,
        filter: &Filter,
    ) -> Option<SkillsScreen> {
        if ws.preview.is_some() {
            return self.preview_screen_for(ws, agent, filter);
        }
        self.own_screen_for(ws, agent, filter)
    }

    /// The workspace's own screen, never the teammate preview (sidebar
    /// counts and indicators don't depend on the view, §5.4.1).
    pub fn own_screen_for(
        &self,
        ws: &Ws,
        agent: &'static AgentSpec,
        filter: &Filter,
    ) -> Option<SkillsScreen> {
        let data = ws.data.as_ref()?;
        let view = data.view(agent.id)?;
        let kind = ws.kind();
        let sync = SyncFacts {
            failure: ws.failure(),
            sources: self.failed_sources(ws),
            untrusted: data
                .untrusted
                .iter()
                .filter(|u| u.owner == Layer::Repository)
                .map(|u| u.repo.to_string())
                .collect(),
            offline: self.offline,
            needs_sync: data.needs_sync,
        };
        Some(skills_screen(&SkillsInput {
            ws: &kind,
            home: &self.home,
            agent,
            enabled: &self.enabled,
            view,
            listing: data.listing.as_ref(),
            manifests: &data.manifests,
            sync: &sync,
            filter,
        }))
    }

    /// The selected workspace's screen with its own filter.
    pub fn current_screen(&self) -> Option<SkillsScreen> {
        let ws = self.current()?;
        let agent = self.agent_for(ws);
        self.screen_for(ws, agent, &ws.filter)
    }

    /// All rows (unfiltered) for the selected agent.
    pub fn all_rows(&self, ws: &Ws, agent: &'static AgentSpec) -> Vec<Row> {
        self.screen_for(ws, agent, &Filter::default())
            .map(|s| s.rows().cloned().collect())
            .unwrap_or_default()
    }

    /// Distinct entries needing attention across enabled agents (§4.2),
    /// and the per-agent breakdown.
    pub fn attention_union(&self, ws: &Ws) -> (usize, Vec<(String, usize)>) {
        let mut keys = BTreeSet::new();
        let mut per = Vec::new();
        for agent in &self.enabled {
            if let Some(screen) = self.own_screen_for(ws, agent, &Filter::default()) {
                let mut n = 0;
                for r in screen.rows().filter(|r| r.attention.is_some()) {
                    keys.insert(r.key.clone());
                    n += 1;
                }
                per.push((agent.display_name.to_owned(), n));
            }
        }
        (keys.len(), per)
    }

    /// Distinct user-level skill names loaded by at least one enabled agent
    /// (the Me everywhere sidebar count).
    pub fn user_count(&self) -> usize {
        let Some(ws) = self.ws(&None) else { return 0 };
        let mut names = BTreeSet::new();
        for agent in &self.enabled {
            if let Some(screen) = self.own_screen_for(ws, agent, &Filter::default()) {
                for r in screen
                    .rows()
                    .filter(|r| r.loaded && matches!(r.refers, crate::model::RowRef::Entry(_)))
                {
                    names.insert(r.name.clone());
                }
            }
        }
        names.len()
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Saves preferences.
    pub fn save_prefs(&self) {
        self.prefs.save(&self.skillmod.dirs().state);
    }

    // ------------------------------------------------------------------
    // Navigation

    /// Selects a workspace.
    pub fn select(&mut self, root: Root, cx: &mut Context<Self>) {
        if self.index_of(&root).is_none() {
            return;
        }
        if self.selected != root {
            let previous = self.selected.clone();
            self.stop_preview_in(&previous, cx);
        }
        self.selected = root.clone();
        if let Some(r) = root.clone()
            && !self.hooks.contains_key(&r)
        {
            self.load_hooks(&r, cx);
        }
        self.prefs.selected = root.clone();
        self.save_prefs();
        let query = self
            .current()
            .map(|w| w.filter.query.clone())
            .unwrap_or_default();
        let _ = query;
        if self
            .ws(&root)
            .is_some_and(|w| w.data.is_none() && !w.loading)
        {
            self.reload(&root, false, cx);
        }
        cx.notify();
    }

    /// Selects an agent tab (F4 step 3 keeps the selection when possible).
    pub fn select_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(agent) = find_agent(agent_id) else {
            return;
        };
        let root = self.selected.clone();
        let (key, name) = {
            let Some(ws) = self.ws(&root) else { return };
            let key = ws.selected.clone();
            let name = key.as_ref().and_then(|k| {
                self.all_rows(ws, self.agent_for(ws))
                    .into_iter()
                    .find(|r| &r.key == k)
                    .map(|r| r.name)
            });
            (key, name)
        };
        let rows = {
            let ws = self.ws(&root).unwrap();
            self.all_rows(ws, agent)
        };
        let ws = self.ws_mut(&root).unwrap();
        ws.agent = Some(agent.id.to_owned());
        ws.selection_note = None;
        if let Some(key) = key {
            if rows.iter().any(|r| r.key == key) {
                // Same entry exists for the new agent.
            } else if let Some(name) = &name
                && let Some(r) = rows.iter().find(|r| &r.name == name)
            {
                ws.selected = Some(r.key.clone());
                ws.selected_hint = Some((r.name.clone(), r.group));
            } else {
                ws.selected = None;
                if let Some(name) = name {
                    ws.selection_note = Some(format!(
                        "\"{name}\" isn't something {} would load here.",
                        agent.display_name
                    ));
                }
            }
        }
        self.prefs.ws_mut(root.as_deref()).agent = Some(agent.id.to_owned());
        self.save_prefs();
        if let Some(ws) = self.ws(&root) {
            let loaded = self
                .screen_for(ws, agent, &Filter::default())
                .map(|s| s.loaded)
                .unwrap_or(0);
            let repo = ws.root.as_ref().map(|_| ws.name.clone());
            let text = crate::a11y::agent_changed(agent.display_name, loaded, repo.as_deref());
            self.say(crate::a11y::AnnounceKind::Agent, text, false, cx);
        }
        cx.notify();
    }

    /// Selects the nth enabled agent (⌘1…⌘9).
    pub fn select_agent_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(agent) = self.enabled.get(index) {
            let id = agent.id;
            self.select_agent(id, cx);
        }
    }

    /// Switches tab.
    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        if tab == Tab::Sources {
            self.stop_preview_in(&root, cx);
        }
        if let Some(ws) = self.ws_mut(&root) {
            ws.tab = tab;
        }
        self.prefs.ws_mut(root.as_deref()).tab = tab;
        self.save_prefs();
        cx.notify();
    }

    /// Selects a row.
    pub fn select_row(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let hint = key.as_ref().and_then(|k| {
            let ws = self.current()?;
            self.all_rows(ws, self.agent_for(ws))
                .into_iter()
                .find(|r| &r.key == k)
                .map(|r| (r.name, r.group))
        });
        if let Some(ws) = self.current_mut() {
            ws.selected = key;
            ws.selected_hint = hint;
            ws.selection_note = None;
            ws.select_after_load.clear();
        }
        // Selecting a skill opens a closed slide-over again, but never
        // re-shows an inspector the user hid (§4.1.1, checklist 78).
        self.panes.slide_over_dismissed = false;
        cx.notify();
    }

    /// Moves the selection up or down the visible list.
    pub fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(screen) = self.current_screen() else {
            return;
        };
        let collapsed = self
            .current()
            .map(|w| w.collapsed.clone())
            .unwrap_or_default();
        let keys: Vec<String> = screen
            .groups
            .iter()
            .filter(|g| !collapsed.contains(&g.kind))
            .flat_map(|g| g.rows.iter().map(|r| r.key.clone()))
            .collect();
        if keys.is_empty() {
            return;
        }
        let current = self.current().and_then(|w| w.selected.clone());
        let pos = current.and_then(|k| keys.iter().position(|x| *x == k));
        let next = match pos {
            None => 0,
            Some(p) => (p as i32 + delta).clamp(0, keys.len() as i32 - 1) as usize,
        };
        self.select_row(Some(keys[next].clone()), cx);
    }

    /// Collapses or expands a group.
    pub fn toggle_group(&mut self, group: GroupKind, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        if let Some(ws) = self.ws_mut(&root) {
            if !ws.collapsed.remove(&group) {
                ws.collapsed.insert(group);
            }
            let titles = ws.collapsed.iter().map(|g| g.title().to_owned()).collect();
            self.prefs.ws_mut(root.as_deref()).collapsed = titles;
            self.save_prefs();
        }
        cx.notify();
    }

    /// Previous/next workspace in the sidebar.
    pub fn step_workspace(&mut self, delta: i32, cx: &mut Context<Self>) {
        let roots: Vec<Root> = self.workspaces.iter().map(|w| w.root.clone()).collect();
        let pos = roots.iter().position(|r| *r == self.selected).unwrap_or(0) as i32;
        let next = (pos + delta).clamp(0, roots.len() as i32 - 1) as usize;
        self.select(roots[next].clone(), cx);
    }

    // ------------------------------------------------------------------
    // Repositories

    /// Adds a repository (F2). Not-a-Git-repository shows the alert.
    pub fn add_repository(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let skillmod = self.skillmod.clone();
        let path = path.to_path_buf();
        let git = skillmod.git_program().to_path_buf();
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            let ws = skillmod.open(&path).ok();
            let is_git = ws
                .as_ref()
                .is_some_and(|w| w.is_git() && w.root().is_some());
            if !is_git {
                return Err(path);
            }
            let ws = ws.unwrap();
            // Use the Git work-tree root even when skill.mod is deeper.
            let root = skillmod_core::store::git::work_tree_root(&git, ws.root().unwrap())
                .unwrap_or_else(|| ws.root().unwrap().to_path_buf());
            skillmod
                .add_watched_repository(&root)
                .map(|w| w.root)
                .map_err(|_| path)
        });
        let _ = window;
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| app.finish_add_repository(result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_add_repository(&mut self, result: Result<PathBuf, PathBuf>, cx: &mut Context<Self>) {
        match result {
            Err(_) => {
                self.sheet = Some(Sheet::not_git());
            }
            Ok(root) => {
                let key = Some(root.clone());
                if self.index_of(&key).is_none() {
                    self.workspaces
                        .push(Ws::new(key.clone(), &self.skillmod, &self.prefs));
                    if let Some(w) = self.watcher.as_mut() {
                        let _ = w.watch(WatchTarget::Repository(root.clone()));
                    }
                    let first = !self.prefs.has_added_repository;
                    self.prefs.has_added_repository = true;
                    if first && !self.prefs.first_add_note_dismissed {
                        self.first_add_note = true;
                    }
                    self.toast(
                        format!(
                            "Added {} ({}).",
                            format::folder_name(&root),
                            format::path_display(&root, Some(&self.home))
                        ),
                        Vec::new(),
                    );
                    self.reload(&key, true, cx);
                } else if self.ws(&key).is_some_and(|w| w.missing) {
                    // `Locate…` found a missing repository where it was.
                    self.reload(&key, true, cx);
                }
                self.select(key, cx);
            }
        }
        cx.notify();
    }

    /// Stops watching a repository. Links stay (Q9: core's
    /// `remove_watched_repository` does not touch links).
    pub fn stop_watching(&mut self, root: &Path, cx: &mut Context<Self>) {
        let key = Some(root.to_path_buf());
        let _ = self.skillmod.remove_watched_repository(root);
        if let Some(w) = self.watcher.as_mut() {
            let _ = w.unwatch(&WatchTarget::Repository(root.to_path_buf()));
        }
        self.workspaces.retain(|w| w.root != key);
        if self.selected == key {
            self.selected = None;
            self.prefs.selected = None;
        }
        self.save_prefs();
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Loading

    /// Reloads a workspace's data in the background. With `auto_sync`, a
    /// frozen sync starts afterwards if the inputs changed (§9.5).
    pub fn reload(&mut self, root: &Root, auto_sync: bool, cx: &mut Context<Self>) {
        let git = self.skillmod.git_program().to_path_buf();
        // A repository missing at launch (or since) is opened again once
        // its folder is back, and watched from then on.
        let reopened = self
            .ws(root)
            .and_then(|ws| match (&ws.workspace, &ws.root) {
                (None, Some(path)) if path.is_dir() => self.skillmod.open_root(path).ok(),
                _ => None,
            });
        if let Some(workspace) = reopened {
            if let (Some(w), Some(path)) = (self.watcher.as_mut(), root.as_ref()) {
                let _ = w.watch(WatchTarget::Repository(path.clone()));
            }
            if let Some(ws) = self.ws_mut(root) {
                ws.workspace = Some(workspace);
            }
        }
        let Some(ws) = self.ws_mut(root) else { return };
        let Some(workspace) = ws.workspace.clone() else {
            ws.missing = true;
            return;
        };
        if ws.root.as_ref().is_some_and(|r| !r.is_dir()) {
            ws.missing = true;
            cx.notify();
            return;
        }
        ws.missing = false;
        ws.loading = true;
        ws.load_gen += 1;
        let generation = ws.load_gen;
        let root = root.clone();
        self.spawned += 1;
        let job = cx.background_spawn(async move { load_data(&workspace, &git) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                app.apply_load(&root, generation, result, auto_sync, cx)
            })
            .ok();
        })
        .detach();
    }

    fn apply_load(
        &mut self,
        root: &Root,
        generation: u64,
        result: Result<WsData, String>,
        auto_sync: bool,
        cx: &mut Context<Self>,
    ) {
        let enabled_now = self.skillmod.enabled_agents().unwrap_or_default();
        let Some(ws) = self.ws_mut(root) else { return };
        if ws.load_gen != generation {
            return;
        }
        ws.loading = false;
        let mut start_sync = false;
        match result {
            Ok(data) => {
                ws.load_error = None;
                start_sync = auto_sync
                    && data.needs_sync
                    && ws.sync_running.is_none()
                    && data.manifests.errors.is_empty()
                    && !data.snapshot.enabled_agents.is_empty();
                ws.data = Some(Arc::new(data));
            }
            Err(e) => ws.load_error = Some(e),
        }
        self.reconcile_selection(root);
        // Keep the enabled list current (settings may change elsewhere).
        if self.sheet.as_ref().is_none_or(|s| !s.is_welcome()) {
            self.enabled = enabled_now;
        }
        // Sheets on stale data get the reload strip (F18): any change the
        // app didn't write itself.
        let marked = self.ws(root).and_then(|ws| {
            let data = ws.data.clone()?;
            let ours = self
                .sheet
                .as_ref()
                .and_then(|s| s.base.as_ref())
                .is_none_or(|(_, base)| self.changes_are_ours(ws, base, &data.snapshot.revisions));
            Some((data, ours))
        });
        if let Some((data, ours)) = marked
            && let Some(sheet) = self.sheet.as_mut()
        {
            sheet.mark_stale_if_changed(root, &data.snapshot.revisions, ours);
        }
        // A Trust sheet always shows what skill.mod declares (§9.5).
        if self.sheet.as_ref().is_some_and(|s| s.stale.is_none()) {
            self.refresh_trust_sheet(root, cx);
        }
        if start_sync {
            self.sync(root, true, cx);
        }
        cx.notify();
    }

    /// Keeps the selection on the same skill after a reload: a row's key
    /// changes with its status (turned off, waiting for your OK, a new
    /// version), so a vanished key is found again by name and group, then
    /// by name. After an add, selects the first added skill.
    pub fn reconcile_selection(&mut self, root: &Root) {
        let Some(ws) = self.ws(root) else { return };
        let rows = self.all_rows(ws, self.agent_for(ws));
        let pending = ws.select_after_load.clone();
        let selected = ws.selected.clone();
        let hint = ws.selected_hint.clone();
        let mut found: Option<Option<&Row>> = None;
        if !pending.is_empty() {
            if let Some(r) = rows
                .iter()
                .find(|r| pending.contains(&r.name) && r.loaded)
                .or_else(|| rows.iter().find(|r| pending.contains(&r.name)))
            {
                found = Some(Some(r));
            }
        } else if let Some(key) = &selected
            && !rows.iter().any(|r| &r.key == key)
            && let Some((name, group)) = &hint
        {
            found = Some(
                rows.iter()
                    .find(|r| &r.name == name && r.group == *group)
                    .or_else(|| rows.iter().find(|r| &r.name == name)),
            );
        }
        let Some(found) = found else { return };
        let update = found.map(|r| (r.key.clone(), (r.name.clone(), r.group)));
        let clear_pending = !pending.is_empty();
        let Some(ws) = self.ws_mut(root) else { return };
        if clear_pending {
            ws.select_after_load.clear();
        }
        if let Some((key, hint)) = update {
            ws.selected = Some(key);
            ws.selected_hint = Some(hint);
            ws.selection_note = None;
        }
    }

    /// Reloads every workspace (after settings or user-layer changes).
    pub fn reload_all(&mut self, auto_sync: bool, cx: &mut Context<Self>) {
        let roots: Vec<Root> = self.workspaces.iter().map(|w| w.root.clone()).collect();
        for root in roots {
            self.reload(&root, auto_sync, cx);
        }
    }

    // ------------------------------------------------------------------
    // Activity

    fn start_activity(
        &mut self,
        label: String,
        root: Root,
        cancel: Option<CancelToken>,
    ) -> (u64, Arc<Mutex<String>>) {
        let id = self.next_id();
        let step = Arc::new(Mutex::new(String::new()));
        self.activity.insert(
            0,
            Activity {
                id,
                label,
                root,
                state: ActivityState::Running,
                step: step.clone(),
                cancel,
                at: Timestamp::now(),
                detail: None,
                retry_sync: false,
                repeats: 1,
            },
        );
        // Keep running ones plus the last 20 finished.
        let mut finished = 0;
        self.activity.retain(|a| {
            if a.state == ActivityState::Running {
                true
            } else {
                finished += 1;
                finished <= 20
            }
        });
        (id, step)
    }

    fn finish_activity(&mut self, id: u64, state: ActivityState, label: Option<String>) {
        if let Some(a) = self.activity.iter_mut().find(|a| a.id == id) {
            a.state = state;
            a.at = Timestamp::now();
            a.cancel = None;
            if let Some(l) = label {
                a.label = l;
            }
        }
    }

    /// Starts an activity entry (sheets).
    pub fn start_activity_pub(
        &mut self,
        label: String,
        root: Root,
        cancel: Option<CancelToken>,
    ) -> (u64, Arc<Mutex<String>>) {
        self.start_activity(label, root, cancel)
    }

    /// Finishes an activity entry (sheets).
    pub fn finish_activity_pub(
        &mut self,
        id: u64,
        ok: bool,
        label: String,
        detail: Option<String>,
    ) {
        let state = if ok {
            ActivityState::Done
        } else {
            ActivityState::Failed(ErrorReport {
                kind: ErrorKind::Other,
                message: detail.clone().unwrap_or_default(),
                layer: None,
                path: None,
                repo: None,
                retryable: false,
                hint: None,
                git: None,
            })
        };
        self.finish_activity(id, state, Some(label));
        if let Some(a) = self.activity.iter_mut().find(|a| a.id == id) {
            a.detail = detail;
        }
    }

    /// Running activity for a workspace.
    pub fn running_for(&self, root: &Root) -> Option<&Activity> {
        self.activity
            .iter()
            .find(|a| &a.root == root && a.state == ActivityState::Running)
    }

    /// Cancels the running operation of the current workspace (⌘.).
    pub fn cancel_current(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        if let Some(a) = self.running_for(&root)
            && let Some(c) = &a.cancel
        {
            c.cancel();
        }
        cx.notify();
    }

    /// Cancels an activity.
    pub fn cancel_activity(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(a) = self.activity.iter().find(|a| a.id == id)
            && let Some(c) = &a.cancel
        {
            c.cancel();
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Sync (F14)

    /// Queues a sync. `automatic` syncs are frozen (§9.5; core can only
    /// freeze all layers, see Q8).
    pub fn sync(&mut self, root: &Root, automatic: bool, cx: &mut Context<Self>) {
        let Some(ws) = self.ws_mut(root) else { return };
        if ws.sync_running.is_some() {
            // Latest wins; a user request upgrades an automatic one.
            ws.resync_queued = Some(ws.resync_queued.unwrap_or(true) && automatic);
            return;
        }
        let Some(workspace) = ws.workspace.clone() else {
            return;
        };
        let name = ws.name.clone();
        let label = if root.is_none() {
            "Syncing Me everywhere".to_owned()
        } else {
            format!("Syncing {name}")
        };
        let task = Task::new();
        let cancel = task.cancel_token();
        let (id, step) = self.start_activity(label, root.clone(), Some(cancel));
        let step2 = step.clone();
        let task = task.with_progress(move |e| {
            if let Some(text) = step_text(&e)
                && let Ok(mut s) = step2.lock()
            {
                *s = text;
            }
        });
        if let Some(ws) = self.ws_mut(root) {
            ws.sync_running = Some(id);
            ws.cancelled = false;
        }
        let root = root.clone();
        // §9.5 / §17.15: every sync is frozen for the committed skill.sum
        // (local and user checksums are still recorded). An edit to the
        // team's declarations records its own source's checksum when it
        // writes skill.mod (core's get, map, move); Trust records one source
        // with core's `trust`. A sync never records the missing checksum of
        // another team source, which still waits for the user's OK
        // (decision 26). One failing source never stops the others (F14,
        // §9.1).
        let request = SyncRequest {
            frozen_committed: true,
            isolate_sources: true,
            // While offline, the app's own syncs use only caches.
            offline: self.offline && automatic && !self.probe_next.remove(&root),
            ..SyncRequest::default()
        };
        self.spawned += 1;
        let job = cx.background_spawn(async move { workspace.sync(request, &task) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                app.finish_sync(&root, id, automatic, result, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_sync(
        &mut self,
        root: &Root,
        id: u64,
        automatic: bool,
        result: Result<SyncOutcome, CoreError>,
        cx: &mut Context<Self>,
    ) {
        // The checksum files the sync wrote are the app's own writes.
        if let Ok(outcome) = &result {
            let written: Vec<PathBuf> = outcome
                .repository
                .iter()
                .chain(outcome.user.iter())
                .filter_map(|r| r.as_ref().ok())
                .flat_map(|scope| scope.sums_written.iter().cloned())
                .collect();
            for path in written {
                if let Ok(revision) = Revision::of_file(&path) {
                    self.remember_write(&path, revision);
                }
            }
        }
        // A whole scope failing is *Sync failed*; sources failing while the
        // rest were placed are *Sync partly failed* (§9.1).
        let failure: Option<ErrorReport> = match &result {
            Err(e) => Some(e.report()),
            Ok(outcome) => outcome
                .repository
                .as_ref()
                .and_then(|r| r.as_ref().err().cloned())
                .or_else(|| {
                    outcome
                        .user
                        .as_ref()
                        .and_then(|r| r.as_ref().err().cloned())
                }),
        };
        let partial: Vec<SourceFailure> = match &result {
            Ok(outcome) => outcome
                .failed_repos()
                .filter_map(|r| {
                    r.outcome.failure().map(|f| SourceFailure {
                        repo: r.repo.clone(),
                        version: r.version.clone(),
                        owner: r.owner,
                        error: f.error.clone(),
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        let connectivity = match &result {
            Ok(outcome) => outcome.connectivity(),
            Err(e) if e.report().kind == ErrorKind::Offline => Connectivity::Offline,
            Err(_) => Connectivity::Unknown,
        };
        let was_offline = self.offline;
        match connectivity {
            Connectivity::Offline => self.offline = true,
            Connectivity::Online => self.offline = false,
            Connectivity::Unknown => {}
        }
        // Report the first failing source in the Activity entry.
        let failure = failure.or_else(|| {
            partial
                .iter()
                .find(|f| !crate::model::is_missing_checksum(&f.error))
                .map(|f| f.error.clone())
                .filter(|_| !self.offline)
        });
        let cancelled = failure
            .as_ref()
            .is_some_and(|f| f.kind == ErrorKind::Cancelled);
        let name = self.ws(root).map(|w| w.name.clone()).unwrap_or_default();
        let (state, label) = match &failure {
            None => (ActivityState::Done, format!("Synced {name}")),
            Some(_) if cancelled => (
                ActivityState::Cancelled,
                format!("Sync of {name} cancelled"),
            ),
            Some(f) if crate::model::is_missing_checksum(f) => (
                ActivityState::Failed(f.clone()),
                format!(
                    "{name}: waiting for your OK for {}",
                    f.repo
                        .as_deref()
                        .map(format::short_source)
                        .unwrap_or_else(|| "a source".to_owned())
                ),
            ),
            Some(f) => (
                ActivityState::Failed(f.clone()),
                format!("Couldn't sync {name} — {}", crate::model::short_reason(f)),
            ),
        };
        // The same failure again replaces the older entry (§9.4: "3 times").
        let earlier = self
            .activity
            .iter()
            .position(|a| {
                a.id != id
                    && &a.root == root
                    && a.label == label
                    && matches!((&a.state, &state), (ActivityState::Failed(x), ActivityState::Failed(y)) if x.kind == y.kind && x.repo == y.repo)
            });
        let repeats = earlier
            .map(|i| self.activity.remove(i).repeats)
            .unwrap_or(0);
        self.finish_activity(id, state, Some(label));
        if let Some(a) = self.activity.iter_mut().find(|a| a.id == id) {
            a.retry_sync = failure.is_some();
            a.repeats = repeats + 1;
        }
        let queued = {
            let Some(ws) = self.ws_mut(root) else { return };
            ws.sync_running = None;
            ws.cancelled = cancelled;
            let whole = result.as_ref().err().map(|e| e.report()).or_else(|| {
                result.as_ref().ok().and_then(|o| {
                    o.repository
                        .as_ref()
                        .and_then(|r| r.as_ref().err().cloned())
                        .or_else(|| o.user.as_ref().and_then(|r| r.as_ref().err().cloned()))
                })
            });
            ws.session_failure = if cancelled { None } else { whole.clone() };
            ws.session_partial = if cancelled || whole.is_some() {
                None
            } else {
                Some(partial.clone())
            };
            ws.last_self_write = Some(Instant::now());
            ws.resync_queued.take()
        };
        if cancelled {
            self.toast(
                "Sync cancelled. Some skills may not be in place.".to_owned(),
                Vec::new(),
            );
        }
        // Undo of an adopt: the sync removed Skillmod's link, so the
        // original folder can come back from backups.
        let restores = self
            .ws_mut(root)
            .map(|w| std::mem::take(&mut w.pending_restore))
            .unwrap_or_default();
        for (backup, original) in restores {
            let free = std::fs::symlink_metadata(&original).is_err();
            if free && std::fs::rename(&backup, &original).is_ok() {
                self.toast(
                    format!(
                        "Moved your copy back to {}.",
                        format::path_display(&original, Some(&self.home))
                    ),
                    vec![ToastAction::Reveal(original.clone())],
                );
            } else {
                self.toast(
                    format!(
                        "Your original copy is still at {}; {} is in use.",
                        format::path_display(&backup, Some(&self.home)),
                        format::path_display(&original, Some(&self.home))
                    ),
                    vec![ToastAction::Reveal(backup.clone())],
                );
            }
        }
        self.announce_sync(root, automatic, cancelled, &result, cx);
        if was_offline != self.offline {
            let text = if self.offline {
                crate::a11y::OFFLINE
            } else {
                crate::a11y::ONLINE
            };
            self.say(crate::a11y::AnnounceKind::Connectivity, text, false, cx);
        }
        if was_offline && !self.offline {
            self.back_online(root, cx);
        }
        // A sync of any workspace also syncs the user scope.
        self.reload(root, false, cx);
        if root.is_some() {
            self.reload(&None, false, cx);
        }
        if let Some(auto) = queued {
            self.sync(root, auto, cx);
        }
        cx.notify();
    }

    /// The connection came back (§9.1 *Back online*): every other workspace
    /// with skills waiting for a connection syncs again (frozen for
    /// `skill.sum`, §9.5), and a toast names how many.
    pub fn back_online(&mut self, synced: &Root, cx: &mut Context<Self>) {
        let waiting: Vec<Root> = self
            .workspaces
            .iter()
            .filter(|w| {
                &w.root == synced
                    || w.partial_failures().iter().any(|f| {
                        f.error.kind == ErrorKind::Offline
                            || (f.error.kind == ErrorKind::Network && f.error.retryable)
                    })
            })
            .map(|w| w.root.clone())
            .collect();
        for root in waiting.iter().filter(|r| *r != synced) {
            self.sync(root, true, cx);
        }
        let repos = waiting.iter().filter(|r| r.is_some()).count();
        if repos > 0 {
            self.toast(crate::banners::back_online_toast(repos), Vec::new());
        }
    }

    /// While offline, tries the network again with one waiting workspace's
    /// sync (the tick calls this every 30 s; D28 has no connectivity
    /// notification yet).
    pub fn probe_connection(&mut self, cx: &mut Context<Self>) {
        if !self.offline {
            return;
        }
        self.last_probe = Some(Instant::now());
        let root = self
            .workspaces
            .iter()
            .find(|w| {
                w.sync_running.is_none()
                    && w.partial_failures().iter().any(|f| {
                        crate::banners::FailedSource::from_core(f, None, Vec::new()).unreachable()
                    })
            })
            .or_else(|| {
                self.workspaces
                    .iter()
                    .find(|w| w.sync_running.is_none() && w.root.is_some())
            })
            .map(|w| w.root.clone());
        if let Some(root) = root {
            self.probe_next.insert(root.clone());
            self.sync(&root, true, cx);
        }
    }

    /// The sources that failed in a workspace's last sync, with their URLs
    /// and affected skill names (for §9.1 and status cards).
    pub fn failed_sources(&self, ws: &Ws) -> Vec<crate::banners::FailedSource> {
        let data = ws.data.as_deref();
        ws.partial_failures()
            .iter()
            .map(|f| {
                let repo = f.repo.to_string();
                let url = data
                    .and_then(|d| d.manifests.url_of(&repo))
                    .map(str::to_owned);
                let names = data.map(|d| skill_names_of(d, &repo)).unwrap_or_default();
                crate::banners::FailedSource::from_core(f, url, names)
            })
            .collect()
    }

    /// Team sources waiting for the user's OK (§9.5), one per source.
    pub fn waiting_sources(&self, ws: &Ws) -> Vec<crate::banners::WaitingSource> {
        let Some(data) = ws.data.as_deref() else {
            return Vec::new();
        };
        data.untrusted
            .iter()
            .filter(|u| u.owner == Layer::Repository && ws.root.is_some())
            .map(|u| crate::banners::WaitingSource {
                repo: u.repo.to_string(),
                version: u.version.to_string(),
                url: u.url.clone(),
                names: if u.skills.is_empty() {
                    skill_names_of(data, u.repo.as_str())
                } else {
                    u.skills.clone()
                },
            })
            .collect()
    }

    /// Skills of a workspace waiting for a connection (offline, §9.1).
    pub fn waiting_for_connection(&self, ws: &Ws) -> usize {
        if !self.offline {
            return 0;
        }
        self.failed_sources(ws)
            .iter()
            .filter(|f| f.unreachable())
            .map(|f| f.names.len().max(1))
            .sum()
    }

    /// Syncs every workspace (⇧⌘R).
    pub fn sync_all(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<Root> = self.workspaces.iter().map(|w| w.root.clone()).collect();
        for root in roots {
            self.sync(&root, false, cx);
        }
    }

    // ------------------------------------------------------------------
    // Edits

    /// Preconditions from the snapshot the user was looking at.
    pub fn preconditions(&self, root: &Root, layers: &[Layer]) -> Preconditions {
        let mut expect = Preconditions::none();
        if let Some(data) = self.ws(root).and_then(|w| w.data.as_ref()) {
            for layer in &data.snapshot.layers {
                if layers.contains(&layer.document.layer) {
                    expect = expect.expect(layer.document.layer, layer.document.revision.clone());
                }
            }
        }
        expect
    }

    /// Runs an edit in the background: write → undo entry → toast → sync.
    /// A revision conflict opens §8.7 instead.
    pub fn run_intent(&mut self, root: &Root, intent: Intent, cx: &mut Context<Self>) {
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let expect = self.preconditions(root, &intent.layers());
        let team_version = match &intent {
            Intent::Get { repo, .. } => self
                .ws(root)
                .and_then(|w| w.data.as_ref())
                .and_then(|d| d.manifests.repos.get(&(Layer::Repository, repo.clone())))
                .map(|(v, _)| format::version_str(v)),
            _ => None,
        };
        let label = intent.label();
        let task = Task::new();
        let (id, _step) =
            self.start_activity(label.clone(), root.clone(), Some(task.cancel_token()));
        let root = root.clone();
        let job_intent = intent.clone();
        self.spawned += 1;
        self.writes_running += 1;
        let job = cx.background_spawn(async move {
            execute_intent(&workspace, &job_intent, expect, &task).map(|(batch, moved)| {
                let written = written_texts(&batch);
                (batch, moved, written)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                app.finish_intent(&root, id, intent, label, team_version, result, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_intent(
        &mut self,
        root: &Root,
        id: u64,
        intent: Intent,
        label: String,
        team_version: Option<String>,
        result: Result<IntentDone, CoreError>,
        cx: &mut Context<Self>,
    ) {
        self.writes_running = self.writes_running.saturating_sub(1);
        match result {
            Ok((batch, moved_to, written)) => {
                self.finish_activity(id, ActivityState::Done, None);
                self.remember_batch(&batch);
                if let Some(ws) = self.ws_mut(root) {
                    ws.last_self_write = Some(Instant::now());
                    if !batch.is_empty() {
                        let restore = match (&intent, &moved_to) {
                            (Intent::Adopt { path, .. }, Some(backup)) => {
                                Some((backup.clone(), path.clone()))
                            }
                            _ => None,
                        };
                        ws.undo.push(UndoEntry {
                            label: label.clone(),
                            batch,
                            restore,
                            written,
                        });
                        ws.redo.clear();
                    }
                }
                let mut actions = Vec::new();
                if intent.touches_team() && root.is_some() {
                    actions.push(ToastAction::ShowChanges(root.clone()));
                }
                actions.push(ToastAction::Undo(root.clone()));
                if let Intent::Get {
                    names,
                    change_version: false,
                    ..
                } = &intent
                    && names.is_empty()
                {
                    actions.insert(0, ToastAction::AddSkills(root.clone()));
                }
                if let Some(p) = &moved_to {
                    actions.insert(0, ToastAction::Reveal(p.clone()));
                    if let Some(a) = self.activity.iter_mut().find(|a| a.id == id) {
                        a.detail = Some(format!("Your copy was moved to {}", p.display()));
                    }
                }
                self.toast(
                    edit_toast(&intent, team_version, moved_to.as_deref()),
                    actions,
                );
                if let Intent::Trust { repo, version, .. } = &intent {
                    // The trust announcement replaces the toast's (§13.5).
                    self.pending_announcements
                        .retain(|a| a.kind != crate::a11y::AnnounceKind::Toast);
                    let still = self
                        .ws(root)
                        .map(|w| {
                            self.waiting_sources(w)
                                .iter()
                                .filter(|s| &s.repo != repo)
                                .count()
                        })
                        .unwrap_or(0);
                    self.queue_announcement(
                        crate::a11y::AnnounceKind::Trust,
                        crate::a11y::trusted(
                            &format::short_source(repo),
                            &format::version_str(version),
                            still,
                        ),
                        false,
                    );
                }
                if let Intent::Get {
                    names,
                    change_version: false,
                    ..
                } = &intent
                    && !names.is_empty()
                    && let Some(ws) = self.ws_mut(root)
                {
                    // Select the added skill once the reload shows it (§8.1).
                    ws.select_after_load = names.clone();
                    ws.tab = Tab::Skills;
                }
                if let Some(sheet) = &self.sheet
                    && sheet.closes_on_success()
                {
                    self.close_sheet();
                }
                self.reload(root, false, cx);
                // The edit recorded its own checksum; the sync after it is
                // frozen for skill.sum, so no other source's missing
                // checksum gets recorded (decision 26).
                self.sync(root, false, cx);
            }
            Err(CoreError::Conflict { layer, path, .. }) => {
                self.finish_activity(
                    id,
                    ActivityState::Failed(CoreError::Cancelled.report()),
                    Some(format!(
                        "Nothing saved: {} changed outside Skillmod",
                        file_label(layer)
                    )),
                );
                let before = self
                    .ws(root)
                    .and_then(|w| w.data.as_ref())
                    .and_then(|d| {
                        d.snapshot
                            .layers
                            .iter()
                            .find(|l| l.document.layer == layer)
                            .and_then(|l| l.document.text.clone())
                    })
                    .unwrap_or_default();
                let after = std::fs::read_to_string(&path).unwrap_or_default();
                self.sheet = Some(Sheet::conflict(root.clone(), intent, layer, before, after));
                self.reload(root, false, cx);
            }
            Err(e) => {
                let report = e.report();
                if report.kind == ErrorKind::Cancelled {
                    self.finish_activity(id, ActivityState::Cancelled, None);
                } else {
                    self.finish_activity(id, ActivityState::Failed(report.clone()), None);
                    if let Some(sheet) = self.sheet.as_mut()
                        && sheet.accepts_error()
                    {
                        sheet.set_error(friendly_error(&report, &intent));
                    } else {
                        self.sheet = Some(Sheet::error(
                            format!("Couldn't {}", lower_first(&label)),
                            friendly_error(&report, &intent),
                            report.message.clone(),
                        ));
                    }
                }
            }
        }
        cx.notify();
    }

    /// Re-applies an intent after a conflict (§8.7 Reload and Try Again).
    pub fn retry_after_conflict(&mut self, root: &Root, intent: Intent, cx: &mut Context<Self>) {
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let git = self.skillmod.git_program().to_path_buf();
        let root2 = root.clone();
        self.spawned += 1;
        let job = cx.background_spawn(async move { load_data(&workspace, &git) });
        cx.spawn(async move |this, cx| {
            let data = job.await;
            this.update(cx, |app, cx| {
                if let Ok(data) = data
                    && let Some(ws) = app.ws_mut(&root2)
                {
                    ws.data = Some(Arc::new(data));
                }
                app.close_sheet();
                app.run_intent(&root2, intent, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Undo (⌘Z) for the current workspace.
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        self.undo_in(&root, false, cx);
    }

    /// Redo (⇧⌘Z).
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        self.undo_in(&root, true, cx);
    }

    /// Undo or redo in a workspace.
    pub fn undo_in(&mut self, root: &Root, redo: bool, cx: &mut Context<Self>) {
        let Some(ws) = self.ws_mut(root) else { return };
        let entry = if redo { ws.redo.pop() } else { ws.undo.pop() };
        let Some(entry) = entry else { return };
        let Some(workspace) = ws.workspace.clone() else {
            return;
        };
        // The toast offering this undo (or redo) is now stale.
        self.toasts.retain(|t| {
            !t.actions
                .iter()
                .any(|a| matches!(a, ToastAction::Undo(r) | ToastAction::Redo(r) if r == root))
        });
        let root = root.clone();
        let batch = entry.batch.clone();
        self.spawned += 1;
        self.writes_running += 1;
        let job = cx.background_spawn(async move {
            workspace.undo(&batch, &Task::new()).map(|inverse| {
                let written = written_texts(&inverse);
                (inverse, written)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                app.finish_undo(&root, entry, redo, result, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_undo(
        &mut self,
        root: &Root,
        entry: UndoEntry,
        redo: bool,
        result: Result<(EditBatch, BTreeMap<PathBuf, String>), CoreError>,
        cx: &mut Context<Self>,
    ) {
        self.writes_running = self.writes_running.saturating_sub(1);
        match result {
            Ok((inverse, written)) => {
                self.remember_batch(&inverse);
                let label = entry.label.clone();
                if let Some(ws) = self.ws_mut(root) {
                    ws.last_self_write = Some(Instant::now());
                    let item = UndoEntry {
                        label: label.clone(),
                        batch: inverse,
                        // Redo doesn't move the folder aside again; the
                        // next sync names it if it's in the way.
                        restore: None,
                        written,
                    };
                    if !redo && let Some(r) = entry.restore.clone() {
                        ws.pending_restore.push(r);
                    }
                    if redo {
                        ws.undo.push(item);
                    } else {
                        ws.redo.push(item);
                    }
                }
                if redo {
                    self.toast(
                        format!("Redid: {label}."),
                        vec![ToastAction::Undo(root.clone())],
                    );
                } else {
                    self.toast(
                        format!("Undid: {label}."),
                        vec![ToastAction::Redo(root.clone())],
                    );
                }
                self.reload(root, false, cx);
                self.sync(root, false, cx);
            }
            Err(e) => {
                // The entry stays on the stack.
                if let Some(ws) = self.ws_mut(root) {
                    if redo {
                        ws.redo.push(entry.clone());
                    } else {
                        ws.undo.push(entry.clone());
                    }
                }
                let file = match &e {
                    CoreError::Conflict { layer, .. } => file_label(*layer).to_owned(),
                    _ => "A file".to_owned(),
                };
                // What the app left in the file, against what's there now.
                let (before, after) = match &e {
                    CoreError::Conflict { path, .. } => (
                        entry.written.get(path).cloned().unwrap_or_default(),
                        std::fs::read_to_string(path).unwrap_or_default(),
                    ),
                    _ => (String::new(), String::new()),
                };
                self.sheet = Some(Sheet::undo_conflict(
                    entry.label.clone(),
                    file,
                    e.report().message,
                    before,
                    after,
                ));
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Toasts

    /// Shows a toast (max 2 stacked; Undo toasts last 10 s).
    pub fn toast(&mut self, text: String, actions: Vec<ToastAction>) {
        let id = self.next_id();
        let secs = if actions.iter().any(|a| matches!(a, ToastAction::Undo(_))) {
            10
        } else {
            6
        };
        // Undo always applies to the latest edit, so a new Undo or Redo
        // toast replaces an older one.
        if actions
            .iter()
            .any(|a| matches!(a, ToastAction::Undo(_) | ToastAction::Redo(_)))
        {
            self.toasts.retain(|t| {
                !t.actions
                    .iter()
                    .any(|a| matches!(a, ToastAction::Undo(_) | ToastAction::Redo(_)))
            });
        }
        let kind = if text.starts_with("Undid: ") || text.starts_with("Redid: ") {
            crate::a11y::AnnounceKind::UndoRedo
        } else {
            crate::a11y::AnnounceKind::Toast
        };
        self.queue_announcement(kind, text.clone(), false);
        self.toasts.push(Toast {
            id,
            text,
            actions,
            until: Instant::now() + Duration::from_secs(secs),
        });
        while self.toasts.len() > 2 {
            self.toasts.remove(0);
        }
    }

    /// Runs a toast button.
    pub fn run_toast_action(
        &mut self,
        id: u64,
        action: ToastAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toasts.retain(|t| t.id != id);
        match action {
            ToastAction::Undo(root) => self.undo_in(&root, false, cx),
            ToastAction::Redo(root) => self.undo_in(&root, true, cx),
            ToastAction::ShowChanges(root) => self.show_changes(&root, cx),
            ToastAction::Reveal(path) => cx.reveal_path(&path),
            ToastAction::AddSkills(root) => {
                self.select(root, cx);
                self.open_add_skills(window, cx);
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Show Changes (§4.5)

    /// Opens the read-only diff of the team files.
    pub fn show_changes(&mut self, root: &Root, cx: &mut Context<Self>) {
        let Some(path) = root.clone() else { return };
        let git = self.skillmod.git_program().to_path_buf();
        self.spawned += 1;
        let job = cx.background_spawn(async move { gitstatus::team_diff(&git, &path) });
        cx.spawn(async move |this, cx| {
            let diff = job.await;
            this.update(cx, |app, cx| {
                app.sheet = Some(Sheet::show_changes(diff));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Copies text.
    pub fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Copies text from a button that then reads `Copied` for 2 s (§9.5,
    /// §9.6). `key` names the button.
    pub fn copy_from(&mut self, key: impl Into<String>, text: String, cx: &mut Context<Self>) {
        let key = key.into();
        self.copy(text, cx);
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |app, cx| {
                if app.copied.as_deref() == Some(key.as_str()) {
                    app.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A copy button's label: `Copied` for 2 s after it copied.
    pub fn copy_label(&self, key: &str, label: &str) -> String {
        if self.copied.as_deref() == Some(key) {
            "Copied".to_owned()
        } else {
            label.to_owned()
        }
    }

    // ------------------------------------------------------------------
    // Background polling

    fn start_tick(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let ok = this.update(cx, |app, cx| app.tick(cx)).is_ok();
                if !ok {
                    break;
                }
            }
        });
        self._tick = Some(task);
    }

    /// One poll: drain watcher events, expire toasts, refresh progress,
    /// and every second compare fingerprints.
    pub fn tick(&mut self, cx: &mut Context<Self>) {
        self.tick_count += 1;
        let mut changed = false;
        // Watcher events.
        let mut events = Vec::new();
        while let Ok(e) = self.watch_rx.try_recv() {
            events.push(e);
        }
        for event in events {
            changed = true;
            self.on_watch_event(event, cx);
        }
        // Toast expiry.
        let now = Instant::now();
        let before = self.toasts.len();
        self.toasts.retain(|t| t.until > now);
        changed |= before != self.toasts.len();
        // Progress text.
        if self
            .activity
            .iter()
            .any(|a| a.state == ActivityState::Running)
        {
            changed = true;
        }
        // Fingerprints every second.
        if self.tick_count.is_multiple_of(4) {
            self.poll_fingerprints(cx);
        }
        // While offline, try the network again every 30 s.
        if self.offline
            && self
                .last_probe
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
        {
            self.probe_connection(cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// A manifest or settings file changed (the watcher; tests call it).
    pub fn on_watch_event(&mut self, event: WatchEvent, cx: &mut Context<Self>) {
        let file = event
            .paths
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "skill.mod".to_owned());
        let roots: Vec<Root> = match &event.target {
            WatchTarget::Repository(root) => vec![Some(root.clone())],
            WatchTarget::User => self.workspaces.iter().map(|w| w.root.clone()).collect(),
        };
        let syncing = roots
            .iter()
            .any(|r| self.ws(r).is_some_and(|w| w.sync_running.is_some()));
        // Manifests and sums: the app's own write only if the file holds a
        // revision the app wrote (F18; a sync or its 2.5 s aftermath is no
        // cover for someone else's edit). settings.toml (and an event that
        // names no file) keeps the timing test.
        let ours = if file == "settings.toml" || event.paths.is_empty() {
            roots.iter().any(|r| {
                self.ws(r).is_some_and(|w| {
                    w.sync_running.is_some()
                        || w.last_self_write
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(2500))
                })
            })
        } else {
            event
                .paths
                .iter()
                .all(|p| self.file_change_is_ours(p, syncing))
        };
        if file == "settings.toml" {
            if !ours {
                self.toast(
                    "Agent settings changed outside Skillmod.".to_owned(),
                    Vec::new(),
                );
            }
            if !ours && self.settings_open() {
                self.settings.external_change = true;
            }
            self.enabled = self.skillmod.enabled_agents().unwrap_or_default();
            self.reload_all(true, cx);
            return;
        }
        if !ours {
            self.toast(
                format!("{file} changed outside Skillmod. View updated."),
                Vec::new(),
            );
        }
        for root in roots {
            self.reload(&root, true, cx);
        }
    }

    fn poll_fingerprints(&mut self, cx: &mut Context<Self>) {
        let jobs: Vec<(Root, Vec<PathBuf>)> = self
            .workspaces
            .iter()
            .filter_map(|w| {
                let mut paths = w.data.as_ref()?.poll_paths.clone();
                if let Some(root) = &w.root {
                    paths.push(root.clone());
                }
                Some((w.root.clone(), paths))
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let job = cx.background_spawn(async move {
            jobs.into_iter()
                .map(|(root, paths)| (root, fingerprint(&paths)))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let prints = job.await;
            this.update(cx, |app, cx| {
                for (root, print) in prints {
                    let Some(ws) = app.ws_mut(&root) else {
                        continue;
                    };
                    let previous = ws.fingerprint.replace(print);
                    if previous.is_some_and(|p| p != print) && !ws.loading {
                        // SKILL.md edits in local/found folders and Git
                        // HEAD/index changes: refresh within ~1 s (D17, §4.5).
                        app.reload(&root, false, cx);
                        app.maybe_sync_for_rename(&root, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// A renamed skill in a local folder shows as "Waiting for sync · Name
    /// changed" and triggers a sync that renames the link (checklist 50).
    fn maybe_sync_for_rename(&mut self, root: &Root, cx: &mut Context<Self>) {
        let renamed = self.ws(root).and_then(|w| w.data.as_ref()).is_some_and(|d| {
            d.views.iter().any(|v| {
                v.view.entries.iter().any(|e| {
                    e.origin.is_managed()
                        && matches!(&e.status, skillmod_core::project::view::EntryStatus::Invalid { violations } if violations.iter().all(|x| matches!(x, skillmod_core::project::SpecViolation::NameDirectoryMismatch { .. })))
                })
            })
        });
        if renamed {
            self.sync(root, true, cx);
        }
    }

    // ------------------------------------------------------------------
    // Settings

    /// Enables or disables an agent (F15, after confirmation).
    pub fn set_agent_enabled(&mut self, id: &str, enable: bool, cx: &mut Context<Self>) {
        let skillmod = self.skillmod.clone();
        let retry_id = id.to_owned();
        self.settings.error = None;
        let id = AgentId::new(id);
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            let request = if enable {
                skillmod_core::skillmod::AgentsRequest {
                    enable: vec![id],
                    disable: Vec::new(),
                }
            } else {
                skillmod_core::skillmod::AgentsRequest {
                    enable: Vec::new(),
                    disable: vec![id],
                }
            };
            skillmod.agents(request).map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            let r = job.await;
            this.update(cx, |app, cx| {
                match r {
                    Ok(()) => {
                        app.enabled = app.skillmod.enabled_agents().unwrap_or_default();
                        let roots: Vec<Root> =
                            app.workspaces.iter().map(|w| w.root.clone()).collect();
                        for root in &roots {
                            if let Some(ws) = app.ws_mut(root) {
                                ws.last_self_write = Some(Instant::now());
                            }
                        }
                        app.reload_all(false, cx);
                        app.sync_all(cx);
                    }
                    Err(e) if app.settings_open() => {
                        // A strip at the top of the tab; the old value stays
                        // shown as the saved one (§16.1).
                        if let Some(a) = AGENTS.iter().find(|a| a.id == retry_id) {
                            app.settings.error = Some((
                                e.report().message,
                                crate::settings::SettingsRetry::Agent(a.id, enable),
                            ));
                        }
                    }
                    Err(e) => {
                        app.sheet = Some(Sheet::error(
                            "Couldn't save settings".to_owned(),
                            format!("Couldn't save settings: {}", e.report().message),
                            String::new(),
                        ));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Text size (⌘= / ⌘- / ⌘0).
    pub fn set_text_scale(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        const STEPS: [f32; 5] = crate::prefs::TEXT_SCALE_STEPS;
        let current = STEPS
            .iter()
            .position(|s| (s - self.prefs.text_scale).abs() < 0.01)
            .unwrap_or(1) as i32;
        let next = if step == 0 {
            1
        } else {
            (current + step).clamp(0, 4)
        };
        self.prefs.text_scale = STEPS[next as usize];
        window.set_rem_size(gpui::px(16.0 * self.prefs.text_scale));
        self.save_prefs();
        cx.notify();
    }

    /// Creates (or resets) a named text field.
    pub fn input(
        &mut self,
        key: &'static str,
        placeholder: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = placeholder.to_owned();
        let value = value.to_owned();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        cx.subscribe(
            &input,
            move |this: &mut Self, state, event: &InputEvent, cx| {
                let text = state.read(cx).value().to_string();
                match event {
                    InputEvent::Change if key == "version-search" => {
                        // The picker's search (§8.2) highlights from the top.
                        this.picker.query = text;
                        this.picker.highlight = 0;
                        cx.notify();
                    }
                    InputEvent::Change => {
                        if let Some(sheet) = this.sheet.as_mut() {
                            sheet.on_input(key, &text);
                        }
                        cx.notify();
                    }
                    // `⌘Enter` in a field applies the sheet (§8.3, §8.8).
                    InputEvent::PressEnter { secondary: true } => {
                        this.sheet_apply(cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        this.sheet_enter(key, cx);
                    }
                    _ => {}
                }
            },
        )
        .detach();
        self.inputs.insert(key, input.clone());
        input
    }

    /// Current text of a named field.
    pub fn input_text(&self, key: &str, cx: &App) -> String {
        self.inputs
            .get(key)
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Remembers the Add-skills scope for the current repository.
    pub fn remember_scope(&mut self, root: &Root, scope: ScopeChoice) {
        self.prefs.ws_mut(root.as_deref()).last_scope = Some(scope);
        self.save_prefs();
    }
}

/// File label for a layer.
pub fn file_label(layer: Layer) -> &'static str {
    match layer {
        Layer::Repository => "skill.mod",
        Layer::Local => "skill.local.mod",
        Layer::User => "Your skills file",
    }
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Plain-words error for an edit.
pub fn friendly_error(report: &ErrorReport, intent: &Intent) -> String {
    match (report.kind, intent) {
        (ErrorKind::InvalidRequest, Intent::Remove { name, layer })
            if report.message.contains("no skill named") =>
        {
            format!(
                "\"{name}\" isn't in {} anymore. Nothing to do.",
                file_label(*layer)
            )
        }
        (ErrorKind::Network, _) => format!(
            "{} {}",
            crate::model::short_reason(report),
            "Check your connection, then try again."
        ),
        _ => {
            let mut s = report.message.clone();
            if let Some(h) = &report.hint {
                s.push_str(&format!(" ({h})"));
            }
            s
        }
    }
}

/// Names of the skills a workspace maps from `repo` (pending names from the
/// views first, else the mapped folders' names).
pub fn skill_names_of(data: &WsData, repo: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for v in &data.views {
        for p in &v.view.pending {
            if p.skill.source.repo == repo {
                let n = p.skill.name.as_str().to_owned();
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
    }
    if names.is_empty() {
        for (_, r, dir) in &data.manifests.maps {
            if r == repo {
                let n = dir.rsplit('/').next().unwrap_or(dir).to_owned();
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
    }
    names
}

// ----------------------------------------------------------------------
// Announcements (§13.5)

impl SkillmodApp {
    /// Queues an announcement (no context needed); it is delivered on the
    /// next frame, paced by [`crate::a11y::Announcer`].
    pub fn queue_announcement(
        &mut self,
        kind: crate::a11y::AnnounceKind,
        text: impl Into<String>,
        assertive: bool,
    ) {
        self.pending_announcements.push(crate::a11y::Announcement {
            kind,
            text: text.into(),
            assertive,
        });
    }

    /// Announces `text` (polite unless `assertive`).
    pub fn say(
        &mut self,
        kind: crate::a11y::AnnounceKind,
        text: impl Into<String>,
        assertive: bool,
        cx: &mut Context<Self>,
    ) {
        self.queue_announcement(kind, text, assertive);
        self.pump_announcements(cx);
    }

    /// Hands queued announcements to the announcer and keeps it draining.
    pub fn pump_announcements(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let mut wait = None;
        for a in std::mem::take(&mut self.pending_announcements) {
            wait = self.announcer.push(a, now);
        }
        if wait.is_none() && !self.announcer.queued().is_empty() {
            wait = self.announcer.drain(now);
        }
        let Some(wait) = wait else { return };
        if self.announce_task.is_some() {
            return;
        }
        self.announce_task = Some(cx.spawn(async move |this, cx| {
            let mut wait = wait;
            loop {
                cx.background_executor().timer(wait).await;
                let next = this
                    .update(cx, |app, cx| {
                        let now = cx.background_executor().now();
                        let next = app.announcer.drain(now);
                        if next.is_none() {
                            app.announce_task = None;
                        }
                        next
                    })
                    .ok()
                    .flatten();
                match next {
                    Some(w) => wait = w,
                    None => break,
                }
            }
        }));
    }

    /// Filter results are announced 500 ms after typing stops.
    fn announce_filter_soon(&mut self, cx: &mut Context<Self>) {
        self.filter_announce_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            this.update(cx, |app, cx| {
                let n = app
                    .current_screen()
                    .map(|s| {
                        s.rows()
                            .filter(|r| r.group != GroupKind::CantInspect)
                            .count()
                    })
                    .unwrap_or(0);
                app.say(
                    crate::a11y::AnnounceKind::Filter,
                    crate::a11y::filter_results(n),
                    false,
                    cx,
                );
            })
            .ok();
        }));
    }

    /// A finished sync: `Synced {repo}.` when the user asked for it; a
    /// failure (whole or partly) is assertive. Automatic syncs that succeed
    /// aren't announced, and while offline the connectivity announcement
    /// covers unreachable sources.
    fn announce_sync(
        &mut self,
        root: &Root,
        automatic: bool,
        cancelled: bool,
        result: &Result<SyncOutcome, CoreError>,
        cx: &mut Context<Self>,
    ) {
        if cancelled {
            return;
        }
        let Some(ws) = self.ws(root) else { return };
        let name = ws.name.clone();
        let whole = match result {
            Err(e) => Some(e.report()),
            Ok(o) => o
                .repository
                .as_ref()
                .and_then(|r| r.as_ref().err().cloned())
                .or_else(|| o.user.as_ref().and_then(|r| r.as_ref().err().cloned())),
        };
        let unreachable = |e: &ErrorReport| {
            e.kind == ErrorKind::Offline || (e.kind == ErrorKind::Network && e.retryable)
        };
        if let Some(e) = whole {
            if !crate::model::is_missing_checksum(&e) && !(self.offline && unreachable(&e)) {
                let text = crate::a11y::sync_failed(&name, &crate::model::short_reason(&e));
                self.say(crate::a11y::AnnounceKind::Sync, text, true, cx);
            }
            return;
        }
        let skills: usize = self
            .failed_sources(ws)
            .iter()
            .filter(|f| !crate::model::is_missing_checksum(&f.error))
            .filter(|f| !(self.offline && f.unreachable()))
            .map(|f| f.names.len().max(1))
            .sum();
        if skills > 0 {
            let text = crate::a11y::sync_partly_failed(&name, skills);
            self.say(crate::a11y::AnnounceKind::Sync, text, true, cx);
        } else if !automatic {
            self.say(
                crate::a11y::AnnounceKind::Sync,
                crate::a11y::synced(&name),
                false,
                cx,
            );
        }
    }

    /// A lookup that finished in a sheet since the last frame is announced
    /// (`Found {n} versions.`, `Found {n} skills.`, `Comparison ready: {n}
    /// skills change.`).
    pub(crate) fn announce_sheet_lookup(&mut self) {
        use crate::sheets::{Load, SheetKind};
        let current = self.sheet.as_ref().and_then(|s| {
            let text = match &s.kind {
                SheetKind::ChangeVersion(c) => match (&c.review, &c.versions) {
                    (Load::Ready(d), _) => Some(crate::a11y::comparison_ready(d.skills.len())),
                    (_, Load::Ready(v)) => Some(crate::a11y::found_versions(v.len())),
                    _ => None,
                },
                SheetKind::AddSkills(a) => match &a.skills {
                    Load::Ready((skills, _)) => Some(crate::a11y::found_skills(skills.len())),
                    _ => match &a.versions {
                        Load::Ready(v) => Some(crate::a11y::found_versions(v.len())),
                        _ => None,
                    },
                },
                _ => None,
            }?;
            Some((s.id, text))
        });
        if current != self.last_sheet_lookup {
            if let Some((_, text)) = &current {
                self.queue_announcement(
                    crate::a11y::AnnounceKind::SheetLookup,
                    text.clone(),
                    false,
                );
            }
            self.last_sheet_lookup = current;
        }
    }

    /// An inline error that appeared in a sheet since the last frame is
    /// announced (assertive).
    pub(crate) fn announce_sheet_error(&mut self) {
        let current = self
            .sheet
            .as_ref()
            .and_then(|s| s.error.clone().map(|e| (s.id, e)));
        if current != self.last_sheet_error {
            if let Some((_, text)) = &current {
                self.queue_announcement(crate::a11y::AnnounceKind::SheetError, text.clone(), true);
            }
            self.last_sheet_error = current;
        }
    }
}
