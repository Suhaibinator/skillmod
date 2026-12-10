//! The Settings window (spec §16, decision 28).
//!
//! Settings is its own OS window, not a sheet or an overlay: the main window
//! stays usable while it is open. There is only ever one; every way in
//! (`⌘,`, the app menu, the palette, and the deep links) brings it forward
//! and switches to the requested tab. It is 680 × 560, not resizable, and
//! has a close button only. Its position and last tab are remembered in the
//! app's user state (`ui.json`), next to the main window frame.
//!
//! The window's root view, [`SettingsWindow`], holds no state of its own: it
//! renders from [`SkillmodApp`] (the same entity the main window shows), so
//! both windows always agree, and every control acts on the app.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, prelude::FluentBuilder, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{Disableable, Sizable};
use serde::{Deserialize, Serialize};
use skillmod_core::project::agents::{AGENTS, AgentFact, DirBase};

use crate::a11y::CheckState;
use crate::actions::{
    CloseSettings, CommandPalette, Dismiss, OpenSettings, SettingsNextTab, SettingsPreviousTab,
    SettingsTab1, SettingsTab2, SettingsTab3, SettingsTab4, SyncAll,
};
use crate::app::SkillmodApp;
use crate::format;
use crate::hooks::hooks_view;
use crate::model::{Tone, provenance, rule_sentence, rule_tooltip};
use crate::sheets::{ConfirmAction, Load, Sheet, SheetKind, human_bytes, placement_dirs};
use crate::theme::{Appearance, MONO, Tokens};
use crate::ui::icon;

/// The window's fixed size (§16.1).
pub const SETTINGS_SIZE: (f32, f32) = (680., 560.);

/// The window's title.
pub const SETTINGS_TITLE: &str = "Settings";

/// Settings tabs (§16.1), in tab-bar order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsTab {
    /// Agents.
    #[default]
    Agents,
    /// Repositories.
    Repositories,
    /// Storage.
    Storage,
    /// Appearance.
    Appearance,
}

impl SettingsTab {
    /// Tab-bar order.
    pub const ALL: [SettingsTab; 4] = [
        SettingsTab::Agents,
        SettingsTab::Repositories,
        SettingsTab::Storage,
        SettingsTab::Appearance,
    ];

    /// Tab title.
    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Agents => "Agents",
            SettingsTab::Repositories => "Repositories",
            SettingsTab::Storage => "Storage",
            SettingsTab::Appearance => "Appearance",
        }
    }

    /// Position in the tab bar.
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    /// The tab `delta` steps away, wrapping (`⌃Tab`, arrows).
    pub fn step(self, delta: i32) -> SettingsTab {
        let n = Self::ALL.len() as i32;
        Self::ALL[((self.index() as i32 + delta).rem_euclid(n)) as usize]
    }
}

/// What `Try Again` on the error strip retries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsRetry {
    /// Enabling or disabling an agent.
    Agent(&'static str, bool),
}

/// The Settings window's state (kept on the app so both windows agree).
pub struct SettingsState {
    /// The open window.
    pub window: Option<WindowHandle<gpui_component::Root>>,
    /// A window is being opened (between the request and the deferred open).
    pub opening: bool,
    /// How many Settings windows were ever opened (tests: never a second
    /// one while one is open).
    pub opened: u32,
    /// The shown tab.
    pub tab: SettingsTab,
    /// Repositories: the row to select and scroll to.
    pub focus_repo: Option<PathBuf>,
    /// Agents: the agent whose facts panel is open.
    pub facts_open: Option<&'static str>,
    /// Storage: the dry run of `Clean Up Downloads…` (count, bytes).
    pub gc: Load<(usize, u64)>,
    /// Storage: size of the download cache.
    pub cache_size: Load<u64>,
    /// A confirmation attached to the Settings window.
    pub sheet: Option<Sheet>,
    /// `Couldn't save settings: {reason}` and what Try Again retries.
    pub error: Option<(String, SettingsRetry)>,
    /// `settings.toml` changed outside Skillmod while the window was open.
    pub external_change: bool,
    /// Scroll position of the tab content.
    pub scroll: ScrollHandle,
}

impl Default for SettingsState {
    fn default() -> Self {
        SettingsState {
            window: None,
            opening: false,
            opened: 0,
            tab: SettingsTab::Agents,
            focus_repo: None,
            facts_open: None,
            gc: Load::Idle,
            cache_size: Load::Idle,
            sheet: None,
            error: None,
            external_change: false,
            scroll: ScrollHandle::new(),
        }
    }
}

/// Window options for Settings: 680 × 560, fixed, close button only. The
/// first time it is centered over the main window; after that it opens at
/// its last position, clamped to a visible screen.
pub fn window_options(
    saved_origin: Option<[f32; 2]>,
    main: Option<[f32; 4]>,
    displays: &[[f32; 4]],
) -> WindowOptions {
    let (w, h) = SETTINGS_SIZE;
    let [x, y] = settings_origin(saved_origin, main, displays);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x), px(y)),
            size(px(w), px(h)),
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(SETTINGS_TITLE.into()),
            ..Default::default()
        }),
        is_resizable: false,
        is_minimizable: false,
        window_min_size: Some(size(px(w), px(h))),
        focus: true,
        show: true,
        ..Default::default()
    }
}

/// Where the Settings window opens (pure, unit-tested): the saved origin
/// clamped to the display it is on (or the first display), else centered
/// over the main window, else centered on the first display.
pub fn settings_origin(
    saved: Option<[f32; 2]>,
    main: Option<[f32; 4]>,
    displays: &[[f32; 4]],
) -> [f32; 2] {
    let (w, h) = SETTINGS_SIZE;
    let primary = displays.first().copied().unwrap_or([0., 0., 1440., 900.]);
    if let Some([x, y]) = saved {
        let on = displays
            .iter()
            .find(|d| {
                x + 1. >= d[0] && x + 1. < d[0] + d[2] && y + 1. >= d[1] && y + 1. < d[1] + d[3]
            })
            .copied()
            .unwrap_or(primary);
        let [dx, dy, dw, dh] = on;
        return [
            x.clamp(dx, (dx + dw - w).max(dx)),
            y.clamp(dy, (dy + dh - h).max(dy)),
        ];
    }
    if let Some([mx, my, mw, mh]) = main {
        return [mx + (mw - w) / 2., my + (mh - h) / 3.];
    }
    [
        primary[0] + (primary[2] - w) / 2.,
        primary[1] + (primary[3] - h) / 2.,
    ]
}

/// The Settings window's root view. It renders from the app.
pub struct SettingsWindow {
    app: WeakEntity<SkillmodApp>,
    /// Root focus (the window's key context lives here).
    pub focus: FocusHandle,
    /// The tab bar: one `Tab` stop, arrows move between tabs (§16.1).
    pub tabs_focus: FocusHandle,
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsWindow {
    fn new(app: WeakEntity<SkillmodApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Its position is remembered as soon as it moves.
        cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            let o = window.bounds().origin;
            this.app
                .update(cx, |app, _| {
                    app.prefs.settings_origin = Some([f32::from(o.x), f32::from(o.y)]);
                    app.save_prefs();
                })
                .ok();
        })
        .detach();
        // Closing drops this view: the app forgets the window.
        cx.on_release(|this: &mut Self, cx| {
            this.app
                .update(cx, |app, cx| {
                    app.settings.window = None;
                    app.settings.sheet = None;
                    app.save_prefs();
                    cx.notify();
                })
                .ok();
        })
        .detach();
        SettingsWindow {
            app,
            focus: cx.focus_handle(),
            tabs_focus: cx.focus_handle(),
        }
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        // Keys stay with the window when nothing inside it holds focus.
        if !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus);
        }
        let focus = self.focus.clone();
        let tabs = self.tabs_focus.clone();
        app.update(cx, |app, cx| {
            app.render_settings_window(&focus, &tabs, window, cx)
        })
    }
}

impl SkillmodApp {
    /// The Settings window is open.
    pub fn settings_open(&self) -> bool {
        self.settings.window.is_some() || self.settings.opening
    }

    /// Opens the Settings window on `tab`, or brings the open one forward
    /// and switches to `tab` (§16.1 "One instance").
    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if tab != self.settings.tab {
            self.settings.scroll = ScrollHandle::new();
        }
        self.settings.tab = tab;
        self.prefs.settings_tab = tab;
        self.save_prefs();
        self.settings_tab_shown(cx);
        if let Some(handle) = self.settings.window {
            // Deferred: this may run inside the Settings window's own update.
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            });
            cx.notify();
            return;
        }
        if self.settings.opening {
            return;
        }
        self.settings.opening = true;
        let this = cx.entity().downgrade();
        let saved = self.prefs.settings_origin;
        let main = self.prefs.window;
        // Deferred: opening draws the window at once, and its view renders
        // from this app, which is being updated right now.
        cx.defer(move |cx| {
            let displays: Vec<[f32; 4]> = cx
                .displays()
                .iter()
                .map(|d| {
                    let b = d.bounds();
                    [
                        f32::from(b.origin.x),
                        f32::from(b.origin.y),
                        f32::from(b.size.width),
                        f32::from(b.size.height),
                    ]
                })
                .collect();
            let options = window_options(saved, main, &displays);
            let weak = this.clone();
            let handle = cx.open_window(options, move |window, cx| {
                let view = cx.new(|cx| SettingsWindow::new(weak, window, cx));
                let focus = view.read(cx).focus.clone();
                window.focus(&focus);
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            });
            this.update(cx, |app, cx| {
                app.settings.opening = false;
                if let Ok(handle) = handle {
                    app.settings.window = Some(handle);
                    app.settings.opened += 1;
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// `Repository Settings…`: Repositories, with the row selected and
    /// scrolled into view.
    pub fn open_repository_settings(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.settings.focus_repo = Some(root.clone());
        self.open_settings(SettingsTab::Repositories, cx);
        if let Some(i) = self
            .workspaces
            .iter()
            .skip(1)
            .position(|w| w.root.as_deref() == Some(root.as_path()))
        {
            // The tab content's children: the hooks intro line, then one
            // block per repository.
            self.settings.scroll.scroll_to_item(i + 1);
        }
    }

    /// The agent-facts banner's `Details`: Agents with that agent's facts.
    pub fn open_agent_facts(&mut self, agent: &'static str, cx: &mut Context<Self>) {
        self.settings.facts_open = Some(agent);
        self.open_settings(SettingsTab::Agents, cx);
    }

    /// `Clean Up Downloads…`: Storage, with the dry run started.
    pub fn open_storage_cleanup(&mut self, cx: &mut Context<Self>) {
        self.open_settings(SettingsTab::Storage, cx);
        self.settings_gc_dry_run(cx);
    }

    /// Closes the Settings window (`⌘W`, the close button).
    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings.window.take() {
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            });
        }
        self.settings.sheet = None;
        self.save_prefs();
        cx.notify();
    }

    /// Work a tab needs when it is shown (hooks status, cache size).
    fn settings_tab_shown(&mut self, cx: &mut Context<Self>) {
        match self.settings.tab {
            SettingsTab::Repositories => {
                let roots: Vec<PathBuf> = self
                    .workspaces
                    .iter()
                    .filter_map(|w| w.root.clone())
                    .collect();
                for root in roots {
                    if !self.hooks.get(&root).is_some_and(|h| h.busy.is_some()) {
                        self.load_hooks(&root, cx);
                    }
                }
            }
            SettingsTab::Storage if !self.settings.cache_size.busy() => {
                let cache = self.skillmod.dirs().cache.clone();
                self.settings.cache_size = Load::Busy(String::new());
                self.spawned += 1;
                let job = cx.background_spawn(async move { dir_size(&cache) });
                cx.spawn(async move |this, cx| {
                    let n = job.await;
                    this.update(cx, |app, cx| {
                        app.settings.cache_size = Load::Ready(n);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Switches the Settings tab (tab bar, `⌘1`…`⌘4`, `⌃Tab`).
    pub fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if tab != self.settings.tab {
            self.settings.scroll = ScrollHandle::new();
        }
        self.settings.tab = tab;
        self.prefs.settings_tab = tab;
        self.save_prefs();
        self.settings_tab_shown(cx);
        cx.notify();
    }

    /// Starts the dry run of `Clean Up Downloads…` (Storage, inline).
    pub fn settings_gc_dry_run(&mut self, cx: &mut Context<Self>) {
        let skillmod = self.skillmod.clone();
        self.settings.gc = Load::Busy("Looking for unused downloads…".to_owned());
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            skillmod
                .cache_gc(
                    skillmod_core::skillmod::GcRequest { delete: false },
                    &skillmod_core::Task::new(),
                )
                .map(|r| (r.candidates.len(), r.bytes))
                .map_err(|e| e.report().message)
        });
        cx.spawn(async move |this, cx| {
            let r = job.await;
            this.update(cx, |app, cx| {
                app.settings.gc = match r {
                    Ok(v) => Load::Ready(v),
                    Err(e) => Load::Failed(e),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens a confirmation as a sheet attached to the Settings window.
    pub fn settings_confirm(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        self.settings.sheet = Some(sheet);
        cx.notify();
    }

    /// The Settings sheet's primary button.
    pub fn run_settings_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.settings.sheet.take() else {
            return;
        };
        let SheetKind::Confirm { action, .. } = sheet.kind else {
            return;
        };
        match action {
            ConfirmAction::StopWatching(path) => self.stop_watching(&path, cx),
            ConfirmAction::AgentToggle(id, enable) => self.set_agent_enabled(id, enable, cx),
            ConfirmAction::CleanDownloads => {
                self.settings.gc = Load::Idle;
                self.clean_downloads(true, cx);
            }
            ConfirmAction::Intent(root, intent) => self.run_intent(&root, intent, cx),
        }
        cx.notify();
    }

    /// The whole Settings window.
    pub fn render_settings_window(
        &mut self,
        focus: &FocusHandle,
        tabs_focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = Tokens::current(cx);
        // Follows the text size like the main window; its size stays fixed.
        window.set_rem_size(px(16.0 * self.prefs.text_scale));
        let tab = self.settings.tab;
        let tabs_focused = tabs_focus.is_focused(window);
        let mut bar = div()
            .id("settings-tabs")
            .debug_selector(|| "settings-tabs".to_owned())
            .key_context("SettingsTabs")
            .track_focus(tabs_focus)
            .tab_index(0)
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .h(px(44.))
            .flex_none()
            .border_b_1()
            .border_color(t.border)
            .bg(t.bg_sidebar);
        for (i, which) in SettingsTab::ALL.into_iter().enumerate() {
            let active = tab == which;
            let selector = format!("settings-tab-{}", which.label());
            bar = bar.child(
                div()
                    .id(("settings-tab", i))
                    .debug_selector(move || selector.clone())
                    .px_3()
                    .py_1()
                    .rounded(px(6.))
                    .text_sm()
                    .cursor_pointer()
                    .border_2()
                    .border_color(if active && tabs_focused {
                        t.focus
                    } else {
                        gpui::transparent_black()
                    })
                    .when(active, |d| d.bg(t.bg_selected).text_color(t.text))
                    .when(!active, |d| {
                        d.text_color(t.text_secondary).hover(|s| s.bg(t.bg_hover))
                    })
                    .tooltip(tip(format!("{} (⌘{})", which.label(), i + 1)))
                    .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                        app.set_settings_tab(which, cx)
                    }))
                    .child(which.label()),
            );
        }

        let mut body = div()
            .id("settings-body")
            .debug_selector(|| "settings-body".to_owned())
            .track_scroll(&self.settings.scroll)
            .flex()
            .flex_col()
            .gap_2()
            .p_5()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        // Strips at the top of the tab (§16.1).
        if let Some((reason, retry)) = self.settings.error.clone() {
            body = body.child(
                div()
                    .debug_selector(|| "settings-error".to_owned())
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(px(6.))
                    .bg(t.tone_bg(Tone::Danger))
                    .text_sm()
                    .text_color(t.text)
                    .child(icon("circle-x", px(14.), t.danger))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(format!("Couldn't save settings: {reason}")),
                    )
                    .child(
                        Button::new("settings-retry")
                            .label("Try Again")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.settings.error = None;
                                match retry.clone() {
                                    SettingsRetry::Agent(id, enable) => {
                                        app.set_agent_enabled(id, enable, cx)
                                    }
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        match tab {
            SettingsTab::Agents => body = self.settings_agents(body, &t, cx),
            SettingsTab::Repositories => body = self.settings_repositories(body, &t, cx),
            SettingsTab::Storage => body = self.settings_storage(body, &t, cx),
            SettingsTab::Appearance => body = self.settings_appearance(body, &t, cx),
        }

        let mut root = div()
            .id("settings-root")
            .debug_selector(|| "settings-root".to_owned())
            .key_context("Settings")
            .track_focus(focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(t.bg_window)
            .text_color(t.text)
            .font_family(".SystemUIFont")
            .on_action(cx.listener(|app, _: &CloseSettings, _, cx| app.close_settings(cx)))
            .on_action(cx.listener(|app, _: &Dismiss, _, cx| {
                // `Esc` closes only a sheet inside Settings; Settings has no
                // Cancel (§16.1).
                if app.settings.sheet.take().is_some() {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|app, _: &OpenSettings, _, cx| {
                let tab = app.settings.tab;
                app.open_settings(tab, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsTab1, _, cx| {
                app.set_settings_tab(SettingsTab::Agents, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsTab2, _, cx| {
                app.set_settings_tab(SettingsTab::Repositories, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsTab3, _, cx| {
                app.set_settings_tab(SettingsTab::Storage, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsTab4, _, cx| {
                app.set_settings_tab(SettingsTab::Appearance, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsNextTab, _, cx| {
                let next = app.settings.tab.step(1);
                app.set_settings_tab(next, cx)
            }))
            .on_action(cx.listener(|app, _: &SettingsPreviousTab, _, cx| {
                let next = app.settings.tab.step(-1);
                app.set_settings_tab(next, cx)
            }))
            // App-wide shortcuts work from Settings too (§13.1).
            .on_action(cx.listener(|app, _: &SyncAll, _, cx| app.sync_all(cx)))
            .on_action(
                cx.listener(|app, _: &crate::actions::AddRepository, _, cx| {
                    app.with_main_window(cx, |app, window, cx| {
                        app.prompt_add_repository(window, cx)
                    })
                }),
            )
            .on_action(cx.listener(|app, _: &CommandPalette, _, cx| {
                app.with_main_window(cx, |app, window, cx| app.open_palette(window, cx))
            }))
            .child(bar)
            .child(body);
        if let Some(sheet) = &self.settings.sheet {
            root = root.child(self.render_settings_sheet(sheet, &t, cx));
        }
        root.into_any_element()
    }

    /// Runs `f` with the main window, brought to the front (`⌘K` and `⌘O`
    /// from Settings).
    pub fn with_main_window(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut SkillmodApp, &mut Window, &mut Context<SkillmodApp>) + 'static,
    ) {
        let Some(main) = self.main_window else { return };
        let this = cx.entity();
        cx.defer(move |cx| {
            main.update(cx, |_, window, cx| {
                window.activate_window();
                this.update(cx, |app, cx| f(app, window, cx));
            })
            .ok();
        });
    }

    fn render_settings_sheet(
        &self,
        sheet: &Sheet,
        t: &Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let SheetKind::Confirm {
            title,
            body,
            primary,
            destructive,
            ..
        } = &sheet.kind
        else {
            return div().into_any_element();
        };
        let mut card = div()
            .id("settings-sheet")
            .debug_selector(|| "settings-sheet".to_owned())
            .w(px(440.))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(px(10.))
            .bg(t.bg_raised)
            .border_1()
            .border_color(t.border)
            .shadow_lg()
            .occlude()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child(title.clone()),
            );
        for b in body {
            card = card.child(div().text_sm().text_color(t.text).child(b.clone()));
        }
        card = card.child(
            div()
                .mt_2()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("settings-sheet-cancel")
                        .label("Cancel")
                        .small()
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.settings.sheet = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("settings-sheet-primary")
                        .label(primary.clone())
                        .small()
                        .when(*destructive, |b| b.danger())
                        .when(!*destructive, |b| b.primary())
                        .on_click(cx.listener(|app, _, _, cx| app.run_settings_confirm(cx))),
                ),
        );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(44.))
            .bg(gpui::hsla(0., 0., 0., 0.2))
            .child(card)
            .into_any_element()
    }

    fn settings_agents(
        &self,
        mut body: gpui::Stateful<gpui::Div>,
        t: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        if self.settings.external_change {
            body = body.child(
                div()
                    .debug_selector(|| "settings-external".to_owned())
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(px(6.))
                    .bg(t.tone_bg(Tone::Info))
                    .text_sm()
                    .text_color(t.text)
                    .child(icon("info", px(14.), t.tone(Tone::Info)))
                    .child("Agent settings changed outside Skillmod. This shows the new settings."),
            );
        }
        body = body.child(
            div()
                .text_sm()
                .text_color(t.text)
                .child("Choose which agents Skillmod places skills for."),
        );
        for (i, a) in AGENTS.iter().enumerate() {
            let enabled = self.enabled.iter().any(|e| e.id == a.id);
            let reads: Vec<String> = a
                .dirs(DirBase::Project)
                .iter()
                .map(|d| d.path.to_owned())
                .chain(
                    a.dirs(DirBase::Home)
                        .iter()
                        .map(|d| format!("~/{}", d.path)),
                )
                .collect();
            let full = format!("reads {}", reads.join(", "));
            let id = a.id;
            let open = self.settings.facts_open == Some(id);
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().w(px(170.)).flex_none().child(
                            Checkbox::new(("settings-agent", i))
                                .label(a.display_name)
                                .checked(enabled)
                                .on_click(cx.listener(move |app, c: &bool, _, cx| {
                                    let sheet = app.agent_toggle_sheet(id, *c);
                                    if let Some(sheet) = sheet {
                                        app.settings_confirm(sheet, cx);
                                    }
                                })),
                        ),
                    )
                    .child(
                        div()
                            .id(("agent-reads", i))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .tooltip(tip(full.clone()))
                            .child(full),
                    )
                    .child(
                        div()
                            .id(("facts", i))
                            .cursor_pointer()
                            .child(icon(
                                "info",
                                px(14.),
                                if open { t.accent } else { t.text_secondary },
                            ))
                            .tooltip(tip(format!("{} facts", a.display_name)))
                            .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                                app.settings.facts_open = if app.settings.facts_open == Some(id) {
                                    None
                                } else {
                                    Some(id)
                                };
                                cx.notify();
                            })),
                    ),
            );
            if open {
                let selector = format!("facts-{id}");
                let mut panel = div()
                    .debug_selector(move || selector.clone())
                    .ml(px(24.))
                    .p_3()
                    .rounded(px(6.))
                    .bg(t.bg_hover)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_xs()
                    .text_color(t.text);
                for line in agent_fact_lines(a) {
                    panel = panel.child(div().child(line));
                }
                body = body.child(panel);
            }
        }
        let dirs = placement_dirs(&self.enabled);
        body.child(div().text_xs().text_color(t.text_secondary).child(format!(
            "Skillmod places links in: {}",
            if dirs.is_empty() {
                "nothing yet".to_owned()
            } else {
                dirs.join(", ")
            }
        )))
    }

    fn settings_repositories(
        &self,
        mut body: gpui::Stateful<gpui::Div>,
        t: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        body = body.child(
            div()
                .text_sm()
                .text_color(t.text_secondary)
                .child("Repositories Skillmod watches on this computer."),
        );
        if self.workspaces.len() <= 1 {
            return body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(t.text_secondary)
                    .child("No repositories yet.")
                    .child(
                        Button::new("settings-add-repo")
                            .label("Add Repository…")
                            .xsmall()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.with_main_window(cx, |app, window, cx| {
                                    app.prompt_add_repository(window, cx)
                                })
                            })),
                    ),
            );
        }
        for (i, ws) in self.workspaces.iter().enumerate().skip(1) {
            let root = ws.root.clone().unwrap_or_default();
            let selected = self.settings.focus_repo.as_deref() == Some(root.as_path());
            let row = self.hooks.get(&root).cloned().unwrap_or_default();
            let view = hooks_view(&ws.name, &root, &self.home, &row, ws.missing);
            let (r_toggle, r_repair, r_retry, r_stop) =
                (root.clone(), root.clone(), root.clone(), root.clone());
            let checked = view.check;
            let selector = format!("settings-repo-{}", ws.name);
            let hooks_selector = format!("hooks-{}", ws.name);
            let mut block = div()
                .id(("settings-repo", i))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_b_1()
                .border_color(t.border)
                .when(selected, |d| d.bg(t.bg_selected))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(ws.name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(MONO)
                                .text_color(t.text_secondary)
                                .child(format::path_display(&root, Some(&self.home))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .debug_selector(move || hooks_selector.clone())
                        .child(
                            Checkbox::new(("hooks", i))
                                .label("Sync after git checkout and git pull")
                                .checked(checked == CheckState::Checked)
                                .disabled(!view.enabled)
                                .tooltip(tip(view.label.clone()))
                                .on_click(cx.listener(move |app, _: &bool, _, cx| {
                                    // Mixed and off both install (§16.2).
                                    let install = checked != CheckState::Checked;
                                    app.set_hooks(&r_toggle, install, true, cx);
                                })),
                        )
                        .when(checked == CheckState::Mixed, |d| {
                            d.child(div().text_sm().text_color(t.text_secondary).child("–"))
                        })
                        .when(view.spinner, |d| {
                            d.child(icon("loader-circle", px(12.), t.text_secondary))
                        }),
                );
            for (tone, line) in &view.lines {
                let color = match tone {
                    Tone::Warn => t.warn,
                    Tone::Danger => t.danger,
                    _ => t.text_secondary,
                };
                block = block.child(
                    div()
                        .ml(px(24.))
                        .flex()
                        .gap_1()
                        .text_xs()
                        .text_color(if *tone == Tone::Muted {
                            t.text_secondary
                        } else {
                            t.text
                        })
                        .when(matches!(tone, Tone::Warn | Tone::Danger), |d| {
                            d.child(icon(
                                if *tone == Tone::Danger {
                                    "circle-x"
                                } else {
                                    "triangle-alert"
                                },
                                px(12.),
                                color,
                            ))
                        })
                        .child(div().flex_1().min_w_0().child(line.clone())),
                );
            }
            let mut buttons = div().ml(px(24.)).flex().gap_2();
            if view.repair {
                buttons = buttons.child(
                    Button::new(("hooks-repair", i))
                        .label("Repair")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.set_hooks(&r_repair, true, true, cx)
                        })),
                );
            }
            if view.retry.is_some() {
                let install = view.retry.unwrap_or(true);
                buttons = buttons.child(
                    Button::new(("hooks-retry", i))
                        .label("Try Again")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.set_hooks(&r_retry, install, true, cx)
                        })),
                );
            }
            block = block.child(buttons).child(
                div().flex().justify_end().child(
                    Button::new(("settings-stop", i))
                        .label("Stop Watching…")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let sheet = app.stop_watching_sheet(&r_stop);
                            app.settings_confirm(sheet, cx);
                        })),
                ),
            );
            body = body.child(block);
        }
        body
    }

    fn settings_storage(
        &self,
        mut body: gpui::Stateful<gpui::Div>,
        t: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let dirs = self.skillmod.dirs();
        let size = match &self.settings.cache_size {
            Load::Ready(n) => human_bytes(*n),
            _ => "…".to_owned(),
        };
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().text_sm().text_color(t.text).child(format!(
                    "Downloads use {size} in {}.",
                    format::path_display(&dirs.cache, Some(&self.home))
                )))
                .child(
                    Button::new("settings-gc")
                        .label("Clean Up Downloads…")
                        .small()
                        .disabled(self.settings.gc.busy())
                        .on_click(cx.listener(|app, _, _, cx| app.settings_gc_dry_run(cx))),
                ),
        );
        match &self.settings.gc {
            Load::Idle => {}
            Load::Busy(m) => {
                body = body.child(
                    div()
                        .debug_selector(|| "settings-gc-busy".to_owned())
                        .text_xs()
                        .text_color(t.text_secondary)
                        .child(m.clone()),
                )
            }
            Load::Failed(e) => {
                body = body.child(div().text_xs().text_color(t.danger).child(e.clone()))
            }
            Load::Ready((n, bytes)) => {
                let size = human_bytes(*bytes);
                body = body.child(
                    div()
                        .debug_selector(|| "settings-gc-result".to_owned())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(6.))
                        .bg(t.bg_hover)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_sm()
                                .text_color(t.text)
                                .child(div().flex_1().child(format!(
                                    "{} ({size}) aren't used by any watched repository or your skills.",
                                    format::plural(*n, "download", "downloads")
                                )))
                                .child(
                                    Button::new("settings-gc-delete")
                                        .label(format!("Delete {size}"))
                                        .danger()
                                        .xsmall()
                                        .disabled(*n == 0)
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            let sheet = Sheet::confirm(
                                                format!("Delete {size} of downloads?"),
                                                vec!["Repositories Skillmod doesn't watch may still need some of these; they'll be downloaded again when needed.".to_owned()],
                                                Vec::new(),
                                                "Delete",
                                                true,
                                                ConfirmAction::CleanDownloads,
                                            );
                                            app.settings_confirm(sheet, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.text_secondary)
                                .child("Repositories Skillmod doesn't watch may still need some of these; they'll be downloaded again when needed."),
                        ),
                );
            }
        }
        body = body.child(
            div()
                .mt_3()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_secondary)
                .child("LOCATIONS"),
        );
        let rows = [
            ("Downloads", dirs.cache.clone(), "SKILLMODCACHE"),
            (
                "Settings and your skills",
                dirs.config.clone(),
                "SKILLMODCONFIG",
            ),
            (
                "Skillmod's records and backups",
                dirs.state.clone(),
                "SKILLMODSTATE",
            ),
        ];
        let mut all = String::new();
        for (i, (label, path, var)) in rows.into_iter().enumerate() {
            let set = std::env::var_os(var).is_some();
            all.push_str(&format!("{label}: {}\n", path.display()));
            let (p1, p2) = (path.clone(), path.clone());
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(200.))
                            .flex_none()
                            .text_sm()
                            .text_color(t.text)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(MONO)
                                    .text_color(t.text_secondary)
                                    .child(path.display().to_string()),
                            )
                            .when(set, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(t.text_secondary)
                                        .child(format!("Set by {var}")),
                                )
                            }),
                    )
                    .child(
                        Button::new(("loc-copy", i))
                            .label("Copy")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.copy(p1.display().to_string(), cx)
                            })),
                    )
                    .child(
                        Button::new(("loc-reveal", i))
                            .label("Reveal")
                            .xsmall()
                            .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&p2))),
                    ),
            );
        }
        body.child(
            Button::new("loc-copy-all")
                .label("Copy All")
                .xsmall()
                .on_click(cx.listener(move |app, _, _, cx| app.copy(all.clone(), cx))),
        )
    }

    fn settings_appearance(
        &self,
        mut body: gpui::Stateful<gpui::Div>,
        _t: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let current = self.prefs.appearance;
        let mut row = div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().w(px(90.)).text_sm().child("Theme"));
        for (i, (label, a)) in [
            ("System", Appearance::System),
            ("Light", Appearance::Light),
            ("Dark", Appearance::Dark),
        ]
        .into_iter()
        .enumerate()
        {
            row = row.child(
                Button::new(("theme", i))
                    .label(label)
                    .xsmall()
                    .when(current == a, |b| b.primary())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.prefs.appearance = a;
                        app.save_prefs();
                        crate::theme::apply(a, Some(window), cx);
                        cx.refresh_windows();
                        cx.notify();
                    })),
            );
        }
        body = body.child(row);
        body.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().w(px(90.)).text_sm().child("Text size"))
                .child(
                    Button::new("text-smaller").label("A−").xsmall().on_click(
                        cx.listener(|app, _, window, cx| app.set_text_scale(-1, window, cx)),
                    ),
                )
                .child(
                    div()
                        .text_sm()
                        .child(format!("{:.0}%", self.prefs.text_scale * 100.)),
                )
                .child(
                    Button::new("text-larger").label("A+").xsmall().on_click(
                        cx.listener(|app, _, window, cx| app.set_text_scale(1, window, cx)),
                    ),
                ),
        )
    }
}

/// The facts panel's lines for one agent (§16.3).
pub fn agent_fact_lines(a: &skillmod_core::project::AgentSpec) -> Vec<String> {
    let project: Vec<&str> = a.dirs(DirBase::Project).iter().map(|d| d.path).collect();
    let home: Vec<String> = a
        .dirs(DirBase::Home)
        .iter()
        .map(|d| format!("~/{}", d.path))
        .collect();
    vec![
        format!("Project folders: {}", project.join(", ")),
        format!(
            "Your folders: {}",
            if home.is_empty() {
                "none".to_owned()
            } else {
                home.join(", ")
            }
        ),
        rule_sentence(a),
        rule_tooltip(a),
        format!("Follows links: {}", provenance(a, AgentFact::Symlinks)),
        format!("Other sources: {}", provenance(a, AgentFact::ExtraSources)),
    ]
}

/// Total size of the files below `dir` (best effort; links aren't followed).
fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(meta) = e.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(e.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}

fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

#[allow(dead_code)]
fn _assert_entity(_: Entity<SettingsWindow>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_fixed_size_with_a_close_button_only() {
        // Checklist 122.
        let o = window_options(
            None,
            Some([100., 100., 1280., 800.]),
            &[[0., 0., 1920., 1080.]],
        );
        assert!(!o.is_resizable);
        assert!(!o.is_minimizable);
        let Some(WindowBounds::Windowed(b)) = o.window_bounds else {
            panic!("not windowed")
        };
        assert_eq!(f32::from(b.size.width), 680.);
        assert_eq!(f32::from(b.size.height), 560.);
        assert_eq!(
            o.titlebar.and_then(|t| t.title).map(|s| s.to_string()),
            Some("Settings".to_owned())
        );
    }

    #[test]
    fn opens_over_the_main_window_then_where_it_was() {
        let displays = [[0., 0., 1920., 1080.]];
        // First time: centered horizontally over the main window.
        assert_eq!(
            settings_origin(None, Some([100., 100., 1280., 800.]), &displays),
            [100. + (1280. - 680.) / 2., 100. + (800. - 560.) / 3.]
        );
        // After that: its last position.
        assert_eq!(
            settings_origin(Some([300., 200.]), None, &displays),
            [300., 200.]
        );
        // Clamped to a visible screen.
        let [x, y] = settings_origin(Some([1800., 1000.]), None, &displays);
        assert!(x + 680. <= 1920. && y + 560. <= 1080., "{x} {y}");
    }

    #[test]
    fn tabs_step_and_wrap() {
        assert_eq!(SettingsTab::Agents.step(1), SettingsTab::Repositories);
        assert_eq!(SettingsTab::Agents.step(-1), SettingsTab::Appearance);
        assert_eq!(SettingsTab::Appearance.step(1), SettingsTab::Agents);
        assert_eq!(SettingsTab::Storage.index(), 2);
    }
}
