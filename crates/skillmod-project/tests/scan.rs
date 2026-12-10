//! Bounded snapshot scanning and selection by name.

mod support;

use std::fs;

use skillmod_project::ProjectError;
use skillmod_project::scan::{ScanLimits, scan_skills};
use skillmod_project::skill::SkillName;
use support::{Tmp, skill_text, write_skill, write_skill_named};

fn names(names: &[&str]) -> Vec<SkillName> {
    names.iter().map(|n| SkillName::new(n).unwrap()).collect()
}

#[test]
fn scan_finds_nested_skills_sorted_and_skips_git() {
    let tmp = Tmp::new();
    fs::write(tmp.join("SKILL.md"), skill_text("root", "d")).unwrap();
    write_skill(&tmp.join("skills"), "review", "d");
    write_skill(&tmp.join("skills/review/nested"), "inner", "d");
    write_skill(&tmp.join("a"), "first", "d");
    write_skill(&tmp.join(".git"), "hidden", "d");
    write_skill(&tmp.join("deep/.git/x"), "hidden2", "d");
    let bad = tmp.mkdir("bad");
    fs::write(bad.join("SKILL.md"), "no frontmatter").unwrap();

    let scan = scan_skills(&tmp.path, ScanLimits::default()).unwrap();
    let dirs: Vec<&str> = scan.skills.iter().map(|s| s.dir.as_str()).collect();
    assert_eq!(
        dirs,
        [
            ".",
            "a/first",
            "bad",
            "skills/review",
            "skills/review/nested/inner"
        ]
    );
    assert!(!scan.truncated);
    assert!(!scan.find_dir("bad").unwrap().doc.is_valid());
    assert_eq!(
        scan.find_dir("skills/review").unwrap().doc.name.as_deref(),
        Some("review")
    );
}

#[cfg(unix)]
#[test]
fn scan_never_follows_symlinks() {
    let tmp = Tmp::new();
    let outside = Tmp::new();
    write_skill(&outside.path, "outside", "d");
    std::os::unix::fs::symlink(&outside.path, tmp.join("linked")).unwrap();
    let real = write_skill(&tmp.join("real"), "real", "d");
    std::os::unix::fs::symlink(
        real.join("SKILL.md"),
        tmp.mkdir("file-link").join("SKILL.md"),
    )
    .unwrap();
    let scan = scan_skills(&tmp.path, ScanLimits::default()).unwrap();
    let dirs: Vec<&str> = scan.skills.iter().map(|s| s.dir.as_str()).collect();
    assert_eq!(dirs, ["real/real"]);
}

#[test]
fn scan_depth_limit_truncates() {
    let tmp = Tmp::new();
    write_skill(&tmp.join("a/b/c"), "deep", "d");
    write_skill(&tmp.path, "shallow", "d");
    let limits = ScanLimits {
        max_depth: 2,
        max_dirs: 100,
    };
    let scan = scan_skills(&tmp.path, limits).unwrap();
    let dirs: Vec<&str> = scan.skills.iter().map(|s| s.dir.as_str()).collect();
    assert_eq!(dirs, ["shallow"]);
    assert!(scan.truncated);

    let scan = scan_skills(
        &tmp.path,
        ScanLimits {
            max_depth: 4,
            max_dirs: 100,
        },
    )
    .unwrap();
    assert_eq!(scan.skills.len(), 2);
    assert!(!scan.truncated);
}

#[test]
fn scan_directory_limit_truncates() {
    let tmp = Tmp::new();
    for i in 0..10 {
        write_skill(&tmp.path, &format!("s{i}"), "d");
    }
    let scan = scan_skills(
        &tmp.path,
        ScanLimits {
            max_depth: 8,
            max_dirs: 4,
        },
    )
    .unwrap();
    assert!(scan.truncated);
    assert_eq!(scan.skills.len(), 3, "root plus three children visited");
}

#[test]
fn scan_of_missing_root_is_an_error() {
    let tmp = Tmp::new();
    assert!(scan_skills(&tmp.join("nope"), ScanLimits::default()).is_err());
}

#[test]
fn select_by_name_picks_unique_valid_skills_in_request_order() {
    let tmp = Tmp::new();
    write_skill_named(&tmp.join("skills"), "review-dir", "review", "d");
    write_skill(&tmp.join("skills"), "lint", "d");
    write_skill(&tmp.join("one"), "dup", "d");
    write_skill(&tmp.join("two"), "dup", "d");
    let bad = tmp.mkdir("bad/broken");
    fs::write(bad.join("SKILL.md"), "---\nname: broken\n---\n").unwrap();
    let scan = scan_skills(&tmp.path, ScanLimits::default()).unwrap();

    let picked = scan.select_by_name(&names(&["lint", "review"])).unwrap();
    let dirs: Vec<&str> = picked.iter().map(|s| s.dir.as_str()).collect();
    assert_eq!(dirs, ["skills/lint", "skills/review-dir"]);

    match scan.select_by_name(&names(&["dup"])) {
        Err(ProjectError::AmbiguousName { name, dirs }) => {
            assert_eq!(name, "dup");
            assert_eq!(dirs, ["one/dup", "two/dup"]);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        scan.select_by_name(&names(&["missing"])),
        Err(ProjectError::NameNotFound { .. })
    ));
    // Invalid skills are never candidates.
    assert!(matches!(
        scan.select_by_name(&names(&["broken"])),
        Err(ProjectError::NameNotFound { .. })
    ));
}
