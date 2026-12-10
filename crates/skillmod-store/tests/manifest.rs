//! `skill.mod` parse / format / validate / revision-checked writes (ported
//! from Go `internal/modfile`, adapted to the alias-free grammar).

mod support;

use std::path::Path;

use skillmod_store::manifest::{
    MapDecl, MapNames, Position, ReplaceDecl, Severity, SkillDir, read_manifest, write_manifest,
    write_raw_if_unchanged,
};
use skillmod_store::{GitUrl, Layer, Manifest, Revision, StoreError};
use support::{Temp, repo_path, version};

const HEADER: &str = "module github.com/acme/root\nskillmod 1\n";

fn parse(layer: Layer, text: &str) -> Result<Manifest, String> {
    Manifest::parse(layer, Some(Path::new("skill.mod")), text)
        .map(|p| p.manifest)
        .map_err(|d| d.to_string())
}

fn parse_err(layer: Layer, text: &str) -> String {
    match parse(layer, text) {
        Ok(m) => panic!("parse succeeded: {m:?}"),
        Err(e) => e,
    }
}

#[test]
fn parse_format_round_trip() {
    let input = r#"// the order and blocks are intentionally non-canonical
module github.com/acme/product
skillmod 1

map (
  github.com/acme/quality-skills "./skills/review"
  github.com/acme/quality-skills ./skills/repair   # trailing comment
)
repo (
  github.com/acme/quality-skills v2.1.3 from git https://github.com/acme/quality-skills.git
  github.com/acme/ops v0.0.0-20260819123456-0123456789ab from git "ssh://git@github.com/acme/ops.git"
)
disable (
  personal-note
  debug-tools
)
replace (
  github.com/acme/quality-skills => local ../quality-skills
  github.com/acme/ops => local "../ops skills"
)
"#;
    let manifest = parse(Layer::Repository, input).unwrap();
    assert_eq!(manifest.repos.len(), 2);
    assert_eq!(
        manifest.repos[0].source.as_str(),
        "https://github.com/acme/quality-skills.git"
    );
    assert_eq!(manifest.maps.len(), 2);
    assert_eq!(manifest.maps[0].dir.as_str(), "skills/review");
    let pos = manifest.maps[0].pos.as_ref().unwrap();
    assert_eq!((pos.line, pos.column), (6, 3));

    let want = r#"module github.com/acme/product
skillmod 1

repo github.com/acme/ops v0.0.0-20260819123456-0123456789ab from git "ssh://git@github.com/acme/ops.git"
repo github.com/acme/quality-skills v2.1.3 from git "https://github.com/acme/quality-skills.git"

map github.com/acme/quality-skills "skills/repair"
map github.com/acme/quality-skills "skills/review"

replace github.com/acme/ops => local "../ops skills"
replace github.com/acme/quality-skills => local "../quality-skills"

disable debug-tools
disable personal-note
"#;
    assert_eq!(manifest.format(), want);
    let again = parse(Layer::Repository, want).unwrap();
    assert_eq!(again.format(), want);

    // Name order when names are known.
    let mut names = MapNames::new();
    names.insert(
        (
            "github.com/acme/quality-skills".into(),
            "skills/repair".into(),
        ),
        "zz-repair".into(),
    );
    names.insert(
        (
            "github.com/acme/quality-skills".into(),
            "skills/review".into(),
        ),
        "aa-review".into(),
    );
    let named = manifest.format_with_names(&names);
    assert!(
        named.find("skills/review").unwrap() < named.find("skills/repair").unwrap(),
        "{named}"
    );
    // Unknown names sort after known ones.
    names.remove(&(
        "github.com/acme/quality-skills".into(),
        "skills/review".into(),
    ));
    let partial = manifest.format_with_names(&names);
    assert!(partial.find("skills/repair").unwrap() < partial.find("skills/review").unwrap());
}

#[test]
fn module_is_optional() {
    let manifest = parse(Layer::Repository, "skillmod 1\n").unwrap();
    assert_eq!(manifest.module, None);
    assert_eq!(manifest.format(), "skillmod 1\n");
}

#[test]
fn versions_do_not_use_path_major_coupling() {
    for v in [
        "v2.0.0",
        "v18.4.1-rc.2",
        "v0.0.0-20260819123456-0123456789ab",
    ] {
        let text = format!(
            "{HEADER}repo github.com/acme/skills/v1 {v} from git \"https://github.com/acme/skills.git\"\n"
        );
        parse(Layer::Repository, &text).unwrap();
    }
    for v in ["main", "release-2026", "v1.2", "1.2.3", "v1.2.3+metadata"] {
        let text = format!(
            "{HEADER}repo github.com/acme/skills {v} from git \"https://github.com/acme/skills.git\"\n"
        );
        let err = parse_err(Layer::Repository, &text);
        assert!(
            err.contains("invalid canonical semantic version"),
            "{v}: {err}"
        );
    }
}

#[test]
fn map_may_reference_repo_from_another_layer() {
    let manifest = parse(
        Layer::Local,
        "skillmod 1\nmap github.com/acme/not-declared-here \"skills/review\"\n",
    )
    .unwrap();
    assert_eq!(
        manifest.maps[0].repo.as_str(),
        "github.com/acme/not-declared-here"
    );
}

#[test]
fn layer_shapes() {
    let local = parse(
        Layer::Local,
        r#"skillmod 1
repo github.com/acme/personal v1.0.0 from git "https://github.com/acme/personal.git"
map github.com/acme/personal "debug"
replace github.com/acme/personal => local "../personal"
disable noisy
"#,
    )
    .unwrap();
    assert_eq!(local.layer, Layer::Local);
    assert_eq!(
        (
            local.repos.len(),
            local.maps.len(),
            local.replaces.len(),
            local.disables.len()
        ),
        (1, 1, 1, 1)
    );

    for layer in [Layer::Local, Layer::User] {
        let err = parse_err(layer, "module github.com/acme/not-allowed\nskillmod 1\n");
        assert!(err.contains("module is only allowed"), "{layer}: {err}");
        let err = parse_err(layer, "");
        assert!(err.contains("missing skillmod 1"), "{layer}: {err}");
    }
}

#[test]
fn user_layer_disable_is_a_warning() {
    let parsed = Manifest::parse(Layer::User, None, "skillmod 1\ndisable noisy\n").unwrap();
    assert_eq!(parsed.warnings.len(), 1);
    assert_eq!(parsed.warnings[0].severity, Severity::Warning);
    assert!(parsed.warnings[0].message.contains("no effect"));
    let parsed = Manifest::parse(Layer::Local, None, "skillmod 1\ndisable noisy\n").unwrap();
    assert!(parsed.warnings.is_empty());
}

#[test]
fn unmapped_repo_is_a_warning() {
    let parsed = Manifest::parse(
        Layer::Repository,
        None,
        "skillmod 1\nrepo github.com/acme/x v1.0.0 from git \"https://github.com/acme/x.git\"\n",
    )
    .unwrap();
    assert_eq!(parsed.warnings.len(), 1);
    assert!(
        parsed.warnings[0].message.contains("no map"),
        "{:?}",
        parsed.warnings
    );
    assert_eq!(
        parsed.manifest.unreferenced_repos(),
        [repo_path("github.com/acme/x")]
    );
}

#[test]
fn old_and_unknown_directives_are_rejected() {
    for directive in [
        "source", "skill", "require", "depends", "use", "pin", "exclude",
    ] {
        let err = parse_err(
            Layer::Repository,
            &format!("{HEADER}{directive} anything\n"),
        );
        assert!(
            err.contains(&format!("unknown directive \"{directive}\"")),
            "{err}"
        );
    }
    let err = parse_err(
        Layer::Repository,
        &format!("{HEADER}map github.com/acme/skills \"skills/review\" as review\n"),
    );
    assert!(err.contains("aliases are not supported"), "{err}");
}

#[test]
fn required_header() {
    for (text, want) in [
        (
            "module github.com/acme/root\n",
            "missing skillmod 1 directive",
        ),
        (
            "module github.com/acme/root\nskillmod 2\n",
            "unsupported skillmod version \"2\" (want 1)",
        ),
        ("skillmod 1\nskillmod 1\n", "duplicate skillmod directive"),
        (
            "module a/b\nmodule a/c\nskillmod 1\n",
            "duplicate module directive",
        ),
    ] {
        let err = parse_err(Layer::Repository, text);
        assert!(err.contains(want), "{text:?}: {err}");
    }
}

#[test]
fn git_source_validation() {
    for source in [
        r"C:\work\skills",
        "/work/skills",
        "git@example.com:acme/skills.git",
        "ssh://git@example.com/acme/skills.git",
    ] {
        let text = format!(
            "{HEADER}repo github.com/acme/skills v1.0.0 from git {}\n",
            quote(source)
        );
        parse(Layer::Repository, &text).unwrap_or_else(|e| panic!("{source}: {e}"));
    }
    for (source, want) in [
        ("C:skills", "relative Git source"),
        ("../skills", "relative Git source"),
        ("./repository", "relative Git source"),
        ("git://example.com/x", "insecure"),
        ("https://token@example.com/x", "userinfo"),
    ] {
        let text = format!(
            "{HEADER}repo github.com/acme/skills v1.0.0 from git {}\n",
            quote(source)
        );
        let err = parse_err(Layer::Repository, &text);
        assert!(err.contains(want), "{source}: {err}");
    }
}

fn quote(s: &str) -> String {
    format!("{s:?}")
}

#[test]
fn diagnostics_have_positions_and_are_all_reported() {
    let err = Manifest::parse(
        Layer::Repository,
        Some(Path::new("bad.mod")),
        "module github.com/acme/root\nskillmod 1\nrepo github.com/acme/dep v1.0.0 from registry \"https://registry.example.com\"\nmap github.com/acme/dep \"unterminated\n",
    )
    .unwrap_err();
    let message = err.to_string();
    for want in [
        "bad.mod:3:38: unsupported source kind \"registry\" (want git)",
        "bad.mod:4:25: unterminated quoted string",
    ] {
        assert!(message.contains(want), "missing {want:?} in:\n{message}");
    }
    assert!(err.has_errors());
    assert_eq!(err.errors().count(), 2);
}

#[test]
fn block_errors() {
    for (text, want) in [
        ("skillmod 1\nrepo (\n", "repo block is missing closing )"),
        ("skillmod 1\n)\n", "unexpected )"),
        (
            "skillmod 1\nmodule (\n)\n",
            "module cannot be a block directive",
        ),
        ("skillmod 1\ndisable ( x\n", "unexpected tokens after ("),
        (
            "skillmod 1\ndisable (\n  a (\n)\n",
            "unexpected ( inside disable block",
        ),
        ("skillmod 1\ndisable (\n) x\n", "unexpected tokens after )"),
    ] {
        let err = parse_err(Layer::Repository, text);
        assert!(err.contains(want), "{text:?}: {err}");
    }
}

#[test]
fn size_limit() {
    let big = " ".repeat(skillmod_store::manifest::MAX_MANIFEST_BYTES + 1);
    let err = parse_err(Layer::Repository, &big);
    assert!(err.contains("manifest exceeds"), "{err}");

    let temp = Temp::new();
    let path = temp.path().join("skill.mod");
    std::fs::write(&path, big).unwrap();
    let err = read_manifest(Layer::Repository, &path).unwrap_err();
    assert!(err.to_string().contains("manifest exceeds"), "{err}");
}

#[test]
fn duplicate_keys_are_rejected() {
    let err = parse_err(
        Layer::Repository,
        &format!(
            r#"{HEADER}repo github.com/acme/skills v1.0.0 from git "https://github.com/acme/skills.git"
repo github.com/acme/skills v1.1.0 from git "https://github.com/acme/skills.git"
map github.com/acme/skills "one"
map github.com/acme/skills "./one/"
replace github.com/acme/skills => local "../one"
replace github.com/acme/skills => local "../two"
disable shared
disable shared
"#
        ),
    );
    for want in [
        "duplicate repository github.com/acme/skills",
        "duplicate map of github.com/acme/skills \"one\"",
        "duplicate replacement for github.com/acme/skills",
        "duplicate disable of \"shared\"",
    ] {
        assert!(err.contains(want), "missing {want:?}:\n{err}");
    }
}

#[test]
fn map_directory_validation() {
    for (dir, normalized) in [
        (".", "."),
        ("./skills/review", "skills/review"),
        ("skills//review/", "skills/review"),
        ("skills/x/../review", "skills/review"),
    ] {
        let m = parse(
            Layer::Repository,
            &format!("{HEADER}map github.com/acme/skills {}\n", quote(dir)),
        )
        .unwrap();
        assert_eq!(m.maps[0].dir.as_str(), normalized);
    }
    for dir in [
        "../review",
        "..\\review",
        "/skills/review",
        "C:\\skills",
        "C:/skills",
        "",
        "a/../../b",
    ] {
        let err = parse_err(
            Layer::Repository,
            &format!("{HEADER}map github.com/acme/skills {}\n", quote(dir)),
        );
        assert!(err.contains("must be a relative path"), "{dir:?}: {err}");
    }
    assert_eq!(
        SkillDir::new("skills/review").unwrap().file_name(),
        Some("review")
    );
    assert_eq!(SkillDir::new(".").unwrap().file_name(), None);
}

#[test]
fn disable_names_follow_the_skill_name_rule() {
    for name in ["CodeReview", "code_review", "code--review", "-x"] {
        let err = parse_err(Layer::Repository, &format!("{HEADER}disable {name}\n"));
        assert!(err.contains("invalid skill name"), "{name}: {err}");
    }
}

#[test]
fn logical_path_validation() {
    for (text, want) in [
        ("module ../root\nskillmod 1\n", "invalid module path"),
        (
            "skillmod 1\nrepo ../skills v1.0.0 from git \"https://github.com/acme/skills.git\"\n",
            "invalid repository path",
        ),
        ("skillmod 1\nmap ../skills .\n", "invalid repository path"),
        (
            "skillmod 1\nreplace ../skills => local ../skills\n",
            "invalid repository path",
        ),
    ] {
        let err = parse_err(Layer::Repository, text);
        assert!(err.contains(want), "{text:?}: {err}");
    }
}

#[test]
fn replace_is_local_only() {
    for line in [
        "replace github.com/acme/skills => github.com/acme/fork",
        "replace github.com/acme/skills => ../skills",
        "replace github.com/acme/skills v1.0.0 => local ../skills",
    ] {
        let err = parse_err(Layer::Repository, &format!("{HEADER}{line}\n"));
        assert!(err.contains("replace expects"), "{line}: {err}");
    }
    let err = parse_err(
        Layer::Repository,
        &format!("{HEADER}replace github.com/acme/skills => remote ../x\n"),
    );
    assert!(err.contains("must be local"), "{err}");
    let err = parse_err(
        Layer::Repository,
        &format!("{HEADER}replace github.com/acme/skills => local \"  \"\n"),
    );
    assert!(err.contains("cannot be empty"), "{err}");
}

#[test]
fn crlf_and_raw_strings() {
    let m = parse(
        Layer::Repository,
        "skillmod 1\r\nmap github.com/acme/x `skills/a b`\r\n",
    )
    .unwrap();
    assert_eq!(m.maps[0].dir.as_str(), "skills/a b");
}

#[test]
fn edit_helpers() {
    let mut m = Manifest::new(Layer::Repository);
    let decl = |v: &str| skillmod_store::manifest::RepoDecl {
        path: repo_path("github.com/acme/x"),
        version: version(v),
        source: GitUrl::parse("https://github.com/acme/x.git").unwrap(),
        pos: None,
    };
    assert!(m.upsert_repo(decl("v1.0.0")).is_none());
    assert_eq!(
        m.upsert_repo(decl("v1.1.0")).unwrap().version.as_str(),
        "v1.0.0"
    );
    assert_eq!(m.repos.len(), 1);
    let map = MapDecl {
        repo: repo_path("github.com/acme/x"),
        dir: SkillDir::new("a").unwrap(),
        pos: None,
    };
    assert!(m.add_map(map.clone()));
    assert!(!m.add_map(map.clone()));
    assert!(m.add_map(MapDecl {
        dir: SkillDir::new("b").unwrap(),
        ..map.clone()
    }));
    assert!(
        m.remove_map(&map.repo, &SkillDir::new("b").unwrap())
            .is_some()
    );
    let replace = ReplaceDecl {
        repo: repo_path("github.com/acme/x"),
        local_dir: "../x".into(),
        pos: None,
    };
    assert!(m.upsert_replace(replace.clone()).is_none());
    assert!(m.upsert_replace(replace).is_some());
    assert!(m.add_disable("noisy"));
    assert!(!m.add_disable("noisy"));
    assert!(m.remove_disable("noisy"));
    assert!(!m.remove_disable("noisy"));
    assert!(m.unreferenced_repos().is_empty());

    let removed = m.remove_repo(&repo_path("github.com/acme/x"));
    assert!(removed.decl.is_some());
    assert_eq!(removed.maps.len(), 1);
    assert!(removed.replace.is_some());
    assert!(m.repos.is_empty() && m.maps.is_empty() && m.replaces.is_empty());
}

#[test]
fn read_write_with_revisions() {
    let temp = Temp::new();
    let path = temp.path().join("repo").join("skill.mod");

    let absent = read_manifest(Layer::Repository, &path).unwrap();
    assert!(!absent.exists());
    assert_eq!(absent.revision, Revision::absent());
    assert_eq!(absent.text, None);
    assert!(matches!(absent.parsed, Ok(None)));
    let mut manifest = absent.manifest_or_empty().unwrap();
    assert_eq!(manifest.layer, Layer::Repository);

    manifest.module = Some(repo_path("github.com/acme/root"));
    manifest.add_disable("noisy");
    let rev1 = write_manifest(&path, &manifest, None, &absent.revision).unwrap();
    let doc = read_manifest(Layer::Repository, &path).unwrap();
    assert_eq!(doc.revision, rev1);
    assert_eq!(
        doc.text.as_deref(),
        Some("module github.com/acme/root\nskillmod 1\n\ndisable noisy\n")
    );
    assert_eq!(doc.manifest_or_empty().unwrap().disables.len(), 1);
    assert_eq!(Revision::of_file(&path).unwrap(), rev1);
    assert!(rev1.0.starts_with("sha256:"));

    // A stale revision is refused and nothing is written.
    let err = write_manifest(&path, &manifest, None, &Revision::absent()).unwrap_err();
    assert!(matches!(err, StoreError::Conflict { .. }), "{err}");

    // An external edit is never overwritten.
    std::fs::write(&path, "skillmod 1\n").unwrap();
    let err = write_manifest(&path, &manifest, None, &rev1).unwrap_err();
    match err {
        StoreError::Conflict {
            expected, actual, ..
        } => {
            assert_eq!(expected, rev1);
            assert_eq!(actual, Revision::of_bytes(b"skillmod 1\n"));
        }
        other => panic!("{other}"),
    }

    // Undo restores exact bytes, and deleting goes back to absent.
    let current = Revision::of_file(&path).unwrap();
    let original = "module github.com/acme/root\nskillmod 1\n\n\n# hand-written\ndisable noisy\n";
    let restored = write_raw_if_unchanged(&path, Some(original.as_bytes()), &current).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    assert!(write_raw_if_unchanged(&path, None, &current).is_err());
    assert_eq!(
        write_raw_if_unchanged(&path, None, &restored).unwrap(),
        Revision::absent()
    );
    assert!(!path.exists());
}

#[test]
fn invalid_manifests_are_returned_with_diagnostics() {
    let temp = Temp::new();
    let path = temp.path().join("skill.local.mod");
    std::fs::write(&path, "skillmod 1\nbogus\n").unwrap();
    let doc = read_manifest(Layer::Local, &path).unwrap();
    assert!(doc.exists());
    assert_eq!(doc.text.as_deref(), Some("skillmod 1\nbogus\n"));
    let diagnostics = doc.parsed.as_ref().unwrap_err();
    let pos = diagnostics.0[0].pos.as_ref().unwrap();
    assert_eq!(
        pos,
        &Position {
            file: Some(path.clone()),
            line: 2,
            column: 1
        }
    );
    assert!(matches!(
        doc.manifest_or_empty(),
        Err(StoreError::Manifest(_))
    ));

    std::fs::write(&path, b"skillmod 1\n\xff\n").unwrap();
    let doc = read_manifest(Layer::Local, &path).unwrap();
    assert!(doc.parsed.unwrap_err().to_string().contains("UTF-8"));
}

#[test]
fn writes_validate_and_preserve_mode() {
    let temp = Temp::new();
    let path = temp.path().join("skill.mod");
    std::fs::write(&path, "old\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    }
    let rev = Revision::of_file(&path).unwrap();

    // Invalid manifests are never written.
    let mut bad = Manifest::new(Layer::Local);
    bad.module = Some(repo_path("github.com/acme/root"));
    let err = write_manifest(&path, &bad, None, &rev).unwrap_err();
    assert!(matches!(err, StoreError::Manifest(_)), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\n");

    let manifest = parse(
        Layer::Repository,
        &format!("{HEADER}map github.com/acme/z \"z\"\nmap github.com/acme/a \"a\"\n"),
    )
    .unwrap();
    write_manifest(&path, &manifest, None, &rev).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.find("acme/a").unwrap() < text.find("acme/z").unwrap(),
        "{text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn format_is_deterministic_and_pure() {
    let manifest = parse(
        Layer::Repository,
        &format!(
            r#"{HEADER}repo github.com/acme/z v1.2.0 from git "https://github.com/acme/z.git"
repo github.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
map github.com/acme/z "z"
map github.com/acme/a "a"
replace github.com/acme/z => local "../z"
disable z-last
disable a-first
"#
        ),
    )
    .unwrap();
    let before = manifest.clone();
    assert_eq!(manifest.format(), manifest.format());
    assert_eq!(manifest, before);
    // Serde round trip (used by front ends).
    let json = serde_json::to_string(&manifest).unwrap();
    let back: Manifest = serde_json::from_str(&json).unwrap();
    assert_eq!(back, manifest);
}
