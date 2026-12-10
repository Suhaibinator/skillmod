//! Windows-only linker tests: links are directory junctions there (no
//! administrator rights or Developer Mode needed), and paths compare
//! case-insensitively. The Unix counterparts in `projection.rs` use
//! symlinks.

#![cfg(windows)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use skillmod_project::ProjectError;
use skillmod_project::agents::find_agent;
use skillmod_project::projection::{
    LinkRequest, Linker, ProjectionPlan, ProjectionScope, plan_projection, read_dir_link,
};
use skillmod_project::skill::SkillName;
use support::{Tmp, canon, write_skill};

struct Fixture {
    repo: Tmp,
    _state: Tmp,
    cache: Tmp,
    linker: Linker,
}

impl Fixture {
    fn new() -> Fixture {
        let state = Tmp::new();
        let linker = Linker::new(state.join("projects"), "skillmod-test-no-git");
        Fixture {
            repo: Tmp::new(),
            _state: state,
            cache: Tmp::new(),
            linker,
        }
    }

    fn plan(&self) -> ProjectionPlan {
        plan_projection(
            &ProjectionScope::Repository {
                root: self.repo.path.clone(),
            },
            &[find_agent("codex").unwrap()],
        )
    }

    fn skill(&self, version: &str, name: &str) -> PathBuf {
        write_skill(&self.cache.join(version), name, "test")
    }
}

fn req(name: &str, target: &Path) -> LinkRequest {
    LinkRequest {
        name: SkillName::new(name).unwrap(),
        target: target.to_path_buf(),
    }
}

/// The raw reparse-point tag check: a junction, not a symlink.
fn is_junction(path: &Path) -> bool {
    use std::os::windows::fs::{FileTypeExt, MetadataExt};
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let meta = fs::symlink_metadata(path).unwrap();
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && meta.file_type().is_symlink()
        && meta.file_type().is_symlink_dir()
}

#[test]
fn reconcile_creates_junctions_and_is_idempotent() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let plan = fx.plan();
    let report = fx
        .linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    let link = fx.repo.join(".agents/skills/review");
    assert_eq!(report.created, vec![link.clone()]);
    assert!(is_junction(&link));
    // Read through the junction.
    assert!(link.join("SKILL.md").is_file());
    // `read_dir_link` drops the `\\?\` / `\??\` prefix the junction stores.
    let raw = read_dir_link(&link).unwrap().unwrap();
    assert!(!raw.to_string_lossy().starts_with(r"\\?\"), "{raw:?}");
    assert_eq!(canon(&raw), canon(&target));
    assert!(
        fx.linker
            .verify(&plan, &[req("review", &target)])
            .unwrap()
            .is_empty()
    );

    // A second reconcile changes nothing.
    let again = fx
        .linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    assert!(!again.changed(), "{again:?}");
}

#[test]
fn target_paths_compare_case_insensitively() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let plan = fx.plan();
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    // The same directory spelled in another case is the same target: no
    // churn, and verification agrees.
    let shouting = PathBuf::from(target.to_string_lossy().to_uppercase());
    assert!(
        shouting.join("SKILL.md").is_file(),
        "NTFS is case-insensitive"
    );
    let again = fx
        .linker
        .reconcile(&plan, &[req("review", &shouting)])
        .unwrap();
    assert!(!again.changed(), "{again:?}");
    assert!(
        fx.linker
            .verify(&plan, &[req("review", &shouting)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn retarget_and_prune_leave_the_cache_untouched() {
    let fx = Fixture::new();
    let v1 = fx.skill("v1", "review");
    let v2 = fx.skill("v2", "review");
    let plan = fx.plan();
    fx.linker.reconcile(&plan, &[req("review", &v1)]).unwrap();
    let report = fx.linker.reconcile(&plan, &[req("review", &v2)]).unwrap();
    let link = fx.repo.join(".agents/skills/review");
    assert_eq!(report.updated, vec![link.clone()]);
    assert_eq!(canon(&link), canon(&v2));
    let report = fx.linker.reconcile(&plan, &[]).unwrap();
    assert_eq!(report.removed, vec![link.clone()]);
    assert!(fs::symlink_metadata(&link).is_err());
    // Removing a junction never deletes through it.
    assert!(v1.join("SKILL.md").is_file());
    assert!(v2.join("SKILL.md").is_file());
    // No staging leftovers next to the link.
    let leftovers: Vec<_> = fs::read_dir(fx.repo.join(".agents/skills"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn read_only_targets_are_linked_and_unlinked() {
    // Cache entries are read-only; a junction to one must still be
    // removable, and removing it must leave the target read-only.
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let skill_file = target.join("SKILL.md");
    let mut perms = fs::metadata(&skill_file).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&skill_file, perms).unwrap();
    let plan = fx.plan();
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    fx.linker.reconcile(&plan, &[]).unwrap();
    assert!(fs::metadata(&skill_file).unwrap().permissions().readonly());
    let mut perms = fs::metadata(&skill_file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&skill_file, perms).unwrap();
}

#[test]
fn unmanaged_junction_is_a_collision() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let other = fx.skill("other", "review");
    let link = fx.repo.join(".agents/skills/review");
    support::link(&link, &other);
    let err = fx
        .linker
        .reconcile(&fx.plan(), &[req("review", &target)])
        .unwrap_err();
    assert!(
        matches!(err, ProjectError::UnmanagedCollision { .. }),
        "{err}"
    );
    assert_eq!(canon(&link), canon(&other));
}

#[test]
fn changed_managed_junction_is_not_overwritten() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let other = fx.skill("other", "review");
    let plan = fx.plan();
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    let link = fx.repo.join(".agents/skills/review");
    fs::remove_dir(&link).unwrap();
    support::link(&link, &other);
    let err = fx
        .linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap_err();
    assert!(
        matches!(err, ProjectError::UnmanagedCollision { .. }),
        "{err}"
    );
    assert_eq!(canon(&link), canon(&other));
}

#[test]
fn junctioned_projection_parent_is_rejected() {
    let fx = Fixture::new();
    let outside = Tmp::new();
    outside.mkdir("skills");
    support::link(&fx.repo.join(".agents"), &outside.path);
    let target = fx.skill("v1", "review");
    let err = fx
        .linker
        .reconcile(&fx.plan(), &[req("review", &target)])
        .unwrap_err();
    assert!(
        matches!(err, ProjectError::SymlinkedProjectionParent { .. }),
        "{err}"
    );
    assert!(fs::symlink_metadata(outside.join("skills/review")).is_err());
}
