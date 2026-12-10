//! The pane divider (§4.1.1–§4.1.4): one component for the sidebar,
//! inspector, slide-over, and review dividers.
//!
//! A divider is two elements:
//!
//! - an **anchor** in the normal flow between the two panes it separates. It
//!   takes no space, holds the divider's focus handle (so `Tab` reaches it in
//!   the §13.3 position), and handles the keyboard;
//! - a **hit area**, 8 px centered on the line, painted after the panes
//!   (`deferred`) so it wins over pane content beneath it. It draws the line,
//!   shows the resize cursor, and starts drags.
//!
//! While a drag runs, a full-window capture layer keeps the cursor, receives
//! every pointer move and release (even outside the hit area), and suspends
//! hover and text selection underneath. The arithmetic lives in
//! [`crate::layout`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, ScrollHandle, StatefulInteractiveElement, Styled, Task, Window, canvas, deferred, div,
    prelude::FluentBuilder, px,
};

use crate::actions::*;
use crate::app::SkillmodApp;
use crate::layout::{
    self, DividerId, DividerKey, Fitted, Freedom, Limits, SavedLayout, Step, ease_out,
};
use crate::prefs::Tab;
use crate::theme::Tokens;

/// A pointer drag in progress (from the press until the release).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragState {
    /// Which divider.
    pub id: DividerId,
    /// Pointer position along the divider's axis at the press.
    pub origin: f32,
    /// Shown size of the pane the divider sizes, at the press.
    pub start: f32,
    /// Limits for this drag.
    pub limits: Limits,
    /// Pane scale (text size above 100%).
    pub scale: f32,
    /// Review area height (review divider only).
    pub area: f32,
    /// The layout at the press (`Esc` returns to it; a collapse keeps its
    /// width).
    pub before: SavedLayout,
    /// Moved past the 2 px threshold.
    pub moved: bool,
    /// The pane is collapsed right now (dragged past its minimum).
    pub collapsed: bool,
}

/// A running show/hide/reset motion (§12.7).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    /// Shown widths when the motion started.
    pub from: Fitted,
    /// The review's diff fraction when a review reset started (the review
    /// divider eases to its default too).
    pub review_from: Option<f32>,
    /// Progress, 0..=1.
    pub t: f32,
}

/// What the last frame drew for the dividers and the main pane's focus
/// (rebuilt every frame). The headless test platform can't report the
/// cursor on screen or tell an element that is no longer drawn from one
/// that is, so this records what render actually handed to GPUI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    /// Each divider drawn: its cursor (`None` while it can't be pressed
    /// because a sheet, popover, or the palette covers it).
    pub dividers: Vec<(DividerId, Option<CursorStyle>)>,
    /// The drag capture layer's cursor while a drag runs.
    pub capture: Option<CursorStyle>,
    /// The main pane's focus ring.
    pub main_focus_ring: bool,
    /// Whether skill rows were drawn with their descriptions (`None` when
    /// no row was drawn). They hide below 640 px main-pane width (§5.5).
    pub descriptions: Option<bool>,
}

impl Drawn {
    /// The divider was drawn this frame.
    pub fn has(&self, id: DividerId) -> bool {
        self.dividers.iter().any(|(d, _)| *d == id)
    }

    /// The cursor the divider's hit area requests (`None` when not drawn or
    /// not pressable).
    pub fn cursor(&self, id: DividerId) -> Option<CursorStyle> {
        self.dividers
            .iter()
            .find(|(d, _)| *d == id)
            .and_then(|(_, c)| *c)
    }
}

/// Pane and divider state of the main window. The user's choices live in
/// `prefs.layout`; this is what's transient.
pub struct Panes {
    /// Focus handles of the dividers (sidebar, inspector, review). The
    /// slide-over edge shares the inspector's.
    pub sidebar_focus: FocusHandle,
    /// See [`Panes::sidebar_focus`].
    pub inspector_focus: FocusHandle,
    /// See [`Panes::sidebar_focus`].
    pub review_focus: FocusHandle,
    /// Focus containers of the sidebar and inspector panes (not tab stops),
    /// so collapsing a pane that holds focus can move focus to the main pane.
    pub sidebar_pane: FocusHandle,
    /// See [`Panes::sidebar_pane`].
    pub inspector_pane: FocusHandle,
    /// The main pane's focus target: the skill list on the Skills tab, the
    /// sources list on the Sources tab. Focus lands here (with a visible
    /// ring) when the pane that held it collapses (§4.1.3, §13.3).
    pub main_focus: FocusHandle,
    /// The pointer is in this divider's hit area.
    pub hover: Option<DividerId>,
    /// The pointer has rested there for 150 ms.
    pub hover_ready: bool,
    /// The running drag.
    pub drag: Option<DragState>,
    /// The slide-over was closed (`✕`, `Esc`, or dragged past its minimum)
    /// for the current selection. Selecting a skill opens it again; it never
    /// hides the inspector for later.
    pub slide_over_dismissed: bool,
    /// Motions animate (off: instant, as with Reduce motion).
    pub motion: bool,
    /// Also follow the system's Reduce motion setting, read each time a
    /// motion starts (macOS; set by the app binary, off in tests).
    pub follow_system_motion: bool,
    /// The running motion.
    pub anim: Option<Motion>,
    /// Shown widths of the last frame.
    pub last_fit: Fitted,
    /// Window width of the last frame.
    pub window_width: f32,
    /// Review area height of the last frame (measured).
    pub review_area: Rc<Cell<f32>>,
    /// What would be announced to a screen reader (§4.1.4). GPUI 0.2.2 has
    /// no accessibility API, so these are recorded for tests and future
    /// use; see the app's README.
    pub announcements: Vec<String>,
    /// What the last frame drew (see [`Drawn`]).
    pub drawn: RefCell<Drawn>,
    /// Scroll state of the review's file list.
    pub review_scroll: ScrollHandle,
    /// Focus containers of the review's file list and diff pane (not tab
    /// stops), so the review divider's `Tab` position can be checked.
    pub review_list_focus: FocusHandle,
    /// See [`Panes::review_list_focus`].
    pub review_diff_focus: FocusHandle,
    /// Scroll state of the skill list.
    pub list_scroll: ScrollHandle,
    /// The open file the review list was last scrolled to.
    pub review_scrolled_for: Option<String>,
    hover_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    announce_task: Option<Task<()>>,
    anim_task: Option<Task<()>>,
}

impl Panes {
    /// New state.
    pub fn new(cx: &mut App) -> Self {
        Panes {
            sidebar_focus: cx.focus_handle().tab_stop(true),
            inspector_focus: cx.focus_handle().tab_stop(true),
            review_focus: cx.focus_handle().tab_stop(true),
            sidebar_pane: cx.focus_handle(),
            inspector_pane: cx.focus_handle(),
            main_focus: cx.focus_handle(),
            hover: None,
            hover_ready: false,
            drag: None,
            slide_over_dismissed: false,
            motion: true,
            follow_system_motion: false,
            anim: None,
            last_fit: Fitted::default(),
            window_width: 0.,
            review_area: Rc::new(Cell::new(0.)),
            announcements: Vec::new(),
            drawn: RefCell::new(Drawn::default()),
            review_scroll: ScrollHandle::new(),
            review_list_focus: cx.focus_handle(),
            review_diff_focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
            review_scrolled_for: None,
            hover_task: None,
            save_task: None,
            announce_task: None,
            anim_task: None,
        }
    }

    /// The divider's focus handle.
    pub fn focus(&self, id: DividerId) -> &FocusHandle {
        match id {
            DividerId::Sidebar => &self.sidebar_focus,
            DividerId::Inspector | DividerId::SlideOver => &self.inspector_focus,
            DividerId::Review => &self.review_focus,
        }
    }

    /// The pane is collapsed by the running drag.
    pub fn drag_collapsed(&self, id: DividerId) -> bool {
        self.drag.is_some_and(|d| d.id == id && d.collapsed)
    }
}

/// Cursor for a divider (§4.1.3): `↔` / `↕`, or the one-way cursor where the
/// divider can move only one way (P2). GPUI 0.2.2 has all six styles.
pub fn cursor(id: DividerId, freedom: Freedom) -> CursorStyle {
    let grow_positive = id.sign() > 0.;
    match (id.is_horizontal(), freedom) {
        (false, Freedom::Both) => CursorStyle::ResizeLeftRight,
        (true, Freedom::Both) => CursorStyle::ResizeUpDown,
        (false, Freedom::GrowOnly) | (false, Freedom::ShrinkOnly) => {
            let right = (freedom == Freedom::GrowOnly) == grow_positive;
            if right {
                CursorStyle::ResizeRight
            } else {
                CursorStyle::ResizeLeft
            }
        }
        (true, Freedom::GrowOnly) => CursorStyle::ResizeDown,
        (true, Freedom::ShrinkOnly) => CursorStyle::ResizeUp,
    }
}

/// An arrow key on a divider, as a [`DividerKey`] (or `None` when the arrow
/// runs along the divider).
pub fn arrow_key(id: DividerId, dx: i32, dy: i32, large: bool) -> Option<DividerKey> {
    let movement = if id.is_horizontal() { dy } else { dx };
    if movement == 0 {
        return None;
    }
    let larger = (movement as f32) * id.sign() > 0.;
    Some(match (larger, large) {
        (true, false) => DividerKey::Larger,
        (true, true) => DividerKey::LargerLarge,
        (false, false) => DividerKey::Smaller,
        (false, true) => DividerKey::SmallerLarge,
    })
}

/// Visual state of a divider's line (§4.1.3, §12.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    /// 1 px `border`.
    Rest,
    /// 2 px `border.control` after 150 ms of hover.
    Hover,
    /// 2 px `focus` and a 4 × 24 grip.
    Focused,
    /// 2 px `accent` while dragging.
    Dragging,
}

fn axis(id: DividerId, p: Point<Pixels>) -> f32 {
    if id.is_horizontal() {
        f32::from(p.y)
    } else {
        f32::from(p.x)
    }
}

impl SkillmodApp {
    // ------------------------------------------------------------------
    // Queries

    /// The inspector is on: not hidden by the user, and (as a slide-over)
    /// not closed for the current selection.
    pub fn inspector_on(&self) -> bool {
        let closed = self.panes.last_fit.slide_over && self.panes.slide_over_dismissed;
        !self.prefs.layout.inspector_hidden && !closed
    }

    /// The sidebar is on (not collapsed by the user).
    pub fn sidebar_on(&self) -> bool {
        !self.prefs.layout.sidebar_collapsed
    }

    /// The pane layout for a window width (§4.1.2), before any motion.
    pub fn fit_for(&self, window: f32) -> Fitted {
        let l = &self.prefs.layout;
        let slide_over = layout::inspector_mode(window, self.prefs.text_scale)
            == layout::InspectorMode::SlideOver;
        let sidebar = (!l.sidebar_collapsed && !self.panes.drag_collapsed(DividerId::Sidebar))
            .then_some(l.sidebar_width);
        let selected = self
            .current()
            .is_some_and(|w| w.tab == Tab::Skills && w.selected.is_some());
        let closed = slide_over && self.panes.slide_over_dismissed;
        let dragged_shut = self.panes.drag_collapsed(DividerId::Inspector)
            || self.panes.drag_collapsed(DividerId::SlideOver);
        let wanted = selected && !l.inspector_hidden && !closed && !dragged_shut;
        layout::fit(layout::FitInput {
            window,
            text_scale: self.prefs.text_scale,
            sidebar,
            inspector: wanted.then_some(l.inspector_width),
        })
    }

    /// The widths to draw this frame: the fitted layout, eased from where
    /// the panes were while a motion runs. Records them for the next drag.
    pub fn frame_fit(&mut self, window: f32) -> (Fitted, Fitted) {
        // Closing the slide-over is for the current selection while the
        // window is narrow; once the inspector docks it no longer applies,
        // so narrowing again doesn't hide it.
        if layout::inspector_mode(window, self.prefs.text_scale) == layout::InspectorMode::Docked {
            self.panes.slide_over_dismissed = false;
        }
        let target = self.fit_for(window);
        let mut shown = target;
        if let Some(m) = self.panes.anim {
            if m.from.slide_over == target.slide_over && m.t < 1. {
                let e = ease_out(m.t);
                shown.sidebar = m.from.sidebar + (target.sidebar - m.from.sidebar) * e;
                shown.inspector = m.from.inspector + (target.inspector - m.from.inspector) * e;
                if !shown.slide_over {
                    shown.main = (window - shown.sidebar - shown.inspector).max(0.);
                } else {
                    shown.main = (window - shown.sidebar).max(0.);
                }
            } else {
                if m.review_from.is_none() {
                    self.panes.anim = None;
                }
            }
        }
        self.panes.window_width = window;
        self.panes.last_fit = shown;
        (target, shown)
    }

    /// The review's diff fraction to draw: the saved one, eased from where
    /// it was while a review reset runs.
    pub fn shown_review_diff(&self) -> f32 {
        let to = self.prefs.layout.review_diff;
        match self
            .panes
            .anim
            .and_then(|m| m.review_from.map(|f| (f, m.t)))
        {
            Some((from, t)) if t < 1. => from + (to - from) * ease_out(t),
            _ => to,
        }
    }

    fn limits_and_size(&self, id: DividerId) -> (Limits, f32, f32) {
        let fit = self.panes.last_fit;
        let w = self.panes.window_width;
        let ts = self.prefs.text_scale;
        match id {
            DividerId::Sidebar => (
                layout::sidebar_limits(w, ts, !fit.slide_over && fit.inspector > 0.),
                fit.sidebar,
                0.,
            ),
            DividerId::Inspector | DividerId::SlideOver => (
                layout::inspector_limits(w, ts, fit.sidebar),
                fit.inspector,
                0.,
            ),
            DividerId::Review => {
                let area = self.panes.review_area.get();
                let (list, _) = layout::review_split(area, ts, self.shown_review_diff());
                (layout::review_limits(area, ts), list, area)
            }
        }
    }

    /// Where a divider's pane can move now (for the cursor).
    pub fn divider_freedom(&self, id: DividerId) -> Freedom {
        let (limits, size, _) = self.limits_and_size(id);
        layout::freedom(limits, size)
    }

    /// The line's state.
    pub fn line_state(&self, id: DividerId, window: &Window) -> LineState {
        if self.panes.drag.is_some_and(|d| d.id == id && d.moved) {
            LineState::Dragging
        } else if self.panes.focus(id).is_focused(window) {
            LineState::Focused
        } else if self.panes.hover == Some(id) && self.panes.hover_ready {
            LineState::Hover
        } else {
            LineState::Rest
        }
    }

    // ------------------------------------------------------------------
    // Applying sizes

    /// Sets the saved size from a drag or key that took the pane from its
    /// shown size `start` to `size`. Squeezing is temporary (§4.1.2), so a
    /// saved width changes only when the divider visibly moved: input that
    /// can't move it (a squeezed pane against the window's limit, a pinned
    /// sidebar at larger text) keeps the saved width, and growing a pane
    /// never lowers it.
    fn apply_size(
        &mut self,
        id: DividerId,
        size: f32,
        start: f32,
        before: &SavedLayout,
        area: f32,
    ) {
        let s = layout::scale(self.prefs.text_scale);
        let moved = (size - start).abs() >= 0.5;
        let grew = size > start;
        let l = &mut self.prefs.layout;
        let width = |range: layout::PaneRange, saved: f32| {
            let w = range.clamp(size / s);
            if !moved {
                saved
            } else if grew {
                w.max(saved)
            } else {
                w
            }
        };
        match id {
            DividerId::Sidebar => l.sidebar_width = width(layout::SIDEBAR, before.sidebar_width),
            DividerId::Inspector | DividerId::SlideOver => {
                l.inspector_width = width(layout::INSPECTOR, before.inspector_width)
            }
            DividerId::Review => {
                l.review_diff = if moved && area > 0. {
                    (1. - size / area).clamp(0.05, 0.95)
                } else {
                    before.review_diff
                };
            }
        }
    }

    /// Whether a divider can be pressed now: never under the palette or
    /// Activity, and the panes' dividers never under a sheet (the review
    /// divider lives inside its sheet). Settings is its own window and
    /// covers nothing.
    pub fn divider_active(&self, id: DividerId) -> bool {
        let popover = self.palette_open || self.activity_open;
        match id {
            DividerId::Review => !popover,
            _ => !popover && self.sheet.is_none(),
        }
    }

    // ------------------------------------------------------------------
    // Pointer

    /// A press in a divider's hit area. A double-click resets the divider.
    pub fn divider_mouse_down(
        &mut self,
        id: DividerId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        // Sheets, the palette, and Activity cover the dividers:
        // a press there only dismisses what's on top.
        if !self.divider_active(id) {
            return;
        }
        if event.click_count >= 2 {
            self.panes.drag = None;
            self.reset_divider(id, cx);
            return;
        }
        let (limits, start, area) = self.limits_and_size(id);
        self.panes.drag = Some(DragState {
            id,
            origin: axis(id, event.position),
            start,
            limits,
            scale: layout::scale(self.prefs.text_scale),
            area,
            before: self.prefs.layout,
            moved: false,
            collapsed: false,
        });
        cx.notify();
    }

    /// The pointer moved during a drag.
    pub fn divider_drag_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(mut d) = self.panes.drag else { return };
        let p = axis(d.id, position);
        if !d.moved {
            if (p - d.origin).abs() < layout::DRAG_THRESHOLD {
                return;
            }
            d.moved = true;
        }
        let Step { size, collapsed } =
            layout::drag_to(d.limits, d.start, (p - d.origin) * d.id.sign());
        d.collapsed = collapsed;
        if collapsed {
            // The saved width stays what it was before the drag.
            match d.id {
                DividerId::Sidebar => self.prefs.layout.sidebar_width = d.before.sidebar_width,
                DividerId::Inspector | DividerId::SlideOver => {
                    self.prefs.layout.inspector_width = d.before.inspector_width
                }
                DividerId::Review => {}
            }
        } else {
            let before = d.before;
            self.apply_size(d.id, size, d.start, &before, d.area);
        }
        self.panes.drag = Some(d);
        cx.notify();
    }

    /// The pointer was released: keeps the result and saves it.
    pub fn divider_drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.panes.drag.take() else {
            return;
        };
        if d.moved {
            if d.collapsed {
                match d.id {
                    DividerId::Sidebar => self.set_sidebar_collapsed(true, false, window, cx),
                    DividerId::Inspector => self.set_inspector_hidden(true, false, window, cx),
                    DividerId::SlideOver => {
                        self.panes.slide_over_dismissed = true;
                        self.focus_main_if_in(DividerId::Inspector, window, cx);
                    }
                    DividerId::Review => {}
                }
            }
            self.save_prefs();
        }
        cx.notify();
    }

    /// `Esc` during a drag: back to where it started.
    pub fn divider_drag_cancel(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.panes.drag.take() else {
            return false;
        };
        self.prefs.layout = d.before;
        cx.notify();
        true
    }

    /// The pointer entered or left a hit area. The line highlights after it
    /// rests for 150 ms.
    pub fn divider_hover(&mut self, id: DividerId, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.panes.hover == Some(id) {
                return;
            }
            self.panes.hover = Some(id);
            self.panes.hover_ready = false;
            self.panes.hover_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(layout::HOVER_DELAY).await;
                this.update(cx, |app, cx| {
                    if app.panes.hover == Some(id) {
                        app.panes.hover_ready = true;
                        cx.notify();
                    }
                })
                .ok();
            }));
        } else if self.panes.hover == Some(id) {
            self.panes.hover = None;
            self.panes.hover_ready = false;
            self.panes.hover_task = None;
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Keyboard

    /// A key on a focused divider (§4.1.4). Arrow keys never collapse.
    pub fn divider_key(&mut self, id: DividerId, key: DividerKey, cx: &mut Context<Self>) {
        if key == DividerKey::Reset {
            self.reset_divider(id, cx);
            return;
        }
        let (limits, size, area) = self.limits_and_size(id);
        let next = layout::key_to(limits, size, key);
        let before = self.prefs.layout;
        self.apply_size(id, next, size, &before, area);
        // Saved after a 500 ms pause, announced once after 300 ms.
        self.panes.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(layout::KEY_SAVE_DELAY).await;
            this.update(cx, |app, _| app.save_prefs()).ok();
        }));
        self.panes.announce_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(layout::ANNOUNCE_DELAY).await;
            this.update(cx, |app, _| {
                let text = app.divider_value(id);
                app.announce(text);
            })
            .ok();
        }));
        cx.notify();
    }

    /// The divider's accessible value (§4.1.4), for the width shown now (a
    /// squeezed pane is announced at the width the user sees).
    pub fn divider_value(&self, id: DividerId) -> String {
        let s = layout::scale(self.prefs.text_scale);
        let f = self.panes.last_fit;
        let shown = match id {
            DividerId::Sidebar if f.sidebar >= 0.5 => Some(f.sidebar / s),
            DividerId::Inspector | DividerId::SlideOver if f.inspector >= 0.5 => {
                Some(f.inspector / s)
            }
            _ => None,
        };
        layout::a11y_value_at(id, &self.prefs.layout, shown)
    }

    fn divider_arrow(
        &mut self,
        id: DividerId,
        dx: i32,
        dy: i32,
        large: bool,
        cx: &mut Context<Self>,
    ) {
        match arrow_key(id, dx, dy, large) {
            Some(key) => self.divider_key(id, key, cx),
            None => cx.propagate(),
        }
    }

    // ------------------------------------------------------------------
    // Reset, show, hide

    /// Resets one divider to its default (double-click, `Enter`). Saved.
    pub fn reset_divider(&mut self, id: DividerId, cx: &mut Context<Self>) {
        let review_from = self.shown_review_diff();
        self.start_motion(cx);
        if id == DividerId::Review
            && let Some(m) = self.panes.anim.as_mut()
        {
            m.review_from = Some(review_from);
        }
        let d = SavedLayout::default();
        match id {
            DividerId::Sidebar => self.prefs.layout.sidebar_width = d.sidebar_width,
            DividerId::Inspector | DividerId::SlideOver => {
                self.prefs.layout.inspector_width = d.inspector_width
            }
            DividerId::Review => self.prefs.layout.review_diff = d.review_diff,
        }
        self.save_prefs();
        cx.notify();
    }

    /// `Reset Layout`: every divider at its default, sidebar and inspector
    /// shown. Not an undoable edit (⌘Z is for files).
    pub fn reset_layout(&mut self, cx: &mut Context<Self>) {
        self.start_motion(cx);
        let before = self.prefs.layout;
        self.prefs.layout = SavedLayout::reset();
        self.panes.slide_over_dismissed = false;
        if before.sidebar_collapsed {
            self.announce("Sidebar shown");
        }
        if before.inspector_hidden {
            self.announce("Inspector shown");
        }
        self.save_prefs();
        cx.notify();
    }

    /// Shows or hides the sidebar (`⌃⌘S`, title bar, View menu, palette, or
    /// a drag past its minimum when `animate` is false). It comes back at
    /// its saved width.
    pub fn set_sidebar_collapsed(
        &mut self,
        collapsed: bool,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prefs.layout.sidebar_collapsed == collapsed {
            return;
        }
        if animate {
            self.start_motion(cx);
        }
        self.prefs.layout.sidebar_collapsed = collapsed;
        self.announce(if collapsed {
            "Sidebar hidden"
        } else {
            "Sidebar shown"
        });
        if collapsed {
            self.focus_main_if_in(DividerId::Sidebar, window, cx);
        }
        self.save_prefs();
        cx.notify();
    }

    /// Shows or hides the inspector (`⌘I`, title bar, View menu, palette,
    /// `Space`, or a drag past its minimum). It comes back at its saved
    /// width.
    pub fn set_inspector_hidden(
        &mut self,
        hidden: bool,
        animate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_on = self.inspector_on();
        if animate {
            self.start_motion(cx);
        }
        self.prefs.layout.inspector_hidden = hidden;
        if !hidden {
            self.panes.slide_over_dismissed = false;
        }
        if was_on != self.inspector_on() {
            self.announce(if hidden {
                "Inspector hidden"
            } else {
                "Inspector shown"
            });
        }
        if hidden {
            self.focus_main_if_in(DividerId::Inspector, window, cx);
        }
        self.save_prefs();
        cx.notify();
    }

    /// `⌃⌘S`.
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let collapsed = self.sidebar_on();
        self.set_sidebar_collapsed(collapsed, true, window, cx);
    }

    /// `⌘I`. The Sources tab has no inspector.
    pub fn toggle_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current().is_some_and(|w| w.tab == Tab::Sources) {
            return;
        }
        // In an open slide-over, ⌘I closes it for this selection, like `✕`
        // and `Esc`; it doesn't hide the inspector for later (§4.1.1).
        if self.panes.last_fit.slide_over
            && self.panes.last_fit.inspector >= 0.5
            && self.inspector_on()
        {
            self.close_slide_over();
            self.announce("Inspector hidden");
            self.focus_main_if_in(DividerId::Inspector, window, cx);
            cx.notify();
            return;
        }
        let hide = self.inspector_on();
        self.set_inspector_hidden(hide, true, window, cx);
    }

    /// Closes the slide-over for the current selection (`✕`, `Esc`, the
    /// scrim). The next selected skill opens it again.
    pub fn close_slide_over(&mut self) {
        self.panes.slide_over_dismissed = true;
    }

    /// If focus is in a pane that is collapsing (or on its divider), moves
    /// it to the main pane (§4.1.3).
    fn focus_main_if_in(&mut self, id: DividerId, window: &mut Window, cx: &mut Context<Self>) {
        let pane = match id {
            DividerId::Sidebar => &self.panes.sidebar_pane,
            _ => &self.panes.inspector_pane,
        };
        if self.panes.focus(id).is_focused(window) || pane.contains_focused(window, cx) {
            self.focus_main(window);
        }
    }

    /// Moves focus to the main pane: the skill list on the Skills tab, the
    /// sources list on the Sources tab (§4.1.3). Its ring shows it.
    pub fn focus_main(&self, window: &mut Window) {
        window.focus(&self.panes.main_focus);
    }

    /// Records an announcement (see [`Panes::announcements`]) and hands it
    /// to the app's announcer (§13.5), which paces it with the others.
    pub fn announce(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.panes.announcements.push(text.clone());
        self.queue_announcement(crate::a11y::AnnounceKind::Panes, text, false);
    }

    fn start_motion(&mut self, cx: &mut Context<Self>) {
        let reduce = self.panes.follow_system_motion && crate::platform::reduce_motion();
        if !self.panes.motion || reduce {
            self.panes.anim = None;
            return;
        }
        self.panes.anim = Some(Motion {
            from: self.panes.last_fit,
            review_from: None,
            t: 0.,
        });
        const FRAMES: u32 = 12;
        let frame = layout::MOTION / FRAMES;
        self.panes.anim_task = Some(cx.spawn(async move |this, cx| {
            for i in 1..=FRAMES {
                cx.background_executor().timer(frame).await;
                let done = this
                    .update(cx, |app, cx| {
                        if let Some(m) = app.panes.anim.as_mut() {
                            m.t = i as f32 / FRAMES as f32;
                            if i == FRAMES {
                                app.panes.anim = None;
                            }
                            cx.notify();
                            false
                        } else {
                            true
                        }
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        }));
    }

    // ------------------------------------------------------------------
    // Rendering

    /// A divider: the in-flow anchor (focus, keys) with its hit area. The
    /// hit area paints after everything else in the window and takes
    /// presses only while nothing covers it ([`Self::divider_active`]).
    pub fn render_divider(
        &self,
        id: DividerId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = Tokens::current(cx);
        let state = self.line_state(id, window);
        let active = self.divider_active(id);
        let cursor = cursor(id, self.divider_freedom(id));
        self.panes
            .drawn
            .borrow_mut()
            .dividers
            .push((id, active.then_some(cursor)));
        let half = layout::HIT_AREA / 2.;
        let (thickness, color) = match state {
            LineState::Rest => (1., t.border),
            LineState::Hover => (2., t.border_control),
            LineState::Focused => (2., t.focus),
            LineState::Dragging => (2., t.accent),
        };
        let offset = half - thickness / 2.;
        let horizontal = id.is_horizontal();
        let line = div().absolute().bg(color).map(|d| {
            if horizontal {
                d.left_0().right_0().top(px(offset)).h(px(thickness))
            } else {
                d.top_0().bottom_0().left(px(offset)).w(px(thickness))
            }
        });
        let grip = (state == LineState::Focused).then(|| {
            let (gw, gh) = if horizontal { (24., 4.) } else { (4., 24.) };
            div()
                .absolute()
                .w(px(gw))
                .h(px(gh))
                .rounded(px(2.))
                .bg(t.focus)
                .map(|d| {
                    if horizontal {
                        d.top(px(half - gh / 2.))
                            .left(gpui::relative(0.5))
                            .ml(px(-gw / 2.))
                    } else {
                        d.left(px(half - gw / 2.))
                            .top(gpui::relative(0.5))
                            .mt(px(-gh / 2.))
                    }
                })
        });
        let hit = div()
            .id(id.key())
            .debug_selector(|| id.key().to_owned())
            .absolute()
            .map(|d| {
                if horizontal {
                    d.left_0().right_0().top(px(-half)).h(px(layout::HIT_AREA))
                } else {
                    d.top_0().bottom_0().left(px(-half)).w(px(layout::HIT_AREA))
                }
            })
            .when(active, |d| {
                d.cursor(cursor)
                    .occlude()
                    .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                        app.divider_hover(id, *hovered, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        // Whether it could be pressed is decided when the
                        // frame is drawn: a press that closes a popover
                        // first must not also start a drag.
                        cx.listener(move |app, e: &MouseDownEvent, window, cx| {
                            // Keep text selection and focus where they are.
                            window.prevent_default();
                            cx.stop_propagation();
                            app.divider_mouse_down(id, e, cx);
                        }),
                    )
            })
            .child(line)
            .children(grip);
        // On top of pane content (the hit area wins over it), unless
        // something covers the divider; then it stays beneath that.
        let hit: AnyElement = if active {
            deferred(hit).into_any_element()
        } else {
            hit.into_any_element()
        };
        let anchor =
            div()
                .id(("divider-anchor", id as usize))
                .track_focus(self.panes.focus(id))
                .key_context(DIVIDER)
                .relative()
                .flex_none()
                .map(|d| {
                    if horizontal {
                        d.w_full().h(px(0.))
                    } else {
                        d.h_full().w(px(0.))
                    }
                })
                .on_action(cx.listener(move |app, _: &DividerLeft, _, cx| {
                    app.divider_arrow(id, -1, 0, false, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerRight, _, cx| {
                    app.divider_arrow(id, 1, 0, false, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerUp, _, cx| {
                    app.divider_arrow(id, 0, -1, false, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerDown, _, cx| {
                    app.divider_arrow(id, 0, 1, false, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerLeftLarge, _, cx| {
                    app.divider_arrow(id, -1, 0, true, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerRightLarge, _, cx| {
                    app.divider_arrow(id, 1, 0, true, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerUpLarge, _, cx| {
                    app.divider_arrow(id, 0, -1, true, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerDownLarge, _, cx| {
                    app.divider_arrow(id, 0, 1, true, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerHome, _, cx| {
                    app.divider_key(id, DividerKey::Min, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerEnd, _, cx| {
                    app.divider_key(id, DividerKey::Max, cx)
                }))
                .on_action(cx.listener(move |app, _: &DividerReset, _, cx| {
                    app.divider_key(id, DividerKey::Reset, cx)
                }))
                .child(hit);
        anchor.into_any_element()
    }

    /// While a drag runs: a full-window layer that keeps the resize cursor,
    /// suspends hover and selection underneath, and receives every move and
    /// release, wherever the pointer goes.
    pub fn render_drag_capture(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.panes.drag?;
        // The resize cursor for the whole drag; one-way at a limit (P2).
        let style = cursor(d.id, self.divider_freedom(d.id));
        self.panes.drawn.borrow_mut().capture = Some(style);
        let this = cx.entity().downgrade();
        Some(
            div()
                .id("drag-capture")
                .debug_selector(|| "drag-capture".to_owned())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .cursor(style)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |_: Bounds<Pixels>, _, window, _| {
                            let a = this.clone();
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    a.update(cx, |app, cx| app.divider_drag_move(e.position, cx))
                                        .ok();
                                }
                            });
                            let b = this.clone();
                            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture && e.button == MouseButton::Left
                                {
                                    b.update(cx, |app, cx| {
                                        app.divider_drag_move(e.position, cx);
                                        app.divider_drag_end(window, cx)
                                    })
                                    .ok();
                                }
                            });
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),
        )
    }

    /// Measures the review area each frame (for review drags and keys).
    pub fn review_area_probe(&self) -> AnyElement {
        let cell = self.panes.review_area.clone();
        canvas(
            move |bounds, _, _| cell.set(f32::from(bounds.size.height)),
            |_, _, _, _| (),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}
