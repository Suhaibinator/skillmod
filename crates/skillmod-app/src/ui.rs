//! Main window rendering (§4–§7, §9).

use std::path::PathBuf;

use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window, div, prelude::FluentBuilder, px, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Sizable};
use skillmod_core::SyncStatus;
use skillmod_core::project::agents::{AGENTS, AgentSpec};
use skillmod_core::store::{Layer, Timestamp};

use crate::actions::*;
use crate::app::{ActivityState, Root, SkillmodApp, Ws};
use crate::assets::icon_path;
use crate::format;
use crate::inspector::{ActionItem, InspectorInput, InspectorModel, UiAction, inspector};
use crate::layout::DividerId;
use crate::model::{
    GroupKind, InfoLine, Row, RowStatus, ScopeFilter, SkillsScreen, Tone, unverified_facts,
};
use crate::prefs::Tab;
use crate::theme::{MONO, Tokens, Type};

/// Sync tooltip required on every sync control (§4.3, checklist 40).
pub const SYNC_TOOLTIP: &str =
    "Put skills in place on this computer. Doesn't commit, push, or pull.";

/// An icon.
pub fn icon(name: &str, size: Pixels, color: Hsla) -> gpui::Svg {
    svg()
        .path(icon_path(name))
        .size(size)
        .flex_none()
        .text_color(color)
}

fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// Sync line state (§4.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncLine {
    /// `✓ Synced {relative}`.
    Synced(String),
    /// `⟳ Syncing… {step}`.
    Syncing(String),
    /// `◌ {n} changes waiting for sync — …`.
    NeedsSync(usize),
    /// `✕ Couldn't sync. {reason}`.
    Failed(String),
    /// `⚠ Waiting for your OK · {source}` (a missing team checksum is an
    /// expected state that needs the user, not a failure).
    WaitingForOk(String),
    /// `✕ Couldn't sync everything. {short reason}` (one source) or
    /// `✕ Couldn't sync everything: {k} sources failed.`
    PartlyFailed(String),
    /// `Offline — {k} skills wait for a connection` or `Offline — using
    /// downloaded versions` (0).
    Offline(usize),
    /// Fresh clone.
    Never,
    /// Loading.
    Reading,
}

impl SyncLine {
    /// Copy.
    pub fn text(&self) -> String {
        match self {
            SyncLine::Synced(t) => format!("Synced {t}"),
            SyncLine::Syncing(step) if step.is_empty() => "Syncing…".to_owned(),
            SyncLine::Syncing(step) => format!("Syncing… {step}"),
            SyncLine::NeedsSync(n) => format!(
                "{} waiting for sync — your agents still see the old skills",
                format::plural(*n, "change", "changes")
            ),
            SyncLine::Failed(r) => format!("Couldn't sync. {r}"),
            SyncLine::WaitingForOk(source) => {
                format!("Waiting for your OK · {source} has no recorded checksum")
            }
            SyncLine::PartlyFailed(text) => text.clone(),
            SyncLine::Offline(0) => "Offline — using downloaded versions".to_owned(),
            SyncLine::Offline(k) => crate::banners::offline_header(*k),
            SyncLine::Never => "Skills aren't in place yet on this computer".to_owned(),
            SyncLine::Reading => "Reading skills…".to_owned(),
        }
    }
}

impl Indicator {
    /// The indicator's tooltip (also the end of the sidebar row's
    /// accessible label, §13.5).
    pub fn tooltip(&self) -> Option<String> {
        Some(match self {
            Indicator::CantRead => "Can't read this repository".to_owned(),
            Indicator::Failed => "Couldn't sync — click for details".to_owned(),
            Indicator::Syncing => "Syncing…".to_owned(),
            Indicator::NeedsSync(n) => format!(
                "{} waiting for sync",
                format::plural(*n, "change", "changes")
            ),
            Indicator::WaitingForConnection(1) => "1 skill waits for a connection".to_owned(),
            Indicator::WaitingForConnection(n) => format!("{n} skills wait for a connection"),
            Indicator::Attention(_, tooltip) => tooltip.clone(),
            Indicator::NotCommitted => "skill.mod has changes teammates don't have yet".to_owned(),
            Indicator::None => return None,
        })
    }
}

/// Sidebar indicator (§4.2), highest priority first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Indicator {
    /// `⊘`.
    CantRead,
    /// `✕`.
    Failed,
    /// `⟳`.
    Syncing,
    /// `◌`.
    NeedsSync(usize),
    /// `◌` offline: `{k} skills wait for a connection`.
    WaitingForConnection(usize),
    /// `⚠ n`.
    Attention(usize, String),
    /// `●`.
    NotCommitted,
    /// Nothing (healthy).
    None,
}

impl SkillmodApp {
    /// The sync line of a workspace.
    pub fn sync_line(&self, ws: &Ws) -> SyncLine {
        if let Some(a) = self.running_for(&ws.root)
            && ws.sync_running == Some(a.id)
        {
            return SyncLine::Syncing(a.step.lock().map(|s| s.clone()).unwrap_or_default());
        }
        let Some(data) = &ws.data else {
            return SyncLine::Reading;
        };
        if let Some(f) = ws.failure() {
            if crate::model::is_missing_checksum(&f) {
                return SyncLine::WaitingForOk(
                    f.repo
                        .as_deref()
                        .map(format::short_source)
                        .unwrap_or_else(|| "a source".to_owned()),
                );
            }
            return SyncLine::Failed(crate::model::short_reason_url(
                &f,
                f.repo.as_deref().and_then(|r| data.manifests.url_of(r)),
            ));
        }
        if self.offline {
            return SyncLine::Offline(self.waiting_for_connection(ws));
        }
        let failed: Vec<crate::banners::FailedSource> = self
            .failed_sources(ws)
            .into_iter()
            .filter(|f| !crate::model::is_missing_checksum(&f.error))
            .collect();
        match failed.as_slice() {
            [] => {}
            [one] => {
                return SyncLine::PartlyFailed(format!(
                    "Couldn't sync everything. {}",
                    crate::model::short_reason_url(&one.error, one.url.as_deref())
                ));
            }
            many => {
                return SyncLine::PartlyFailed(format!(
                    "Couldn't sync everything: {} sources failed.",
                    many.len()
                ));
            }
        }
        match &data.snapshot.sync_status {
            SyncStatus::Never if data.needs_sync => SyncLine::Never,
            SyncStatus::Synced { at, .. } if !data.needs_sync => {
                SyncLine::Synced(format::relative(*at, Timestamp::now()))
            }
            _ if data.needs_sync => {
                let agent = self.agent_for(ws);
                let n = self
                    .screen_for(ws, agent, &Default::default())
                    .map(|s| s.pending_changes)
                    .unwrap_or(0)
                    .max(1);
                SyncLine::NeedsSync(n)
            }
            SyncStatus::Synced { at, .. } => {
                SyncLine::Synced(format::relative(*at, Timestamp::now()))
            }
            _ => SyncLine::Synced("just now".to_owned()),
        }
    }

    /// The sidebar indicator of a workspace.
    pub fn indicator(&self, ws: &Ws) -> Indicator {
        if ws.missing
            || ws.load_error.is_some()
            || ws.data.as_ref().is_some_and(|d| {
                d.manifests
                    .errors
                    .iter()
                    .any(|(l, _, _)| *l == Layer::Repository)
            })
        {
            return Indicator::CantRead;
        }
        if ws.sync_running.is_some() {
            return Indicator::Syncing;
        }
        if let Some(f) = ws.failure() {
            if crate::model::is_missing_checksum(&f) {
                let (n, _) = self.attention_union(ws);
                let source = f
                    .repo
                    .as_deref()
                    .map(format::short_source)
                    .unwrap_or_default();
                return Indicator::Attention(
                    n.max(1),
                    format!("Waiting for your OK: {source} has no recorded checksum"),
                );
            }
            return Indicator::Failed;
        }
        let Some(data) = &ws.data else {
            return Indicator::Syncing;
        };
        if self.offline {
            let k = self.waiting_for_connection(ws);
            if k > 0 {
                return Indicator::WaitingForConnection(k);
            }
        } else if self
            .failed_sources(ws)
            .iter()
            .any(|f| !crate::model::is_missing_checksum(&f.error))
        {
            return Indicator::Failed;
        }
        if data.needs_sync {
            if let SyncLine::NeedsSync(n) = self.sync_line(ws) {
                return Indicator::NeedsSync(n);
            }
            return Indicator::NeedsSync(1);
        }
        let (n, per) = self.attention_union(ws);
        if n > 0 {
            let breakdown = per
                .iter()
                .map(|(a, c)| format!("{a} {c}"))
                .collect::<Vec<_>>()
                .join(", ");
            let verb = if n == 1 { "needs" } else { "need" };
            return Indicator::Attention(n, format!("{n} {verb} attention: {breakdown}"));
        }
        if data.not_committed == Some(true) {
            return Indicator::NotCommitted;
        }
        Indicator::None
    }

    pub(crate) fn ty(&self) -> Type {
        Type {
            scale: self.prefs.text_scale,
        }
    }

    // ------------------------------------------------------------------
    // Dispatch of UI actions (inspector, menus, palette)

    /// Performs a UI action on the selected workspace.
    pub fn perform(&mut self, action: UiAction, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        match action {
            UiAction::TurnOff { name } => {
                // No confirmation: affects only you, undoable (§8.4).
                self.run_intent(&root, crate::app::Intent::TurnOff { name }, cx);
            }
            UiAction::TurnBackOn { name, layer } => {
                self.run_intent(&root, crate::app::Intent::TurnOn { name, layer }, cx);
            }
            UiAction::MoveToOnlyMe { name } => {
                self.confirm_move(&root, name, Layer::Repository, Layer::Local)
            }
            UiAction::ShareWithTeam { name } => {
                self.confirm_move(&root, name, Layer::Local, Layer::Repository)
            }
            UiAction::Remove { name, layer } => self.confirm_remove(&root, name, layer),
            UiAction::ChangeVersion { repo, layer } => {
                self.open_change_version(&root, repo, layer, None, window, cx)
            }
            UiAction::ChangeGitUrl { repo, layer } => {
                self.open_change_url(&root, repo, layer, None, window, cx)
            }
            UiAction::UseLocalFolder { repo } => self.open_local_folder(&root, repo, window, cx),
            UiAction::StopUsingLocalFolder { repo, layer } => {
                self.confirm_stop_local(&root, repo, layer)
            }
            UiAction::OpenSkillMd { path, .. } => {
                let file = path.join("SKILL.md");
                cx.open_with_system(&file);
            }
            UiAction::Reveal { path } => cx.reveal_path(&path),
            UiAction::Adopt { path, name } => self.open_adopt(&root, path, name, window, cx),
            UiAction::Sync => self.sync(&root, false, cx),
            UiAction::Select { key } => {
                // The other entry may be filtered out; clear filters.
                if let Some(ws) = self.current_mut() {
                    ws.filter = Default::default();
                }
                self.filter_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.select_row(Some(key), cx);
            }
            UiAction::AgentSettings => self.open_settings(crate::settings::SettingsTab::Agents, cx),
            UiAction::TrustChecksum { repo } => self.open_trust(&root, repo, cx),
        }
        cx.notify();
    }

    fn menu_items(menu: PopupMenu, items: &[ActionItem], this: WeakEntity<Self>) -> PopupMenu {
        let mut menu = menu;
        let mut separated = false;
        for item in items.iter().cloned() {
            if item.destructive && !separated {
                menu = menu.separator();
                separated = true;
            }
            let this = this.clone();
            let action = item.action.clone();
            let entry = match item.detail.clone() {
                Some(detail) => {
                    let label = item.label.clone();
                    PopupMenuItem::element(move |_, cx| {
                        let t = Tokens::current(cx);
                        div()
                            .flex()
                            .flex_col()
                            .py_0p5()
                            .child(div().child(label.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.text_secondary)
                                    .child(detail.clone()),
                            )
                    })
                }
                None => PopupMenuItem::new(item.label.clone()),
            };
            menu = menu.item(entry.on_click(move |_, window, cx| {
                let action = action.clone();
                this.update(cx, |app, cx| app.perform(action, window, cx))
                    .ok();
            }));
        }
        menu
    }

    // ------------------------------------------------------------------
    // Sidebar (§4.2)

    fn render_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let this = cx.entity().downgrade();
        let user_selected = self.selected.is_none();
        let user_count = self.user_count();
        let mut list = div().flex().flex_col().gap_px();

        // Duplicate folder names get the parent folder in secondary text.
        let mut names: std::collections::BTreeMap<String, usize> = Default::default();
        for ws in self.workspaces.iter().skip(1) {
            *names.entry(ws.name.clone()).or_default() += 1;
        }

        for (i, ws) in self.workspaces.iter().enumerate().skip(1) {
            let root = ws.root.clone();
            let selected = self.selected == root;
            let indicator = self.indicator(ws);
            let path = root.clone().unwrap_or_default();
            let sync_text = self.sync_line(ws).text();
            let tooltip = format!(
                "{} — {}",
                format::path_display(&path, Some(&self.home)),
                sync_text
            );
            let dup = names.get(&ws.name).copied().unwrap_or(0) > 1;
            let root_click = root.clone();
            let this_menu = this.clone();
            let menu_root = path.clone();
            let ind: AnyElement = match &indicator {
                Indicator::CantRead => div()
                    .text_color(t.danger)
                    .child("⊘")
                    .id(("ind", i))
                    .tooltip(tip("Can't read this repository"))
                    .into_any_element(),
                Indicator::Failed => div()
                    .text_color(t.danger)
                    .child("✕")
                    .id(("ind", i))
                    .tooltip(tip("Couldn't sync — click for details"))
                    .into_any_element(),
                Indicator::Syncing => div()
                    .id(("ind", i))
                    .child(icon("loader-circle", px(12.), t.text_secondary))
                    .tooltip(tip("Syncing…"))
                    .into_any_element(),
                Indicator::NeedsSync(n) => div()
                    .text_color(t.warn)
                    .child("◌")
                    .id(("ind", i))
                    .tooltip(tip(format!(
                        "{} waiting for sync",
                        format::plural(*n, "change", "changes")
                    )))
                    .into_any_element(),
                Indicator::WaitingForConnection(n) => div()
                    .text_color(t.text_secondary)
                    .child("◌")
                    .id(("ind", i))
                    .tooltip(tip(if *n == 1 {
                        "1 skill waits for a connection".to_owned()
                    } else {
                        format!("{n} skills wait for a connection")
                    }))
                    .into_any_element(),
                Indicator::Attention(n, tooltip) => div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(t.warn)
                    .child(icon("triangle-alert", px(12.), t.warn))
                    .child(n.to_string())
                    .id(("ind", i))
                    .tooltip(tip(tooltip.clone()))
                    .into_any_element(),
                Indicator::NotCommitted => div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(t.accent)
                    .id(("ind", i))
                    .tooltip(tip("skill.mod has changes teammates don't have yet"))
                    .into_any_element(),
                Indicator::None => div().into_any_element(),
            };
            list = list.child(
                div()
                    .id(("repo", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(ty.px(26.))
                    .px_2()
                    .rounded(px(6.))
                    .text_size(ty.body())
                    .text_color(t.text)
                    .when(selected, |d| d.bg(t.bg_selected))
                    .when(!selected, |d| d.hover(|s| s.bg(t.bg_hover)))
                    .tooltip(tip(tooltip))
                    .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                        app.select(root_click.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .overflow_hidden()
                            .child(div().truncate().child(ws.name.clone()))
                            .when(dup, |d| {
                                d.child(
                                    div()
                                        .text_size(ty.secondary())
                                        .text_color(t.text_secondary)
                                        .child(format::parent_display(&path, Some(&self.home))),
                                )
                            }),
                    )
                    .child(ind)
                    .context_menu(move |menu, _, _| {
                        let this = this_menu.clone();
                        let root = menu_root.clone();
                        let r1 = root.clone();
                        let r2 = root.clone();
                        let r3 = root.clone();
                        let r4 = root.clone();
                        let r5 = root.clone();
                        let r6 = root.clone();
                        let t1 = this.clone();
                        let t2 = this.clone();
                        let t3 = this.clone();
                        menu.item(PopupMenuItem::new("Sync Now").on_click(move |_, _, cx| {
                            t1.update(cx, |app, cx| app.sync(&Some(r1.clone()), false, cx))
                                .ok();
                        }))
                        .item(
                            PopupMenuItem::new("Open in Finder").on_click(move |_, _, cx| {
                                cx.open_with_system(&r2);
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Open in Terminal").on_click(move |_, _, _| {
                                let _ = std::process::Command::new("open")
                                    .args(["-a", "Terminal"])
                                    .arg(&r3)
                                    .spawn();
                            }),
                        )
                        .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                r4.display().to_string(),
                            ));
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Repository Settings…").on_click(
                            move |_, _, cx| {
                                t2.update(cx, |app, cx| {
                                    app.open_repository_settings(r6.clone(), cx);
                                })
                                .ok();
                            },
                        ))
                        .item(
                            PopupMenuItem::new("Remove from Skillmod…").on_click(
                                move |_, _, cx| {
                                    let r = r5.clone();
                                    t3.update(cx, |app, cx| {
                                        app.confirm_stop_watching(&r);
                                        cx.notify();
                                    })
                                    .ok();
                                },
                            ),
                        )
                    }),
            );
        }
        if self.workspaces.len() <= 1 {
            list = list.child(
                div()
                    .px_2()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child("No repositories yet")
                    .child(
                        Button::new("sidebar-add-empty")
                            .label("Add Repository…")
                            .small()
                            .link()
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.prompt_add_repository(window, cx)
                            })),
                    ),
            );
        }

        div()
            .id("sidebar")
            .debug_selector(|| "pane-sidebar".to_owned())
            .track_focus(&self.panes.sidebar_pane)
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .bg(t.bg_sidebar)
            .p_2()
            .gap_2()
            .on_drop(cx.listener(|app, paths: &gpui::ExternalPaths, window, cx| {
                if let Some(p) = paths.paths().first() {
                    let p = p.clone();
                    app.add_repository(&p, window, cx);
                }
            }))
            .child(
                div()
                    .id("me-everywhere")
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(ty.px(28.))
                    .px_2()
                    .rounded(px(6.))
                    .text_size(ty.body())
                    .text_color(t.text)
                    .when(user_selected, |d| d.bg(t.bg_selected))
                    .when(!user_selected, |d| d.hover(|s| s.bg(t.bg_hover)))
                    .on_click(cx.listener(|app, _: &ClickEvent, _, cx| app.select(None, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("globe", px(16.), t.text_secondary))
                            .child("Me everywhere"),
                    )
                    .child(
                        div()
                            .text_size(ty.secondary())
                            .text_color(t.text_secondary)
                            .child(user_count.to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .pt_2()
                    .child(
                        div()
                            .text_size(ty.group())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .child("REPOSITORIES"),
                    )
                    .child(
                        Button::new("sidebar-add")
                            .ghost()
                            .xsmall()
                            .icon(gpui_component::Icon::empty().path(icon_path("plus")))
                            .tooltip("Add Repository… (⌘O)")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.prompt_add_repository(window, cx)
                            })),
                    ),
            )
            .child(list)
    }

    /// Native folder picker (F2 step 2).
    pub fn prompt_add_repository(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(_window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |app, window, cx| app.add_repository(&path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Header (§4.3)

    fn render_header(&self, ws: &Ws, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let line = self.sync_line(ws);
        let root = ws.root.clone();
        let not_committed = ws.data.as_ref().and_then(|d| d.not_committed) == Some(true);
        let running = self.running_for(&ws.root).map(|a| a.id);
        let title = if ws.root.is_none() {
            "Me everywhere".to_owned()
        } else {
            ws.name.clone()
        };
        let (glyph, color) = match &line {
            SyncLine::Synced(_) => ("✓", t.ok),
            SyncLine::Syncing(_) | SyncLine::Reading => ("⟳", t.text_secondary),
            SyncLine::NeedsSync(_) | SyncLine::Never => ("◌", t.warn),
            SyncLine::Failed(_) | SyncLine::PartlyFailed(_) => ("✕", t.danger),
            SyncLine::WaitingForOk(_) => ("⚠", t.warn),
            SyncLine::Offline(_) => ("", t.text_secondary),
        };
        let path_text = match &ws.root {
            Some(r) => format::path_display(r, Some(&self.home)),
            None => "Your skills on this computer".to_owned(),
        };
        let r_sync = root.clone();
        let r_changes = root.clone();
        let r_retry = root.clone();
        let mut sync_controls = div().flex().items_center().gap_2();
        match &line {
            SyncLine::Syncing(_) => {
                if let Some(id) = running {
                    sync_controls = sync_controls.child(
                        Button::new("header-cancel")
                            .label("Cancel")
                            .link()
                            .xsmall()
                            .on_click(
                                cx.listener(move |app, _, _, cx| app.cancel_activity(id, cx)),
                            ),
                    );
                }
            }
            SyncLine::NeedsSync(_) | SyncLine::Never => {
                sync_controls = sync_controls.child(
                    Button::new("header-sync")
                        .label("Sync Now")
                        .xsmall()
                        .tooltip(SYNC_TOOLTIP)
                        .on_click(cx.listener(move |app, _, _, cx| app.sync(&r_sync, false, cx))),
                );
            }
            SyncLine::Failed(_) | SyncLine::PartlyFailed(_) => {
                sync_controls = sync_controls
                    .child(
                        Button::new("header-retry")
                            .label("Retry")
                            .xsmall()
                            .tooltip(SYNC_TOOLTIP)
                            .on_click(
                                cx.listener(move |app, _, _, cx| app.sync(&r_retry, false, cx)),
                            ),
                    )
                    .child(
                        Button::new("header-details")
                            .label("Details…")
                            .xsmall()
                            .link()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.activity_open = true;
                                cx.notify();
                            })),
                    );
            }
            _ => {}
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .pt_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(ty.title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(title),
                    )
                    .when(ws.preview.is_none(), |d| d.child(
                        Button::new("header-add")
                            .label("Add skills")
                            .icon(gpui_component::Icon::empty().path(icon_path("plus")))
                            .primary()
                            .small()
                            .tooltip("Add skills… (⌘N)")
                            .on_click(cx.listener(|app, _, window, cx| app.open_add_skills(window, cx))),
                    )),
            )
            .child(
                // One line: the path gives way (ellipsis) before the status,
                // so no separator is left dangling on a wrapped line.
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(div().id("header-path").min_w(px(60.)).flex_shrink().truncate().child(path_text.clone()).tooltip(tip(path_text)))
                    .child(div().flex_none().child("·"))
                    .child(
                        div()
                            .id("sync-line")
                            .flex_none()
                            .whitespace_nowrap()
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor_pointer()
                            .tooltip(tip(SYNC_TOOLTIP))
                            .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                app.activity_open = true;
                                cx.notify();
                            }))
                            .child(div().text_color(color).child(glyph))
                            .child(line.text()),
                    )
                    .child(sync_controls.flex_none())
                    .when(not_committed && ws.root.is_some(), |d| {
                        d.child(div().flex_none().child("·")).child(
                            div()
                                .id("not-committed")
                                .flex_none()
                                .whitespace_nowrap()
                                .flex()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .tooltip(tip(
                                    "skill.mod or skill.sum has changes that aren't committed. Teammates don't have them yet.",
                                ))
                                .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                                    app.show_changes(&r_changes, cx)
                                }))
                                .child(div().size(px(6.)).rounded_full().bg(t.accent))
                                .child("Not committed"),
                        )
                    }),
            )
    }

    fn render_tabs(&self, ws: &Ws, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let tab = |id: &'static str, label: &'static str, which: Tab, cx: &mut Context<Self>| {
            let active = ws.tab == which;
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded(px(6.))
                .text_size(ty.body())
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(t.bg_selected)
                        .text_color(t.text)
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!active, |d| {
                    d.text_color(t.text_secondary).hover(|s| s.bg(t.bg_hover))
                })
                .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| app.set_tab(which, cx)))
                .child(label)
        };
        div()
            .flex()
            .gap_1()
            .px_4()
            .pt_2()
            .pb_2()
            .border_b_1()
            .border_color(t.border)
            .child(tab("tab-skills", "Skills", Tab::Skills, cx))
            .child(tab("tab-sources", "Sources", Tab::Sources, cx))
    }

    // ------------------------------------------------------------------
    // Agent bar (§4.4)

    fn render_agent_bar(&self, ws: &Ws, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let current = self.agent_for(ws);
        let mut bar = div().flex().items_center().gap_1().px_4().pt_2().child(
            div()
                .text_size(ty.secondary())
                .text_color(t.text_secondary)
                .mr_1()
                .child("Agent"),
        );
        for (i, agent) in self.enabled.iter().enumerate() {
            let screen = self.screen_for(ws, agent, &Default::default());
            let count = screen.as_ref().map(|s| s.loaded).unwrap_or(0);
            let issues = screen.as_ref().and_then(|s| s.attention.as_ref()).is_some();
            let active = agent.id == current.id;
            let id = agent.id;
            bar = bar.child(
                div()
                    .id(("agent", i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .h(ty.px(24.))
                    .rounded_full()
                    .border_1()
                    .text_size(ty.secondary())
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(t.bg_selected)
                            .border_color(t.accent)
                            .text_color(t.text)
                    })
                    .when(!active, |d| {
                        d.border_color(t.border)
                            .text_color(t.text_secondary)
                            .hover(|s| s.bg(t.bg_hover))
                    })
                    .tooltip(tip(format!("{} (⌘{})", agent.display_name, i + 1)))
                    .on_click(
                        cx.listener(move |app, _: &ClickEvent, _, cx| app.select_agent(id, cx)),
                    )
                    .child(agent.display_name)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(count.to_string()),
                    )
                    .when(issues, |d| {
                        d.child(div().flex_none().size(px(7.)).rounded_full().bg(t.warn))
                    }),
            );
        }
        let not_enabled: Vec<&'static AgentSpec> = AGENTS
            .iter()
            .filter(|a| !self.enabled.iter().any(|e| e.id == a.id))
            .collect();
        let showing_other = !self.enabled.iter().any(|e| e.id == current.id);
        let this = cx.entity().downgrade();
        bar.child(
            Button::new("agent-more")
                .label(if showing_other {
                    format!("{} ▾", current.display_name)
                } else {
                    "More ▾".to_owned()
                })
                .xsmall()
                .when(showing_other, |b| b.primary())
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.label("Not set up in Skillmod");
                    for a in &not_enabled {
                        let this = this.clone();
                        let id = a.id;
                        menu = menu.item(PopupMenuItem::new(a.display_name).on_click(
                            move |_, _, cx| {
                                this.update(cx, |app, cx| app.select_agent(id, cx)).ok();
                            },
                        ));
                    }
                    let this = this.clone();
                    menu.separator()
                        .item(
                            PopupMenuItem::new("Agent Settings…").on_click(move |_, _, cx| {
                                this.update(cx, |app, cx| {
                                    app.open_settings(crate::settings::SettingsTab::Agents, cx);
                                })
                                .ok();
                            }),
                        )
                }),
        )
    }

    // ------------------------------------------------------------------
    // Banners

    fn banner(
        &self,
        id: impl Into<ElementId>,
        tone: Tone,
        icon_name: &str,
        text: impl Into<SharedString>,
        actions: Vec<AnyElement>,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        let text: SharedString = text.into();
        self.banner_with(
            id,
            tone,
            icon_name,
            div().child(text).into_any_element(),
            actions,
            cx,
        )
    }

    /// [`Self::banner`] with a body element instead of one text.
    fn banner_with(
        &self,
        id: impl Into<ElementId>,
        tone: Tone,
        icon_name: &str,
        text: AnyElement,
        actions: Vec<AnyElement>,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        let t = Tokens::current(cx);
        let ty = self.ty();
        div()
            .id(id)
            .mx_4()
            .mt_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(t.tone_bg(tone))
            .flex()
            .items_start()
            .gap_2()
            .text_size(ty.secondary())
            .text_color(t.text)
            .child(
                div()
                    .flex_none()
                    .child(icon(icon_name, px(16.), t.tone(tone))),
            )
            .map(|d| {
                if actions.len() <= 1 {
                    // A single button (or a dismiss ×) sits at the right.
                    d.child(div().flex_1().min_w_0().child(text))
                        .child(div().flex_none().children(actions))
                } else {
                    // Several buttons go underneath the full-width text, so
                    // long copy is never squeezed into a narrow column.
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(text)
                            .child(div().flex().flex_wrap().gap_2().children(actions)),
                    )
                }
            })
    }

    /// A §9.6 next-step button for a source.
    pub(crate) fn step_button(
        &self,
        id: impl Into<ElementId>,
        step: &crate::gitcopy::NextStep,
        root: &Root,
        repo: &str,
        details: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::gitcopy::NextStep;
        let root = root.clone();
        let repo = repo.to_owned();
        let id: ElementId = id.into();
        let key = format!("step:{id}:{repo}");
        let b = Button::new(id)
            .label(self.copy_label(&key, step.label()))
            .xsmall();
        match step.clone() {
            NextStep::TryAgain => b
                .tooltip(SYNC_TOOLTIP)
                .on_click(cx.listener(move |app, _, _, cx| app.sync(&root, false, cx))),
            NextStep::EditUrl | NextStep::ChangeGitUrl => {
                b.on_click(cx.listener(move |app, _, window, cx| {
                    let layer = app.declaring_layer(&root, &repo);
                    app.open_change_url(&root, repo.clone(), layer, None, window, cx);
                }))
            }
            NextStep::CopyCommand(cmd) => b.on_click(
                cx.listener(move |app, _, _, cx| app.copy_from(key.clone(), cmd.clone(), cx)),
            ),
            NextStep::CopyDetails => b.on_click(
                cx.listener(move |app, _, _, cx| app.copy_from(key.clone(), details.clone(), cx)),
            ),
        }
        .into_any_element()
    }

    /// The workspace slot (§9.1): *Sync failed*, *Sync partly failed*,
    /// *Offline*, in that order, on both tabs and in Me everywhere.
    pub(crate) fn render_workspace_banners(
        &self,
        ws: &Ws,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = Tokens::current(cx);
        let mut out = Vec::new();
        let root = ws.root.clone();
        // `Retrying…` only for the sync this banner's Retry started.
        let retrying = ws.sync_running.is_some() && ws.sync_running == ws.retry_sync;
        let retry = |id: &'static str, cx: &mut Context<Self>| {
            let r = root.clone();
            Button::new(id)
                .label(if retrying { "Retrying…" } else { "Retry" })
                .xsmall()
                .disabled(retrying)
                .tooltip(SYNC_TOOLTIP)
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.sync(&r, false, cx);
                    if let Some(ws) = app.ws_mut(&r) {
                        ws.retry_sync = ws.sync_running;
                    }
                }))
                .map(|b| div().debug_selector(move || id.to_owned()).child(b))
                .into_any_element()
        };
        let details = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .label("Details…")
                .xsmall()
                .on_click(cx.listener(|app, _, _, cx| {
                    app.activity_open = true;
                    cx.notify();
                }))
                .into_any_element()
        };
        // Sync failed (whole sync).
        if let Some(f) = ws
            .failure()
            .filter(|f| !crate::model::is_missing_checksum(f))
        {
            let data = ws.data.as_deref();
            let url = f
                .repo
                .as_deref()
                .and_then(|r| data.and_then(|d| d.manifests.url_of(r)))
                .map(str::to_owned);
            let file = if ws.root.is_some() {
                "skill.mod"
            } else {
                "your skills file"
            };
            let text = if ws.root.is_some() {
                format!(
                    "Couldn't sync {}. {} Your changes are saved in {file}; your agents may still see the old skills.",
                    ws.name,
                    crate::model::short_reason_url(&f, url.as_deref())
                )
            } else {
                format!(
                    "Couldn't sync your Me everywhere skills. {} Your changes are saved in {file}; your agents may still see the old skills.",
                    crate::model::short_reason_url(&f, url.as_deref())
                )
            };
            let mut actions = Vec::new();
            let detail_text = format!("{}\n{}", f.message, f.hint.clone().unwrap_or_default());
            let repo = f.repo.clone().unwrap_or_default();
            if crate::model::is_security_failure(&f) {
                let layer = self.declaring_layer(&root, &repo);
                let r = repo.clone();
                actions.push(
                    Button::new("banner-change-version")
                        .label("Change Version…")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            let root = app.selected.clone();
                            app.open_change_version(&root, r.clone(), layer, None, window, cx);
                        }))
                        .into_any_element(),
                );
                actions.push(
                    Button::new("banner-verify")
                        .label("Verify…")
                        .xsmall()
                        .on_click(cx.listener(|app, _, _, cx| app.open_verify(cx)))
                        .into_any_element(),
                );
                let d = detail_text.clone();
                actions.push(
                    Button::new("banner-copy")
                        .label("Copy Details")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| app.copy(d.clone(), cx)))
                        .into_any_element(),
                );
            } else if let Some(c) = url.as_deref().and_then(|u| {
                crate::gitcopy::for_report(
                    &f,
                    u,
                    &format::short_source(&repo),
                    "Syncing",
                    crate::gitcopy::Context::Source,
                )
            }) && let Some(step) = c.steps.first()
                && *step != crate::gitcopy::NextStep::TryAgain
            {
                actions.push(self.step_button("banner-step", step, &root, &repo, detail_text, cx));
            }
            actions.push(details("banner-details", cx));
            actions.push(retry("banner-retry", cx));
            out.push(
                self.banner(
                    "banner-sync-failed",
                    Tone::Danger,
                    "circle-x",
                    text,
                    actions,
                    cx,
                )
                .debug_selector(|| "banner-sync-failed".to_owned())
                .into_any_element(),
            );
        }
        // Sync partly failed.
        let failed = self.failed_sources(ws);
        if let Some(b) = crate::banners::partial_banner(&failed, ws.root.is_none(), self.offline) {
            let ty = self.ty();
            let mut body = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().child(b.title.clone()));
            for (i, line) in b.lines.iter().enumerate() {
                let f = failed.iter().find(|f| f.repo == line.repo);
                let detail_text = f
                    .map(|f| {
                        format!(
                            "{}\n{}",
                            f.error.message,
                            f.error.hint.clone().unwrap_or_default()
                        )
                    })
                    .unwrap_or_default();
                body = body.child(
                    div()
                        .id(("partial-line", i))
                        .debug_selector(move || format!("partial-line-{i}"))
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(div().child(line.text.clone()))
                        .child(div().text_color(t.text_secondary).child(line.names.clone()))
                        .when_some(line.step.clone(), |d, step| {
                            d.child(self.step_button(
                                ("partial-step", i),
                                &step,
                                &root,
                                &line.repo,
                                detail_text.clone(),
                                cx,
                            ))
                        }),
                );
            }
            if let Some(more) = &b.more {
                // `Details…` in the overflow line opens Activity.
                let text = more.trim_end_matches("Details…").to_owned();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .child(div().text_color(t.text_secondary).child(text))
                        .child(
                            div()
                                .id("partial-more-details")
                                .debug_selector(|| "partial-more-details".to_owned())
                                .text_color(t.accent)
                                .cursor_pointer()
                                .child("Details…")
                                .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                    app.activity_open = true;
                                    cx.notify();
                                })),
                        ),
                );
            }
            // `Show All` only after this banner's own `Show Affected Skills`.
            let showing = ws.filter.only.is_some()
                && ws.filter.only_from == Some(crate::model::OnlyFrom::PartlyFailed);
            let affected = b.affected.clone();
            let actions = vec![
                Button::new("partial-show")
                    .label(if showing {
                        "Show All"
                    } else {
                        "Show Affected Skills"
                    })
                    .xsmall()
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(ws) = app.current_mut() {
                            ws.filter.only = if showing {
                                None
                            } else {
                                Some(affected.iter().cloned().collect())
                            };
                            ws.filter.only_from =
                                (!showing).then_some(crate::model::OnlyFrom::PartlyFailed);
                            ws.tab = crate::prefs::Tab::Skills;
                        }
                        cx.notify();
                    }))
                    .map(|b| div().debug_selector(|| "partial-show".to_owned()).child(b))
                    .into_any_element(),
                details("partial-details", cx),
                retry("partial-retry", cx),
            ];
            out.push(
                div()
                    .id("banner-partly-failed")
                    .debug_selector(|| "banner-partly-failed".to_owned())
                    .mx_4()
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(t.tone_bg(Tone::Danger))
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(
                        div()
                            .flex_none()
                            .child(icon("circle-x", px(16.), t.tone(Tone::Danger))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(body)
                            .child(div().flex().flex_wrap().gap_2().children(actions)),
                    )
                    .into_any_element(),
            );
        }
        // Offline: one line, no buttons, can't be dismissed.
        if self.offline {
            let k = self.waiting_for_connection(ws);
            let (line, second) = crate::banners::offline_banner(k);
            let mut actions = Vec::new();
            if second.is_some() {
                let names: Vec<String> = failed
                    .iter()
                    .filter(|f| f.unreachable())
                    .flat_map(|f| f.names.clone())
                    .collect();
                actions.push(
                    Button::new("offline-show")
                        .label("Show Them")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if let Some(ws) = app.current_mut() {
                                ws.filter.only = Some(names.iter().cloned().collect());
                                ws.filter.only_from = Some(crate::model::OnlyFrom::Offline);
                                ws.tab = crate::prefs::Tab::Skills;
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            // Two lines, each its own text block; `Show Them` goes with the
            // second.
            let mut text = div().flex().flex_col().gap_1().child(div().child(line));
            if let Some(second) = second {
                text = text.child(
                    div()
                        .debug_selector(|| "banner-offline-second".to_owned())
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(div().child(second))
                        .children(actions),
                );
            }
            out.push(
                self.banner_with(
                    "banner-offline",
                    Tone::Info,
                    "wifi-off",
                    text.into_any_element(),
                    Vec::new(),
                    cx,
                )
                .debug_selector(|| "banner-offline".to_owned())
                .into_any_element(),
            );
        }
        out
    }

    /// *Team checksums missing* (§9.5).
    fn render_checksum_banner(
        &self,
        ws: &Ws,
        b: &crate::banners::ChecksumBanner,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let root = ws.root.clone();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().child(b.title.clone()))
            .child(div().text_color(t.text_secondary).child(b.second.clone()));
        for (i, (repo, label, names)) in b.lines.iter().enumerate() {
            let r = root.clone();
            let repo = repo.clone();
            body = body.child(
                div()
                    .debug_selector(move || format!("checksum-line-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(180.)).flex_none().child(label.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text_secondary)
                            .child(names.clone()),
                    )
                    .child(Button::new(("trust", i)).label("Trust…").xsmall().on_click(
                        cx.listener(move |app, _, _, cx| {
                            app.open_trust(&r, repo.clone(), cx);
                            cx.notify();
                        }),
                    )),
            );
        }
        if b.hidden > 0 {
            body = body.child(
                Button::new("checksum-more")
                    .label(format!("Show {} more", b.hidden))
                    .xsmall()
                    .link()
                    .on_click(cx.listener(|app, _, _, cx| {
                        if let Some(ws) = app.current_mut() {
                            ws.checksum_expanded = true;
                        }
                        cx.notify();
                    })),
            );
        }
        let message = b.message.clone();
        div()
            .id("banner-checksum")
            .debug_selector(|| "banner-checksum".to_owned())
            .mx_4()
            .mt_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(t.tone_bg(Tone::Warn))
            .flex()
            .items_start()
            .gap_2()
            .text_size(ty.secondary())
            .text_color(t.text)
            .child(
                div()
                    .flex_none()
                    .child(icon("shield-question", px(16.), t.tone(Tone::Warn))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(body)
                    .child(
                        div().flex().justify_end().child(
                            Button::new("ask-teammate")
                                .label(
                                    self.copy_label(
                                        "ask-teammate",
                                        "Ask a Teammate (Copy Message)",
                                    ),
                                )
                                .xsmall()
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.copy_from("ask-teammate", message.clone(), cx)
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_skills_tab(
        &self,
        ws: &Ws,
        screen: &SkillsScreen,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let agent = self.agent_for(ws);
        let root = ws.root.clone();
        let data = ws.data.clone();
        let mut col = div().flex().flex_col().flex_1().min_h_0();

        // Summary (§5.2).
        let s = &screen.summary;
        let r_sync = root.clone();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .px_4()
                .pt_3()
                .gap_0p5()
                .text_size(ty.body())
                .text_color(t.text)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().id("summary-first").child(s.first.clone()))
                        .when_some(s.should_load_tooltip.clone(), |d, tooltip| {
                            d.child(div().id("summary-i").child(icon("info", px(14.), t.text_secondary)).tooltip(tip(tooltip)))
                        }),
                )
                .when(!s.second.is_empty() || s.places.is_some(), |d| {
                    d.child(
                        div()
                            .id("summary-second")
                            .text_color(t.text_secondary)
                            .text_size(ty.secondary())
                            .tooltip(tip(
                                "Each loaded skill's name and description are added to the agent's context at startup. This is a rough estimate (about 4 characters per token), not a measurement.",
                            ))
                            .child(format!("{}{}", s.second, s.places.clone().unwrap_or_default())),
                    )
                })
                .when_some(s.pending.clone(), |d, pending| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(ty.secondary())
                            .text_color(t.warn)
                            .child(pending)
                            .child(
                                Button::new("summary-sync")
                                    .label("Sync Now")
                                    .xsmall()
                                    .tooltip(SYNC_TOOLTIP)
                                    .on_click(cx.listener(move |app, _, _, cx| app.sync(&r_sync, false, cx))),
                            ),
                    )
                }),
        );

        // Preview as a teammate (§5.4.1): the downloading line, then the
        // info banner first in the Skills slot.
        let previewing = ws.preview.is_some();
        if let Some(p) = &ws.preview {
            if let Some(what) = &p.downloading {
                col = col.child(
                    div()
                        .debug_selector(|| "preview-downloading".to_owned())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(crate::preview::downloading_text(what))
                        .child(
                            Button::new("preview-download-cancel")
                                .label("Cancel")
                                .xsmall()
                                .link()
                                .on_click(cx.listener(|app, _, _, cx| app.cancel_preview(cx))),
                        ),
                );
            }
            col = col.child(self.render_preview_banner(ws, cx));
        }

        // Not set up (§5.6).
        let is_enabled = self.enabled.iter().any(|a| a.id == agent.id);
        if !is_enabled && !self.enabled.is_empty() && !previewing {
            let id = agent.id;
            let name = agent.display_name;
            col = col.child(self.banner(
                "banner-not-set-up",
                Tone::Info,
                "info",
                format!(
                    "Skillmod isn't placing skills for {name}. This is what {name} would see today. It only gets Skillmod's skills if it happens to read a folder Skillmod uses for your other agents."
                ),
                vec![Button::new("setup-agent").label(format!("Set up {name}")).xsmall()
                    .on_click(cx.listener(move |app, _, _, cx| { app.confirm_agent_toggle(id, true); cx.notify(); }))
                    .into_any_element()],
                cx,
            ));
        }

        // Manifest can't be read (§9.1).
        if let Some(d) = &data {
            for (layer, line, message) in &d.manifests.errors {
                let file = crate::app::file_label(*layer);
                let path = ws
                    .workspace
                    .as_ref()
                    .and_then(|w| w.layer_files(*layer).ok())
                    .map(|f| f.manifest);
                let r = root.clone();
                col = col.child(self.banner(
                    ("banner-manifest", *layer as usize),
                    Tone::Danger,
                    "triangle-alert",
                    format!(
                        "{file} has a problem on line {}: {message}. Skillmod shows what it can and won't change this file until it's fixed.",
                        line.map(|l| l.to_string()).unwrap_or_else(|| "?".to_owned())
                    ),
                    vec![
                        Button::new(("open-manifest", *layer as usize)).label(format!("Open {file}")).xsmall()
                            .on_click(cx.listener(move |_, _, _, cx| { if let Some(p) = &path { cx.open_with_system(p); } }))
                            .into_any_element(),
                        Button::new(("reload-manifest", *layer as usize)).label("Reload").xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| app.reload(&r, true, cx)))
                            .into_any_element(),
                    ],
                    cx,
                ));
            }
        }

        // Team checksums missing (§9.5): one line per source, each with its
        // own Trust…; no Trust All anywhere.
        let waiting = self.waiting_sources(ws);
        if let Some(b) = crate::banners::checksum_banner(&ws.name, &waiting, ws.checksum_expanded)
            .filter(|_| !previewing)
        {
            col = col.child(self.render_checksum_banner(ws, &b, cx));
        }

        // Unverified agent facts (§9.1), dismissible per agent.
        // A quiet single line (full text in the tooltip), and not on an
        // empty list, where it would be the loudest thing on screen.
        let facts = unverified_facts(agent);
        let has_skills = screen.rows().any(|r| r.group != GroupKind::CantInspect);
        if !facts.is_empty() && has_skills && !self.prefs.dismissed_fact_banners.contains(agent.id)
        {
            let id = agent.id;
            let full = format!(
                "Skillmod hasn't checked these facts about {} against its documentation: {}. They may differ in practice.",
                agent.display_name,
                facts.join(", ")
            );
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_4()
                    .pt_2()
                    .min_w_0()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(
                        div()
                            .flex_none()
                            .child(icon("info", px(14.), t.tone(Tone::Info))),
                    )
                    .child(
                        div()
                            .id("facts-line")
                            .flex_shrink()
                            .min_w_0()
                            .truncate()
                            .child(full.clone())
                            .tooltip(tip(full)),
                    )
                    .child(
                        Button::new("facts-details")
                            .label("Details")
                            .xsmall()
                            .link()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.open_agent_facts(id, cx);
                            })),
                    )
                    .child(
                        Button::new("facts-dismiss")
                            .icon(gpui_component::Icon::empty().path(icon_path("x")))
                            .xsmall()
                            .ghost()
                            .tooltip("Dismiss")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.prefs.dismissed_fact_banners.insert(id.to_owned());
                                app.save_prefs();
                                cx.notify();
                            })),
                    ),
            );
        }

        // Info lines (§5.3.1, §5.3.2).
        for (i, line) in screen.info.iter().enumerate() {
            match line {
                InfoLine::ExpectedDuplicates { text, why } => {
                    let why = why.clone();
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_4()
                            .pt_2()
                            .text_size(ty.secondary())
                            .text_color(t.text_secondary)
                            .child(icon("info", px(14.), t.text_secondary))
                            .child(text.clone())
                            .child(
                                div()
                                    .id(("why", i))
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .child("Why?")
                                    .tooltip(tip(why)),
                            ),
                    );
                }
                InfoLine::Symlinks { text } => {
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_4()
                            .pt_2()
                            .text_size(ty.secondary())
                            .text_color(t.text_secondary)
                            .child(icon("info", px(14.), t.text_secondary))
                            .child(text.clone()),
                    );
                }
            }
        }

        // Attention banner (§5.3).
        // The checksum banner above already covers rows waiting for your OK.
        let checksum_banner = !waiting.is_empty() && !previewing;
        let other_attention = screen
            .rows()
            .any(|r| r.attention.is_some() && r.status != RowStatus::WaitingForOk);
        if let Some(a) = screen
            .attention
            .as_ref()
            .filter(|_| !checksum_banner || other_attention)
        {
            let showing = ws.filter.scope == ScopeFilter::NeedsAttention;
            col = col.child(self.banner(
                "attention",
                if a.danger { Tone::Danger } else { Tone::Warn },
                "triangle-alert",
                a.text.clone(),
                vec![
                        Button::new("attention-toggle")
                            .label(if showing {
                                "Show all"
                            } else {
                                "Show only these"
                            })
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                if let Some(ws) = app.current_mut() {
                                    ws.filter.scope = if showing {
                                        ScopeFilter::All
                                    } else {
                                        ScopeFilter::NeedsAttention
                                    };
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    ],
                cx,
            ));
        }

        // Toolbar (§5.4).
        let scope = ws.filter.scope;
        let unavailable = self.preview_unavailable(ws);
        let show_not_loaded = ws.filter.show_not_loaded;
        let this = cx.entity().downgrade();
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .child(
                    div()
                        .w(px(240.))
                        .child(Input::new(&self.filter_input).small().cleanable(true)),
                )
                .child(
                    Button::new("scope-menu")
                        .label(if previewing {
                            "Teammate preview ▾".to_owned()
                        } else {
                            format!("{} ▾", scope.label())
                        })
                        .xsmall()
                        .dropdown_menu(move |menu, _, _| {
                            let mut menu = menu;
                            // While previewing the menu has one item
                            // (§5.4.1).
                            if previewing {
                                let this = this.clone();
                                return menu.item(PopupMenuItem::new("Stop Preview").on_click(
                                    move |_, _, cx| {
                                        this.update(cx, |app, cx| app.stop_preview(cx)).ok();
                                    },
                                ));
                            }
                            for (i, s) in ScopeFilter::MENU.iter().enumerate() {
                                if i == 2 {
                                    menu = menu.separator();
                                }
                                let this = this.clone();
                                let s = *s;
                                menu = menu.item(
                                    PopupMenuItem::new(s.label()).checked(s == scope).on_click(
                                        move |_, _, cx| {
                                            this.update(cx, |app, cx| {
                                                if let Some(ws) = app.current_mut() {
                                                    ws.filter.scope = s;
                                                }
                                                cx.notify();
                                            })
                                            .ok();
                                        },
                                    ),
                                );
                            }
                            menu = menu.separator();
                            let this = this.clone();
                            menu = menu.item(
                                PopupMenuItem::new("Preview as a Teammate    ⌥⌘P")
                                    .disabled(unavailable.is_some())
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |app, cx| app.start_preview(cx)).ok();
                                    }),
                            );
                            // Disabled menu items can't show a tooltip in
                            // gpui-component 0.5.1: the reason is a line.
                            if let Some(reason) = unavailable {
                                menu = menu.label(reason);
                            }
                            menu
                        }),
                )
                .child(
                    Checkbox::new("show-not-loaded")
                        .label("Show skills not loaded")
                        .small()
                        .checked(show_not_loaded)
                        .on_click(cx.listener(|app, checked: &bool, _, cx| {
                            if let Some(ws) = app.current_mut() {
                                ws.filter.show_not_loaded = *checked;
                            }
                            cx.notify();
                        })),
                ),
        );

        // List.
        let mut list = div()
            .id("skill-list")
            .debug_selector(|| "skill-list".to_owned())
            .track_focus(&self.panes.main_focus)
            .track_scroll(&self.panes.list_scroll)
            // A click keeps focusing the window (as before the list had a
            // focus target); the ring is for focus that moved here.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|app, _, window, _| {
                    window.focus(&app.focus);
                    window.prevent_default();
                }),
            )
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .px_2()
            .pb_4()
            .map(|d| self.main_focus_ring(d, &t));
        if let Some(empty) = &screen.empty {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_8()
                    .child(
                        div()
                            .text_size(ty.heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(empty.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(ty.body())
                            .text_color(t.text_secondary)
                            .child(empty.body.clone()),
                    )
                    .child(if previewing {
                        Button::new("empty-stop-preview")
                            .label("Stop Preview")
                            .small()
                            .on_click(cx.listener(|app, _, _, cx| app.stop_preview(cx)))
                    } else {
                        Button::new("empty-add")
                            .label("Add Skills…")
                            .primary()
                            .small()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.open_add_skills(window, cx)),
                            )
                    }),
            );
        }
        for group in &screen.groups {
            if screen.empty.is_some() && group.kind != GroupKind::CantInspect {
                continue;
            }
            let kind = group.kind;
            let collapsed = ws.collapsed.contains(&kind);
            let r_changes = root.clone();
            list = list.child(
                div()
                    .id(("group", kind as usize))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(ty.px(28.))
                    .mt_3()
                    .px_3()
                    .border_b_1()
                    .border_color(t.border)
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |app, _: &ClickEvent, _, cx| app.toggle_group(kind, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .overflow_hidden()
                            .child(icon(
                                if collapsed {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                px(12.),
                                t.text_secondary,
                            ))
                            .child(icon(kind.icon(), px(14.), t.text_secondary))
                            .child(
                                div()
                                    .text_size(ty.group())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text)
                                    .child(kind.title()),
                            )
                            .child(
                                div()
                                    .text_size(ty.secondary())
                                    .text_color(t.text_secondary)
                                    .truncate()
                                    .child(format!("· {}", group.secondary)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(ty.secondary())
                            .text_color(t.text_secondary)
                            .child(group.count_text()),
                    ),
            );
            if kind == GroupKind::Team && data.as_ref().and_then(|d| d.not_committed) == Some(true)
            {
                list = list.child(self.not_committed_line(r_changes, "team-not-committed", cx));
            }
            if collapsed {
                continue;
            }
            if let Some(body) = &group.empty_body
                && group.rows.is_empty()
            {
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(body.clone())
                        .when(!previewing, |d| {
                            d.child(
                                Button::new("team-empty-add")
                                    .label("Add Skills…")
                                    .xsmall()
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.open_add_skills(window, cx)
                                    })),
                            )
                        }),
                );
            }
            for row in &group.rows {
                list = list.child(self.render_row(ws, row, cx));
            }
        }
        if let Some(line) = &screen.hidden_line {
            list = list.child(
                div()
                    .flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(line.clone())
                    .child(
                        div()
                            .id("show-them")
                            .text_color(t.accent)
                            .cursor_pointer()
                            .child("Show them")
                            .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                if let Some(ws) = app.current_mut() {
                                    ws.filter.show_not_loaded = true;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        if let Some(msg) = &screen.no_match {
            let attention = ws.filter.scope == ScopeFilter::NeedsAttention;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_4()
                    .text_size(ty.body())
                    .text_color(t.text_secondary)
                    .child(msg.clone())
                    .child(
                        Button::new("clear-filter")
                            .label(if attention {
                                "Show All"
                            } else {
                                "Clear Filter"
                            })
                            .xsmall()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.clear_filter(window, cx)),
                            ),
                    ),
            );
        }
        col.child(list)
    }

    /// Clears the filter (Esc / Clear Filter / Show All).
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ws) = self.current_mut() {
            ws.filter.query.clear();
            ws.filter.scope = ScopeFilter::All;
        }
        self.filter_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        cx.notify();
    }

    fn not_committed_line(
        &self,
        root: Root,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .text_size(ty.secondary())
            .text_color(t.text_secondary)
            .child(div().size(px(6.)).rounded_full().bg(t.accent))
            .child("Not committed yet — teammates don't have these changes.")
            .child(
                Button::new(id)
                    .label("Show Changes")
                    .xsmall()
                    .link()
                    .on_click(cx.listener(move |app, _, _, cx| app.show_changes(&root, cx))),
            )
    }

    fn row_actions(&self, ws: &Ws, row: &Row) -> Vec<ActionItem> {
        self.inspector_for(ws, row)
            .map(|m| m.actions)
            .unwrap_or_default()
    }

    fn render_row(&self, ws: &Ws, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let selected = ws.selected.as_deref() == Some(row.key.as_str());
        let key = row.key.clone();
        let key2 = row.key.clone();
        let status_color = t.tone(row.status.tone());
        let name_color = if row.status.dimmed() {
            t.text_secondary
        } else {
            t.text
        };
        // Descriptions hide below 640 px main-pane width (§5.5), live while
        // a divider moves.
        let narrow = self.main_width < 640.;
        self.panes.drawn.borrow_mut().descriptions = Some(!narrow);
        let actions = self.row_actions(ws, row);
        let actions_menu = actions.clone();
        let this = cx.entity().downgrade();
        let this2 = this.clone();
        let open = actions
            .iter()
            .find(|a| matches!(a.action, UiAction::OpenSkillMd { .. }))
            .cloned();
        let mut right = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_none()
            .max_w(px(360.))
            .overflow_hidden()
            .text_size(ty.secondary())
            .text_color(t.tone(row.right_tone));
        if let Some(i) = row.right_icon {
            right = right.child(icon(i, px(12.), t.text_secondary));
        }
        right = right.child(div().truncate().child(row.right.clone()));
        for (text, tone, ic) in &row.suffixes {
            if let Some(ic) = ic {
                right = right.child(icon(ic, px(12.), t.tone(*tone)));
            }
            right = right.child(
                div()
                    .flex_none()
                    .text_color(t.tone(*tone))
                    .child(text.clone()),
            );
        }
        let right = match &row.right_tooltip {
            Some(tt) => div()
                .id(SharedString::from(format!("rt-{}", row.key)))
                .child(right)
                .tooltip(tip(tt.clone()))
                .into_any_element(),
            None => right.into_any_element(),
        };
        let selector = format!("row-{}", row.name);
        div()
            .id(SharedString::from(format!("row-{}", row.key)))
            .debug_selector(move || selector.clone())
            .group("row")
            .flex()
            .items_center()
            .gap_2()
            .h(ty.row())
            .px_3()
            .rounded(px(4.))
            .text_size(ty.body())
            .cursor_pointer()
            .when(selected, |d| d.bg(t.bg_selected))
            .when(!selected, |d| d.hover(|s| s.bg(t.bg_hover)))
            // The row already shows name, status and place; the tooltip
            // only adds the full description, which the row truncates.
            .when_some(
                row.description.clone().filter(|d| !d.is_empty()),
                |d, text| d.tooltip(tip(text)),
            )
            // Turned off: clearly set apart from loaded rows.
            .when(row.status == RowStatus::TurnedOff, |d| d.opacity(0.6))
            .on_click(cx.listener(move |app, e: &ClickEvent, window, cx| {
                app.select_row(Some(key.clone()), cx);
                if e.click_count() >= 2
                    && let Some(open) = &open
                {
                    app.perform(open.action.clone(), window, cx);
                }
            }))
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .when_some(row.status.icon(), |d, i| {
                        d.child(icon(i, px(14.), status_color))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(200.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(name_color)
                    .when(row.italic, |d| d.italic())
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .when(!narrow, |d| {
                        d.child(row.description.clone().unwrap_or_default())
                    }),
            )
            .child(right)
            .child(
                div()
                    .w(px(24.))
                    .flex_none()
                    .invisible()
                    .group_hover("row", |s| s.visible())
                    .when(selected, |d| d.visible())
                    .when(!actions.is_empty(), |d| {
                        d.child(
                            Button::new(SharedString::from(format!("more-{}", key2)))
                                .icon(gpui_component::Icon::empty().path(icon_path("ellipsis")))
                                .ghost()
                                .xsmall()
                                .tooltip(
                                    crate::a11y::IconButton::MoreActions(row.name.clone())
                                        .tooltip(),
                                )
                                .dropdown_menu_with_anchor(
                                    gpui::Corner::TopRight,
                                    move |menu, _, _| {
                                        Self::menu_items(menu, &actions_menu, this.clone())
                                    },
                                ),
                        )
                    }),
            )
            .map(|d| {
                if actions.is_empty() {
                    // Read-only rows (the teammate preview) have no menu.
                    d.into_any_element()
                } else {
                    d.context_menu(move |menu, _, _| {
                        Self::menu_items(menu, &actions, this2.clone())
                    })
                    .into_any_element()
                }
            })
    }

    // ------------------------------------------------------------------
    // Inspector (§5.8)

    /// Inspector model for a row of a workspace.
    pub fn inspector_for(&self, ws: &Ws, row: &Row) -> Option<InspectorModel> {
        let data = ws.data.as_ref()?;
        let agent = self.agent_for(ws);
        let kind = ws.kind();
        let rows = self.all_rows(ws, agent);
        if let Some(p) = &ws.preview {
            // Read-only (§5.4.1): no actions and no fix buttons.
            let preview = p.data()?;
            let view = preview
                .views
                .iter()
                .find(|v| v.view.agent.as_str() == agent.id)?;
            let team = crate::preview::team_only(&data.manifests);
            let mut m = inspector(
                &InspectorInput {
                    ws: &kind,
                    home: &self.home,
                    agent,
                    enabled: &self.enabled,
                    view,
                    all_views: &preview.views,
                    manifests: &team,
                    rows: &rows,
                },
                row,
            );
            m.actions.clear();
            m.card.fix = None;
            return Some(m);
        }
        let view = data.view(agent.id)?;
        Some(inspector(
            &InspectorInput {
                ws: &kind,
                home: &self.home,
                agent,
                enabled: &self.enabled,
                view,
                all_views: &data.views,
                manifests: &data.manifests,
                rows: &rows,
            },
            row,
        ))
    }

    fn render_inspector(&self, ws: &Ws, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let agent = self.agent_for(ws);
        let row = ws
            .selected
            .as_ref()
            .and_then(|k| self.all_rows(ws, agent).into_iter().find(|r| &r.key == k));
        let slide_over = self.narrow;
        let shell = div()
            .id("inspector")
            .debug_selector(|| "pane-inspector".to_owned())
            .track_focus(&self.panes.inspector_pane)
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(t.bg_window)
            .overflow_y_scroll();
        // Docked, `✕` hides the inspector (like ⌘I); as a slide-over it
        // closes it for this selection (like Esc).
        let close = Button::new("inspector-close")
            .icon(gpui_component::Icon::empty().path(icon_path("x")))
            .ghost()
            .xsmall()
            .tooltip(if slide_over {
                "Close (Esc)"
            } else {
                "Close (⌘I)"
            })
            .on_click(cx.listener(move |app, _, window, cx| {
                if slide_over {
                    app.close_slide_over();
                    cx.notify();
                } else {
                    app.set_inspector_hidden(true, true, window, cx);
                }
            }));
        let Some(row) = row else {
            let msg = ws.selection_note.clone().or_else(|| {
                ws.selected.is_some().then(|| match &ws.selected_hint {
                    Some((name, _)) => format!("\"{name}\" is no longer here."),
                    None => "This skill is no longer here.".to_owned(),
                })
            });
            return shell
                .p_4()
                .child(div().flex().justify_end().child(close))
                .child(
                    div()
                        .text_size(ty.body())
                        .text_color(t.text_secondary)
                        .child(msg.unwrap_or_else(|| {
                            "Select a skill to see where it comes from.".to_owned()
                        })),
                )
                .into_any_element();
        };
        let Some(m) = self.inspector_for(ws, &row) else {
            return shell.into_any_element();
        };
        let this = cx.entity().downgrade();
        let section = |title: String| {
            div()
                .mt_4()
                .text_size(ty.group())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_secondary)
                .child(title)
        };
        let mut body = div().flex().flex_col().p_4().gap_1().min_w_0();
        body = body.child(
            div()
                .flex()
                .justify_between()
                .items_start()
                .child(
                    div()
                        .text_size(ty.heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(m.name.clone()),
                )
                .child(close),
        );
        if let Some(d) = &m.description {
            body = body.child(
                div()
                    .text_size(ty.body())
                    .text_color(t.text_secondary)
                    .child(d.clone()),
            );
        }
        // The list's filter hides this skill: say so instead of showing a
        // selection the list doesn't have.
        let filtered_out = self
            .screen_for(ws, agent, &ws.filter)
            .is_some_and(|s| !s.rows().any(|r| r.key == row.key));
        if filtered_out {
            body = body.child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(icon("eye-off", px(12.), t.text_secondary))
                    .child("Hidden in the list by the filter.")
                    .child(
                        Button::new("inspector-clear-filter")
                            .label("Clear Filter")
                            .xsmall()
                            .link()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.clear_filter(window, cx)),
                            ),
                    ),
            );
        }
        // Status card.
        let card = &m.card;
        let mut card_el = div()
            .mt_3()
            .p_3()
            .rounded(px(8.))
            .bg(if card.tone == Tone::Ok {
                t.bg_hover
            } else {
                t.tone_bg(card.tone)
            })
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .min_w_0()
                    .text_size(ty.body())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text)
                    .child(div().flex_none().mt(px(1.)).child(icon(
                        card.icon,
                        px(16.),
                        t.tone(card.tone),
                    )))
                    .child(div().flex_1().min_w_0().child(card.title.clone())),
            );
        for p in &card.body {
            card_el = card_el.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(p.clone()),
            );
        }
        for b in &card.bullets {
            card_el = card_el.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(format!("• {b}")),
            );
        }
        if let Some((rule, tt)) = &card.rule {
            card_el = card_el.child(
                div()
                    .flex()
                    .gap_1()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(div().flex_1().min_w_0().child(rule.clone()))
                    .child(
                        div()
                            .id("rule-i")
                            .child(icon("info", px(12.), t.text_secondary))
                            .tooltip(tip(tt.clone())),
                    ),
            );
        }
        if let Some(note) = &card.unknown_fact {
            card_el = card_el.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(note.clone()),
            );
        }
        if let Some(fix) = &card.fix {
            let action = fix.action.clone();
            card_el = card_el.child(
                div().mt_1().child(
                    Button::new("card-fix")
                        .label(fix.label.clone())
                        .small()
                        .primary()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.perform(action.clone(), window, cx)
                        })),
                ),
            );
        }
        body = body.child(card_el);

        // Who gets it.
        body = body
            .child(section("WHO GETS IT".to_owned()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ty.body())
                    .text_color(t.text)
                    .child(icon(m.who.0.icon(), px(14.), t.text_secondary))
                    .child(m.who.0.label()),
            )
            .child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(m.who.1.clone()),
            );
        if let Some(note) = &m.found_note {
            body = body.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(note.clone()),
            );
        }

        // Comes from.
        if let Some(c) = &m.comes_from {
            body = body.child(section("COMES FROM".to_owned()));
            body = body.child(
                div()
                    .id("comes-title")
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(ty.body())
                    .text_color(t.text)
                    .when(c.local_note.is_some(), |d| {
                        d.child(icon("pencil", px(12.), t.text_secondary))
                    })
                    .child(c.title.clone())
                    .tooltip(tip(c.identity.clone())),
            );
            if let Some(note) = &c.local_note {
                body = body.child(
                    div()
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(note.clone()),
                );
            }
            if let Some(url) = &c.url {
                let u = url.clone();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(ty.secondary())
                        .font_family(MONO)
                        .text_color(t.text_secondary)
                        .child(div().truncate().child(url.clone()))
                        .child(
                            Button::new("copy-url")
                                .icon(gpui_component::Icon::empty().path(icon_path("copy")))
                                .ghost()
                                .xsmall()
                                .tooltip(crate::a11y::IconButton::CopyGitUrl.tooltip())
                                .on_click(
                                    cx.listener(move |app, _, _, cx| app.copy(u.clone(), cx)),
                                ),
                        )
                        .when(c.version.is_some() && ws.preview.is_none(), |d| {
                            let repo = c.identity.clone();
                            d.child(
                                Button::new("change-url")
                                    .label("Change…")
                                    .link()
                                    .xsmall()
                                    .tooltip("Change Git URL…")
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let root = app.selected.clone();
                                        let layer = app.declaring_layer(&root, &repo);
                                        app.open_change_url(
                                            &root,
                                            repo.clone(),
                                            layer,
                                            None,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                );
            }
            if let Some(f) = &c.folder {
                body = body.child(kv("Folder", f.clone(), &t, &ty));
            }
            if let Some(v) = &c.version {
                let mut line = div()
                    .id("version-line")
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(div().w(px(64.)).child("Version"))
                    .child(div().font_family(MONO).text_color(t.text).child(
                        if c.after_sync.is_some() {
                            format!("{v} in place now")
                        } else {
                            v.clone()
                        },
                    ));
                if let Some(tt) = &c.version_tooltip {
                    line = line.tooltip(tip(tt.clone()));
                }
                body = body.child(line);
                if let Some(after) = c.after_sync.as_ref().filter(|_| ws.preview.is_none()) {
                    let r = ws.root.clone();
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(ty.secondary())
                            .text_color(t.warn)
                            .child(after.clone())
                            .child(
                                Button::new("after-sync")
                                    .label("Sync Now")
                                    .xsmall()
                                    .tooltip(SYNC_TOOLTIP)
                                    .on_click(
                                        cx.listener(move |app, _, _, cx| app.sync(&r, false, cx)),
                                    ),
                            ),
                    );
                }
            }
        }

        // Previewing: the status card, Who gets it, and Comes from only.
        if ws.preview.is_some() {
            body = body.child(
                div()
                    .debug_selector(|| "inspector-preview-off".to_owned())
                    .mt_4()
                    .pt_3()
                    .border_t_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(crate::preview::ACTIONS_OFF)
                    .child(
                        Button::new("inspector-stop-preview")
                            .label("Stop Preview")
                            .xsmall()
                            .on_click(cx.listener(|app, _, _, cx| app.stop_preview(cx))),
                    ),
            );
            return shell.child(body).into_any_element();
        }
        if let Some((heading, path, link)) = &m.reads {
            body = body.child(section(heading.clone()));
            body = body.child(
                div()
                    .text_size(ty.secondary())
                    .font_family(MONO)
                    .text_color(t.text)
                    .child(path.clone()),
            );
            if let Some(l) = link {
                body = body.child(
                    div()
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(l.clone()),
                );
            }
            if m.downloaded_copy
                && let Some(local) = m
                    .actions
                    .iter()
                    .find(|a| matches!(a.action, UiAction::UseLocalFolder { .. }))
            {
                let action = local.action.clone();
                body = body.child(
                    div().mt_1().child(
                        Button::new("local-to-edit")
                            .label("Use a Local Folder to Edit…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.perform(action.clone(), window, cx)
                            })),
                    ),
                );
            }
        }
        if let Some(cost) = &m.cost {
            body = body.child(section("STARTUP COST".to_owned())).child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(icon("gauge", px(12.), t.text_secondary))
                    .child(cost.clone()),
            );
        }
        if !m.other_agents.is_empty() {
            body = body.child(section("OTHER AGENTS".to_owned()));
            for (a, s) in &m.other_agents {
                body = body.child(
                    div()
                        .flex()
                        .text_size(ty.secondary())
                        .child(div().w(px(120.)).text_color(t.text).child(a.clone()))
                        .child(div().text_color(t.text_secondary).child(s.clone())),
                );
            }
        }
        if let Some(c) = &m.comparison {
            body = body.child(section(c.title.clone()));
            let rows = [
                ("", &c.status),
                ("Who gets it", &c.who),
                ("Comes from", &c.from),
                ("Where", &c.place),
            ];
            // Not a resizable split (§5.8.3): it follows the inspector's
            // width. The label column fits its longest label; the value
            // columns share the rest equally and wrap. When each would be
            // narrower than 120 px it stacks, one block per skill.
            let ts = self.prefs.text_scale;
            let label_w = f32::from(ty.px(76.));
            let chrome = 48. * ts;
            let stacked = crate::layout::comparison_stacks(width, label_w, chrome, ts);
            if stacked {
                for (col, side) in [0usize, 1].into_iter().enumerate() {
                    let heading = if side == 0 { &c.status.0 } else { &c.status.1 };
                    let mut block = div()
                        .debug_selector(move || format!("cmp-block-{col}"))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .mt_1()
                        .text_size(ty.secondary())
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .child(heading.clone()),
                        );
                    for (label, (a, b)) in rows.iter().skip(1) {
                        let v = if side == 0 { a } else { b };
                        if v.is_empty() {
                            continue;
                        }
                        block = block.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(ty.px(76.))
                                        .flex_none()
                                        .text_color(t.text_secondary)
                                        .child(*label),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(t.text)
                                        .child(v.to_string()),
                                ),
                        );
                    }
                    body = body.child(block);
                }
            } else {
                for (label, (a, b)) in rows {
                    if a.is_empty() && b.is_empty() {
                        continue;
                    }
                    let first = label.is_empty();
                    body = body.child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(ty.secondary())
                            .child(
                                div()
                                    .w(ty.px(76.))
                                    .flex_none()
                                    .text_color(t.text_secondary)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .when(first, |d| d.debug_selector(|| "cmp-col-0".to_owned()))
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(t.text)
                                    .child(a.clone()),
                            )
                            .child(
                                div()
                                    .when(first, |d| d.debug_selector(|| "cmp-col-1".to_owned()))
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(t.text)
                                    .child(b.clone()),
                            ),
                    );
                }
            }
            body = body.child(
                div()
                    .flex()
                    .gap_1()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(
                        div()
                            .w(ty.px(76.))
                            .flex_none()
                            .text_color(t.text_secondary)
                            .child("Rule"),
                    )
                    .child(div().flex_1().child(c.rule.0.clone()))
                    .when_some(c.rule.1.clone(), |d, tt| {
                        d.child(
                            div()
                                .id("cmp-rule-i")
                                .child(icon("info", px(12.), t.text_secondary))
                                .tooltip(tip(tt)),
                        )
                    }),
            );
            let mut fixes = div().flex().flex_wrap().gap_2().mt_1();
            for (i, f) in c.fixes.iter().enumerate() {
                let action = f.action.clone();
                fixes = fixes.child(
                    Button::new(("cmp-fix", i))
                        .label(f.label.clone())
                        .xsmall()
                        .when(f.destructive, |b| b.danger())
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.perform(action.clone(), window, cx)
                        })),
                );
            }
            body = body.child(fixes);
            if let Some(n) = &c.no_fix {
                body = body.child(
                    div()
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(n.clone()),
                );
            }
        }

        // Footer actions.
        // The card's fix button isn't repeated in the footer.
        let footer_actions: Vec<ActionItem> = m
            .actions
            .iter()
            .filter(|a| m.card.fix.as_ref().is_none_or(|f| f.action != a.action))
            .cloned()
            .collect();
        if !footer_actions.is_empty() {
            let buttons: Vec<ActionItem> = footer_actions
                .iter()
                .filter(|a| !a.destructive)
                .take(2)
                .cloned()
                .collect();
            let rest: Vec<ActionItem> = footer_actions
                .iter()
                .filter(|a| !buttons.contains(a))
                .cloned()
                .collect();
            let mut footer = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .mt_4()
                .pt_3()
                .border_t_1()
                .border_color(t.border);
            for (i, b) in buttons.iter().enumerate() {
                let action = b.action.clone();
                let mut button = Button::new(("footer", i))
                    .label(b.label.clone())
                    .small()
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.perform(action.clone(), window, cx)
                    }));
                if let Some(d) = &b.detail {
                    button = button.tooltip(d.clone());
                }
                footer = footer.child(button);
            }
            if !rest.is_empty() {
                footer = footer.child(
                    Button::new("footer-more")
                        .icon(gpui_component::Icon::empty().path(icon_path("ellipsis")))
                        .small()
                        .tooltip(format!("More actions for {}", m.name))
                        .dropdown_menu_with_anchor(gpui::Corner::TopRight, move |menu, _, _| {
                            Self::menu_items(menu, &rest, this.clone())
                        }),
                );
            }
            body = body.child(footer);
        }
        if let Some(note) = &m.footer_note {
            body = body.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child(note.clone()),
            );
        }
        if !m.technical.is_empty() {
            // Collapsed by default (§5.8.5); the choice is remembered.
            let open = self.prefs.technical_open;
            body = body.child(
                div()
                    .id("technical-toggle")
                    .mt_4()
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(ty.group())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_secondary)
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        px(12.),
                        t.text_secondary,
                    ))
                    .child("TECHNICAL DETAILS")
                    .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                        app.prefs.technical_open = !app.prefs.technical_open;
                        app.save_prefs();
                        cx.notify();
                    })),
            );
        }
        if !m.technical.is_empty() && self.prefs.technical_open {
            for (k, v) in &m.technical {
                let v2 = v.clone();
                body = body.child(
                    div()
                        .id(SharedString::from(format!("tech-{k}")))
                        .flex()
                        .gap_2()
                        .text_size(ty.secondary())
                        .font_family(MONO)
                        .cursor_pointer()
                        .tooltip(tip("Click to copy"))
                        .on_click(
                            cx.listener(move |app, _: &ClickEvent, _, cx| app.copy(v2.clone(), cx)),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .flex_none()
                                .text_color(t.text_secondary)
                                .child(k.clone()),
                        )
                        .child(div().flex_1().min_w_0().text_color(t.text).child(v.clone())),
                );
            }
        }
        shell.child(body).into_any_element()
    }

    // ------------------------------------------------------------------
    // Toasts, top bar

    fn render_toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let mut col = div().flex().flex_col().gap_2().items_center();
        for toast in &self.toasts {
            let mut row = div()
                .flex()
                .items_center()
                .gap_3()
                .max_w(px(640.))
                .px_4()
                .py_2()
                .rounded(px(8.))
                .bg(t.bg_raised)
                .border_1()
                .border_color(t.border)
                .shadow_lg()
                .text_size(ty.body())
                .text_color(t.text)
                .child(div().flex_1().min_w_0().child(toast.text.clone()));
            // Buttons stay inside the box: the text wraps, the buttons
            // don't shrink.
            let mut buttons = div().flex_none().flex().items_center().gap_1();
            for (i, a) in toast.actions.iter().enumerate() {
                let id = toast.id;
                let action = a.clone();
                buttons = buttons.child(
                    Button::new(SharedString::from(format!("toast-{id}-{i}")))
                        .label(a.label())
                        .xsmall()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.run_toast_action(id, action.clone(), window, cx)
                        })),
                );
            }
            row = row.child(buttons);
            col = col.child(row);
        }
        col
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let running = self
            .activity
            .iter()
            .any(|a| a.state == ActivityState::Running);
        let failed = self.workspaces.iter().any(|w| w.failure().is_some());
        let can_undo = self
            .current()
            .and_then(|w| w.undo.last())
            .map(|u| u.label.clone());
        // Title-bar pane toggles (§4.1): the visible way back to a pane
        // collapsed by dragging.
        let sidebar_on = self.sidebar_on();
        let _ = sidebar_on;
        let sidebar_toggle = Button::new("toggle-sidebar")
            .icon(gpui_component::Icon::empty().path(icon_path("panel-left")))
            .ghost()
            .xsmall()
            .tooltip(self.sidebar_toggle_button().tooltip())
            .on_click(cx.listener(|app, _, window, cx| app.toggle_sidebar(window, cx)));
        let sources = !self.inspector_toggle_enabled();
        let inspector_tip = self.inspector_toggle_tooltip();
        let inspector_toggle = div()
            .id("toggle-inspector-wrap")
            .debug_selector(|| "toggle-inspector".to_owned())
            .when(sources, |d| d.tooltip(tip(inspector_tip.clone())))
            .child(
                Button::new("toggle-inspector")
                    .icon(gpui_component::Icon::empty().path(icon_path("panel-right")))
                    .ghost()
                    .xsmall()
                    .disabled(sources)
                    // Last in the window's Tab order (§13.3).
                    .tab_index(1)
                    .when(!sources, |b| b.tooltip(inspector_tip.clone()))
                    .on_click(cx.listener(|app, _, window, cx| app.toggle_inspector(window, cx))),
            )
            .relative()
            // A skill is selected but the inspector is hidden or closed
            // (decision 25): an accent dot; nothing opens by itself.
            .when(!sources && self.inspector_dot().is_some(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "inspector-dot".to_owned())
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.accent),
                )
            });
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_3()
            .border_b_1()
            .border_color(t.border)
            .bg(t.bg_sidebar)
            .child(
                div()
                    .debug_selector(|| "toggle-sidebar".to_owned())
                    .child(sidebar_toggle),
            )
            .child(div().flex_1())
            .child(
                Button::new("top-undo")
                    .icon(gpui_component::Icon::empty().path(icon_path("undo-2")))
                    .ghost()
                    .xsmall()
                    .disabled(can_undo.is_none())
                    .tooltip(
                        can_undo
                            .map(|l| format!("Undo {l} (⌘Z)"))
                            .unwrap_or_else(|| "Nothing to undo".to_owned()),
                    )
                    .on_click(cx.listener(|app, _, _, cx| app.undo(cx))),
            )
            .child(
                Button::new("top-activity")
                    .label("Activity")
                    .icon(gpui_component::Icon::empty().path(icon_path(if running {
                        "loader-circle"
                    } else {
                        "activity"
                    })))
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.activity_open = !app.activity_open;
                        cx.notify();
                    })),
            )
            .when(failed, |d| {
                d.child(div().size(px(6.)).rounded_full().bg(t.danger))
            })
            .child(
                div()
                    .id("top-search")
                    .flex()
                    .items_center()
                    .gap_2()
                    .w(px(200.))
                    .h(px(24.))
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg_window)
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|app, _: &ClickEvent, window, cx| app.open_palette(window, cx)),
                    )
                    .child(icon("search", px(12.), t.text_secondary))
                    .child("Search…")
                    .child(div().ml_auto().child("⌘K")),
            )
            .child(
                Button::new("top-settings")
                    .icon(gpui_component::Icon::empty().path(icon_path("settings")))
                    .ghost()
                    .xsmall()
                    .tooltip("Settings (⌘,)")
                    .on_click(cx.listener(|app, _, _, cx| {
                        let tab = app.settings.tab;
                        app.open_settings(tab, cx);
                    })),
            )
            .child(inspector_toggle)
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let Some(ws) = self.current() else {
            return div().into_any_element();
        };
        if ws.missing {
            let root = ws.root.clone().unwrap_or_default();
            let r2 = root.clone();
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_size(ty.heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(format!("Can't find {}", ws.name)),
                )
                .child(
                    div()
                        .text_size(ty.body())
                        .text_color(t.text_secondary)
                        .child(format!(
                            "{} was moved or deleted.",
                            format::path_display(&root, Some(&self.home))
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(Button::new("locate").label("Locate…").small().on_click(
                            cx.listener(|app, _, window, cx| app.prompt_add_repository(window, cx)),
                        ))
                        .child(
                            Button::new("stop-watching-missing")
                                .label("Stop Watching")
                                .small()
                                .on_click(
                                    cx.listener(move |app, _, _, cx| app.stop_watching(&r2, cx)),
                                ),
                        ),
                )
                .into_any_element();
        }
        let mut main = div()
            .debug_selector(|| "pane-main".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .h_full()
            .bg(t.bg_window);
        main = main.child(self.render_header(ws, cx));
        // Workspace slot (§9.1): Sync failed, Sync partly failed, Offline.
        for banner in self.render_workspace_banners(ws, cx) {
            main = main.child(banner);
        }
        if self.first_add_note && ws.root.is_some() {
            let dirs = crate::sheets::placement_dirs(&self.enabled).join(" and ");
            main = main.child(self.banner(
                "first-add-note",
                Tone::Info,
                "info",
                format!(
                    "Skillmod puts links to skills in {dirs} and lists them in .git/info/exclude so they're never committed. Your team's .gitignore isn't changed."
                ),
                vec![Button::new("got-it").label("Got It").xsmall()
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.first_add_note = false;
                        app.prefs.first_add_note_dismissed = true;
                        app.save_prefs();
                        cx.notify();
                    }))
                    .into_any_element()],
                cx,
            ));
        }
        if ws.root.is_none() && !self.prefs.user_note_dismissed {
            main = main.child(self.banner(
                "user-note",
                Tone::Info,
                "globe",
                "Skills here are available to your agents in every repository, even ones without skill.mod. Repositories can't turn them off.",
                vec![Button::new("user-note-dismiss").icon(gpui_component::Icon::empty().path(icon_path("x"))).xsmall().ghost().tooltip("Dismiss")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.prefs.user_note_dismissed = true;
                        app.save_prefs();
                        cx.notify();
                    }))
                    .into_any_element()],
                cx,
            ));
        }
        main = main.child(self.render_tabs(ws, cx));
        match ws.tab {
            Tab::Sources => {
                main = main.child(self.render_sources(ws, cx));
            }
            Tab::Skills => {
                if self.enabled.is_empty() && self.sheet.as_ref().is_none_or(|s| !s.is_welcome()) {
                    // §5.7 No agents enabled.
                    main = main.child(
                        div().flex().flex_col().items_center().gap_2().py_8()
                            .child(div().text_size(ty.heading()).font_weight(FontWeight::SEMIBOLD).text_color(t.text).child("Choose the agents you use"))
                            .child(div().text_size(ty.body()).text_color(t.text_secondary).child("Skillmod places skills in the folders your coding agents read. Pick at least one agent to see what it loads."))
                            .child(Button::new("choose-agents").label("Choose Agents…").primary().small()
                                .on_click(cx.listener(|app, _, _, cx| app.open_settings(crate::settings::SettingsTab::Agents, cx)))),
                    );
                } else {
                    main = main.child(self.render_agent_bar(ws, cx));
                    if let Some(e) = &ws.load_error {
                        let r = ws.root.clone();
                        main = main.child(self.banner(
                            "view-error",
                            Tone::Danger,
                            "circle-x",
                            format!(
                                "Couldn't work out what {} sees. {e}",
                                self.agent_for(ws).display_name
                            ),
                            vec![
                                    Button::new("try-again")
                                        .label("Try Again")
                                        .xsmall()
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.reload(&r, false, cx)
                                        }))
                                        .into_any_element(),
                                ],
                            cx,
                        ));
                    }
                    match self.current_screen() {
                        Some(screen) => main = main.child(self.render_skills_tab(ws, &screen, cx)),
                        None if ws.preview.is_some() => {
                            main = main.child(self.render_preview_pending(ws, cx))
                        }
                        None => {
                            main = main.child(
                                div()
                                    .px_4()
                                    .pt_3()
                                    .text_size(ty.body())
                                    .text_color(t.text_secondary)
                                    .child("Reading skills…"),
                            )
                        }
                    }
                }
            }
        }
        main.into_any_element()
    }
}

fn kv(k: &str, v: String, t: &Tokens, ty: &Type) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(ty.secondary())
        .text_color(t.text_secondary)
        .child(div().w(px(64.)).child(k.to_owned()))
        .child(
            div()
                .font_family(MONO)
                .text_color(t.text)
                .truncate()
                .child(v),
        )
}

impl Render for SkillmodApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        *self.panes.drawn.borrow_mut() = crate::divider::Drawn::default();
        // Keep shortcuts working after a sheet or popover closes: focus
        // returns to the window when nothing inside it holds focus.
        if !self.focus.contains_focused(window, cx) {
            let inside_overlay = self.sheet.is_some() || self.palette_open;
            if !inside_overlay || window.focused(cx).is_none() {
                window.focus(&self.focus);
            }
        }
        if let Some(path) = self.pending_open.take() {
            self.add_repository(&path, window, cx);
        }
        // Text size applies to this window even when Settings changed it.
        window.set_rem_size(px(16.0 * self.prefs.text_scale));
        // Announcements queued since the last frame (§13.5).
        self.announce_sheet_error();
        self.announce_sheet_lookup();
        self.pump_announcements(cx);
        // Edit ▸ Undo / Redo name the edit, as the palette does (F17); View
        // names what the pane toggles will do (§4.1.4).
        let t = Tokens::current(cx);
        let width = f32::from(window.viewport_size().width);
        let (target, shown) = self.frame_fit(width);
        self.narrow = target.slide_over;
        self.main_width = shown.main;
        let menu = crate::actions::MenuState {
            undo: self
                .current()
                .and_then(|w| w.undo.last())
                .map(|u| u.label.clone()),
            redo: self
                .current()
                .and_then(|w| w.redo.last())
                .map(|u| u.label.clone()),
            sidebar_shown: self.sidebar_on(),
            inspector_shown: self.inspector_on(),
            slide_over_open: self.slide_over_open(),
            previewing: self.previewing(),
            hooks: self.current_hooks_state(),
        };
        if menu != self.menu_state {
            cx.set_menus(crate::actions::menus_with(&menu));
            self.menu_state = menu;
        }
        // A pane (or divider) that holds focus and isn't drawn this frame
        // gives focus to the main pane (§4.1.3), whatever hid it: a toggle,
        // a tab switch, the selection going away, Reset, a narrower window.
        let review_open = self
            .sheet
            .as_ref()
            .and_then(|s| s.review_diff())
            .is_some_and(|(_, f)| f.is_some());
        let p = &self.panes;
        if (shown.sidebar < 0.5
            && (p.sidebar_focus.is_focused(window) || p.sidebar_pane.contains_focused(window, cx)))
            || (shown.inspector < 0.5
                && (p.inspector_focus.is_focused(window)
                    || p.inspector_pane.contains_focused(window, cx)))
            || (!review_open && p.review_focus.is_focused(window))
        {
            if !self.overlay_open() {
                self.focus_main(window);
            } else {
                window.focus(&self.focus);
            }
        }
        self.main_focused = self.panes.main_focus.is_focused(window);
        // Shown when a skill is selected, unless hidden (§4.1); kept while
        // it animates out.
        let inspector = if shown.inspector >= 0.5 {
            self.current()
                .map(|ws| self.render_inspector(ws, shown.inspector, cx))
        } else {
            None
        };
        let mut root = div()
            .id("skillmod-root")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(t.bg_window)
            .text_color(t.text)
            .font_family(".SystemUIFont")
            .on_action(
                cx.listener(|app, _: &CommandPalette, window, cx| app.open_palette(window, cx)),
            )
            .on_action(cx.listener(|app, _: &AddRepository, window, cx| {
                app.prompt_add_repository(window, cx)
            }))
            .on_action(cx.listener(|app, _: &AddSkills, window, cx| {
                // Read-only while previewing as a teammate (§5.4.1).
                if !app.previewing() {
                    app.open_add_skills(window, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &SyncNow, _, cx| {
                let r = app.selected.clone();
                app.sync(&r, false, cx)
            }))
            .on_action(cx.listener(|app, _: &SyncAll, _, cx| app.sync_all(cx)))
            .on_action(cx.listener(|app, _: &CheckForUpdates, _, cx| app.check_updates(cx)))
            .on_action(cx.listener(|app, _: &VerifySkills, _, cx| app.open_verify(cx)))
            .on_action(cx.listener(|app, _: &FocusFilter, window, cx| {
                app.set_tab(Tab::Skills, cx);
                app.filter_input.update(cx, |i, cx| i.focus(window, cx));
            }))
            .on_action(
                cx.listener(|app, _: &ToggleInspector, window, cx| {
                    app.toggle_inspector(window, cx)
                }),
            )
            .on_action(cx.listener(|app, _: &ResetLayout, _, cx| app.reset_layout(cx)))
            .on_action(cx.listener(|app, _: &Agent1, _, cx| app.select_agent_index(0, cx)))
            .on_action(cx.listener(|app, _: &Agent2, _, cx| app.select_agent_index(1, cx)))
            .on_action(cx.listener(|app, _: &Agent3, _, cx| app.select_agent_index(2, cx)))
            .on_action(cx.listener(|app, _: &Agent4, _, cx| app.select_agent_index(3, cx)))
            .on_action(cx.listener(|app, _: &Agent5, _, cx| app.select_agent_index(4, cx)))
            .on_action(cx.listener(|app, _: &Agent6, _, cx| app.select_agent_index(5, cx)))
            .on_action(cx.listener(|app, _: &Agent7, _, cx| app.select_agent_index(6, cx)))
            .on_action(cx.listener(|app, _: &Agent8, _, cx| app.select_agent_index(7, cx)))
            .on_action(cx.listener(|app, _: &Agent9, _, cx| app.select_agent_index(8, cx)))
            .on_action(cx.listener(|app, _: &SkillsTab, _, cx| app.set_tab(Tab::Skills, cx)))
            .on_action(cx.listener(|app, _: &SourcesTab, _, cx| app.set_tab(Tab::Sources, cx)))
            .on_action(cx.listener(|app, _: &PreviousWorkspace, _, cx| app.step_workspace(-1, cx)))
            .on_action(cx.listener(|app, _: &NextWorkspace, _, cx| app.step_workspace(1, cx)))
            .on_action(cx.listener(|app, _: &GoToMeEverywhere, _, cx| app.select(None, cx)))
            .on_action(
                cx.listener(|app, _: &ToggleSidebar, window, cx| app.toggle_sidebar(window, cx)),
            )
            .on_action(cx.listener(|app, _: &Undo, _, cx| app.undo(cx)))
            .on_action(cx.listener(|app, _: &Redo, _, cx| app.redo(cx)))
            .on_action(cx.listener(|app, _: &CancelOperation, _, cx| app.cancel_current(cx)))
            .on_action(cx.listener(|app, _: &OpenSettings, _, cx| {
                let tab = app.settings.tab;
                app.open_settings(tab, cx);
            }))
            // Only where a preview can start or stop, so View ▸ Preview as
            // a Teammate is disabled elsewhere (Me everywhere, a broken
            // skill.mod, the Sources tab): GPUI enables a menu item only
            // when its action has a handler (§5.4.1).
            .when(self.preview_toggle_available(), |d| {
                d.on_action(cx.listener(|app, _: &TogglePreview, _, cx| {
                    if app.current().is_some_and(|w| w.tab == Tab::Skills) {
                        app.toggle_preview(cx)
                    }
                }))
            })
            .on_action(cx.listener(|app, _: &ToggleGitHooks, _, cx| app.toggle_current_hooks(cx)))
            .on_action(
                cx.listener(|app, _: &TextLarger, window, cx| app.set_text_scale(1, window, cx)),
            )
            .on_action(
                cx.listener(|app, _: &TextSmaller, window, cx| app.set_text_scale(-1, window, cx)),
            )
            .on_action(
                cx.listener(|app, _: &TextDefault, window, cx| app.set_text_scale(0, window, cx)),
            )
            // List keys never act on the list behind a sheet, the palette,
            // Settings, or Activity.
            .on_action(cx.listener(|app, _: &SelectPrevious, _, cx| {
                if app.palette_open {
                    app.palette_move(-1, cx)
                } else if !app.overlay_open() {
                    app.move_selection(-1, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &SelectNext, _, cx| {
                if app.palette_open {
                    app.palette_move(1, cx)
                } else if !app.overlay_open() {
                    app.move_selection(1, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &CollapseGroup, _, cx| {
                if !app.overlay_open() {
                    app.collapse_selected_group(true, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &ExpandGroup, _, cx| {
                if !app.overlay_open() {
                    app.collapse_selected_group(false, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &OpenSkillMd, window, cx| {
                if !app.overlay_open() {
                    app.open_selected(window, cx)
                }
            }))
            .on_action(cx.listener(|app, _: &ToggleInspectorFocus, window, cx| {
                // `Space` on a selected row brings a hidden inspector back.
                if !app.overlay_open() && app.current().is_some_and(|w| w.selected.is_some()) {
                    app.set_inspector_hidden(false, true, window, cx);
                }
            }))
            .on_action(cx.listener(|app, _: &RemoveSelected, _, cx| {
                if !app.overlay_open() && !app.previewing() {
                    app.remove_selected(cx)
                }
            }))
            .on_action(cx.listener(|app, _: &Dismiss, window, cx| app.dismiss(window, cx)))
            .on_action(
                cx.listener(|app, _: &crate::actions::ApplySheet, _, cx| app.sheet_apply(cx)),
            )
            .on_action(cx.listener(|app, _: &ShowActivity, _, cx| {
                app.activity_open = true;
                cx.notify();
            }))
            .child(self.render_top_bar(cx));

        // Panes and dividers (§4.1). Hit areas paint above the panes unless
        // a sheet or popover covers them.
        let mut body = div().flex().flex_1().min_h_0().w_full().relative();
        if shown.sidebar >= 0.5 {
            body = body
                .child(self.render_sidebar(shown.sidebar, cx))
                .child(self.render_divider(DividerId::Sidebar, window, cx));
        }
        body = body.child(self.render_main(cx));
        if let Some(inspector) = inspector {
            if !shown.slide_over {
                body = body
                    .child(self.render_divider(DividerId::Inspector, window, cx))
                    .child(inspector);
            } else {
                // The slide-over is anchored to the window's right edge and
                // resizes from its left edge. A press on the main pane it
                // covers closes it; the pane isn't dimmed because it stays
                // live (clicking another row selects it, and the slide-over
                // opens on that row). The sidebar is never covered.
                body = body
                    .child(
                        div()
                            .id("slide-over-scrim")
                            .debug_selector(|| "slide-over-scrim".to_owned())
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(shown.sidebar))
                            .right_0()
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|app, _, _, cx| {
                                    if !app.overlay_open() {
                                        app.close_slide_over();
                                        cx.notify();
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("slide-over")
                            .debug_selector(|| "slide-over".to_owned())
                            .absolute()
                            .top_0()
                            .right_0()
                            .h_full()
                            .flex()
                            .shadow_lg()
                            .occlude()
                            .child(self.render_divider(DividerId::SlideOver, window, cx))
                            .child(inspector)
                            // Floating: a left border and a shadow, no dim
                            // (decision 22). Drawn over the edge, so it
                            // takes no width from the pane.
                            .child(
                                div()
                                    .debug_selector(|| "slide-over-border".to_owned())
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left_0()
                                    .w(px(1.))
                                    .bg(t.border),
                            ),
                    );
            }
        }
        root = root.child(body);
        // Overlays.
        root = root.child(
            div()
                .absolute()
                .bottom_4()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(self.render_toasts(cx)),
        );
        if self.activity_open {
            root = root.child(self.render_activity(cx));
        }
        if self.palette_open {
            root = root.child(self.render_palette(cx));
        }
        // Work started by a sheet that has since closed or been replaced.
        self.reap_sheet_jobs();
        if self.sheet.is_some() {
            root = root.child(self.render_sheet(window, cx));
        }
        if let Some(capture) = self.render_drag_capture(cx) {
            root = root.child(capture);
        }
        root
    }
}

impl SkillmodApp {
    /// The title-bar inspector toggle is enabled (the Sources tab has no
    /// inspector, §4.1).
    pub fn inspector_toggle_enabled(&self) -> bool {
        !self.current().is_some_and(|w| w.tab == Tab::Sources)
    }

    /// The title-bar inspector toggle's tooltip.
    pub fn inspector_toggle_tooltip(&self) -> String {
        match self.inspector_toggle_button() {
            Some(b) => b.tooltip(),
            None => "The Sources tab has no inspector.".to_owned(),
        }
    }

    /// The title-bar inspector toggle as an icon button (§13.5); `None` on
    /// the Sources tab, where it is disabled.
    pub fn inspector_toggle_button(&self) -> Option<crate::a11y::IconButton> {
        use crate::a11y::IconButton;
        if let Some(name) = self.inspector_dot() {
            return Some(IconButton::ShowInspectorFor(name));
        }
        if self.slide_over_open() {
            return Some(IconButton::CloseInspector);
        }
        if !self.inspector_toggle_enabled() {
            return None;
        }
        Some(if self.inspector_on() {
            IconButton::HideInspector
        } else {
            IconButton::ShowInspector
        })
    }

    /// The inspector is an open slide-over right now.
    pub fn slide_over_open(&self) -> bool {
        self.panes.last_fit.slide_over
            && self.panes.last_fit.inspector >= 0.5
            && self.inspector_on()
    }

    /// The selected skill's name when the inspector is hidden or closed
    /// (the toggle's accent dot, decision 25).
    pub fn inspector_dot(&self) -> Option<String> {
        let ws = self.current()?;
        if ws.tab != Tab::Skills || self.inspector_on() {
            return None;
        }
        let key = ws.selected.as_ref()?;
        let agent = self.agent_for(ws);
        self.all_rows(ws, agent)
            .into_iter()
            .find(|r| &r.key == key)
            .map(|r| r.name)
    }

    /// The main pane's focus ring (§13.3 *Focus is always visible*): 2 px
    /// `focus` while the main pane's focus target holds focus. The border is
    /// always there (transparent otherwise) so focus never shifts the list.
    pub fn main_focus_ring<E: Styled>(&self, d: E, t: &Tokens) -> E {
        if self.main_focused {
            self.panes.drawn.borrow_mut().main_focus_ring = true;
        }
        d.border_2()
            .rounded(px(6.))
            .border_color(if self.main_focused {
                t.focus
            } else {
                gpui::transparent_black()
            })
    }

    /// True while a sheet, the palette, or Activity covers the window.
    /// (Settings is its own window and covers nothing.)
    pub fn overlay_open(&self) -> bool {
        self.sheet.is_some() || self.palette_open || self.activity_open
    }

    /// `Esc`: close sheet / popover / palette / slide-over; clear filter.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `Esc` during a divider drag cancels the drag (§4.1.3).
        if self.divider_drag_cancel(cx) {
            return;
        }
        if self.sheet.is_some() {
            if self.sheet.as_ref().is_some_and(|s| s.is_welcome()) {
                return;
            }
            self.close_sheet();
        } else if self.palette_open {
            self.palette_open = false;
        } else if self.activity_open {
            self.activity_open = false;
        } else if self.narrow
            && self.inspector_on()
            && self.current().is_some_and(|w| w.selected.is_some())
        {
            self.close_slide_over();
        } else if self.previewing() && self.current().is_some_and(|w| w.filter.query.is_empty()) {
            // `Esc` stops the preview once no field has text (§5.4.1).
            self.stop_preview(cx);
        } else {
            self.clear_filter(window, cx);
        }
        window.focus(&self.focus);
        cx.notify();
    }

    fn collapse_selected_group(&mut self, collapse: bool, cx: &mut Context<Self>) {
        let Some(screen) = self.current_screen() else {
            return;
        };
        let Some(key) = self.current().and_then(|w| w.selected.clone()) else {
            return;
        };
        let Some(row) = screen.row(&key) else { return };
        let group = row.group;
        let is_collapsed = self.current().is_some_and(|w| w.collapsed.contains(&group));
        if is_collapsed != collapse {
            self.toggle_group(group, cx);
        }
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.current() else { return };
        let Some(key) = ws.selected.clone() else {
            return;
        };
        let agent = self.agent_for(ws);
        let Some(row) = self.all_rows(ws, agent).into_iter().find(|r| r.key == key) else {
            return;
        };
        let action = self
            .row_actions(ws, &row)
            .into_iter()
            .find(|a| matches!(a.action, UiAction::OpenSkillMd { .. }));
        if let Some(a) = action {
            self.perform(a.action, window, cx);
        }
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.current() else { return };
        let Some(key) = ws.selected.clone() else {
            return;
        };
        let agent = self.agent_for(ws);
        let Some(row) = self.all_rows(ws, agent).into_iter().find(|r| r.key == key) else {
            return;
        };
        if let Some(UiAction::Remove { name, layer }) = self
            .row_actions(ws, &row)
            .into_iter()
            .map(|a| a.action)
            .find(|a| matches!(a, UiAction::Remove { .. }))
        {
            let root = self.selected.clone();
            self.confirm_remove(&root, name, layer);
        }
        cx.notify();
    }

    fn render_activity(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let mut list = div().flex().flex_col().gap_1();
        let running: Vec<_> = self
            .activity
            .iter()
            .filter(|a| a.state == ActivityState::Running)
            .collect();
        let recent: Vec<_> = self
            .activity
            .iter()
            .filter(|a| a.state != ActivityState::Running)
            .collect();
        let heading = |s: &'static str| {
            div()
                .mt_2()
                .text_size(ty.group())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_secondary)
                .child(s)
        };
        list = list.child(heading("RUNNING"));
        if running.is_empty() {
            list = list.child(
                div()
                    .text_size(ty.secondary())
                    .text_color(t.text_secondary)
                    .child("Nothing is running."),
            );
        }
        for a in running {
            let id = a.id;
            let step = a.step.lock().map(|s| s.clone()).unwrap_or_default();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(icon("loader-circle", px(12.), t.text_secondary))
                    .child(div().flex_1().child(if step.is_empty() {
                        a.label.clone()
                    } else {
                        format!("{} — {step}", a.label)
                    }))
                    .when(a.cancel.is_some(), |d| {
                        d.child(
                            Button::new(("act-cancel", id as usize))
                                .label("Cancel")
                                .xsmall()
                                .on_click(
                                    cx.listener(move |app, _, _, cx| app.cancel_activity(id, cx)),
                                ),
                        )
                    }),
            );
        }
        list = list.child(heading("RECENT"));
        for a in recent {
            let waiting_ok = matches!(&a.state, ActivityState::Failed(r) if crate::model::is_missing_checksum(r));
            let (glyph, color) = match &a.state {
                ActivityState::Done => ("✓", t.ok),
                ActivityState::Failed(_) if waiting_ok => ("⚠", t.warn),
                ActivityState::Failed(_) => ("✕", t.danger),
                ActivityState::Cancelled => ("–", t.text_secondary),
                ActivityState::Running => ("⟳", t.text_secondary),
            };
            let root = a.root.clone();
            let failed = matches!(a.state, ActivityState::Failed(_));
            // Plain words in the list; core's own text (which may name
            // CLI commands) only through Copy Details.
            let (plain, raw) = match &a.state {
                ActivityState::Failed(r) if waiting_ok => (
                    Some("Your team's skill.sum has no checksum for this version. Review it, then trust it to put its skills in place.".to_owned()),
                    Some(format!("{}\n{}", r.message, r.hint.clone().unwrap_or_default())),
                ),
                ActivityState::Failed(r) => (
                    a.detail.clone(),
                    Some(format!("{}\n{}", r.message, r.hint.clone().unwrap_or_default())),
                ),
                _ => (a.detail.clone(), None),
            };
            let id = a.id;
            let when = format::relative(a.at, Timestamp::now());
            let when = if a.repeats > 1 {
                format!("{} times · latest {when}", a.repeats)
            } else {
                when
            };
            let trust_root = root.clone();
            let trust_repo = match &a.state {
                ActivityState::Failed(r) => r.repo.clone().unwrap_or_default(),
                _ => String::new(),
            };
            let mut buttons = div().pl_5().flex().flex_wrap().items_center().gap_2();
            let mut any_button = false;
            if waiting_ok {
                any_button = true;
                buttons = buttons.child(
                    Button::new(("act-trust", id as usize))
                        .label("Trust and Record Checksum…")
                        .xsmall()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.activity_open = false;
                            app.select(trust_root.clone(), cx);
                            app.open_trust(&trust_root, trust_repo.clone(), cx);
                            cx.notify();
                        })),
                );
            } else if failed && a.retry_sync {
                any_button = true;
                buttons = buttons.child(
                    Button::new(("act-retry", id as usize))
                        .label("Retry")
                        .xsmall()
                        .tooltip(SYNC_TOOLTIP)
                        .on_click(cx.listener(move |app, _, _, cx| app.sync(&root, false, cx))),
                );
            }
            if let Some(text) = raw {
                any_button = true;
                buttons = buttons.child(
                    Button::new(("act-copy", id as usize))
                        .label("Copy Details")
                        .xsmall()
                        .link()
                        .on_click(cx.listener(move |app, _, _, cx| app.copy(text.clone(), cx))),
                );
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_1()
                    .text_size(ty.secondary())
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .min_w_0()
                            .text_color(t.text)
                            .child(div().flex_none().text_color(color).child(glyph))
                            .child(div().flex_1().min_w_0().child(a.label.clone()))
                            .child(div().flex_none().text_color(t.text_secondary).child(when)),
                    )
                    .when_some(plain, |d, text| {
                        d.child(
                            div()
                                .pl_5()
                                .min_w_0()
                                .text_color(t.text_secondary)
                                .child(text),
                        )
                    })
                    .when(any_button, |d| d.child(buttons)),
            );
        }
        // Verify per workspace.
        list = list.child(heading("WORKSPACES"));
        for (i, ws) in self.workspaces.iter().enumerate() {
            let root = ws.root.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(ty.secondary())
                    .text_color(t.text)
                    .child(ws.name.clone())
                    .child(
                        Button::new(("act-verify", i))
                            .label("Verify")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.select(root.clone(), cx);
                                app.open_verify(cx);
                            })),
                    ),
            );
        }
        div()
            .id("activity")
            .absolute()
            .top(px(40.))
            .right(px(12.))
            .w(px(460.))
            .max_h(px(520.))
            .overflow_y_scroll()
            .p_3()
            .rounded(px(8.))
            .bg(t.bg_raised)
            .border_1()
            .border_color(t.border)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.activity_open = false;
                cx.notify();
            }))
            .child(list)
    }
}

/// Path helper used by several sheets.
pub fn home_relative(path: &std::path::Path, home: &std::path::Path) -> String {
    format::path_display(path, Some(home))
}

#[allow(dead_code)]
fn unused(_: PathBuf) {}

// ----------------------------------------------------------------------
// Preview as a teammate (§5.4.1)

impl SkillmodApp {
    /// The preview's info banner (first in the Skills slot).
    fn render_preview_banner(&self, ws: &Ws, cx: &mut Context<Self>) -> AnyElement {
        let uncommitted = ws.data.as_ref().and_then(|d| d.not_committed) == Some(true);
        let mut text = self.preview_banner_text(ws);
        let mut buttons = Vec::new();
        if uncommitted {
            text.push(' ');
            text.push_str(crate::preview::UNCOMMITTED_LINE);
            let r = ws.root.clone();
            buttons.push(
                div()
                    .debug_selector(|| "preview-show-changes".to_owned())
                    .child(
                        Button::new("preview-show-changes")
                            .label("Show Changes")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| app.show_changes(&r, cx))),
                    )
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new("preview-stop")
                .label("Stop Preview")
                .xsmall()
                .on_click(cx.listener(|app, _, _, cx| app.stop_preview(cx)))
                .into_any_element(),
        );
        self.banner("banner-preview", Tone::Info, "eye", text, buttons, cx)
            .debug_selector(|| "banner-preview".to_owned())
            .into_any_element()
    }

    /// The preview while it loads (after 300 ms) or after it failed.
    fn render_preview_pending(&self, ws: &Ws, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::current(cx);
        let ty = self.ty();
        let Some(p) = &ws.preview else {
            return div().into_any_element();
        };
        let mut col = div().flex().flex_col().flex_1().min_h_0();
        match &p.load {
            crate::preview::PreviewLoad::Failed(reason) => {
                col = col.child(
                    div()
                        .debug_selector(|| "preview-error".to_owned())
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_4()
                        .pt_3()
                        .text_size(ty.body())
                        .text_color(t.text)
                        .child(crate::preview::error_text(reason))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("preview-retry")
                                        .label("Try Again")
                                        .xsmall()
                                        .on_click(
                                            cx.listener(|app, _, _, cx| app.retry_preview(cx)),
                                        ),
                                )
                                .child(
                                    Button::new("preview-error-stop")
                                        .label("Stop Preview")
                                        .xsmall()
                                        .on_click(
                                            cx.listener(|app, _, _, cx| app.stop_preview(cx)),
                                        ),
                                ),
                        ),
                );
            }
            _ => {
                let now = cx.background_executor().now();
                if self.preview_loading_shown(ws, now) {
                    col = col.child(
                        div()
                            .debug_selector(|| "preview-loading".to_owned())
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_4()
                            .pt_3()
                            .text_size(ty.body())
                            .text_color(t.text)
                            .child(crate::preview::LOADING_TEXT)
                            .child(
                                Button::new("preview-cancel")
                                    .label("Cancel")
                                    .xsmall()
                                    .link()
                                    .on_click(cx.listener(|app, _, _, cx| app.cancel_preview(cx))),
                            ),
                    );
                    let mut list = div().flex().flex_col().gap_2().px_4().pt_4();
                    for i in 0..6 {
                        list = list.child(
                            div()
                                .h(ty.px(14.))
                                .w(px(160. + 40. * (i % 3) as f32))
                                .rounded(px(4.))
                                .bg(t.bg_hover),
                        );
                    }
                    col = col.child(list);
                }
            }
        }
        col.into_any_element()
    }
}

// ----------------------------------------------------------------------
// Accessible labels from the view model (§13.5)

impl SkillmodApp {
    /// A sidebar row's label: `{repo}` or `Me everywhere`, then the
    /// indicator's tooltip.
    pub fn sidebar_label(&self, ws: &Ws) -> String {
        crate::a11y::sidebar_row(&ws.name, self.indicator(ws).tooltip().as_deref())
    }

    /// An agent tab's label: `{Agent}, loads {n} skills{, needs attention}`.
    pub fn agent_tab_label(
        &self,
        ws: &Ws,
        agent: &'static skillmod_core::project::AgentSpec,
    ) -> String {
        let screen = self.screen_for(ws, agent, &Default::default());
        crate::a11y::agent_tab(
            agent.display_name,
            screen.as_ref().map(|s| s.loaded).unwrap_or(0),
            screen.as_ref().and_then(|s| s.attention.as_ref()).is_some(),
        )
    }

    /// The group headers' labels for the selected workspace and agent.
    pub fn group_labels(&self) -> Vec<String> {
        self.current_screen()
            .map(|s| {
                s.groups
                    .iter()
                    .map(|g| crate::a11y::group_header(g.kind, g.loaded, g.not_loaded, g.places))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The title-bar toggles and other icon-only controls as drawn now.
    pub fn sidebar_toggle_button(&self) -> crate::a11y::IconButton {
        if self.sidebar_on() {
            crate::a11y::IconButton::HideSidebar
        } else {
            crate::a11y::IconButton::ShowSidebar
        }
    }
}
