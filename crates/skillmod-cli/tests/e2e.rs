//! End-to-end scenarios: real local Git repositories with tags, the built
//! `skillmod` binary, a temporary workspace with fake config/cache/state
//! directories and a fake `HOME`. Assertions cover links, sums,
//! `.git/info/exclude`, and the effective view.

mod support;

use std::path::Path;

use serde_json::Value;
use support::*;

const TOOLS: &str = "example.com/acme/tools";

/// `skills/review` (review) and `skills/lint` (lint), tagged v1.0.0.
fn tools_repo(sb: &Sandbox) -> SourceRepo {
    let source = SourceRepo::new(sb, "tools");
    source.skill("skills/review", "review", "Reviews pull requests");
    source.skill("skills/lint", "lint", "Lints the code base");
    source.commit(sb, "v1");
    source.tag(sb, "v1.0.0");
    source
}

/// An initialized consumer repository mapping `review` from tools.
fn consumer_with_review(sb: &Sandbox, source: &SourceRepo) -> std::path::PathBuf {
    let consumer = sb.consumer("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            &format!("{TOOLS}@latest"),
            "--git",
            &source.url(),
            "--skill",
            "review",
        ],
    );
    consumer
}

fn cache_files(sb: &Sandbox, version: &str) -> std::path::PathBuf {
    sb.cache
        .join("mod/example.com/acme/tools/@v")
        .join(version)
        .join("files")
}

fn entries_named<'a>(view: &'a Value, name: &str) -> Vec<&'a Value> {
    view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["name"] == name)
        .collect()
}

#[test]
fn get_by_name_sync_links_excludes_and_views() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);

    let manifest = read(&consumer.join("skill.mod"));
    assert!(
        manifest.contains("map example.com/acme/tools \"skills/review\""),
        "{manifest}"
    );
    assert!(!manifest.contains("skills/lint"), "{manifest}");

    let out = sb.ok(&consumer, &["sync"]);
    assert!(out.contains("repository: verified 1 repository"), "{out}");
    // First use detected the agents whose config directories exist.
    let settings = read(&sb.config.join("settings.toml"));
    assert!(
        settings.contains("\"claude\"") && settings.contains("\"codex\""),
        "{settings}"
    );

    let expected = cache_files(&sb, "v1.0.0").join("skills/review");
    for dir in [".claude/skills/review", ".agents/skills/review"] {
        let link = consumer.join(dir);
        assert!(is_link(&link), "{dir}");
        assert_eq!(link_target(&link), expected);
    }
    assert!(!consumer.join(".claude/skills/lint").exists());

    let exclude = read(&consumer.join(".git/info/exclude"));
    for line in [
        "# BEGIN skillmod",
        "/skill.local.mod",
        "/skill.local.sum",
        "/.agents/skills/review",
        "/.claude/skills/review",
        "# END skillmod",
    ] {
        assert!(exclude.contains(line), "{line} missing from:\n{exclude}");
    }
    let status = git(&sb, &consumer, &["status", "--porcelain"]);
    assert!(!status.contains(".claude"), "{status}");

    // A second sync changes nothing.
    let out = sb.ok(&consumer, &["sync"]);
    assert!(out.contains("(created 0, updated 0, removed 0)"), "{out}");

    // The effective view, per agent.
    let view = sb.json(&consumer, &["view", "--json"]);
    let views = view["views"].as_array().unwrap();
    assert_eq!(views.len(), 2);
    for v in views {
        let v = &v["view"];
        let review = entries_named(v, "review");
        assert_eq!(review.len(), 1, "{v}");
        assert_eq!(review[0]["origin"]["kind"], "repository_layer");
        assert_eq!(review[0]["status"]["kind"], "active");
        assert_eq!(review[0]["location"]["link"]["repo"], TOOLS);
        assert_eq!(review[0]["location"]["link"]["version"], "v1.0.0");
        assert_eq!(v["totals"]["active"], 1);
        assert!(v["totals"]["startup_cost"]["tokens"].as_u64().unwrap() > 0);
    }
    assert_eq!(view["sync_status"]["state"], "synced");
    let human = sb.ok(&consumer, &["view", "--agent", "claude"]);
    assert!(human.contains("Claude Code"), "{human}");
    assert!(human.contains("review"), "{human}");
    assert!(human.contains("(estimate)"), "{human}");

    // Sync status is persisted.
    let sync_dir = sb.state.join("app/sync");
    assert_eq!(std::fs::read_dir(sync_dir).unwrap().count(), 1);

    // Works from a subdirectory too.
    let sub = consumer.join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    let listed = sb.ok(&sub, &["list"]);
    assert!(listed.contains("review\tactive"), "{listed}");

    sb.ok(&consumer, &["verify"]);
}

#[test]
fn sync_json_output() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    let out = sb.json(&consumer, &["sync", "--json", "--agent", "claude"]);
    let repo = &out["repository"]["Ok"];
    assert_eq!(repo["skills"][0]["name"], "review");
    assert_eq!(repo["plan"]["dirs"][0]["relative"], ".claude/skills");
    assert_eq!(repo["repos"][0]["outcome"]["state"], "ok");
    assert_eq!(repo["repos"][0]["outcome"]["source"]["kind"], "cache");
    assert_eq!(repo["repos"][0]["version"], "v1.0.0");
    assert!(consumer.join(".claude/skills/review").exists());
    assert!(!consumer.join(".agents/skills/review").exists());
}

#[test]
fn frozen_requires_checksums() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    let sums = read(&consumer.join("skill.sum"));

    std::fs::remove_file(consumer.join("skill.sum")).unwrap();
    wipe_cache(&sb);
    let (code, _, stderr) = sb.fail(&consumer, &["sync", "--frozen"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("missing checksum"), "{stderr}");
    assert!(stderr.contains("hint:"), "{stderr}");
    assert!(!consumer.join("skill.sum").exists());
    assert!(!consumer.join(".claude/skills/review").exists());

    write(&consumer.join("skill.sum"), &sums);
    sb.ok(&consumer, &["sync", "--frozen"]);
    assert_eq!(read(&consumer.join("skill.sum")), sums);
    assert!(consumer.join(".claude/skills/review/SKILL.md").exists());
}

#[test]
fn offline_works_from_a_warm_cache() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    std::fs::rename(&source.path, sb.root.join("tools.gone")).unwrap();

    // A fresh clone (no links yet) syncs offline from the cache.
    let clone = sb.consumer("clone");
    std::fs::copy(consumer.join("skill.mod"), clone.join("skill.mod")).unwrap();
    std::fs::copy(consumer.join("skill.sum"), clone.join("skill.sum")).unwrap();
    sb.ok(&clone, &["sync", "--offline", "--frozen"]);
    assert!(clone.join(".agents/skills/review/SKILL.md").exists());
    let listed = sb.ok(&clone, &["list", "--offline"]);
    assert!(listed.contains("review\tactive"), "{listed}");

    // Without the cache, offline fails with a clear message.
    wipe_cache(&sb);
    let (_, _, stderr) = sb.fail(&clone, &["sync", "--offline"]);
    assert!(stderr.contains("offline"), "{stderr}");
}

#[test]
fn moved_tag_is_rejected() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);

    // Someone rewrites v1.0.0 upstream.
    source.skill("skills/review", "review", "Something else entirely");
    source.commit(&sb, "rewrite");
    source.move_tag(&sb, "v1.0.0");
    wipe_cache(&sb);

    let (code, _, stderr) = sb.fail(&consumer, &["sync"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("checksum mismatch"), "{stderr}");
    // Nothing unauthenticated entered the cache.
    assert!(!cache_files(&sb, "v1.0.0").exists());
}

#[test]
fn local_overlay_map_and_disable() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    assert!(consumer.join(".claude/skills/review").exists());

    // Personal additions use the committed declaration.
    sb.ok(&consumer, &["map", TOOLS, "skills/lint", "--local"]);
    let local = read(&consumer.join("skill.local.mod"));
    assert!(
        local.contains("map example.com/acme/tools \"skills/lint\""),
        "{local}"
    );
    assert!(!local.contains("repo "), "{local}");
    // Personal removal of a committed skill.
    let out = sb.ok(&consumer, &["disable", "review", "--local"]);
    assert!(out.contains("disabled review in skill.local.mod"), "{out}");
    sb.ok(&consumer, &["sync"]);
    assert!(!consumer.join(".claude/skills/review").exists());
    assert!(is_link(&consumer.join(".claude/skills/lint")));
    let exclude = read(&consumer.join(".git/info/exclude"));
    assert!(exclude.contains("/.claude/skills/lint"), "{exclude}");
    assert!(!exclude.contains("/.claude/skills/review"), "{exclude}");

    let listed = sb.ok(&consumer, &["list"]);
    assert!(
        listed.contains("review\tdisabled by skill.local.mod"),
        "{listed}"
    );
    assert!(listed.contains("lint\tactive"), "{listed}");

    // --repo-only ignores the personal layer.
    sb.ok(&consumer, &["sync", "--repo-only"]);
    assert!(consumer.join(".claude/skills/review").exists());
    assert!(!consumer.join(".claude/skills/lint").exists());

    // A layer cannot both map and disable a name.
    let (_, _, stderr) = sb.fail(&consumer, &["disable", "lint", "--local"]);
    assert!(stderr.contains("maps lint itself"), "{stderr}");

    // Remove the local mapping by name.
    sb.ok(&consumer, &["map", "--remove", "lint", "--local"]);
    assert!(!read(&consumer.join("skill.local.mod")).contains("skills/lint"));
    let (_, _, stderr) = sb.fail(&consumer, &["map", "--remove", "lint", "--local"]);
    assert!(stderr.contains("no skill named \"lint\""), "{stderr}");
}

#[test]
fn user_layer_is_projected_into_home_and_clashes_are_reported() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let outside = sb.dir("outside");
    sb.ok(
        &outside,
        &[
            "get",
            &format!("{TOOLS}@v1.0.0"),
            "--git",
            &source.url(),
            "--skill",
            "review",
            "--user",
        ],
    );
    let out = sb.ok(&outside, &["sync"]);
    assert!(out.contains("user: verified 1 repository"), "{out}");
    assert!(!out.contains("repository:"), "{out}");
    for dir in [".claude/skills/review", ".agents/skills/review"] {
        assert!(is_link(&sb.home.join(dir)), "{dir}");
    }
    let view = sb.json(&outside, &["view", "--json", "--agent", "claude"]);
    let review = entries_named(&view["views"][0]["view"], "review");
    assert_eq!(review[0]["origin"]["kind"], "user_layer");

    // A repository that also maps `review`: skillmod reports the clash and
    // how each agent resolves it.
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    let view = sb.json(&consumer, &["view", "--json"]);
    let clashes = view["clashes"].as_array().unwrap();
    assert_eq!(clashes.len(), 1, "{view}");
    assert_eq!(clashes[0]["name"], "review");
    let resolutions = clashes[0]["resolutions"].as_array().unwrap();
    assert_eq!(resolutions[0], serde_json::json!(["claude", "user_wins"]));
    assert_eq!(resolutions[1], serde_json::json!(["codex", "both_loaded"]));

    let claude = &view["views"][0]["view"];
    let review = entries_named(claude, "review");
    assert_eq!(review.len(), 2);
    let project = review
        .iter()
        .find(|e| e["origin"]["kind"] == "repository_layer")
        .unwrap();
    assert_eq!(project["status"]["kind"], "shadowed");
    let human = sb.ok(&consumer, &["view"]);
    assert!(human.contains("clash: review"), "{human}");
}

#[test]
fn update_within_major_and_dry_run() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    source.skill("skills/review", "review", "Reviews pull requests carefully");
    source.commit(&sb, "v1.1");
    source.tag(&sb, "v1.1.0");
    source.skill("skills/review", "review", "Reviews everything");
    source.commit(&sb, "v2");
    source.tag(&sb, "v2.0.0");

    let consumer = sb.consumer("consumer");
    sb.ok(&consumer, &["init"]);
    sb.ok(
        &consumer,
        &[
            "get",
            &format!("{TOOLS}@v1.0.0"),
            "--git",
            &source.url(),
            "--skill",
            "review",
        ],
    );
    let before = read(&consumer.join("skill.mod"));
    let out = sb.ok(&consumer, &["update", "--dry-run"]);
    assert!(
        out.contains("would update example.com/acme/tools v1.0.0 -> v1.1.0"),
        "{out}"
    );
    assert_eq!(read(&consumer.join("skill.mod")), before);

    sb.ok(&consumer, &["update"]);
    let after = read(&consumer.join("skill.mod"));
    assert!(
        after.contains("repo example.com/acme/tools v1.1.0"),
        "{after}"
    );
    let sums = read(&consumer.join("skill.sum"));
    assert!(sums.contains("example.com/acme/tools v1.1.0 h1:"), "{sums}");
    let out = sb.ok(&consumer, &["update"]);
    assert!(
        out.contains("example.com/acme/tools is up to date"),
        "{out}"
    );

    // An explicit get crosses majors.
    sb.ok(&consumer, &["get", &format!("{TOOLS}@v2.0.0")]);
    assert!(read(&consumer.join("skill.mod")).contains("v2.0.0"));
    // Naming an undeclared repository is an error.
    let (_, _, stderr) = sb.fail(&consumer, &["update", "example.com/acme/other"]);
    assert!(stderr.contains("not declared"), "{stderr}");
}

#[test]
fn get_none_then_cache_gc() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    let out = sb.ok(&consumer, &["cache", "gc"]);
    assert!(out.contains("0 unreferenced repository snapshots"), "{out}");

    let out = sb.ok(&consumer, &["get", &format!("{TOOLS}@none")]);
    assert!(out.contains("removed example.com/acme/tools"), "{out}");
    assert!(!read(&consumer.join("skill.mod")).contains(TOOLS));
    sb.ok(&consumer, &["sync"]);
    assert!(!consumer.join(".claude/skills/review").exists());

    let out = sb.ok(&consumer, &["cache", "gc"]);
    assert!(out.contains("1 unreferenced repository snapshots"), "{out}");
    assert!(cache_files(&sb, "v1.0.0").exists());
    let out = sb.ok(&consumer, &["cache", "gc", "--delete"]);
    assert!(
        out.contains("removed 1 unreferenced repository snapshots"),
        "{out}"
    );
    assert!(!cache_files(&sb, "v1.0.0").exists());
}

#[test]
fn verify_detects_problems() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    let out = sb.ok(&consumer, &["verify"]);
    assert!(
        out.contains("ok: 1 repositories and 1 skills verified"),
        "{out}"
    );

    // A deleted link.
    remove_link(&consumer.join(".claude/skills/review"));
    let (code, out, _) = sb.fail(&consumer, &["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("missing link"), "{out}");
    sb.ok(&consumer, &["sync"]);

    // A missing checksum.
    let sums = read(&consumer.join("skill.sum"));
    std::fs::remove_file(consumer.join("skill.sum")).unwrap();
    let (_, out, _) = sb.fail(&consumer, &["verify"]);
    assert!(out.contains("no checksum"), "{out}");
    write(&consumer.join("skill.sum"), &sums);

    // A tampered cache entry.
    let file = cache_files(&sb, "v1.0.0").join("skills/review/SKILL.md");
    make_writable(&sb.cache);
    std::fs::write(&file, "tampered").unwrap();
    let (_, out, _) = sb.fail(&consumer, &["verify"]);
    assert!(out.contains("corrupt"), "{out}");

    // Verify never modifies anything.
    assert_eq!(read(&file), "tampered");
}

#[test]
fn hooks_install_and_remove_preserve_foreign_content() {
    let sb = Sandbox::new();
    let consumer = sb.consumer("consumer");
    sb.ok(&consumer, &["init"]);
    let hooks = consumer.join(".git/hooks");
    let foreign = "#!/bin/sh\necho mine\n";
    write(&hooks.join("post-merge"), foreign);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            hooks.join("post-merge"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    let out = sb.ok(&consumer, &["hooks", "status"]);
    assert!(out.contains("hooks: not installed"), "{out}");
    assert!(
        out.contains("post-merge: no skillmod block, has other content (kept)"),
        "{out}"
    );

    let out = sb.ok(&consumer, &["hooks", "install"]);
    assert!(out.contains("post-checkout: created"), "{out}");
    let status = sb.ok(&consumer, &["hooks", "status"]);
    assert!(status.contains("hooks: installed"), "{status}");
    assert!(
        status.contains("post-checkout: runs skillmod sync"),
        "{status}"
    );
    assert!(out.contains("post-merge: added skillmod"), "{out}");
    let merge = read(&hooks.join("post-merge"));
    assert!(merge.starts_with(foreign), "{merge}");
    assert!(
        merge.contains("# BEGIN skillmod") && merge.contains("skillmod sync"),
        "{merge}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(hooks.join("post-checkout"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
    }
    let out = sb.ok(&consumer, &["hooks", "install"]);
    assert_eq!(out.matches("unchanged").count(), 2, "{out}");

    let out = sb.ok(&consumer, &["hooks", "remove"]);
    assert!(out.contains("post-checkout: deleted"), "{out}");
    assert!(
        out.contains("post-merge: removed skillmod, kept the rest"),
        "{out}"
    );
    assert!(!hooks.join("post-checkout").exists());
    assert_eq!(read(&hooks.join("post-merge")), foreign);

    // Outside a Git work tree, hooks are refused.
    let plain = sb.dir("plain");
    sb.ok(&plain, &["init"]);
    sb.fail(&plain, &["hooks", "install"]);
}

#[test]
fn installed_hook_runs_sync_after_checkout() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    git(&sb, &consumer, &["add", "skill.mod", "skill.sum"]);
    git(&sb, &consumer, &["commit", "-q", "-m", "skills"]);
    // The hook calls `skillmod` from PATH.
    let bin = Path::new(SKILLMOD).parent().unwrap().to_path_buf();
    let mut sb = sb;
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    sb.set_env("PATH", &path);
    sb.ok(&consumer, &["hooks", "install"]);
    assert!(!consumer.join(".claude/skills/review").exists());
    git(&sb, &consumer, &["checkout", "-q", "-b", "feature"]);
    assert!(
        consumer.join(".claude/skills/review/SKILL.md").exists(),
        "post-checkout hook did not sync"
    );
}

#[test]
fn agents_selection_is_persisted() {
    let sb = Sandbox::bare();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    let out = sb.ok(&consumer, &["agents"]);
    assert!(out.contains("[ ] claude"), "{out}");
    let settings = read(&sb.config.join("settings.toml"));
    assert!(settings.contains("agents = []"), "{settings}");

    let output = sb.run(&consumer, &["sync"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no agents are enabled"), "{stderr}");
    assert!(!consumer.join(".claude").exists());

    let out = sb.ok(
        &consumer,
        &["agents", "--enable", "cursor", "--enable", "codex"],
    );
    assert!(
        out.contains("[x] codex") && out.contains("[x] cursor"),
        "{out}"
    );
    let env = sb.json(&consumer, &["env", "--json"]);
    assert_eq!(
        env["enabled_agents"],
        serde_json::json!(["codex", "cursor"])
    );
    sb.ok(&consumer, &["sync"]);
    // Codex and Cursor both read .agents/skills: one directory covers both.
    assert!(is_link(&consumer.join(".agents/skills/review")));
    assert!(!consumer.join(".cursor").exists());

    sb.ok(&consumer, &["agents", "--disable", "cursor"]);
    let env = sb.json(&consumer, &["env", "--json"]);
    assert_eq!(env["enabled_agents"], serde_json::json!(["codex"]));
    let (_, _, stderr) = sb.fail(&consumer, &["agents", "--enable", "nope"]);
    assert!(stderr.contains("unknown agent"), "{stderr}");
}

#[test]
fn env_reports_directories_and_overrides() {
    let sb = Sandbox::new();
    let dir = sb.dir("work");
    let env = sb.json(&dir, &["env", "--json"]);
    assert_eq!(env["dirs"]["cache"], sb.cache.to_string_lossy().as_ref());
    assert_eq!(env["dirs"]["config"], sb.config.to_string_lossy().as_ref());
    assert_eq!(env["dirs"]["state"], sb.state.to_string_lossy().as_ref());
    assert_eq!(env["overrides"]["cache"], true);
    assert!(
        env["git_version"]["Ok"]
            .as_str()
            .unwrap()
            .starts_with("git version")
    );
    let human = sb.ok(&dir, &["env"]);
    assert!(
        human.contains(&format!(
            "SKILLMODCACHE={} (from environment)",
            sb.cache.display()
        )),
        "{human}"
    );
}

#[test]
fn app_launches_the_desktop_binary() {
    let mut sb = Sandbox::new();
    let consumer = sb.consumer("consumer");
    let record = sb.root.join("app-args.txt");
    #[cfg(unix)]
    let app = {
        use std::os::unix::fs::PermissionsExt;
        let app = sb.root.join("fake-app.sh");
        write(
            &app,
            &format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", record.display()),
        );
        std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
        app
    };
    // Rust runs `.cmd` files through cmd.exe. `echo` adds a CRLF, trimmed
    // below.
    #[cfg(windows)]
    let app = {
        let app = sb.root.join("fake-app.cmd");
        write(
            &app,
            &format!("@echo off\r\n> \"{}\" echo %~1\r\n", record.display()),
        );
        app
    };
    sb.set_env("SKILLMOD_APP", &app);
    sb.ok(&sb.root.clone(), &["app", &consumer.to_string_lossy()]);
    for _ in 0..100 {
        if record.exists() && !read(&record).trim_end().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(read(&record).trim_end(), consumer.to_string_lossy());
}

#[test]
fn skills_and_diff_inspect_snapshots() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    source.skill(
        "skills/review",
        "review",
        "Reviews pull requests and commits",
    );
    source.skill("skills/new", "fresh", "A new skill");
    source.commit(&sb, "v1.1");
    source.tag(&sb, "v1.1.0");

    let skills = sb.json(&consumer, &["skills", &format!("{TOOLS}@v1.1.0"), "--json"]);
    let dirs: Vec<&str> = skills["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["dir"].as_str().unwrap())
        .collect();
    assert_eq!(dirs, ["skills/lint", "skills/new", "skills/review"]);
    assert_eq!(skills["mapped_dirs"], serde_json::json!(["skills/review"]));
    let human = sb.ok(&consumer, &["skills", &format!("{TOOLS}@v1.0.0")]);
    assert!(human.contains("review\tskills/review (mapped)"), "{human}");

    let diff = sb.ok(&consumer, &["diff", &format!("{TOOLS}@v1.1.0")]);
    assert!(
        diff.contains("example.com/acme/tools v1.0.0 -> v1.1.0"),
        "{diff}"
    );
    assert!(diff.contains("skill skills/new: added"), "{diff}");
    assert!(
        diff.contains("skill skills/review (mapped): changed"),
        "{diff}"
    );
    assert!(diff.contains("M skills/review/SKILL.md"), "{diff}");
    assert!(
        diff.contains("+description: Reviews pull requests and commits"),
        "{diff}"
    );
    let diff = sb.ok(
        &consumer,
        &[
            "diff",
            &format!("{TOOLS}@v1.0.0"),
            &format!("{TOOLS}@v1.1.0"),
            "--content=false",
        ],
    );
    assert!(diff.contains("A skills/new/SKILL.md"), "{diff}");
    assert!(!diff.contains("+description"), "{diff}");
    // Inspecting versions never touches the manifest or sums.
    assert!(!read(&consumer.join("skill.sum")).contains("v1.1.0"));
}

#[test]
fn ambiguous_names_and_collisions_are_errors() {
    let sb = Sandbox::new();
    let source = SourceRepo::new(&sb, "dupes");
    source.skill("a/review", "review", "First");
    source.skill("b/review", "review", "Second");
    source.commit(&sb, "dupes");
    source.tag(&sb, "v1.0.0");
    let tools = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &tools);

    let (_, _, stderr) = sb.fail(
        &consumer,
        &[
            "get",
            "example.com/acme/dupes@v1.0.0",
            "--git",
            &source.url(),
            "--skill",
            "review",
        ],
    );
    assert!(stderr.contains("select it by directory"), "{stderr}");

    // Mapping a second `review` in the same layer collides.
    let before = read(&consumer.join("skill.mod"));
    let (_, _, stderr) = sb.fail(
        &consumer,
        &[
            "get",
            "example.com/acme/dupes@v1.0.0",
            "--git",
            &source.url(),
            "--map",
            "a/review",
        ],
    );
    assert!(stderr.contains("provided by both"), "{stderr}");
    assert_eq!(read(&consumer.join("skill.mod")), before);

    // An invalid mapping directory is rejected with the specific reason.
    let (_, _, stderr) = sb.fail(&consumer, &["map", TOOLS, "skills/missing"]);
    assert!(stderr.contains("SKILL.md"), "{stderr}");
}

#[test]
fn view_reports_unmanaged_and_invalid_skills_with_actions() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["sync"]);
    write(
        &consumer.join(".claude/skills/notes/SKILL.md"),
        &skill_md("notes", "My notes"),
    );
    write(
        &consumer.join(".claude/skills/Bad_Name/SKILL.md"),
        &skill_md("Bad_Name", "Breaks the name rule"),
    );
    let view = sb.json(&consumer, &["view", "--json", "--agent", "claude"]);
    let claude = &view["views"][0];
    let notes = entries_named(&claude["view"], "notes");
    assert_eq!(notes[0]["origin"]["kind"], "unmanaged_project");
    assert_eq!(notes[0]["status"]["kind"], "active");
    let bad = entries_named(&claude["view"], "Bad_Name");
    assert_eq!(bad[0]["status"]["kind"], "invalid");

    let id = notes[0]["id"].clone();
    let actions = claude["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["entry"] == id)
        .unwrap();
    assert_eq!(actions["actions"][0]["action"], "adopt");

    let review = entries_named(&claude["view"], "review");
    let id = review[0]["id"].clone();
    let actions = claude["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["entry"] == id)
        .unwrap();
    let kinds: Vec<&str> = actions["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["action"].as_str().unwrap())
        .collect();
    for kind in [
        "change_version",
        "show_diff",
        "move_to_layer",
        "disable_for_me",
        "remove",
    ] {
        assert!(kinds.contains(&kind), "{kind} missing from {kinds:?}");
    }

    // Skills in the agent's directory that skillmod does not own are never
    // touched by sync.
    sb.ok(&consumer, &["sync"]);
    assert!(consumer.join(".claude/skills/notes/SKILL.md").exists());

    // An unmanaged directory where a managed link should go is a collision.
    remove_link(&consumer.join(".agents/skills/review"));
    write(
        &consumer.join(".agents/skills/review/SKILL.md"),
        &skill_md("review", "Hand-made"),
    );
    let (_, _, stderr) = sb.fail(&consumer, &["sync"]);
    assert!(stderr.contains("not managed by skillmod"), "{stderr}");
    assert!(read(&consumer.join(".agents/skills/review/SKILL.md")).contains("Hand-made"));
}

#[test]
fn sync_in_an_unrelated_repository_writes_nothing() {
    let sb = Sandbox::new();
    let repo = sb.consumer("unrelated");
    let before = read(&repo.join(".git/info/exclude"));
    let out = sb.ok(&repo, &["sync"]);
    assert!(out.contains("repository: nothing declared"), "{out}");
    assert_eq!(read(&repo.join(".git/info/exclude")), before);
    assert!(!repo.join(".claude").exists());
}

#[test]
fn init_refuses_to_overwrite_and_infers_module() {
    let sb = Sandbox::new();
    let consumer = sb.consumer("consumer");
    git(
        &sb,
        &consumer,
        &["remote", "add", "origin", "git@github.com:Acme/Widget.git"],
    );
    let out = sb.ok(&consumer, &["init"]);
    assert!(out.contains("module github.com/Acme/Widget"), "{out}");
    let (_, _, stderr) = sb.fail(&consumer, &["init"]);
    assert!(stderr.contains("already exists"), "{stderr}");
}

#[test]
fn replace_remove_and_usage_errors() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    let work = sb.dir("tools-work");
    write(
        &work.join("skills/review/SKILL.md"),
        &skill_md("review", "Work in progress"),
    );
    sb.ok(
        &consumer,
        &["replace", TOOLS, "=>", "local", "../tools-work", "--local"],
    );
    sb.ok(&consumer, &["sync"]);
    assert_eq!(
        link_target(&consumer.join(".claude/skills/review")),
        work.join("skills/review")
    );
    sb.ok(&consumer, &["replace", "--remove", TOOLS, "--local"]);
    sb.ok(&consumer, &["sync"]);
    assert_eq!(
        link_target(&consumer.join(".claude/skills/review")),
        cache_files(&sb, "v1.0.0").join("skills/review")
    );

    let (code, _, stderr) = sb.fail(&consumer, &["replace", TOOLS, "->", "local", "x"]);
    assert_eq!(code, 2, "{stderr}");
    let (code, _, _) = sb.fail(&consumer, &["map", TOOLS]);
    assert_eq!(code, 2);
    // A replacement must point at an existing directory.
    let (_, _, stderr) = sb.fail(&consumer, &["replace", TOOLS, "=>", "local", "../nope"]);
    assert!(stderr.contains("does not exist"), "{stderr}");
}

#[test]
fn sync_places_other_sources_when_one_fails_and_get_changes_a_url() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    let extra = SourceRepo::new(&sb, "extra");
    extra.skill("skills/triage", "triage", "Triages issues");
    extra.commit(&sb, "v1");
    extra.tag(&sb, "v1.0.0");
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/extra@v1.0.0",
            "--git",
            &extra.url(),
            "--skill",
            "triage",
        ],
    );
    // extra is not cached and its source is gone.
    wipe_cache(&sb);
    std::fs::remove_dir_all(&extra.path).unwrap();
    let (code, out, err) = sb.fail(&consumer, &["sync", "--agent", "claude"]);
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(
        consumer.join(".claude/skills/review").exists(),
        "{out}\n{err}"
    );
    assert!(
        err.contains("could not sync example.com/acme/extra v1.0.0")
            || err.contains("could not reach example.com/acme/extra v1.0.0"),
        "{err}"
    );

    // Same version from a clone: the URL changes, the content is proven.
    // The backslash (a separator on Windows, a plain character on Unix)
    // makes skill.mod escape the path on every platform.
    let fork = sb.dir(r"fork\copy");
    git(
        &sb,
        &sb.dir(""),
        &["clone", "-q", &source.url(), &fork.to_string_lossy()],
    );
    let out = sb.ok(
        &consumer,
        &[
            "get",
            &format!("{TOOLS}@v1.0.0"),
            "--git",
            &fork.to_string_lossy(),
        ],
    );
    assert!(out.contains("changed the Git URL"), "{out}");
    let manifest = read(&consumer.join("skill.mod"));
    assert!(
        manifest.contains(&format!("from git {}", quoted(&fork.to_string_lossy()))),
        "{manifest}"
    );
}

/// Two processes syncing one repository at once (the app's auto-sync and a
/// terminal `skillmod sync`, say) must not mistake each other's new links
/// for unmanaged content.
#[test]
fn concurrent_syncs_of_one_repository_both_succeed() {
    let sb = Sandbox::new();
    let source = tools_repo(&sb);
    let consumer = consumer_with_review(&sb, &source);
    sb.ok(&consumer, &["map", TOOLS, "skills/lint"]);
    sb.ok(&consumer, &["download"]);
    let local = consumer.join("skill.local.mod");
    for round in 0..40 {
        // Take both links away, then let two syncs race to put them back.
        write(&local, "skillmod 1\n\ndisable review\ndisable lint\n");
        sb.ok(&consumer, &["sync"]);
        assert!(!consumer.join(".claude/skills/review").exists());
        std::fs::remove_file(&local).unwrap();
        let outputs: Vec<_> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|_| s.spawn(|| sb.run(&consumer, &["sync"])))
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        for out in outputs {
            assert!(
                out.status.success(),
                "round {round}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        assert!(is_link(&consumer.join(".claude/skills/review")));
        assert!(is_link(&consumer.join(".claude/skills/lint")));
    }
}
