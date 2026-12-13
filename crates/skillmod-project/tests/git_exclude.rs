//! skillmod's block in `.git/info/exclude`.

mod support;

use std::fs;
use std::path::Path;

use skillmod_project::git_exclude::{exclude_path, render, render_labeled, write_block};
use support::{Tmp, git_init, have_git};

fn entries(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

const BLOCK_REVIEW: &str = "# BEGIN skillmod\n/skill.local.mod\n/skill.local.sum\n/.claude/skills/review\n# END skillmod\n";

#[test]
fn render_into_empty_file() {
    let out = render(
        "",
        &entries(&[
            ".claude/skills/review",
            "/skill.local.sum",
            "/skill.local.mod",
        ]),
    );
    assert_eq!(out, BLOCK_REVIEW);
}

#[test]
fn render_orders_local_entries_first_then_sorted_unique_anchored() {
    let out = render(
        "",
        &entries(&[
            "/.claude/skills/b",
            ".agents\\skills\\a",
            "/.claude/skills/b",
            "/skill.local.mod",
            " ",
        ]),
    );
    assert_eq!(
        out,
        "# BEGIN skillmod\n/skill.local.mod\n/.agents/skills/a\n/.claude/skills/b\n# END skillmod\n"
    );
}

#[test]
fn render_preserves_user_content_byte_for_byte() {
    let existing = "# user entry\r\n/build\r\n*.log";
    let out = render(existing, &entries(&["/x"]));
    assert_eq!(
        out,
        "# user entry\r\n/build\r\n*.log\n\n# BEGIN skillmod\n/x\n# END skillmod\n"
    );
    // Re-rendering is stable and the block can be removed again.
    assert_eq!(render(&out, &entries(&["/x"])), out);
    assert_eq!(render(&out, &[]), "# user entry\r\n/build\r\n*.log\n");
}

#[test]
fn render_replaces_existing_and_legacy_blocks_in_place_of_content_after_them() {
    let existing = "# user entry\n/build\n\n# BEGIN skillmod generated skill links\n/.agents/skills/old\n# END skillmod generated skill links\n/after\n# BEGIN skillmod\n/stale\n# END skillmod\n";
    let out = render(existing, &entries(&["/.agents/skills/review"]));
    assert_eq!(
        out,
        "# user entry\n/build\n\n/after\n\n# BEGIN skillmod\n/.agents/skills/review\n# END skillmod\n"
    );
}

#[test]
fn render_with_no_entries_removes_block_and_trailing_separator() {
    let existing =
        "# user entry\n/build\n\n# BEGIN skillmod\n/.agents/skills/old\n# END skillmod\n";
    assert_eq!(render(existing, &[]), "# user entry\n/build\n");
    assert_eq!(render("# BEGIN skillmod\n/x\n# END skillmod\n", &[]), "");
}

#[test]
fn render_without_block_or_entries_is_a_no_op() {
    for existing in ["", "a\n\n\n", "no newline"] {
        assert_eq!(render(existing, &[]), existing);
    }
}

#[test]
fn render_keeps_lines_after_an_unterminated_begin_marker() {
    let existing = "# BEGIN skillmod\n/user-line\n";
    assert_eq!(
        render(existing, &entries(&["/x"])),
        "/user-line\n\n# BEGIN skillmod\n/x\n# END skillmod\n"
    );
}

#[test]
fn labeled_blocks_are_kept_by_other_roots_and_dropped_when_stale() {
    let existing = "/user\n\n# BEGIN skillmod /w/svc\n/svc/x\n# END skillmod /w/svc\n\n# BEGIN skillmod\n/a\n# END skillmod\n";
    // The unlabeled block is current: nothing changes.
    assert_eq!(render(existing, &entries(&["/a"])), existing);
    // Updating it keeps the labeled block.
    assert_eq!(
        render(existing, &entries(&["/b"])),
        "/user\n\n# BEGIN skillmod /w/svc\n/svc/x\n# END skillmod /w/svc\n\n# BEGIN skillmod\n/b\n# END skillmod\n"
    );
    // Updating the labeled block keeps the unlabeled one.
    assert_eq!(
        render_labeled(existing, Some("/w/svc"), &entries(&["svc/y"]), &|_| false),
        "/user\n\n# BEGIN skillmod\n/a\n# END skillmod\n\n# BEGIN skillmod /w/svc\n/svc/y\n# END skillmod /w/svc\n"
    );
    // Updating the blocks in turn does not accumulate blank lines.
    let mut text = existing.to_owned();
    for round in 0..4 {
        let entry = format!("/e{round}");
        text = render(&text, &entries(&[entry.as_str()]));
        text = render_labeled(&text, Some("/w/svc"), &entries(&[entry.as_str()]), &|_| {
            false
        });
        assert!(!text.contains("\n\n\n"), "{text:?}");
        assert_eq!(text.matches("\n\n").count(), 2, "{text:?}");
    }
    // A stale labeled block is dropped.
    assert_eq!(
        render_labeled(existing, None, &entries(&["/a"]), &|label| label
            == "/w/svc"),
        "/user\n\n# BEGIN skillmod\n/a\n# END skillmod\n"
    );
}

#[test]
fn render_escapes_wildcards() {
    assert_eq!(
        render("", &entries(&["/my [svc]/*?/x"])),
        "# BEGIN skillmod\n/my \\[svc]/\\*\\?/x\n# END skillmod\n"
    );
}

#[test]
fn write_block_updates_a_real_repository() {
    if !have_git() {
        eprintln!("git not installed; skipping");
        return;
    }
    let repo = Tmp::new();
    git_init(&repo.path);
    let git = Path::new("git");
    let path = exclude_path(git, &repo.path).unwrap().unwrap();
    assert_eq!(
        support::canon(path.parent().unwrap()),
        repo.join(".git/info")
    );
    fs::write(&path, "# user entry\n/build\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let wanted = entries(&[
        "/skill.local.mod",
        "/skill.local.sum",
        "/.claude/skills/review",
    ]);
    assert!(write_block(git, &repo.path, &wanted).unwrap());
    assert!(
        !write_block(git, &repo.path, &wanted).unwrap(),
        "idempotent"
    );
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text, format!("# user entry\n/build\n\n{BLOCK_REVIEW}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn write_block_creates_missing_info_directory() {
    if !have_git() {
        return;
    }
    let repo = Tmp::new();
    git_init(&repo.path);
    let _ = fs::remove_dir_all(repo.join(".git/info"));
    assert!(write_block(Path::new("git"), &repo.path, &entries(&["/x"])).unwrap());
    assert!(repo.join(".git/info/exclude").is_file());
}

#[test]
fn write_block_outside_a_work_tree_does_nothing() {
    if !have_git() {
        return;
    }
    let dir = Tmp::new();
    // Make sure no enclosing repository is found.
    let ceiling = dir.path.parent().unwrap().to_owned();
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&dir.path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .env("GIT_CEILING_DIRECTORIES", &ceiling)
        .output()
        .unwrap();
    if out.status.success() {
        return; // the temp directory is inside some repository
    }
    assert_eq!(exclude_path(Path::new("git"), &dir.path).unwrap(), None);
    assert!(!write_block(Path::new("git"), &dir.path, &entries(&["/x"])).unwrap());
}

#[test]
fn missing_git_program_is_an_error() {
    let dir = Tmp::new();
    assert!(exclude_path(&dir.join("no-such-git"), &dir.path).is_err());
}
