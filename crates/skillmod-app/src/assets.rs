//! Embedded icons (Lucide, ISC license; see `assets/icons/LICENSE-LUCIDE`).
//!
//! Icon map (§12.6). Spec names map to Lucide files; substitutions where the
//! spec's name has been renamed upstream or is missing:
//!
//! | Spec name | File |
//! |---|---|
//! | `circle-help` | `circle-question-mark.svg` (renamed upstream) |
//! | `shield-question` | `shield-question-mark.svg` (renamed upstream) |
//! | `git-commit` | `git-commit-horizontal.svg` (renamed upstream) |
//! | `wifi-off`, `gauge`, `eraser`, … | same name |

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*]
    };
}

static ICONS: &[(&str, &[u8])] = icons![
    "activity",
    "arrow-right",
    "arrow-up",
    "check",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "circle-alert",
    "circle-check",
    "circle-dot",
    "circle-question-mark",
    "circle-slash",
    "circle-x",
    "circle",
    "clock",
    "command",
    "copy",
    "download",
    "ellipsis",
    "eraser",
    "external-link",
    "eye-off",
    "folder-git",
    "folder-open",
    "folder",
    "gauge",
    "git-branch",
    "git-commit-horizontal",
    "globe",
    "info",
    "keyboard",
    "link-2-off",
    "loader-circle",
    "minus",
    "panel-left",
    "panel-right",
    "pencil",
    "plus",
    "redo-2",
    "refresh-cw",
    "replace",
    "search",
    "settings",
    "shield-check",
    "shield-question-mark",
    "square-check",
    "square",
    "tag",
    "trash",
    "triangle-alert",
    "undo-2",
    "unlink",
    "user",
    "users",
    "wifi-off",
    "x",
];

/// Maps a spec icon name to its file stem.
pub fn icon_file(name: &str) -> &str {
    match name {
        "circle-help" => "circle-question-mark",
        "shield-question" => "shield-question-mark",
        "git-commit" => "git-commit-horizontal",
        other => other,
    }
}

/// Path for `svg().path(...)` / `Icon::path(...)`.
pub fn icon_path(name: &str) -> SharedString {
    format!("icons/{}.svg", icon_file(name)).into()
}

/// Serves embedded icons; also serves gpui-component's own icon paths
/// (`icons/<name>.svg`) when they are in the set.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let stem = path
            .strip_prefix("icons/")
            .and_then(|p| p.strip_suffix(".svg"))
            .unwrap_or(path);
        let stem = icon_file(stem);
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == stem)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .map(|(name, _)| SharedString::from(format!("icons/{name}.svg")))
            .filter(|p| p.starts_with(path))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_icon_exists() {
        for name in [
            "users",
            "user",
            "globe",
            "folder",
            "circle-help",
            "eye-off",
            "replace",
            "circle-slash",
            "clock",
            "circle-x",
            "shield-question",
            "copy",
            "unlink",
            "triangle-alert",
            "link-2-off",
            "pencil",
            "arrow-up",
            "wifi-off",
            "git-commit",
        ] {
            assert!(
                Assets.load(&icon_path(name)).unwrap().is_some(),
                "missing icon {name}"
            );
        }
    }
}
