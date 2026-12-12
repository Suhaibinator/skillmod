//! Tests ported from `cmd/skillmod/*_test.go`, adapted to the alias-free
//! `skillmod 1` format (`map <repo> <dir>`; the projected name comes from
//! `SKILL.md`) and to the independent user layer.

mod support;

use support::*;

/// A source directory name with a backslash: on Windows it nests, as every
/// absolute path there has backslashes; on Unix it is one name with a
/// literal backslash. Either way skill.mod must quote it, and `\U` would
/// be a bad escape if a test wrote it into skill.mod unquoted.
const BACKSLASHED: &str = r"sources\Upstream";

/// `TestInitAndGitMappingLifecycle`.
#[test]
fn init_and_git_mapping_lifecycle() {
    let sb = Sandbox::new();
    let source = tagged_source_in(&sb, BACKSLASHED);
    let consumer = sb.dir("consumer");

    sb.ok(&consumer, &["init", "github.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/arbitrary@v1.0.0",
            "--git",
            &source.url(),
            "--map",
            "odd/layout",
        ],
    );
    sb.ok(&consumer, &["sync", "--agent", "codex"]);
    sb.ok(&consumer, &["verify", "--agent", "codex"]);

    let linked = consumer.join(".agents/skills/upstream-name/SKILL.md");
    assert!(read(&linked).contains("name: upstream-name"));
    // Only the requested agent's directory was used.
    assert!(!consumer.join(".claude/skills/upstream-name").exists());

    let manifest = read(&consumer.join("skill.mod"));
    assert!(
        manifest.contains(&format!(
            "repo example.com/acme/arbitrary v1.0.0 from git {}",
            quoted(&source.url())
        )),
        "{manifest}"
    );
    assert!(
        manifest.contains("map example.com/acme/arbitrary \"odd/layout\""),
        "{manifest}"
    );
    assert!(!source.path.join("skill.mod").exists());

    let sums = read(&consumer.join("skill.sum"));
    let fields: Vec<&str> = sums.split_whitespace().collect();
    assert_eq!(fields.len(), 3, "{sums}");
    assert_eq!(fields[0], "example.com/acme/arbitrary");
    assert_eq!(fields[1], "v1.0.0");
    assert!(fields[2].starts_with("h1:"));
}

/// `TestRegistryCommandsAreGone`.
#[test]
fn registry_commands_are_gone() {
    let sb = Sandbox::new();
    let dir = sb.dir("work");
    for command in ["publish", "search", "auth", "ui"] {
        let (code, _, stderr) = sb.fail(&dir, &[command]);
        assert_eq!(code, 2, "{command}: {stderr}");
        assert!(
            stderr.contains("unrecognized subcommand"),
            "{command}: {stderr}"
        );
    }
}

/// `TestDeclaredRepositoryCanBeListedAndDownloadedWithoutMapping`.
#[test]
fn declared_repository_can_be_listed_and_downloaded_without_mapping() {
    let sb = Sandbox::new();
    let source = tagged_source(&sb);
    let consumer = sb.dir("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/standalone@v1.0.0",
            "--git",
            &source.url(),
        ],
    );
    let listed = sb.ok(&consumer, &["list", "--repos"]);
    assert!(
        listed.contains("example.com/acme/standalone\tv1.0.0"),
        "{listed}"
    );
    let json = sb.json(&consumer, &["list", "--json"]);
    assert!(
        json.get("repository").is_some() && json.get("user").is_some(),
        "{json}"
    );
    let repos = json["repository"]["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0]["repo"], "example.com/acme/standalone");
    assert_eq!(repos[0]["mapped"], false);

    let downloaded = sb.ok(&consumer, &["download"]);
    assert!(downloaded.contains("verified 1 repository"), "{downloaded}");
    let sums = read(&consumer.join("skill.sum"));
    let fields: Vec<&str> = sums.split_whitespace().collect();
    assert_eq!(fields[..2], ["example.com/acme/standalone", "v1.0.0"]);
    assert!(fields[2].starts_with("h1:"));
}

/// `TestCommittedMappingCanUseUserRepository`, inverted: the user layer is
/// now independent, so a committed mapping can no longer use a repository
/// only the user layer declares. The user layer's own mapping projects
/// into the user's skill directories instead.
#[test]
fn committed_mapping_cannot_use_user_repository() {
    let sb = Sandbox::new();
    let source = tagged_source(&sb);
    let consumer = sb.dir("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/user-repo@v1.0.0",
            "--git",
            &source.url(),
            "--user",
        ],
    );
    let (_, _, stderr) = sb.fail(
        &consumer,
        &["map", "example.com/acme/user-repo", "odd/layout"],
    );
    assert!(stderr.contains("not declared"), "{stderr}");

    sb.ok(
        &consumer,
        &["map", "example.com/acme/user-repo", "odd/layout", "--user"],
    );
    sb.ok(&consumer, &["sync", "--agent", "codex"]);
    let linked = sb.home.join(".agents/skills/upstream-name/SKILL.md");
    assert!(read(&linked).contains("name: upstream-name"));
    assert!(!consumer.join(".agents/skills/upstream-name").exists());
    let user_sums = read(&sb.config.join("skill.sum"));
    assert!(
        user_sums.contains("example.com/acme/user-repo v1.0.0 h1:"),
        "{user_sums}"
    );
}

/// `TestFrozenChecksOnlyRepositoryOwningLayerSum`.
#[test]
fn frozen_checks_only_the_owning_layer_sum() {
    let sb = Sandbox::new();
    let source = tagged_source_in(&sb, BACKSLASHED);
    let consumer = sb.dir("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/owned@v1.0.0",
            "--git",
            &source.url(),
            "--user",
        ],
    );
    sb.ok(&consumer, &["download"]);

    // The committed layer now declares the same repository without a sum.
    // The user layer's valid checksum must not satisfy frozen mode for it.
    let manifest = format!(
        "module example.com/acme/app\nskillmod 1\n\nrepo example.com/acme/owned v1.0.0 from git {}\n",
        quoted(&source.url())
    );
    write(&consumer.join("skill.mod"), &manifest);
    let (_, _, stderr) = sb.fail(&consumer, &["download", "--frozen"]);
    assert!(stderr.contains("missing checksum"), "{stderr}");
    assert!(!consumer.join("skill.sum").exists());

    sb.ok(&consumer, &["download"]);
    assert!(read(&consumer.join("skill.sum")).contains("example.com/acme/owned v1.0.0 h1:"));
    // Conversely, a stale checksum in another layer must not veto the
    // owning layer's valid sum (the repository scope succeeds; the user
    // scope reports its own mismatch).
    write(
        &sb.config.join("skill.sum"),
        "example.com/acme/owned v1.0.0 h1:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=\n",
    );
    let output = sb.run(&consumer, &["download", "--frozen", "--repo-only"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `TestLocalReplacementDoesNotResolveUnavailableRemote`.
#[test]
fn local_replacement_does_not_resolve_unavailable_remote() {
    let sb = Sandbox::new();
    let source = tagged_source(&sb);
    let replacement = sb.dir("local-replacement");
    write(
        &replacement.join("odd/layout/SKILL.md"),
        "---\nname: local-name\ndescription: Local replacement\n---\n\n# Local replacement\n",
    );
    let consumer = sb.consumer("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            "example.com/acme/replaced@v1.0.0",
            "--git",
            &source.url(),
            "--map",
            "odd/layout",
        ],
    );
    sb.ok(
        &consumer,
        &[
            "replace",
            "example.com/acme/replaced",
            "=>",
            "local",
            &replacement.to_string_lossy(),
            "--local",
        ],
    );
    let local = read(&consumer.join("skill.local.mod"));
    assert!(
        local.contains("replace example.com/acme/replaced => local \"../local-replacement\""),
        "{local}"
    );
    std::fs::rename(&source.path, sb.root.join("source.unavailable")).unwrap();
    sb.ok(
        &consumer,
        &["sync", "--agent", "codex", "--offline", "--frozen"],
    );

    let linked = consumer.join(".agents/skills/local-name/SKILL.md");
    assert!(read(&linked).contains("# Local replacement"));
    assert_eq!(
        link_target(&consumer.join(".agents/skills/local-name")),
        replacement.join("odd/layout")
    );
    // The skill.local.mod is excluded from Git.
    let exclude = read(&consumer.join(".git/info/exclude"));
    assert!(exclude.contains("/skill.local.mod"), "{exclude}");
}

/// `TestTidyPreservesLayerReferencesAndPrunesStaleData`.
#[test]
fn tidy_preserves_layer_references_and_prunes_stale_data() {
    let sb = Sandbox::new();
    let consumer = sb.dir("consumer");
    write(
        &consumer.join("skill.mod"),
        r#"module example.com/acme/app
skillmod 1

repo example.com/acme/local-only v1.0.0 from git "https://example.com/acme/local-only.git"
repo example.com/acme/team v2.0.0 from git "https://example.com/acme/team.git"
repo example.com/acme/unused v3.0.0 from git "https://example.com/acme/unused.git"

map example.com/acme/team "skills/team"

replace example.com/acme/local-only => local "../local-only"
replace example.com/acme/unused => local "../unused"
"#,
    );
    write(
        &consumer.join("skill.local.mod"),
        "skillmod 1\n\nmap example.com/acme/local-only \"skills/local\"\n\ndisable team\n",
    );
    let hash = "h1:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
    write(
        &consumer.join("skill.sum"),
        &format!(
            "example.com/acme/local-only v0.9.0 {hash}\nexample.com/acme/local-only v1.0.0 {hash}\nexample.com/acme/team v2.0.0 {hash}\nexample.com/acme/unused v3.0.0 {hash}\n"
        ),
    );
    let out = sb.ok(&consumer, &["tidy"]);
    assert!(
        out.contains("removed unused example.com/acme/unused"),
        "{out}"
    );

    let manifest = read(&consumer.join("skill.mod"));
    assert!(
        manifest.contains("repo example.com/acme/local-only v1.0.0"),
        "{manifest}"
    );
    assert!(
        manifest.contains("repo example.com/acme/team v2.0.0"),
        "{manifest}"
    );
    assert!(!manifest.contains("example.com/acme/unused"), "{manifest}");
    assert!(
        manifest.contains("replace example.com/acme/local-only => local \"../local-only\""),
        "{manifest}"
    );
    let sums = read(&consumer.join("skill.sum"));
    assert_eq!(
        sums,
        format!("example.com/acme/local-only v1.0.0 {hash}\nexample.com/acme/team v2.0.0 {hash}\n")
    );
}

/// `TestTidyDoesNotMutateManifestWhenSumIsInvalid`.
#[test]
fn tidy_does_not_mutate_manifest_when_sum_is_invalid() {
    let sb = Sandbox::new();
    let consumer = sb.dir("consumer");
    let manifest = r#"module example.com/acme/app
skillmod 1

repo example.com/acme/unused v1.0.0 from git "https://example.com/acme/unused.git"

replace example.com/acme/unused => local "../unused"
"#;
    write(&consumer.join("skill.mod"), manifest);
    write(&consumer.join("skill.sum"), "not a valid checksum line\n");
    sb.fail(&consumer, &["tidy"]);
    assert_eq!(read(&consumer.join("skill.mod")), manifest);
}

/// `TestUserScopedEditWorksOutsideProject`, adapted: the repository must be
/// declared in the user layer before it can be mapped there.
#[test]
fn user_scoped_edit_works_outside_project() {
    let sb = Sandbox::new();
    let source = tagged_source(&sb);
    let work = sb.dir("not-a-project");
    sb.ok(
        &work,
        &[
            "get",
            "example.com/acme/tools@v1.0.0",
            "--git",
            &source.url(),
            "--user",
        ],
    );
    sb.ok(
        &work,
        &["map", "example.com/acme/tools", "odd/layout", "--user"],
    );
    let user = read(&sb.config.join("skill.mod"));
    assert!(
        user.contains("map example.com/acme/tools \"odd/layout\""),
        "{user}"
    );
    assert!(!user.contains("module"), "{user}");

    // Without --user, outside a repository, edits are refused.
    let (_, _, stderr) = sb.fail(&work, &["map", "example.com/acme/tools", "odd/layout"]);
    assert!(stderr.contains("not inside a repository"), "{stderr}");
}

/// `TestGetOverlayInheritsCommittedGitSource` (local layer; the user layer
/// is independent and does not inherit).
#[test]
fn get_local_inherits_committed_git_source() {
    let sb = Sandbox::new();
    let source = SourceRepo::new(&sb, BACKSLASHED);
    source.file("README.md", "v1\n");
    source.commit(&sb, "v1");
    source.tag(&sb, "v1.0.0");
    source.file("README.md", "v1.1\n");
    source.commit(&sb, "v1.1");
    source.tag(&sb, "v1.1.0");

    let consumer = sb.dir("consumer");
    write(
        &consumer.join("skill.mod"),
        &format!(
            "module example.com/acme/app\nskillmod 1\n\nrepo example.com/acme/tools v1.0.0 from git {}\n",
            quoted(&source.url())
        ),
    );
    sb.ok(
        &consumer,
        &["get", "example.com/acme/tools@v1.1.0", "--local"],
    );
    let local = read(&consumer.join("skill.local.mod"));
    assert!(
        local.contains(&format!(
            "repo example.com/acme/tools v1.1.0 from git {}",
            quoted(&source.url())
        )),
        "{local}"
    );
    assert!(read(&consumer.join("skill.local.sum")).contains("example.com/acme/tools v1.1.0 h1:"));

    let (_, _, stderr) = sb.fail(
        &consumer,
        &["get", "example.com/acme/tools@v1.1.0", "--user"],
    );
    assert!(stderr.contains("--git"), "{stderr}");
}

/// `TestUpdatePseudoPinCanAdvanceToSemanticTag`.
#[test]
fn update_pseudo_pin_can_advance_to_semantic_tag() {
    let sb = Sandbox::new();
    let source = SourceRepo::new(&sb, "source-update-pseudo");
    source.file("README.md", "snapshot\n");
    let commit = source.commit(&sb, "snapshot");
    let consumer = sb.dir("consumer");
    sb.ok(&consumer, &["init", "example.com/acme/app"]);
    sb.ok(
        &consumer,
        &[
            "get",
            &format!("example.com/acme/tools@{commit}"),
            "--git",
            &source.url(),
        ],
    );
    let pinned = read(&consumer.join("skill.mod"));
    assert!(pinned.contains("v0.0.0-20260102030405-"), "{pinned}");
    source.tag(&sb, "v2.0.0");
    let out = sb.ok(&consumer, &["update", "example.com/acme/tools"]);
    assert!(out.contains("-> v2.0.0"), "{out}");
    let manifest = read(&consumer.join("skill.mod"));
    assert!(
        manifest.contains("repo example.com/acme/tools v2.0.0"),
        "{manifest}"
    );
}

/// `TestResolutionOnlyProjectRegistrationProtectsDownloadedSnapshots`.
#[test]
fn resolution_only_registration_protects_downloaded_snapshots() {
    for command in [&["download"][..], &["list", "--repos"][..]] {
        let sb = Sandbox::new();
        let source = tagged_source(&sb);
        let consumer = sb.dir("consumer");
        let elsewhere = sb.dir("elsewhere");
        sb.ok(&consumer, &["init", "example.com/acme/app"]);
        sb.ok(
            &consumer,
            &[
                "get",
                "example.com/acme/standalone@v1.0.0",
                "--git",
                &source.url(),
            ],
        );
        sb.ok(&consumer, command);

        let registrations: Vec<_> = std::fs::read_dir(sb.state.join("projects"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".reach.json"))
            .collect();
        assert_eq!(registrations.len(), 1, "{command:?}");

        let out = sb.ok(&elsewhere, &["cache", "gc", "--delete"]);
        assert!(
            out.contains("removed 0 unreferenced repository snapshots"),
            "{command:?}: {out}"
        );
        assert!(
            sb.cache
                .join("mod/example.com/acme/standalone/@v/v1.0.0/files")
                .is_dir()
        );
    }
}
