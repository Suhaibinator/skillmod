//! GPUI tests for the UX stage-2 review fixes: the version picker (§8.2)
//! and ⌘Enter, Trust for a new source and its Copy Details (§9.5), editing
//! hidden during a teammate preview (§5.4.1), hooks byte-identity and
//! Repair (§16.2), cancelling sheet jobs, preview download failures (§9.6),
//! and the partly-failed banner's Details… and Show All (§9.1).

mod common;

use std::path::PathBuf;

use common::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use skillmod_app::app::SkillmodApp;
use skillmod_app::gitcopy::NextStep;
use skillmod_app::model::{OnlyFrom, RowStatus, Tone};
use skillmod_app::sheets::{Load, ReviewMode, SheetKind};
use skillmod_app::sheets_ui::PaletteItem;
use skillmod_core::store::Layer;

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

fn click(cx: &mut VisualTestContext, sel: &'static str) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let at = cx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("{sel} not drawn"))
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

fn focus_app(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus);
    });
    cx.run_until_parked();
}

fn palette_labels(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |app, _| {
        app.palette_items("")
            .into_iter()
            .filter_map(|i| match i {
                PaletteItem::Action { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    })
}

/// `kit` with `oncall` tagged v0.4.1.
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

/// A teammate added `kit` to the team's skill.mod without a checksum.
fn new_team_source(fx: &Fixture, kit: &std::path::Path) {
    let text = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    write(
        &fx.consumer.join("skill.mod"),
        &format!(
            "{text}\nrepo example.com/acme/kit v0.4.1 from git \"{}\"\n\nmap example.com/acme/kit \"skills/oncall\"\n",
            kit.display()
        ),
    );
    git(&fx.consumer, &["add", "-A"]);
    git(&fx.consumer, &["commit", "-q", "-m", "teammate"]);
}

fn remove_cache(fx: &Fixture) {
    let _ = std::process::Command::new("chmod")
        .args(["-R", "u+w"])
        .arg(fx.root.join("cache"))
        .status();
    std::fs::remove_dir_all(fx.root.join("cache")).unwrap();
}

// ---------------------------------------------------------------------------
// Version picker (§8.2) and ⌘Enter (§8.3)

#[gpui::test]
fn version_picker_sections_keys_and_command_enter(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let tools = fx.root.join("tools");
    for n in 1..=6 {
        write(
            &tools.join("skills/review/SKILL.md"),
            &format!("---\nname: review\ndescription: Reviews diffs {n}\n---\n"),
        );
        git(&tools, &["commit", "-q", "-am", &format!("v1.{n}")]);
        git(&tools, &["tag", &format!("v1.{n}.0")]);
    }
    git(&tools, &["tag", "v2.0.0-rc.1"]);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_change_version(&root, TOOLS.into(), Layer::Repository, None, window, cx)
        })
    });
    settle(cx);
    let options = view.read_with(cx, |app, _| {
        let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().unwrap().kind else {
            panic!("not Change Version")
        };
        s.versions.ready().expect("versions").clone()
    });
    // Latest, 7 stable, 1 pre-release.
    assert_eq!(options.len(), 9, "{options:?}");
    let current = options.iter().position(|o| o.query == "v1.0.0").unwrap();
    let pre = options.iter().position(|o| o.prerelease).unwrap();

    click(cx, "cv-version");
    assert!(drawn(cx, "cv-version-panel"));
    // 5 stable, then Show 2 more; Pre-releases collapsed.
    assert!(drawn(cx, "cv-version-more"));
    assert!(!drawn(
        cx,
        &*Box::leak(format!("cv-version-row-{pre}").into_boxed_str())
    ));
    // v1.0.0 is the 7th stable: hidden until Show more; it's downloaded.
    click(cx, "cv-version-more");
    let row = Box::leak(format!("cv-version-row-{current}").into_boxed_str());
    assert!(drawn(cx, row));
    let downloaded = Box::leak(format!("cv-version-downloaded-{current}").into_boxed_str());
    assert!(drawn(cx, downloaded), "v1.0.0 is in the cache");

    // Typing filters (a leading v is optional) and opens Pre-releases.
    cx.simulate_input("rc");
    cx.run_until_parked();
    view.read_with(cx, |app, _| assert_eq!(app.picker.query, "rc"));
    let pre_row = Box::leak(format!("cv-version-row-{pre}").into_boxed_str());
    assert!(drawn(cx, pre_row));
    // ↓ moves to the row, Enter chooses it and closes the list.
    cx.simulate_keystrokes("down enter");
    settle(cx);
    view.read_with(cx, |app, _| {
        assert_eq!(app.picker.open, None);
        let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().unwrap().kind else {
            panic!()
        };
        assert_eq!(s.version, Some(pre));
    });
    assert!(drawn(cx, "cv-version-note"));

    // Esc clears the search, then closes the list; the sheet stays.
    click(cx, "cv-version");
    cx.simulate_input("zzz");
    cx.run_until_parked();
    assert!(drawn(cx, "cv-version-no-match"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |app, _| {
        assert_eq!(app.picker.query, "");
        assert_eq!(app.picker.open, Some("cv-version"));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |app, _| {
        assert_eq!(app.picker.open, None);
        assert!(
            app.sheet.is_some(),
            "Esc in the list doesn't close the sheet"
        );
    });

    // ⌘Enter applies once the review is ready.
    focus_app(&view, cx);
    cx.simulate_keystrokes("secondary-enter");
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(app.sheet.is_none(), "⌘Enter didn't apply")
    });
    let text = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(text.contains("v2.0.0-rc.1"), "{text}");
}

// ---------------------------------------------------------------------------
// Trust (§9.5)

#[gpui::test]
fn trust_a_new_source_lists_every_file_as_new(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| {
        app.open_trust(&root, "example.com/acme/kit".into(), cx)
    });
    settle(cx);
    view.read_with(cx, |app, _| {
        let SheetKind::Trust(t) = &app.sheet.as_ref().unwrap().kind else {
            panic!("not Trust")
        };
        assert!(matches!(t.review, Load::Ready(_)), "{:?}", t.review);
        assert_eq!(t.from, None);
        assert_eq!(t.review_mode(), ReviewMode::AllNew);
        let rows: Vec<(String, String)> = t
            .review_rows()
            .into_iter()
            .map(|r| (r.name, r.text))
            .collect();
        assert_eq!(rows, [("oncall".to_owned(), "New".to_owned())]);
        assert!(t.blocking().is_empty());
        let files = &t.review.ready().unwrap().files;
        assert!(!files.is_empty(), "every file is listed");
    });
    // The list draws; its files open in the diff pane.
    assert!(drawn(cx, "cv-skill-oncall"));
    click(cx, "cv-show-skills/oncall");
    assert!(drawn(cx, "cv-file-skills/oncall/SKILL.md"));
}

#[gpui::test]
fn trust_copy_details_copies_and_says_copied(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    std::fs::remove_dir_all(&kit).unwrap();
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| {
        app.open_trust(&root, "example.com/acme/kit".into(), cx)
    });
    settle(cx);
    let (i, details) = view.read_with(cx, |app, _| {
        let SheetKind::Trust(t) = &app.sheet.as_ref().unwrap().kind else {
            panic!("not Trust")
        };
        let f = t.failure.clone().expect("download failed");
        assert!(
            f.message.contains("There's no Git repository at"),
            "{}",
            f.message
        );
        let i = f
            .steps
            .iter()
            .position(|s| *s == NextStep::CopyDetails)
            .expect("Copy Details offered");
        (i, f.details)
    });
    let sel = Box::leak(format!("trust-step-{i}").into_boxed_str());
    click(cx, sel);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(details)
    );
    view.read_with(cx, |app, _| {
        assert!(app.copied.is_some());
    });
}

// ---------------------------------------------------------------------------
// Teammate preview (§5.4.1)

#[gpui::test]
fn preview_hides_editing_and_its_toggle_follows_availability(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    focus_app(&view, cx);
    let available = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.is_action_available(&skillmod_app::actions::TogglePreview, cx)
        })
    };
    assert!(available(cx));
    let before = palette_labels(&view, cx);
    assert!(
        before.iter().any(|l| l.starts_with("Add Skills")),
        "{before:?}"
    );
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    let during = palette_labels(&view, cx);
    for edit in [
        "Add Skills",
        "Check for Updates",
        "Verify",
        "Undo",
        "Git Hooks",
    ] {
        assert!(
            !during.iter().any(|l| l.starts_with(edit)),
            "{edit} offered while previewing: {during:?}"
        );
    }
    assert!(during.contains(&"Stop Preview".to_owned()), "{during:?}");
    view.update(cx, |app, cx| app.stop_preview(cx));
    // Me everywhere has no preview: the menu item is disabled.
    view.update(cx, |app, cx| app.select(None, cx));
    settle(cx);
    focus_app(&view, cx);
    assert!(!available(cx));
}

#[gpui::test]
fn preview_says_why_a_source_couldnt_be_downloaded(cx: &mut TestAppContext) {
    let fx = fixture(true);
    std::fs::rename(fx.root.join("tools"), fx.root.join("tools-moved")).unwrap();
    remove_cache(&fx);
    let (view, cx) = open_consumer(cx, &fx);
    view.update(cx, |app, cx| app.start_preview(cx));
    settle(cx);
    let (errors, screen) = view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        (
            ws.preview.as_ref().unwrap().download_errors.clone(),
            app.current_screen().unwrap(),
        )
    });
    assert!(errors.contains_key(TOOLS), "{errors:?}");
    let row = screen
        .rows()
        .find(|r| r.status == RowStatus::WaitingForSync)
        .expect("the review row");
    assert_ne!(row.right, "Not downloaded yet");
    assert!(row.right.contains("tools"), "{}", row.right);
    assert_eq!(row.right_tone, Tone::Danger);
    assert!(
        row.a11y
            .contains(&row.right.trim_end_matches('.').to_lowercase()),
        "{} vs {}",
        row.a11y,
        row.right
    );
    assert!(
        screen.summary.second.contains("can't be checked"),
        "{}",
        screen.summary.second
    );
}

// ---------------------------------------------------------------------------
// Git hooks (§16.2)

fn hook(fx: &Fixture, name: &str) -> PathBuf {
    fx.consumer.join(".git/hooks").join(name)
}

#[gpui::test]
fn hooks_off_restores_a_hook_without_a_final_newline(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let mine = "#!/bin/sh\necho mine";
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
    view.update(cx, |app, cx| app.set_hooks(&root, true, false, cx));
    settle(cx);
    let merged = std::fs::read_to_string(hook(&fx, "post-merge")).unwrap();
    assert!(
        merged.starts_with("#!/bin/sh\necho mine\n# BEGIN skillmod"),
        "{merged}"
    );
    view.update(cx, |app, cx| app.set_hooks(&root, false, false, cx));
    settle(cx);
    assert_eq!(
        std::fs::read_to_string(hook(&fx, "post-merge")).unwrap(),
        mine
    );
}

#[gpui::test]
fn partly_installed_hooks_offer_repair(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx).unwrap();
    view.update(cx, |app, cx| app.set_hooks(&root, true, false, cx));
    settle(cx);
    std::fs::remove_file(hook(&fx, "post-merge")).unwrap();
    view.update(cx, |app, cx| app.load_hooks(&root, cx));
    settle(cx);
    let title = view.read_with(cx, |app, _| {
        skillmod_app::hooks::toggle_title(app.current_hooks_state())
    });
    assert_eq!(title, "Repair Git Hooks");
    assert!(palette_labels(&view, cx).contains(&"Repair Git Hooks".to_owned()));
    // Repair installs again.
    view.update(cx, |app, cx| app.toggle_current_hooks(cx));
    settle(cx);
    assert!(hook(&fx, "post-merge").exists());
}

// ---------------------------------------------------------------------------
// Cancelling sheet work

#[gpui::test]
fn closing_a_sheet_cancels_its_lookup(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_change_url(&root, TOOLS.into(), Layer::Repository, None, window, cx)
        })
    });
    cx.run_until_parked();
    let input = view.read_with(cx, |app, _| app.inputs.get("cu-url").cloned().unwrap());
    let other = fx.root.join("kit").to_string_lossy().into_owned();
    cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(other, window, cx)));
    let token = view.update(cx, |app, cx| {
        app.change_url_find(cx);
        app.sheet_tokens.last().map(|(_, t)| t.clone())
    });
    let token = token.expect("the lookup registered its token");
    assert!(!token.is_cancelled());
    focus_app(&view, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |app, _| assert!(app.sheet.is_none()));
    assert!(token.is_cancelled(), "Esc didn't cancel the lookup");
    settle(cx);
}

// ---------------------------------------------------------------------------
// Sync partly failed (§9.1)

#[gpui::test]
fn partly_failed_banner_details_and_show_all(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    for n in 1..=4 {
        write(
            &kit.join(format!("skills/oncall{n}/SKILL.md")),
            &format!("---\nname: oncall{n}\ndescription: Pages\n---\n"),
        );
    }
    git(&kit, &["add", "-A"]);
    git(&kit, &["commit", "-q", "-m", "more"]);
    // Four sources whose version doesn't exist: three lines and a
    // `and 1 more sources · Details…` line.
    let mut text = "skillmod 1\n\n".to_owned();
    for n in 1..=4 {
        text.push_str(&format!(
            "repo example.com/acme/gone{n} v1.0.0 from git \"{}\"\n",
            kit.display()
        ));
    }
    for n in 1..=4 {
        text.push_str(&format!(
            "map example.com/acme/gone{n} \"skills/oncall{n}\"\n"
        ));
    }
    write(&fx.consumer.join("skill.local.mod"), &text);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, false, cx));
    settle(cx);
    let failed = view.read_with(cx, |app, _| {
        app.failed_sources(app.current().unwrap()).len()
    });
    assert_eq!(failed, 4);
    assert!(drawn(cx, "banner-partly-failed"));
    // A sync the banner didn't start never makes it read Retrying….
    view.read_with(cx, |app, _| {
        assert_eq!(app.current().unwrap().retry_sync, None)
    });
    let more = view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        skillmod_app::banners::partial_banner(&app.failed_sources(ws), false, false)
            .and_then(|b| b.more)
    });
    assert_eq!(more.as_deref(), Some("and 1 more sources · Details…"));
    assert!(drawn(cx, "partial-line-2"), "third line");
    click(cx, "partial-more-details");
    view.read_with(cx, |app, _| assert!(app.activity_open));
    view.update(cx, |app, cx| {
        app.activity_open = false;
        cx.notify();
    });
    // Show Affected Skills, then Show All.
    click(cx, "partial-show");
    view.read_with(cx, |app, _| {
        let f = &app.current().unwrap().filter;
        assert_eq!(f.only_from, Some(OnlyFrom::PartlyFailed));
        assert_eq!(f.only.as_ref().map(|o| o.len()), Some(4));
    });
    click(cx, "partial-show");
    view.read_with(cx, |app, _| {
        let f = &app.current().unwrap().filter;
        assert_eq!(f.only, None);
        assert_eq!(f.only_from, None);
    });
    // Retry marks its own sync.
    click(cx, "partial-retry");
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        // The sync it started (it may have finished already).
        assert!(ws.retry_sync.is_some());
        assert!(ws.sync_running.is_none() || ws.retry_sync == ws.sync_running);
    });
    settle(cx);
}
