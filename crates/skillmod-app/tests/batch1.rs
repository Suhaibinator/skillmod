//! GPUI tests for UX revision 4, batch 1: per-source trust (§9.5), offline
//! and partial-failure banners (§9.1), Change Git URL (§8.8), the agent copy
//! for new source kinds (§5.5), and the pane decisions 21, 22 and 25.

mod common;

use std::path::PathBuf;

use common::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use skillmod_app::app::SkillmodApp;
use skillmod_app::gitcopy::NextStep;
use skillmod_app::model::{GroupKind, RowStatus};
use skillmod_app::sheets::{Load, SheetKind};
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

/// Whether an element with the selector has been painted. GPUI's test map
/// of debug bounds isn't cleared between frames, so a `false` only proves
/// absence before the element was ever drawn; later absence is checked on
/// the app's state.
fn drawn(cx: &mut VisualTestContext, sel: &'static str) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds(sel).is_some()
}

fn row_status(
    view: &Entity<SkillmodApp>,
    cx: &mut VisualTestContext,
    name: &str,
) -> (RowStatus, String) {
    view.read_with(cx, |app, _| {
        let screen = app.current_screen().expect("screen");
        let row = screen
            .rows()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("no row {name}"));
        (row.status.clone(), row.right.clone())
    })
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

/// A teammate committed skill.mod with two sources and no skill.sum.
fn two_untrusted(fx: &Fixture) {
    let kit = kit(fx);
    let tools = fx.root.join("tools");
    write(
        &fx.consumer.join("skill.mod"),
        &format!(
            "skillmod 1\n\nrepo {TOOLS} v1.0.0 from git \"{}\"\nrepo example.com/acme/kit v0.4.1 from git \"{}\"\n\nmap {TOOLS} \"skills/review\"\nmap example.com/acme/kit \"skills/oncall\"\n",
            tools.display(),
            kit.display()
        ),
    );
    let _ = std::fs::remove_file(fx.consumer.join("skill.sum"));
    git(&fx.consumer, &["add", "-A"]);
    git(&fx.consumer, &["commit", "-q", "-m", "teammate"]);
}

#[gpui::test]
fn trust_is_one_source_at_a_time(cx: &mut TestAppContext) {
    // Checklist 35, 36, 109, 110, 111, 112; decision 26.
    let fx = fixture(true);
    two_untrusted(&fx);
    let sum = fx.consumer.join("skill.sum");
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, true, cx));
    settle(cx);
    assert!(!sum.exists(), "an automatic sync wrote skill.sum");
    assert_eq!(row_status(&view, cx, "review").0, RowStatus::WaitingForOk);
    assert_eq!(row_status(&view, cx, "oncall").0, RowStatus::WaitingForOk);
    // The banner lists each source with its own Trust…; no Trust All.
    assert!(drawn(cx, "banner-checksum"));
    assert!(drawn(cx, "checksum-line-0"));
    assert!(drawn(cx, "checksum-line-1"));
    let labels: Vec<String> = view.read_with(cx, |app, _| {
        app.palette_items("trust")
            .into_iter()
            .filter_map(|i| match i {
                PaletteItem::Action { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    });
    assert!(
        labels.contains(&"Trust acme/tools v1.0.0…".to_owned()),
        "{labels:?}"
    );
    assert!(
        labels.contains(&"Trust acme/kit v0.4.1…".to_owned()),
        "{labels:?}"
    );
    assert!(!labels.iter().any(|l| l.contains("All")), "{labels:?}");

    // Opening the sheet downloads and compares; nothing is written.
    view.update(cx, |app, cx| app.open_trust(&root, TOOLS.into(), cx));
    settle(cx);
    assert!(!sum.exists(), "opening the trust sheet wrote skill.sum");
    view.read_with(cx, |app, _| {
        let SheetKind::Trust(t) = &app.sheet.as_ref().expect("sheet").kind else {
            panic!("not the trust sheet")
        };
        assert!(matches!(t.review, Load::Ready(_)), "{:?}", t.review);
        assert!(
            t.hash.as_deref().is_some_and(|h| h.starts_with("h1:")),
            "{:?}",
            t.hash
        );
        assert_eq!(t.others, vec!["acme/kit v0.4.1".to_owned()]);
        // A source new to skill.mod (no checksum at HEAD).
        assert_eq!(t.from, None);
    });
    assert!(drawn(cx, "trust-sum-line"));

    view.update(cx, |app, cx| app.trust_commit(cx));
    settle(cx);
    let text = std::fs::read_to_string(&sum).expect("skill.sum written");
    assert!(text.contains(TOOLS), "{text}");
    assert!(
        !text.contains("acme/kit"),
        "trusting one recorded another: {text}"
    );
    assert_eq!(row_status(&view, cx, "review").0, RowStatus::Loaded);
    assert_eq!(row_status(&view, cx, "oncall").0, RowStatus::WaitingForOk);
    view.read_with(cx, |app, _| {
        assert!(app.sheet.is_none());
        let ws = app.current().unwrap();
        assert_eq!(ws.undo.last().unwrap().label, "Trust acme/tools v1.0.0");
        assert!(app.toasts.iter().any(|t| t.text
            == "Recorded the checksum for acme/tools v1.0.0 in skill.sum. Commit it so teammates get the same verified content."));
    });
    let waiting: Vec<String> = view.read_with(cx, |app, _| {
        app.waiting_sources(app.current().unwrap())
            .into_iter()
            .map(|w| w.repo)
            .collect()
    });
    assert_eq!(waiting, vec!["example.com/acme/kit".to_owned()]);
    assert!(drawn(cx, "checksum-line-0"));

    // Undo removes exactly that line; the skill waits again.
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    let text = std::fs::read_to_string(&sum).unwrap_or_default();
    assert!(!text.contains(TOOLS), "{text}");
    assert_eq!(row_status(&view, cx, "review").0, RowStatus::WaitingForOk);
}

#[gpui::test]
fn trust_sheet_says_nothing_to_do_after_an_external_record(cx: &mut TestAppContext) {
    // §9.5 External change.
    let fx = fixture(true);
    git(&fx.consumer, &["rm", "-q", "skill.sum"]);
    git(&fx.consumer, &["commit", "-q", "-m", "drop sum"]);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, true, cx));
    settle(cx);
    view.update(cx, |app, cx| app.open_trust(&root, TOOLS.into(), cx));
    settle(cx);
    assert!(!drawn(cx, "trust-nothing-to-do"));
    // A git pull brings the teammate's skill.sum.
    git(
        &fx.consumer,
        &["checkout", "-q", "HEAD~1", "--", "skill.sum"],
    );
    view.update(cx, |app, cx| app.reload(&root, false, cx));
    settle(cx);
    assert!(drawn(cx, "trust-nothing-to-do"));
}

/// Declares an extra source in skill.local.mod (owned by this user, so
/// syncs aren't frozen for it).
fn local_source(fx: &Fixture, url: &str) {
    write(
        &fx.consumer.join("skill.local.mod"),
        &format!(
            "skillmod 1\n\nrepo example.com/acme/gone v1.0.0 from git \"{url}\"\n\nmap example.com/acme/gone \"skills/oncall\"\n"
        ),
    );
}

#[gpui::test]
fn offline_waits_instead_of_failing(cx: &mut TestAppContext) {
    // Checklist 113, 114, 116.
    let fx = fixture(true);
    local_source(&fx, "https://127.0.0.1:1/gone.git");
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, false, cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(app.offline, "no connection wasn't noticed");
        let ws = app.current().unwrap();
        assert_eq!(app.waiting_for_connection(ws), 1);
        assert!(ws.failure().is_none(), "offline isn't a whole-sync failure");
    });
    // One info line, no failure banner; the rest is placed.
    assert!(drawn(cx, "banner-offline"));
    assert!(!drawn(cx, "banner-partly-failed"));
    assert!(!drawn(cx, "banner-sync-failed"));
    let (status, right) = row_status(&view, cx, "oncall");
    assert_eq!(status, RowStatus::WaitingForSync);
    assert_eq!(right, "Waiting for sync · needs a connection to download");
    assert_eq!(row_status(&view, cx, "review").0, RowStatus::Loaded);
    view.read_with(cx, |app, _| {
        let ws = app.current().unwrap();
        assert_eq!(
            skillmod_app::banners::offline_header(app.waiting_for_connection(ws)),
            "Offline — 1 skill waits for a connection"
        );
    });
}

#[gpui::test]
fn partly_failed_sync_places_the_rest(cx: &mut TestAppContext) {
    // Checklist 115.
    let fx = fixture(true);
    // A reachable repository without the declared version.
    let kit = kit(&fx);
    local_source(&fx, &kit.to_string_lossy());
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    view.update(cx, |app, cx| app.sync(&root, false, cx));
    settle(cx);
    view.read_with(cx, |app, _| {
        assert!(!app.offline);
        let ws = app.current().unwrap();
        let failed = app.failed_sources(ws);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(failed[0].repo, "example.com/acme/gone");
    });
    assert!(drawn(cx, "banner-partly-failed"));
    assert!(drawn(cx, "partial-line-0"));
    assert!(!drawn(cx, "banner-offline"));
    let (status, right) = row_status(&view, cx, "oncall");
    assert_eq!(status, RowStatus::CouldntBePlaced, "{right}");
    assert!(right.starts_with("Couldn't be placed · "), "{right}");
    assert_eq!(row_status(&view, cx, "review").0, RowStatus::Loaded);
    // Show Affected Skills filters to them.
    view.update(cx, |app, cx| {
        let names = app
            .failed_sources(app.current().unwrap())
            .into_iter()
            .flat_map(|f| f.names)
            .collect();
        app.current_mut().unwrap().filter.only = Some(names);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |app, _| {
        let screen = app.current_screen().unwrap();
        let names: Vec<String> = screen.rows().map(|r| r.name.clone()).collect();
        assert_eq!(names, vec!["oncall".to_owned()]);
    });
}

/// A fork of `tools` with v1.1.0 (review changed).
fn fork(fx: &Fixture) -> PathBuf {
    let fork = fx.root.join("fork");
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            &fx.root.join("tools").to_string_lossy(),
            "fork",
        ],
    );
    write(
        &fork.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Reviews diffs, better\n---\n",
    );
    git(&fork, &["commit", "-q", "-am", "better"]);
    git(&fork, &["tag", "v1.1.0"]);
    fork
}

fn set_input(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext, key: &str, text: &str) {
    let input = view.read_with(cx, |app, _| app.inputs.get(key).cloned().expect("input"));
    cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx)));
    cx.run_until_parked();
}

fn cu_sheet<R>(
    view: &Entity<SkillmodApp>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&skillmod_app::sheets::ChangeVersionSheet) -> R,
) -> R {
    view.read_with(cx, |app, _| {
        let SheetKind::ChangeVersion(s) = &app.sheet.as_ref().expect("sheet").kind else {
            panic!("not Change Git URL")
        };
        f(s)
    })
}

fn pick(view: &Entity<SkillmodApp>, cx: &mut VisualTestContext, version: &str) {
    let i = cu_sheet(view, cx, |s| {
        s.versions
            .ready()
            .expect("versions")
            .iter()
            .position(|o| o.query == version)
            .expect("version listed")
    });
    view.update(cx, |app, cx| app.change_version_pick(i, cx));
    settle(cx);
}

#[gpui::test]
fn change_git_url_switches_to_a_fork(cx: &mut TestAppContext) {
    // Checklist 61, 101, 102, 103, 104, 105.
    let fx = fixture(true);
    let fork = fork(&fx);
    let fork_url = fork.to_string_lossy().into_owned();
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    let r = root.clone();
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_change_url(&r, TOOLS.into(), Layer::Repository, None, window, cx)
        })
    });
    cx.run_until_parked();
    cu_sheet(&view, cx, |s| {
        assert!(s.change_url.is_some());
        assert!(matches!(s.versions, Load::Idle));
    });
    // The current URL is refused before any lookup.
    let current = fx.root.join("tools").to_string_lossy().into_owned();
    set_input(&view, cx, "cu-url", &current);
    view.update(cx, |app, cx| app.change_url_find(cx));
    settle(cx);
    cu_sheet(&view, cx, |s| {
        let c = s.change_url.as_ref().unwrap();
        assert_eq!(c.check.as_deref(), Some("That's the current URL."));
        assert!(matches!(s.versions, Load::Idle));
    });
    // The fork's versions.
    set_input(&view, cx, "cu-url", &fork_url);
    view.update(cx, |app, cx| app.change_url_find(cx));
    settle(cx);
    cu_sheet(&view, cx, |s| {
        let c = s.change_url.as_ref().unwrap();
        let found = c.found.clone().expect("lookup finished");
        let line = found.expect("lookup succeeded");
        assert!(line.starts_with("✓ Found 2 versions at "), "{line}");
        assert_eq!(c.looked_up.as_deref(), Some(fork_url.as_str()));
    });
    // The current version was downloaded from the old URL: blocked (D22).
    pick(&view, cx, "v1.0.0");
    cu_sheet(&view, cx, |s| {
        let blocking = s.blocking();
        assert_eq!(blocking.len(), 1, "{blocking:?}");
        assert!(
            blocking[0].contains("was already downloaded from"),
            "{}",
            blocking[0]
        );
        assert!(
            blocking[0].ends_with(
                "If the repository only moved, switch when the next version is tagged at the new address."
            ),
            "{}",
            blocking[0]
        );
    });
    assert!(drawn(cx, "cu-conflict"));
    // A new version at the fork: reviewed, then applied.
    pick(&view, cx, "v1.1.0");
    let short = skillmod_app::sheets::url_short(&fork_url);
    cu_sheet(&view, cx, |s| {
        assert!(s.blocking().is_empty(), "{:?}", s.blocking());
        assert_eq!(s.primary_label(), format!("Switch Team to {short} v1.1.0"));
        // The current version at the current URL against the chosen one at
        // the fork (D12): the fork's change to review shows.
        assert!(!s.change_url.as_ref().unwrap().uncompared);
        let Load::Ready(d) = &s.review else {
            panic!("{:?}", s.review)
        };
        assert_eq!(d.from.version.to_string(), "v1.0.0");
        assert_eq!(d.to.version.to_string(), "v1.1.0");
        let review = d.skills.iter().find(|c| c.dir == "skills/review").unwrap();
        assert_eq!(
            review.kind,
            skillmod_core::ops::diff::SkillChangeKind::Changed
        );
        assert!(review.mapped);
        assert_eq!(
            skillmod_app::sheets::review_text(d, review, "v1.1.0"),
            "Changed · 1 file (+1 −1) · Description changed"
        );
        // FILES names the URL on both repo lines (§8.8).
        let current = fx.root.join("tools").to_string_lossy().into_owned();
        let lines: Vec<String> = s.files_summary().into_iter().map(|(_, l)| l).collect();
        assert_eq!(
            lines,
            vec![
                format!("− repo {TOOLS} v1.0.0 from git \"{current}\""),
                format!("+ repo {TOOLS} v1.1.0 from git \"{fork_url}\""),
                format!("+ {TOOLS} v1.1.0 h1:…"),
                format!("− {TOOLS} v1.0.0 h1:…"),
            ]
        );
    });
    assert!(drawn(cx, "cu-name-line"));
    assert!(drawn(cx, "cv-skill-review"));
    // The fork's own name differs: add it as a separate source instead.
    assert!(drawn(cx, "cu-fork"));
    let before = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    // A local path for the Team: §8.1's warning; nothing is written until
    // the box says teammates have the path too.
    assert!(drawn(cx, "cu-team-path"));
    view.update(cx, |app, cx| app.change_version_commit(cx));
    settle(cx);
    assert_eq!(
        std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap(),
        before
    );
    view.update(cx, |app, _| {
        if let Some(skillmod_app::sheets::Sheet {
            kind: SheetKind::ChangeVersion(s),
            ..
        }) = app.sheet.as_mut()
        {
            s.change_url.as_mut().unwrap().team_path_ok = true;
        }
    });
    view.update(cx, |app, cx| app.change_version_commit(cx));
    settle(cx);
    let after = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert!(after.contains(&fork_url), "{after}");
    assert!(after.contains("v1.1.0"), "{after}");
    assert!(
        after.contains(&format!("repo {TOOLS} ")),
        "the name changed: {after}"
    );
    view.read_with(cx, |app, _| {
        assert!(app.sheet.is_none());
        let ws = app.current().unwrap();
        assert_eq!(ws.undo.last().unwrap().label, "Change Git URL of acme/tools");
        let toast = format!(
            "acme/tools now comes from {fork_url} in skill.mod. Teammates switch after you commit skill.mod and skill.sum."
        );
        assert!(app.toasts.iter().any(|t| t.text == toast));
    });
    // Undo restores the repo line byte for byte.
    view.update(cx, |app, cx| app.undo(cx));
    settle(cx);
    let undone = std::fs::read_to_string(fx.consumer.join("skill.mod")).unwrap();
    assert_eq!(undone, before);
}

#[gpui::test]
fn change_git_url_lookup_failure_uses_the_git_copy(cx: &mut TestAppContext) {
    // Checklist 97 (§9.6 in the sheet): a URL with no repository.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_change_url(&root, TOOLS.into(), Layer::Repository, None, window, cx)
        })
    });
    cx.run_until_parked();
    let missing = fx.root.join("nowhere").to_string_lossy().into_owned();
    set_input(&view, cx, "cu-url", &missing);
    view.update(cx, |app, cx| app.change_url_find(cx));
    settle(cx);
    cu_sheet(&view, cx, |s| {
        let c = s.change_url.as_ref().unwrap();
        let Some(Err(failure)) = &c.found else {
            panic!("lookup didn't fail: {:?}", c.found)
        };
        // A local path with nothing there: §9.6's local form, not "can't
        // reach" (UX review: it read "Check your internet connection").
        assert_eq!(
            failure.message,
            format!("There's no Git repository at {missing}.")
        );
        assert_eq!(
            failure.steps,
            vec![NextStep::EditUrl, NextStep::CopyDetails]
        );
        assert!(!failure.details.is_empty());
        assert!(c.looked_up.is_none());
    });
    assert!(drawn(cx, "cu-failed"));
    // Copy Details copies core's message and reads `Copied` (§9.6).
    let details = cu_sheet(&view, cx, |s| match &s.change_url.as_ref().unwrap().found {
        Some(Err(f)) => f.details.clone(),
        _ => unreachable!(),
    });
    let at = cx
        .debug_bounds("cu-step-1")
        .expect("Copy Details drawn")
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(details)
    );
    view.read_with(cx, |app, _| {
        assert_eq!(app.copy_label("cu-step-1", "Copy Details"), "Copied")
    });
}

#[gpui::test]
fn inspector_toggle_dot_and_close_inspector_label(cx: &mut TestAppContext) {
    // Checklist 135, 136, 139; decisions 21, 22, 25.
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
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
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(800.)));
    cx.run_until_parked();
    assert!(!drawn(cx, "inspector-dot"), "the inspector is showing");
    // Hidden with a selection: the dot and the tooltip name the skill.
    cx.simulate_keystrokes("secondary-i");
    cx.run_until_parked();
    assert!(drawn(cx, "inspector-dot"));
    let tip = view.read_with(cx, |app, _| app.inspector_toggle_tooltip());
    assert_eq!(tip, "Show Inspector for \"review\" (⌘I)");
    cx.simulate_keystrokes("secondary-i");
    cx.run_until_parked();
    let state = view.read_with(cx, |app, _| (app.inspector_dot(), app.inspector_on()));
    assert_eq!(state, (None, true));
    // Narrow: the slide-over is open, the View menu reads Close Inspector,
    // and it floats with a left border (no dim).
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(800.)));
    cx.run_until_parked();
    assert!(drawn(cx, "slide-over"));
    assert!(drawn(cx, "slide-over-border"));
    view.read_with(cx, |app, _| assert!(app.menu_state.slide_over_open));
    cx.simulate_keystrokes("secondary-i");
    cx.run_until_parked();
    view.read_with(cx, |app, _| {
        assert!(!app.menu_state.slide_over_open);
        assert!(
            !app.prefs.layout.inspector_hidden,
            "closed, not hidden for later"
        );
    });
    let dot = view.read_with(cx, |app, _| app.inspector_dot());
    assert_eq!(dot.as_deref(), Some("review"));
    // Clearing the selection removes the dot; nothing opens by itself.
    view.update(cx, |app, cx| app.select_row(None, cx));
    cx.run_until_parked();
    let dot = view.read_with(cx, |app, _| app.inspector_dot());
    assert_eq!(dot, None);
}

#[gpui::test]
fn cant_inspect_places_use_the_new_copy(cx: &mut TestAppContext) {
    // Checklist 89, 90 (§5.5 place labels for Claude Code).
    let fx = fixture(true);
    let (view, cx) = open_consumer(cx, &fx);
    view.read_with(cx, |app, _| {
        let screen = app.current_screen().unwrap();
        let places: Vec<(String, Option<String>)> = screen
            .rows()
            .filter(|r| r.group == GroupKind::CantInspect)
            .map(|r| (r.name.clone(), r.description.clone()))
            .collect();
        let names: Vec<&str> = places.iter().map(|(n, _)| n.as_str()).collect();
        assert!(
            names.contains(&"Synced from your Claude account"),
            "{places:?}"
        );
        assert!(names.contains(&"MCP servers"), "{places:?}");
        let synced = places
            .iter()
            .find(|(n, _)| n == "Synced from your Claude account")
            .unwrap();
        assert_eq!(
            synced.1.as_deref(),
            Some("~/.claude/skills/synced · Claude Code keeps these in step with your account")
        );
    });
}

#[gpui::test]
fn change_git_url_says_not_compared_when_the_old_url_is_gone(cx: &mut TestAppContext) {
    // Checklist 102 (UX review blocker): a review that couldn't compare
    // never reads "v → v" or "No changes".
    let fx = fixture(true);
    let fork = fork(&fx);
    let fork_url = fork.to_string_lossy().into_owned();
    // The repository moved: the old URL is gone and its download too.
    std::fs::rename(fx.root.join("tools"), fx.root.join("tools-moved")).unwrap();
    let _ = std::process::Command::new("chmod")
        .args(["-R", "u+w"])
        .arg(fx.root.join("cache"))
        .status();
    std::fs::remove_dir_all(fx.root.join("cache")).unwrap();
    let (view, cx) = open_consumer(cx, &fx);
    let root = consumer_root(&fx);
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_change_url(&root, TOOLS.into(), Layer::Repository, None, window, cx)
        })
    });
    cx.run_until_parked();
    set_input(&view, cx, "cu-url", &fork_url);
    view.update(cx, |app, cx| app.change_url_find(cx));
    settle(cx);
    pick(&view, cx, "v1.1.0");
    cu_sheet(&view, cx, |s| {
        assert!(s.change_url.as_ref().unwrap().uncompared);
        let Load::Ready(d) = &s.review else {
            panic!("{:?}", s.review)
        };
        // The chosen version's files, each new.
        assert!(
            d.files
                .iter()
                .all(|f| f.kind == skillmod_core::ops::diff::ChangeKind::Added)
        );
        assert!(d.files.iter().any(|f| f.path == "skills/review/SKILL.md"));
        assert!(s.blocking().is_empty(), "{:?}", s.blocking());
    });
    assert!(drawn(cx, "cu-uncompared"));
    assert!(drawn(cx, "cv-skill-review"));
    // The header names only the new side; the used skill isn't "No changes".
    let short = skillmod_app::sheets::url_short(&fork_url);
    cu_sheet(&view, cx, |s| {
        assert_eq!(
            s.review_head().as_deref(),
            Some(format!("WHAT CHANGES   {short} v1.1.0").as_str())
        );
        let rows: Vec<(String, String, bool)> = s
            .review_rows()
            .into_iter()
            .map(|r| (r.name, r.text, r.used))
            .collect();
        assert_eq!(
            rows,
            vec![("review".to_owned(), "Not compared".to_owned(), true)]
        );
    });
}
