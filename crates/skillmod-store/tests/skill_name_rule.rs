//! The Agent Skills name rule duplicated in the store for `disable`.

use skillmod_store::manifest::validate::is_valid_skill_name;

#[test]
fn accepts_valid_names() {
    for name in ["a", "review", "code-review", "a1-b2", &"x".repeat(64)] {
        assert!(is_valid_skill_name(name), "{name}");
    }
}

#[test]
fn rejects_invalid_names() {
    for name in ["", "-a", "a-", "a--b", "A", "a_b", "a.b", &"x".repeat(65)] {
        assert!(!is_valid_skill_name(name), "{name}");
    }
}
