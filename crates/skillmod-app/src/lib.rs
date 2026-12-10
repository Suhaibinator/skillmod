//! The Skillmod desktop app (GPUI front end over `skillmod-core`).
//!
//! Module map:
//! - [`app`]: window state, background operations, undo, watching.
//! - [`model`], [`inspector`]: pure view models built from core results
//!   (unit-tested; all user-facing copy for the Skills tab lives here).
//! - [`ui`], [`sheets_ui`]: rendering.
//! - [`layout`]: pane sizes and divider arithmetic (pure);
//!   [`divider`]: the one divider component every resizable split uses.
//! - [`sheets`]: sheet state and the core calls behind them.
//! - [`settings`]: the Settings window (its own OS window, §16);
//!   [`hooks`]: the Git hooks toggle (§16.2).
//! - [`preview`]: Preview as a teammate (§5.4.1).
//! - [`a11y`]: the accessibility contract as data: labels, states, and
//!   paced announcements (§13.4, §13.5).

pub mod a11y;
pub mod actions;
pub mod app;
pub mod assets;
pub mod banners;
pub mod divider;
pub mod format;
pub mod gitcopy;
pub mod gitstatus;
pub mod hooks;
pub mod inspector;
pub mod layout;
pub mod model;
pub mod picker;
pub mod platform;
pub mod prefs;
pub mod preview;
pub mod settings;
pub mod sheets;
pub mod sheets_ui;
pub mod theme;
pub mod ui;

pub use app::{AppOptions, SkillmodApp};
pub use assets::Assets;

/// Registers gpui-component, key bindings, and menus.
pub fn init(cx: &mut gpui::App) {
    gpui_component::init(cx);
    actions::bind_keys(cx);
    cx.set_menus(actions::menus());
    cx.on_action(|_: &actions::Quit, cx| cx.quit());
}
