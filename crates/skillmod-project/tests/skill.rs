//! `SKILL.md` parsing and Agent Skills validation (ported from the Go
//! `internal/skill` tests, plus the specification's name and description
//! rules).

mod support;

use std::fs;

use skillmod_project::ProjectError;
use skillmod_project::skill::{
    MAX_DESCRIPTION_LEN, MAX_SKILL_FILE_BYTES, NameCheck, SkillDoc, SkillName, SpecViolation,
    read_skill_dir, validate_mapping_dir,
};
use support::{Tmp, skill_text, write_skill, write_skill_named};

#[test]
fn skill_name_accepts_spec_names() {
    for name in ["a", "review", "code-review", "a1-b2", "0", &"x".repeat(64)] {
        assert!(SkillName::new(name).is_ok(), "{name}");
    }
}

#[test]
fn skill_name_reports_every_violation() {
    use SpecViolation::*;
    let cases: Vec<(String, Vec<SpecViolation>)> = vec![
        ("".into(), vec![NameEmpty]),
        ("x".repeat(65), vec![NameTooLong { len: 65 }]),
        ("A".into(), vec![NameInvalidCharacters]),
        ("a_b".into(), vec![NameInvalidCharacters]),
        ("a.b".into(), vec![NameInvalidCharacters]),
        ("é".into(), vec![NameInvalidCharacters]),
        ("-a".into(), vec![NameHyphenPlacement]),
        ("a-".into(), vec![NameHyphenPlacement]),
        ("a--b".into(), vec![NameHyphenPlacement]),
        (
            "-A-".into(),
            vec![NameInvalidCharacters, NameHyphenPlacement],
        ),
        (
            format!("-{}", "Z".repeat(64)),
            vec![
                NameTooLong { len: 65 },
                NameInvalidCharacters,
                NameHyphenPlacement,
            ],
        ),
    ];
    for (name, want) in cases {
        assert_eq!(SkillName::new(&name).unwrap_err(), want, "{name:?}");
    }
}

#[test]
fn skill_name_serde_validates() {
    let ok: SkillName = serde_json::from_str("\"review\"").unwrap();
    assert_eq!(ok.as_str(), "review");
    assert!(serde_json::from_str::<SkillName>("\"Bad\"").is_err());
    assert_eq!(serde_json::to_string(&ok).unwrap(), "\"review\"");
}

#[test]
fn parse_handles_bom_crlf_and_preserves_extra_fields_in_order() {
    let text = "\u{feff}---\r\nname: release-check\r\ndescription: Check releases\r\nsettings:\r\n  strict: true\r\nallowed-tools:\r\n  - shell\r\n---\r\n# Body\r\n";
    let doc = SkillDoc::parse(text);
    assert!(doc.is_valid(), "{:?}", doc.violations);
    let meta = doc.metadata().unwrap();
    assert_eq!(meta.name.as_str(), "release-check");
    assert_eq!(meta.description, "Check releases");
    assert_eq!(meta.extra_fields, ["settings", "allowed-tools"]);
}

#[test]
fn parse_trims_description_but_not_name() {
    let doc = SkillDoc::parse("---\nname: review\ndescription: |\n  Multi\n  line\n---\n");
    assert!(doc.is_valid(), "{:?}", doc.violations);
    assert_eq!(doc.name.as_deref(), Some("review"));
    assert_eq!(doc.description.as_deref(), Some("Multi\nline"));
    // Quoted blanks are part of the name agents read, which breaks the
    // specification's character rule.
    let doc = SkillDoc::parse("---\nname: '  review '\ndescription: d\n---\n");
    assert_eq!(doc.violations, [SpecViolation::NameInvalidCharacters]);
    assert_eq!(doc.name.as_deref(), Some("  review "));
}

#[test]
fn parse_reports_structural_problems() {
    use SpecViolation::*;
    let cases = [
        ("name: review\ndescription: test\n---\n", MissingFrontmatter),
        ("", MissingFrontmatter),
        (
            "---\nname: review\ndescription: test\n",
            UnterminatedFrontmatter,
        ),
    ];
    for (text, want) in cases {
        assert_eq!(SkillDoc::parse(text).violations, vec![want], "{text:?}");
    }
    for text in [
        "---\nname: [\ndescription: test\n---\n",
        "---\nname: one\nname: two\ndescription: test\n---\n",
        "---\n- a list\n---\n",
    ] {
        let doc = SkillDoc::parse(text);
        assert!(
            matches!(doc.violations.as_slice(), [InvalidYaml { .. }]),
            "{text:?}: {:?}",
            doc.violations
        );
        assert!(doc.metadata().is_none());
    }
}

#[test]
fn parse_reports_every_field_violation_and_keeps_what_it_can() {
    use SpecViolation::*;
    let doc = SkillDoc::parse("---\nname: Review_Tool\n---\nbody");
    assert_eq!(doc.name.as_deref(), Some("Review_Tool"));
    assert_eq!(
        doc.violations,
        vec![NameInvalidCharacters, DescriptionMissing]
    );

    let cases: Vec<(&str, Vec<SpecViolation>)> = vec![
        ("---\ndescription: d\n---\n", vec![NameMissing]),
        (
            "---\nname: [review]\ndescription: d\n---\n",
            vec![NameNotString],
        ),
        ("---\nname: 42\ndescription: d\n---\n", vec![NameNotString]),
        ("---\nname:\ndescription: d\n---\n", vec![NameEmpty]),
        ("---\nname: ''\ndescription: d\n---\n", vec![NameEmpty]),
        (
            "---\nname: review\ndescription: 42\n---\n",
            vec![DescriptionNotString],
        ),
        (
            "---\nname: review\ndescription: '  '\n---\n",
            vec![DescriptionEmpty],
        ),
        (
            "---\nname: review\ndescription:\n---\n",
            vec![DescriptionEmpty],
        ),
        ("---\n---\n", vec![NameMissing, DescriptionMissing]),
    ];
    for (text, want) in cases {
        assert_eq!(SkillDoc::parse(text).violations, want, "{text:?}");
    }
}

#[test]
fn description_length_is_counted_in_characters() {
    let ok = "é".repeat(MAX_DESCRIPTION_LEN);
    let doc = SkillDoc::parse(&skill_text("review", &ok));
    assert!(doc.is_valid(), "{:?}", doc.violations);

    let long = "d".repeat(MAX_DESCRIPTION_LEN + 1);
    let doc = SkillDoc::parse(&skill_text("review", &long));
    assert_eq!(
        doc.violations,
        vec![SpecViolation::DescriptionTooLong {
            len: MAX_DESCRIPTION_LEN + 1
        }]
    );
    // The over-long description is still reported for display.
    assert_eq!(doc.description.as_deref(), Some(long.as_str()));
}

#[test]
fn violations_display_readably() {
    let doc = SkillDoc::parse("---\nname: Bad--\n---\n");
    let text: Vec<String> = doc.violations.iter().map(|v| v.to_string()).collect();
    assert_eq!(
        text,
        [
            "name may contain only a-z, 0-9, and -",
            "name may not start or end with - or contain --",
            "description is missing"
        ]
    );
}

#[test]
fn read_skill_dir_reports_file_level_problems() {
    let tmp = Tmp::new();
    let missing = tmp.mkdir("missing");
    assert_eq!(
        read_skill_dir(&missing, NameCheck::Skip)
            .unwrap()
            .violations,
        vec![SpecViolation::MissingFile]
    );
    assert_eq!(
        read_skill_dir(&tmp.join("does-not-exist"), NameCheck::Skip)
            .unwrap()
            .violations,
        vec![SpecViolation::MissingFile]
    );

    let as_dir = tmp.mkdir("as-dir/SKILL.md");
    assert!(as_dir.is_dir());
    assert_eq!(
        read_skill_dir(&tmp.join("as-dir"), NameCheck::Skip)
            .unwrap()
            .violations,
        vec![SpecViolation::MissingFile]
    );

    let binary = tmp.mkdir("binary");
    fs::write(binary.join("SKILL.md"), b"---\nname: \xff\n---\n").unwrap();
    assert_eq!(
        read_skill_dir(&binary, NameCheck::Skip).unwrap().violations,
        vec![SpecViolation::NotUtf8]
    );

    let big = tmp.mkdir("big");
    let mut data = skill_text("big", "d").into_bytes();
    data.resize(MAX_SKILL_FILE_BYTES as usize + 1, b'x');
    fs::write(big.join("SKILL.md"), &data).unwrap();
    assert_eq!(
        read_skill_dir(&big, NameCheck::Skip).unwrap().violations,
        vec![SpecViolation::FileTooLarge {
            size: MAX_SKILL_FILE_BYTES + 1
        }]
    );
}

#[test]
fn read_skill_dir_checks_directory_name_only_when_asked() {
    let tmp = Tmp::new();
    let dir = write_skill_named(&tmp.path, "folder", "review", "d");
    assert!(read_skill_dir(&dir, NameCheck::Skip).unwrap().is_valid());
    assert_eq!(
        read_skill_dir(&dir, NameCheck::MatchDirectory)
            .unwrap()
            .violations,
        vec![SpecViolation::NameDirectoryMismatch {
            name: "review".into(),
            directory: "folder".into()
        }]
    );
    let good = write_skill(&tmp.path, "review", "d");
    assert!(
        read_skill_dir(&good, NameCheck::MatchDirectory)
            .unwrap()
            .is_valid()
    );
}

#[cfg(unix)]
#[test]
fn read_skill_dir_follows_a_linked_skill_directory() {
    let tmp = Tmp::new();
    let target = write_skill(&tmp.join("cache"), "review", "d");
    let link = tmp.join("agents/review");
    support::link(&link, &target);
    let doc = read_skill_dir(&link, NameCheck::MatchDirectory).unwrap();
    assert!(doc.is_valid(), "{:?}", doc.violations);
}

#[test]
fn validate_mapping_dir_accepts_valid_skills() {
    let tmp = Tmp::new();
    write_skill_named(
        &tmp.join("skills"),
        "review-dir",
        "review",
        "Review changes",
    );
    for dir in [
        "skills/review-dir",
        "./skills/review-dir",
        "skills/x/../review-dir",
    ] {
        let meta = validate_mapping_dir(&tmp.path, dir).unwrap();
        assert_eq!(meta.name.as_str(), "review", "{dir}");
        assert_eq!(meta.description, "Review changes");
    }
    fs::write(tmp.join("SKILL.md"), skill_text("root-skill", "d")).unwrap();
    assert_eq!(
        validate_mapping_dir(&tmp.path, ".").unwrap().name.as_str(),
        "root-skill"
    );
}

#[test]
fn validate_mapping_dir_rejects_lexical_escapes_before_touching_disk() {
    let tmp = Tmp::new();
    let absolute = tmp.join("absolute").to_string_lossy().into_owned();
    for dir in [
        "",
        "../outside",
        "skills/../../outside",
        "..\\outside",
        "/etc",
        absolute.as_str(),
        "C:/x",
    ] {
        assert!(
            matches!(
                validate_mapping_dir(&tmp.path, dir),
                Err(ProjectError::EscapesRoot { .. })
            ),
            "{dir:?}"
        );
    }
}

#[test]
fn validate_mapping_dir_reports_missing_and_invalid_skills() {
    let tmp = Tmp::new();
    assert!(matches!(
        validate_mapping_dir(&tmp.path, "nope"),
        Err(ProjectError::MissingSkillFile { .. })
    ));
    tmp.mkdir("empty");
    assert!(matches!(
        validate_mapping_dir(&tmp.path, "empty"),
        Err(ProjectError::MissingSkillFile { .. })
    ));
    let bad = tmp.mkdir("bad");
    fs::write(bad.join("SKILL.md"), "---\nname: Bad\n---\n").unwrap();
    match validate_mapping_dir(&tmp.path, "bad") {
        Err(ProjectError::InvalidSkill { violations, .. }) => assert_eq!(
            violations,
            vec![
                SpecViolation::NameInvalidCharacters,
                SpecViolation::DescriptionMissing
            ]
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn validate_mapping_dir_requires_the_exact_on_disk_spelling() {
    // On a case-insensitive file system "CRLF" opens "crlf", but the
    // manifest would not resolve on a case-sensitive one.
    let tmp = Tmp::new();
    write_skill(&tmp.join("skills"), "crlf", "d");
    validate_mapping_dir(&tmp.path, "skills/crlf").unwrap();
    for dir in ["skills/CRLF", "Skills/crlf"] {
        assert!(validate_mapping_dir(&tmp.path, dir).is_err(), "{dir}");
    }
}

#[test]
fn quoted_name_with_surrounding_whitespace_is_invalid() {
    let doc = SkillDoc::parse("---\nname: \" quoted\"\ndescription: d\n---\n");
    assert!(
        doc.violations
            .contains(&SpecViolation::NameInvalidCharacters),
        "{doc:?}"
    );
    // A plain scalar's trailing blanks are not part of the YAML value.
    let doc = SkillDoc::parse("---\nname: plain   \ndescription: d\n---\n");
    assert!(doc.is_valid(), "{doc:?}");
    assert_eq!(doc.name.as_deref(), Some("plain"));
}

#[cfg(unix)]
#[test]
fn validate_mapping_dir_rejects_any_symlink_within_the_skill() {
    let tmp = Tmp::new();
    let dir = write_skill(&tmp.join("skills"), "review", "d");
    fs::write(dir.join("notes.txt"), "notes").unwrap();
    std::os::unix::fs::symlink("notes.txt", dir.join("notes-link.txt")).unwrap();
    assert!(matches!(
        validate_mapping_dir(&tmp.path, "skills/review"),
        Err(ProjectError::SymlinkInSkill { .. })
    ));
}

#[cfg(unix)]
#[test]
fn validate_mapping_dir_rejects_a_linked_skill_directory_inside_the_root() {
    let tmp = Tmp::new();
    let real = write_skill(&tmp.join("real"), "review", "d");
    std::os::unix::fs::symlink(&real, tmp.join("alias")).unwrap();
    assert!(matches!(
        validate_mapping_dir(&tmp.path, "alias"),
        Err(ProjectError::SymlinkInSkill { .. })
    ));
}

#[cfg(unix)]
#[test]
fn validate_mapping_dir_rejects_symlinked_parent_escape() {
    let tmp = Tmp::new();
    let outside = Tmp::new();
    write_skill(&outside.path, "review", "Outside");
    let root = tmp.mkdir("root");
    std::os::unix::fs::symlink(&outside.path, root.join("skills")).unwrap();
    assert!(matches!(
        validate_mapping_dir(&root, "skills/review"),
        Err(ProjectError::EscapesRoot { .. })
    ));
}
