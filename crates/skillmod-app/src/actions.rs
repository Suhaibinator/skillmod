//! Actions, key bindings (§13.1), and the menu bar.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};

/// Key context of the main window.
pub const CONTEXT: &str = "Skillmod";

/// Key context of the command palette.
pub const PALETTE: &str = "Palette";

/// Plain-key bindings: the main window with no text field focused.
const LIST_CONTEXT: &str = "Skillmod && !Input";

/// The palette's text field.
const PALETTE_INPUT_CONTEXT: &str = "Palette > Input";

/// Key context of a focused pane divider (§4.1.4).
pub const DIVIDER: &str = "Divider";

actions!(
    skillmod,
    [
        CommandPalette,
        AddRepository,
        AddSkills,
        SyncNow,
        SyncAll,
        CheckForUpdates,
        VerifySkills,
        FocusFilter,
        ToggleInspector,
        Agent1,
        Agent2,
        Agent3,
        Agent4,
        Agent5,
        Agent6,
        Agent7,
        Agent8,
        Agent9,
        SkillsTab,
        SourcesTab,
        PreviousWorkspace,
        NextWorkspace,
        GoToMeEverywhere,
        ToggleSidebar,
        Undo,
        Redo,
        CancelOperation,
        OpenSettings,
        TextLarger,
        TextSmaller,
        TextDefault,
        SelectPrevious,
        SelectNext,
        CollapseGroup,
        ExpandGroup,
        OpenSkillMd,
        ToggleInspectorFocus,
        RemoveSelected,
        Dismiss,
        ShowActivity,
        PalettePrevious,
        PaletteNext,
        ResetLayout,
        DividerLeft,
        DividerRight,
        DividerUp,
        DividerDown,
        DividerLeftLarge,
        DividerRightLarge,
        DividerUpLarge,
        DividerDownLarge,
        DividerHome,
        DividerEnd,
        DividerReset,
        TogglePreview,
        /// `⌘Enter`: the open sheet's primary button (§8.3, §8.8).
        ApplySheet,
        ToggleGitHooks,
        CloseSettings,
        SettingsTab1,
        SettingsTab2,
        SettingsTab3,
        SettingsTab4,
        SettingsNextTab,
        SettingsPreviousTab,
        Quit,
    ]
);

/// Key context of the Settings window (§16.1).
pub const SETTINGS: &str = "Settings";

/// Key context of the Settings window's tab bar.
pub const SETTINGS_TABS: &str = "SettingsTabs";

/// Binds §13.1. `cmd` is Ctrl on Linux and Windows.
pub fn bind_keys(cx: &mut App) {
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let c = Some(CONTEXT);
    let list = Some(LIST_CONTEXT);
    let palette = Some(PALETTE_INPUT_CONTEXT);
    let divider = Some(DIVIDER);
    cx.bind_keys([
        KeyBinding::new(&format!("{m}-k"), CommandPalette, c),
        KeyBinding::new(&format!("{m}-o"), AddRepository, c),
        KeyBinding::new(&format!("{m}-n"), AddSkills, c),
        KeyBinding::new(&format!("{m}-r"), SyncNow, c),
        KeyBinding::new(&format!("shift-{m}-r"), SyncAll, c),
        KeyBinding::new(&format!("{m}-u"), CheckForUpdates, c),
        KeyBinding::new(&format!("shift-{m}-v"), VerifySkills, c),
        KeyBinding::new(&format!("{m}-f"), FocusFilter, c),
        KeyBinding::new(&format!("{m}-i"), ToggleInspector, c),
        KeyBinding::new(&format!("{m}-1"), Agent1, c),
        KeyBinding::new(&format!("{m}-2"), Agent2, c),
        KeyBinding::new(&format!("{m}-3"), Agent3, c),
        KeyBinding::new(&format!("{m}-4"), Agent4, c),
        KeyBinding::new(&format!("{m}-5"), Agent5, c),
        KeyBinding::new(&format!("{m}-6"), Agent6, c),
        KeyBinding::new(&format!("{m}-7"), Agent7, c),
        KeyBinding::new(&format!("{m}-8"), Agent8, c),
        KeyBinding::new(&format!("{m}-9"), Agent9, c),
        KeyBinding::new(&format!("alt-{m}-1"), SkillsTab, c),
        KeyBinding::new(&format!("alt-{m}-2"), SourcesTab, c),
        KeyBinding::new(&format!("alt-{m}-up"), PreviousWorkspace, c),
        KeyBinding::new(&format!("alt-{m}-down"), NextWorkspace, c),
        KeyBinding::new(&format!("shift-{m}-m"), GoToMeEverywhere, c),
        KeyBinding::new(&format!("ctrl-{m}-s"), ToggleSidebar, c),
        KeyBinding::new(&format!("{m}-z"), Undo, c),
        KeyBinding::new(&format!("shift-{m}-z"), Redo, c),
        KeyBinding::new(&format!("{m}-."), CancelOperation, c),
        KeyBinding::new(&format!("{m}-,"), OpenSettings, c),
        KeyBinding::new(&format!("{m}-="), TextLarger, c),
        KeyBinding::new(&format!("{m}--"), TextSmaller, c),
        KeyBinding::new(&format!("{m}-0"), TextDefault, c),
        // Plain keys act on the list only while no text field has focus:
        // a text field anywhere in the focus path keeps its own typing,
        // arrows, Return and Space (UX spec §13.1).
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("left", CollapseGroup, list),
        KeyBinding::new("right", ExpandGroup, list),
        KeyBinding::new("enter", OpenSkillMd, list),
        KeyBinding::new("space", ToggleInspectorFocus, list),
        KeyBinding::new(&format!("{m}-backspace"), RemoveSelected, list),
        // The palette's field moves the palette selection.
        KeyBinding::new("up", PalettePrevious, palette),
        KeyBinding::new("down", PaletteNext, palette),
        // A focused divider takes the arrows, Home/End, and Enter (§4.1.4);
        // its context is deeper than the list's, so these win.
        KeyBinding::new("left", DividerLeft, divider),
        KeyBinding::new("right", DividerRight, divider),
        KeyBinding::new("up", DividerUp, divider),
        KeyBinding::new("down", DividerDown, divider),
        KeyBinding::new("shift-left", DividerLeftLarge, divider),
        KeyBinding::new("shift-right", DividerRightLarge, divider),
        KeyBinding::new("shift-up", DividerUpLarge, divider),
        KeyBinding::new("shift-down", DividerDownLarge, divider),
        KeyBinding::new("home", DividerHome, divider),
        KeyBinding::new("end", DividerEnd, divider),
        KeyBinding::new("enter", DividerReset, divider),
        KeyBinding::new("escape", Dismiss, c),
        KeyBinding::new(&format!("alt-{m}-p"), TogglePreview, c),
        KeyBinding::new(&format!("{m}-enter"), ApplySheet, c),
        KeyBinding::new(&format!("{m}-q"), Quit, None),
    ]);
    // The Settings window (§13.1 "Which window the shortcuts act on"):
    // its own keys, plus the app-wide ones. Workspace shortcuts aren't
    // bound here, so they do nothing while Settings is the key window.
    let s = Some(SETTINGS);
    cx.bind_keys([
        KeyBinding::new(&format!("{m}-w"), CloseSettings, s),
        KeyBinding::new(&format!("{m}-1"), SettingsTab1, s),
        KeyBinding::new(&format!("{m}-2"), SettingsTab2, s),
        KeyBinding::new(&format!("{m}-3"), SettingsTab3, s),
        KeyBinding::new(&format!("{m}-4"), SettingsTab4, s),
        KeyBinding::new("ctrl-tab", SettingsNextTab, s),
        KeyBinding::new("ctrl-shift-tab", SettingsPreviousTab, s),
        KeyBinding::new("escape", Dismiss, s),
        KeyBinding::new(&format!("{m}-,"), OpenSettings, s),
        KeyBinding::new(&format!("{m}-o"), AddRepository, s),
        KeyBinding::new(&format!("shift-{m}-r"), SyncAll, s),
        KeyBinding::new(&format!("{m}-k"), CommandPalette, s),
        KeyBinding::new("left", SettingsPreviousTab, Some(SETTINGS_TABS)),
        KeyBinding::new("right", SettingsNextTab, Some(SETTINGS_TABS)),
    ]);
}

/// What the menu bar's changing titles depend on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuState {
    /// Label of the edit Undo would undo.
    pub undo: Option<String>,
    /// Label of the edit Redo would redo.
    pub redo: Option<String>,
    /// The sidebar is shown (View ▸ Hide Sidebar) or not (Show Sidebar).
    pub sidebar_shown: bool,
    /// The inspector is shown (View ▸ Hide Inspector) or not.
    pub inspector_shown: bool,
    /// The inspector is an open slide-over (View ▸ Close Inspector,
    /// decision 21).
    pub slide_over_open: bool,
    /// The selected workspace is previewing as a teammate (View ▸ Stop
    /// Preview).
    pub previewing: bool,
    /// The current repository's Git hooks state (`None`: not a
    /// repository, or not known yet).
    pub hooks: Option<skillmod_core::ops::hooks::HooksState>,
}

impl Default for MenuState {
    fn default() -> Self {
        MenuState {
            undo: None,
            redo: None,
            sidebar_shown: true,
            inspector_shown: true,
            slide_over_open: false,
            previewing: false,
            hooks: None,
        }
    }
}

/// View menu and palette title of the sidebar toggle.
pub fn sidebar_toggle_title(shown: bool) -> &'static str {
    if shown {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    }
}

/// View menu and palette title of the inspector toggle.
pub fn inspector_toggle_title(shown: bool) -> &'static str {
    if shown {
        "Hide Inspector"
    } else {
        "Show Inspector"
    }
}

/// The menu bar (File, Edit, View, Repository, Skill, Window, Help).
pub fn menus() -> Vec<Menu> {
    menus_with(&MenuState::default())
}

/// The menu bar with Edit ▸ Undo / Redo naming the edit (F17) and View
/// naming what the pane toggles will do (§4.1.4).
pub fn menus_with(state: &MenuState) -> Vec<Menu> {
    let undo_title = state
        .undo
        .as_ref()
        .map(|l| format!("Undo {l}"))
        .unwrap_or_else(|| "Undo".to_owned());
    let redo_title = state
        .redo
        .as_ref()
        .map(|l| format!("Redo {l}"))
        .unwrap_or_else(|| "Redo".to_owned());
    vec![
        Menu {
            name: "Skillmod".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Skillmod", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("Add Repository…", AddRepository),
                MenuItem::action("Add Skills…", AddSkills),
            ],
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action(undo_title, Undo),
                MenuItem::action(redo_title, Redo),
                MenuItem::separator(),
                MenuItem::action("Filter Skills", FocusFilter),
                MenuItem::action("Command Palette", CommandPalette),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Skills", SkillsTab),
                MenuItem::action("Sources", SourcesTab),
                MenuItem::separator(),
                MenuItem::action(sidebar_toggle_title(state.sidebar_shown), ToggleSidebar),
                MenuItem::action(
                    if state.slide_over_open {
                        "Close Inspector"
                    } else {
                        inspector_toggle_title(state.inspector_shown)
                    },
                    ToggleInspector,
                ),
                MenuItem::action("Reset Layout", ResetLayout),
                MenuItem::separator(),
                MenuItem::action(
                    if state.previewing {
                        "Stop Preview"
                    } else {
                        "Preview as a Teammate"
                    },
                    TogglePreview,
                ),
                MenuItem::separator(),
                MenuItem::action("Larger Text", TextLarger),
                MenuItem::action("Smaller Text", TextSmaller),
                MenuItem::action("Default Text Size", TextDefault),
            ],
        },
        Menu {
            name: "Repository".into(),
            items: vec![
                MenuItem::action("Sync Now", SyncNow),
                MenuItem::action("Sync All", SyncAll),
                MenuItem::action("Check for Updates", CheckForUpdates),
                MenuItem::action("Verify Skills", VerifySkills),
                MenuItem::separator(),
                // GPUI 0.2.2 menu items can't show a check mark, so the
                // title says what choosing it does.
                MenuItem::action(crate::hooks::toggle_title(state.hooks), ToggleGitHooks),
                MenuItem::separator(),
                MenuItem::action("Cancel Running Operation", CancelOperation),
                MenuItem::action("Activity", ShowActivity),
            ],
        },
        Menu {
            name: "Skill".into(),
            items: vec![
                MenuItem::action("Open SKILL.md", OpenSkillMd),
                MenuItem::action("Remove Selected Skill…", RemoveSelected),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Previous Workspace", PreviousWorkspace),
                MenuItem::action("Next Workspace", NextWorkspace),
                MenuItem::action("Go to Me Everywhere", GoToMeEverywhere),
            ],
        },
        Menu {
            name: "Help".into(),
            items: vec![MenuItem::action("Command Palette", CommandPalette)],
        },
    ]
}
