//! Rendering of sheets (§8), the Sources tab (§6), Settings (§16), and the
//! command palette (§13.2).

use std::collections::BTreeSet;
use std::path::Path;

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Disableable, Sizable};
use skillmod_core::ops::diff::{SkillChangeKind, SnapshotDiff};
use skillmod_core::ops::list::CacheState;
use skillmod_core::project::agents::AGENTS;
use skillmod_core::store::Layer;

use crate::app::{Root, SkillmodApp, Ws, file_label};
use crate::assets::icon_path;
use crate::format;
use crate::inspector::UiAction;
use crate::layout::{self, DividerId};
use crate::model::ScopeFilter;
use crate::prefs::{ScopeChoice, Tab};
use crate::sheets::{
    AddSkillsSheet, ChangeVersionSheet, Load, ReviewMode, Sheet, SheetKind, VersionOption,
    line_diff, placement_dirs, sync_can_repair, verify_lines,
};
use crate::theme::{MONO, Tokens};
use crate::ui::{SYNC_TOOLTIP, icon};

fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

fn section(t: &Tokens, title: impl Into<SharedString>) -> gpui::Div {
    div()
        .mt_3()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_secondary)
        .child(title.into())
}

fn secondary(t: &Tokens, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_xs()
        .text_color(t.text_secondary)
        .child(text.into())
}

fn danger(t: &Tokens, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .gap_1()
        .items_start()
        .text_xs()
        .text_color(t.danger)
        .child(icon("circle-x", px(12.), t.danger))
        .child(div().flex_1().min_w_0().child(text.into()))
}

fn warn(t: &Tokens, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .gap_1()
        .items_start()
        .text_xs()
        .text_color(t.text)
        .child(icon("triangle-alert", px(12.), t.warn))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// Sets a flex item's grow factor (basis 0), for proportional splits.
/// Where a review's file list starts in a sheet body, and which body element
/// is the open file's row (indexes into the body).
#[derive(Clone, Copy, Debug, Default)]
struct ReviewParts {
    start: usize,
    open_row: Option<usize>,
}

/// The §8.3 review component's input (Change version, Change Git URL,
/// Trust).
struct ReviewInput<'a> {
    diff: &'a SnapshotDiff,
    used: &'a [String],
    expanded: &'a BTreeSet<String>,
    open_file: Option<&'a str>,
    mode: ReviewMode,
}

fn grow<E: Styled>(mut e: E, factor: f32) -> E {
    e.style().flex_grow = Some(factor);
    e.style().flex_shrink = Some(1.);
    e.style().flex_basis = Some(gpui::Length::Definite(px(0.).into()));
    e
}

fn mono_lines(t: &Tokens, lines: Vec<(char, String)>) -> gpui::Stateful<gpui::Div> {
    let mut col = div()
        .id("mono")
        .flex()
        .flex_col()
        .max_h(px(260.))
        .overflow_y_scroll()
        .p_2()
        .rounded(px(6.))
        .bg(t.bg_hover)
        .font_family(MONO)
        .text_xs();
    for (k, line) in lines {
        let color = match k {
            '+' => t.ok,
            '-' => t.danger,
            _ => t.text_secondary,
        };
        col = col.child(div().text_color(color).child(format!("{k} {line}")));
    }
    col
}

impl SkillmodApp {
    fn segmented(
        &self,
        id: &'static str,
        options: Vec<(&'static str, bool, ScopeChoice)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = Tokens::current(cx);
        let mut row = div()
            .flex()
            .p_0p5()
            .gap_0p5()
            .rounded(px(6.))
            .bg(t.bg_hover)
            .border_1()
            .border_color(t.border);
        for (i, (label, selected, choice)) in options.into_iter().enumerate() {
            row = row.child(
                div()
                    .id((id, i))
                    .px_3()
                    .py_0p5()
                    .rounded(px(4.))
                    .text_xs()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(t.bg_window)
                            .text_color(t.text)
                            .font_weight(FontWeight::MEDIUM)
                            .shadow_sm()
                    })
                    .when(!selected, |d| d.text_color(t.text_secondary))
                    .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                        app.set_sheet_scope(choice);
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        row
    }

    fn set_sheet_scope(&mut self, choice: ScopeChoice) {
        match self.sheet.as_mut().map(|s| &mut s.kind) {
            Some(SheetKind::AddSkills(s)) => {
                s.scope = choice;
                s.team_path_ok = false;
            }
            Some(SheetKind::Adopt(s)) => s.scope = choice,
            _ => {}
        }
    }

    /// The version picker (§8.2): the closed control, and while it's open
    /// a 420 px list under it with a search field, *Latest*, *Stable* (5,
    /// then `Show {n} more`), collapsible *Pre-releases*, chips and the
    /// downloaded mark. ↑/↓, Home/End, Enter and Esc work from the search
    /// field.
    fn version_dropdown(
        &self,
        id: &'static str,
        options: &[VersionOption],
        chosen: Option<usize>,
        on_pick: fn(&mut SkillmodApp, usize, &mut Context<SkillmodApp>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::picker::{PickerRow, chips, picker_rows};
        let t = Tokens::current(cx);
        let ty = self.ty();
        let label = chosen
            .and_then(|i| options.get(i))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| "Choose a version".to_owned());
        let open = self.picker.open == Some(id);
        let control = Button::new(id)
            .label(format!("{label}  ▾"))
            .small()
            .outline()
            .on_click(cx.listener(move |app, _, window, cx| {
                if app.picker.open == Some(id) {
                    app.picker = crate::picker::PickerUi::default();
                } else {
                    app.picker = crate::picker::PickerUi {
                        open: Some(id),
                        ..Default::default()
                    };
                    // The search field has focus when the list opens.
                    let input = app.input("version-search", "Search versions", "", window, cx);
                    input.update(cx, |i, cx| i.focus(window, cx));
                    // Highlight the chosen version.
                    app.picker.highlight = 0;
                }
                cx.notify();
            }));
        let note = chosen
            .and_then(|i| options.get(i))
            .and_then(crate::picker::choice_note);
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().debug_selector(move || id.to_owned()).child(control))
            .when_some(note, |d, n| {
                d.child(
                    div()
                        .debug_selector(move || format!("{id}-note"))
                        .text_size(ty.secondary())
                        .text_color(t.text_secondary)
                        .child(n),
                )
            });
        if !open {
            return col;
        }
        let downloaded = self
            .picker_source()
            .map(|(r, u)| self.downloaded_versions(&r, &u))
            .unwrap_or_default();
        let options: Vec<VersionOption> = options
            .iter()
            .cloned()
            .map(|mut o| {
                o.downloaded = downloaded.contains(&format::version_str(&o.query));
                o
            })
            .collect();
        let rows = picker_rows(&options, &self.picker);
        let highlight = self.picker.highlight;
        let mut list = div().flex().flex_col();
        for (r, row) in rows.iter().enumerate() {
            let lit = r == highlight && row.stops();
            let el = match row {
                PickerRow::Version(i) => {
                    let o = &options[*i];
                    let i = *i;
                    div()
                        .id(("picker-version", i))
                        .debug_selector(move || format!("{id}-row-{i}"))
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .when(lit || chosen == Some(i), |d| d.bg(t.bg_selected))
                        .hover(|d| d.bg(t.bg_hover))
                        .child(div().child(o.label.clone()))
                        .children(chips(o).into_iter().map(|c| {
                            div()
                                .px_1()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(t.border)
                                .text_size(ty.group())
                                .text_color(t.text_secondary)
                                .child(c)
                        }))
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_size(ty.secondary())
                                .text_color(t.text_secondary)
                                .child(o.detail.clone()),
                        )
                        .when(o.downloaded, |d| {
                            d.child(
                                div()
                                    .id(("picker-downloaded", i))
                                    .debug_selector(move || format!("{id}-downloaded-{i}"))
                                    .child(icon("download", px(14.), t.text_secondary))
                                    .tooltip(|w, cx| {
                                        gpui_component::tooltip::Tooltip::new(
                                            "Downloaded on this computer",
                                        )
                                        .build(w, cx)
                                    }),
                            )
                        })
                        .on_click(cx.listener(move |app, _: &ClickEvent, window, cx| {
                            app.picker = crate::picker::PickerUi::default();
                            // The search field goes away with the list.
                            window.focus(&app.focus);
                            on_pick(app, i, cx);
                            cx.notify();
                        }))
                        .into_any_element()
                }
                PickerRow::Section {
                    title,
                    n,
                    open,
                    collapsible,
                } => {
                    let text = if *collapsible {
                        format!("{} {title} ({n})", if *open { "▾" } else { "▸" })
                    } else {
                        (*title).to_owned()
                    };
                    let collapsible = *collapsible;
                    let now_open = *open;
                    div()
                        .id(("picker-section", r))
                        .debug_selector(move || format!("{id}-section-{r}"))
                        .px_2()
                        .pt_2()
                        .text_size(ty.group())
                        .text_color(t.text_secondary)
                        .when(lit, |d| d.bg(t.bg_selected))
                        .when(collapsible, |d| {
                            d.cursor_pointer().on_click(cx.listener(
                                move |app, _: &ClickEvent, _, cx| {
                                    app.picker.pre_open = Some(!now_open);
                                    cx.notify();
                                },
                            ))
                        })
                        .child(text)
                        .into_any_element()
                }
                PickerRow::ShowMore(n) => div()
                    .id("picker-more")
                    .debug_selector(move || format!("{id}-more"))
                    .px_2()
                    .py_1()
                    .text_color(t.accent)
                    .cursor_pointer()
                    .when(lit, |d| d.bg(t.bg_selected))
                    .child(format!("Show {n} more"))
                    .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                        app.picker.more = true;
                        cx.notify();
                    }))
                    .into_any_element(),
                PickerRow::NoMatch(text) => div()
                    .debug_selector(move || format!("{id}-no-match"))
                    .px_2()
                    .py_1()
                    .text_color(t.text_secondary)
                    .child(text.clone())
                    .into_any_element(),
            };
            list = list.child(el);
        }
        let search = self.inputs.get("version-search").cloned();
        let rows_for_keys = rows.clone();
        let panel = div()
            .id(("picker-panel", 0usize))
            .debug_selector(move || format!("{id}-panel"))
            .w(px(420.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .bg(t.bg_raised)
            .flex()
            .flex_col()
            .gap_1()
            .text_size(ty.body())
            .when_some(search, |d, search| d.child(Input::new(&search).small()))
            .child(list)
            // The arrows, Home/End and Esc act on the list while the search
            // field has focus (they'd otherwise move the text caret).
            .capture_action({
                let rows = rows_for_keys.clone();
                cx.listener(move |app, _: &gpui_component::input::MoveDown, _, cx| {
                    app.picker.highlight = crate::picker::step(&rows, app.picker.highlight, true);
                    cx.stop_propagation();
                    cx.notify();
                })
            })
            .capture_action({
                let rows = rows_for_keys.clone();
                cx.listener(move |app, _: &gpui_component::input::MoveUp, _, cx| {
                    app.picker.highlight = crate::picker::step(&rows, app.picker.highlight, false);
                    cx.stop_propagation();
                    cx.notify();
                })
            })
            .capture_action({
                let rows = rows_for_keys.clone();
                cx.listener(move |app, _: &gpui_component::input::MoveHome, _, cx| {
                    app.picker.highlight = crate::picker::edge(&rows, false);
                    cx.stop_propagation();
                    cx.notify();
                })
            })
            .capture_action({
                let rows = rows_for_keys.clone();
                cx.listener(move |app, _: &gpui_component::input::MoveEnd, _, cx| {
                    app.picker.highlight = crate::picker::edge(&rows, true);
                    cx.stop_propagation();
                    cx.notify();
                })
            })
            .capture_action(cx.listener(
                move |app, _: &gpui_component::input::Escape, window, cx| {
                    // Esc clears the search, then closes the list without
                    // changing the choice.
                    if app.picker.query.is_empty() {
                        app.picker = crate::picker::PickerUi::default();
                        window.focus(&app.focus);
                    } else if let Some(i) = app.inputs.get("version-search").cloned() {
                        i.update(cx, |i, cx| i.set_value("", window, cx));
                        app.picker.query.clear();
                    }
                    cx.stop_propagation();
                    cx.notify();
                },
            ))
            .capture_action(cx.listener(
                move |app, e: &gpui_component::input::Enter, window, cx| {
                    if e.secondary {
                        return;
                    }
                    let rows = rows_for_keys.clone();
                    match rows.get(app.picker.highlight) {
                        Some(PickerRow::Version(i)) => {
                            let i = *i;
                            app.picker = crate::picker::PickerUi::default();
                            window.focus(&app.focus);
                            on_pick(app, i, cx);
                        }
                        Some(PickerRow::ShowMore(_)) => app.picker.more = true,
                        Some(PickerRow::Section {
                            open,
                            collapsible: true,
                            ..
                        }) => app.picker.pre_open = Some(!open),
                        _ => {}
                    }
                    cx.stop_propagation();
                    cx.notify();
                },
            ));
        col = col.child(panel);
        col
    }

    /// The modal sheet.
    pub fn render_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::current(cx);
        let Some(sheet) = self.sheet.clone() else {
            return div().into_any_element();
        };
        // In a review, where the file list (`WHAT CHANGES`) starts in the
        // body and which of its rows is the open file.
        let mut review_parts: Option<ReviewParts> = None;
        let (title, mut body, footer) = match &sheet.kind {
            SheetKind::Welcome { step, agents, .. } => self.welcome_parts(*step, agents, cx),
            SheetKind::NotGit => (
                "That folder isn't a Git repository.".to_owned(),
                vec![secondary(&t, "Skillmod works with Git repositories so it can keep your own files out of commits. Choose another folder.").into_any_element()],
                self.buttons(
                    vec![
                        Button::new("notgit-cancel").label("Cancel").small().on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); cx.notify(); })).into_any_element(),
                        Button::new("notgit-choose").label("Choose Another…").primary().small()
                            .on_click(cx.listener(|app, _, window, cx| { app.close_sheet(); app.prompt_add_repository(window, cx); })).into_any_element(),
                    ],
                    None,
                ),
            ),
            SheetKind::Confirm { title, body, files, primary, destructive, .. } => {
                let mut els: Vec<AnyElement> = body.iter().map(|b| div().text_sm().text_color(t.text).child(b.clone()).into_any_element()).collect();
                if !files.is_empty() {
                    let mut grid = div().mt_2().flex().flex_col().gap_0p5().font_family(MONO).text_xs();
                    for (f, line) in files {
                        grid = grid.child(
                            div().flex().gap_3()
                                .child(div().w(px(130.)).flex_none().text_color(t.text).child(f.clone()))
                                .child(div().text_color(t.text_secondary).child(line.clone())),
                        );
                    }
                    els.push(grid.into_any_element());
                }
                let disabled = sheet.busy || sheet.stale.is_some();
                let primary = Button::new("confirm-primary").label(primary.clone()).small().disabled(disabled)
                    .when(*destructive, |b| b.danger()).when(!*destructive, |b| b.primary())
                    .on_click(cx.listener(|app, _, _, cx| app.run_confirm(cx)));
                (
                    title.clone(),
                    els,
                    self.buttons(vec![self.cancel_button(cx), primary.into_any_element()], None),
                )
            }
            SheetKind::Conflict { root, intent, layer, before, after, show } => {
                let file = file_label(*layer);
                let root = root.clone();
                let intent = intent.clone();
                let show = *show;
                let mut els = vec![
                    div().text_sm().text_color(t.text).child(format!(
                        "Someone or something edited {file} after Skillmod read it — maybe a git pull, a branch switch, or your editor. Nothing was saved."
                    )).into_any_element(),
                    div().id("conflict-show").mt_2().text_sm().text_color(t.accent).cursor_pointer()
                        .child(if show { "▾ Show what changed" } else { "▸ Show what changed" })
                        .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                            if let Some(Sheet { kind: SheetKind::Conflict { show, .. }, .. }) = app.sheet.as_mut() { *show = !*show; }
                            cx.notify();
                        }))
                        .into_any_element(),
                ];
                if show {
                    els.push(mono_lines(&t, line_diff(before, after)).into_any_element());
                }
                (
                    format!("{file} changed outside Skillmod"),
                    els,
                    self.buttons(
                        vec![
                            self.cancel_button(cx),
                            Button::new("conflict-retry").label("Reload and Try Again").primary().small()
                                .on_click(cx.listener(move |app, _, _, cx| app.retry_after_conflict(&root, intent.clone(), cx)))
                                .into_any_element(),
                        ],
                        None,
                    ),
                )
            }
            SheetKind::UndoConflict { label, file, before, after, show, .. } => {
                let show = *show;
                let mut els = vec![div().text_sm().text_color(t.text).child(format!(
                    "{file} changed outside Skillmod after this edit. Undoing now would overwrite that change. Nothing was changed."
                )).into_any_element()];
                if show {
                    els.push(mono_lines(&t, line_diff(before, after)).into_any_element());
                }
                (
                    format!("Can't undo \"{label}\""),
                    els,
                    self.buttons(
                        vec![
                            Button::new("undo-show").label("Show What Changed").small()
                                .on_click(cx.listener(|app, _, _, cx| {
                                    if let Some(Sheet { kind: SheetKind::UndoConflict { show, .. }, .. }) = app.sheet.as_mut() { *show = !*show; }
                                    cx.notify();
                                })).into_any_element(),
                            Button::new("undo-ok").label("OK").primary().small()
                                .on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); cx.notify(); })).into_any_element(),
                        ],
                        None,
                    ),
                )
            }
            SheetKind::Error { title, body, details } => {
                let d = details.clone();
                (
                    title.clone(),
                    vec![div().text_sm().text_color(t.text).child(body.clone()).into_any_element()],
                    self.buttons(
                        vec![
                            Button::new("error-copy").label("Copy Details").small()
                                .on_click(cx.listener(move |app, _, _, cx| app.copy(d.clone(), cx))).into_any_element(),
                            Button::new("error-ok").label("OK").primary().small()
                                .on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); cx.notify(); })).into_any_element(),
                        ],
                        None,
                    ),
                )
            }
            SheetKind::ShowChanges { diff, show_diff } => {
                let show_diff = *show_diff;
                let files = crate::gitstatus::summarize(diff);
                let copy = crate::gitstatus::COMMIT_COMMAND.to_owned();
                let mut els = vec![
                    secondary(&t, "Commit skill.mod and skill.sum to share these changes. Skillmod doesn't commit for you.").into_any_element(),
                ];
                if files.is_empty() {
                    els.push(secondary(&t, "Nothing to commit.").into_any_element());
                }
                for f in &files {
                    els.push(
                        div().mt_3().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(t.text)
                            .child(if f.new_file { format!("{} (new file, not in Git yet)", f.file) } else { f.file.clone() })
                            .into_any_element(),
                    );
                    if f.lines.is_empty() {
                        els.push(secondary(&t, "Only formatting changed.").into_any_element());
                    }
                    for l in &f.lines {
                        els.push(div().pl_3().text_sm().text_color(t.text).child(l.clone()).into_any_element());
                    }
                }
                if !files.is_empty() {
                    els.push(
                        div().id("show-diff").mt_3().flex().items_center().gap_1().text_xs().text_color(t.accent).cursor_pointer()
                            .child(icon(if show_diff { "chevron-down" } else { "chevron-right" }, px(12.), t.accent))
                            .child(if show_diff { "Hide Diff" } else { "Show Diff" })
                            .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                if let Some(Sheet { kind: SheetKind::ShowChanges { show_diff, .. }, .. }) = app.sheet.as_mut() {
                                    *show_diff = !*show_diff;
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                    if show_diff {
                        for f in &files {
                            els.push(div().mt_2().text_xs().font_family(MONO).text_color(t.text_secondary).child(f.file.clone()).into_any_element());
                            els.push(mono_lines(&t, f.raw.clone()).into_any_element());
                        }
                    }
                }
                (
                    "Changes teammates don't have yet".to_owned(),
                    els,
                    self.buttons(
                        vec![
                            Button::new("changes-copy").label("Copy Git Command").small()
                                .on_click(cx.listener(move |app, _, _, cx| app.copy(copy.clone(), cx))).into_any_element(),
                            Button::new("changes-done").label("Done").primary().small()
                                .on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); cx.notify(); })).into_any_element(),
                        ],
                        None,
                    ),
                )
            }
            SheetKind::AddSkills(s) => self.add_skills_parts(s, &sheet, window, cx),
            SheetKind::ChangeVersion(s) => {
                let (title, body, footer, parts) = self.change_version_parts(s, &sheet, cx);
                review_parts = Some(parts);
                (title, body, footer)
            }
            SheetKind::LocalFolder(s) => {
                let mut els = vec![
                    div().text_sm().text_color(t.text).child(format!(
                        "Work on these skills in a folder on your disk. Skills come from the folder instead of {}, and edits to their files show up immediately.",
                        s.version
                    )).into_any_element(),
                ];
                let input = self.inputs.get("local-folder").cloned();
                els.push(
                    div().mt_3().flex().items_center().gap_2()
                        .child(div().w(px(70.)).text_sm().child("Folder"))
                        .when_some(input, |d, i| d.child(div().flex_1().child(Input::new(&i).small())))
                        .child(Button::new("local-check").label("Check").small().on_click(cx.listener(|app, _, _, cx| app.local_folder_check(cx))))
                        .child(Button::new("local-choose").label("Choose…").small().on_click(cx.listener(|app, _, window, cx| app.local_folder_choose(window, cx))))
                        .into_any_element(),
                );
                match &s.check {
                    Some(Ok(names)) => els.push(div().pl(px(78.)).text_xs().text_color(t.ok).child(format!("✓ Found {}", names.join(", "))).into_any_element()),
                    Some(Err(lines)) => {
                        for l in lines {
                            els.push(div().pl(px(78.)).child(danger(&t, l.trim_start_matches("✕ ").to_owned())).into_any_element());
                        }
                    }
                    None => {}
                }
                if let Some(saved) = &s.saved_as {
                    els.push(div().pl(px(78.)).child(secondary(&t, format!("Saved as {saved}"))).into_any_element());
                }
                if s.root.is_some() {
                    let apply = s.apply;
                    els.push(
                        div().mt_3().flex().flex_col().gap_1().text_sm()
                            .child(self.radio("apply-local", "Only me here (recommended)", apply == Layer::Local, cx, |app| set_local_apply(app, Layer::Local)))
                            .child(self.radio("apply-team", "Team — teammates need the same folder at the same relative path", apply == Layer::Repository, cx, |app| set_local_apply(app, Layer::Repository)))
                            .into_any_element(),
                    );
                }
                let label = match s.apply {
                    Layer::Local => "Use Local Folder Only for Me Here",
                    Layer::Repository => "Use Local Folder for Team",
                    Layer::User => "Use Local Folder",
                };
                let ok = matches!(s.check, Some(Ok(_))) && !sheet.busy && sheet.stale.is_none();
                (
                    format!("Use a local folder for {}", format::short_source(&s.repo)),
                    els,
                    self.buttons(
                        vec![
                            self.cancel_button(cx),
                            Button::new("local-primary").label(label).primary().small().disabled(!ok)
                                .on_click(cx.listener(|app, _, _, cx| app.local_folder_commit(cx))).into_any_element(),
                        ],
                        None,
                    ),
                )
            }
            SheetKind::Adopt(s) => {
                let rel = s
                    .root
                    .as_ref()
                    .and_then(|r| format::relative_to(&s.path, r))
                    .unwrap_or_else(|| format::path_display(&s.path, Some(&self.home)));
                let mut els = vec![
                    div().text_sm().text_color(t.text).child(format!("Found in {rel} — Skillmod doesn't manage it yet.")).into_any_element(),
                    div().text_sm().text_color(t.text).child("To manage it, tell Skillmod which Git repository it comes from so it can pin a version.").into_any_element(),
                ];
                if let Some(input) = self.inputs.get("adopt-source").cloned() {
                    els.push(
                        div().mt_3().flex().items_center().gap_2()
                            .child(div().w(px(70.)).text_sm().child("Source"))
                            .child(div().flex_1().child(Input::new(&input).small()))
                            .child(Button::new("adopt-find").label("Find Versions").small().on_click(cx.listener(|app, _, _, cx| app.adopt_find(cx))))
                            .into_any_element(),
                    );
                }
                match &s.derived {
                    Some(Ok(d)) => {
                        match s.identity() {
                            Some(id) => els.push(div().pl(px(78.)).child(secondary(&t, format!("Saved as {id} from {}", d.url))).into_any_element()),
                            None => {
                                if let Some(i) = self.inputs.get("adopt-identity").cloned() {
                                    els.push(
                                        div().pl(px(78.)).flex().flex_col().gap_1()
                                            .child(secondary(&t, "Name in skill.mod"))
                                            .child(Input::new(&i).small())
                                            .child(secondary(&t, "Choose a stable name, e.g. example.com/you/tools. Keep it the same for as long as you use this source."))
                                            .into_any_element(),
                                    );
                                }
                            }
                        }
                    }
                    Some(Err(e)) => els.push(div().pl(px(78.)).child(danger(&t, e.clone())).into_any_element()),
                    None => {}
                }
                match &s.versions {
                    Load::Busy(m) => els.push(div().pl(px(78.)).child(secondary(&t, m.clone())).into_any_element()),
                    Load::Failed(e) => els.push(div().pl(px(78.)).child(danger(&t, e.clone())).into_any_element()),
                    Load::Ready(options) => els.push(
                        div().mt_2().flex().items_center().gap_2()
                            .child(div().w(px(70.)).text_sm().child("Version"))
                            .child(self.version_dropdown("adopt-version", options, s.version, |app, i, _| {
                                if let Some(Sheet { kind: SheetKind::Adopt(s), .. }) = app.sheet.as_mut() { s.version = Some(i); }
                            }, cx))
                            .into_any_element(),
                    ),
                    Load::Idle => {}
                }
                els.push(section(&t, "YOUR EXISTING FOLDER").into_any_element());
                let backups = format::path_display(&self.skillmod.dirs().state.join("backups"), Some(&self.home));
                els.push(div().text_sm().text_color(t.text).child(format!(
                    "Skillmod needs to put its link where your folder is now, so it moves your folder to Skillmod's backups in {backups}, where no agent reads. Nothing is deleted, and Undo moves it back. The toast and Activity show the exact path."
                )).into_any_element());
                els.push(secondary(&t, "Writing this skill yourself? Put it in a Git repository, add that repository here, and use a local folder while you work on it.").into_any_element());
                let scope = s.scope;
                let footer_scope = (s.root.is_some()).then(|| {
                    self.segmented(
                        "adopt-scope",
                        vec![
                            ("Only me here", scope == ScopeChoice::OnlyMe, ScopeChoice::OnlyMe),
                            ("Team", scope == ScopeChoice::Team, ScopeChoice::Team),
                            ("Me everywhere", scope == ScopeChoice::MeEverywhere, ScopeChoice::MeEverywhere),
                        ],
                        cx,
                    )
                    .into_any_element()
                });
                let ok = s.identity().is_some() && s.version.is_some() && s.versions.ready().is_some() && !sheet.busy && sheet.stale.is_none();
                (
                    format!("Manage \"{}\" with Skillmod", s.name),
                    els,
                    self.buttons(
                        vec![
                            self.cancel_button(cx),
                            Button::new("adopt-primary").label(s.primary_label()).primary().small().disabled(!ok)
                                .on_click(cx.listener(|app, _, _, cx| app.adopt_commit(cx))).into_any_element(),
                        ],
                        footer_scope.map(|e| div().flex().items_center().gap_2().child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(t.text_secondary).child("WHO SHOULD GET IT?")).child(e).into_any_element()),
                    ),
                )
            }
            SheetKind::Verify { name, report, root } => {
                let mut els = Vec::new();
                let mut repair = false;
                let mut details = String::new();
                match report {
                    Load::Busy(m) => els.push(secondary(&t, m.clone()).into_any_element()),
                    Load::Failed(e) => els.push(danger(&t, e.clone()).into_any_element()),
                    Load::Ready(r) => {
                        repair = sync_can_repair(r);
                        els.push(secondary(&t, "Checked just now. Nothing was changed.").into_any_element());
                        for line in verify_lines(r, &self.home) {
                            let color = match line.glyph { "✓" => t.ok, "⚠" => t.warn, _ => t.danger };
                            details.push_str(&format!("{} {} — {}\n", line.glyph, line.check, line.summary));
                            els.push(
                                div().mt_1().flex().gap_2().text_sm()
                                    .child(div().w(px(14.)).text_color(color).child(line.glyph))
                                    .child(div().w(px(150.)).text_color(t.text).child(line.check))
                                    .child(div().text_color(t.text_secondary).child(line.summary))
                                    .into_any_element(),
                            );
                            for item in line.items {
                                details.push_str(&format!("    {item}\n"));
                                els.push(div().pl(px(22.)).text_xs().font_family(MONO).text_color(t.text_secondary).child(item).into_any_element());
                            }
                        }
                        if !r.ok() && !repair {
                            els.push(secondary(&t, "Ask whoever maintains the source. You can pick another version.").into_any_element());
                        }
                    }
                    Load::Idle => {}
                }
                let root = root.clone();
                let mut buttons = vec![
                    Button::new("verify-copy").label("Copy Details").small()
                        .on_click(cx.listener(move |app, _, _, cx| app.copy(details.clone(), cx))).into_any_element(),
                ];
                if repair {
                    buttons.push(Button::new("verify-repair").label("Sync to Repair").small().tooltip(SYNC_TOOLTIP)
                        .on_click(cx.listener(move |app, _, _, cx| { app.close_sheet(); app.sync(&root, false, cx); })).into_any_element());
                }
                buttons.push(Button::new("verify-done").label("Done").primary().small()
                    .on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); cx.notify(); })).into_any_element());
                (format!("Verify {name}"), els, self.buttons(buttons, None))
            }
            SheetKind::Trust(ts) => {
                let (title, body, footer, parts) = self.trust_parts(ts, &sheet, cx);
                review_parts = Some(parts);
                (title, body, footer)
            }
            SheetKind::CleanDownloads { report } => {
                let (els, can_delete, size) = match report {
                    Load::Ready((n, bytes)) => (
                        vec![
                            div().text_sm().text_color(t.text).child(format!(
                                "{} ({}) aren't used by any watched repository or your skills.",
                                format::plural(*n, "download", "downloads"),
                                crate::sheets::human_bytes(*bytes)
                            )).into_any_element(),
                            secondary(&t, "Repositories Skillmod doesn't watch may still need some of these; they'll be downloaded again when needed.").into_any_element(),
                        ],
                        *n > 0,
                        crate::sheets::human_bytes(*bytes),
                    ),
                    Load::Busy(m) => (vec![secondary(&t, m.clone()).into_any_element()], false, String::new()),
                    Load::Failed(e) => (vec![danger(&t, e.clone()).into_any_element()], false, String::new()),
                    Load::Idle => (Vec::new(), false, String::new()),
                };
                (
                    "Clean up downloads".to_owned(),
                    els,
                    self.buttons(
                        vec![
                            self.cancel_button(cx),
                            Button::new("gc-delete").label(format!("Delete {size}")).danger().small().disabled(!can_delete)
                                .on_click(cx.listener(|app, _, _, cx| { app.close_sheet(); app.clean_downloads(true, cx); })).into_any_element(),
                        ],
                        None,
                    ),
                )
            }
        };

        let diff_pane = self.review_diff_pane(&sheet, cx);
        let mut panel = div()
            .id("sheet")
            .debug_selector(|| "sheet".to_owned())
            .w(px(match sheet.kind {
                SheetKind::AddSkills(_) | SheetKind::ChangeVersion(_) => 680.,
                SheetKind::Trust(_) => 640.,
                _ => 560.,
            }))
            // While a diff is open, the sheet grows to its tallest: the
            // window height minus 48 px above and below (§8.3).
            .map(|d| match &diff_pane {
                Some(_) => {
                    let h = f32::from(window.viewport_size().height) - 96.;
                    d.h(px(h.max(160.)))
                }
                None => d.max_h(px(640.)),
            })
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(t.bg_raised)
            .border_1()
            .border_color(t.border)
            .shadow_lg()
            .occlude();
        if let Some(file) = &sheet.stale {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .bg(t.warn_bg)
                    .text_sm()
                    .text_color(t.text)
                    .child(format!("{file} changed while this was open."))
                    .child(
                        Button::new("sheet-reload")
                            .label("Reload")
                            .xsmall()
                            .on_click(cx.listener(|app, _, _, cx| app.sheet_reload(cx))),
                    ),
            );
        }
        panel = panel.child(
            div()
                .px_5()
                .pt_4()
                .pb_2()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(title),
        );
        if diff_pane.is_none() {
            self.panes.review_scrolled_for = None;
        }
        panel = match diff_pane {
            None => panel.child(
                div()
                    .id("sheet-body")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .px_5()
                    .pb_3()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(body),
            ),
            Some(diff) => {
                // Only the file list is resized by the review divider; what
                // comes before it (current version, the version picker,
                // `Apply to`, the explanation) stays above the review area.
                let parts = review_parts.unwrap_or_default();
                let start = parts.start.min(body.len());
                let list = body.split_off(start);
                let open_row = parts.open_row.and_then(|r| r.checked_sub(start));
                // When a diff opens (or another file's does), its row is
                // scrolled into view in the now shorter list.
                let open_file = sheet.review_diff().and_then(|(_, f)| f.map(str::to_owned));
                if open_file != self.panes.review_scrolled_for {
                    if let Some(row) = open_row {
                        self.panes.review_scroll.scroll_to_item(row);
                    }
                    self.panes.review_scrolled_for = open_file;
                }
                panel
                    .child(
                        div()
                            .id("review-head")
                            .debug_selector(|| "review-head".to_owned())
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap_1()
                            .min_w_0()
                            .px_5()
                            .pb_2()
                            .children(body),
                    )
                    .child(self.review_split(list, diff, window, cx))
            }
        };
        if let Some(e) = &sheet.error {
            panel = panel.child(div().px_5().pb_2().child(danger(&t, e.clone())));
        }
        panel = panel.child(footer);
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(48.))
            .bg(gpui::hsla(0., 0., 0., 0.25))
            .child(panel)
            .into_any_element()
    }

    /// The review area while a diff is open (§8.3, §4.1.1): the file list
    /// above, the review divider, the diff pane below. The proportion is the
    /// saved one; both keep their minimums, and when the area is shorter
    /// than both the body scrolls.
    fn review_split(
        &self,
        list: Vec<AnyElement>,
        diff: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = layout::scale(self.prefs.text_scale);
        let list_min = layout::REVIEW_LIST_MIN * s;
        let diff_min = layout::REVIEW_DIFF_MIN * s;
        let f = self.shown_review_diff();
        div()
            .id("review-area")
            .debug_selector(|| "review-area".to_owned())
            .relative()
            .flex_1()
            .min_h_0()
            .px_5()
            .overflow_y_scroll()
            .child(self.review_area_probe())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .min_h(px(list_min + diff_min))
                    // No padding on the two flex items, so they split the
                    // area exactly in the saved proportion.
                    .child(grow(
                        div()
                            .id("review-list")
                            .debug_selector(|| "review-list".to_owned())
                            .track_scroll(&self.panes.review_scroll)
                            .track_focus(&self.panes.review_list_focus)
                            .min_w_0()
                            .min_h(px(list_min))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(list)
                            // Space below the last row, as a child: padding
                            // here would count against the split.
                            .child(div().flex_none().h(px(4.))),
                        1. - f,
                    ))
                    .child(self.render_divider(DividerId::Review, window, cx))
                    .child(grow(
                        div()
                            .debug_selector(|| "review-diff".to_owned())
                            .track_focus(&self.panes.review_diff_focus)
                            .flex()
                            .flex_col()
                            .min_h(px(diff_min))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .pt_2()
                                    .child(diff),
                            ),
                        f,
                    )),
            )
            .into_any_element()
    }

    /// The open file's diff in a review, with its header and `✕`.
    fn review_diff_pane(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (diff, open_file) = sheet.review_diff()?;
        let path = open_file?.to_owned();
        let file = diff.files.iter().find(|f| f.path == path)?;
        let t = Tokens::current(cx);
        let mut lines = div().flex().flex_col().whitespace_nowrap();
        if file.binary {
            lines = lines.child(
                div()
                    .text_color(t.text_secondary)
                    .child("Binary file changed"),
            );
        } else {
            for l in file.patch.as_deref().unwrap_or("").lines() {
                if l.starts_with("+++") || l.starts_with("---") || l.starts_with("@@") {
                    continue;
                }
                let k = l.chars().next().unwrap_or(' ');
                let (k, text) = if k == '+' || k == '-' {
                    (k, &l[1..])
                } else {
                    (' ', l.get(1..).unwrap_or(""))
                };
                let color = match k {
                    '+' => t.ok,
                    '-' => t.danger,
                    _ => t.text_secondary,
                };
                lines = lines.child(div().text_color(color).child(format!("{k} {text}")));
            }
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO)
                                .text_xs()
                                .text_color(t.text)
                                .child(path),
                        )
                        .child(
                            Button::new("review-close-diff")
                                .icon(gpui_component::Icon::empty().path(icon_path("x")))
                                .ghost()
                                .xsmall()
                                .tooltip("Close Diff")
                                .on_click(cx.listener(|app, _, _, cx| {
                                    if let Some((_, open_file)) =
                                        app.sheet.as_mut().and_then(|s| s.review_files_mut())
                                    {
                                        *open_file = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    // Long lines scroll horizontally inside the pane.
                    div()
                        .id("review-diff-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .p_2()
                        .rounded(px(6.))
                        .bg(t.bg_hover)
                        .font_family(MONO)
                        .text_xs()
                        .child(lines),
                )
                .into_any_element(),
        )
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("sheet-cancel")
            .label("Cancel")
            .small()
            .on_click(cx.listener(|app, _, _, cx| {
                app.close_sheet();
                cx.notify();
            }))
            .into_any_element()
    }

    fn buttons(&self, buttons: Vec<AnyElement>, left: Option<AnyElement>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_5()
            .py_3()
            .child(div().flex().items_center().gap_2().children(left))
            .child(div().flex().items_center().gap_2().children(buttons))
            .into_any_element()
    }

    fn radio(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        selected: bool,
        cx: &mut Context<Self>,
        on: fn(&mut SkillmodApp),
    ) -> impl IntoElement {
        let t = Tokens::current(cx);
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                on(app);
                cx.notify();
            }))
            .child(icon(
                if selected { "circle-dot" } else { "circle" },
                px(14.),
                if selected { t.accent } else { t.text_secondary },
            ))
            .child(div().text_color(t.text).child(label.into()))
    }

    fn welcome_parts(
        &self,
        step: u8,
        agents: &[(&'static str, bool, bool)],
        cx: &mut Context<Self>,
    ) -> (String, Vec<AnyElement>, AnyElement) {
        let t = Tokens::current(cx);
        if step == 1 {
            let any_found = agents.iter().any(|(_, f, _)| *f);
            let mut els = vec![
                div().text_sm().text_color(t.text).child("Skillmod puts the right skills in front of your coding agents — shared with your team, or only for you.").into_any_element(),
                div().mt_3().text_sm().font_weight(FontWeight::MEDIUM).text_color(t.text).child(if any_found {
                    "Which agents do you use?"
                } else {
                    "Skillmod didn't find any agents on this computer. Choose the ones you use."
                }).into_any_element(),
            ];
            for (i, (id, found, checked)) in agents.iter().enumerate() {
                let agent = AGENTS.iter().find(|a| a.id == *id).unwrap();
                let found_text = match agent.user_config_dir {
                    skillmod_core::project::agents::Fact::Known(d) if *found => {
                        format!("Found ~/{d}")
                    }
                    _ => "Not found on this computer".to_owned(),
                };
                els.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_0p5()
                        .child(
                            Checkbox::new(("welcome-agent", i))
                                .label(agent.display_name)
                                .checked(*checked)
                                .on_click(cx.listener(move |app, c: &bool, _, cx| {
                                    if let Some(Sheet {
                                        kind: SheetKind::Welcome { agents, .. },
                                        ..
                                    }) = app.sheet.as_mut()
                                    {
                                        agents[i].2 = *c;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(secondary(&t, found_text))
                        .into_any_element(),
                );
            }
            els.push(div().mt_3().text_sm().text_color(t.text_secondary).child("Skillmod places skills in the folders these agents read. You can change this any time in Settings.").into_any_element());
            (
                "Welcome to Skillmod".to_owned(),
                els,
                self.buttons(
                    vec![
                        Button::new("welcome-continue")
                            .label("Continue")
                            .primary()
                            .small()
                            .on_click(cx.listener(|app, _, _, cx| app.welcome_continue(cx)))
                            .into_any_element(),
                    ],
                    None,
                ),
            )
        } else {
            let dirs = placement_dirs(&self.enabled);
            let dirs = if dirs.is_empty() {
                "the folders your agents read".to_owned()
            } else {
                dirs.join(" and ")
            };
            (
                "Add a project".to_owned(),
                vec![
                    div().text_sm().text_color(t.text).child("Choose a project you work in (a Git repository) to see which skills your agents load there.").into_any_element(),
                    div().mt_2().text_sm().text_color(t.text).child(format!(
                        "Skillmod will put links to this project's team skills in {dirs}, and keep those links out of Git. Nothing is committed. This is called syncing: it only changes this computer. It doesn't commit, push, or pull."
                    )).into_any_element(),
                    div().mt_3().flex().items_center().gap_2()
                        .child(Button::new("welcome-choose").label("Choose Folder…").primary().small()
                            .on_click(cx.listener(|app, _, window, cx| { app.close_sheet(); app.prompt_add_repository(window, cx); })))
                        .child(secondary(&t, "or drop a folder here"))
                        .into_any_element(),
                ],
                self.buttons(
                    vec![Button::new("welcome-skip").label("Skip for Now").small()
                        .on_click(cx.listener(|app, _, _, cx| app.welcome_skip(cx))).into_any_element()],
                    None,
                ),
            )
        }
    }

    fn add_skills_parts(
        &self,
        s: &AddSkillsSheet,
        sheet: &Sheet,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (String, Vec<AnyElement>, AnyElement) {
        let t = Tokens::current(cx);
        let mut els: Vec<AnyElement> = Vec::new();
        // 1 Where.
        els.push(section(&t, "1  WHERE ARE THE SKILLS?").into_any_element());
        if let Some(input) = self.inputs.get("add-source").cloned() {
            els.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&input).small()))
                    .child(
                        Button::new("add-find")
                            .label("Find Skills")
                            .small()
                            .primary()
                            .on_click(cx.listener(|app, _, _, cx| app.add_skills_find(cx))),
                    )
                    .into_any_element(),
            );
        }
        if s.source.is_empty() && !s.known.is_empty() {
            let mut recent = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(t.text_secondary)
                .child("Recent:");
            for (i, (id, _)) in s.known.iter().take(5).enumerate() {
                let id2 = id.clone();
                recent = recent.child(
                    div()
                        .id(("recent", i))
                        .text_color(t.accent)
                        .cursor_pointer()
                        .child(format::short_source(id))
                        .on_click(cx.listener(move |app, _: &ClickEvent, window, cx| {
                            app.add_skills_use_source(id2.clone(), window, cx)
                        })),
                );
            }
            els.push(recent.into_any_element());
        }
        match &s.derived {
            Some(Err(e)) => els.push(danger(&t, e.clone()).into_any_element()),
            Some(Ok(d)) => {
                if let Some(id) = s.identity() {
                    let existing = s.existing();
                    let text = match &existing {
                        Some((layer, url)) if s.url_conflict().is_none() => {
                            format!("Using the source already in {}: {url}", file_label(*layer))
                        }
                        _ => format!(
                            "Saved as {id} from {}",
                            s.url().unwrap_or_else(|| d.url.clone())
                        ),
                    };
                    els.push(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .min_w_0()
                            .child(secondary(&t, text).flex_1().min_w_0())
                            .child(
                                div()
                                    .id("add-edit")
                                    .text_xs()
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .child("Edit")
                                    .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                        if let Some(Sheet {
                                            kind: SheetKind::AddSkills(s),
                                            ..
                                        }) = app.sheet.as_mut()
                                        {
                                            s.edit_open = !s.edit_open;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .into_any_element(),
                    );
                }
                if s.edit_open {
                    if let Some(i) = self.inputs.get("add-identity").cloned() {
                        els.push(
                            div().flex().items_center().gap_2()
                                .child(div().id("name-label").w(px(120.)).text_xs().child("Name in skill.mod")
                                    .tooltip(tip("The name skill.mod uses for this source. A fork is a different source and needs its own name.")))
                                .child(div().flex_1().child(Input::new(&i).small()))
                                .into_any_element(),
                        );
                    }
                    if d.identity.is_none() {
                        els.push(secondary(&t, "Choose a stable name, e.g. example.com/you/tools. Keep it the same for as long as you use this source.").into_any_element());
                    }
                    if let Some(i) = self.inputs.get("add-url").cloned() {
                        els.push(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(120.)).text_xs().child("Git URL"))
                                .child(div().flex_1().child(Input::new(&i).small()))
                                .into_any_element(),
                        );
                    }
                }
                if let Some(c) = s.url_conflict() {
                    els.push(
                        div()
                            .debug_selector(|| "add-url-conflict".to_owned())
                            .child(danger(&t, c))
                            .into_any_element(),
                    );
                    let root = s.root.clone();
                    let repo = s.identity().unwrap_or_default();
                    let layer = s.existing().map(|(l, _)| l).unwrap_or(Layer::Repository);
                    let url = s.url().unwrap_or_default();
                    els.push(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("add-change-url")
                                    .label("Change Git URL…")
                                    .xsmall()
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.close_sheet();
                                        app.open_change_url(
                                            &root,
                                            repo.clone(),
                                            layer,
                                            Some(url.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("add-edit-name")
                                    .label("Edit Name")
                                    .xsmall()
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        if let Some(Sheet {
                                            kind: SheetKind::AddSkills(s),
                                            ..
                                        }) = app.sheet.as_mut()
                                        {
                                            s.edit_open = true;
                                        }
                                        if let Some(i) = app.inputs.get("add-identity").cloned() {
                                            i.update(cx, |i, cx| i.focus(window, cx));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }
            None => {}
        }
        // 2 Version.
        els.push(section(&t, "2  VERSION").into_any_element());
        match &s.versions {
            Load::Idle => {
                els.push(secondary(&t, "Find skills to choose a version.").into_any_element())
            }
            Load::Busy(m) => els.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(secondary(&t, m.clone()))
                    .child(
                        Button::new("add-cancel-lookup")
                            .label("Cancel")
                            .xsmall()
                            .link()
                            .on_click(cx.listener(|app, _, _, cx| {
                                if let Some(Sheet {
                                    kind: SheetKind::AddSkills(s),
                                    ..
                                }) = app.sheet.as_mut()
                                {
                                    if let Some(c) = s.cancel.take() {
                                        c.cancel();
                                    }
                                    s.versions = Load::Idle;
                                    s.skills = Load::Idle;
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
            Load::Failed(e) => els.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(danger(&t, e.clone()))
                    .child(
                        Button::new("add-try-again")
                            .label("Try Again")
                            .xsmall()
                            .on_click(cx.listener(|app, _, _, cx| app.add_skills_find(cx))),
                    )
                    .into_any_element(),
            ),
            Load::Ready(options) => {
                els.push(
                    self.version_dropdown(
                        "add-version",
                        options,
                        s.version,
                        |app, i, cx| app.add_skills_pick_version(Some(i), None, cx),
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        // 3 Skills.
        let options_count = s.skills.ready().map(|(o, _)| o.len()).unwrap_or(0);
        els.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section(&t, "3  SKILLS"))
                .when(options_count > 8, |d| {
                    d.when_some(self.inputs.get("add-filter").cloned(), |d, i| {
                        d.child(div().w(px(180.)).mt_2().child(Input::new(&i).xsmall()))
                    })
                })
                .into_any_element(),
        );
        match &s.skills {
            Load::Idle => els.push(
                secondary(&t, "Skills appear here once a version is chosen.").into_any_element(),
            ),
            Load::Busy(m) => els.push(secondary(&t, m.clone()).into_any_element()),
            Load::Failed(e) => els.push(danger(&t, e.clone()).into_any_element()),
            Load::Ready((options, truncated)) => {
                if options.is_empty() {
                    let v = s
                        .chosen()
                        .map(|c| format::version_str(&c.query))
                        .unwrap_or_default();
                    els.push(secondary(&t, format!(
                        "No skills found in {} {v}. Skillmod looks for SKILL.md files a few folders deep.",
                        format::short_source(&s.identity().unwrap_or_default())
                    )).into_any_element());
                }
                let filter = s.filter.to_lowercase();
                for (i, o) in options.iter().enumerate() {
                    if !filter.is_empty()
                        && !o.name.to_lowercase().contains(&filter)
                        && !o.dir.to_lowercase().contains(&filter)
                    {
                        continue;
                    }
                    let enabled = o.problems.is_empty() && o.already.is_none();
                    let checked = s.selected.contains(&o.dir);
                    let dir = o.dir.clone();
                    let mark = if o.shared_name {
                        icon(
                            if checked { "circle-dot" } else { "circle" },
                            px(14.),
                            if enabled { t.accent } else { t.text_tertiary },
                        )
                    } else {
                        icon(
                            if checked { "square-check" } else { "square" },
                            px(14.),
                            if enabled { t.accent } else { t.text_tertiary },
                        )
                    };
                    let detail: AnyElement = if let Some(g) = o.already {
                        secondary(&t, format!("Already in {g}")).into_any_element()
                    } else if let Some(p) = o.problems.first() {
                        div()
                            .id(("problem", i))
                            .text_xs()
                            .text_color(t.danger)
                            .truncate()
                            .child(format!("⚠ {p}"))
                            .tooltip(tip(o.problems.join("\n")))
                            .into_any_element()
                    } else if o.shared_name {
                        secondary(&t, "Several folders have this name — choose one")
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .truncate()
                            .child(o.description.clone().unwrap_or_default())
                            .into_any_element()
                    };
                    els.push(
                        div()
                            .id(("skill-opt", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .px_1()
                            .rounded(px(4.))
                            .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t.bg_hover)))
                            .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                                app.add_skills_toggle(&dir, cx)
                            }))
                            .child(mark)
                            .child(
                                div()
                                    .w(px(140.))
                                    .flex_none()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if enabled { t.text } else { t.text_secondary })
                                    .child(o.name.clone()),
                            )
                            .child(div().flex_1().min_w_0().child(detail))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(t.text_secondary)
                                    .child(o.dir.clone()),
                            )
                            .into_any_element(),
                    );
                }
                if *truncated {
                    els.push(secondary(&t, "Stopped early; some skills may be missing. Use Add by Folder Path… to add one directly.").into_any_element());
                }
                if s.by_path {
                    if let Some(i) = self.inputs.get("add-path").cloned() {
                        els.push(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&i).small()))
                                .child(
                                    Button::new("add-path-check")
                                        .label("Check")
                                        .small()
                                        .on_click(
                                            cx.listener(|app, _, _, cx| app.add_skills_by_path(cx)),
                                        ),
                                )
                                .into_any_element(),
                        );
                    }
                } else {
                    els.push(
                        div()
                            .id("by-path")
                            .text_xs()
                            .text_color(t.accent)
                            .cursor_pointer()
                            .child("Add by Folder Path…")
                            .on_click(cx.listener(|app, _: &ClickEvent, _, cx| {
                                if let Some(Sheet {
                                    kind: SheetKind::AddSkills(s),
                                    ..
                                }) = app.sheet.as_mut()
                                {
                                    s.by_path = true;
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
        if s.inherits_team() && !s.selected.is_empty() {
            let source = format::short_source(&s.identity().unwrap_or_default());
            els.push(secondary(&t, format!(
                "Uses the team's {source} from skill.mod. Only the skills are saved in skill.local.mod; if the team's version is waiting for your OK, these wait too."
            )).into_any_element());
        }
        if let Some(note) = s.override_note() {
            els.push(warn(&t, note).into_any_element());
        }
        if let Some(w) = s.team_path_warning() {
            els.push(warn(&t, w).into_any_element());
            els.push(
                Checkbox::new("team-path-ok")
                    .label("Teammates have this exact path too (for example, a shared drive)")
                    .checked(s.team_path_ok)
                    .on_click(cx.listener(|app, c: &bool, _, cx| {
                        if let Some(Sheet {
                            kind: SheetKind::AddSkills(s),
                            ..
                        }) = app.sheet.as_mut()
                        {
                            s.team_path_ok = *c;
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        // Footer.
        let layer = s.layer();
        let line = match layer {
            Layer::Local => {
                "Saved in skill.local.mod. Only you, in this repository. Never committed."
                    .to_owned()
            }
            Layer::Repository => {
                let mut l = "Saved in skill.mod. Teammates get it only after you commit skill.mod and skill.sum.".to_owned();
                if !s.has_team_file {
                    l.push_str(&format!(" This creates skill.mod in {}.", s.ws_name));
                }
                l
            }
            Layer::User => {
                "Saved in your skills on this computer. You get it in every repository.".to_owned()
            }
        };
        let scope = s.scope;
        let mut who = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_5()
            .pt_3()
            .border_t_1()
            .border_color(t.border);
        if s.root.is_some() {
            who = who.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .child("WHO SHOULD GET THEM?"),
                    )
                    .child(self.segmented(
                        "add-scope",
                        vec![
                            (
                                "Only me here",
                                scope == ScopeChoice::OnlyMe,
                                ScopeChoice::OnlyMe,
                            ),
                            ("Team", scope == ScopeChoice::Team, ScopeChoice::Team),
                            (
                                "Me everywhere",
                                scope == ScopeChoice::MeEverywhere,
                                ScopeChoice::MeEverywhere,
                            ),
                        ],
                        cx,
                    )),
            );
        }
        who = who.child(secondary(&t, line));
        let blocked = s.blocked();
        let disabled = blocked.is_some() || sheet.busy || sheet.stale.is_some();
        // A source this scope already gets (declared here or by the team)
        // has nothing to add without skills.
        let already_here = s
            .existing()
            .is_some_and(|(l, _)| l == layer || (layer == Layer::Local && l == Layer::Repository));
        let source_only_ok = s.identity().is_some()
            && s.chosen().is_some()
            && s.url_conflict().is_none()
            && !sheet.busy
            && !already_here;
        let mut primary = Button::new("add-primary")
            .label(s.primary_label())
            .primary()
            .small()
            .disabled(disabled)
            .on_click(cx.listener(|app, _, _, cx| app.add_skills_commit(false, cx)));
        if let Some(b) = blocked {
            primary = primary.tooltip(b);
        }
        let footer = div()
            .flex()
            .flex_col()
            .child(who)
            .child(
                self.buttons(
                    vec![self.cancel_button(cx), primary.into_any_element()],
                    Some(
                        Button::new("add-source-only")
                            .label("Add Source Without Skills")
                            .link()
                            .xsmall()
                            .disabled(!source_only_ok)
                            .on_click(cx.listener(|app, _, _, cx| app.add_skills_commit(true, cx)))
                            .into_any_element(),
                    ),
                ),
            )
            .into_any_element();
        (format!("Add skills to {}", s.ws_name), els, footer)
    }

    fn change_version_parts(
        &self,
        s: &ChangeVersionSheet,
        sheet: &Sheet,
        cx: &mut Context<Self>,
    ) -> (String, Vec<AnyElement>, AnyElement, ReviewParts) {
        let t = Tokens::current(cx);
        let mut els: Vec<AnyElement> = Vec::new();
        let mut parts = ReviewParts::default();
        let diff_open = s.open_file.is_some();
        let group = AddSkillsSheet::group_of(s.layer);
        let url_mode = s.change_url.is_some();
        if let Some(c) = &s.change_url {
            self.change_url_head(s, c, &mut els, cx);
        } else {
            els.push(
                div()
                    .text_sm()
                    .text_color(t.text)
                    .child(format!(
                        "Currently {} ({group})",
                        s.current
                            .as_deref()
                            .map(format::version_str)
                            .unwrap_or_else(|| "not pinned".to_owned())
                    ))
                    .into_any_element(),
            );
        }
        match &s.versions {
            Load::Ready(options) => els.push(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(90.)).text_sm().child(if url_mode {
                        "Version"
                    } else {
                        "New version"
                    }))
                    .child(self.version_dropdown(
                        "cv-version",
                        options,
                        s.version,
                        |app, i, cx| app.change_version_pick(i, cx),
                        cx,
                    ))
                    .into_any_element(),
            ),
            Load::Busy(m) => els.push(
                div()
                    .debug_selector(|| "cv-versions-busy".to_owned())
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(url_mode, |d| d.pl(px(92.)))
                    .child(secondary(&t, m.clone()))
                    .when(url_mode, |d| {
                        d.child(
                            Button::new("cu-cancel-lookup")
                                .label("Cancel")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|app, _, _, cx| app.change_url_cancel(cx))),
                        )
                    })
                    .into_any_element(),
            ),
            Load::Failed(e) => els.push(danger(&t, e.clone()).into_any_element()),
            Load::Idle if url_mode => els.push(
                div()
                    .mt_2()
                    .opacity(0.6)
                    .child(secondary(&t, "Find versions at the new URL first."))
                    .into_any_element(),
            ),
            Load::Idle => {}
        }
        // Change Git URL: Apply to only for a Team declaration (§8.8),
        // dimmed until versions at the new URL are listed.
        let show_apply = s.root.is_some() && (!url_mode || s.layer == Layer::Repository);
        let dim = url_mode && s.change_url.as_ref().is_some_and(|c| c.looked_up.is_none());
        if show_apply {
            let apply = s.apply;
            els.push(
                div()
                    .debug_selector(|| "cv-apply".to_owned())
                    .when(dim, |d| d.opacity(0.5))
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_4()
                    .text_sm()
                    .child(div().w(px(90.)).child("Apply to"))
                    .child(self.radio(
                        "cv-team",
                        "Team (after you commit)",
                        apply == Layer::Repository,
                        cx,
                        |app| set_cv_apply(app, Layer::Repository),
                    ))
                    .child(self.radio(
                        "cv-local",
                        "Only me here",
                        apply == Layer::Local,
                        cx,
                        |app| set_cv_apply(app, Layer::Local),
                    ))
                    .into_any_element(),
            );
            if apply == Layer::Repository {
                els.push(
                    div()
                        .when(dim, |d| d.opacity(0.5))
                        .pl(px(98.))
                        .child(secondary(
                            &t,
                            "Teammates switch after you commit skill.mod and skill.sum.",
                        ))
                        .into_any_element(),
                );
            } else if url_mode {
                els.push(
                    div()
                        .when(dim, |d| d.opacity(0.5))
                        .pl(px(98.))
                        .child(secondary(
                            &t,
                            format!(
                                "Only you, in this repository. The team keeps {}.",
                                s.url.clone().unwrap_or_default()
                            ),
                        ))
                        .into_any_element(),
                );
            }
        }
        if url_mode {
            let file = match s.apply {
                Layer::Repository => "skill.mod",
                Layer::Local => "skill.local.mod",
                Layer::User => "your skills",
            };
            els.push(
                div()
                    .id("cu-name-line")
                    .debug_selector(|| "cu-name-line".to_owned())
                    .when(dim, |d| d.opacity(0.5))
                    .mt_2()
                    .text_sm()
                    .text_color(t.text)
                    .tooltip(tip("Teammates, the CLI, and every skill from this source keep using this name. Only where Skillmod downloads it from changes."))
                    .child(format!("The name in {file} stays {}. ⓘ", s.repo))
                    .into_any_element(),
            );
            self.change_url_notes(s, &mut els, cx);
        }
        // Change Git URL names the used skills on its Currently line.
        if !s.used.is_empty() && !url_mode {
            els.push(
                div()
                    .mt_2()
                    .text_sm()
                    .text_color(t.text)
                    .child(format!(
                        "This changes every skill {} uses from {}: {}.",
                        s.ws_name,
                        format::short_source(&s.repo),
                        s.used.join(", ")
                    ))
                    .into_any_element(),
            );
        }
        match &s.review {
            Load::Busy(m) => els.push(secondary(&t, m.clone()).into_any_element()),
            Load::Failed(e) => els.push(danger(&t, e.clone()).into_any_element()),
            Load::Ready(diff) => {
                let v = format::version(&diff.to.version);
                parts.start = els.len();
                let head = s.review_head().unwrap_or_default();
                els.push(
                    section(&t, head)
                        // At the top of the review's file list: no gap above.
                        .when(diff_open, |d| d.mt_0())
                        .debug_selector(|| "review-what-changes".to_owned())
                        .into_any_element(),
                );
                self.review_list(
                    ReviewInput {
                        diff,
                        used: &s.used,
                        expanded: &s.expanded,
                        open_file: s.open_file.as_deref(),
                        mode: s.review_mode(),
                    },
                    &mut els,
                    &mut parts,
                    cx,
                );
                if s.change_url.as_ref().is_some_and(|c| c.uncompared) {
                    els.push(
                        div()
                            .debug_selector(|| "cu-uncompared".to_owned())
                            .child(warn(
                                &t,
                                format!(
                                    "Skillmod couldn't get {} from the current URL, so it can't compare. Look through the files of {} {v} before you switch.",
                                    s.current.as_deref().map(format::version_str).unwrap_or_default(),
                                    s.change_url.as_ref().and_then(|c| c.looked_up.as_deref()).map(crate::sheets::url_short).unwrap_or_default()
                                ),
                            ))
                            .into_any_element(),
                    );
                } else if url_mode && diff.files.is_empty() {
                    els.push(
                        secondary(
                            &t,
                            "Same files as now. Only where Skillmod downloads it from changes.",
                        )
                        .into_any_element(),
                    );
                }
                for b in s.blocking() {
                    els.push(danger(&t, b).into_any_element());
                }
                for w in s.warnings() {
                    els.push(warn(&t, w).into_any_element());
                }
                // What gets written (§8.4).
                let summary = s.files_summary();
                if !summary.is_empty() {
                    els.push(section(&t, "FILES").into_any_element());
                    let mut grid = div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .font_family(MONO)
                        .text_xs();
                    for (k, (f, line)) in summary.into_iter().enumerate() {
                        let short = format::summary_line_short(&line, 36);
                        let mut text = div()
                            .id(("cv-summary", k))
                            .min_w_0()
                            .text_color(t.text_secondary)
                            .child(short.clone());
                        if short != line {
                            text = text.tooltip(tip(line));
                        }
                        grid = grid.child(
                            div()
                                .flex()
                                .gap_3()
                                .child(div().w(px(130.)).flex_none().text_color(t.text).child(f))
                                .child(text),
                        );
                    }
                    els.push(grid.into_any_element());
                }
            }
            Load::Idle => {
                for b in s.blocking() {
                    els.push(
                        div()
                            .debug_selector(|| "cu-conflict".to_owned())
                            .child(danger(&t, b))
                            .into_any_element(),
                    );
                }
                if let Some(url) = s
                    .change_url
                    .as_ref()
                    .filter(|c| c.conflict.is_some())
                    .and_then(|c| c.looked_up.clone())
                {
                    els.push(
                        div()
                            .child(
                                Button::new("cu-conflict-separate")
                                    .label("Add as Separate Source…")
                                    .xsmall()
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.add_as_separate_source(url.clone(), window, cx)
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        let ok = s.review.ready().is_some()
            && s.blocking().is_empty()
            && !s.team_path_blocked(&self.home)
            && !sheet.busy
            && sheet.stale.is_none();
        if matches!(s.review, Load::Ready(_)) {
            parts.start = parts.start.min(els.len());
        } else {
            parts.start = els.len();
        }
        (
            if url_mode {
                format!("Change Git URL of {}", format::short_source(&s.repo))
            } else {
                format!("Change version of {}", format::short_source(&s.repo))
            },
            els,
            self.buttons(
                vec![
                    self.cancel_button(cx),
                    Button::new("cv-primary")
                        .label(s.primary_label())
                        .primary()
                        .small()
                        .disabled(!ok)
                        .on_click(cx.listener(|app, _, _, cx| app.change_version_commit(cx)))
                        .into_any_element(),
                ],
                None,
            ),
            parts,
        )
    }

    /// The review list (§8.3, decision 20): used skills first, then `Not
    /// used here`; `Show` opens a skill's files, and a file opens in the
    /// diff pane. Shared by Change version, Change Git URL, and Trust.
    fn review_list(
        &self,
        input: ReviewInput<'_>,
        els: &mut Vec<AnyElement>,
        parts: &mut ReviewParts,
        cx: &mut Context<Self>,
    ) {
        let t = Tokens::current(cx);
        let diff = input.diff;
        let rows = crate::sheets::review_rows(diff, input.used, input.mode);
        let mut shown_divider = false;
        for (i, row) in rows.into_iter().enumerate() {
            let crate::sheets::ReviewRow {
                name,
                text,
                used: is_used,
                change,
            } = row;
            if !is_used && !shown_divider {
                els.push(secondary(&t, "─ Not used here ─").into_any_element());
                shown_divider = true;
            }
            let selector = format!("cv-skill-{name}");
            let Some(c) = change else {
                els.push(
                    div()
                        .debug_selector(move || selector.clone())
                        .flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .w(px(140.))
                                .flex_none()
                                .truncate()
                                .text_color(t.text)
                                .child(name),
                        )
                        .child(div().text_color(t.text_secondary).child(text))
                        .into_any_element(),
                );
                continue;
            };
            let color = match c.kind {
                SkillChangeKind::Removed | SkillChangeKind::BecameInvalid => t.danger,
                _ => t.text_secondary,
            };
            let files = crate::sheets::skill_files(diff, &c.dir);
            let dir = c.dir.clone();
            let open = input.expanded.contains(&c.dir);
            let mut line = div()
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .w(px(140.))
                        .flex_none()
                        .truncate()
                        .text_color(t.text)
                        .child(name),
                )
                .child(div().flex_1().min_w_0().text_color(color).child(text));
            if !files.is_empty()
                && matches!(
                    c.kind,
                    SkillChangeKind::Changed | SkillChangeKind::Added | SkillChangeKind::Renamed
                )
            {
                let show_selector = format!("cv-show-{}", c.dir);
                line = line.child(
                    div().debug_selector(move || show_selector.clone()).child(
                        Button::new(("cv-show", i))
                            .label(if open { "Hide" } else { "Show" })
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                if let Some((expanded, _)) =
                                    app.sheet.as_mut().and_then(|s| s.review_files_mut())
                                    && !expanded.remove(&dir)
                                {
                                    expanded.insert(dir.clone());
                                }
                                cx.notify();
                            })),
                    ),
                );
            }
            els.push(line.into_any_element());
            if open {
                for (j, f) in files.iter().enumerate() {
                    let (a, d) = crate::sheets::patch_counts(f.patch.as_deref());
                    let rel = f
                        .path
                        .strip_prefix(&format!("{}/", c.dir))
                        .unwrap_or(&f.path)
                        .to_owned();
                    let counts = match (f.binary, input.mode) {
                        (true, ReviewMode::Compared) => "Binary file changed".to_owned(),
                        (true, _) => "Binary file".to_owned(),
                        (false, ReviewMode::Compared) => format!("+{a} −{d}"),
                        (false, _) => format!("New · +{a}"),
                    };
                    let path = f.path.clone();
                    let is_open = input.open_file == Some(f.path.as_str());
                    if is_open {
                        parts.open_row = Some(els.len());
                    }
                    let selector = format!("cv-file-{}", f.path);
                    els.push(
                        div()
                            .id(("cv-file", i * 1000 + j))
                            .debug_selector(move || selector.clone())
                            .pl_5()
                            .flex()
                            .gap_3()
                            .text_xs()
                            .font_family(MONO)
                            .cursor_pointer()
                            .text_color(if is_open { t.accent } else { t.text })
                            .child(div().w(px(220.)).flex_none().truncate().child(rel))
                            .child(div().text_color(t.text_secondary).child(counts))
                            .on_click(cx.listener(move |app, _: &ClickEvent, _, cx| {
                                if let Some((_, open_file)) =
                                    app.sheet.as_mut().and_then(|s| s.review_files_mut())
                                {
                                    *open_file = if open_file.as_deref() == Some(path.as_str()) {
                                        None
                                    } else {
                                        Some(path.clone())
                                    };
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
    }

    /// Change Git URL's notes under the name line (§8.8): the fork's own
    /// name, a URL another source already uses, a local path for the
    /// Team, a local folder in use, and your own override.
    fn change_url_notes(
        &self,
        s: &ChangeVersionSheet,
        els: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let t = Tokens::current(cx);
        let Some(c) = &s.change_url else { return };
        let source = format::short_source(&s.repo);
        let valid =
            crate::sheets::change_url_check(&c.typed, s.url.as_deref(), &self.home).is_none();
        if valid && c.is_fork(&s.repo, &self.home) {
            let url = c.new_url(&self.home).map(|d| d.url).unwrap_or_default();
            els.push(
                div()
                    .debug_selector(|| "cu-fork".to_owned())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(secondary(
                        &t,
                        "To list it under its own name instead, add it as a separate source.",
                    ))
                    .child(
                        Button::new("cu-separate")
                            .label("Add as Separate Source…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.add_as_separate_source(url.clone(), window, cx)
                            })),
                    )
                    .into_any_element(),
            );
        }
        if valid && let Some(info) = c.same_url_info(&s.repo, &self.home) {
            els.push(
                div()
                    .debug_selector(|| "cu-same-url".to_owned())
                    .child(secondary(&t, format!("ⓘ {info}")))
                    .into_any_element(),
            );
        }
        if valid && let Some(w) = s.team_path_warning(&self.home) {
            els.push(
                div()
                    .debug_selector(|| "cu-team-path".to_owned())
                    .child(warn(&t, w))
                    .into_any_element(),
            );
            els.push(
                Checkbox::new("cu-team-path-ok")
                    .label("Teammates have this exact path too (for example, a shared drive)")
                    .checked(c.team_path_ok)
                    .on_click(cx.listener(|app, v: &bool, _, cx| {
                        if let Some(Sheet {
                            kind: SheetKind::ChangeVersion(s),
                            ..
                        }) = app.sheet.as_mut()
                            && let Some(c) = s.change_url.as_mut()
                        {
                            c.team_path_ok = *v;
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if let Some(path) = &c.local_folder {
            els.push(
                div()
                    .debug_selector(|| "cu-local-folder".to_owned())
                    .child(secondary(
                        &t,
                        format!(
                            "ⓘ You use a local folder for {source} ({path}). It stays in use; the new URL applies when you stop using the folder."
                        ),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(url) = &c.own_override {
            els.push(
                div()
                    .debug_selector(|| "cu-own-override".to_owned())
                    .child(secondary(
                        &t,
                        format!(
                            "ⓘ You also have your own version of {source} in skill.local.mod, which still comes from {url}. Change it from its own card."
                        ),
                    ))
                    .into_any_element(),
            );
        }
    }

    /// The top of Change Git URL (§8.8): Currently, New URL, the field
    /// check or lookup result.
    fn change_url_head(
        &self,
        s: &ChangeVersionSheet,
        c: &crate::sheets::ChangeUrlFields,
        els: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let t = Tokens::current(cx);
        let group = AddSkillsSheet::group_of(s.layer);
        let file = match s.layer {
            Layer::Repository => "skill.mod",
            Layer::Local => "skill.local.mod",
            Layer::User => "your skills",
        };
        let used = if s.used.is_empty() {
            "not used by any skill".to_owned()
        } else {
            format!("used by {}", s.used.join(", "))
        };
        els.push(
            div()
                .flex()
                .gap_3()
                .text_sm()
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_color(t.text_secondary)
                        .child("Currently"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_xs()
                                .text_color(t.text)
                                .child(s.url.clone().unwrap_or_default()),
                        )
                        .child(secondary(
                            &t,
                            format!(
                                "{} · {group} ({file}) · {used}",
                                s.current
                                    .as_deref()
                                    .map(format::version_str)
                                    .unwrap_or_default()
                            ),
                        )),
                )
                .into_any_element(),
        );
        if self.offline {
            els.push(
                div()
                    .debug_selector(|| "cu-offline".to_owned())
                    .mt_2()
                    .px_3()
                    .py_1()
                    .rounded(px(6.))
                    .bg(t.info_bg)
                    .text_sm()
                    .text_color(t.text)
                    .child("You're offline. Changing the Git URL needs a connection to check the new URL.")
                    .into_any_element(),
            );
        }
        let input = self.inputs.get("cu-url").cloned();
        let can_find = !self.offline
            && !s.versions.busy()
            && crate::sheets::change_url_check(&c.typed, s.url.as_deref(), &self.home).is_none();
        els.push(
            div()
                .mt_2()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(80.)).flex_none().text_sm().child("New URL"))
                .when_some(input, |d, i| {
                    d.child(div().flex_1().child(Input::new(&i).small()))
                })
                .child(
                    Button::new("cu-find")
                        .label("Find Versions")
                        .small()
                        .disabled(!can_find)
                        .when(self.offline, |b| b.tooltip("You're offline."))
                        .on_click(cx.listener(|app, _, _, cx| app.change_url_find(cx))),
                )
                .into_any_element(),
        );
        let under = |e: AnyElement| div().pl(px(92.)).child(e).into_any_element();
        let live_check = crate::sheets::change_url_check(&c.typed, s.url.as_deref(), &self.home)
            .filter(|m| !m.is_empty());
        if let Some(m) = c.check.clone().filter(|m| !m.is_empty()).or(live_check) {
            els.push(under(
                div()
                    .debug_selector(|| "cu-check".to_owned())
                    .child(danger(&t, m))
                    .into_any_element(),
            ));
        } else if let Ok(d) = crate::sheets::derive_source(&c.typed, &self.home)
            && d.derived_url
        {
            els.push(under(
                secondary(&t, format!("Saved as {}", d.url)).into_any_element(),
            ));
        }
        match &c.found {
            Some(Ok(line)) => els.push(under(
                div()
                    .debug_selector(|| "cu-found".to_owned())
                    .text_xs()
                    .text_color(t.ok)
                    .child(line.clone())
                    .into_any_element(),
            )),
            Some(Err(failure)) => {
                els.push(under(
                    div()
                        .debug_selector(|| "cu-failed".to_owned())
                        .child(danger(&t, failure.message.clone()))
                        .into_any_element(),
                ));
                let mut row = div().flex().gap_2();
                for (i, step) in failure.steps.iter().enumerate() {
                    let step = step.clone();
                    let key = format!("cu-step-{i}");
                    let details = failure.details.clone();
                    let selector = key.clone();
                    row = row.child(
                        div().debug_selector(move || selector.clone()).child(
                            Button::new(("cu-step", i))
                                .label(self.copy_label(&key, step.label()))
                                .xsmall()
                                .on_click(cx.listener(move |app, _, window, cx| match &step {
                                    crate::gitcopy::NextStep::TryAgain => app.change_url_find(cx),
                                    crate::gitcopy::NextStep::CopyCommand(cmd) => {
                                        app.copy_from(key.clone(), cmd.clone(), cx)
                                    }
                                    crate::gitcopy::NextStep::EditUrl
                                    | crate::gitcopy::NextStep::ChangeGitUrl => {
                                        if let Some(i) = app.inputs.get("cu-url").cloned() {
                                            i.update(cx, |i, cx| i.focus(window, cx));
                                            window.dispatch_action(
                                                Box::new(gpui_component::input::SelectAll),
                                                cx,
                                            );
                                        }
                                    }
                                    crate::gitcopy::NextStep::CopyDetails => {
                                        app.copy_from(key.clone(), details.clone(), cx)
                                    }
                                })),
                        ),
                    );
                }
                els.push(under(row.into_any_element()));
            }
            None => {}
        }
    }

    /// Trust and Record Checksum (§9.5): one source.
    fn trust_parts(
        &self,
        ts: &crate::sheets::TrustSheet,
        sheet: &Sheet,
        cx: &mut Context<Self>,
    ) -> (String, Vec<AnyElement>, AnyElement, ReviewParts) {
        let t = Tokens::current(cx);
        let mut parts = ReviewParts::default();
        let s = format::short_source(&ts.repo);
        let v = ts.version.clone();
        let title = format!("Trust {s} {v}?");
        // External change: skill.sum gained this exact checksum (a git
        // pull) while skill.mod still declares this version. Any other
        // change to skill.mod shows the reload strip instead.
        let recorded_elsewhere = !sheet.busy
            && self
                .ws(&ts.root)
                .and_then(|w| w.data.as_ref())
                .is_some_and(|d| {
                    let declared = d
                        .manifests
                        .repos
                        .get(&(Layer::Repository, ts.repo.clone()))
                        .is_some_and(|(dv, _)| format::version_str(dv) == ts.version);
                    declared && !d.untrusted.iter().any(|u| u.repo.as_str() == ts.repo)
                });
        if recorded_elsewhere {
            return (
                title,
                vec![
                    div()
                        .debug_selector(|| "trust-nothing-to-do".to_owned())
                        .text_sm()
                        .text_color(t.text)
                        .child("skill.sum now has this checksum — probably from a teammate's commit. Nothing to do.")
                        .into_any_element(),
                ],
                self.buttons(
                    vec![
                        Button::new("trust-ok")
                            .label("OK")
                            .primary()
                            .small()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.close_sheet();
                                cx.notify();
                            }))
                            .into_any_element(),
                    ],
                    None,
                ),
                parts,
            );
        }
        let row = |label: &str, value: String| {
            div()
                .flex()
                .gap_3()
                .text_sm()
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_color(t.text_secondary)
                        .child(label.to_owned()),
                )
                .child(div().flex_1().min_w_0().text_color(t.text).child(value))
                .into_any_element()
        };
        let mut els = vec![
            div()
                .text_sm()
                .text_color(t.text)
                .child(format!(
                    "Your team's skill.mod uses {s} {v}, but skill.sum has no checksum for it."
                ))
                .into_any_element(),
            div().mt_2().into_any_element(),
            row("From", ts.url.clone()),
        ];
        let mut version_line = v.clone();
        if let Load::Ready(diff) = &ts.review {
            // Core gives the commit's date, not the tag's.
            version_line.push_str(&format!(
                " · commit {}… · committed {}",
                diff.to
                    .revision
                    .to_string()
                    .chars()
                    .take(12)
                    .collect::<String>(),
                format::short_date(diff.to.time)
            ));
        }
        els.push(row("Version", version_line));
        els.push(row(
            "Skills",
            if ts.skills.is_empty() {
                "none used here".to_owned()
            } else {
                format!("{} (used here)", ts.skills.join(", "))
            },
        ));
        els.push(row(
            "Compared",
            crate::sheets::trust_compared_line(ts.from.as_deref()),
        ));
        let root = ts.root.clone();
        let repo = ts.repo.clone();
        if let Some(conflict) = &ts.conflict {
            let (root, repo) = (root.clone(), repo.clone());
            els.push(
                div()
                    .mt_2()
                    .debug_selector(|| "trust-conflict".to_owned())
                    .child(danger(&t, conflict.clone()))
                    .into_any_element(),
            );
            els.push(
                div()
                    .child(
                        Button::new("trust-change-url")
                            .label("Change Git URL…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_change_url(
                                    &root,
                                    repo.clone(),
                                    Layer::Repository,
                                    None,
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .into_any_element(),
            );
        }
        match &ts.review {
            Load::Busy(m) => els.push(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .debug_selector(|| "trust-downloading".to_owned())
                    .child(secondary(&t, m.clone()))
                    .child(
                        Button::new("trust-cancel-download")
                            .label("Cancel")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.close_sheet();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
            Load::Failed(e) => {
                els.push(div().mt_2().child(danger(&t, e.clone())).into_any_element());
                let mut steps = div().flex().gap_2();
                let failure = ts.failure.clone().unwrap_or_default();
                let mut list = failure.steps.clone();
                if !list.contains(&crate::gitcopy::NextStep::TryAgain) {
                    list.push(crate::gitcopy::NextStep::TryAgain);
                }
                for (i, step) in list.into_iter().enumerate() {
                    let (root, repo) = (root.clone(), repo.clone());
                    let key = format!("trust-step-{i}");
                    let details = failure.details.clone();
                    let selector = key.clone();
                    steps = steps.child(
                        div().debug_selector(move || selector.clone()).child(
                            Button::new(("trust-step", i))
                                .label(self.copy_label(&key, step.label()))
                                .xsmall()
                                .on_click(cx.listener(move |app, _, window, cx| match &step {
                                    crate::gitcopy::NextStep::TryAgain => {
                                        app.open_trust(&root, repo.clone(), cx)
                                    }
                                    crate::gitcopy::NextStep::CopyCommand(c) => {
                                        app.copy_from(key.clone(), c.clone(), cx)
                                    }
                                    crate::gitcopy::NextStep::EditUrl
                                    | crate::gitcopy::NextStep::ChangeGitUrl => {
                                        app.open_change_url(
                                            &root,
                                            repo.clone(),
                                            Layer::Repository,
                                            None,
                                            window,
                                            cx,
                                        )
                                    }
                                    crate::gitcopy::NextStep::CopyDetails => {
                                        app.copy_from(key.clone(), details.clone(), cx)
                                    }
                                })),
                        ),
                    );
                }
                els.push(steps.into_any_element());
            }
            Load::Ready(diff) => {
                let to = format::version(&diff.to.version);
                parts.start = els.len();
                els.push(
                    section(
                        &t,
                        match &ts.from {
                            Some(f) => format!("WHAT CHANGES   {} → {to}", format::version_str(f)),
                            None => "WHAT CHANGES".to_owned(),
                        },
                    )
                    .when(ts.open_file.is_some(), |d| d.mt_0())
                    .debug_selector(|| "review-what-changes".to_owned())
                    .into_any_element(),
                );
                self.review_list(
                    ReviewInput {
                        diff,
                        used: &ts.skills,
                        expanded: &ts.expanded,
                        open_file: ts.open_file.as_deref(),
                        mode: ts.review_mode(),
                    },
                    &mut els,
                    &mut parts,
                    cx,
                );
                for b in crate::sheets::review_blocking(diff) {
                    els.push(
                        div()
                            .debug_selector(|| "trust-blocking".to_owned())
                            .child(danger(&t, b))
                            .into_any_element(),
                    );
                }
                els.push(
                    div()
                        .mt_2()
                        .text_sm()
                        .text_color(t.text)
                        .child("If you trust it, Skillmod records its checksum in skill.sum and puts its skills in place. Committing skill.sum tells teammates this exact content is the one to use.")
                        .into_any_element(),
                );
                els.push(
                    div()
                        .mt_2()
                        .debug_selector(|| "trust-sum-line".to_owned())
                        .font_family(MONO)
                        .text_xs()
                        .text_color(t.text_secondary)
                        .child(format!(
                            "skill.sum   + {} {v} {}",
                            ts.repo,
                            ts.hash.clone().unwrap_or_else(|| "h1:…".to_owned())
                        ))
                        .into_any_element(),
                );
            }
            Load::Idle => {}
        }
        if !ts.others.is_empty() {
            els.push(
                div()
                    .mt_2()
                    .child(secondary(
                        &t,
                        format!(
                            "{} waiting: {}. You'll trust {} on {} own.",
                            if ts.others.len() == 1 {
                                "1 more source is".to_owned()
                            } else {
                                format!("{} more sources are", ts.others.len())
                            },
                            ts.others.join(", "),
                            if ts.others.len() == 1 { "it" } else { "each" },
                            "its",
                        ),
                    ))
                    .into_any_element(),
            );
        }
        if matches!(ts.review, Load::Ready(_)) {
            parts.start = parts.start.min(els.len());
        } else {
            parts.start = els.len();
        }
        let ok = matches!(ts.review, Load::Ready(_))
            && ts.blocking().is_empty()
            && !sheet.busy
            && sheet.stale.is_none();
        (
            title,
            els,
            self.buttons(
                vec![
                    self.cancel_button(cx),
                    Button::new("trust-primary")
                        .label("Trust and Record in skill.sum")
                        .primary()
                        .small()
                        .disabled(!ok)
                        .on_click(cx.listener(|app, _, _, cx| app.trust_commit(cx)))
                        .into_any_element(),
                ],
                None,
            ),
            parts,
        )
    }

    // ------------------------------------------------------------------
    // Sources tab (§6)

    /// The Sources tab.
    pub fn render_sources(&self, ws: &Ws, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let root = ws.root.clone();
        let mut col = div()
            .id("sources")
            .track_focus(&self.panes.main_focus)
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
            .px_4()
            .pb_6()
            .map(|d| self.main_focus_ring(d, &t));
        // The header's "+ Add skills" is the one entry point for adding.
        let checked = match self
            .updates_at
            .get(&crate::prefs::ws_key(ws.root.as_deref()))
        {
            Some(at) => format!(
                "Updates checked {}",
                format::relative(*at, skillmod_core::store::Timestamp::now())
            ),
            None => "Updates not checked yet".to_owned(),
        };
        col = col.child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .py_2()
                .child(div().text_xs().text_color(t.text_secondary).child(checked))
                .child(
                    Button::new("src-verify")
                        .label("Verify…")
                        .small()
                        .on_click(cx.listener(|app, _, _, cx| app.open_verify(cx))),
                )
                .child(
                    Button::new("src-updates")
                        .label("Check for Updates")
                        .small()
                        .disabled(self.offline)
                        .when(self.offline, |b| b.tooltip("You're offline."))
                        .on_click(cx.listener(|app, _, _, cx| app.check_updates(cx))),
                ),
        );
        let Some(data) = ws.data.clone() else {
            return col.child(secondary(&t, "Reading skills…"));
        };
        if ws.root.is_some() && data.not_committed == Some(true) {
            let r = root.clone();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .text_sm()
                    .text_color(t.text_secondary)
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .child("Not committed yet — teammates don't have these changes.")
                    .child(
                        Button::new("src-show-changes")
                            .label("Show Changes")
                            .xsmall()
                            .link()
                            .on_click(cx.listener(move |app, _, _, cx| app.show_changes(&r, cx))),
                    ),
            );
        }
        let listing = data.listing.as_ref().and_then(|l| {
            if ws.root.is_some() {
                l.repository.as_ref()
            } else {
                l.user.as_ref()
            }
        });
        let repos = listing.map(|l| l.repos.clone()).unwrap_or_default();
        if repos.is_empty() {
            return col.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_8()
                    .child(div().text_sm().text_color(t.text_secondary).child(
                        if ws.root.is_some() {
                            "This repository doesn't draw skills from any Git repository yet."
                        } else {
                            "You don't draw skills from any Git repository yet."
                        },
                    ))
                    .child(
                        Button::new("src-empty-add")
                            .label("Add Skills…")
                            .primary()
                            .small()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.open_add_skills(window, cx)),
                            ),
                    ),
            );
        }
        let updates = self
            .updates
            .get(&crate::prefs::ws_key(ws.root.as_deref()))
            .cloned()
            .unwrap_or_default();
        let groups: Vec<(Layer, &str)> = if ws.root.is_some() {
            vec![(Layer::Repository, "TEAM"), (Layer::Local, "ONLY ME HERE")]
        } else {
            vec![(Layer::User, "ME EVERYWHERE")]
        };
        let mut unused: Vec<(Layer, String)> = Vec::new();
        let home = self.home.clone();
        for (layer, title) in groups {
            // One card per declaration (§6): a team declaration that your
            // Only me here one overrides keeps its own card.
            let mut cards: Vec<(skillmod_core::ops::list::ListedRepo, Option<String>)> = repos
                .iter()
                .filter(|r| r.owner == layer)
                .map(|r| (r.clone(), None))
                .collect();
            for r in repos.iter().filter(|r| r.owner != layer) {
                let Some((over_layer, version)) = &r.overrides else {
                    continue;
                };
                if *over_layer != layer {
                    continue;
                }
                let repo = r.repo.to_string();
                let source = data
                    .manifests
                    .repos
                    .get(&(layer, repo.clone()))
                    .and_then(|(_, url)| skillmod_core::store::GitUrl::parse(url).ok())
                    .unwrap_or_else(|| r.source.clone());
                let mapped = data
                    .manifests
                    .maps
                    .iter()
                    .any(|(l, rr, _)| *l == layer && *rr == repo);
                let note = format!(
                    "You use your Only me here {} instead, in this repository",
                    format::version(&r.version)
                );
                cards.push((
                    skillmod_core::ops::list::ListedRepo {
                        repo: r.repo.clone(),
                        version: version.clone(),
                        source,
                        owner: layer,
                        overrides: None,
                        cache: CacheState::Missing,
                        mapped: mapped || r.mapped,
                    },
                    Some(note),
                ));
            }
            cards.sort_by_key(|a| a.0.repo.to_string());
            if cards.is_empty() {
                continue;
            }
            col = col.child(section(&t, title));
            for (i, (r, overridden_note)) in cards.iter().enumerate() {
                let repo = r.repo.to_string();
                let skills: Vec<String> = data
                    .manifests
                    .maps
                    .iter()
                    .filter(|(l, rr, _)| *l == layer && *rr == repo)
                    .map(|(_, _, d)| d.rsplit('/').next().unwrap_or(d).to_owned())
                    .collect();
                if !r.mapped {
                    unused.push((layer, repo.clone()));
                }
                let replaced = matches!(r.cache, CacheState::Replaced { .. });
                let local_dir = data.manifests.replaces.get(&repo).map(|(_, d)| d.clone());
                let version_text = if replaced {
                    format!(
                        "✎ Your local folder {}",
                        local_dir.clone().unwrap_or_default()
                    )
                } else {
                    format::version(&r.version)
                };
                let update = updates
                    .iter()
                    .find(|(rr, l, _)| *rr == repo && *l == layer)
                    .map(|(_, _, v)| v.clone());
                let url = r.source.redacted();
                let url = if url.starts_with('/') || url.starts_with("file://") {
                    format::path_display(Path::new(url.trim_start_matches("file://")), Some(&home))
                } else {
                    url
                };
                let mut second = format!("{} · from {}", repo, url);
                if let Some((l, v)) = &r.overrides {
                    second = format!(
                        "overrides the {}'s {} for you · {second}",
                        if *l == Layer::Repository {
                            "team"
                        } else {
                            "user"
                        },
                        format::version(v)
                    );
                }
                if let Some(note) = overridden_note {
                    second = format!("{note} · {second}");
                }
                let id = i + if layer == Layer::Local { 1000 } else { 0 };
                let this = cx.entity().downgrade();
                let menu_repo = repo.clone();
                let menu_url = r.source.redacted();
                let menu_root = root.clone();
                let cv_repo = repo.clone();
                let cv_root = root.clone();
                let stop_repo = repo.clone();
                let stop_root = root.clone();
                let remove_unused_repo = repo.clone();
                let remove_unused_root = root.clone();
                let mut actions = div().flex().items_center().gap_2();
                if !r.mapped {
                    actions = actions.child(
                        Button::new(("src-remove-unused", id))
                            .label("Remove Unused…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.confirm_remove_source(
                                    &remove_unused_root,
                                    remove_unused_repo.clone(),
                                    layer,
                                );
                                cx.notify();
                            })),
                    );
                } else if replaced {
                    actions = actions.child(
                        Button::new(("src-stop-local", id))
                            .label("Stop Using Local Folder…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.confirm_stop_local(&stop_root, stop_repo.clone(), layer);
                                cx.notify();
                            })),
                    );
                } else {
                    actions = actions.child(
                        Button::new(("src-cv", id))
                            .label("Change Version…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_change_version(
                                    &cv_root,
                                    cv_repo.clone(),
                                    layer,
                                    None,
                                    window,
                                    cx,
                                )
                            })),
                    );
                }
                actions = actions.child(
                    Button::new(("src-more", id))
                        .icon(gpui_component::Icon::empty().path(icon_path("ellipsis")))
                        .xsmall()
                        .ghost()
                        .tooltip(format!("More actions for {}", format::short_source(&repo)))
                        .dropdown_menu(move |menu, _, _| {
                            let (t1, t2, t3) = (this.clone(), this.clone(), this.clone());
                            let (r1, r2, r3) =
                                (menu_repo.clone(), menu_repo.clone(), menu_repo.clone());
                            let (w1, w3) = (menu_root.clone(), menu_root.clone());
                            let url = menu_url.clone();
                            let mut menu = menu
                                .item(PopupMenuItem::new("Use a Local Folder…").on_click(
                                    move |_, window, cx| {
                                        t1.update(cx, |app, cx| {
                                            app.open_local_folder(&w1, r1.clone(), window, cx)
                                        })
                                        .ok();
                                    },
                                ))
                                .item(PopupMenuItem::new("Copy Git URL").on_click(
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            url.clone(),
                                        ));
                                    },
                                ));
                            if r2.starts_with("github.com/") || r2.starts_with("gitlab.com/") {
                                let page = format!("https://{r2}");
                                menu = menu.item(
                                    PopupMenuItem::new("Open Source Page")
                                        .on_click(move |_, _, cx| cx.open_url(&page)),
                                );
                            }
                            let w2 = menu_root.clone();
                            let r2c = r2.clone();
                            menu = menu.item(PopupMenuItem::new("Change Git URL…").on_click(
                                move |_, window, cx| {
                                    t2.update(cx, |app, cx| {
                                        app.open_change_url(
                                            &w2,
                                            r2c.clone(),
                                            layer,
                                            None,
                                            window,
                                            cx,
                                        )
                                    })
                                    .ok();
                                },
                            ));
                            menu.separator()
                                .item(PopupMenuItem::new("Remove Source…").on_click(
                                    move |_, _, cx| {
                                        t3.update(cx, |app, cx| {
                                            app.confirm_remove_source(&w3, r3.clone(), layer);
                                            cx.notify();
                                        })
                                        .ok();
                                    },
                                ))
                        }),
                );
                col = col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .py_2()
                        .border_b_1()
                        .border_color(t.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text)
                                        .child(format::short_source(&repo)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .text_sm()
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_color(t.text)
                                                .child(version_text),
                                        )
                                        .when_some(update, |d, v| {
                                            d.child(
                                                div()
                                                    .id(("upd", id))
                                                    .text_color(t.accent)
                                                    .child(format!("↑ {}", format::version_str(&v)))
                                                    .tooltip(tip("Update available")),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id(("src-second", id))
                                .min_w_0()
                                .text_xs()
                                .text_color(t.text_secondary)
                                .truncate()
                                .child(second.clone())
                                .tooltip(tip(second)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(secondary(
                                    &t,
                                    if skills.is_empty() {
                                        "not used by any skill".to_owned()
                                    } else {
                                        format!(
                                            "{}: {}",
                                            format::plural(skills.len(), "skill", "skills"),
                                            skills.join(", ")
                                        )
                                    },
                                ))
                                .child(actions),
                        ),
                );
            }
        }
        if !unused.is_empty() {
            let layer = unused[0].0;
            let names: Vec<String> = unused
                .iter()
                .filter(|(l, _)| *l == layer)
                .map(|(_, r)| r.clone())
                .collect();
            let r = root.clone();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .text_sm()
                    .text_color(t.text_secondary)
                    .child(if unused.len() == 1 {
                        "1 source isn't used by any skill.".to_owned()
                    } else {
                        format!("{} sources aren't used by any skill.", unused.len())
                    })
                    .child(
                        Button::new("src-tidy")
                            .label("Remove Unused Sources…")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.confirm_tidy(&r, layer, names.clone());
                                cx.notify();
                            })),
                    ),
            );
        }
        // Turned off (§6.3).
        if !data.manifests.disables.is_empty() {
            col = col.child(section(&t, "TURNED OFF"));
            let team_names: Vec<String> = data
                .manifests
                .maps
                .iter()
                .filter(|(l, _, _)| *l == Layer::Repository)
                .map(|(_, _, d)| d.rsplit('/').next().unwrap_or(d).to_owned())
                .collect();
            let local_names: Vec<String> = data
                .manifests
                .maps
                .iter()
                .filter(|(l, _, _)| *l == Layer::Local)
                .map(|(_, _, d)| d.rsplit('/').next().unwrap_or(d).to_owned())
                .collect();
            for (i, (layer, name)) in data.manifests.disables.iter().enumerate() {
                let (text, action): (String, Option<(&str, UiAction)>) = match layer {
                    Layer::Local if team_names.contains(name) => (
                        "turned off for you · the team still has it".to_owned(),
                        Some((
                            "Turn Back On",
                            UiAction::TurnBackOn {
                                name: name.clone(),
                                layer: *layer,
                            },
                        )),
                    ),
                    Layer::Local => (
                        format!(
                            "turned off for you · no team skill has this name now. If the team adds \"{name}\" later, you won't get it."
                        ),
                        Some((
                            "Remove",
                            UiAction::TurnBackOn {
                                name: name.clone(),
                                layer: *layer,
                            },
                        )),
                    ),
                    Layer::Repository if local_names.contains(name) => (
                        format!(
                            "turned off in skill.mod · your Only me here \"{name}\" turns it back on for you"
                        ),
                        None,
                    ),
                    Layer::Repository => (
                        if team_names.contains(name) {
                            "turned off in skill.mod for the team".to_owned()
                        } else {
                            "turned off in skill.mod for the team · has no effect".to_owned()
                        },
                        Some((
                            "Remove from Team…",
                            UiAction::TurnBackOn {
                                name: name.clone(),
                                layer: *layer,
                            },
                        )),
                    ),
                    // Nothing sits below your own skills, so a disable
                    // there can't hide anything.
                    Layer::User => (
                        "turned off in your skills · has no effect".to_owned(),
                        Some((
                            "Remove",
                            UiAction::TurnBackOn {
                                name: name.clone(),
                                layer: *layer,
                            },
                        )),
                    ),
                };
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .text_sm()
                    .child(
                        div()
                            .w(px(140.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text)
                            .child(name.clone()),
                    )
                    .child(div().flex_1().text_color(t.text_secondary).child(text));
                if let Some((label, action)) = action {
                    row = row.child(Button::new(("off", i)).label(label).xsmall().on_click(
                        cx.listener(move |app, _, window, cx| {
                            app.perform(action.clone(), window, cx)
                        }),
                    ));
                }
                col = col.child(row);
            }
        }
        col
    }

    // ------------------------------------------------------------------
    // Command palette (§13.2)

    /// Opens the palette.
    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette_index = 0;
        self.palette_input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    /// Palette entries for the current query.
    pub fn palette_items(&self, query: &str) -> Vec<PaletteItem> {
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let matches = |s: &str| {
            let s = s.to_lowercase();
            words.iter().all(|w| s.contains(w.as_str()))
        };
        let mut out = Vec::new();
        // Skills: current workspace first.
        let mut order: Vec<&Ws> = Vec::new();
        if let Some(c) = self.current() {
            order.push(c);
        }
        order.extend(self.workspaces.iter().filter(|w| w.root != self.selected));
        if !words.is_empty() {
            // Each skill once: Me everywhere skills only under Me everywhere,
            // and a folder seen from several repositories only once.
            let mut seen_paths = std::collections::BTreeSet::new();
            for ws in order {
                let agent = self.agent_for(ws);
                for r in self.all_rows(ws, agent) {
                    if !matches(&r.name) || r.group == crate::model::GroupKind::CantInspect {
                        continue;
                    }
                    if ws.root.is_some() && r.group == crate::model::GroupKind::MeEverywhere {
                        continue;
                    }
                    if let Some(p) = &r.path
                        && !seen_paths.insert(p.clone())
                    {
                        continue;
                    }
                    let place = if ws.name.eq_ignore_ascii_case(r.group.label()) {
                        ws.name.clone()
                    } else {
                        format!("{} · {}", ws.name, r.group.label())
                    };
                    let status = if r.status == crate::model::RowStatus::Loaded {
                        String::new()
                    } else {
                        format!(" · {}", r.status.phrase())
                    };
                    out.push(PaletteItem::Skill {
                        root: ws.root.clone(),
                        key: r.key.clone(),
                        label: format!("{}   {place}{status}", r.name),
                    });
                }
            }
            for ws in &self.workspaces {
                if matches(&ws.name) {
                    out.push(PaletteItem::Repo {
                        root: ws.root.clone(),
                        label: ws.name.clone(),
                    });
                }
            }
        }
        let mut actions: Vec<(String, &'static str, PaletteAction)> = vec![
            ("Add Skills…".into(), "⌘N", PaletteAction::AddSkills),
            ("Add Repository…".into(), "⌘O", PaletteAction::AddRepository),
            ("Sync Now".into(), "⌘R", PaletteAction::SyncNow),
            ("Sync All".into(), "⇧⌘R", PaletteAction::SyncAll),
            (
                "Check for Updates".into(),
                "⌘U",
                PaletteAction::CheckUpdates,
            ),
            ("Verify Skills".into(), "⇧⌘V", PaletteAction::Verify),
            (
                "Show Only What Needs Attention".into(),
                "",
                PaletteAction::NeedsAttention,
            ),
            (
                "Clean Up Downloads…".into(),
                "",
                PaletteAction::CleanDownloads,
            ),
            ("Agent Settings…".into(), "", PaletteAction::AgentSettings),
            ("Settings…".into(), "⌘,", PaletteAction::Settings),
            (
                crate::actions::sidebar_toggle_title(self.sidebar_on()).into(),
                "⌃⌘S",
                PaletteAction::ToggleSidebar,
            ),
        ];
        // Pane commands (§4.1.4). The Sources tab has no inspector.
        if self.current().is_none_or(|w| w.tab == Tab::Skills) {
            actions.push((
                crate::actions::inspector_toggle_title(self.inspector_on()).into(),
                "⌘I",
                PaletteAction::ToggleInspector,
            ));
        }
        actions.push(("Reset Layout".into(), "", PaletteAction::ResetLayout));
        // Preview as a teammate (§5.4.1): only in a repository's Skills tab.
        if let Some(ws) = self.current()
            && ws.tab == Tab::Skills
        {
            if ws.preview.is_some() {
                actions.push(("Stop Preview".into(), "⌥⌘P", PaletteAction::TogglePreview));
            } else if self.preview_unavailable(ws).is_none() {
                actions.push((
                    "Preview as a Teammate".into(),
                    "⌥⌘P",
                    PaletteAction::TogglePreview,
                ));
            }
        }
        // The Git hooks toggle for the current repository (§16.2).
        if self.selected.is_some()
            && let Some(state) = self.current_hooks_state()
        {
            actions.push((
                crate::hooks::toggle_title(Some(state)).into(),
                "",
                PaletteAction::ToggleHooks,
            ));
        }
        if self.selected.is_some() {
            actions.push((
                "Show Changes Not Committed".into(),
                "",
                PaletteAction::ShowChanges,
            ));
            actions.push((
                "Open skill.mod".into(),
                "",
                PaletteAction::OpenFile(Layer::Repository),
            ));
            actions.push((
                "Open skill.local.mod".into(),
                "",
                PaletteAction::OpenFile(Layer::Local),
            ));
        }
        if let Some(u) = self.current().and_then(|w| w.undo.last()) {
            actions.push((format!("Undo {}", u.label), "⌘Z", PaletteAction::Undo));
        }
        for (i, a) in self.enabled.iter().enumerate() {
            actions.push((
                format!("Show Agent: {}", a.display_name),
                ["⌘1", "⌘2", "⌘3", "⌘4", "⌘5", "⌘6", "⌘7", "⌘8", "⌘9"]
                    .get(i)
                    .copied()
                    .unwrap_or(""),
                PaletteAction::Agent(a.id),
            ));
        }
        // One Trust action per waiting source; never Trust All (§9.5).
        if let Some(ws) = self.current() {
            for w in self.waiting_sources(ws) {
                actions.push((
                    format!(
                        "Trust {} {}…",
                        format::short_source(&w.repo),
                        format::version_str(&w.version)
                    ),
                    "",
                    PaletteAction::Ui(UiAction::TrustChecksum {
                        repo: w.repo.clone(),
                    }),
                ));
            }
            // Change Git URL with no selection: one entry per declared
            // source, naming the group when a source is declared twice.
            if ws.selected.is_none()
                && let Some(d) = ws.data.as_ref()
            {
                for (layer, repo) in d.manifests.repos.keys() {
                    let twice = d.manifests.repos.keys().filter(|(_, r)| r == repo).count() > 1;
                    actions.push((
                        if twice {
                            format!(
                                "Change Git URL of {} ({})…",
                                format::short_source(repo),
                                AddSkillsSheet::group_of(*layer)
                            )
                        } else {
                            format!("Change Git URL of {}…", format::short_source(repo))
                        },
                        "",
                        PaletteAction::Ui(UiAction::ChangeGitUrl {
                            repo: repo.clone(),
                            layer: *layer,
                        }),
                    ));
                }
            }
        }
        // Context-aware: actions on the selected skill.
        if let Some(ws) = self.current()
            && let Some(key) = &ws.selected
            && let Some(row) = self
                .all_rows(ws, self.agent_for(ws))
                .into_iter()
                .find(|r| &r.key == key)
            && let Some(m) = self.inspector_for(ws, &row)
        {
            for a in m.actions {
                actions.push((
                    format!("{} ({})", a.label, row.name),
                    "",
                    PaletteAction::Ui(a.action),
                ));
            }
        }
        // Read-only while previewing as a teammate (§5.4.1): no command
        // that edits, places, or writes anything.
        let previewing = self.previewing();
        for (label, shortcut, action) in actions {
            if previewing && action.edits() {
                continue;
            }
            if words.is_empty() || matches(&label) {
                out.push(PaletteItem::Action {
                    label,
                    shortcut,
                    action,
                });
            }
        }
        out
    }

    /// Moves the palette selection.
    pub fn palette_move(&mut self, delta: i32, cx: &mut Context<Self>) {
        let query = self.palette_input.read(cx).value().to_string();
        let n = self.palette_items(&query).len() as i32;
        if n > 0 {
            self.palette_index = ((self.palette_index as i32 + delta).rem_euclid(n)) as usize;
        }
        cx.notify();
    }

    /// Runs the selected palette entry.
    pub fn palette_run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.palette_input.read(cx).value().to_string();
        let items = self.palette_items(&query);
        if let Some(item) = items.get(self.palette_index).cloned() {
            self.palette_run(item, window, cx);
        }
    }

    fn palette_run(&mut self, item: PaletteItem, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        window.focus(&self.focus);
        match item {
            PaletteItem::Skill { root, key, .. } => {
                self.select(root, cx);
                self.set_tab(Tab::Skills, cx);
                if let Some(ws) = self.current_mut() {
                    ws.filter = Default::default();
                }
                self.select_row(Some(key), cx);
            }
            PaletteItem::Repo { root, .. } => self.select(root, cx),
            PaletteItem::Action { action, .. } => {
                let root = self.selected.clone();
                match action {
                    PaletteAction::AddSkills => self.open_add_skills(window, cx),
                    PaletteAction::AddRepository => self.prompt_add_repository(window, cx),
                    PaletteAction::SyncNow => self.sync(&root, false, cx),
                    PaletteAction::SyncAll => self.sync_all(cx),
                    PaletteAction::CheckUpdates => self.check_updates(cx),
                    PaletteAction::Verify => self.open_verify(cx),
                    PaletteAction::NeedsAttention => {
                        if let Some(ws) = self.current_mut() {
                            ws.filter.scope = ScopeFilter::NeedsAttention;
                            ws.tab = Tab::Skills;
                        }
                    }
                    PaletteAction::CleanDownloads => self.open_storage_cleanup(cx),
                    PaletteAction::AgentSettings => {
                        self.open_settings(crate::settings::SettingsTab::Agents, cx)
                    }
                    PaletteAction::Settings => {
                        let tab = self.settings.tab;
                        self.open_settings(tab, cx)
                    }
                    PaletteAction::TogglePreview => self.toggle_preview(cx),
                    PaletteAction::ToggleHooks => self.toggle_current_hooks(cx),
                    PaletteAction::ShowChanges => self.show_changes(&root, cx),
                    PaletteAction::OpenFile(layer) => {
                        if let Some(f) = self
                            .current()
                            .and_then(|w| w.workspace.as_ref())
                            .and_then(|w| w.layer_files(layer).ok())
                        {
                            if f.manifest.exists() {
                                cx.open_with_system(&f.manifest);
                            } else {
                                self.toast(
                                    format!("{} doesn't exist yet.", file_label(layer)),
                                    Vec::new(),
                                );
                            }
                        }
                    }
                    PaletteAction::Undo => self.undo(cx),
                    PaletteAction::Agent(id) => self.select_agent(id, cx),
                    PaletteAction::Ui(a) => self.perform(a, window, cx),
                    PaletteAction::ToggleSidebar => self.toggle_sidebar(window, cx),
                    PaletteAction::ToggleInspector => self.toggle_inspector(window, cx),
                    PaletteAction::ResetLayout => self.reset_layout(cx),
                }
            }
        }
        cx.notify();
    }

    /// The palette overlay.
    pub fn render_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::current(cx);
        let query = self.palette_input.read(cx).value().to_string();
        let items = self.palette_items(&query);
        let mut list = div()
            .id("palette-list")
            .flex()
            .flex_col()
            .max_h(px(380.))
            .overflow_y_scroll()
            .py_1();
        let mut last_section = "";
        for (i, item) in items.iter().enumerate().take(60) {
            let section_name = match item {
                PaletteItem::Skill { .. } => "SKILLS",
                PaletteItem::Repo { .. } => "REPOSITORIES",
                PaletteItem::Action { .. } => "ACTIONS",
            };
            if section_name != last_section {
                list = list.child(
                    div()
                        .px_3()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_secondary)
                        .child(section_name),
                );
                last_section = section_name;
            }
            let (label, shortcut) = match item {
                PaletteItem::Skill { label, .. } | PaletteItem::Repo { label, .. } => {
                    (label.clone(), "")
                }
                PaletteItem::Action {
                    label, shortcut, ..
                } => (label.clone(), *shortcut),
            };
            let selected = i == self.palette_index;
            let item2 = item.clone();
            list = list.child(
                div()
                    .id(("pal", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .h(px(28.))
                    .mx_1()
                    .rounded(px(4.))
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.bg_selected))
                    .hover(|s| s.bg(t.bg_hover))
                    .on_click(cx.listener(move |app, _: &ClickEvent, window, cx| {
                        app.palette_run(item2.clone(), window, cx)
                    }))
                    .child(div().text_color(t.text).child(label))
                    .child(div().text_xs().text_color(t.text_secondary).child(shortcut)),
            );
        }
        if items.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(t.text_secondary)
                    .child("No matches."),
            );
        }
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(80.))
            .child(
                div()
                    .id("palette")
                    .key_context(crate::actions::PALETTE)
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .bg(t.bg_raised)
                    .border_1()
                    .border_color(t.border)
                    .shadow_lg()
                    .occlude()
                    .on_action(
                        cx.listener(|app, _: &crate::actions::PalettePrevious, _, cx| {
                            app.palette_move(-1, cx)
                        }),
                    )
                    .on_action(cx.listener(|app, _: &crate::actions::PaletteNext, _, cx| {
                        app.palette_move(1, cx)
                    }))
                    .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                        app.palette_open = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(t.border)
                            .child(Input::new(&self.palette_input)),
                    )
                    .child(list),
            )
    }
}

fn set_local_apply(app: &mut SkillmodApp, layer: Layer) {
    if let Some(Sheet {
        kind: SheetKind::LocalFolder(s),
        ..
    }) = app.sheet.as_mut()
    {
        s.apply = layer;
    }
}

fn set_cv_apply(app: &mut SkillmodApp, layer: Layer) {
    if let Some(Sheet {
        kind: SheetKind::ChangeVersion(s),
        ..
    }) = app.sheet.as_mut()
    {
        s.apply = layer;
    }
}

/// A palette entry.
#[derive(Clone, Debug)]
pub enum PaletteItem {
    /// A skill row.
    Skill {
        /// Workspace.
        root: Root,
        /// Row key.
        key: String,
        /// Label.
        label: String,
    },
    /// A workspace.
    Repo {
        /// Workspace.
        root: Root,
        /// Label.
        label: String,
    },
    /// An action.
    Action {
        /// Label.
        label: String,
        /// Shortcut text.
        shortcut: &'static str,
        /// What it does.
        action: PaletteAction,
    },
}

/// Palette actions.
#[derive(Clone, Debug)]
pub enum PaletteAction {
    /// Add Skills…
    AddSkills,
    /// Add Repository…
    AddRepository,
    /// Sync Now.
    SyncNow,
    /// Sync All.
    SyncAll,
    /// Check for Updates.
    CheckUpdates,
    /// Verify Skills.
    Verify,
    /// Show Only What Needs Attention.
    NeedsAttention,
    /// Clean Up Downloads…
    CleanDownloads,
    /// Agent Settings…
    AgentSettings,
    /// Show Changes Not Committed.
    ShowChanges,
    /// Open a manifest.
    OpenFile(Layer),
    /// Undo.
    Undo,
    /// Show Agent.
    Agent(&'static str),
    /// An inspector action.
    Ui(UiAction),
    /// Show Sidebar / Hide Sidebar.
    ToggleSidebar,
    /// Show Inspector / Hide Inspector.
    ToggleInspector,
    /// Reset Layout.
    ResetLayout,
    /// Settings…
    Settings,
    /// Preview as a Teammate / Stop Preview.
    TogglePreview,
    /// Sync After Git Checkout and Pull: Turn On / Turn Off.
    ToggleHooks,
}

impl PaletteAction {
    /// Edits a file, places skills, or opens something that does: off
    /// while previewing as a teammate.
    pub fn edits(&self) -> bool {
        match self {
            PaletteAction::AddSkills
            | PaletteAction::CheckUpdates
            | PaletteAction::Verify
            | PaletteAction::CleanDownloads
            | PaletteAction::OpenFile(_)
            | PaletteAction::Undo
            | PaletteAction::ToggleHooks
            | PaletteAction::Ui(_) => true,
            PaletteAction::AddRepository
            | PaletteAction::SyncNow
            | PaletteAction::SyncAll
            | PaletteAction::NeedsAttention
            | PaletteAction::AgentSettings
            | PaletteAction::ShowChanges
            | PaletteAction::Agent(_)
            | PaletteAction::ToggleSidebar
            | PaletteAction::ToggleInspector
            | PaletteAction::ResetLayout
            | PaletteAction::Settings
            | PaletteAction::TogglePreview => false,
        }
    }
}
