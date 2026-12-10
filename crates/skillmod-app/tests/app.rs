//! GPUI tests of the app's view state against real repositories (§19
//! acceptance items that don't need pixels): first launch, the effective
//! view grouping and copy, turn off + undo, external edits never
//! overwritten, shortcuts, plain-words copy.

mod common;

use common::*;
use gpui::TestAppContext;
use skillmod_app::app::Intent;
use skillmod_app::inspector::UiAction;
use skillmod_app::model::{GroupKind, RowStatus};
use skillmod_app::sheets::SheetKind;
use skillmod_core::store::Layer;

#[gpui::test]
fn first_launch_shows_welcome_and_saves_agents(cx: &mut TestAppContext) {
    let fx = fixture(false);
    let (view, cx) = open(cx, &fx);
    let settings = fx.skillmod.dirs().settings_file();
    view.read_with(cx, |app, _| {
        let sheet = app.sheet.as_ref().expect("welcome sheet");
        let SheetKind::Welcome { step, agents, .. } = &sheet.kind else {
            panic!("not welcome")
        };
        assert_eq!(*step, 1);
        // Claude Code's folder exists in the fixture home: pre-checked.
        assert!(
            agents
                .iter()
                .any(|(id, found, checked)| *id == "claude" && *found && *checked)
        );
        assert!(
            agents
                .iter()
                .any(|(id, _, checked)| *id == "codex" && !*checked)
        );
    });
    // Quitting before Continue brings the welcome back (core may already
    // have created settings.toml by reading it).
    assert!(app_prefs(&fx).welcome_pending);
    view.update(cx, |app, cx| app.welcome_continue(cx));
    settle(cx);
    assert!(settings.exists());
    assert!(!app_prefs(&fx).welcome_pending);
    view.read_with(cx, |app, _| {
        assert_eq!(
            app.enabled.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec!["claude"]
        );
        let Some(SheetKind::Welcome { step, .. }) = app.sheet.as_ref().map(|s| &s.kind) else {
            panic!()
        };
        assert_eq!(*step, 2);
    });
    view.update(cx, |app, cx| app.welcome_skip(cx));
    view.read_with(cx, |app, _| {
        assert!(app.sheet.is_none());
        assert_eq!(app.selected, None, "Skip for Now opens Me everywhere");
    });
}

#[gpui::test]
fn repository_view_groups_copy_and_plain_words(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        let screen = app.current_screen().expect("screen");
        assert_eq!(
            screen.summary.first,
            "Claude Code loads 1 skill in product."
        );
        let team = screen
            .groups
            .iter()
            .find(|g| g.kind == GroupKind::Team)
            .expect("team group");
        let review = team
            .rows
            .iter()
            .find(|r| r.name == "review")
            .expect("review row");
        assert_eq!(review.status, RowStatus::Loaded);
        assert_eq!(review.right, "acme/tools v1.0.0");
        // Committed and synced: no sync prompt and no not-committed state.
        let ws = app.current().unwrap();
        assert_eq!(ws.data.as_ref().unwrap().not_committed, Some(false));
        assert!(!ws.data.as_ref().unwrap().needs_sync);
        // §17.12: no jargon as primary labels anywhere on the screen.
        let mut texts = vec![screen.summary.first.clone(), screen.summary.second.clone()];
        for g in &screen.groups {
            texts.push(g.kind.title().to_owned());
            texts.push(g.secondary.clone());
            for r in &g.rows {
                texts.push(r.right.clone());
                texts.push(r.a11y.clone());
                if let Some(m) = app.inspector_for(ws, r) {
                    texts.push(m.card.title.clone());
                    texts.extend(m.card.body.clone());
                    texts.extend(m.actions.iter().map(|a| a.label.clone()));
                }
            }
        }
        for t in texts {
            let lower = t.to_lowercase();
            for banned in ["projection", "overlay", "pseudo-version", "layer"] {
                assert!(!lower.contains(banned), "jargon {banned:?} in {t:?}");
            }
        }
    });
}

#[gpui::test]
fn turn_off_writes_local_file_and_undo_restores_it(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    // Select review; the selection must survive its status change.
    view.update(cx, |app, cx| {
        let key = app
            .current_screen()
            .unwrap()
            .rows()
            .find(|r| r.name == "review")
            .unwrap()
            .key
            .clone();
        app.select_row(Some(key), cx);
    });
    view.update_in(cx, |app, window, cx| {
        app.perform(
            UiAction::TurnOff {
                name: "review".into(),
            },
            window,
            cx,
        )
    });
    settle(cx);
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        let selected = ws.selected.clone().expect("still selected");
        let row = app
            .current_screen()
            .unwrap()
            .rows()
            .find(|r| r.key == selected)
            .cloned()
            .expect("selected row is listed");
        assert_eq!(row.name, "review");
        assert_eq!(row.status, RowStatus::TurnedOff);
    });
    let local = fx.consumer.join("skill.local.mod");
    assert!(
        std::fs::read_to_string(&local)
            .unwrap()
            .contains("disable review")
    );
    view.read_with(cx, |app, _| {
        assert!(app.toasts.iter().any(|t| t.text
            == "Turned off review for you in this repository (all your agents). Your team still has it."));
        let screen = app.current_screen().unwrap();
        let row = screen.rows().find(|r| r.name == "review").unwrap();
        assert_eq!(row.status, RowStatus::TurnedOff);
        assert_eq!(app.current().unwrap().undo.last().unwrap().label, "Turn off review for you");
    });
    // The team file was not touched.
    assert!(
        !std::fs::read_to_string(fx.consumer.join("skill.mod"))
            .unwrap()
            .contains("disable")
    );
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    let text = std::fs::read_to_string(&local).unwrap_or_default();
    assert!(
        !text.contains("disable review"),
        "undo restores the file: {text}"
    );
    view.read_with(cx, |app, _| {
        assert!(
            app.toasts
                .iter()
                .any(|t| t.text == "Undid: Turn off review for you.")
        );
        assert_eq!(app.current().unwrap().redo.len(), 1);
    });
}

#[gpui::test]
fn external_edit_is_never_overwritten(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    // Someone edits skill.mod after the app read it.
    let team = fx.consumer.join("skill.mod");
    let edited = format!(
        "{}\n// edited by hand\n",
        std::fs::read_to_string(&team).unwrap()
    );
    std::fs::write(&team, &edited).unwrap();
    view.update(cx, |app, cx| {
        app.run_intent(
            &root,
            Intent::Remove {
                name: "review".into(),
                layer: Layer::Repository,
            },
            cx,
        )
    });
    settle(cx);
    assert_eq!(
        std::fs::read_to_string(&team).unwrap(),
        edited,
        "nothing saved"
    );
    view.read_with(cx, |app, _| {
        let sheet = app.sheet.as_ref().expect("conflict sheet");
        assert!(matches!(sheet.kind, SheetKind::Conflict { .. }));
    });
}

#[gpui::test]
fn shortcuts_open_palette_and_switch_tabs(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    cx.simulate_keystrokes("secondary-alt-2");
    view.read_with(cx, |app, _| {
        assert_eq!(
            app.current().unwrap().tab,
            skillmod_app::prefs::Tab::Sources
        )
    });
    cx.simulate_keystrokes("secondary-alt-1");
    view.read_with(cx, |app, _| {
        assert_eq!(app.current().unwrap().tab, skillmod_app::prefs::Tab::Skills)
    });
    cx.simulate_keystrokes("secondary-k");
    view.read_with(cx, |app, _| assert!(app.palette_open));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |app, _| assert!(!app.palette_open));
    cx.simulate_keystrokes("secondary-shift-m");
    view.read_with(cx, |app, _| assert_eq!(app.selected, None));
}

#[gpui::test]
fn typing_in_text_fields_is_never_taken_by_list_shortcuts(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    cx.simulate_keystrokes("secondary-f");
    settle(cx);
    cx.simulate_keystrokes("o n space c a l l");
    settle(cx);
    view.read_with(cx, |app, cx| {
        assert_eq!(app.filter_input.read(cx).value().to_string(), "on call");
        assert_eq!(app.current().unwrap().filter.query, "on call");
    });
    cx.simulate_keystrokes("space");
    settle(cx);
    view.read_with(cx, |app, cx| {
        let value = app.filter_input.read(cx).value().to_string();
        assert_eq!(value, "on call ");
    });
    // The palette field moves the palette selection with the arrows.
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("secondary-k");
    settle(cx);
    cx.simulate_keystrokes("down down up");
    view.read_with(cx, |app, _| assert_eq!(app.palette_index, 1));
    cx.simulate_input("sync now");
    settle(cx);
    view.read_with(cx, |app, cx| {
        assert!(app.palette_open);
        assert_eq!(app.palette_input.read(cx).value().to_string(), "sync now");
    });
}

#[gpui::test]
fn only_me_here_add_from_a_team_source_writes_only_map_lines(cx: &mut TestAppContext) {
    let fx = fixture(true);
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    let team_sum = std::fs::read_to_string(fx.consumer.join("skill.sum")).unwrap();
    view.update(cx, |app, cx| {
        app.run_intent(
            &root,
            Intent::Get {
                repo: "example.com/acme/tools".into(),
                query: "v1.0.0".into(),
                git: None,
                dirs: vec!["skills/lint".into()],
                names: vec!["lint".into()],
                layer: Layer::Local,
                change_version: false,
                map_only: true,
            },
            cx,
        )
    });
    settle(cx);
    let local = std::fs::read_to_string(fx.consumer.join("skill.local.mod")).unwrap();
    assert!(
        local.contains("map example.com/acme/tools \"skills/lint\""),
        "{local}"
    );
    assert!(!local.contains("repo "), "{local}");
    assert!(!fx.consumer.join("skill.local.sum").exists());
    assert_eq!(
        std::fs::read_to_string(fx.consumer.join("skill.sum")).unwrap(),
        team_sum
    );
    // Undo restores the local file.
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    let local = std::fs::read_to_string(fx.consumer.join("skill.local.mod")).unwrap_or_default();
    assert!(!local.contains("skills/lint"), "{local}");
}

#[gpui::test]
fn add_to_team_creates_skill_mod_and_says_what_to_commit(cx: &mut TestAppContext) {
    let fx = fixture(true);
    // A second repository without skill.mod.
    let other = fx.root.join("other");
    git(&fx.root, &["init", "-q", "other"]);
    fx.skillmod.add_watched_repository(&other).unwrap();
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&other).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    let source = fx.root.join("tools").to_string_lossy().into_owned();
    view.update(cx, |app, cx| {
        app.run_intent(
            &root,
            Intent::Get {
                repo: "example.com/acme/tools".into(),
                query: "v1.0.0".into(),
                git: Some(source),
                dirs: vec!["skills/lint".into()],
                names: vec!["lint".into()],
                layer: Layer::Repository,
                change_version: false,
                map_only: false,
            },
            cx,
        )
    });
    settle(cx);
    let text = std::fs::read_to_string(other.join("skill.mod")).expect("skill.mod created");
    assert!(text.contains("skills/lint"));
    view.read_with(cx, |app, _| {
        let toast = app
            .toasts
            .iter()
            .find(|t| t.text.starts_with("Added lint to Team."))
            .expect("toast");
        assert!(
            toast
                .text
                .contains("after you commit skill.mod and skill.sum")
        );
        assert!(!toast.text.to_lowercase().contains("shared"));
    });
    // One undo removes the whole change, including the new file.
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    assert!(
        !other.join("skill.mod").exists()
            || !std::fs::read_to_string(other.join("skill.mod"))
                .unwrap()
                .contains("lint")
    );
}

#[gpui::test]
fn automatic_sync_never_writes_committed_sum(cx: &mut TestAppContext) {
    let fx = fixture(true);
    // A teammate committed skill.mod without skill.sum (§9.5).
    git(&fx.consumer, &["rm", "-q", "skill.sum"]);
    git(&fx.consumer, &["commit", "-q", "-m", "drop sum"]);
    let sum = fx.consumer.join("skill.sum");
    // A fresh clone: nothing placed yet.
    let _ = std::fs::remove_dir_all(fx.consumer.join(".claude/skills"));
    let (view, cx) = open(cx, &fx);
    let root = Some(std::fs::canonicalize(&fx.consumer).unwrap());
    view.update(cx, |app, cx| app.select(root.clone(), cx));
    settle(cx);
    view.update(cx, |app, cx| app.sync(&root, true, cx));
    settle(cx);
    assert!(!sum.exists(), "an automatic sync wrote skill.sum");
    view.read_with(cx, |app, _| {
        let screen = app.current_screen().unwrap();
        let review = screen.rows().find(|r| r.name == "review").unwrap();
        assert_eq!(review.status, RowStatus::WaitingForOk);
    });
}
