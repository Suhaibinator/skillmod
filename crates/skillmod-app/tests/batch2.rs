//! GPUI tests for batch 2: Preview as a teammate (§5.4.1), the Git hooks
//! toggle (§16.2), Settings as its own window (§16.1), and the
//! accessibility contract as data (§13.4, §13.5).

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use skillmod_app::a11y::CheckState;
use skillmod_app::app::SkillmodApp;
use skillmod_app::hooks::hooks_view;
use skillmod_app::model::{GroupKind, RowStatus, ScopeFilter};
use skillmod_app::prefs::Tab;
use skillmod_app::settings::SettingsTab;
use skillmod_app::sheets_ui::PaletteItem;
use skillmod_core::ops::disable::DisableRequest;
use skillmod_core::ops::get::GetRequest;
use skillmod_core::store::manifest::SkillDir;
use skillmod_core::store::{GitUrl, Layer, RepoPath, VersionQuery};
use skillmod_core::{Preconditions, Task, WatchEvent, WatchTarget};

const TOOLS: &str = "example.com/acme/tools";

fn consumer_root(fx: &Fixture) -> Option<PathBuf> {
    Some(std::fs::canonicalize(&fx.consumer).unwrap())
}

fn open_consumer<'a>(
    cx: &'a mut TestAppContext,
    fx: &Fixture,
) -> (Entity<SkillmodApp>, &'a mut VisualTestContext) {
    let (view, cx) = open(cx, fx);
    let root = consumer_root(fx);
    view.update(cx, |app, cx| {
        app.panes.motion = false;
        app.select(root, cx);
    });
    settle(cx);
    (view, cx)
}

fn drawn(cx: &mut VisualTestContext, sel: &'static str) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds(sel).is_some()
}

fn rows(
    view: &Entity<SkillmodApp>,
    cx: &mut VisualTestContext,
) -> Vec<(String, RowStatus, GroupKind)> {
    view.read_with(cx, |app, _| {
        app.current_screen()
            .map(|s| {
                s.rows()
                    .map(|r| (r.name.clone(), r.status.clone(), r.group))
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn has_row(rows: &[(String, RowStatus, GroupKind)], name: &str) -> bool {
    rows.iter().any(|(n, _, _)| n == name)
}

/// Every file under `dir` (not `.git`), with its bytes and modification
/// time; links by their target.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, Option<SystemTime>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            let meta = p.symlink_metadata().unwrap();
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&p).unwrap();
                out.insert(
                    p,
                    (
                        target.display().to_string().into_bytes(),
                        meta.modified().ok(),
                    ),
                );
            } else if meta.is_dir() {
                stack.push(p);
            } else {
                out.insert(
                    p.clone(),
                    (std::fs::read(&p).unwrap(), meta.modified().ok()),
                );
            }
        }
    }
    out
}

/// A second source, `kit` with `oncall` tagged v0.4.1.
fn kit(fx: &Fixture) -> PathBuf {
    let kit = fx.root.join("kit");
    write(
        &kit.join("skills/oncall/SKILL.md"),
        "---\nname: oncall\ndescription: Pages people\n---\n",
    );
    git(&fx.root, &["init", "-q", "kit"]);
    git(&kit, &["add", "-A"]);
    git(&kit, &["commit", "-q", "-m", "v0.4.1"]);
    git(&kit, &["tag", "v0.4.1"]);
    kit
}

/// The consumer as the user sees it: a team skill (`review`) turned off
/// for them, an Only-me-here skill (`lint`), a committed folder
/// (`committed`), an untracked folder (`scratch`), and a team source
/// (`kit`) committed without a checksum.
fn mixed_repository(fx: &Fixture) {
    let kit = kit(fx);
    let tools = fx.root.join("tools");
    let ws = fx.skillmod.open(&fx.consumer).unwrap();
    ws.get(
        GetRequest {
            repo: RepoPath::new(TOOLS).unwrap(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: Some(GitUrl::parse(&tools.to_string_lossy()).unwrap()),
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/lint").unwrap()],
            layer: Layer::Local,
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    ws.disable(
        DisableRequest {
            name: "review".into(),
            layer: Layer::Local,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    // A teammate added kit to skill.mod without recording its checksum.
    let team = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    let team = team.replace(
        &format!("repo {TOOLS} v1.0.0"),
        &format!(
            "repo example.com/acme/kit v0.4.1 from git \"{}\"\nrepo {TOOLS} v1.0.0",
            kit.display()
        ),
    );
    write(
        &fx.consumer.join("skill.mod"),
        &format!("{team}map example.com/acme/kit \"skills/oncall\"\n"),
    );
    write(
        &fx.consumer.join(".claude/skills/committed/SKILL.md"),
        "---\nname: committed\ndescription: In Git\n---\n",
    );
    git(
        &fx.consumer,
        &["add", "skill.mod", ".claude/skills/committed"],
    );
    git(&fx.consumer, &["commit", "-q", "-m", "teammate"]);
    write(
        &fx.consumer.join(".claude/skills/scratch/SKILL.md"),
        "---\nname: scratch\ndescription: Not in Git\n---\n",
    );
}

#[gpui::test]
fn preview_shows_what_a_teammate_gets(cx: &mut TestAppContext) {
    // Checklist 71, 106, 107, 108.
    let fx = fixture(true);
    mixed_repository(&fx);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, false, cx));
    settle(cx);

    // The user's own view.
    let own = rows(&view, cx);
    assert!(has_row(&own, "lint"), "{own:?}");
    assert!(has_row(&own, "scratch"), "{own:?}");
    assert!(
        own.iter()
            .any(|(n, s, _)| n == "review" && *s == RowStatus::TurnedOff),
        "{own:?}"
    );
    let indicator_before = view.read_with(cx, |app, _| app.indicator(app.current().unwrap()));
    view.update(cx, |app, cx| {
        if let Some(ws) = app.current_mut() {
            ws.filter.scope = ScopeFilter::OnlyMe;
        }
        app.select_row(
            Some(
                app.all_rows(
                    app.current().unwrap(),
                    app.agent_for(app.current().unwrap()),
                )
                .into_iter()
                .find(|r| r.name == "lint")
                .unwrap()
                .key,
            ),
            cx,
        );
    });
    let before = snapshot(&fx.consumer);
    let selected_before = view.read_with(cx, |app, _| app.current().unwrap().selected.clone());

    // ⌥⌘P starts the preview.
    cx.simulate_keystrokes("alt-secondary-p");
    settle(cx);
    let preview = rows(&view, cx);
    // Left out: Only me here, untracked folders.
    assert!(!has_row(&preview, "lint"), "{preview:?}");
    assert!(!has_row(&preview, "scratch"), "{preview:?}");
    // A team skill turned off for you shows as a teammate gets it.
    assert!(
        preview
            .iter()
            .any(|(n, s, g)| n == "review" && *s == RowStatus::Loaded && *g == GroupKind::Team),
        "{preview:?}"
    );
    // Committed folders stay.
    assert!(
        preview
            .iter()
            .any(|(n, _, g)| n == "committed" && *g == GroupKind::Found),
        "{preview:?}"
    );
    // A team source missing from skill.sum: Waiting for your OK.
    assert!(
        preview
            .iter()
            .any(|(_, s, g)| *s == RowStatus::WaitingForOk && *g == GroupKind::Team),
        "{preview:?}"
    );
    let summary = view.read_with(cx, |app, _| app.current_screen().unwrap().summary.first);
    assert_eq!(
        summary,
        "A teammate's Claude Code would load 2 skills in product."
    );
    // The scope menu went back to All while previewing.
    view.read_with(cx, |app, _| {
        assert_eq!(app.current().unwrap().filter.scope, ScopeFilter::All);
        assert!(app.menu_state.previewing, "View ▸ Stop Preview");
    });
    // Banner.
    assert!(drawn(cx, "banner-preview"));
    let banner = view.read_with(cx, |app, _| app.preview_banner_text(app.current().unwrap()));
    assert_eq!(
        banner,
        "Previewing what a teammate's Claude Code sees after cloning product and syncing. Their own skills on their computer aren't included."
    );
    // Agent tab counts are the preview's; the sidebar indicator isn't.
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        assert_eq!(
            app.agent_tab_label(ws, app.agent_for(ws)),
            "Claude Code, loads 2 skills, needs attention"
        );
        assert_eq!(app.indicator(ws), indicator_before);
    });

    // Read-only: no actions, no fix button, the inspector's last line.
    let review_key = view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        app.all_rows(ws, app.agent_for(ws))
            .into_iter()
            .find(|r| r.name == "review")
            .unwrap()
            .key
    });
    view.update(cx, |app, cx| app.select_row(Some(review_key.clone()), cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        for r in app.all_rows(ws, app.agent_for(ws)) {
            let m = app.inspector_for(ws, &r).unwrap();
            assert!(m.actions.is_empty(), "{}: {:?}", r.name, m.actions);
            assert!(m.card.fix.is_none(), "{}", r.name);
        }
        let labels: Vec<String> = app
            .palette_items("")
            .into_iter()
            .filter_map(|i| match i {
                PaletteItem::Action { label, .. } => Some(label),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"Stop Preview".to_owned()), "{labels:?}");
        assert!(
            !labels.iter().any(|l| l.ends_with("(review)")),
            "{labels:?}"
        );
    });
    assert!(drawn(cx, "inspector-preview-off"));
    // ⌘N does nothing while previewing.
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    view.read_with(cx, |app, _| assert!(app.sheet.is_none()));

    // Esc stops it: the previous scope and selection come back.
    cx.simulate_keystrokes("escape");
    settle(cx);
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        assert!(ws.preview.is_none());
        assert_eq!(ws.filter.scope, ScopeFilter::OnlyMe);
        assert_eq!(ws.selected, selected_before);
    });
    // Previewing changed no file and no link (not even a modification time).
    assert_eq!(snapshot(&fx.consumer), before);

    // ⌥⌘P again toggles; Sources stops it; switching workspace stops it.
    cx.simulate_keystrokes("alt-secondary-p");
    settle(cx);
    assert!(view.read_with(cx, |app, _| app.previewing()));
    cx.simulate_keystrokes("alt-secondary-p");
    settle(cx);
    assert!(!view.read_with(cx, |app, _| app.previewing()));
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    view.update(cx, |app, cx| app.set_tab(Tab::Sources, cx));
    assert!(!view.read_with(cx, |app, _| app.previewing()));
    view.update(cx, |app, cx| {
        app.set_tab(Tab::Skills, cx);
        app.start_preview(cx);
    });
    settle(cx);
    view.update(cx, |app, cx| app.select(None, cx));
    view.read_with(cx, |app, _| {
        let ws = app.ws(&root).unwrap();
        assert!(ws.preview.is_none(), "switching workspace stops it");
        // Not available in Me everywhere.
        assert_eq!(
            app.preview_unavailable(app.current().unwrap()),
            Some("Teammates don't get your Me everywhere skills, so there's nothing to preview.")
        );
    });
    view.update(cx, |app, cx| app.start_preview(cx));
    assert!(!view.read_with(cx, |app, _| app.previewing()));
    assert_eq!(snapshot(&fx.consumer), before);
}

#[gpui::test]
fn preview_says_when_skill_mod_isnt_committed(cx: &mut TestAppContext) {
    // Checklist 106 (uncommitted line); §5.4.1 empty and downloading states.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    // Uncommitted: skill.mod also maps lint now.
    let ws = fx.skillmod.open(&fx.consumer).unwrap();
    ws.get(
        GetRequest {
            repo: RepoPath::new(TOOLS).unwrap(),
            query: VersionQuery::parse("v1.0.0").unwrap(),
            git: None,
            skills: Vec::new(),
            dirs: vec![SkillDir::new("skills/lint").unwrap()],
            layer: Layer::Repository,
            offline: false,
            expect: Preconditions::none(),
        },
        &Task::new(),
    )
    .unwrap();
    view.update(cx, |app, cx| app.reload(&root, false, cx));
    settle(cx);
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    assert!(drawn(cx, "preview-show-changes"));
    let summary = view.read_with(cx, |app, _| app.current_screen().unwrap().summary.first);
    assert_eq!(
        summary, "A teammate's Claude Code would load 2 skills in product.",
        "reads skill.mod on disk (decision 27)"
    );
}

#[gpui::test]
fn preview_of_a_repository_with_nothing(cx: &mut TestAppContext) {
    // §5.4.1 "Empty: no skill.mod, no committed skill folders".
    let fx = fixture(false);
    fx.skillmod
        .agents(skillmod_core::skillmod::AgentsRequest {
            enable: vec![skillmod_core::project::AgentId::new("claude")],
            disable: Vec::new(),
        })
        .unwrap();
    git(&fx.consumer, &["add", "README.md"]);
    git(&fx.consumer, &["commit", "-q", "-m", "init"]);
    fx.skillmod.add_watched_repository(&fx.consumer).unwrap();
    let (view, cx) = open_consumer(cx, &fx);
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    let empty = view.read_with(cx, |app, _| app.current_screen().unwrap().empty);
    let empty = empty.expect("empty state");
    assert_eq!(empty.title, "A teammate gets no skills here");
    assert_eq!(
        empty.body,
        "There's no skill.mod in product, and no skills are committed in Claude Code's folders."
    );
    assert!(drawn(cx, "banner-preview"));
}

// ---------------------------------------------------------------------------
// Git hooks (§16.2)

fn hook(fx: &Fixture, name: &str) -> PathBuf {
    fx.consumer.join(".git/hooks").join(name)
}

#[gpui::test]
fn hooks_toggle_adds_and_removes_only_its_lines(cx: &mut TestAppContext) {
    // Checklist 117, 119 (not on the ⌘Z stack).
    let fx = fixture(true);
    let mine = "#!/bin/sh\necho mine\n";
    write(&hook(&fx, "post-merge"), mine);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            hook(&fx, "post-merge"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx).unwrap();
    view.update(cx, |app, cx| {
        app.open_settings(SettingsTab::Repositories, cx)
    });
    settle(cx);
    let undo_before = view.read_with(cx, |app, _| app.current().unwrap().undo.len());
    view.update(cx, |app, cx| app.set_hooks(&root, true, true, cx));
    settle(cx);
    let v = view.read_with(cx, |app, _| {
        hooks_view("product", &root, &app.home, &app.hooks[&root], false)
    });
    assert_eq!(v.check, CheckState::Checked);
    // A third line warns when `skillmod` isn't on PATH (it isn't while
    // testing); that depends on the machine.
    assert_eq!(
        v.lines
            .iter()
            .take(2)
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>(),
        [
            "Added to your existing post-merge hook. Your own lines are kept.",
            "Installed in .git/hooks: post-checkout, post-merge. Only on this computer; teammates turn this on themselves.",
        ]
    );
    let merged = std::fs::read_to_string(hook(&fx, "post-merge")).unwrap();
    assert!(merged.starts_with(mine) && merged.contains("# BEGIN skillmod"));
    assert!(
        std::fs::read_to_string(hook(&fx, "post-checkout"))
            .unwrap()
            .contains("skillmod sync")
    );
    view.read_with(cx, |app, _| {
        assert_eq!(
            app.current().unwrap().undo.len(),
            undo_before,
            "not on the ⌘Z stack"
        );
        assert!(
            app.announcer
                .spoken_texts()
                .contains(&"Git hooks installed in product.".to_owned())
        );
        // The settings row draws in the Settings window.
        assert!(app.settings.window.is_some());
    });

    // Off: only Skillmod's lines go; the user's hook is byte-identical.
    view.update(cx, |app, cx| app.set_hooks(&root, false, true, cx));
    settle(cx);
    assert_eq!(
        std::fs::read_to_string(hook(&fx, "post-merge")).unwrap(),
        mine
    );
    assert!(!hook(&fx, "post-checkout").exists());
    let v = view.read_with(cx, |app, _| {
        hooks_view("product", &root, &app.home, &app.hooks[&root], false)
    });
    assert_eq!(v.check, CheckState::Unchecked);
    assert!(
        v.lines[0]
            .1
            .starts_with("Runs skillmod sync after you switch branches or pull")
    );
}

#[gpui::test]
fn hooks_partly_installed_hookspath_and_failure(cx: &mut TestAppContext) {
    // Checklist 118.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx).unwrap();
    view.update(cx, |app, cx| app.set_hooks(&root, true, true, cx));
    settle(cx);
    // Someone removed Skillmod's lines from one hook.
    std::fs::remove_file(hook(&fx, "post-merge")).unwrap();
    view.update(cx, |app, cx| app.load_hooks(&root, cx));
    settle(cx);
    let v = view.read_with(cx, |app, _| {
        hooks_view("product", &root, &app.home, &app.hooks[&root], false)
    });
    assert_eq!(v.check, CheckState::Mixed);
    assert!(v.repair);
    assert_eq!(v.lines[0].1, "Only post-checkout has Skillmod's lines.");
    // Repair installs both.
    view.update(cx, |app, cx| app.set_hooks(&root, true, true, cx));
    settle(cx);
    assert!(hook(&fx, "post-merge").exists());
    assert!(view.read_with(cx, |app, _| app.hooks[&root].installed()));

    // core.hooksPath pointing somewhere Skillmod can't install into.
    view.update(cx, |app, cx| app.set_hooks(&root, false, true, cx));
    settle(cx);
    let hooks_path = fx.root.join("shared-hooks");
    std::fs::create_dir_all(&hooks_path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hooks_path, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    git(
        &fx.consumer,
        &["config", "core.hooksPath", &hooks_path.to_string_lossy()],
    );
    view.update(cx, |app, cx| app.load_hooks(&root, cx));
    settle(cx);
    view.update(cx, |app, cx| app.set_hooks(&root, true, true, cx));
    settle(cx);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hooks_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let v = view.read_with(cx, |app, _| {
        hooks_view("product", &root, &app.home, &app.hooks[&root], false)
    });
    assert_eq!(v.check, CheckState::Unchecked, "never claims success");
    assert!(
        v.lines[0]
            .1
            .contains("(core.hooksPath), so hooks in .git/hooks won't run."),
        "{:?}",
        v.lines
    );
    assert!(
        v.lines
            .iter()
            .any(|(_, l)| l.starts_with("Couldn't change the Git hooks: ")),
        "{:?}",
        v.lines
    );
    assert_eq!(v.retry, Some(true), "Try Again");
}

#[gpui::test]
fn hooks_from_the_menu_and_palette(cx: &mut TestAppContext) {
    // Checklist 119.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx).unwrap();
    settle(cx);
    let title = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        view.read_with(cx, |app, _| {
            skillmod_app::hooks::toggle_title(app.menu_state.hooks)
        })
    };
    assert!(drawn(cx, "skill-list"));
    assert_eq!(
        title(&view, cx),
        "Sync After Git Checkout and Pull: Turn On"
    );
    let palette = view.read_with(cx, |app, _| {
        app.palette_items("git checkout")
            .into_iter()
            .filter_map(|i| match i {
                PaletteItem::Action { label, .. } => Some(label),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(palette, ["Sync After Git Checkout and Pull: Turn On"]);
    // The Repository menu's item (its action) toggles the current one.
    cx.dispatch_action(skillmod_app::actions::ToggleGitHooks);
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(app.hooks[&root].installed());
        assert!(
            app.toasts.iter().any(|t| t.text
                == "product now syncs after git checkout and git pull, on this computer.")
        );
    });
    assert!(drawn(cx, "skill-list"));
    assert_eq!(
        title(&view, cx),
        "Sync After Git Checkout and Pull: Turn Off"
    );
    // Stop Watching… mentions installed hooks.
    let body = view.read_with(cx, |app, _| match app.stop_watching_sheet(&root).kind {
        skillmod_app::sheets::SheetKind::Confirm { body, .. } => body,
        _ => panic!("not a confirmation"),
    });
    assert!(
        body.contains(
            &"Skillmod's Git hooks stay in product. Turn them off first if you don't want them."
                .to_owned()
        ),
        "{body:?}"
    );
    view.update(cx, |app, cx| app.toggle_current_hooks(cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(!app.hooks[&root].any_installed());
        assert!(
            app.toasts
                .iter()
                .any(|t| t.text == "Removed Skillmod's Git hooks from product.")
        );
    });
}

// ---------------------------------------------------------------------------
// Settings window (§16)

fn settings_cx(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> VisualTestContext {
    let handle = view
        .read_with(cx, |app, _| app.settings.window)
        .expect("Settings window");
    VisualTestContext::from_window(handle.into(), cx)
}

#[gpui::test]
fn settings_is_one_separate_window(cx: &mut TestAppContext) {
    // Checklist 120, 122.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let windows = cx.windows().len();
    cx.simulate_keystrokes("secondary-,");
    settle(cx);
    assert_eq!(cx.windows().len(), windows + 1, "a separate window");
    // Again: the same window comes forward.
    cx.simulate_keystrokes("secondary-,");
    settle(cx);
    view.update(cx, |app, cx| app.open_settings(SettingsTab::Storage, cx));
    settle(cx);
    assert_eq!(cx.windows().len(), windows + 1, "never a second window");
    view.read_with(cx, |app, _| {
        assert_eq!(app.settings.opened, 1);
        assert_eq!(app.settings.tab, SettingsTab::Storage);
        // Nothing in the main window is covered or dimmed.
        assert!(!app.overlay_open());
    });
    // The main window still takes input.
    cx.simulate_keystrokes("alt-secondary-2");
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |app, _| app.current().unwrap().tab),
        Tab::Sources
    );
    cx.simulate_keystrokes("alt-secondary-1");

    let mut scx = settings_cx(&view, cx);
    let size = scx.update(|window, _| window.bounds().size);
    assert_eq!(
        (f32::from(size.width), f32::from(size.height)),
        (680., 560.)
    );
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("settings-tabs").is_some());
    // ⌘1…⌘4 and ⌃Tab switch tabs.
    scx.simulate_keystrokes("secondary-2");
    assert_eq!(
        view.read_with(&scx, |app, _| app.settings.tab),
        SettingsTab::Repositories
    );
    scx.simulate_keystrokes("ctrl-tab");
    assert_eq!(
        view.read_with(&scx, |app, _| app.settings.tab),
        SettingsTab::Storage
    );
    scx.simulate_keystrokes("ctrl-shift-tab ctrl-shift-tab");
    assert_eq!(
        view.read_with(&scx, |app, _| app.settings.tab),
        SettingsTab::Agents
    );
    // Workspace shortcuts do nothing while Settings is the key window.
    let spawned = view.read_with(&scx, |app, _| app.spawned);
    scx.simulate_keystrokes("secondary-r");
    scx.run_until_parked();
    assert_eq!(
        view.read_with(&scx, |app, _| app.spawned),
        spawned,
        "⌘R didn't sync"
    );
    // Esc doesn't close it.
    scx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(cx.windows().len(), windows + 1);
    // ⌘W does.
    let mut scx = settings_cx(&view, cx);
    scx.simulate_keystrokes("secondary-w");
    settle(cx);
    assert_eq!(cx.windows().len(), windows);
    view.read_with(cx, |app, _| assert!(app.settings.window.is_none()));
    // Its tab is remembered after a restart.
    let prefs = app_prefs(&fx);
    assert_eq!(prefs.settings_tab, SettingsTab::Agents);
    // Reopening opens one window again.
    cx.simulate_keystrokes("secondary-,");
    settle(cx);
    assert_eq!(cx.windows().len(), windows + 1);
    view.read_with(cx, |app, _| assert_eq!(app.settings.opened, 2));
}

#[gpui::test]
fn settings_deep_links(cx: &mut TestAppContext) {
    // Checklist 121.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx).unwrap();
    view.update(cx, |app, cx| app.open_repository_settings(root.clone(), cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        assert_eq!(app.settings.tab, SettingsTab::Repositories);
        assert_eq!(app.settings.focus_repo.as_deref(), Some(root.as_path()));
    });
    let mut scx = settings_cx(&view, cx);
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("settings-repo-product").is_some());
    assert!(scx.debug_bounds("hooks-product").is_some());

    view.update(cx, |app, cx| app.open_agent_facts("claude", cx));
    settle(cx);
    let mut scx = settings_cx(&view, cx);
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("facts-claude").is_some());
    view.read_with(cx, |app, _| {
        assert_eq!(app.settings.tab, SettingsTab::Agents)
    });

    view.update(cx, |app, cx| app.open_storage_cleanup(cx));
    view.read_with(cx, |app, _| {
        assert_eq!(app.settings.tab, SettingsTab::Storage);
        assert!(app.settings.gc.busy(), "the dry run started");
    });
    settle(cx);
    assert!(view.read_with(cx, |app, _| app.settings.gc.ready().is_some()));
    view.read_with(cx, |app, _| assert_eq!(app.settings.opened, 1));
}

#[gpui::test]
fn settings_sheets_strips_and_errors(cx: &mut TestAppContext) {
    // Checklist 123.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    view.update(cx, |app, cx| app.open_settings(SettingsTab::Agents, cx));
    settle(cx);
    // Enabling an agent: the F15 confirmation is a sheet on Settings.
    view.update(cx, |app, cx| {
        let sheet = app.agent_toggle_sheet("codex", true).unwrap();
        app.settings_confirm(sheet, cx);
    });
    let mut scx = settings_cx(&view, cx);
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("settings-sheet").is_some());
    view.read_with(cx, |app, _| {
        assert!(app.sheet.is_none(), "nothing on the main window");
        assert!(!app.overlay_open());
    });
    // Esc closes only the sheet.
    scx.simulate_keystrokes("escape");
    view.read_with(cx, |app, _| {
        assert!(app.settings.sheet.is_none());
        assert!(app.settings.window.is_some());
    });

    // settings.toml edited outside Skillmod: the strip.
    let settings = fx.skillmod.dirs().settings_file();
    view.update(cx, |app, cx| {
        app.on_watch_event(
            WatchEvent {
                target: WatchTarget::User,
                paths: vec![settings.clone()],
            },
            cx,
        )
    });
    settle(cx);
    let mut scx = settings_cx(&view, cx);
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("settings-external").is_some());

    // A failed save: the strip with Try Again; the old value stays.
    let config = settings.parent().unwrap().to_path_buf();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    view.update(cx, |app, cx| app.set_agent_enabled("codex", true, cx));
    settle(cx);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    view.read_with(cx, |app, _| {
        assert!(app.settings.error.is_some(), "Couldn't save settings strip");
        assert!(!app.enabled.iter().any(|a| a.id == "codex"));
    });
    let mut scx = settings_cx(&view, cx);
    scx.update(|window, _| window.refresh());
    scx.run_until_parked();
    assert!(scx.debug_bounds("settings-error").is_some());
}

// ---------------------------------------------------------------------------
// Accessibility (§13.4, §13.5)

#[gpui::test]
fn labels_come_from_the_view_model(cx: &mut TestAppContext) {
    // Checklist 124 (labels built from what the screen shows).
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        let screen = app.current_screen().unwrap();
        let review = screen.rows().find(|r| r.name == "review").unwrap();
        assert_eq!(review.a11y, "review, loaded, Team, acme/tools v1.0.0");
        assert_eq!(
            app.agent_tab_label(ws, app.agent_for(ws)),
            "Claude Code, loads 1 skill"
        );
        assert!(
            app.group_labels().contains(&"Team, 1 loaded".to_owned()),
            "{:?}",
            app.group_labels()
        );
        assert_eq!(app.sidebar_label(ws), "product");
        assert_eq!(app.sidebar_toggle_button().tooltip(), "Hide Sidebar (⌃⌘S)");
        assert_eq!(app.inspector_toggle_tooltip(), "Hide Inspector (⌘I)");
    });
}

#[gpui::test]
fn events_queue_their_announcements(cx: &mut TestAppContext) {
    // Checklist 125.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    let spoken = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        view.read_with(cx, |app, _| app.announcer.spoken_texts())
    };
    // An automatic sync that succeeds says nothing.
    let before = spoken(&view, cx).len();
    view.update(cx, |app, cx| app.sync(&root, true, cx));
    settle(cx);
    let after = spoken(&view, cx);
    assert!(
        !after[before..].iter().any(|t| t.starts_with("Synced")),
        "{after:?}"
    );
    // A sync the user asked for.
    view.update(cx, |app, cx| app.sync(&root, false, cx));
    settle(cx);
    assert!(spoken(&view, cx).contains(&"Synced product.".to_owned()));
    // Agent tab.
    // Three quick switches: the first is spoken at once, the third replaces
    // the second while it waits its 300 ms turn.
    view.update(cx, |app, cx| {
        app.select_agent("codex", cx);
        app.select_agent("claude", cx);
        app.select_agent("codex", cx);
    });
    let s = spoken(&view, cx);
    let codex = "Codex. Loads 0 skills in product.".to_owned();
    assert_eq!(s.iter().filter(|t| **t == codex).count(), 2, "{s:?}");
    assert!(
        !s.contains(&"Claude Code. Loads 1 skill in product.".to_owned()),
        "the newer agent announcement replaced the queued one: {s:?}"
    );
    view.update(cx, |app, cx| app.select_agent("claude", cx));
    // Filter results settle 500 ms after typing stops.
    cx.simulate_keystrokes("secondary-f");
    cx.simulate_input("rev");
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    let s = spoken(&view, cx);
    assert!(s.contains(&"1 skill shown.".to_owned()), "{s:?}");
    cx.simulate_input("zzz");
    cx.executor().advance_clock(Duration::from_millis(600));
    let s = spoken(&view, cx);
    assert!(s.contains(&"No skills match.".to_owned()), "{s:?}");
    view.update(cx, |app, cx| {
        app.filter_input.update(cx, |_, _| {});
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    // Preview.
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    view.update(cx, |app, cx| app.stop_preview(cx));
    let s = spoken(&view, cx);
    assert!(
        s.contains(&"Previewing what a teammate's Claude Code sees.".to_owned()),
        "{s:?}"
    );
    assert!(s.contains(&"Preview stopped.".to_owned()), "{s:?}");
    // Pane shown / hidden: the divider's announcements reach the announcer.
    cx.simulate_keystrokes("ctrl-secondary-s");
    let s = spoken(&view, cx);
    assert!(s.contains(&"Sidebar hidden".to_owned()), "{s:?}");
    cx.simulate_keystrokes("ctrl-secondary-s");
    // An edit's toast, then undo.
    view.update(cx, |app, cx| {
        app.run_intent(
            &root,
            skillmod_app::app::Intent::TurnOff {
                name: "review".into(),
            },
            cx,
        )
    });
    settle(cx);
    let s = spoken(&view, cx);
    let toast = view.read_with(cx, |app, _| app.toasts.last().map(|t| t.text.clone()));
    assert!(toast.is_some_and(|t| s.contains(&t)), "{s:?}");
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    let s = spoken(&view, cx);
    assert!(s.iter().any(|t| t.starts_with("Undid: ")), "{s:?}");
}
