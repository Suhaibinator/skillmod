//! The Git hooks toggle (spec §16.2, F22): `Sync after git checkout and git
//! pull`, per repository, in Settings → Repositories, the Repository menu,
//! and the command palette.
//!
//! The toggle runs core's `hooks install` / `hooks remove` for one
//! repository. It applies at once, has no confirmation, and isn't on the
//! `⌘Z` stack: toggling again reverses it. Core adds or removes only its own
//! marked block, so a hook someone else wrote is never replaced or deleted.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gpui::{AppContext, Context};
use skillmod_core::ops::hooks::{HooksAction, HooksState, HooksStatus};

use crate::a11y::{self, AnnounceKind, CheckState};
use crate::app::SkillmodApp;
use crate::format;
use crate::model::Tone;
use crate::sheets::Sheet;

/// What the app knows about one repository's hooks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HooksInfo {
    /// Core's status.
    pub status: HooksStatus,
    /// Git runs hooks from a folder set by `core.hooksPath`, not the
    /// repository's own `.git/hooks`.
    pub custom_dir: bool,
    /// The repository has linked worktrees.
    pub worktrees: bool,
    /// A `skillmod` command was found on `PATH` (best effort).
    pub on_path: bool,
}

/// A change in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HooksBusy {
    /// Installing.
    Installing,
    /// Removing.
    Removing,
}

/// One repository's toggle state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HooksRow {
    /// Status (`None` until read; `Err` if it couldn't be read).
    pub info: Option<Result<HooksInfo, String>>,
    /// A change is running.
    pub busy: Option<HooksBusy>,
    /// The last change failed: (install?, reason).
    pub error: Option<(bool, String)>,
    /// Installing into the `core.hooksPath` folder failed, so Skillmod can't
    /// install there.
    pub cant_install: bool,
}

impl HooksRow {
    /// Skillmod's lines are in every hook (the checkbox is checked).
    pub fn installed(&self) -> bool {
        matches!(&self.info, Some(Ok(i)) if i.status.state == HooksState::Installed)
    }

    /// Skillmod's lines are in at least one hook.
    pub fn any_installed(&self) -> bool {
        matches!(&self.info, Some(Ok(i)) if i.status.state != HooksState::NotInstalled)
    }
}

/// What the toggle shows (pure; §16.2's state table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HooksView {
    /// Checkbox state.
    pub check: CheckState,
    /// The checkbox can be used.
    pub enabled: bool,
    /// A spinner shows next to it.
    pub spinner: bool,
    /// Secondary lines, in order.
    pub lines: Vec<(Tone, String)>,
    /// `Repair` shows.
    pub repair: bool,
    /// `Try Again` shows; it installs (`true`) or removes.
    pub retry: Option<bool>,
    /// Accessible label (§13.5).
    pub label: String,
}

/// The off line.
pub const OFF_LINE: &str = "Runs skillmod sync after you switch branches or pull, even when Skillmod isn't open. Only on this computer.";

/// How the hooks folder is named in copy: relative to the repository when
/// inside it (`.git/hooks`), else with `~`.
pub fn hooks_dir_display(dir: &Path, root: &Path, home: &Path) -> String {
    match dir.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
        _ => format::path_display(dir, Some(home)),
    }
}

/// The toggle's view for a repository.
pub fn hooks_view(
    repo: &str,
    root: &Path,
    home: &Path,
    row: &HooksRow,
    missing: bool,
) -> HooksView {
    let mut v = HooksView {
        check: CheckState::Unchecked,
        enabled: true,
        spinner: false,
        lines: Vec::new(),
        repair: false,
        retry: None,
        label: a11y::hooks_checkbox(repo),
    };
    if missing {
        v.enabled = false;
        v.lines.push((
            Tone::Muted,
            format!("Can't find {}.", format::path_display(root, Some(home))),
        ));
        return v;
    }
    let info = match &row.info {
        Some(Ok(info)) => Some(info),
        Some(Err(e)) => {
            v.lines
                .push((Tone::Danger, format!("Couldn't read the Git hooks: {e}")));
            v.retry = Some(true);
            return v;
        }
        None => None,
    };
    if let Some(info) = info {
        v.check = match info.status.state {
            HooksState::Installed => CheckState::Checked,
            HooksState::PartlyInstalled => CheckState::Mixed,
            HooksState::NotInstalled => CheckState::Unchecked,
        };
    }
    if let Some(busy) = row.busy {
        v.enabled = false;
        v.spinner = true;
        v.lines.push((
            Tone::Muted,
            match busy {
                HooksBusy::Installing => "Installing hooks…".to_owned(),
                HooksBusy::Removing => "Removing hooks…".to_owned(),
            },
        ));
        return v;
    }
    let Some(info) = info else {
        v.enabled = false;
        v.lines
            .push((Tone::Muted, "Checking the Git hooks…".to_owned()));
        return v;
    };
    let dir = hooks_dir_display(&info.status.dir, root, home);
    let installed_line = format!(
        "Installed in {dir}: post-checkout, post-merge. Only on this computer; teammates turn this on themselves."
    );
    match info.status.state {
        HooksState::Installed => {
            let foreign: Vec<&str> = info
                .status
                .hooks
                .iter()
                .filter(|h| h.foreign_content)
                .map(|h| h.name.as_str())
                .collect();
            if !foreign.is_empty() {
                v.lines.push((
                    Tone::Muted,
                    format!(
                        "Added to your existing {} {}. Your own lines are kept.",
                        foreign.join(" and "),
                        if foreign.len() == 1 { "hook" } else { "hooks" }
                    ),
                ));
            }
            v.lines.push((Tone::Muted, installed_line));
        }
        HooksState::PartlyInstalled => {
            let complete: Vec<&str> = info
                .status
                .hooks
                .iter()
                .filter(|h| h.has_block && h.executable)
                .map(|h| h.name.as_str())
                .collect();
            v.lines.push((
                Tone::Warn,
                match complete.as_slice() {
                    [one] => format!("Only {one} has Skillmod's lines."),
                    _ => "Skillmod's lines are there, but Git can't run them.".to_owned(),
                },
            ));
            v.repair = true;
        }
        HooksState::NotInstalled => {
            if info.custom_dir && (row.cant_install || !info.status.dir.is_dir()) {
                let path = format::path_display(&info.status.dir, Some(home));
                v.lines.push((
                    Tone::Warn,
                    format!(
                        "Git in this repository runs hooks from {path} (core.hooksPath), so hooks in .git/hooks won't run. Add \"skillmod sync\" to the hooks in {path} yourself."
                    ),
                ));
            } else {
                v.lines.push((Tone::Muted, OFF_LINE.to_owned()));
            }
        }
    }
    if info.worktrees {
        v.lines.push((
            Tone::Muted,
            "Applies to every worktree of this repository.".to_owned(),
        ));
    }
    if !info.on_path {
        v.lines.push((
            Tone::Warn,
            "The hooks run the skillmod command, and Skillmod couldn't find it on your PATH. Until it's installed there, the hooks do nothing.".to_owned(),
        ));
    }
    if let Some((install, reason)) = &row.error {
        v.lines.push((
            Tone::Danger,
            format!("Couldn't change the Git hooks: {reason}"),
        ));
        v.retry = Some(*install);
    }
    v
}

/// Toast after the toggle from the menu or the palette (§16.2).
pub fn toast_text(repo: &str, installed: bool) -> String {
    if installed {
        format!("{repo} now syncs after git checkout and git pull, on this computer.")
    } else {
        format!("Removed Skillmod's Git hooks from {repo}.")
    }
}

/// Repository menu and palette title for the current repository. With
/// only part of the hooks in place, the main action completes them
/// (§16.2's Repair).
pub fn toggle_title(state: Option<HooksState>) -> &'static str {
    match state {
        Some(HooksState::Installed) => "Sync After Git Checkout and Pull: Turn Off",
        Some(HooksState::NotInstalled) => "Sync After Git Checkout and Pull: Turn On",
        Some(HooksState::PartlyInstalled) => "Repair Git Hooks",
        None => "Sync After Git Checkout and Pull",
    }
}

/// Reads the hooks status and the facts around it (background thread).
fn read_info(ws: &skillmod_core::Workspace, git: &Path, root: &Path) -> Result<HooksInfo, String> {
    let status = ws.hooks_status().map_err(|e| e.report().message)?;
    let common = git_out(
        git,
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .map(PathBuf::from);
    let custom_dir = match common {
        Some(c) => {
            let default = std::fs::canonicalize(c.join("hooks")).unwrap_or(c.join("hooks"));
            let dir = std::fs::canonicalize(&status.dir).unwrap_or(status.dir.clone());
            dir != default
        }
        None => false,
    };
    let worktrees = git_out(git, root, &["worktree", "list", "--porcelain"])
        .map(|s| s.lines().filter(|l| l.starts_with("worktree ")).count() > 1)
        .unwrap_or(false);
    Ok(HooksInfo {
        status,
        custom_dir,
        worktrees,
        on_path: skillmod_on_path(),
    })
}

fn git_out(git: &Path, root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A `skillmod` executable on `PATH` (best effort).
pub fn skillmod_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let names: &[&str] = if cfg!(windows) {
        &["skillmod.exe", "skillmod.cmd", "skillmod"]
    } else {
        &["skillmod"]
    };
    std::env::split_paths(&path).any(|d| names.iter().any(|n| d.join(n).is_file()))
}

impl SkillmodApp {
    /// Reads a repository's hooks status in the background.
    pub fn load_hooks(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(ws) = self
            .ws(&Some(root.to_path_buf()))
            .and_then(|w| w.workspace.clone())
        else {
            return;
        };
        let git = self.skillmod.git_program().to_path_buf();
        let root = root.to_path_buf();
        self.spawned += 1;
        let r2 = root.clone();
        let job = cx.background_spawn(async move { read_info(&ws, &git, &r2) });
        cx.spawn(async move |this, cx| {
            let info = job.await;
            this.update(cx, |app, cx| {
                let row = app.hooks.entry(root).or_default();
                row.info = Some(info);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The current repository's hooks state (`None` if it isn't a
    /// repository or isn't known yet).
    pub fn current_hooks_state(&self) -> Option<HooksState> {
        let root = self.selected.as_ref()?;
        let row = self.hooks.get(root)?;
        match &row.info {
            Some(Ok(info)) => Some(info.status.state),
            _ => None,
        }
    }

    /// Installs (`true`) or removes the hooks of one repository. From the
    /// menu or the palette (`from_settings` false) the result is a toast and
    /// errors are an alert; in Settings both show in the row.
    pub fn set_hooks(
        &mut self,
        root: &Path,
        install: bool,
        from_settings: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self
            .ws(&Some(root.to_path_buf()))
            .and_then(|w| w.workspace.clone())
        else {
            return;
        };
        let name = format::folder_name(root);
        let git = self.skillmod.git_program().to_path_buf();
        let root = root.to_path_buf();
        {
            let row = self.hooks.entry(root.clone()).or_default();
            if row.busy.is_some() {
                return;
            }
            row.busy = Some(if install {
                HooksBusy::Installing
            } else {
                HooksBusy::Removing
            });
            row.error = None;
        }
        self.spawned += 1;
        let r2 = root.clone();
        let job = cx.background_spawn(async move {
            let action = if install {
                HooksAction::Install
            } else {
                HooksAction::Remove
            };
            let result = ws.hooks(action).map(|_| ()).map_err(|e| e.report().message);
            (result, read_info(&ws, &git, &r2))
        });
        cx.spawn(async move |this, cx| {
            let (result, info) = job.await;
            this.update(cx, |app, cx| {
                let custom = matches!(&info, Ok(i) if i.custom_dir);
                let row = app.hooks.entry(root.clone()).or_default();
                row.busy = None;
                row.info = Some(info);
                match result {
                    Ok(()) => {
                        row.cant_install = false;
                        if !from_settings {
                            app.toast(toast_text(&name, install), Vec::new());
                        }
                        app.say(
                            AnnounceKind::Hooks,
                            if install {
                                a11y::hooks_installed(&name)
                            } else {
                                a11y::hooks_removed(&name)
                            },
                            false,
                            cx,
                        );
                    }
                    Err(reason) => {
                        if install && custom {
                            row.cant_install = true;
                        }
                        row.error = Some((install, reason.clone()));
                        if !from_settings {
                            app.sheet = Some(Sheet::error(
                                "Couldn't change the Git hooks".to_owned(),
                                format!("Couldn't change the Git hooks: {reason}"),
                                reason,
                            ));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The Repository menu item and the palette actions: toggles the
    /// current repository.
    pub fn toggle_current_hooks(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.selected.clone() else {
            return;
        };
        // Off or partly on: install (repair); fully on: remove.
        let install = self.current_hooks_state() != Some(HooksState::Installed);
        self.set_hooks(&root, install, false, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skillmod_core::ops::hooks::HookFile;

    fn status(state: HooksState, blocks: [bool; 2], foreign: [bool; 2], dir: &Path) -> HooksStatus {
        HooksStatus {
            state,
            foreign: foreign.iter().any(|f| *f),
            dir: dir.to_path_buf(),
            hooks: ["post-checkout", "post-merge"]
                .iter()
                .enumerate()
                .map(|(i, n)| HookFile {
                    name: (*n).to_owned(),
                    path: dir.join(n),
                    exists: blocks[i] || foreign[i],
                    has_block: blocks[i],
                    foreign_content: foreign[i],
                    executable: blocks[i] || foreign[i],
                })
                .collect(),
        }
    }

    fn row(status: HooksStatus) -> HooksRow {
        HooksRow {
            info: Some(Ok(HooksInfo {
                status,
                custom_dir: false,
                worktrees: false,
                on_path: true,
            })),
            ..HooksRow::default()
        }
    }

    #[test]
    fn copy_for_each_state() {
        // Checklist 117, 118 (copy).
        let root = Path::new("/r/product");
        let home = Path::new("/home");
        let dir = root.join(".git/hooks");
        let off = hooks_view(
            "product",
            root,
            home,
            &row(status(
                HooksState::NotInstalled,
                [false; 2],
                [false; 2],
                &dir,
            )),
            false,
        );
        assert_eq!(off.check, CheckState::Unchecked);
        assert_eq!(off.lines, vec![(Tone::Muted, OFF_LINE.to_owned())]);
        assert_eq!(off.label, "Sync product after git checkout and git pull");

        let on = hooks_view(
            "product",
            root,
            home,
            &row(status(HooksState::Installed, [true; 2], [false; 2], &dir)),
            false,
        );
        assert_eq!(on.check, CheckState::Checked);
        assert_eq!(
            on.lines,
            vec![(Tone::Muted, "Installed in .git/hooks: post-checkout, post-merge. Only on this computer; teammates turn this on themselves.".to_owned())]
        );

        let next_to = hooks_view(
            "product",
            root,
            home,
            &row(status(
                HooksState::Installed,
                [true; 2],
                [false, true],
                &dir,
            )),
            false,
        );
        assert_eq!(
            next_to.lines[0].1,
            "Added to your existing post-merge hook. Your own lines are kept."
        );
        assert_eq!(next_to.lines.len(), 2);

        let partly = hooks_view(
            "product",
            root,
            home,
            &row(status(
                HooksState::PartlyInstalled,
                [true, false],
                [false; 2],
                &dir,
            )),
            false,
        );
        assert_eq!(partly.check, CheckState::Mixed);
        assert!(partly.repair);
        assert_eq!(
            partly.lines[0].1,
            "Only post-checkout has Skillmod's lines."
        );

        let mut custom = row(status(
            HooksState::NotInstalled,
            [false; 2],
            [false; 2],
            Path::new("/r/shared-hooks"),
        ));
        if let Some(Ok(i)) = custom.info.as_mut() {
            i.custom_dir = true;
            i.worktrees = true;
            i.on_path = false;
        }
        custom.cant_install = true;
        let v = hooks_view("product", root, home, &custom, false);
        assert_eq!(v.check, CheckState::Unchecked);
        assert!(v.enabled);
        assert_eq!(v.lines[0].0, Tone::Warn);
        assert!(
            v.lines[0].1.starts_with(
                "Git in this repository runs hooks from /r/shared-hooks (core.hooksPath)"
            ),
            "{:?}",
            v.lines
        );
        assert_eq!(
            v.lines[1].1,
            "Applies to every worktree of this repository."
        );
        assert!(
            v.lines[2]
                .1
                .starts_with("The hooks run the skillmod command")
        );

        let mut busy = row(status(
            HooksState::NotInstalled,
            [false; 2],
            [false; 2],
            &dir,
        ));
        busy.busy = Some(HooksBusy::Installing);
        let v = hooks_view("product", root, home, &busy, false);
        assert!(!v.enabled && v.spinner);
        assert_eq!(v.lines, vec![(Tone::Muted, "Installing hooks…".to_owned())]);

        let mut failed = row(status(
            HooksState::NotInstalled,
            [false; 2],
            [false; 2],
            &dir,
        ));
        failed.error = Some((true, "permission denied".to_owned()));
        let v = hooks_view("product", root, home, &failed, false);
        assert_eq!(v.check, CheckState::Unchecked, "keeps the previous state");
        assert_eq!(
            v.lines.last().unwrap().1,
            "Couldn't change the Git hooks: permission denied"
        );
        assert_eq!(v.retry, Some(true));

        let missing = hooks_view("product", root, home, &HooksRow::default(), true);
        assert!(!missing.enabled);
        assert_eq!(missing.lines[0].1, "Can't find /r/product.");
    }

    #[test]
    fn toasts_and_titles() {
        assert_eq!(
            toast_text("product", true),
            "product now syncs after git checkout and git pull, on this computer."
        );
        assert_eq!(
            toast_text("product", false),
            "Removed Skillmod's Git hooks from product."
        );
        assert_eq!(
            toggle_title(Some(HooksState::NotInstalled)),
            "Sync After Git Checkout and Pull: Turn On"
        );
        assert_eq!(
            toggle_title(Some(HooksState::Installed)),
            "Sync After Git Checkout and Pull: Turn Off"
        );
        assert_eq!(
            toggle_title(Some(HooksState::PartlyInstalled)),
            "Repair Git Hooks"
        );
    }
}
