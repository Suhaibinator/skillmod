//! GPUI tests of the resizable panes (UX spec §4.1.1–§4.1.5; acceptance
//! checklist item 3 and items 72–88). They drive real pointer, keyboard,
//! and window-resize events through a headless window and assert the
//! laid-out bounds of the panes.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::*;
use gpui::{
    Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, TestAppContext,
    VisualTestContext, point, px, size,
};
use skillmod_app::SkillmodApp;
use skillmod_app::actions::{self, ResetLayout, ToggleInspector, ToggleSidebar};
use skillmod_app::app::Intent;
use skillmod_app::divider::{Drawn, LineState, cursor};
use skillmod_app::layout::{DividerId, Fitted, Freedom, SavedLayout};
use skillmod_app::prefs::{Prefs, Tab};
use skillmod_app::sheets::{Load, SheetKind};
use skillmod_core::store::Layer;

// ----------------------------------------------------------------------
// Helpers

const H: f32 = 800.;

fn resize(cx: &mut VisualTestContext, w: f32, h: f32) {
    cx.simulate_resize(size(px(w), px(h)));
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, sel: &'static str) -> Option<Bounds<Pixels>> {
    cx.run_until_parked();
    cx.debug_bounds(sel)
}

fn width(cx: &mut VisualTestContext, sel: &'static str) -> Option<f32> {
    bounds(cx, sel).map(|b| f32::from(b.size.width))
}

fn height(cx: &mut VisualTestContext, sel: &'static str) -> Option<f32> {
    bounds(cx, sel).map(|b| f32::from(b.size.height))
}

fn center(b: Bounds<Pixels>) -> Point<Pixels> {
    b.center()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

#[track_caller]
fn assert_close(actual: Option<f32>, expected: f32) {
    let a = actual.expect("element not laid out");
    assert!(close(a, expected), "expected {expected}, got {a}");
}

fn press(cx: &mut VisualTestContext, at: Point<Pixels>, clicks: usize) {
    cx.simulate_event(MouseDownEvent {
        position: at,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: clicks,
        first_mouse: false,
    });
    cx.run_until_parked();
}

fn move_to(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
}

fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// Presses a divider's hit area at its center, moves by (dx, dy) in a few
/// steps, and returns the pointer position (still pressed).
fn drag_start(cx: &mut VisualTestContext, sel: &'static str, dx: f32, dy: f32) -> Point<Pixels> {
    let start = center(bounds(cx, sel).unwrap_or_else(|| panic!("no {sel}")));
    press(cx, start, 1);
    let end = point(start.x + px(dx), start.y + px(dy));
    move_to(cx, point(start.x + px(dx / 2.), start.y + px(dy / 2.)));
    move_to(cx, end);
    end
}

fn drag(cx: &mut VisualTestContext, sel: &'static str, dx: f32, dy: f32) {
    let end = drag_start(cx, sel, dx, dy);
    release(cx, end);
}

/// What the last frame laid out. (`debug_bounds` keeps entries for elements
/// that are no longer drawn, so absence is read from the app's own frame
/// record, which is exactly what render used.)
fn shown(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> Fitted {
    cx.run_until_parked();
    view.read_with(cx, |app, _| app.panes.last_fit)
}

fn sidebar_shown(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> bool {
    shown(view, cx).sidebar >= 0.5
}

fn inspector_shown(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> bool {
    shown(view, cx).inspector >= 0.5
}

fn slide_over_shown(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> bool {
    let f = shown(view, cx);
    f.slide_over && f.inspector >= 0.5
}

fn dragging(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |app, _| app.panes.drag.is_some())
}

fn layout_of(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> SavedLayout {
    view.read_with(cx, |app, _| app.prefs.layout)
}

fn saved(fx: &Fixture) -> SavedLayout {
    app_prefs(fx).layout
}

fn set_layout(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext, l: SavedLayout) {
    view.update(cx, |app, cx| {
        app.prefs.layout = l;
        cx.notify();
    });
    cx.run_until_parked();
}

fn consumer_root(fx: &Fixture) -> Option<PathBuf> {
    Some(std::fs::canonicalize(&fx.consumer).unwrap())
}

/// Opens the app on the consumer repository with `review` selected, motion
/// off (as with Reduce motion), at 1280 × 800.
fn open_selected<'a>(
    cx: &'a mut TestAppContext,
    fx: &Fixture,
) -> (Entity<SkillmodApp>, &'a mut VisualTestContext) {
    let (view, cx) = open(cx, fx);
    view.update(cx, |app, cx| {
        app.panes.motion = false;
        app.select(consumer_root(fx), cx);
    });
    settle(cx);
    select_review(&view, cx);
    resize(cx, 1280., H);
    (view, cx)
}

fn select_review(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) {
    view.update(cx, |app, cx| {
        let key = app
            .current_screen()
            .expect("screen")
            .rows()
            .find(|r| r.name == "review")
            .expect("review row")
            .key
            .clone();
        app.select_row(Some(key), cx);
    });
    cx.run_until_parked();
}

fn focus_divider(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext, id: DividerId) {
    let handle = view.read_with(cx, |app, _| app.panes.focus(id).clone());
    cx.update(|window, _| window.focus(&handle));
    cx.run_until_parked();
}

fn finish_motion(cx: &mut VisualTestContext) {
    // Each motion frame starts its own timer, so step the clock a frame at
    // a time until well past the 120 ms.
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

/// Modification times and contents of every file under `dir`.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                // Git's own bookkeeping (index refreshes) isn't a file the
                // user versions.
                if p.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                stack.push(p);
            } else if meta.is_file() {
                out.insert(
                    p.clone(),
                    (
                        meta.modified().unwrap(),
                        std::fs::read(&p).unwrap_or_default(),
                    ),
                );
            }
        }
    }
    out
}

// ----------------------------------------------------------------------
// Checklist 3, 72–75

#[gpui::test]
fn dividers_have_hit_areas_cursors_hover_and_drag_states(cx: &mut TestAppContext) {
    // Checklist 72.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    let sidebar = bounds(cx, "pane-sidebar").unwrap();
    for (sel, edge) in [
        ("divider-sidebar", sidebar.right()),
        (
            "divider-inspector",
            bounds(cx, "pane-inspector").unwrap().left(),
        ),
    ] {
        let hit = bounds(cx, sel).unwrap();
        assert_close(Some(f32::from(hit.size.width)), 8.);
        assert_close(Some(f32::from(hit.center().x)), f32::from(edge));
        assert_eq!(hit.size.height, sidebar.size.height, "full height");
    }
    // ↔ (GPUI ResizeLeftRight) on the vertical dividers, ↕ on the review.
    assert_eq!(
        cursor(DividerId::Sidebar, Freedom::Both),
        gpui::CursorStyle::ResizeLeftRight
    );
    assert_eq!(
        cursor(DividerId::SlideOver, Freedom::Both),
        gpui::CursorStyle::ResizeLeftRight
    );
    assert_eq!(
        cursor(DividerId::Review, Freedom::Both),
        gpui::CursorStyle::ResizeUpDown
    );
    // P2 one-way cursors at a limit.
    assert_eq!(
        cursor(DividerId::Sidebar, Freedom::ShrinkOnly),
        gpui::CursorStyle::ResizeLeft
    );
    assert_eq!(
        cursor(DividerId::Inspector, Freedom::ShrinkOnly),
        gpui::CursorStyle::ResizeRight
    );

    let line = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| view.read(cx).line_state(DividerId::Sidebar, window))
    };
    assert_eq!(line(&view, cx), LineState::Rest);
    // Hover highlights only after 150 ms.
    let at = center(bounds(cx, "divider-sidebar").unwrap());
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(line(&view, cx), LineState::Rest);
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(line(&view, cx), LineState::Rest);
    cx.executor().advance_clock(Duration::from_millis(60));
    cx.run_until_parked();
    assert_eq!(line(&view, cx), LineState::Hover);
    // Dragging: accent, and the capture layer keeps the cursor across the
    // whole window even far from the hit area.
    press(cx, at, 1);
    move_to(cx, point(at.x + px(30.), at.y));
    assert_eq!(line(&view, cx), LineState::Dragging);
    let capture = bounds(cx, "drag-capture").expect("capture layer during drag");
    assert_eq!(capture.size.width, px(1280.));
    move_to(cx, point(px(900.), px(700.)));
    assert!(dragging(&view, cx));
    release(cx, point(px(900.), px(700.)));
    assert!(!dragging(&view, cx));
}

#[gpui::test]
fn drags_resize_live_stop_at_limits_and_snap(cx: &mut TestAppContext) {
    // Checklist 73.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_close(width(cx, "pane-inspector"), 340.);

    // Live: the pane follows while the pointer is still down.
    let end = drag_start(cx, "divider-sidebar", 40., 0.);
    assert_close(width(cx, "pane-sidebar"), 260.);
    // Far past the maximum: stops at 320.
    move_to(cx, point(end.x + px(400.), end.y));
    assert_close(width(cx, "pane-sidebar"), 320.);
    release(cx, point(end.x + px(400.), end.y));
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_eq!(saved(&fx).sidebar_width, 320.);
    // Toward the minimum: stops at 180 (not yet past the collapse point).
    drag(cx, "divider-sidebar", -190., 0.);
    assert_close(width(cx, "pane-sidebar"), 180.);

    // A press without movement changes nothing (1 px is below the 2 px
    // threshold).
    let before = layout_of(&view, cx);
    let at = center(bounds(cx, "divider-sidebar").unwrap());
    press(cx, at, 1);
    move_to(cx, point(at.x + px(1.), at.y));
    release(cx, point(at.x + px(1.), at.y));
    assert_eq!(layout_of(&view, cx), before);

    // Releasing within 6 px of the default lands exactly on it.
    drag(cx, "divider-sidebar", 45., 0.); // 180 + 45 = 225
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_eq!(saved(&fx).sidebar_width, 220.);

    // Inspector: 300–480, and the snap to 340.
    drag(cx, "divider-inspector", -500., 0.);
    assert_close(width(cx, "pane-inspector"), 480.);
    drag(cx, "divider-inspector", 170., 0.);
    assert_close(width(cx, "pane-inspector"), 310.);
    drag(cx, "divider-inspector", 40., 0.);
    assert_close(width(cx, "pane-inspector"), 300.);
    drag(cx, "divider-inspector", -36., 0.); // 336 → 340
    assert_close(width(cx, "pane-inspector"), 340.);
    assert_eq!(saved(&fx).inspector_width, 340.);
}

#[gpui::test]
fn every_window_width_and_saved_combination_fits(cx: &mut TestAppContext) {
    // Checklist 74 (100% text size).
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    for window in [900., 1099., 1100., 1280., 1920.] {
        resize(cx, window, H);
        for sidebar in [180., 320.] {
            for inspector in [300., 480.] {
                for sidebar_collapsed in [false, true] {
                    for inspector_hidden in [false, true] {
                        set_layout(
                            &view,
                            cx,
                            SavedLayout {
                                sidebar_width: sidebar,
                                sidebar_collapsed,
                                inspector_width: inspector,
                                inspector_hidden,
                                ..SavedLayout::default()
                            },
                        );
                        let ctx = format!(
                            "window {window}, sidebar {sidebar}{}, inspector {inspector}{}",
                            if sidebar_collapsed { " hidden" } else { "" },
                            if inspector_hidden { " hidden" } else { "" }
                        );
                        let main = width(cx, "pane-main").unwrap();
                        assert!(main >= 480. - 0.5, "{ctx}: main {main}");
                        assert_eq!(sidebar_shown(&view, cx), !sidebar_collapsed, "{ctx}");
                        if !sidebar_collapsed {
                            let w = width(cx, "pane-sidebar").unwrap();
                            assert!(close(w, sidebar), "{ctx}: sidebar {w}");
                        }
                        assert_eq!(inspector_shown(&view, cx), !inspector_hidden, "{ctx}");
                        let main_sum = shown(&view, cx);
                        let docked = if main_sum.slide_over {
                            0.
                        } else {
                            main_sum.inspector
                        };
                        assert!(
                            close(main_sum.sidebar + main + docked, window),
                            "{ctx}: {main_sum:?}"
                        );
                        // The slide-over below 1100 (checklist 3).
                        let slide = slide_over_shown(&view, cx);
                        assert_eq!(slide, !inspector_hidden && window < 1100., "{ctx}");
                        if !inspector_hidden {
                            let w = width(cx, "pane-inspector").unwrap();
                            assert!((299.5..=480.5).contains(&w), "{ctx}: inspector {w}");
                            if slide {
                                assert!(w <= main + 0.5, "{ctx}: covers the sidebar");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[gpui::test]
fn narrowing_squeezes_in_order_and_widening_restores(cx: &mut TestAppContext) {
    // Checklist 75 and 3.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    set_layout(
        &view,
        cx,
        SavedLayout {
            sidebar_width: 320.,
            inspector_width: 480.,
            ..SavedLayout::default()
        },
    );
    view.update(cx, |app, _| app.save_prefs());
    let on_disk = std::fs::read(Prefs::path(&fx.skillmod.dirs().state)).unwrap();
    resize(cx, 1600., H);
    assert_close(width(cx, "pane-main"), 800.);
    // 1. The main pane shrinks to 480.
    resize(cx, 1280., H);
    assert_close(width(cx, "pane-main"), 480.);
    assert_close(width(cx, "pane-inspector"), 480.);
    // 2. Then the docked inspector, down to 300.
    resize(cx, 1200., H);
    assert_close(width(cx, "pane-main"), 480.);
    assert_close(width(cx, "pane-inspector"), 400.);
    resize(cx, 1100., H);
    assert_close(width(cx, "pane-inspector"), 300.);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert!(!slide_over_shown(&view, cx));
    // 3. At 1099 the slide-over, instantly (no motion running).
    resize(cx, 1099., H);
    assert!(slide_over_shown(&view, cx));
    assert!(view.read_with(cx, |app, _| app.panes.anim.is_none()));
    assert_close(width(cx, "pane-inspector"), 480.);
    assert_close(width(cx, "pane-sidebar"), 320.);
    // The slide-over closes with Esc (checklist 3).
    cx.simulate_keystrokes("escape");
    assert!(!slide_over_shown(&view, cx));
    select_review(&view, cx);
    assert!(slide_over_shown(&view, cx));
    // Wider again: exactly the saved widths.
    resize(cx, 1920., H);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_close(width(cx, "pane-inspector"), 480.);
    // Resizing the window never changed the saved values.
    assert_eq!(layout_of(&view, cx).sidebar_width, 320.);
    assert_eq!(layout_of(&view, cx).inspector_width, 480.);
    assert_eq!(
        std::fs::read(Prefs::path(&fx.skillmod.dirs().state)).unwrap(),
        on_disk
    );
}

// ----------------------------------------------------------------------
// Checklist 76–79

#[gpui::test]
fn sidebar_drag_narrows_inspector_and_inspector_never_pushes_sidebar(cx: &mut TestAppContext) {
    // Checklist 76.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    set_layout(
        &view,
        cx,
        SavedLayout {
            inspector_width: 400.,
            ..SavedLayout::default()
        },
    );
    resize(cx, 1100., H); // 220 + 480 + 400: the main pane at 480
    assert_close(width(cx, "pane-main"), 480.);
    assert_close(width(cx, "pane-inspector"), 400.);
    // Wider sidebar: the inspector narrows, not below 300.
    drag(cx, "divider-sidebar", 60., 0.);
    assert_close(width(cx, "pane-sidebar"), 280.);
    assert_close(width(cx, "pane-inspector"), 340.);
    drag(cx, "divider-sidebar", 30., 0.);
    assert_close(width(cx, "pane-sidebar"), 310.);
    assert_close(width(cx, "pane-inspector"), 310.);
    drag(cx, "divider-sidebar", 100., 0.);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_close(width(cx, "pane-inspector"), 300.);
    assert_close(width(cx, "pane-main"), 480.);
    // The inspector's saved width is untouched by the squeeze.
    assert_eq!(saved(&fx).inspector_width, 400.);
    // Wider inspector stops at once and never moves the sidebar.
    drag(cx, "divider-inspector", -100., 0.);
    assert_close(width(cx, "pane-inspector"), 300.);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_close(width(cx, "pane-main"), 480.);
}

#[gpui::test]
fn dragging_past_the_minimum_collapses_and_toggles_restore(cx: &mut TestAppContext) {
    // Checklist 77.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    drag(cx, "divider-sidebar", 30., 0.);
    assert_close(width(cx, "pane-sidebar"), 250.);
    // More than 60 px past 180 (narrower than 120): collapses during the drag.
    let end = drag_start(cx, "divider-sidebar", -135., 0.);
    assert!(!sidebar_shown(&view, cx), "collapsed during drag");
    assert_close(width(cx, "pane-main"), 1280. - 340.);
    // Back within 60 px: back at 180.
    move_to(cx, point(end.x + px(20.), end.y));
    assert_close(width(cx, "pane-sidebar"), 180.);
    // Past again and release: stays collapsed, saved width from before.
    move_to(cx, point(end.x - px(10.), end.y));
    release(cx, point(end.x - px(10.), end.y));
    assert!(!sidebar_shown(&view, cx));
    assert!(saved(&fx).sidebar_collapsed);
    assert_eq!(saved(&fx).sidebar_width, 250.);
    cx.simulate_keystrokes("secondary-ctrl-s");
    assert_close(width(cx, "pane-sidebar"), 250.);

    // The docked inspector: hides below 240, ⌘I restores its width.
    drag(cx, "divider-inspector", -40., 0.);
    assert_close(width(cx, "pane-inspector"), 380.);
    let end = drag_start(cx, "divider-inspector", 145., 0.);
    assert!(!inspector_shown(&view, cx));
    release(cx, end);
    assert!(saved(&fx).inspector_hidden);
    assert_eq!(saved(&fx).inspector_width, 380.);
    cx.simulate_keystrokes("secondary-i");
    assert_close(width(cx, "pane-inspector"), 380.);

    // The slide-over closes like Esc; the next selection opens it again and
    // it was not hidden for later.
    resize(cx, 1000., H);
    assert!(slide_over_shown(&view, cx));
    let end = drag_start(cx, "divider-slide-over", 145., 0.);
    assert!(!slide_over_shown(&view, cx));
    release(cx, end);
    assert!(!slide_over_shown(&view, cx));
    assert!(!saved(&fx).inspector_hidden);
    assert_eq!(saved(&fx).inspector_width, 380.);
    select_review(&view, cx);
    assert_close(width(cx, "pane-inspector"), 380.);
}

#[gpui::test]
fn collapsed_panes_come_back_every_way(cx: &mut TestAppContext) {
    // Checklist 78.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    let titles = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        view.read_with(cx, |app, _| {
            let m = &app.menu_state;
            let menus = actions::menus_with(m);
            let view_menu = menus.iter().find(|m| m.name == "View").unwrap();
            view_menu
                .items
                .iter()
                .filter_map(|i| match i {
                    gpui::MenuItem::Action { name, .. } => Some(name.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    assert!(titles(&view, cx).contains(&"Hide Sidebar".to_owned()));
    assert!(titles(&view, cx).contains(&"Hide Inspector".to_owned()));
    assert!(titles(&view, cx).contains(&"Reset Layout".to_owned()));

    let hide_sidebar = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        view.update_in(cx, |app, window, cx| {
            app.set_sidebar_collapsed(true, false, window, cx)
        });
        cx.run_until_parked();
        assert!(!sidebar_shown(view, cx));
    };
    // ⌃⌘S.
    hide_sidebar(&view, cx);
    assert!(titles(&view, cx).contains(&"Show Sidebar".to_owned()));
    cx.simulate_keystrokes("secondary-ctrl-s");
    assert_close(width(cx, "pane-sidebar"), 220.);
    // Title-bar button.
    hide_sidebar(&view, cx);
    let b = bounds(cx, "toggle-sidebar").unwrap();
    cx.simulate_click(center(b), Modifiers::none());
    assert_close(width(cx, "pane-sidebar"), 220.);
    // View ▸ Show Sidebar (the menu item dispatches ToggleSidebar).
    hide_sidebar(&view, cx);
    cx.dispatch_action(ToggleSidebar);
    assert_close(width(cx, "pane-sidebar"), 220.);
    // Command palette.
    hide_sidebar(&view, cx);
    cx.simulate_keystrokes("secondary-k");
    cx.simulate_input("show sidebar");
    view.read_with(cx, |app, cx| {
        let q = app.palette_input.read(cx).value().to_string();
        let items = app.palette_items(&q);
        assert!(
            matches!(items.first(), Some(skillmod_app::sheets_ui::PaletteItem::Action { label, shortcut, .. }) if label == "Show Sidebar" && *shortcut == "⌃⌘S"),
            "{items:?}"
        );
    });
    cx.simulate_keystrokes("enter");
    assert_close(width(cx, "pane-sidebar"), 220.);

    let hide_inspector = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        view.update_in(cx, |app, window, cx| {
            app.set_inspector_hidden(true, false, window, cx)
        });
        cx.run_until_parked();
        assert!(!inspector_shown(view, cx));
    };
    // ⌘I.
    hide_inspector(&view, cx);
    assert!(titles(&view, cx).contains(&"Show Inspector".to_owned()));
    cx.simulate_keystrokes("secondary-i");
    assert_close(width(cx, "pane-inspector"), 340.);
    // Title-bar button.
    hide_inspector(&view, cx);
    let b = bounds(cx, "toggle-inspector").unwrap();
    cx.simulate_click(center(b), Modifiers::none());
    assert_close(width(cx, "pane-inspector"), 340.);
    // View ▸ Show Inspector.
    hide_inspector(&view, cx);
    cx.dispatch_action(ToggleInspector);
    assert_close(width(cx, "pane-inspector"), 340.);
    // Command palette.
    hide_inspector(&view, cx);
    cx.simulate_keystrokes("secondary-k");
    cx.simulate_input("show inspector");
    cx.simulate_keystrokes("enter");
    assert_close(width(cx, "pane-inspector"), 340.);
    // Selecting a skill doesn't re-show a hidden docked inspector…
    hide_inspector(&view, cx);
    view.update(cx, |app, cx| app.select_row(None, cx));
    select_review(&view, cx);
    assert!(!inspector_shown(&view, cx));
    // …but Space on the selected row does.
    cx.simulate_keystrokes("space");
    assert_close(width(cx, "pane-inspector"), 340.);

    // On the Sources tab the inspector toggle does nothing.
    view.update(cx, |app, cx| app.set_tab(Tab::Sources, cx));
    cx.simulate_keystrokes("secondary-i");
    assert!(!layout_of(&view, cx).inspector_hidden);
    view.read_with(cx, |app, _| {
        assert!(!app.palette_items("inspector").iter().any(|i| matches!(i, skillmod_app::sheets_ui::PaletteItem::Action { label, .. } if label.contains("Inspector"))));
    });
}

#[gpui::test]
fn double_click_enter_escape_and_reset_layout(cx: &mut TestAppContext) {
    // Checklist 79.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    drag(cx, "divider-sidebar", 80., 0.);
    assert_close(width(cx, "pane-sidebar"), 300.);
    // Double-click: default, saved.
    let at = center(bounds(cx, "divider-sidebar").unwrap());
    press(cx, at, 1);
    release(cx, at);
    press(cx, at, 2);
    release(cx, at);
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_eq!(saved(&fx).sidebar_width, 220.);
    // Enter on a focused divider.
    drag(cx, "divider-inspector", -100., 0.);
    assert_close(width(cx, "pane-inspector"), 440.);
    focus_divider(&view, cx, DividerId::Inspector);
    cx.simulate_keystrokes("enter");
    assert_close(width(cx, "pane-inspector"), 340.);
    assert_eq!(saved(&fx).inspector_width, 340.);
    // Esc during a drag returns to where it started; nothing is saved.
    let end = drag_start(cx, "divider-sidebar", 70., 0.);
    assert_close(width(cx, "pane-sidebar"), 290.);
    cx.simulate_keystrokes("escape");
    assert_close(width(cx, "pane-sidebar"), 220.);
    release(cx, end);
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_eq!(saved(&fx).sidebar_width, 220.);
    // Esc during a collapse drag brings the pane back too.
    let end = drag_start(cx, "divider-sidebar", -150., 0.);
    assert!(!sidebar_shown(&view, cx));
    cx.simulate_keystrokes("escape");
    release(cx, end);
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert!(!saved(&fx).sidebar_collapsed);
    // Reset Layout: every divider at its default, both panes shown, not
    // an undoable edit.
    set_layout(
        &view,
        cx,
        SavedLayout {
            sidebar_width: 300.,
            sidebar_collapsed: true,
            inspector_width: 460.,
            inspector_hidden: true,
            review_diff: 0.3,
        },
    );
    let undo = view.read_with(cx, |app, _| app.current().unwrap().undo.len());
    cx.dispatch_action(ResetLayout);
    assert_eq!(layout_of(&view, cx), SavedLayout::default());
    assert_eq!(saved(&fx), SavedLayout::default());
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_close(width(cx, "pane-inspector"), 340.);
    assert_eq!(
        view.read_with(cx, |app, _| app.current().unwrap().undo.len()),
        undo
    );
}

#[gpui::test]
fn reset_and_toggles_animate_for_120ms(cx: &mut TestAppContext) {
    // §4.1.3 / §12.7: the 120 ms motion (instant when motion is off, as the
    // other tests run).
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    view.update(cx, |app, _| app.panes.motion = true);
    cx.simulate_keystrokes("secondary-ctrl-s");
    let mid = width(cx, "pane-sidebar");
    assert!(mid.is_some_and(|w| w > 1.), "still animating out: {mid:?}");
    finish_motion(cx);
    assert!(!sidebar_shown(&view, cx));
    cx.simulate_keystrokes("secondary-ctrl-s");
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    let w = width(cx, "pane-sidebar").unwrap();
    assert!(w > 1. && w < 220., "mid-motion width {w}");
    finish_motion(cx);
    assert_close(width(cx, "pane-sidebar"), 220.);
    // Dragging never animates.
    drag(cx, "divider-sidebar", 40., 0.);
    assert_close(width(cx, "pane-sidebar"), 260.);
}

// ----------------------------------------------------------------------
// Checklist 80, 88

#[gpui::test]
fn keyboard_tab_order_steps_and_announcements(cx: &mut TestAppContext) {
    // Checklist 80 and 88.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);

    // Tab order: … sidebar → sidebar divider → main … → inspector divider →
    // inspector … (§13.3).
    #[derive(Debug, PartialEq, Clone, Copy)]
    enum Stop {
        Sidebar,
        SidebarDivider,
        Main,
        InspectorDivider,
        Inspector,
    }
    let walk = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        let root = view.read_with(cx, |app, _| app.focus.clone());
        cx.update(|window, _| window.focus(&root));
        let mut seen = Vec::new();
        let mut first = None;
        for _ in 0..200 {
            cx.simulate_keystrokes("tab");
            let (id, stop) = cx.update(|window, cx| {
                let app = view.read(cx);
                let p = &app.panes;
                let stop = if p.sidebar_focus.is_focused(window) {
                    Stop::SidebarDivider
                } else if p.inspector_focus.is_focused(window) {
                    Stop::InspectorDivider
                } else if p.sidebar_pane.contains_focused(window, cx) {
                    Stop::Sidebar
                } else if p.inspector_pane.contains_focused(window, cx) {
                    Stop::Inspector
                } else {
                    Stop::Main
                };
                (window.focused(cx), stop)
            });
            if first.is_some() && id == first {
                break;
            }
            if first.is_none() {
                first = id;
            }
            seen.push(stop);
        }
        seen
    };
    let order = walk(&view, cx);
    let pos = |s: Stop| order.iter().position(|x| *x == s);
    let last = |s: Stop| order.iter().rposition(|x| *x == s);
    let sd = pos(Stop::SidebarDivider).expect("sidebar divider is a tab stop");
    let id = pos(Stop::InspectorDivider).expect("inspector divider is a tab stop");
    assert!(last(Stop::Sidebar).unwrap() < sd, "{order:?}");
    assert!(sd < id, "{order:?}");
    assert!(order[sd + 1..id].contains(&Stop::Main), "{order:?}");
    assert!(id < pos(Stop::Inspector).unwrap(), "{order:?}");
    assert_eq!(
        order.iter().filter(|s| **s == Stop::SidebarDivider).count(),
        1
    );
    // Hidden panes and their dividers are skipped.
    view.update_in(cx, |app, window, cx| {
        app.set_sidebar_collapsed(true, false, window, cx);
        app.set_inspector_hidden(true, false, window, cx);
    });
    let order = walk(&view, cx);
    assert!(
        !order.iter().any(|s| matches!(
            s,
            Stop::SidebarDivider | Stop::InspectorDivider | Stop::Sidebar | Stop::Inspector
        )),
        "{order:?}"
    );
    view.update_in(cx, |app, window, cx| {
        app.set_sidebar_collapsed(false, false, window, cx);
        app.set_inspector_hidden(false, false, window, cx);
    });
    cx.run_until_parked();

    // Focus shows as the focus line and grip.
    focus_divider(&view, cx, DividerId::Sidebar);
    assert_eq!(
        cx.update(|window, cx| view.read(cx).line_state(DividerId::Sidebar, window)),
        LineState::Focused
    );
    view.update(cx, |app, _| app.panes.announcements.clear());
    // ← → 8 px, ⇧ 32 px, Home / End, and arrows never collapse.
    cx.simulate_keystrokes("right");
    assert_close(width(cx, "pane-sidebar"), 228.);
    cx.simulate_keystrokes("shift-right");
    assert_close(width(cx, "pane-sidebar"), 260.);
    cx.simulate_keystrokes("left");
    assert_close(width(cx, "pane-sidebar"), 252.);
    cx.simulate_keystrokes("end");
    assert_close(width(cx, "pane-sidebar"), 320.);
    cx.simulate_keystrokes("home");
    assert_close(width(cx, "pane-sidebar"), 180.);
    for _ in 0..20 {
        cx.simulate_keystrokes("shift-left");
    }
    assert_close(width(cx, "pane-sidebar"), 180.);
    assert!(!layout_of(&view, cx).sidebar_collapsed);
    // Saved after a 500 ms pause; announced once after 300 ms.
    assert_ne!(saved(&fx).sidebar_width, 180.);
    cx.executor().advance_clock(Duration::from_millis(310));
    cx.run_until_parked();
    let announced = view.read_with(cx, |app, _| app.panes.announcements.clone());
    assert_eq!(
        announced,
        vec!["Sidebar width 180 pixels, from 180 to 320".to_owned()]
    );
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(saved(&fx).sidebar_width, 180.);

    // The inspector divider: ← widens.
    focus_divider(&view, cx, DividerId::Inspector);
    cx.simulate_keystrokes("left");
    assert_close(width(cx, "pane-inspector"), 348.);
    cx.simulate_keystrokes("end");
    assert_close(width(cx, "pane-inspector"), 480.);
    cx.simulate_keystrokes("home");
    for _ in 0..5 {
        cx.simulate_keystrokes("right");
    }
    assert_close(width(cx, "pane-inspector"), 300.);
    assert!(!layout_of(&view, cx).inspector_hidden);

    // Showing and hiding panes is announced.
    view.update(cx, |app, _| app.panes.announcements.clear());
    cx.simulate_keystrokes("secondary-ctrl-s");
    cx.simulate_keystrokes("secondary-ctrl-s");
    cx.simulate_keystrokes("secondary-i");
    cx.simulate_keystrokes("secondary-i");
    let announced = view.read_with(cx, |app, _| app.panes.announcements.clone());
    assert_eq!(
        announced,
        vec![
            "Sidebar hidden",
            "Sidebar shown",
            "Inspector hidden",
            "Inspector shown"
        ]
    );
    assert_eq!(DividerId::Sidebar.label(), "Resize sidebar");
    assert_eq!(DividerId::Review.label(), "Resize file list and diff");
}

fn main_focused(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(|window, cx| view.read(cx).panes.main_focus.is_focused(window))
}

fn drawn(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> Drawn {
    cx.run_until_parked();
    view.read_with(cx, |app, _| app.panes.drawn.borrow().clone())
}

#[gpui::test]
fn collapsing_a_pane_with_focus_moves_focus_to_the_main_pane(cx: &mut TestAppContext) {
    // §4.1.3: focus inside a collapsing pane moves to the main pane, which
    // is the skill list on the Skills tab, and shows its focus ring.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    assert!(!drawn(&view, cx).main_focus_ring);
    focus_divider(&view, cx, DividerId::Sidebar);
    cx.simulate_keystrokes("secondary-ctrl-s");
    assert!(main_focused(&view, cx), "focus on the skill list");
    assert!(drawn(&view, cx).main_focus_ring, "the ring shows it");
    let list = bounds(cx, "skill-list").unwrap();
    assert!(
        list.left() < px(2.),
        "the list is in the main pane: {list:?}"
    );
    // List keys work again at once.
    view.update(cx, |app, cx| app.select_row(None, cx));
    cx.simulate_keystrokes("down");
    assert!(view.read_with(cx, |app, _| app.current().unwrap().selected.is_some()));
    // The same for the inspector (a divider in it) and with ⌘I.
    cx.simulate_keystrokes("secondary-ctrl-s");
    select_review(&view, cx);
    focus_divider(&view, cx, DividerId::Inspector);
    cx.simulate_keystrokes("secondary-i");
    assert!(main_focused(&view, cx));
    // On the Sources tab the main pane is the sources list.
    cx.simulate_keystrokes("secondary-i");
    view.update(cx, |app, cx| app.set_tab(Tab::Sources, cx));
    cx.run_until_parked();
    focus_divider(&view, cx, DividerId::Sidebar);
    cx.simulate_keystrokes("secondary-ctrl-s");
    assert!(main_focused(&view, cx));
    assert!(drawn(&view, cx).main_focus_ring);
    // A click in the list focuses the window as before (no ring).
    cx.simulate_keystrokes("secondary-ctrl-s");
    view.update(cx, |app, cx| app.set_tab(Tab::Skills, cx));
    cx.run_until_parked();
    let row = bounds(cx, "row-review").unwrap();
    cx.simulate_click(center(row), Modifiers::none());
    assert!(!main_focused(&view, cx));
    assert!(!drawn(&view, cx).main_focus_ring);
}

// ----------------------------------------------------------------------
// Checklist 81–83

#[gpui::test]
fn layout_persists_across_relaunch_and_is_global(cx: &mut TestAppContext) {
    // Checklist 81.
    let fx = fixture(true);
    // A second repository and Me everywhere must show the same layout.
    let other = fx.root.join("other");
    git(&fx.root, &["init", "-q", "other"]);
    fx.skillmod.add_watched_repository(&other).unwrap();
    {
        let (view, vcx) = open_selected(cx, &fx);
        drag(vcx, "divider-sidebar", 60., 0.);
        drag(vcx, "divider-inspector", -80., 0.);
        view.update_in(vcx, |app, window, cx| {
            app.set_inspector_hidden(true, false, window, cx);
        });
        let l = saved(&fx);
        assert_eq!(
            (l.sidebar_width, l.inspector_width, l.inspector_hidden),
            (280., 420., true)
        );
        focus_divider(&view, vcx, DividerId::Sidebar);
        vcx.simulate_keystrokes("shift-right");
        assert_close(width(vcx, "pane-sidebar"), 312.);
        vcx.simulate_keystrokes("shift-left");
        assert_close(width(vcx, "pane-sidebar"), 280.);
        view.update_in(vcx, |app, window, cx| {
            app.set_sidebar_collapsed(true, false, window, cx);
        });
        assert!(saved(&fx).sidebar_collapsed);
        view.update(vcx, |app, _| app.prefs.layout.review_diff = 0.45);
        assert_ne!(saved(&fx).review_diff, 0.45);
        // Not yet saved: the review proportion, set in memory. ⌘Q runs the
        // app's quit path (quit observers, then windows close) while the
        // view is still alive, so this is the quit save, not the close one.
        let app_cx: &mut TestAppContext = vcx;
        app_cx.update(|cx| cx.shutdown());
        let l = saved(&fx);
        assert_eq!(l.review_diff, 0.45, "saved on quit");
        assert!(l.sidebar_collapsed);
        drop(view);
    }
    let (view, cx) = open(cx, &fx);
    view.update(cx, |app, cx| {
        app.panes.motion = false;
        app.select(consumer_root(&fx), cx);
    });
    settle(cx);
    resize(cx, 1280., H);
    assert_eq!(
        layout_of(&view, cx),
        SavedLayout {
            sidebar_width: 280.,
            sidebar_collapsed: true,
            inspector_width: 420.,
            inspector_hidden: true,
            review_diff: 0.45,
        }
    );
    assert!(!sidebar_shown(&view, cx), "still collapsed");
    cx.simulate_keystrokes("secondary-ctrl-s");
    select_review(&view, cx);
    assert_close(width(cx, "pane-sidebar"), 280.);
    assert!(!inspector_shown(&view, cx), "still hidden");
    cx.simulate_keystrokes("secondary-i");
    assert_close(width(cx, "pane-inspector"), 420.);
    // The same in another repository, in Me everywhere, and after Sources
    // and back.
    let other = Some(std::fs::canonicalize(&other).unwrap());
    view.update(cx, |app, cx| app.select(other, cx));
    settle(cx);
    assert_close(width(cx, "pane-sidebar"), 280.);
    view.update(cx, |app, cx| app.select(None, cx));
    settle(cx);
    assert_close(width(cx, "pane-sidebar"), 280.);
    view.update(cx, |app, cx| app.select(consumer_root(&fx), cx));
    settle(cx);
    view.update(cx, |app, cx| app.set_tab(Tab::Sources, cx));
    cx.run_until_parked();
    assert!(!inspector_shown(&view, cx));
    assert_close(width(cx, "pane-main"), 1280. - 280.);
    view.update(cx, |app, cx| app.set_tab(Tab::Skills, cx));
    select_review(&view, cx);
    assert_close(width(cx, "pane-inspector"), 420.);
    assert_close(width(cx, "pane-sidebar"), 280.);
}

#[gpui::test]
fn layout_changes_write_no_repository_or_settings_file(cx: &mut TestAppContext) {
    // Checklist 82.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    settle(cx);
    let watched = [
        fx.consumer.clone(),
        fx.root.join("config"),
        fx.root.join("home"),
    ];
    let before: Vec<_> = watched.iter().map(|d| snapshot(d)).collect();
    std::thread::sleep(Duration::from_millis(20));
    drag(cx, "divider-sidebar", 50., 0.);
    drag(cx, "divider-inspector", -50., 0.);
    cx.simulate_keystrokes("secondary-ctrl-s");
    cx.simulate_keystrokes("secondary-i");
    cx.simulate_keystrokes("secondary-ctrl-s");
    cx.simulate_keystrokes("secondary-i");
    focus_divider(&view, cx, DividerId::Sidebar);
    cx.simulate_keystrokes("right right enter");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.dispatch_action(ResetLayout);
    cx.run_until_parked();
    let after: Vec<_> = watched.iter().map(|d| snapshot(d)).collect();
    assert_eq!(
        before, after,
        "a layout change touched a repository or config file"
    );
    // Layout lives only in user state.
    let state = std::fs::read_to_string(Prefs::path(&fx.skillmod.dirs().state)).unwrap();
    assert!(state.contains("\"layout\""));
    assert!(Prefs::path(&fx.skillmod.dirs().state).starts_with(&fx.skillmod.dirs().state));
}

fn write_prefs(fx: &Fixture, json: &str) {
    let path = Prefs::path(&fx.skillmod.dirs().state);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json).unwrap();
}

#[gpui::test]
fn saved_widths_that_do_not_fit_are_squeezed_then_restored(cx: &mut TestAppContext) {
    // Checklist 83: saved at 1600 with sidebar 320 and inspector 480,
    // reopened at 900.
    let fx = fixture(true);
    write_prefs(
        &fx,
        r#"{"layout": {"sidebar_width": 320, "inspector_width": 480}}"#,
    );
    let (view, cx) = open_selected(cx, &fx);
    resize(cx, 900., H);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_close(width(cx, "pane-main"), 580.);
    // The slide-over keeps 480 and never covers the sidebar.
    assert_close(width(cx, "pane-inspector"), 480.);
    let slide = bounds(cx, "slide-over").unwrap();
    assert!(slide.left() >= bounds(cx, "pane-sidebar").unwrap().right());
    // No message.
    view.read_with(cx, |app, _| {
        assert!(app.toasts.is_empty());
        assert!(app.sheet.is_none());
    });
    // Widening brings back 320 and 480.
    resize(cx, 1100., H);
    assert_close(width(cx, "pane-inspector"), 300.);
    resize(cx, 1600., H);
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_close(width(cx, "pane-inspector"), 480.);
    assert_eq!(saved(&fx).sidebar_width, 320.);
    assert_eq!(saved(&fx).inspector_width, 480.);
}

#[gpui::test]
fn out_of_range_layout_is_clamped_and_unreadable_layout_is_ignored(cx: &mut TestAppContext) {
    // Checklist 83.
    let fx = fixture(true);
    write_prefs(
        &fx,
        r#"{"layout": {"sidebar_width": 9000, "inspector_width": -4, "review_diff": 7}, "inspector_width": 470}"#,
    );
    let l = app_prefs(&fx).layout;
    assert_eq!((l.sidebar_width, l.inspector_width), (320., 300.));
    assert!(l.review_diff <= 0.95);
    // Unreadable: defaults, and the rest of the preferences survive.
    write_prefs(&fx, r#"{"layout": [1, 2, 3], "user_note_dismissed": true}"#);
    let p = app_prefs(&fx);
    assert_eq!(p.layout, SavedLayout::default());
    assert!(p.user_note_dismissed);
    // A file from before layouts were saved keeps its inspector width.
    write_prefs(&fx, r#"{"inspector_width": 420}"#);
    assert_eq!(app_prefs(&fx).layout.inspector_width, 420.);
    write_prefs(&fx, r#"{"layout": {"sidebar_width": "wide"}}"#);
    let (view, cx) = open_selected(cx, &fx);
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert_close(width(cx, "pane-inspector"), 340.);
    view.read_with(cx, |app, _| assert!(app.toasts.is_empty()));
}

// ----------------------------------------------------------------------
// Checklist 84, 85

#[gpui::test]
fn slide_over_resizes_from_its_left_edge_with_the_shared_width(cx: &mut TestAppContext) {
    // Checklist 84.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    resize(cx, 1000., H);
    let slide = bounds(cx, "slide-over").unwrap();
    assert_eq!(slide.right(), px(1000.), "anchored to the right edge");
    assert_close(width(cx, "pane-inspector"), 340.);
    let hit = bounds(cx, "divider-slide-over").unwrap();
    assert_close(Some(f32::from(hit.center().x)), f32::from(slide.left()));
    drag(cx, "divider-slide-over", -60., 0.);
    assert_close(width(cx, "pane-inspector"), 400.);
    drag(cx, "divider-slide-over", -300., 0.);
    assert_close(width(cx, "pane-inspector"), 480.);
    drag(cx, "divider-slide-over", 160., 0.);
    assert_close(width(cx, "pane-inspector"), 320.);
    drag(cx, "divider-slide-over", 40., 0.);
    assert_close(width(cx, "pane-inspector"), 300.);
    assert_eq!(saved(&fx).inspector_width, 300.);
    // The same width docked.
    resize(cx, 1400., H);
    assert!(!slide_over_shown(&view, cx));
    assert_close(width(cx, "pane-inspector"), 300.);
    drag(cx, "divider-inspector", -150., 0.);
    resize(cx, 1000., H);
    assert_close(width(cx, "pane-inspector"), 450.);
    // Never over the sidebar.
    let sidebar = bounds(cx, "pane-sidebar").unwrap();
    assert!(bounds(cx, "slide-over").unwrap().left() >= sidebar.right());
    let _ = view;
}

#[gpui::test]
fn larger_text_scales_panes_and_threshold(cx: &mut TestAppContext) {
    // Checklist 85.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    view.update_in(cx, |app, window, cx| app.set_text_scale(3, window, cx));
    assert_eq!(view.read_with(cx, |app, _| app.prefs.text_scale), 1.5);
    resize(cx, 1649., H);
    assert!(slide_over_shown(&view, cx));
    resize(cx, 1650., H);
    assert!(!slide_over_shown(&view, cx));
    assert_close(width(cx, "pane-sidebar"), 330.);
    assert_close(width(cx, "pane-inspector"), 510.);
    assert!(width(cx, "pane-main").unwrap() >= 720. - 0.5);
    resize(cx, 900., H);
    assert_close(width(cx, "pane-sidebar"), 270.);
    assert_close(width(cx, "pane-main"), 630.);
    // Saved values stay in 100% units.
    assert_eq!(layout_of(&view, cx).sidebar_width, 220.);
    // A drag at 150% saves the 100% width.
    resize(cx, 2400., H);
    drag(cx, "divider-sidebar", 60., 0.); // 330 → 390 shown
    assert_close(width(cx, "pane-sidebar"), 390.);
    assert_eq!(layout_of(&view, cx).sidebar_width, 260.);
    // Back to 100%: the saved 100% widths.
    view.update_in(cx, |app, window, cx| app.set_text_scale(0, window, cx));
    resize(cx, 1280., H);
    assert_close(width(cx, "pane-sidebar"), 260.);
    assert_close(width(cx, "pane-inspector"), 340.);
}

// ----------------------------------------------------------------------
// Checklist 86, 87

/// Tags v1.1.0 in the fixture source with a changed `review`.
fn tag_v110(fx: &Fixture) {
    let source = fx.root.join("tools");
    let mut body = String::from("---\nname: review\ndescription: Reviews diffs better\n---\n");
    for i in 0..80 {
        body.push_str(&format!("line {i}\n"));
    }
    write(&source.join("skills/review/SKILL.md"), &body);
    // New skills, so the file list has more rows than its minimum shows.
    for name in ["alpha", "beta", "gamma", "delta", "epsilon"] {
        write(
            &source.join(format!("skills/{name}/SKILL.md")),
            &format!("---\nname: {name}\ndescription: New {name}\n---\nbody\n"),
        );
    }
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "v1.1"]);
    git(&source, &["tag", "v1.1.0"]);
}

fn open_review_diff(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext, fx: &Fixture) {
    let root = consumer_root(fx);
    view.update_in(cx, |app, window, cx| {
        app.open_change_version(
            &root,
            "example.com/acme/tools".into(),
            Layer::Repository,
            Some("v1.1.0".into()),
            window,
            cx,
        )
    });
    settle(cx);
    // The sheet's own poll for a preselected version runs on a 100 ms timer
    // the test clock only fires when advanced; let it run now, so a later
    // clock advance (motions, keyboard saves) doesn't reload the review.
    cx.executor().advance_clock(Duration::from_millis(150));
    settle(cx);
    // Pick v1.1.0.
    view.update(cx, |app, cx| {
        let Some(SheetKind::ChangeVersion(s)) = app.sheet.as_ref().map(|s| &s.kind) else {
            panic!("no change version sheet")
        };
        let Load::Ready(options) = &s.versions else {
            panic!("versions not loaded")
        };
        let i = options.iter().position(|o| o.query == "v1.1.0").unwrap();
        app.change_version_pick(i, cx);
    });
    settle(cx);
    view.update(cx, |app, cx| {
        let Some(SheetKind::ChangeVersion(s)) = app.sheet.as_mut().map(|s| &mut s.kind) else {
            panic!("no change version sheet")
        };
        assert!(
            matches!(s.review, Load::Ready(_)),
            "review not loaded: versions {:?} review {:?}",
            matches!(s.versions, Load::Ready(_)),
            match &s.review {
                Load::Busy(m) | Load::Failed(m) => m.clone(),
                Load::Idle => "idle".into(),
                Load::Ready(_) => "ready".into(),
            }
        );
        s.expanded.insert("skills/review".into());
        s.open_file = Some("skills/review/SKILL.md".into());
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn review_divider_splits_file_list_and_diff(cx: &mut TestAppContext) {
    // Checklist 86.
    let fx = fixture(true);
    tag_v110(&fx);
    let (view, cx) = open_selected(cx, &fx);
    open_review_diff(&view, cx, &fx);
    // The sheet grows to the window height minus 48 above and below.
    assert_close(height(cx, "sheet"), H - 96.);
    let area = height(cx, "review-area").unwrap();
    // Diff pane 60% by default.
    assert_close(height(cx, "review-diff"), area * 0.6);
    assert_close(height(cx, "review-list"), area * 0.4);
    let hit = bounds(cx, "divider-review").unwrap();
    assert_close(Some(f32::from(hit.size.height)), 8.);
    assert_eq!(
        hit.size.width,
        bounds(cx, "review-list").unwrap().size.width
    );
    // Drag down 50: the list grows.
    let list0 = height(cx, "review-list").unwrap();
    drag(cx, "divider-review", 0., 50.);
    assert_close(height(cx, "review-list"), list0 + 50.);
    // Limits: list ≥ 96, diff ≥ 160.
    drag(cx, "divider-review", 0., -1000.);
    assert_close(height(cx, "review-list"), 96.);
    drag(cx, "divider-review", 0., 2000.);
    assert_close(height(cx, "review-diff"), 160.);
    // Double-click resets to 60%.
    let at = center(bounds(cx, "divider-review").unwrap());
    press(cx, at, 1);
    release(cx, at);
    press(cx, at, 2);
    release(cx, at);
    assert_close(height(cx, "review-diff"), area * 0.6);
    // Keyboard: ↓ 8, ⇧↓ 32, Home list minimum, End list maximum, Enter.
    focus_divider(&view, cx, DividerId::Review);
    let list0 = height(cx, "review-list").unwrap();
    cx.simulate_keystrokes("down");
    assert_close(height(cx, "review-list"), list0 + 8.);
    cx.simulate_keystrokes("shift-up");
    assert_close(height(cx, "review-list"), list0 - 24.);
    cx.simulate_keystrokes("home");
    assert_close(height(cx, "review-list"), 96.);
    cx.simulate_keystrokes("end");
    assert_close(height(cx, "review-diff"), 160.);
    cx.simulate_keystrokes("enter");
    assert_close(height(cx, "review-diff"), area * 0.6);
    // Left/right do nothing on the review divider.
    cx.simulate_keystrokes("left");
    assert_close(height(cx, "review-diff"), area * 0.6);
    // A chosen proportion holds when the window height changes.
    drag(cx, "divider-review", 0., 40.);
    let ratio = height(cx, "review-list").unwrap() / area;
    let saved_diff = saved(&fx).review_diff;
    assert!((1. - saved_diff - ratio).abs() < 0.01);
    resize(cx, 1280., 1000.);
    let area2 = height(cx, "review-area").unwrap();
    assert!(area2 > area + 150.);
    assert!((height(cx, "review-list").unwrap() / area2 - ratio).abs() < 0.01);
    // A small window: the diff keeps its minimum, the list shrinks to its
    // own, and the body scrolls.
    // (Large text at the minimum window height makes the area shorter than
    // 144 + 240.)
    view.update_in(cx, |app, window, cx| app.set_text_scale(3, window, cx));
    resize(cx, 900., 560.);
    let a = height(cx, "review-area").unwrap();
    assert!(a < 384., "area {a} is not shorter than both minimums");
    assert_close(height(cx, "review-diff"), 240.);
    assert_close(height(cx, "review-list"), 144.);
    view.update_in(cx, |app, window, cx| app.set_text_scale(0, window, cx));
    // The next review shows the same proportion.
    resize(cx, 1280., H);
    view.update(cx, |app, cx| {
        app.sheet = None;
        cx.notify();
    });
    open_review_diff(&view, cx, &fx);
    let area = height(cx, "review-area").unwrap();
    assert!((height(cx, "review-list").unwrap() / area - ratio).abs() < 0.01);
    // Closing the diff (✕ / clicking the file again) removes the divider.
    view.update(cx, |app, cx| {
        if let Some(SheetKind::ChangeVersion(s)) = app.sheet.as_mut().map(|s| &mut s.kind) {
            s.open_file = None;
        }
        cx.notify();
    });
    assert!(!drawn(&view, cx).has(DividerId::Review), "divider gone");
    // Saved for the next review and a restart (a fresh app is checked in
    // review_file_list_is_what_changes_only).
    assert_eq!(app_prefs(&fx).layout.review_diff, saved_diff);
}

#[gpui::test]
fn same_name_comparison_follows_the_inspector_width(cx: &mut TestAppContext) {
    // Checklist 87.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    let root = consumer_root(&fx);
    // An Only me here `review` next to the team's.
    view.update(cx, |app, cx| {
        app.run_intent(
            &root,
            Intent::Get {
                repo: "example.com/acme/tools".into(),
                query: "v1.0.0".into(),
                git: None,
                dirs: vec!["skills/review".into()],
                names: vec!["review".into()],
                layer: Layer::Local,
                change_version: false,
                map_only: true,
            },
            cx,
        )
    });
    settle(cx);
    // Select an entry that has the comparison.
    let found = view.update(cx, |app, cx| {
        let ws = app.current().unwrap();
        let rows: Vec<_> = app
            .current_screen()
            .unwrap()
            .rows()
            .filter(|r| r.name == "review")
            .cloned()
            .collect();
        let key = rows
            .iter()
            .find(|r| {
                app.inspector_for(ws, r)
                    .is_some_and(|m| m.comparison.is_some())
            })
            .map(|r| r.key.clone());
        app.select_row(key.clone(), cx);
        key.is_some()
    });
    assert!(found, "no same-name pair in the fixture");
    resize(cx, 1920., H);
    set_layout(
        &view,
        cx,
        SavedLayout {
            inspector_width: 480.,
            ..SavedLayout::default()
        },
    );
    // No divider inside the inspector, and equal value columns.
    let a = width(cx, "cmp-col-0").expect("columns at 480");
    let b = width(cx, "cmp-col-1").unwrap();
    assert!(close(a, b), "{a} vs {b}");
    // At 300 with 150% text: stacked, one block per skill.
    set_layout(
        &view,
        cx,
        SavedLayout {
            inspector_width: 300.,
            ..SavedLayout::default()
        },
    );
    view.update_in(cx, |app, window, cx| app.set_text_scale(3, window, cx));
    resize(cx, 2400., H);
    assert_close(width(cx, "pane-inspector"), 450.);
    let b0 = bounds(cx, "cmp-block-0").expect("stacked");
    let b1 = bounds(cx, "cmp-block-1").expect("stacked");
    assert!(b1.top() >= b0.bottom());
    // Laid out in this frame's inspector (at the window's right edge), with
    // nothing past its right edge.
    let inspector = bounds(cx, "pane-inspector").unwrap();
    assert!(b0.left() >= inspector.left() && b1.left() >= inspector.left());
    assert!(b0.right() <= inspector.right() && b1.right() <= inspector.right());
}

#[gpui::test]
fn hit_areas_win_over_pane_content_and_sheets_cover_them(cx: &mut TestAppContext) {
    // §4.1.3: the hit area wins over content beneath it; while a sheet is
    // open the panes' dividers can't be dragged.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    // Press 3 px inside the main pane, within the sidebar's hit area.
    let main = bounds(cx, "pane-main").unwrap();
    let at = point(main.left() + px(3.), main.top() + px(200.));
    press(cx, at, 1);
    move_to(cx, point(at.x + px(20.), at.y));
    release(cx, point(at.x + px(20.), at.y));
    assert_close(width(cx, "pane-sidebar"), 240.);
    // While a sheet is open, the panes' dividers don't move.
    view.update(cx, |app, cx| {
        let home = app.home.clone();
        app.sheet = Some(skillmod_app::sheets::Sheet::welcome(&home, None));
        cx.notify();
    });
    cx.run_until_parked();
    let at = center(bounds(cx, "divider-sidebar").unwrap());
    press(cx, at, 1);
    move_to(cx, point(at.x + px(40.), at.y));
    release(cx, point(at.x + px(40.), at.y));
    assert_close(width(cx, "pane-sidebar"), 240.);
    assert!(view.read_with(cx, |app, _| app.panes.drag.is_none()));
}

// ----------------------------------------------------------------------
// UX audit follow-ups

#[gpui::test]
fn touching_a_squeezed_or_pinned_divider_keeps_the_saved_width(cx: &mut TestAppContext) {
    // §4.1.2 "Squeezing is temporary", checklist 75, 83, 85: input that
    // can't move a squeezed divider never overwrites the saved width.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    set_layout(
        &view,
        cx,
        SavedLayout {
            sidebar_width: 320.,
            inspector_width: 480.,
            ..SavedLayout::default()
        },
    );
    view.update(cx, |app, _| app.save_prefs());
    // Probe A: at 1150 the inspector is squeezed to 350.
    resize(cx, 1150., H);
    assert_close(width(cx, "pane-inspector"), 350.);
    focus_divider(&view, cx, DividerId::Inspector);
    view.update(cx, |app, _| app.panes.announcements.clear());
    // ← (wider) can't move it: nothing on screen, nothing saved.
    cx.simulate_keystrokes("left");
    assert_close(width(cx, "pane-inspector"), 350.);
    cx.simulate_keystrokes("shift-left end");
    assert_close(width(cx, "pane-inspector"), 350.);
    assert_eq!(layout_of(&view, cx).inspector_width, 480.);
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(saved(&fx).inspector_width, 480.);
    // Announced at the width the user sees (§4.1.4).
    assert_eq!(
        view.read_with(cx, |app, _| app.panes.announcements.clone()),
        vec!["Inspector width 350 pixels, from 300 to 480".to_owned()]
    );
    // A drag toward wider, and a tiny drag, change nothing either.
    drag(cx, "divider-inspector", -60., 0.);
    drag(cx, "divider-inspector", 0., 3.);
    drag(cx, "divider-inspector", -3., 0.);
    assert_close(width(cx, "pane-inspector"), 350.);
    assert_eq!(saved(&fx).inspector_width, 480.);
    // A press that goes out and comes back to where it started changes
    // nothing.
    let end = drag_start(cx, "divider-inspector", 30., 0.);
    assert_close(width(cx, "pane-inspector"), 320.);
    move_to(cx, point(end.x - px(30.), end.y));
    release(cx, point(end.x - px(30.), end.y));
    assert_eq!(saved(&fx).inspector_width, 480.);
    // Room comes back: exactly the saved widths.
    resize(cx, 1920., H);
    assert_close(width(cx, "pane-inspector"), 480.);
    assert_close(width(cx, "pane-sidebar"), 320.);
    // Making a squeezed pane visibly narrower is a real choice and is saved.
    resize(cx, 1150., H);
    drag(cx, "divider-inspector", 20., 0.);
    assert_close(width(cx, "pane-inspector"), 330.);
    assert_eq!(saved(&fx).inspector_width, 330.);
    resize(cx, 1920., H);
    assert_close(width(cx, "pane-inspector"), 330.);

    // Probe B: 150% text in a 900 px window pins the sidebar at 270
    // (minimum = maximum); saved 220 (330 at 150%).
    set_layout(&view, cx, SavedLayout::default());
    view.update(cx, |app, _| app.save_prefs());
    view.update_in(cx, |app, window, cx| app.set_text_scale(3, window, cx));
    resize(cx, 900., H);
    assert_close(width(cx, "pane-sidebar"), 270.);
    drag(cx, "divider-sidebar", 3., 0.);
    drag(cx, "divider-sidebar", -3., 0.);
    drag(cx, "divider-sidebar", -30., 0.);
    assert_close(width(cx, "pane-sidebar"), 270.);
    assert_eq!(layout_of(&view, cx).sidebar_width, 220.);
    focus_divider(&view, cx, DividerId::Sidebar);
    cx.simulate_keystrokes("left right home end");
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(saved(&fx).sidebar_width, 220.);
    // Back at 100%: the saved 100% width.
    view.update_in(cx, |app, window, cx| app.set_text_scale(0, window, cx));
    resize(cx, 1280., H);
    assert_close(width(cx, "pane-sidebar"), 220.);
}

#[gpui::test]
fn a_press_that_dismisses_the_palette_or_activity_never_resizes(cx: &mut TestAppContext) {
    // §4.1.3: popovers and the palette cover the dividers.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    let at = center(bounds(cx, "divider-sidebar").unwrap());
    // Command palette (⌘K).
    cx.simulate_keystrokes("secondary-k");
    assert!(view.read_with(cx, |app, _| app.palette_open));
    // While it's open the hit area requests no cursor and takes no press.
    assert_eq!(drawn(&view, cx).cursor(DividerId::Sidebar), None);
    press(cx, at, 1);
    move_to(cx, point(at.x + px(40.), at.y));
    release(cx, point(at.x + px(40.), at.y));
    assert_close(width(cx, "pane-sidebar"), 220.);
    assert!(!dragging(&view, cx));
    assert_eq!(saved(&fx).sidebar_width, 220.);
    // The Activity popover.
    cx.simulate_keystrokes("escape");
    view.update(cx, |app, cx| {
        app.palette_open = false;
        app.activity_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(drawn(&view, cx).cursor(DividerId::Inspector), None);
    press(cx, at, 1);
    move_to(cx, point(at.x + px(40.), at.y));
    release(cx, point(at.x + px(40.), at.y));
    assert_close(width(cx, "pane-sidebar"), 220.);
    let inspector = center(bounds(cx, "divider-inspector").unwrap());
    view.update(cx, |app, cx| {
        app.activity_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    press(cx, inspector, 1);
    move_to(cx, point(inspector.x - px(40.), inspector.y));
    release(cx, point(inspector.x - px(40.), inspector.y));
    assert_close(width(cx, "pane-inspector"), 340.);
    // Settings is its own window (§16.1), so it never covers the dividers;
    // that is checked in tests/batch2.rs.
    // Closed again: the same press resizes.
    view.update(cx, |app, cx| {
        app.activity_open = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        drawn(&view, cx).cursor(DividerId::Sidebar),
        Some(gpui::CursorStyle::ResizeLeftRight)
    );
    drag(cx, "divider-sidebar", 40., 0.);
    assert_close(width(cx, "pane-sidebar"), 260.);
}

#[gpui::test]
fn slide_over_leaves_the_sidebar_alone_and_follows_the_selection(cx: &mut TestAppContext) {
    // Checklist 3, 84: the slide-over overlays the main pane only.
    let fx = fixture(true);
    for i in 0..3 {
        write(
            &fx.root
                .join(format!("home/.claude/skills/found{i}/SKILL.md")),
            &format!("---\nname: found{i}\ndescription: Found skill {i}\n---\n"),
        );
    }
    let (view, cx) = open_selected(cx, &fx);
    resize(cx, 1000., H);
    assert!(slide_over_shown(&view, cx));
    let sidebar = bounds(cx, "pane-sidebar").unwrap();
    let scrim = bounds(cx, "slide-over-scrim").unwrap();
    assert_eq!(scrim.left(), sidebar.right(), "nothing over the sidebar");
    assert_eq!(scrim.right(), px(1000.));
    // Clicking another row keeps the panel open, on that row.
    let row = bounds(cx, "row-found1").unwrap();
    assert!(row.right() > scrim.left());
    cx.simulate_click(
        point(row.left() + px(20.), row.center().y),
        Modifiers::none(),
    );
    assert!(slide_over_shown(&view, cx));
    let selected = view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        let key = ws.selected.clone().unwrap();
        app.current_screen()
            .unwrap()
            .rows()
            .find(|r| r.key == key)
            .unwrap()
            .name
            .clone()
    });
    assert_eq!(selected, "found1");
    // A press on the covered main pane away from the rows closes it.
    let main = bounds(cx, "pane-main").unwrap();
    cx.simulate_click(
        point(main.left() + px(20.), main.bottom() - px(10.)),
        Modifiers::none(),
    );
    assert!(!slide_over_shown(&view, cx));
    // A click on the sidebar never reaches a scrim: it does what the
    // sidebar does and leaves an open slide-over open.
    select_review(&view, cx);
    assert!(slide_over_shown(&view, cx));
    cx.simulate_click(
        point(sidebar.left() + px(40.), sidebar.bottom() - px(10.)),
        Modifiers::none(),
    );
    assert!(slide_over_shown(&view, cx));
}

#[gpui::test]
fn closing_the_slide_over_is_for_the_narrow_window_only(cx: &mut TestAppContext) {
    // Checklist 3, 77, 78.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    // (a) Esc closes it; docking forgets that; narrowing again shows it.
    resize(cx, 1000., H);
    assert!(slide_over_shown(&view, cx));
    cx.simulate_keystrokes("escape");
    assert!(!slide_over_shown(&view, cx));
    resize(cx, 1400., H);
    assert!(inspector_shown(&view, cx));
    resize(cx, 1000., H);
    assert!(slide_over_shown(&view, cx), "not hidden again by narrowing");
    // (b) ⌘I in an open slide-over closes it like ✕ and Esc: it isn't
    // hidden for later.
    cx.simulate_keystrokes("secondary-i");
    assert!(!slide_over_shown(&view, cx));
    assert!(!layout_of(&view, cx).inspector_hidden);
    assert!(!saved(&fx).inspector_hidden);
    // A skill is still selected, so the toggle names it (decision 25).
    let titles = view.read_with(cx, |app, _| app.inspector_toggle_tooltip());
    assert_eq!(titles, "Show Inspector for \"review\" (⌘I)");
    // ⌘I opens it again.
    cx.simulate_keystrokes("secondary-i");
    assert!(slide_over_shown(&view, cx));
    cx.simulate_keystrokes("secondary-i");
    resize(cx, 1400., H);
    assert!(inspector_shown(&view, cx), "docked inspector still shown");
}

#[track_caller]
fn assert_inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>, what: &str) {
    assert!(
        inner.top() >= outer.top() - px(0.5) && inner.bottom() <= outer.bottom() + px(0.5),
        "{what} {inner:?} is not inside {outer:?}"
    );
}

fn review_sheet<R>(
    view: &Entity<SkillmodApp>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut skillmod_app::sheets::ChangeVersionSheet) -> R,
) -> R {
    let r = view.update(cx, |app, cx| {
        let Some(SheetKind::ChangeVersion(s)) = app.sheet.as_mut().map(|s| &mut s.kind) else {
            panic!("no change version sheet")
        };
        let r = f(s);
        cx.notify();
        r
    });
    cx.run_until_parked();
    r
}

#[gpui::test]
fn review_file_list_is_what_changes_only(cx: &mut TestAppContext) {
    // Checklist 86: the review divider separates the file list (WHAT
    // CHANGES) from the diff; the version picker, Apply to, and the
    // explanation stay above the review area.
    let fx = fixture(true);
    tag_v110(&fx);
    let fx_state = fx.skillmod.dirs().state.clone();
    {
        let (view, cx) = open_selected(cx, &fx);
        open_review_diff(&view, cx, &fx);
        let head = bounds(cx, "review-head").unwrap();
        let area = bounds(cx, "review-area").unwrap();
        assert!(head.bottom() <= area.top(), "{head:?} {area:?}");
        let list = bounds(cx, "review-list").unwrap();
        assert_inside(
            bounds(cx, "review-what-changes").unwrap(),
            list,
            "WHAT CHANGES",
        );
        // At the list's minimum: the group label and 3 rows (the skill,
        // its open file, the "Not used here" separator) are all visible.
        focus_divider(&view, cx, DividerId::Review);
        cx.simulate_keystrokes("home");
        let list = bounds(cx, "review-list").unwrap();
        assert_close(Some(f32::from(list.size.height)), 96.);
        let what = bounds(cx, "review-what-changes").unwrap();
        let skill = bounds(cx, "cv-skill-review").unwrap();
        let file = bounds(cx, "cv-file-skills/review/SKILL.md").unwrap();
        assert_inside(what, list, "WHAT CHANGES");
        assert_inside(skill, list, "row 1");
        assert_inside(file, list, "row 2");
        // The third row ends before the list does.
        assert!(file.bottom() + px(4.) + (file.size.height) <= list.bottom() + px(0.5));
        assert!(what.top() <= skill.top() && skill.bottom() <= file.top());

        // Tab order inside the review (§13.3): file list → review divider →
        // diff pane.
        cx.simulate_keystrokes("shift-tab");
        let in_list = cx.update(|window, cx| {
            view.read(cx)
                .panes
                .review_list_focus
                .contains_focused(window, cx)
        });
        assert!(
            in_list,
            "Shift-Tab from the divider goes into the file list"
        );
        cx.simulate_keystrokes("tab");
        let on_divider =
            cx.update(|window, cx| view.read(cx).panes.review_focus.is_focused(window));
        assert!(on_divider);
        cx.simulate_keystrokes("tab");
        let in_diff = cx.update(|window, cx| {
            view.read(cx)
                .panes
                .review_diff_focus
                .contains_focused(window, cx)
        });
        assert!(in_diff, "Tab from the divider goes into the diff pane");

        // Clicking the open file again closes the diff: the divider is gone
        // and the list fills the area.
        assert!(drawn(&view, cx).has(DividerId::Review));
        let file = bounds(cx, "cv-file-skills/review/SKILL.md").unwrap();
        cx.simulate_click(file.center(), Modifiers::none());
        assert!(review_sheet(&view, cx, |s| s.open_file.is_none()));
        assert!(!drawn(&view, cx).has(DividerId::Review), "divider removed");
        let on_divider =
            cx.update(|window, cx| view.read(cx).panes.review_focus.is_focused(window));
        assert!(!on_divider, "focus left the removed divider");

        // A file far down the list: its row is scrolled into view when its
        // diff opens in the (now short) list.
        review_sheet(&view, cx, |s| {
            s.expanded.insert("skills/epsilon".into());
        });
        let far = bounds(cx, "cv-file-skills/epsilon/SKILL.md").expect("epsilon file row");
        cx.simulate_click(far.center(), Modifiers::none());
        assert!(review_sheet(&view, cx, |s| s.open_file.as_deref()
            == Some("skills/epsilon/SKILL.md")));
        assert!(drawn(&view, cx).has(DividerId::Review));
        let list = bounds(cx, "review-list").unwrap();
        assert_close(Some(f32::from(list.size.height)), 96.);
        let far = bounds(cx, "cv-file-skills/epsilon/SKILL.md").unwrap();
        assert_inside(far, list, "the clicked file's row");

        // At 150% text the minimum is 144 and still shows the label and
        // 3 rows.
        view.update_in(cx, |app, window, cx| app.set_text_scale(3, window, cx));
        review_sheet(&view, cx, |s| {
            s.open_file = Some("skills/review/SKILL.md".into());
        });
        resize(cx, 1280., 1000.);
        focus_divider(&view, cx, DividerId::Review);
        cx.simulate_keystrokes("home");
        let list = bounds(cx, "review-list").unwrap();
        assert_close(Some(f32::from(list.size.height)), 144.);
        view.update(cx, |app, cx| {
            app.panes.review_scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        cx.run_until_parked();
        let list = bounds(cx, "review-list").unwrap();
        assert_inside(
            bounds(cx, "review-what-changes").unwrap(),
            list,
            "WHAT CHANGES 150%",
        );
        assert_inside(bounds(cx, "cv-skill-review").unwrap(), list, "row 1 150%");
        assert_inside(
            bounds(cx, "cv-file-skills/review/SKILL.md").unwrap(),
            list,
            "row 2 150%",
        );
        view.update_in(cx, |app, window, cx| app.set_text_scale(0, window, cx));
        resize(cx, 1280., H);
        // A proportion to find again after a restart.
        cx.simulate_keystrokes("enter");
        drag(cx, "divider-review", 0., 60.);
        cx.update(|window, _| window.remove_window());
    }
    let saved_diff = Prefs::load(&fx_state).layout.review_diff;
    assert!((saved_diff - 0.6).abs() > 0.05, "{saved_diff}");
    // After a restart: a fresh app lays the review out in that proportion.
    let (view, cx) = open_selected(cx, &fx);
    open_review_diff(&view, cx, &fx);
    let area = height(cx, "review-area").unwrap();
    let list = height(cx, "review-list").unwrap();
    assert!(
        (list / area - (1. - saved_diff)).abs() < 0.01,
        "list {list} of {area}, saved diff {saved_diff}"
    );
    assert!(drawn(&view, cx).has(DividerId::Review));
}

#[gpui::test]
fn closing_the_window_saves_the_layout_and_frame(cx: &mut TestAppContext) {
    // Checklist 81: the red close button drops the app's view (and its quit
    // subscription with it); the layout is saved then, even a keyboard
    // resize still inside its 500 ms pause. A move or resize of the window
    // is saved after 500 ms.
    let fx = fixture(true);
    {
        let (view, cx) = open_selected(cx, &fx);
        resize(cx, 1300., 820.);
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        let frame = app_prefs(&fx).window.expect("frame saved after a resize");
        assert_eq!((frame[2], frame[3]), (1300., 820.));
        focus_divider(&view, cx, DividerId::Sidebar);
        cx.simulate_keystrokes("right right");
        assert_close(width(cx, "pane-sidebar"), 236.);
        assert_eq!(saved(&fx).sidebar_width, 220.);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        drop(view);
    }
    // The view is released at the next effect flush.
    cx.update(|_| {});
    cx.run_until_parked();
    assert_eq!(saved(&fx).sidebar_width, 236.);
}

#[gpui::test]
fn descriptions_and_the_top_row_follow_the_main_pane_live(cx: &mut TestAppContext) {
    // §4.1.3 Dragging: §5.5 rules apply live (descriptions hide below
    // 640 px main-pane width) and the list keeps its top visible row.
    let fx = fixture(true);
    for i in 0..40 {
        write(
            &fx.root
                .join(format!("home/.claude/skills/found{i:02}/SKILL.md")),
            &format!("---\nname: found{i:02}\ndescription: Found skill {i}\n---\n"),
        );
    }
    let (view, cx) = open_selected(cx, &fx);
    assert_close(width(cx, "pane-main"), 720.);
    assert_eq!(drawn(&view, cx).descriptions, Some(true));
    // Window resize.
    resize(cx, 1180., H);
    assert_close(width(cx, "pane-main"), 620.);
    assert_eq!(drawn(&view, cx).descriptions, Some(false));
    resize(cx, 1280., H);
    assert_eq!(drawn(&view, cx).descriptions, Some(true));

    // Scroll the list so a row in the middle is the top visible one.
    view.update(cx, |app, cx| {
        app.panes.list_scroll.set_offset(point(px(0.), px(-300.)));
        cx.notify();
    });
    cx.run_until_parked();
    let names: Vec<&'static str> = (0..40)
        .map(|i| &*Box::leak(format!("row-found{i:02}").into_boxed_str()))
        .collect();
    let top_row = |cx: &mut VisualTestContext| {
        let list = bounds(cx, "skill-list").unwrap();
        names
            .iter()
            .filter_map(|n| bounds(cx, n).map(|b| (*n, b)))
            .filter(|(_, b)| b.bottom() > list.top() + px(1.))
            .min_by(|a, b| a.1.top().partial_cmp(&b.1.top()).unwrap())
            .map(|(n, b)| (n, f32::from(b.top() - list.top())))
            .unwrap()
    };
    let before = top_row(cx);
    assert_ne!(before.0, "row-found00", "the list scrolled");
    // Mid-drag, across 640: descriptions hide at once and the top row
    // stays where it was.
    let end = drag_start(cx, "divider-inspector", -100., 0.);
    assert_close(width(cx, "pane-main"), 620.);
    assert_eq!(drawn(&view, cx).descriptions, Some(false));
    let during = top_row(cx);
    assert_eq!(during.0, before.0);
    assert!(close(during.1, before.1), "{before:?} → {during:?}");
    // Back above 640 before releasing.
    move_to(cx, point(end.x + px(60.), end.y));
    assert_eq!(drawn(&view, cx).descriptions, Some(true));
    release(cx, point(end.x + px(60.), end.y));
    drag(cx, "divider-sidebar", 80., 0.);
    let after = top_row(cx);
    assert_eq!(after.0, before.0);
    assert!(close(after.1, before.1), "{before:?} → {after:?}");
}

#[gpui::test]
fn hit_areas_and_the_drag_layer_apply_the_cursor(cx: &mut TestAppContext) {
    // Checklist 72 / §4.1.3 Cursor: what each hit area and the capture
    // layer hand to GPUI this frame (the headless platform can't report
    // the cursor on screen).
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    let d = drawn(&view, cx);
    assert_eq!(
        d.cursor(DividerId::Sidebar),
        Some(gpui::CursorStyle::ResizeLeftRight)
    );
    assert_eq!(
        d.cursor(DividerId::Inspector),
        Some(gpui::CursorStyle::ResizeLeftRight)
    );
    assert_eq!(d.capture, None);
    // During a drag the capture layer holds ↔ …
    let end = drag_start(cx, "divider-sidebar", 30., 0.);
    assert_eq!(
        drawn(&view, cx).capture,
        Some(gpui::CursorStyle::ResizeLeftRight)
    );
    // … and the one-way cursor once the divider sits at its maximum (P2).
    move_to(cx, point(end.x + px(300.), end.y));
    assert_close(width(cx, "pane-sidebar"), 320.);
    assert_eq!(
        drawn(&view, cx).capture,
        Some(gpui::CursorStyle::ResizeLeft)
    );
    release(cx, point(end.x + px(300.), end.y));
    assert_eq!(drawn(&view, cx).capture, None);
    assert_eq!(
        drawn(&view, cx).cursor(DividerId::Sidebar),
        Some(gpui::CursorStyle::ResizeLeft)
    );
    // The inspector at its maximum can only get narrower: →.
    drag(cx, "divider-inspector", -300., 0.);
    assert_eq!(
        drawn(&view, cx).cursor(DividerId::Inspector),
        Some(gpui::CursorStyle::ResizeRight)
    );
    // The slide-over edge: ↔.
    resize(cx, 1000., H);
    view.update(cx, |app, cx| {
        app.prefs.layout.inspector_width = 340.;
        cx.notify();
    });
    assert_eq!(
        drawn(&view, cx).cursor(DividerId::SlideOver),
        Some(gpui::CursorStyle::ResizeLeftRight)
    );
}

#[gpui::test]
fn review_reset_animates_like_the_panes(cx: &mut TestAppContext) {
    // §4.1.3 Double-click: reset with the 120 ms motion.
    let fx = fixture(true);
    tag_v110(&fx);
    let (view, cx) = open_selected(cx, &fx);
    open_review_diff(&view, cx, &fx);
    drag(cx, "divider-review", 0., 80.);
    let area = height(cx, "review-area").unwrap();
    let dragged = height(cx, "review-list").unwrap();
    assert!(dragged > area * 0.4 + 70.);
    view.update(cx, |app, _| app.panes.motion = true);
    let at = center(bounds(cx, "divider-review").unwrap());
    press(cx, at, 1);
    release(cx, at);
    press(cx, at, 2);
    release(cx, at);
    cx.executor().advance_clock(Duration::from_millis(40));
    cx.run_until_parked();
    let mid = height(cx, "review-list").unwrap();
    assert!(
        mid < dragged - 1. && mid > area * 0.4 + 1.,
        "mid-motion list {mid} (from {dragged} to {})",
        area * 0.4
    );
    // Saved at once; drawn at the default when the motion ends.
    assert_eq!(saved(&fx).review_diff, 0.6);
    finish_motion(cx);
    assert!(drawn(&view, cx).has(DividerId::Review));
    assert_close(height(cx, "review-list"), area * 0.4);
    // With motion off (Reduce motion) it's instant.
    view.update(cx, |app, _| app.panes.motion = false);
    drag(cx, "divider-review", 0., 80.);
    focus_divider(&view, cx, DividerId::Review);
    cx.simulate_keystrokes("enter");
    assert_close(height(cx, "review-list"), area * 0.4);
}

#[gpui::test]
fn sources_tab_disables_the_inspector_toggle(cx: &mut TestAppContext) {
    // §4.1 title-bar toggles.
    let fx = fixture(true);
    let (view, cx) = open_selected(cx, &fx);
    assert_eq!(
        view.read_with(cx, |app, _| app.inspector_toggle_tooltip()),
        "Hide Inspector (⌘I)"
    );
    view.update(cx, |app, cx| app.set_tab(Tab::Sources, cx));
    cx.run_until_parked();
    view.read_with(cx, |app, _| {
        assert!(!app.inspector_toggle_enabled());
        assert_eq!(
            app.inspector_toggle_tooltip(),
            "The Sources tab has no inspector."
        );
    });
    let b = bounds(cx, "toggle-inspector").unwrap();
    cx.simulate_click(center(b), Modifiers::none());
    assert!(!layout_of(&view, cx).inspector_hidden);
    view.update(cx, |app, cx| app.set_tab(Tab::Skills, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |app, _| app.inspector_toggle_enabled()));
    assert!(inspector_shown(&view, cx));
}
