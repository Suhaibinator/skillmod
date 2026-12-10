//! `skillmod hooks install|remove`.

use std::path::PathBuf;

use serde::Serialize;

use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{CoreError, Result};
use crate::util;
use crate::workspace::Workspace;

/// The block skillmod adds to each hook.
fn hook_block() -> String {
    block_with(HOOK_BEGIN)
}

/// The block, opened by `begin` ([`HOOK_BEGIN`], or
/// [`HOOK_BEGIN_NEWLINE_ADDED`] when skillmod had to end the hook's last
/// line first).
fn block_with(begin: &str) -> String {
    format!(
        "{begin}\n\
         # Added by `skillmod hooks install`; remove with `skillmod hooks remove`.\n\
         # Keeps skill links in step with skill.mod after checkouts and merges.\n\
         if command -v skillmod >/dev/null 2>&1; then\n\
         \x20 skillmod sync || echo \"skillmod: sync failed; run 'skillmod sync' to retry\" >&2\n\
         fi\n\
         {HOOK_END}\n"
    )
}

/// Splits `text` into (before, block, after) around skillmod's block. When
/// skillmod added a newline to end the hook's last line and the block is
/// still last, the span includes that newline, so removing the span
/// restores the hook byte for byte.
fn find_block(text: &str) -> Option<(usize, usize)> {
    let (start, end, added) = find_marked_block(text)?;
    let last = text[end..].is_empty();
    if added && last && start > 0 && text.as_bytes()[start - 1] == b'\n' {
        return Some((start - 1, end));
    }
    Some((start, end))
}

/// The block's span and whether its marker says skillmod added a newline.
fn find_marked_block(text: &str) -> Option<(usize, usize, bool)> {
    let mut offset = 0;
    let mut begin = None;
    let mut added = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']).trim();
        if begin.is_none() && (trimmed == HOOK_BEGIN || trimmed == HOOK_BEGIN_NEWLINE_ADDED) {
            begin = Some(offset);
            added = trimmed == HOOK_BEGIN_NEWLINE_ADDED;
        } else if let Some(start) = begin
            && trimmed == HOOK_END
        {
            return Some((start, offset + line.len(), added));
        }
        offset += line.len();
    }
    None
}

fn hooks_dir(git: &Path, root: &Path) -> Result<std::path::PathBuf> {
    let output = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--path-format=absolute", "--git-path", "hooks"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| util::io_err(git, e))?;
    let output = if output.status.success() {
        output
    } else {
        Command::new(git)
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--git-path", "hooks"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| util::io_err(git, e))?
    };
    if !output.status.success() {
        return Err(CoreError::InvalidRequest(format!(
            "{} is not a Git work tree; hooks need one",
            root.display()
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let path = std::path::PathBuf::from(text);
    Ok(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|e| util::io_err(path, e))?;
    let mut perms = meta.permissions();
    let mode = perms.mode();
    if mode & 0o111 != 0o111 {
        perms.set_mode(mode | 0o111);
        std::fs::set_permissions(path, perms).map_err(|e| util::io_err(path, e))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

/// True if `text` holds nothing but a shebang and blank lines.
fn only_shebang(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .all(|l| l.starts_with("#!"))
}

/// Hooks skillmod manages.
pub const HOOK_NAMES: &[&str] = &["post-checkout", "post-merge"];

/// Marker lines delimiting skillmod's block inside a hook script.
pub const HOOK_BEGIN: &str = "# BEGIN skillmod";
/// See [`HOOK_BEGIN`].
pub const HOOK_END: &str = "# END skillmod";
/// [`HOOK_BEGIN`] for a hook whose last line had no newline: skillmod
/// added one before its block and removes it with the block.
pub const HOOK_BEGIN_NEWLINE_ADDED: &str = "# BEGIN skillmod (added a newline above)";

/// Install or remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HooksAction {
    /// Add `skillmod sync` to the hooks.
    Install,
    /// Remove skillmod's block from the hooks.
    Remove,
}

/// What happened to one hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookChange {
    /// Created a new hook file.
    Created,
    /// Added skillmod's block to an existing hook.
    Appended,
    /// Already as requested.
    Unchanged,
    /// Removed skillmod's block, leaving other content.
    BlockRemoved,
    /// Deleted a hook file that contained only skillmod's block.
    Deleted,
}

/// One hook.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HookState {
    /// Hook name.
    pub name: String,
    /// Hook path (honours `core.hooksPath`).
    pub path: PathBuf,
    /// Change made.
    pub change: HookChange,
}

/// Result of [`Workspace::hooks`].
#[derive(Clone, Debug, Serialize)]
pub struct HooksReport {
    /// Per hook.
    pub hooks: Vec<HookState>,
}

impl Workspace {
    /// Installs or removes `post-checkout` and `post-merge` hooks that run
    /// `skillmod sync` (failures in the hook only warn; they never block
    /// Git). Existing hooks are preserved: skillmod adds or removes only its
    /// own marked block. Requires a Git work tree.
    pub fn hooks(&self, action: HooksAction) -> Result<HooksReport> {
        let root = self.root().ok_or(CoreError::NoRepository)?.to_path_buf();
        let _guard = self.skillmod().lock_key(&root);
        let dir = hooks_dir(self.skillmod().git_program(), &root)?;
        let mut hooks = Vec::new();
        for name in HOOK_NAMES {
            let path = dir.join(name);
            let existing = match std::fs::read(&path) {
                Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| {
                    CoreError::InvalidRequest(format!(
                        "{} is not a text file; edit it by hand",
                        path.display()
                    ))
                })?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(util::io_err(&path, e)),
            };
            let change = match (action, existing) {
                (HooksAction::Install, None) => {
                    let text = format!("#!/bin/sh\n{}", hook_block());
                    util::atomic_write(&path, text.as_bytes())?;
                    make_executable(&path)?;
                    HookChange::Created
                }
                (HooksAction::Install, Some(text)) => {
                    if find_block(&text).is_some() {
                        HookChange::Unchanged
                    } else {
                        let mut new = text.clone();
                        if !new.is_empty() && !new.ends_with('\n') {
                            // Remembered in the marker, so removing the
                            // block takes this newline away again.
                            new.push('\n');
                            new.push_str(&block_with(HOOK_BEGIN_NEWLINE_ADDED));
                        } else {
                            new.push_str(&hook_block());
                        }
                        write_preserving_mode(&path, &new)?;
                        make_executable(&path)?;
                        HookChange::Appended
                    }
                }
                (HooksAction::Remove, None) => HookChange::Unchanged,
                (HooksAction::Remove, Some(text)) => match find_block(&text) {
                    None => HookChange::Unchanged,
                    Some((start, end)) => {
                        let rest = format!("{}{}", &text[..start], &text[end..]);
                        if only_shebang(&rest) {
                            std::fs::remove_file(&path).map_err(|e| util::io_err(&path, e))?;
                            HookChange::Deleted
                        } else {
                            write_preserving_mode(&path, &rest)?;
                            HookChange::BlockRemoved
                        }
                    }
                },
            };
            hooks.push(HookState {
                name: (*name).to_owned(),
                path,
                change,
            });
        }
        Ok(HooksReport { hooks })
    }
}

/// One hook as it is on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HookFile {
    /// Hook name (`post-checkout` or `post-merge`).
    pub name: String,
    /// Hook path (honours `core.hooksPath`).
    pub path: PathBuf,
    /// The file exists.
    pub exists: bool,
    /// Skillmod's marked block is in it.
    pub has_block: bool,
    /// It holds content other than skillmod's block and a shebang (a hook
    /// someone else wrote; skillmod never removes it).
    pub foreign_content: bool,
    /// Git can run it (always true on Windows, where Git ignores the bit).
    pub executable: bool,
}

/// Overall hook state for the app's toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HooksState {
    /// Every hook has skillmod's block and Git can run it.
    Installed,
    /// Some hooks have the block, or a hook with the block can't run
    /// (not executable). `hooks install` completes it.
    PartlyInstalled,
    /// No hook has skillmod's block.
    NotInstalled,
}

/// Result of [`Workspace::hooks_status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HooksStatus {
    /// Overall state.
    pub state: HooksState,
    /// True if any hook holds content skillmod didn't write. Installing
    /// adds skillmod's block after it; removing leaves it in place.
    pub foreign: bool,
    /// The hooks directory Git uses for this repository.
    pub dir: PathBuf,
    /// Per hook, in [`HOOK_NAMES`] order.
    pub hooks: Vec<HookFile>,
}

impl Workspace {
    /// Reports whether `skillmod hooks install` is in effect for this
    /// repository, without changing anything. Requires a Git work tree.
    pub fn hooks_status(&self) -> Result<HooksStatus> {
        let root = self.root().ok_or(CoreError::NoRepository)?.to_path_buf();
        let dir = hooks_dir(self.skillmod().git_program(), &root)?;
        let mut hooks = Vec::new();
        for name in HOOK_NAMES {
            let path = dir.join(name);
            let (exists, text) = match std::fs::read(&path) {
                Ok(bytes) => (true, String::from_utf8_lossy(&bytes).into_owned()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, String::new()),
                Err(e) => return Err(util::io_err(&path, e)),
            };
            let block = find_block(&text);
            let rest = match block {
                Some((start, end)) => format!("{}{}", &text[..start], &text[end..]),
                None => text.clone(),
            };
            hooks.push(HookFile {
                name: (*name).to_owned(),
                exists,
                has_block: block.is_some(),
                foreign_content: exists && !only_shebang(&rest),
                executable: exists && is_executable(&path),
                path,
            });
        }
        let complete = hooks.iter().all(|h| h.has_block && h.executable);
        let state = if complete {
            HooksState::Installed
        } else if hooks.iter().any(|h| h.has_block) {
            HooksState::PartlyInstalled
        } else {
            HooksState::NotInstalled
        };
        Ok(HooksStatus {
            state,
            foreign: hooks.iter().any(|h| h.foreign_content),
            dir,
            hooks,
        })
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Atomically replaces a hook, keeping its permissions.
fn write_preserving_mode(path: &Path, text: &str) -> Result<()> {
    let perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    util::atomic_write(path, text.as_bytes())?;
    if let Some(perms) = perms {
        std::fs::set_permissions(path, perms).map_err(|e| util::io_err(path, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_round_trip() {
        let text = format!("#!/bin/sh\necho mine\n{}echo after\n", hook_block());
        let (start, end) = find_block(&text).unwrap();
        assert_eq!(
            format!("{}{}", &text[..start], &text[end..]),
            "#!/bin/sh\necho mine\necho after\n"
        );
        assert!(only_shebang("#!/bin/sh\n\n"));
        assert!(!only_shebang("#!/bin/sh\necho hi\n"));
        assert!(hook_block().contains("  skillmod sync ||"));
    }

    #[test]
    fn a_newline_skillmod_added_goes_away_with_the_block() {
        let mine = "#!/bin/sh\necho mine";
        let text = format!("{mine}\n{}", block_with(HOOK_BEGIN_NEWLINE_ADDED));
        let (start, end) = find_block(&text).unwrap();
        assert_eq!(format!("{}{}", &text[..start], &text[end..]), mine);
        // Lines added after the block later need that newline: it stays.
        let text = format!(
            "{mine}\n{}echo after\n",
            block_with(HOOK_BEGIN_NEWLINE_ADDED)
        );
        let (start, end) = find_block(&text).unwrap();
        assert_eq!(
            format!("{}{}", &text[..start], &text[end..]),
            "#!/bin/sh\necho mine\necho after\n"
        );
    }
}
