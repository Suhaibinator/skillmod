//! Color and type tokens (§12.2–§12.4).

use gpui::{App, Hsla, Pixels, px, rgb};
use gpui_component::{ActiveTheme, Theme, ThemeMode};

use crate::model::Tone;

/// Appearance setting (Settings → Appearance).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Appearance {
    /// Follow the system.
    #[default]
    System,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// Resolved color tokens.
#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    /// `bg.window`.
    pub bg_window: Hsla,
    /// `bg.sidebar`.
    pub bg_sidebar: Hsla,
    /// `bg.raised`.
    pub bg_raised: Hsla,
    /// `bg.hover`.
    pub bg_hover: Hsla,
    /// `bg.selected`.
    pub bg_selected: Hsla,
    /// `bg.selected-inactive`.
    pub bg_selected_inactive: Hsla,
    /// `border`.
    pub border: Hsla,
    /// `border.control`.
    pub border_control: Hsla,
    /// `text.primary`.
    pub text: Hsla,
    /// `text.secondary`.
    pub text_secondary: Hsla,
    /// `text.tertiary`.
    pub text_tertiary: Hsla,
    /// `accent`.
    pub accent: Hsla,
    /// `accent.text-on`.
    pub accent_on: Hsla,
    /// `focus`.
    pub focus: Hsla,
    /// `status.ok`.
    pub ok: Hsla,
    /// `status.ok.bg`.
    pub ok_bg: Hsla,
    /// `status.warn`.
    pub warn: Hsla,
    /// `status.warn.bg`.
    pub warn_bg: Hsla,
    /// `status.danger`.
    pub danger: Hsla,
    /// `status.danger.bg`.
    pub danger_bg: Hsla,
    /// `status.info`.
    pub info: Hsla,
    /// `status.info.bg`.
    pub info_bg: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Tokens {
    /// Light tokens.
    pub fn light() -> Self {
        Tokens {
            bg_window: c(0xFFFFFF),
            bg_sidebar: c(0xF4F4F6),
            bg_raised: c(0xFFFFFF),
            bg_hover: c(0xF0F0F3),
            bg_selected: c(0xE2ECFB),
            bg_selected_inactive: c(0xECECEF),
            border: c(0xD9D9DE),
            border_control: c(0x8A8A92),
            text: c(0x1C1C1E),
            text_secondary: c(0x5F5F66),
            text_tertiary: c(0x7A7A82),
            accent: c(0x0B5FCC),
            accent_on: c(0xFFFFFF),
            focus: c(0x0B5FCC),
            ok: c(0x1D7A3A),
            ok_bg: c(0xE6F4EA),
            warn: c(0x8F5300),
            warn_bg: c(0xFFF3DC),
            danger: c(0xC0262D),
            danger_bg: c(0xFDECEC),
            info: c(0x0B5FCC),
            info_bg: c(0xE7F0FD),
        }
    }

    /// Dark tokens.
    pub fn dark() -> Self {
        Tokens {
            bg_window: c(0x1E1E20),
            bg_sidebar: c(0x252528),
            bg_raised: c(0x2C2C30),
            bg_hover: c(0x2A2A2E),
            bg_selected: c(0x22364F),
            bg_selected_inactive: c(0x323236),
            border: c(0x3A3A3F),
            border_control: c(0x6E6E76),
            text: c(0xF2F2F5),
            text_secondary: c(0xAEAEB5),
            text_tertiary: c(0x8C8C94),
            accent: c(0x5AA2FF),
            accent_on: c(0x0B1A2E),
            focus: c(0x5AA2FF),
            ok: c(0x5CC27A),
            ok_bg: c(0x1E3325),
            warn: c(0xF2B14C),
            warn_bg: c(0x3A2E1A),
            danger: c(0xFF7A7A),
            danger_bg: c(0x3D2224),
            info: c(0x5AA2FF),
            info_bg: c(0x1D2D44),
        }
    }

    /// Tokens for the current gpui-component theme mode.
    pub fn current(cx: &App) -> Self {
        if cx.theme().is_dark() {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Foreground for a tone.
    pub fn tone(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Normal => self.text,
            Tone::Muted => self.text_secondary,
            Tone::Warn => self.warn,
            Tone::Danger => self.danger,
            Tone::Accent => self.accent,
            Tone::Info => self.info,
            Tone::Ok => self.ok,
        }
    }

    /// Tinted background for a tone (cards, banners).
    pub fn tone_bg(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Warn => self.warn_bg,
            Tone::Danger => self.danger_bg,
            Tone::Info | Tone::Accent => self.info_bg,
            Tone::Ok => self.ok_bg,
            Tone::Normal | Tone::Muted => self.bg_hover,
        }
    }
}

/// Type scale (§12.2) multiplied by the text-size setting.
#[derive(Clone, Copy, Debug)]
pub struct Type {
    /// Scale factor (0.85–1.5).
    pub scale: f32,
}

impl Type {
    /// A scaled pixel value.
    pub fn px(&self, v: f32) -> Pixels {
        px((v * self.scale).round())
    }
    /// `type.title`.
    pub fn title(&self) -> Pixels {
        self.px(20.)
    }
    /// `type.heading`.
    pub fn heading(&self) -> Pixels {
        self.px(15.)
    }
    /// `type.body`.
    pub fn body(&self) -> Pixels {
        self.px(13.)
    }
    /// `type.secondary`.
    pub fn secondary(&self) -> Pixels {
        self.px(12.)
    }
    /// `type.group`.
    pub fn group(&self) -> Pixels {
        self.px(11.)
    }
    /// Row height (compact).
    pub fn row(&self) -> Pixels {
        self.px(28.)
    }
}

/// Monospace family.
pub const MONO: &str = "Menlo";

/// Applies the appearance setting and the accent to gpui-component's theme
/// so its controls match the tokens.
pub fn apply(appearance: Appearance, window: Option<&mut gpui::Window>, cx: &mut App) {
    match appearance {
        Appearance::System => Theme::sync_system_appearance(window, cx),
        Appearance::Light => Theme::change(ThemeMode::Light, window, cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
    let tokens = Tokens::current(cx);
    let theme = Theme::global_mut(cx);
    theme.primary = tokens.accent;
    theme.primary_hover = tokens.accent.opacity(0.9);
    theme.primary_active = tokens.accent.opacity(0.8);
    theme.primary_foreground = tokens.accent_on;
    theme.ring = tokens.focus;
    theme.background = tokens.bg_window;
    theme.foreground = tokens.text;
    theme.muted_foreground = tokens.text_secondary;
    theme.border = tokens.border;
    // Checkbox and field outlines: visible against the window (3:1), so
    // unchecked boxes don't disappear on dark backgrounds.
    theme.input = tokens.text_tertiary;
    theme.popover = tokens.bg_raised;
    theme.danger = tokens.danger;
    theme.radius = px(6.);
}
