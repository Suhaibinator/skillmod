//! Regression tests for the bug-fix sweep: checksums after team edits
//! (§9.5, decision 26), Trust recording only the reviewed version, external
//! edits during a sync (F18), Change Version review races, the teammate
//! preview and reloads, a repository missing at launch, the undo-conflict
//! diff (F17), and the text scale in ui.json (§12.2).

mod common;

use std::path::{Path, PathBuf};
use std::time::Instant;

use common::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use skillmod_app::app::{Intent, SkillmodApp};
use skillmod_app::sheets::{Load, SheetKind};
use skillmod_core::store::Layer;
use skillmod_core::{WatchEvent, WatchTarget};

const TOOLS: &str = "example.com/acme/tools";
const KIT: &str = "example.com/acme/kit";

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

/// `kit` with `oncall` tagged v0.4.1 and v0.5.0.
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
    write(
        &kit.join("skills/oncall/SKILL.md"),
        "---\nname: oncall\ndescription: Pages people at night\n---\n",
    );
    git(&kit, &["commit", "-q", "-am", "v0.5.0"]);
    git(&kit, &["tag", "v0.5.0"]);
    kit
}

/// A teammate added `kit` to the team's skill.mod without a checksum.
fn new_team_source(fx: &Fixture, kit: &Path) {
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

fn add_lint_to_team() -> Intent {
    Intent::Get {
        repo: TOOLS.into(),
        query: "v1.0.0".into(),
        git: None,
        dirs: vec!["skills/lint".into()],
        names: vec!["lint".into()],
        layer: Layer::Repository,
        change_version: false,
        map_only: true,
    }
}

fn sum(fx: &Fixture) -> String {
    std::fs::read_to_string(fx.consumer.join("skill.sum")).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// §9.5: an unrelated team edit never trusts another source.

#[gpui::test]
fn team_edit_and_its_undo_never_record_another_sources_checksum(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    assert!(!sum(&fx).contains(KIT), "{}", sum(&fx));

    view.update(cx, |app, cx| app.run_intent(&root, add_lint_to_team(), cx));
    settle(cx);
    let team = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(team.contains("skills/lint"), "{team}");
    assert!(
        !sum(&fx).contains(KIT),
        "adding lint trusted kit: {}",
        sum(&fx)
    );
    view.read_with(cx, |app, _| {
        let ws = app.ws(&root).unwrap();
        assert_eq!(app.waiting_sources(ws).len(), 1, "kit still waits");
    });

    // Undo and redo of the edit don't either.
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    assert!(!sum(&fx).contains(KIT), "undo trusted kit: {}", sum(&fx));
    view.update(cx, |app, cx| app.redo(cx));
    settle(cx);
    assert!(!sum(&fx).contains(KIT), "redo trusted kit: {}", sum(&fx));
}

// ---------------------------------------------------------------------------
// §9.5: Trust records only the version the user reviewed.

#[gpui::test]
fn trust_never_records_a_version_the_sheet_did_not_review(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.open_trust(&root, KIT.into(), cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let SheetKind::Trust(t) = &app.sheet.as_ref().unwrap().kind else {
            panic!("not Trust")
        };
        assert_eq!(t.version, "v0.4.1");
        assert!(matches!(t.review, Load::Ready(_)), "{:?}", t.review);
    });

    // A git pull moves kit to v0.5.0 while the sheet is open.
    let team = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    write(
        &fx.consumer.join("skill.mod"),
        &team.replace("acme/kit v0.4.1", "acme/kit v0.5.0"),
    );
    view.update(cx, |app, cx| app.reload(&root, false, cx));
    settle(cx);
    let trust_version = |view: &Entity<SkillmodApp>, cx: &mut VisualTestContext| {
        view.read_with(cx, |app, _| {
            let SheetKind::Trust(t) = &app.sheet.as_ref().expect("sheet").kind else {
                panic!("not Trust")
            };
            (
                t.version.clone(),
                t.review.ready().map(|d| d.to.version.to_string()),
            )
        })
    };
    // The strip shows; even if it didn't (the edit landed while the app
    // wrote), `Trust` never records v0.5.0 on the v0.4.1 review.
    view.update(cx, |app, cx| {
        let sheet = app.sheet.as_mut().unwrap();
        assert_eq!(sheet.stale.as_deref(), Some("skill.mod"));
        sheet.stale = None;
        app.trust_commit(cx);
    });
    settle(cx);
    assert!(
        !sum(&fx).contains("acme/kit"),
        "recorded a version the sheet didn't show: {}",
        sum(&fx)
    );
    // The sheet reviews what skill.mod declares now; trusting records it.
    assert_eq!(
        trust_version(&view, cx),
        ("v0.5.0".to_owned(), Some("v0.5.0".to_owned()))
    );
    view.update(cx, |app, cx| app.trust_commit(cx));
    settle(cx);
    assert!(sum(&fx).contains("acme/kit v0.5.0"), "{}", sum(&fx));
}

#[gpui::test]
fn trust_sheet_reload_reviews_the_declared_version(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.open_trust(&root, KIT.into(), cx));
    settle(cx);
    let team = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    write(
        &fx.consumer.join("skill.mod"),
        &team.replace("acme/kit v0.4.1", "acme/kit v0.5.0"),
    );
    view.update(cx, |app, cx| app.reload(&root, false, cx));
    settle(cx);
    view.update(cx, |app, cx| app.sheet_reload(cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let sheet = app.sheet.as_ref().expect("sheet");
        assert_eq!(sheet.stale, None);
        let SheetKind::Trust(t) = &sheet.kind else {
            panic!("not Trust")
        };
        assert_eq!(t.version, "v0.5.0");
        let d = t.review.ready().expect("review");
        assert_eq!(d.to.version.to_string(), "v0.5.0");
    });
}

// ---------------------------------------------------------------------------
// F18: an external edit right after a sync is still an external edit.

#[gpui::test]
fn external_edit_just_after_a_sync_marks_the_sheet_and_toasts(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let kit = kit(&fx);
    new_team_source(&fx, &kit);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.open_trust(&root, KIT.into(), cx));
    settle(cx);

    // A sync has just finished, then someone edits skill.mod.
    view.update(cx, |app, _| {
        app.ws_mut(&root).unwrap().last_self_write = Some(Instant::now());
    });
    let team = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    write(
        &fx.consumer.join("skill.mod"),
        &team.replace("acme/kit v0.4.1", "acme/kit v0.5.0"),
    );
    let path = std::fs::canonicalize(fx.consumer.join("skill.mod")).unwrap();
    view.update(cx, |app, cx| {
        app.on_watch_event(
            WatchEvent {
                target: WatchTarget::Repository(root.clone().unwrap()),
                paths: vec![path.clone()],
            },
            cx,
        )
    });
    view.read_with(cx, |app, _| {
        assert!(
            app.toasts
                .iter()
                .any(|t| t.text == "skill.mod changed outside Skillmod. View updated."),
            "{:?}",
            app.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
        );
    });
    settle(cx);
    view.read_with(cx, |app, _| {
        assert_eq!(
            app.sheet.as_ref().unwrap().stale.as_deref(),
            Some("skill.mod")
        );
    });

    // The app's own edit is not "outside Skillmod".
    view.update(cx, |app, cx| {
        app.close_sheet();
        app.toasts.clear();
        app.run_intent(&root, add_lint_to_team(), cx);
    });
    settle(cx);
    view.update(cx, |app, cx| {
        app.toasts.clear();
        app.ws_mut(&root).unwrap().last_self_write = None;
        app.on_watch_event(
            WatchEvent {
                target: WatchTarget::Repository(root.clone().unwrap()),
                paths: vec![path.clone()],
            },
            cx,
        )
    });
    view.read_with(cx, |app, _| {
        assert!(
            !app.toasts
                .iter()
                .any(|t| t.text.contains("outside Skillmod")),
            "{:?}",
            app.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
        );
    });
    settle(cx);
}

// ---------------------------------------------------------------------------
// §8.2: the review always belongs to the chosen version.

#[gpui::test]
fn change_version_review_follows_the_last_pick(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let tools = fx.root.join("tools");
    std::fs::remove_dir_all(tools.join("skills/review")).unwrap();
    git(&tools, &["add", "-A"]);
    git(&tools, &["commit", "-q", "-m", "drop review"]);
    git(&tools, &["tag", "v1.1.0"]);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    for round in 0..4 {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.close_sheet();
                app.open_change_version(&root, TOOLS.into(), Layer::Repository, None, window, cx)
            })
        });
        settle(cx);
        let (old, new) = view.read_with(cx, |app, _| {
            let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().unwrap().kind else {
                panic!("not Change Version")
            };
            let options = s.versions.ready().expect("versions");
            (
                options.iter().position(|o| o.query == "v1.0.0").unwrap(),
                options.iter().position(|o| o.query == "v1.1.0").unwrap(),
            )
        });
        // v1.1.0 needs a download (slow); v1.0.0 is cached (fast).
        view.update(cx, |app, cx| {
            app.change_version_pick(new, cx);
            app.change_version_pick(old, cx);
            app.change_version_pick(new, cx);
            app.change_version_pick(old, cx);
        });
        settle(cx);
        view.read_with(cx, |app, _| {
            let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().unwrap().kind else {
                panic!("not Change Version")
            };
            assert_eq!(s.chosen().unwrap().query, "v1.0.0");
            let d = s.review.ready().expect("review");
            assert_eq!(d.to.version.to_string(), "v1.0.0", "round {round}");
        });
        // And the other way round: the blocking problem shows.
        view.update(cx, |app, cx| {
            app.change_version_pick(old, cx);
            app.change_version_pick(new, cx);
        });
        settle(cx);
        view.read_with(cx, |app, _| {
            let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().unwrap().kind else {
                panic!("not Change Version")
            };
            let d = s.review.ready().expect("review");
            assert_eq!(d.to.version.to_string(), "v1.1.0", "round {round}");
            assert!(!s.blocking().is_empty(), "round {round}");
        });
    }
}

// ---------------------------------------------------------------------------
// §5.4.1: the teammate preview doesn't drop a reload.

#[gpui::test]
fn starting_and_stopping_the_preview_keeps_a_running_reload(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| {
        app.reload(&root, false, cx);
        app.start_preview(cx);
    });
    settle(cx);
    view.read_with(cx, |app, _| {
        let ws = app.ws(&root).unwrap();
        assert!(ws.preview.is_some());
        assert!(!ws.loading, "the reload's result was dropped");
    });
    view.update(cx, |app, cx| {
        app.reload(&root, false, cx);
        app.stop_preview(cx);
    });
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(!app.ws(&root).unwrap().loading);
    });
}

// ---------------------------------------------------------------------------
// §5.9: a repository missing at launch comes back.

#[gpui::test]
fn repository_missing_at_launch_recovers_when_it_returns(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let away = fx.root.join("product-away");
    std::fs::rename(&fx.consumer, &away).unwrap();
    let (view, cx) = open(cx, &fx);
    let root = Some(fx.consumer.clone());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    view.read_with(cx, |app, _| assert!(app.ws(&root).unwrap().missing));
    std::fs::rename(&away, &fx.consumer).unwrap();
    view.update(cx, |app, cx| app.reload(&root, false, cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let ws = app.ws(&root).unwrap();
        assert!(!ws.missing);
        assert!(ws.workspace.is_some());
        assert!(ws.data.is_some());
    });
}

// ---------------------------------------------------------------------------
// F17: Show What Changed compares with what the app wrote.

#[gpui::test]
fn undo_conflict_diff_starts_from_the_apps_own_text(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.run_intent(&root, add_lint_to_team(), cx));
    settle(cx);
    let ours = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    let theirs = format!("{ours}\nmap example.com/acme/tools \"skills/extra\"\n");
    write(&fx.consumer.join("skill.mod"), &theirs);
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let SheetKind::UndoConflict { before, after, .. } = &app.sheet.as_ref().unwrap().kind
        else {
            panic!("not the undo conflict")
        };
        assert_eq!(before, &ours);
        assert_eq!(after, &theirs);
    });
}

// ---------------------------------------------------------------------------
// §12.2: the text scale is one of the steps.

#[test]
fn text_scale_from_ui_json_is_one_of_the_steps() {
    let tmp = tempfile::tempdir().unwrap();
    let path = skillmod_app::prefs::Prefs::path(tmp.path());
    for (stored, expect) in [
        ("0", 0.85),
        ("5", 1.5),
        ("-3", 0.85),
        ("1.14", 1.15),
        ("1.0", 1.0),
    ] {
        write(&path, &format!("{{\"text_scale\": {stored}}}"));
        let prefs = skillmod_app::prefs::Prefs::load(tmp.path());
        assert!(
            (prefs.text_scale - expect).abs() < 1e-6,
            "{stored} → {}",
            prefs.text_scale
        );
    }
}
