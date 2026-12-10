//! Resizable panes (UX spec §4.1.1–§4.1.5): the saved layout, fitting the
//! panes to the window, and the arithmetic every divider shares (pointer
//! drags, keyboard steps, snapping, collapsing).
//!
//! Everything here is pure so it can be unit-tested without a window. Widths
//! are in logical pixels. Saved widths are kept at 100% text size and scaled
//! on display (§4.1.5 *Units*).

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

/// Default, minimum, and maximum of a pane at 100% text size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRange {
    /// Default width.
    pub default: f32,
    /// Minimum width.
    pub min: f32,
    /// Maximum width.
    pub max: f32,
}

impl PaneRange {
    /// Clamps a saved width into range; anything unusable becomes the default.
    pub fn clamp(&self, width: f32) -> f32 {
        if width.is_finite() {
            width.clamp(self.min, self.max)
        } else {
            self.default
        }
    }
}

/// Sidebar: 220 default, 180–320.
pub const SIDEBAR: PaneRange = PaneRange {
    default: 220.,
    min: 180.,
    max: 320.,
};

/// Inspector (docked and slide-over share one width): 340 default, 300–480.
pub const INSPECTOR: PaneRange = PaneRange {
    default: 340.,
    min: 300.,
    max: 480.,
};

/// The main pane's minimum width.
pub const MAIN_MIN: f32 = 480.;

/// Below this window width the inspector is a slide-over (320 + 480 + 300).
pub const SLIDE_OVER_BELOW: f32 = 1100.;

/// Dragging this far past a pane's minimum collapses it.
pub const COLLAPSE_PAST: f32 = 60.;

/// Within this distance of the default, a dragged divider snaps to it.
pub const SNAP: f32 = 6.;

/// A press becomes a drag after this much movement.
pub const DRAG_THRESHOLD: f32 = 2.;

/// Arrow key step on a focused divider.
pub const KEY_STEP: f32 = 8.;

/// `⇧` + arrow step.
pub const KEY_STEP_LARGE: f32 = 32.;

/// The review's diff pane takes this fraction of the review area by default.
pub const REVIEW_DIFF_DEFAULT: f32 = 0.6;

/// The review's file list is at least this tall (group label + 3 rows).
pub const REVIEW_LIST_MIN: f32 = 96.;

/// The review's diff pane is at least this tall.
pub const REVIEW_DIFF_MIN: f32 = 160.;

/// Width (or height) of a divider's hit area, centered on its line.
pub const HIT_AREA: f32 = 8.;

/// Hover must rest this long before the line highlights.
pub const HOVER_DELAY: Duration = Duration::from_millis(150);

/// Showing, hiding, and resetting panes animate for this long.
pub const MOTION: Duration = Duration::from_millis(120);

/// Keyboard resizing is saved after this pause.
pub const KEY_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Keyboard resizing is announced after this pause.
pub const ANNOUNCE_DELAY: Duration = Duration::from_millis(300);

/// A value column of the same-name comparison narrower than this (at 100%
/// text) makes the comparison stack (§5.8.3).
pub const COMPARISON_COLUMN_MIN: f32 = 120.;

/// The user's layout, one for the whole app (§4.1.5). Stored in the app's
/// user state (`<state>/app/ui.json`), never in a manifest or settings.toml.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedLayout {
    /// Sidebar width at 100% text size.
    pub sidebar_width: f32,
    /// The user collapsed the sidebar.
    pub sidebar_collapsed: bool,
    /// Inspector width at 100% text size (docked and slide-over).
    pub inspector_width: f32,
    /// The user hid the inspector.
    pub inspector_hidden: bool,
    /// Fraction of the review area given to the diff pane.
    pub review_diff: f32,
}

impl Default for SavedLayout {
    fn default() -> Self {
        SavedLayout {
            sidebar_width: SIDEBAR.default,
            sidebar_collapsed: false,
            inspector_width: INSPECTOR.default,
            inspector_hidden: false,
            review_diff: REVIEW_DIFF_DEFAULT,
        }
    }
}

impl SavedLayout {
    /// Clamps every value into its current range (§4.1.5: a saved value
    /// outside the range is clamped when read).
    pub fn sanitized(self) -> Self {
        let review_diff = if self.review_diff.is_finite() {
            self.review_diff.clamp(0.05, 0.95)
        } else {
            REVIEW_DIFF_DEFAULT
        };
        SavedLayout {
            sidebar_width: SIDEBAR.clamp(self.sidebar_width),
            sidebar_collapsed: self.sidebar_collapsed,
            inspector_width: INSPECTOR.clamp(self.inspector_width),
            inspector_hidden: self.inspector_hidden,
            review_diff,
        }
    }

    /// Every divider at its default, both panes shown (`Reset Layout`).
    pub fn reset() -> Self {
        Self::default()
    }
}

/// Reads a saved layout leniently: anything unreadable falls back to the
/// defaults without failing the rest of the preferences (§4.1.5).
pub fn deserialize_lenient<'de, D>(d: D) -> Result<SavedLayout, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value::<SavedLayout>(value)
        .map(SavedLayout::sanitized)
        .unwrap_or_default())
}

/// The factor pane sizes are multiplied by at a text size: the text size
/// above 100%, otherwise 1 (§4.1.2, design decision 19).
pub fn scale(text_scale: f32) -> f32 {
    if text_scale.is_finite() && text_scale > 1. {
        text_scale
    } else {
        1.
    }
}

/// Where the inspector goes at a window width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorMode {
    /// A pane beside the main pane.
    Docked,
    /// An overlay on the main pane, anchored to the window's right edge.
    SlideOver,
}

/// The inspector's mode at a window width and text size. It never depends
/// on whether the sidebar is shown (design decision 14).
pub fn inspector_mode(window: f32, text_scale: f32) -> InspectorMode {
    if window >= SLIDE_OVER_BELOW * scale(text_scale) {
        InspectorMode::Docked
    } else {
        InspectorMode::SlideOver
    }
}

/// What the fitting needs to know.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitInput {
    /// Window width.
    pub window: f32,
    /// Text size (1.0 = 100%).
    pub text_scale: f32,
    /// The sidebar's saved width if it is shown.
    pub sidebar: Option<f32>,
    /// The inspector's saved width if it is shown.
    pub inspector: Option<f32>,
}

/// Shown widths (§4.1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fitted {
    /// Sidebar (0 when collapsed).
    pub sidebar: f32,
    /// Main pane.
    pub main: f32,
    /// Inspector (0 when not shown), docked or slide-over.
    pub inspector: f32,
    /// Docked or slide-over.
    pub slide_over: bool,
}

/// Fits the panes to the window (§4.1.2). Squeezing changes only the shown
/// widths; saved widths are never touched here.
pub fn fit(input: FitInput) -> Fitted {
    let s = scale(input.text_scale);
    let w = input.window.max(0.);
    let main_min = MAIN_MIN * s;
    let mut sidebar = input.sidebar.map(|v| SIDEBAR.clamp(v) * s).unwrap_or(0.);
    let mut inspector = input
        .inspector
        .map(|v| INSPECTOR.clamp(v) * s)
        .unwrap_or(0.);
    let slide_over = inspector_mode(w, input.text_scale) == InspectorMode::SlideOver;
    let main;
    if inspector > 0. && !slide_over {
        // 1. The main pane shrinks to its minimum, 2. then the inspector.
        let room = w - sidebar - main_min;
        if inspector > room {
            inspector = (INSPECTOR.min * s).max(room);
        }
        // 4. Never needed when docked (the threshold guarantees room), but
        // kept so the order holds for any input.
        if sidebar > 0. && w - sidebar - inspector < main_min {
            sidebar = (SIDEBAR.min * s).max(w - inspector - main_min);
        }
        main = (w - sidebar - inspector).max(0.);
    } else {
        // 4. Only at larger text: the sidebar shrinks, then the main pane
        // takes the rest.
        if sidebar > 0. && w - sidebar < main_min {
            sidebar = (SIDEBAR.min * s).max(w - main_min);
        }
        main = (w - sidebar).max(0.);
        // The slide-over never covers the sidebar.
        if inspector > 0. {
            inspector = inspector.min(main);
        }
    }
    Fitted {
        sidebar,
        main,
        inspector,
        slide_over,
    }
}

/// The dividers (§4.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DividerId {
    /// Sidebar | main pane.
    Sidebar,
    /// Main pane | docked inspector.
    Inspector,
    /// The slide-over inspector's left edge.
    SlideOver,
    /// File list above | diff pane below, in a review.
    Review,
}

impl DividerId {
    /// True for the review divider, which moves up and down.
    pub fn is_horizontal(self) -> bool {
        self == DividerId::Review
    }

    /// Sign of a pointer or arrow movement (right/down positive) on the
    /// size of the pane this divider sizes.
    pub fn sign(self) -> f32 {
        match self {
            DividerId::Sidebar | DividerId::Review => 1.,
            DividerId::Inspector | DividerId::SlideOver => -1.,
        }
    }

    /// Accessible label (§4.1.4).
    pub fn label(self) -> &'static str {
        match self {
            DividerId::Sidebar => "Resize sidebar",
            DividerId::Inspector | DividerId::SlideOver => "Resize inspector",
            DividerId::Review => "Resize file list and diff",
        }
    }

    /// Element id / debug selector stem.
    pub fn key(self) -> &'static str {
        match self {
            DividerId::Sidebar => "divider-sidebar",
            DividerId::Inspector => "divider-inspector",
            DividerId::SlideOver => "divider-slide-over",
            DividerId::Review => "divider-review",
        }
    }
}

/// Limits of one divider right now, in shown pixels of the pane it sizes
/// (the file list for the review divider).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Minimum.
    pub min: f32,
    /// Maximum (already reduced by what the window allows).
    pub max: f32,
    /// Default.
    pub default: f32,
    /// Dragging far past the minimum collapses the pane.
    pub collapsible: bool,
}

/// Sidebar limits: its range, and it stops when the main pane and a docked
/// inspector are both at their minimums (§4.1.2).
pub fn sidebar_limits(window: f32, text_scale: f32, docked_inspector: bool) -> Limits {
    let s = scale(text_scale);
    let min = SIDEBAR.min * s;
    let others = MAIN_MIN * s
        + if docked_inspector {
            INSPECTOR.min * s
        } else {
            0.
        };
    Limits {
        min,
        max: (SIDEBAR.max * s).min(window - others).max(min),
        default: SIDEBAR.default * s,
        collapsible: true,
    }
}

/// Inspector limits: its range; docked, it stops when the main pane is at its
/// minimum (it never pushes the sidebar); as a slide-over it is never wider
/// than the main pane.
pub fn inspector_limits(window: f32, text_scale: f32, sidebar_shown: f32) -> Limits {
    let s = scale(text_scale);
    let min = INSPECTOR.min * s;
    let room = match inspector_mode(window, text_scale) {
        InspectorMode::Docked => window - sidebar_shown - MAIN_MIN * s,
        InspectorMode::SlideOver => window - sidebar_shown,
    };
    Limits {
        min,
        max: (INSPECTOR.max * s).min(room).max(min),
        default: INSPECTOR.default * s,
        collapsible: true,
    }
}

/// Review limits for a review area of `area` pixels: the file list is at
/// least 96 and leaves the diff pane at least 160.
pub fn review_limits(area: f32, text_scale: f32) -> Limits {
    let s = scale(text_scale);
    let min = REVIEW_LIST_MIN * s;
    Limits {
        min,
        max: (area - REVIEW_DIFF_MIN * s).max(min),
        default: area - area * REVIEW_DIFF_DEFAULT,
        collapsible: false,
    }
}

/// Heights of the review's file list and diff pane for an area (§8.3). When
/// the area is shorter than both minimums, the diff pane keeps its minimum,
/// the list shrinks to its own, and the sum exceeds the area (the sheet body
/// scrolls).
pub fn review_split(area: f32, text_scale: f32, diff_fraction: f32) -> (f32, f32) {
    let s = scale(text_scale);
    let list_min = REVIEW_LIST_MIN * s;
    let diff_min = REVIEW_DIFF_MIN * s;
    if area < list_min + diff_min {
        return (list_min, diff_min);
    }
    let diff = (area * diff_fraction).clamp(diff_min, area - list_min);
    (area - diff, diff)
}

/// The result of moving a divider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// The new size of the pane the divider sizes.
    pub size: f32,
    /// The pane collapsed (dragged more than 60 px past its minimum).
    pub collapsed: bool,
}

/// A pointer drag: the pane started at `start` and the pointer has moved
/// `delta` (already signed for this divider). The divider keeps the offset
/// where it was grabbed, stops at the limits, snaps to the default within
/// 6 px, and collapses more than 60 px past the minimum (§4.1.3).
pub fn drag_to(limits: Limits, start: f32, delta: f32) -> Step {
    let raw = start + delta;
    if limits.collapsible && raw < limits.min - COLLAPSE_PAST {
        return Step {
            size: limits.min,
            collapsed: true,
        };
    }
    let mut size = raw.clamp(limits.min, limits.max);
    if (size - limits.default).abs() <= SNAP
        && limits.default >= limits.min
        && limits.default <= limits.max
    {
        size = limits.default;
    }
    Step {
        size,
        collapsed: false,
    }
}

/// A key on a focused divider (§4.1.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DividerKey {
    /// Arrow toward a smaller pane (8 px).
    Smaller,
    /// Arrow toward a larger pane (8 px).
    Larger,
    /// `⇧` + arrow toward a smaller pane (32 px).
    SmallerLarge,
    /// `⇧` + arrow toward a larger pane (32 px).
    LargerLarge,
    /// `Home`: the pane at its minimum.
    Min,
    /// `End`: the pane at its maximum.
    Max,
    /// `Enter`: the default.
    Reset,
}

/// A keyboard step. Arrow keys stop at the minimum and never collapse.
pub fn key_to(limits: Limits, current: f32, key: DividerKey) -> f32 {
    let size = match key {
        DividerKey::Smaller => current - KEY_STEP,
        DividerKey::Larger => current + KEY_STEP,
        DividerKey::SmallerLarge => current - KEY_STEP_LARGE,
        DividerKey::LargerLarge => current + KEY_STEP_LARGE,
        DividerKey::Min => limits.min,
        DividerKey::Max => limits.max,
        DividerKey::Reset => limits.default,
    };
    size.clamp(limits.min, limits.max)
}

/// Which way a divider at `size` can still move, for the one-way cursor
/// (P2). A collapsible pane at its minimum can still be dragged smaller (to
/// collapse it), so only its maximum is one-way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freedom {
    /// Both ways.
    Both,
    /// Only toward a larger pane.
    GrowOnly,
    /// Only toward a smaller pane.
    ShrinkOnly,
}

/// See [`Freedom`].
pub fn freedom(limits: Limits, size: f32) -> Freedom {
    if limits.max - limits.min < 0.5 {
        return Freedom::Both;
    }
    if size >= limits.max - 0.5 {
        Freedom::ShrinkOnly
    } else if size <= limits.min + 0.5 && !limits.collapsible {
        Freedom::GrowOnly
    } else {
        Freedom::Both
    }
}

/// Accessible value of a divider (§4.1.4), in 100%-text-size units, for
/// the saved width.
pub fn a11y_value(id: DividerId, layout: &SavedLayout) -> String {
    a11y_value_at(id, layout, None)
}

/// Accessible value of a divider for the width shown now (`shown`, in
/// 100%-text-size units; `None` uses the saved width). A pane squeezed by
/// the window is announced at the width the user sees.
pub fn a11y_value_at(id: DividerId, layout: &SavedLayout, shown: Option<f32>) -> String {
    match id {
        DividerId::Sidebar => format!(
            "Sidebar width {:.0} pixels, from {:.0} to {:.0}",
            shown.unwrap_or(layout.sidebar_width),
            SIDEBAR.min,
            SIDEBAR.max
        ),
        DividerId::Inspector | DividerId::SlideOver => format!(
            "Inspector width {:.0} pixels, from {:.0} to {:.0}",
            shown.unwrap_or(layout.inspector_width),
            INSPECTOR.min,
            INSPECTOR.max
        ),
        DividerId::Review => format!(
            "File list {:.0} percent",
            ((1. - layout.review_diff) * 100.).round()
        ),
    }
}

/// Whether the same-name comparison stacks at an inspector width (§5.8.3):
/// when each value column would be narrower than 120 px (scaled with text).
/// `label` is the label column's width and `chrome` the inspector's
/// horizontal padding plus the gaps between the columns.
pub fn comparison_stacks(inspector: f32, label: f32, chrome: f32, text_scale: f32) -> bool {
    let column = (inspector - label - chrome) / 2.;
    column < COMPARISON_COLUMN_MIN * scale(text_scale)
}

/// The minimum window size (never scaled with text).
pub const WINDOW_MIN: (f32, f32) = (900., 560.);

/// A saved window frame `[x, y, width, height]` fitted to a screen's frame:
/// no larger than the screen, no smaller than the minimum, and entirely on
/// it (§4.1.5).
pub fn clamp_window(saved: [f32; 4], screen: [f32; 4]) -> [f32; 4] {
    let [sx, sy, sw, sh] = screen;
    let [x, y, w, h] = saved.map(|v| if v.is_finite() { v } else { 0. });
    let w = w.max(WINDOW_MIN.0).min(sw.max(WINDOW_MIN.0));
    let h = h.max(WINDOW_MIN.1).min(sh.max(WINDOW_MIN.1));
    let x = x.min(sx + sw - w).max(sx);
    let y = y.min(sy + sh - h).max(sy);
    [x, y, w, h]
}

/// Ease-out over [`MOTION`] (`t` in 0..=1).
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t) * (1. - t) * (1. - t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit1(window: f32, sidebar: Option<f32>, inspector: Option<f32>) -> Fitted {
        fit(FitInput {
            window,
            text_scale: 1.,
            sidebar,
            inspector,
        })
    }

    #[test]
    fn every_saved_combination_fits_at_every_window_width() {
        // Checklist 74.
        for window in [900., 1099., 1100., 1280., 1920.] {
            for sidebar in [None, Some(180.), Some(320.)] {
                for inspector in [None, Some(300.), Some(480.)] {
                    let f = fit1(window, sidebar, inspector);
                    assert!(f.main >= 480., "{window} {sidebar:?} {inspector:?}: {f:?}");
                    assert_eq!(f.sidebar, sidebar.unwrap_or(0.), "{window}: {f:?}");
                    let docked = if f.slide_over { 0. } else { f.inspector };
                    assert!((f.sidebar + f.main + docked - window).abs() < 0.01, "{f:?}");
                    if f.slide_over && f.inspector > 0. {
                        assert!(f.inspector <= f.main);
                    }
                }
            }
        }
    }

    #[test]
    fn squeeze_order_main_then_inspector_then_slide_over() {
        // Checklist 75.
        let f = fit1(1280., Some(220.), Some(480.));
        assert_eq!((f.sidebar, f.main, f.inspector), (220., 580., 480.));
        let f = fit1(1180., Some(220.), Some(480.));
        assert_eq!((f.main, f.inspector), (480., 480.));
        let f = fit1(1100., Some(320.), Some(480.));
        assert_eq!((f.sidebar, f.main, f.inspector), (320., 480., 300.));
        assert!(!f.slide_over);
        let f = fit1(1099., Some(320.), Some(480.));
        assert!(f.slide_over);
        assert_eq!((f.sidebar, f.main, f.inspector), (320., 779., 480.));
        // Wider again: the saved widths come back exactly.
        let f = fit1(1920., Some(320.), Some(480.));
        assert_eq!((f.sidebar, f.inspector), (320., 480.));
    }

    #[test]
    fn threshold_ignores_the_sidebar() {
        assert!(fit1(1099., None, Some(340.)).slide_over);
        assert!(!fit1(1100., None, Some(340.)).slide_over);
    }

    #[test]
    fn larger_text_scales_ranges_and_threshold() {
        // Checklist 85.
        let f = fit(FitInput {
            window: 900.,
            text_scale: 1.5,
            sidebar: Some(220.),
            inspector: Some(340.),
        });
        assert_eq!(f.sidebar, 270.);
        assert_eq!(f.main, 630.);
        assert!(f.slide_over);
        assert_eq!(inspector_mode(1649., 1.5), InspectorMode::SlideOver);
        assert_eq!(inspector_mode(1650., 1.5), InspectorMode::Docked);
        // Below 100% uses the 100% values.
        assert_eq!(scale(0.85), 1.);
        let f = fit(FitInput {
            window: 1280.,
            text_scale: 0.85,
            sidebar: Some(220.),
            inspector: Some(340.),
        });
        assert_eq!((f.sidebar, f.inspector), (220., 340.));
        let l = sidebar_limits(1920., 1.5, true);
        assert_eq!((l.min, l.max), (270., 480.));
        let l = inspector_limits(2400., 1.5, 330.);
        assert_eq!((l.min, l.max), (450., 720.));
    }

    #[test]
    fn drags_stop_snap_and_collapse() {
        // Checklist 73, 77.
        let l = sidebar_limits(1280., 1., true);
        assert_eq!(drag_to(l, 220., 500.).size, 320.);
        assert_eq!(drag_to(l, 220., -30.).size, 190.);
        assert_eq!(drag_to(l, 220., -50.).size, 180.);
        assert_eq!(drag_to(l, 220., -99.).size, 180.);
        assert!(!drag_to(l, 220., -100.).collapsed);
        assert!(drag_to(l, 220., -101.).collapsed);
        assert_eq!(drag_to(l, 250., -25.).size, 220.); // snap
        assert_eq!(drag_to(l, 250., -36.).size, 220.); // within 6
        assert_eq!(drag_to(l, 250., -37.).size, 213.);
        let l = inspector_limits(1280., 1., 220.);
        assert_eq!((l.min, l.max), (300., 480.));
        assert!(drag_to(l, 340., -101.).collapsed);
        assert!(!drag_to(l, 340., -100.).collapsed);
    }

    #[test]
    fn inspector_never_pushes_the_sidebar() {
        // Checklist 76: main at 480 → the inspector can't grow.
        let l = inspector_limits(1100., 1., 320.);
        assert_eq!(l.max, 300.);
        // The sidebar can grow, narrowing a docked inspector to 300.
        let l = sidebar_limits(1100., 1., true);
        assert_eq!(l.max, 320.);
        let f = fit1(1100., Some(320.), Some(340.));
        assert_eq!((f.main, f.inspector), (480., 300.));
    }

    #[test]
    fn slide_over_is_never_wider_than_the_main_pane() {
        // At 900 with a 320 sidebar the main pane is 580: 480 fits.
        let l = inspector_limits(900., 1., 320.);
        assert_eq!(l.max, 480.);
        let f = fit(FitInput {
            window: 900.,
            text_scale: 1.5,
            sidebar: Some(320.),
            inspector: Some(480.),
        });
        assert!(f.inspector <= f.main);
    }

    #[test]
    fn keys_step_and_never_collapse() {
        // Checklist 80.
        let l = sidebar_limits(1280., 1., true);
        assert_eq!(key_to(l, 220., DividerKey::Larger), 228.);
        assert_eq!(key_to(l, 220., DividerKey::LargerLarge), 252.);
        assert_eq!(key_to(l, 184., DividerKey::Smaller), 180.);
        assert_eq!(key_to(l, 180., DividerKey::SmallerLarge), 180.);
        assert_eq!(key_to(l, 250., DividerKey::Min), 180.);
        assert_eq!(key_to(l, 250., DividerKey::Max), 320.);
        assert_eq!(key_to(l, 250., DividerKey::Reset), 220.);
    }

    #[test]
    fn review_split_keeps_proportion_and_minimums() {
        // Checklist 86.
        assert_eq!(review_split(500., 1., 0.6), (200., 300.));
        assert_eq!(review_split(1000., 1., 0.6), (400., 600.));
        assert_eq!(review_split(300., 1., 0.9), (96., 204.));
        assert_eq!(review_split(200., 1., 0.6), (96., 160.));
        let l = review_limits(500., 1.);
        assert_eq!((l.min, l.max, l.default), (96., 340., 200.));
        assert!(!drag_to(l, 200., -500.).collapsed);
    }

    #[test]
    fn saved_layout_is_clamped_and_lenient() {
        // Checklist 83.
        let l = SavedLayout {
            sidebar_width: 999.,
            sidebar_collapsed: false,
            inspector_width: 10.,
            inspector_hidden: true,
            review_diff: f32::NAN,
        }
        .sanitized();
        assert_eq!(l.sidebar_width, 320.);
        assert_eq!(l.inspector_width, 300.);
        assert_eq!(l.review_diff, REVIEW_DIFF_DEFAULT);
        #[derive(Deserialize)]
        struct W {
            #[serde(deserialize_with = "deserialize_lenient")]
            layout: SavedLayout,
        }
        let w: W = serde_json::from_str(r#"{"layout": "garbage"}"#).unwrap();
        assert_eq!(w.layout, SavedLayout::default());
        let w: W = serde_json::from_str(r#"{"layout": {"sidebar_width": 100}}"#).unwrap();
        assert_eq!(w.layout.sidebar_width, 180.);
        assert_eq!(w.layout.inspector_width, 340.);
    }

    #[test]
    fn a11y_values_read_in_plain_words() {
        let l = SavedLayout::default();
        assert_eq!(
            a11y_value(DividerId::Sidebar, &l),
            "Sidebar width 220 pixels, from 180 to 320"
        );
        assert_eq!(a11y_value(DividerId::Review, &l), "File list 40 percent");
        // A squeezed inspector reads at its shown width.
        let l = SavedLayout {
            inspector_width: 480.,
            ..SavedLayout::default()
        };
        assert_eq!(
            a11y_value_at(DividerId::Inspector, &l, Some(350.)),
            "Inspector width 350 pixels, from 300 to 480"
        );
    }

    #[test]
    fn one_way_freedom_at_limits() {
        let l = sidebar_limits(1280., 1., true);
        assert_eq!(freedom(l, 320.), Freedom::ShrinkOnly);
        assert_eq!(freedom(l, 180.), Freedom::Both);
        let r = review_limits(500., 1.);
        assert_eq!(freedom(r, 96.), Freedom::GrowOnly);
    }

    #[test]
    fn window_frame_is_clamped_to_the_screen() {
        let laptop = [0., 0., 1440., 900.];
        // Saved on a big display: fits the laptop.
        assert_eq!(
            clamp_window([2000., 100., 2400., 1300.], laptop),
            [0., 0., 1440., 900.]
        );
        // Partly off screen: moved on.
        assert_eq!(
            clamp_window([1000., 700., 1280., 800.], laptop),
            [160., 100., 1280., 800.]
        );
        // Too small or garbage: the minimum.
        assert_eq!(
            clamp_window([10., 10., 100., f32::NAN], laptop),
            [10., 10., 900., 560.]
        );
    }

    #[test]
    fn comparison_stacks_when_columns_are_narrow() {
        // Checklist 87 (label 76, padding 2×16 + gaps 2×8 at 100%).
        assert!(!comparison_stacks(480., 76., 48., 1.));
        assert!(comparison_stacks(300., 76., 48., 1.));
        // 300 saved at 150% is shown at 450 with everything scaled by 1.5.
        assert!(comparison_stacks(450., 114., 72., 1.5));
    }
}
