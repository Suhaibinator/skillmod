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
    /// Already had skillmod's block; made it executable again so Git runs it.
    MadeExecutable,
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
        // Plan every hook before changing any, so a hook skillmod refuses to
        // edit leaves the others untouched too.
        let mut plans = Vec::new();
        for name in HOOK_NAMES {
            let path = dir.join(name);
            let plan = plan_hook(action, &path)?;
            plans.push((name, path, plan));
        }
        let mut hooks = Vec::new();
        for (name, path, plan) in plans {
            let change = match plan {
                Plan::Unchanged => HookChange::Unchanged,
                Plan::MakeExecutable => {
                    make_executable(&path)?;
                    HookChange::MadeExecutable
                }
                Plan::Create(text) => {
                    util::atomic_write(&path, text.as_bytes())?;
                    make_executable(&path)?;
                    HookChange::Created
                }
                Plan::Append(text) => {
                    write_preserving_mode(&path, &text)?;
                    make_executable(&path)?;
                    HookChange::Appended
                }
                Plan::RemoveBlock { target, text } => {
                    write_preserving_mode(&target, &text)?;
                    HookChange::BlockRemoved
                }
                Plan::Delete => {
                    std::fs::remove_file(&path).map_err(|e| util::io_err(&path, e))?;
                    HookChange::Deleted
                }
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

/// What [`Workspace::hooks`] will do to one hook.
enum Plan {
    Unchanged,
    MakeExecutable,
    Create(String),
    Append(String),
    /// Write `text` (the hook without skillmod's block) to `target`: the
    /// hook itself, or the file a symlinked hook points at.
    RemoveBlock {
        target: PathBuf,
        text: String,
    },
    Delete,
}

fn plan_hook(action: HooksAction, path: &Path) -> Result<Plan> {
    let linked = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let existing = match std::fs::read(path) {
        Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| {
            CoreError::InvalidRequest(format!(
                "{} is not a text file; edit it by hand",
                path.display()
            ))
        })?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(util::io_err(path, e)),
    };
    Ok(match (action, existing) {
        (HooksAction::Install, Some(text)) if find_block(&text).is_some() => {
            if is_executable(path) {
                Plan::Unchanged
            } else {
                Plan::MakeExecutable
            }
        }
        (HooksAction::Install, _) if linked => {
            // Writing would either replace the link with a copy (cutting it
            // off from the script it points at) or edit a file outside the
            // hooks folder, often a tracked script teammates share.
            let target = std::fs::read_link(path).unwrap_or_default();
            return Err(CoreError::InvalidRequest(format!(
                "{} is a link to {}; skillmod won't edit a hook outside the hooks folder. \
                 Add `skillmod sync` to that script yourself",
                path.display(),
                target.display()
            )));
        }
        (HooksAction::Install, None) => Plan::Create(format!("#!/bin/sh\n{}", hook_block())),
        (HooksAction::Install, Some(text)) => {
            if let Some(interpreter) = foreign_interpreter(&text) {
                return Err(CoreError::InvalidRequest(format!(
                    "{} runs with {interpreter}, not a POSIX shell, so skillmod can't add its \
                     shell lines to it. Add `skillmod sync` to it yourself",
                    path.display()
                )));
            }
            Plan::Append(with_block(&text))
        }
        (HooksAction::Remove, None) => Plan::Unchanged,
        (HooksAction::Remove, Some(text)) => match find_block(&text) {
            None => Plan::Unchanged,
            Some((start, end)) => {
                let rest = format!("{}{}", &text[..start], &text[end..]);
                if linked {
                    // Edit the script the link points at; the link stays.
                    let target = std::fs::canonicalize(path).map_err(|e| util::io_err(path, e))?;
                    Plan::RemoveBlock { target, text: rest }
                } else if only_shebang(&rest) {
                    Plan::Delete
                } else {
                    Plan::RemoveBlock {
                        target: path.to_path_buf(),
                        text: rest,
                    }
                }
            }
        },
    })
}

/// `text` with skillmod's block added: at the end, or just before a final
/// line that ends the script (`exec cmd ...` or `exit`), which would
/// otherwise keep the block from ever running.
fn with_block(text: &str) -> String {
    if let Some(at) = final_exit(text) {
        return format!("{}{}{}", &text[..at], hook_block(), &text[at..]);
    }
    let mut new = text.to_owned();
    if !new.is_empty() && !new.ends_with('\n') {
        // Remembered in the marker, so removing the block takes this
        // newline away again.
        new.push('\n');
        new.push_str(&block_with(HOOK_BEGIN_NEWLINE_ADDED));
    } else {
        new.push_str(&hook_block());
    }
    new
}

/// Byte offset of the hook's last command line if it ends the script.
fn final_exit(text: &str) -> Option<usize> {
    let mut offset = 0;
    let mut last = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            last = Some((offset, trimmed));
        }
        offset += line.len();
    }
    let (at, line) = last?;
    ends_script(line).then_some(at)
}

/// True for `exit [n]` and for `exec` running a command (not `exec` that
/// only redirects, such as `exec 2>&1`, which the shell survives).
fn ends_script(line: &str) -> bool {
    let mut words = line.split_whitespace();
    match words.next() {
        Some(w) if w == "exit" || w.starts_with("exit;") => true,
        Some("exec") => {
            while let Some(word) = words.next() {
                let op = word.trim_start_matches(|c: char| c.is_ascii_digit());
                if !(op.starts_with('<') || op.starts_with('>')) {
                    return true;
                }
                // `3> file`: the operator's operand is the next word.
                if op.trim_end_matches(['<', '>', '&', '|', '-']).is_empty() {
                    words.next();
                }
            }
            false
        }
        _ => false,
    }
}

/// Shells that run skillmod's block (POSIX `sh` syntax).
const SHELLS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "pdksh", "oksh", "ash", "yash", "posh",
];

/// The interpreter a hook's shebang names, when it isn't a POSIX shell
/// (Python, Node, Perl, ...). A hook without a shebang runs with `sh`.
fn foreign_interpreter(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let mut words = first.strip_prefix("#!")?.split_whitespace();
    let base = |w: &str| {
        let name = w.rsplit(['/', '\\']).next().unwrap_or(w);
        let lower = name.to_ascii_lowercase();
        match lower.strip_suffix(".exe") {
            Some(stem) => stem.to_owned(),
            None => lower,
        }
    };
    let mut name = base(words.next()?);
    if name == "env" {
        // `env [-S] [VAR=value]... program`
        name = base(words.find(|w| !w.starts_with('-') && !w.contains('='))?);
    }
    if name == "busybox" {
        name = base(words.next()?);
    }
    (!SHELLS.contains(&name.as_str())).then_some(name)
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
    /// adds skillmod's block after it (before a final `exec`/`exit`);
    /// removing leaves it in place.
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
    fn only_lines_that_end_the_script_move_the_block() {
        for line in [
            "exit",
            "exit 0",
            "exit; # done",
            "exec git lfs post-merge \"$@\"",
            "exec 3> log cmd",
            "exec >&2 cmd",
        ] {
            assert!(ends_script(line), "{line}");
        }
        for line in [
            "exec",
            "exec 2>&1",
            "exec 3> log",
            "exec >/dev/null 2>&1",
            "exiting",
            "fi",
        ] {
            assert!(!ends_script(line), "{line}");
        }
        let text = "#!/bin/sh\nexec foo\n# trailing comment\n\n";
        assert_eq!(final_exit(text), Some("#!/bin/sh\n".len()));
        assert_eq!(final_exit("#!/bin/sh\nexec foo\necho after\n"), None);
    }

    #[test]
    fn shebangs_name_the_interpreter() {
        for shell in [
            "#!/bin/sh",
            "#! /bin/bash -e",
            "#!/usr/bin/env zsh",
            "#!/usr/bin/env -S bash -eu",
            "#!/bin/busybox sh",
            "#!C:/Git/bin/bash.exe",
            "echo no shebang",
            "",
        ] {
            assert_eq!(foreign_interpreter(shell), None, "{shell}");
        }
        assert_eq!(
            foreign_interpreter("#!/usr/bin/env python3\nprint()\n").as_deref(),
            Some("python3")
        );
        assert_eq!(
            foreign_interpreter("#!/usr/bin/node").as_deref(),
            Some("node")
        );
        assert_eq!(foreign_interpreter("#!/bin/fish").as_deref(), Some("fish"));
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
