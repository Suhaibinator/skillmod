//! Per-user directories.
//!
//! | Purpose | Override | macOS default | Linux default | Windows default |
//! |---|---|---|---|---|
//! | cache | `SKILLMODCACHE` | `~/Library/Caches/skillmod` | `$XDG_CACHE_HOME/skillmod` or `~/.cache/skillmod` | `%LOCALAPPDATA%\skillmod\cache` |
//! | config | `SKILLMODCONFIG` | `~/Library/Application Support/skillmod` | `$XDG_CONFIG_HOME/skillmod` or `~/.config/skillmod` | `%APPDATA%\skillmod` |
//! | state | `SKILLMODSTATE` | `~/Library/Application Support/skillmod/state` | `$XDG_STATE_HOME/skillmod` or `~/.local/state/skillmod` | `%LOCALAPPDATA%\skillmod\state` |
//!
//! The cache holds `mod/` (snapshots) and `vcs/` (Git mirrors) and may be
//! deleted at any time. Config holds the user `skill.mod`, `skill.sum` and
//! `settings.toml`. State holds link ownership records and app state and
//! must survive cache eviction.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use std::ffi::OsString;

use crate::error::{Result, StoreError};

/// Environment variable overriding the cache directory.
pub const ENV_CACHE: &str = "SKILLMODCACHE";
/// Environment variable overriding the config directory.
pub const ENV_CONFIG: &str = "SKILLMODCONFIG";
/// Environment variable overriding the state directory.
pub const ENV_STATE: &str = "SKILLMODSTATE";

/// Resolved per-user directories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDirs {
    /// The user's home directory (agents' user-level skill directories are
    /// relative to it).
    pub home: PathBuf,
    /// Cache root.
    pub cache: PathBuf,
    /// Config root.
    pub config: PathBuf,
    /// State root.
    pub state: PathBuf,
}

/// Which directories came from environment overrides (for `skillmod env`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overrides {
    /// `SKILLMODCACHE` was set.
    pub cache: bool,
    /// `SKILLMODCONFIG` was set.
    pub config: bool,
    /// `SKILLMODSTATE` was set.
    pub state: bool,
}

impl UserDirs {
    /// Resolves platform defaults, honoring the environment overrides.
    pub fn from_env() -> Result<(Self, Overrides)> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        resolve(|key| std::env::var_os(key), Platform::current(), &cwd)
    }

    /// Explicit directories (tests, embedding).
    pub fn new(home: PathBuf, cache: PathBuf, config: PathBuf, state: PathBuf) -> Self {
        UserDirs {
            home,
            cache,
            config,
            state,
        }
    }

    /// `<cache>/mod`.
    pub fn snapshot_cache(&self) -> PathBuf {
        self.cache.join("mod")
    }

    /// `<cache>/vcs`.
    pub fn vcs_cache(&self) -> PathBuf {
        self.cache.join("vcs")
    }

    /// `<config>/skill.mod`.
    pub fn user_manifest(&self) -> PathBuf {
        self.config.join("skill.mod")
    }

    /// `<config>/skill.sum`.
    pub fn user_sum(&self) -> PathBuf {
        self.config.join("skill.sum")
    }

    /// `<config>/settings.toml`.
    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.toml")
    }

    /// `<state>/projects`: link ownership records.
    pub fn ownership_dir(&self) -> PathBuf {
        self.state.join("projects")
    }

    /// `<state>/app`: desktop-app state (watched repositories, sync status).
    pub fn app_state_dir(&self) -> PathBuf {
        self.state.join("app")
    }

    /// Whether `path` is inside the config directory.
    pub fn is_config_path(&self, path: &Path) -> bool {
        path.starts_with(&self.config)
    }
}

/// The platform conventions to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    MacOs,
    Windows,
    Unix,
}

impl Platform {
    fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

/// Resolution with an injectable environment, for tests.
fn resolve(
    env: impl Fn(&str) -> Option<OsString>,
    platform: Platform,
    cwd: &Path,
) -> Result<(UserDirs, Overrides)> {
    let var = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    let absolute = |p: PathBuf| {
        if p.is_absolute() {
            crate::fsutil::clean_path(&p)
        } else {
            crate::fsutil::clean_path(&cwd.join(p))
        }
    };
    let home = match platform {
        Platform::Windows => var("USERPROFILE").or_else(|| var("HOME")),
        _ => var("HOME"),
    }
    .map(absolute)
    .ok_or(StoreError::NoDirectory {
        what: "the home directory",
    })?;
    // XDG and Windows base directories must be absolute to be honored.
    let base = |key: &str| var(key).filter(|p| p.is_absolute());

    let (default_cache, default_config, default_state) = match platform {
        Platform::MacOs => {
            let support = home
                .join("Library")
                .join("Application Support")
                .join("skillmod");
            (
                home.join("Library").join("Caches").join("skillmod"),
                support.clone(),
                support.join("state"),
            )
        }
        Platform::Windows => {
            let local = base("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
            let roaming = base("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
            (
                local.join("skillmod").join("cache"),
                roaming.join("skillmod"),
                local.join("skillmod").join("state"),
            )
        }
        Platform::Unix => (
            base("XDG_CACHE_HOME")
                .unwrap_or_else(|| home.join(".cache"))
                .join("skillmod"),
            base("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("skillmod"),
            base("XDG_STATE_HOME")
                .unwrap_or_else(|| home.join(".local").join("state"))
                .join("skillmod"),
        ),
    };
    let overrides = Overrides {
        cache: var(ENV_CACHE).is_some(),
        config: var(ENV_CONFIG).is_some(),
        state: var(ENV_STATE).is_some(),
    };
    let dirs = UserDirs {
        cache: var(ENV_CACHE).map(absolute).unwrap_or(default_cache),
        config: var(ENV_CONFIG).map(absolute).unwrap_or(default_config),
        state: var(ENV_STATE).map(absolute).unwrap_or(default_state),
        home,
    };
    Ok((dirs, overrides))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[cfg(unix)]
    #[test]
    fn macos_defaults() {
        let (dirs, overrides) = resolve(
            env(&[("HOME", "/Users/me")]),
            Platform::MacOs,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(dirs.home, PathBuf::from("/Users/me"));
        assert_eq!(
            dirs.cache,
            PathBuf::from("/Users/me/Library/Caches/skillmod")
        );
        assert_eq!(
            dirs.config,
            PathBuf::from("/Users/me/Library/Application Support/skillmod")
        );
        assert_eq!(
            dirs.state,
            PathBuf::from("/Users/me/Library/Application Support/skillmod/state")
        );
        assert_eq!(overrides, Overrides::default());
        assert_eq!(dirs.snapshot_cache(), dirs.cache.join("mod"));
        assert_eq!(dirs.vcs_cache(), dirs.cache.join("vcs"));
        assert_eq!(dirs.user_manifest(), dirs.config.join("skill.mod"));
        assert_eq!(dirs.user_sum(), dirs.config.join("skill.sum"));
        assert!(dirs.is_config_path(&dirs.settings_file()));
        // On macOS the state directory lives inside the config directory.
        assert!(dirs.ownership_dir().starts_with(&dirs.state));
    }

    #[cfg(unix)]
    #[test]
    fn linux_xdg_and_fallbacks() {
        let (dirs, _) = resolve(
            env(&[
                ("HOME", "/home/me"),
                ("XDG_CACHE_HOME", "/xdg/cache"),
                ("XDG_CONFIG_HOME", "relative-is-ignored"),
            ]),
            Platform::Unix,
            Path::new("/"),
        )
        .unwrap();
        assert_eq!(dirs.cache, PathBuf::from("/xdg/cache/skillmod"));
        assert_eq!(dirs.config, PathBuf::from("/home/me/.config/skillmod"));
        assert_eq!(dirs.state, PathBuf::from("/home/me/.local/state/skillmod"));
    }

    #[cfg(unix)]
    #[test]
    fn overrides_win_and_are_made_absolute() {
        let (dirs, overrides) = resolve(
            env(&[
                ("HOME", "/home/me"),
                (ENV_CACHE, "/tmp/c"),
                (ENV_CONFIG, "rel/config"),
                (ENV_STATE, ""),
            ]),
            Platform::Unix,
            Path::new("/work"),
        )
        .unwrap();
        assert_eq!(dirs.cache, PathBuf::from("/tmp/c"));
        assert_eq!(dirs.config, PathBuf::from("/work/rel/config"));
        assert_eq!(dirs.state, PathBuf::from("/home/me/.local/state/skillmod"));
        assert_eq!(
            overrides,
            Overrides {
                cache: true,
                config: true,
                state: false
            }
        );
    }

    #[test]
    fn missing_home_is_an_error() {
        let err = resolve(env(&[]), Platform::Unix, Path::new("/")).unwrap_err();
        assert!(matches!(err, StoreError::NoDirectory { .. }));
    }

    #[cfg(windows)]
    #[test]
    fn windows_defaults() {
        let (dirs, _) = resolve(
            env(&[
                ("USERPROFILE", r"C:\Users\me"),
                ("LOCALAPPDATA", r"C:\Users\me\AppData\Local"),
                ("APPDATA", r"C:\Users\me\AppData\Roaming"),
            ]),
            Platform::Windows,
            Path::new(r"C:\"),
        )
        .unwrap();
        assert_eq!(
            dirs.cache,
            PathBuf::from(r"C:\Users\me\AppData\Local\skillmod\cache")
        );
        assert_eq!(
            dirs.config,
            PathBuf::from(r"C:\Users\me\AppData\Roaming\skillmod")
        );
    }
}
