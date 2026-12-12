//! UI preferences remembered across sessions, in
//! `<state>/app/ui.json`. These are presentation choices only (selected
//! workspace, agent, tab, last scope choice, dismissed notes, pane layout,
//! window frame); the watched repository list itself lives in core. Layout is
//! never written to a manifest, a checksum file, or settings.toml (§4.1.5).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{self, SavedLayout};
use crate::theme::Appearance;

/// The tab shown in a workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tab {
    /// Skills (home).
    #[default]
    Skills,
    /// Sources.
    Sources,
}

/// Who gets newly added skills (§8.1 footer).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeChoice {
    /// skill.local.mod.
    #[default]
    OnlyMe,
    /// skill.mod.
    Team,
    /// User layer.
    MeEverywhere,
}

/// Per-workspace preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsPrefs {
    /// Last selected agent id.
    pub agent: Option<String>,
    /// Last tab.
    #[serde(default)]
    pub tab: Tab,
    /// Last "who should get them" choice in Add skills.
    pub last_scope: Option<ScopeChoice>,
    /// Collapsed group titles.
    #[serde(default)]
    pub collapsed: BTreeSet<String>,
}

/// All preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Prefs {
    /// Selected workspace: a repository root, or `None` for Me everywhere.
    pub selected: Option<PathBuf>,
    /// Per workspace, keyed by root path or `"user"`.
    #[serde(default)]
    pub workspaces: BTreeMap<String, WsPrefs>,
    /// The welcome sheet was shown but not finished. Core creates
    /// settings.toml on first read, so its absence alone can't tell.
    #[serde(default)]
    pub welcome_pending: bool,
    /// First-add note dismissed.
    #[serde(default)]
    pub first_add_note_dismissed: bool,
    /// A repository has been added before (first-add note shown once).
    #[serde(default)]
    pub has_added_repository: bool,
    /// Me everywhere explanation dismissed.
    #[serde(default)]
    pub user_note_dismissed: bool,
    /// Agents whose "facts unverified" banner was dismissed.
    #[serde(default)]
    pub dismissed_fact_banners: BTreeSet<String>,
    /// Appearance.
    #[serde(default)]
    pub appearance: Appearance,
    /// Text scale (0.85–1.5).
    #[serde(default = "one")]
    pub text_scale: f32,
    /// Sidebar order (roots), for drag-to-reorder.
    #[serde(default)]
    pub order: Vec<PathBuf>,
    /// Inspector width from before the layout was saved as a whole; read
    /// once into [`Prefs::layout`] and no longer written.
    #[serde(default, skip_serializing)]
    pub inspector_width: Option<f32>,
    /// Pane layout, one for the whole app (§4.1.5). Unreadable values fall
    /// back to the defaults; out-of-range values are clamped.
    #[serde(default, deserialize_with = "layout::deserialize_lenient")]
    pub layout: SavedLayout,
    /// The main window's frame (x, y, width, height), restored on launch
    /// clamped to the screen it opens on.
    #[serde(default)]
    pub window: Option<[f32; 4]>,
    /// The inspector's Technical details section is open.
    #[serde(default)]
    pub technical_open: bool,
    /// The Settings window's last position (x, y); it reopens there,
    /// clamped to a visible screen (§16.1).
    #[serde(default)]
    pub settings_origin: Option<[f32; 2]>,
    /// The Settings window's last tab.
    #[serde(default)]
    pub settings_tab: crate::settings::SettingsTab,
}

fn one() -> f32 {
    1.0
}

/// The text sizes (§12.2: 85, 100, 115, 130, 150%).
pub const TEXT_SCALE_STEPS: [f32; 5] = [0.85, 1.0, 1.15, 1.3, 1.5];

/// The step nearest to `scale` (100% for a value that isn't a number), so a
/// hand-edited or damaged ui.json can't make text invisible or huge.
pub fn snap_text_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return 1.0;
    }
    TEXT_SCALE_STEPS
        .into_iter()
        .min_by(|a, b| (a - scale).abs().total_cmp(&(b - scale).abs()))
        .unwrap_or(1.0)
}

/// Key for a workspace's preferences.
pub fn ws_key(root: Option<&Path>) -> String {
    match root {
        Some(root) => root.display().to_string(),
        None => "user".to_owned(),
    }
}

impl Prefs {
    /// The prefs file.
    pub fn path(state_dir: &Path) -> PathBuf {
        state_dir.join("app").join("ui.json")
    }

    /// Loads, or defaults.
    pub fn load(state_dir: &Path) -> Self {
        let bytes = std::fs::read(Self::path(state_dir)).ok();
        let mut prefs = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice::<Prefs>(b).ok())
            .unwrap_or(Prefs {
                text_scale: 1.0,
                ..Prefs::default()
            });
        // A file from before the layout was saved as a whole keeps its
        // inspector width.
        let has_layout = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
            .is_some_and(|v| v.get("layout").is_some());
        if !has_layout && let Some(w) = prefs.inspector_width {
            prefs.layout.inspector_width = w;
        }
        prefs.inspector_width = None;
        prefs.layout = prefs.layout.sanitized();
        prefs.text_scale = snap_text_scale(prefs.text_scale);
        prefs
    }

    /// Saves (best effort; UI preferences are not critical).
    pub fn save(&self, state_dir: &Path) {
        let path = Self::path(state_dir);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    /// Mutable per-workspace prefs.
    pub fn ws_mut(&mut self, root: Option<&Path>) -> &mut WsPrefs {
        self.workspaces.entry(ws_key(root)).or_default()
    }

    /// Per-workspace prefs.
    pub fn ws(&self, root: Option<&Path>) -> WsPrefs {
        self.workspaces
            .get(&ws_key(root))
            .cloned()
            .unwrap_or_default()
    }
}
