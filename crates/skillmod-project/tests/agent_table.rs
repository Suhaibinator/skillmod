//! Invariants of the data-driven agent table.

use std::collections::HashSet;

use skillmod_project::agents::{AgentId, DirBase, agent_table, find_agent, resolve_agents};

#[test]
fn ids_are_unique_and_lowercase() {
    let mut seen = HashSet::new();
    for agent in agent_table() {
        assert!(seen.insert(agent.id), "duplicate agent id {}", agent.id);
        assert!(
            agent
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'-'),
            "{}",
            agent.id
        );
    }
}

#[test]
fn every_agent_reads_project_and_user_dirs_with_correct_bases() {
    for agent in agent_table() {
        assert!(
            !agent.project_dirs.is_empty(),
            "{} has no project dirs",
            agent.id
        );
        assert!(!agent.user_dirs.is_empty(), "{} has no user dirs", agent.id);
        assert!(
            agent
                .project_dirs
                .iter()
                .all(|d| d.base == DirBase::Project)
        );
        assert!(agent.user_dirs.iter().all(|d| d.base == DirBase::Home));
        for dir in agent.project_dirs.iter().chain(agent.user_dirs) {
            assert!(
                !dir.path.starts_with('/') && !dir.path.contains(".."),
                "{}",
                dir.path
            );
        }
    }
}

#[test]
fn resolve_agents_keeps_table_order_and_rejects_unknown() {
    let picked = resolve_agents(&[AgentId::new("codex"), AgentId::new("claude")]).unwrap();
    let ids: Vec<_> = picked.iter().map(|a| a.id).collect();
    assert_eq!(ids, ["claude", "codex"]);
    assert!(resolve_agents(&[AgentId::new("nope")]).is_err());
    assert!(find_agent("gemini").is_some());
}

use skillmod_project::agents::{
    AGENT_TABLE_VERSION, AgentFact, AgentSpec, ClashRule, ExtraSourceKind, Fact, ParentClash,
    SymlinkSupport, Tier, VERIFIED_ON,
};

fn agent(id: &str) -> &'static AgentSpec {
    find_agent(id).unwrap()
}

fn paths(dirs: &[skillmod_project::agents::SkillDirSpec]) -> Vec<&str> {
    dirs.iter().map(|d| d.path).collect()
}

fn extra_kinds(a: &AgentSpec) -> Vec<(ExtraSourceKind, Option<&'static str>)> {
    a.extra_sources
        .known()
        .unwrap()
        .iter()
        .map(|s| (s.kind, s.directory))
        .collect()
}

#[test]
fn table_lists_the_design_agents_in_order() {
    let ids: Vec<_> = agent_table()
        .iter()
        .map(|a| (a.id, a.display_name))
        .collect();
    assert_eq!(
        ids,
        [
            ("claude", "Claude Code"),
            ("codex", "Codex"),
            ("gemini", "Gemini CLI"),
            ("copilot", "GitHub Copilot"),
            ("cursor", "Cursor"),
        ]
    );
    assert_eq!(AGENT_TABLE_VERSION, 3);
}

#[test]
fn user_config_dirs_detect_each_agent() {
    let dirs: Vec<_> = agent_table()
        .iter()
        .map(|a| (a.id, a.user_config_dir))
        .collect();
    assert_eq!(
        dirs,
        [
            ("claude", Fact::Known(".claude")),
            ("codex", Fact::Known(".codex")),
            ("gemini", Fact::Known(".gemini")),
            ("copilot", Fact::Known(".copilot")),
            ("cursor", Fact::Known(".cursor")),
        ]
    );
}

#[test]
fn claude_code_matches_its_documentation() {
    let a = agent("claude");
    assert_eq!(paths(a.project_dirs), [".claude/skills"]);
    assert_eq!(paths(a.user_dirs), [".claude/skills"]);
    assert_eq!(a.walks_parents, Fact::Known(true));
    // Enterprise over personal, and personal over project.
    assert_eq!(
        a.clash_rule,
        Fact::Known(ClashRule::Precedence {
            tiers: &[Tier::Other, Tier::User, Tier::Project]
        })
    );
    assert_eq!(a.parent_clash, Fact::Known(ParentClash::AllLoad));
    assert_eq!(a.symlinks, Fact::Known(SymlinkSupport::Follows));
    let extra = extra_kinds(a);
    assert_eq!(extra[0].0, ExtraSourceKind::Managed);
    let managed = extra[0].1.expect("enterprise skills are inspectable");
    assert!(
        managed.ends_with("ClaudeCode/.claude/skills")
            || managed == "/etc/claude-code/.claude/skills"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        managed,
        "/Library/Application Support/ClaudeCode/.claude/skills"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(managed, "/etc/claude-code/.claude/skills");
    assert_eq!(
        extra[1..],
        [
            (ExtraSourceKind::Plugin, None),
            (ExtraSourceKind::BuiltIn, None),
            (ExtraSourceKind::AccountSynced, None),
            (ExtraSourceKind::Mcp, None),
        ]
    );
    assert!(a.is_reserved_name("synced"));
    assert!(a.is_reserved_name("SYNCED"));
    assert!(a.is_reserved_name("anthropic-skills"));
    assert!(!a.is_reserved_name("review"));
    assert_eq!(a.recursive_skill_dirs, Fact::Unknown);
}

#[test]
fn codex_matches_its_documentation() {
    let a = agent("codex");
    assert_eq!(paths(a.project_dirs), [".agents/skills"]);
    assert_eq!(paths(a.user_dirs), [".agents/skills"]);
    assert_eq!(a.walks_parents, Fact::Known(true));
    assert_eq!(a.clash_rule, Fact::Known(ClashRule::ShowsAll));
    assert_eq!(a.parent_clash, Fact::Known(ParentClash::AllLoad));
    assert_eq!(a.symlinks, Fact::Known(SymlinkSupport::Follows));
    assert_eq!(
        extra_kinds(a),
        [
            (ExtraSourceKind::System, Some("/etc/codex/skills")),
            (ExtraSourceKind::BuiltIn, None),
            (ExtraSourceKind::Plugin, None),
        ]
    );
    assert!(a.reserved_names.is_empty());
}

#[test]
fn gemini_matches_its_documentation() {
    let a = agent("gemini");
    // `.agents` beats `.gemini` within a tier, so it is listed first.
    assert_eq!(paths(a.project_dirs), [".agents/skills", ".gemini/skills"]);
    assert_eq!(paths(a.user_dirs), [".agents/skills", ".gemini/skills"]);
    assert_eq!(
        a.clash_rule,
        Fact::Known(ClashRule::Precedence {
            tiers: &[Tier::Project, Tier::User, Tier::Other]
        })
    );
    assert_eq!(a.walks_parents, Fact::Unknown);
    assert_eq!(a.symlinks, Fact::Known(SymlinkSupport::Follows));
    assert_eq!(
        extra_kinds(a),
        [
            (ExtraSourceKind::Plugin, None),
            (ExtraSourceKind::BuiltIn, None)
        ]
    );
}

#[test]
fn copilot_matches_its_documentation() {
    let a = agent("copilot");
    // Copilot CLI's documented priority order.
    assert_eq!(
        paths(a.project_dirs),
        [".github/skills", ".agents/skills", ".claude/skills"]
    );
    assert_eq!(paths(a.user_dirs), [".copilot/skills", ".agents/skills"]);
    assert_eq!(a.clash_rule, Fact::Known(ClashRule::VariesBySurface));
    assert_eq!(a.walks_parents, Fact::Unknown);
    assert_eq!(a.symlinks, Fact::Unknown);
    assert_eq!(
        extra_kinds(a),
        [
            (ExtraSourceKind::Plugin, None),
            (ExtraSourceKind::BuiltIn, None),
            (ExtraSourceKind::Managed, None),
            (ExtraSourceKind::Plugin, None),
            (ExtraSourceKind::Mcp, None),
        ]
    );
}

#[test]
fn cursor_matches_its_documentation() {
    let a = agent("cursor");
    assert_eq!(
        paths(a.project_dirs),
        [
            ".agents/skills",
            ".cursor/skills",
            ".claude/skills",
            ".codex/skills"
        ]
    );
    assert_eq!(
        paths(a.user_dirs),
        [
            ".agents/skills",
            ".cursor/skills",
            ".claude/skills",
            ".codex/skills"
        ]
    );
    assert_eq!(a.symlinks, Fact::Known(SymlinkSupport::Unreliable));
    assert!(
        a.verification
            .of(AgentFact::Symlinks)
            .source
            .starts_with("secondary source"),
        "the symlink fact is not from official documentation"
    );
    assert_eq!(a.clash_rule, Fact::Unknown);
    assert_eq!(a.walks_parents, Fact::Unknown);
    assert_eq!(a.recursive_skill_dirs, Fact::Known(true));
    assert_eq!(
        extra_kinds(a),
        [
            (ExtraSourceKind::BuiltIn, None),
            (ExtraSourceKind::Plugin, None)
        ]
    );
}

#[test]
fn every_fact_is_sourced_and_verified_on_the_release_check_date() {
    assert_eq!(VERIFIED_ON, "2026-12-09");
    for agent in agent_table() {
        for fact in AgentFact::ALL {
            let v = agent.verification.of(fact);
            assert!(
                v.source.contains("https://"),
                "{} {:?}: {}",
                agent.id,
                fact,
                v.source
            );
            assert!(
                !v.source.contains("docs/design.md"),
                "{} {:?} still cites the design table",
                agent.id,
                fact
            );
            assert_eq!(v.verified_on, Some(VERIFIED_ON), "{} {:?}", agent.id, fact);
        }
        assert!(agent.verification.any_verified());
        // A fact left unknown must say the documentation is silent (or not
        // representable), never cite a page as if it stated the fact.
        for fact in agent.unknown_facts() {
            let source = agent.verification.of(fact).source;
            assert!(
                source.contains("unknown"),
                "{} {:?}: {source}",
                agent.id,
                fact
            );
        }
    }
}

#[test]
fn unknown_facts_are_listed() {
    assert_eq!(
        agent("claude").unknown_facts(),
        [AgentFact::RecursiveSkillDirs]
    );
    assert_eq!(
        agent("codex").unknown_facts(),
        [AgentFact::RecursiveSkillDirs]
    );
    assert_eq!(
        agent("gemini").unknown_facts(),
        [AgentFact::WalksParents, AgentFact::RecursiveSkillDirs]
    );
    assert_eq!(
        agent("copilot").unknown_facts(),
        [
            AgentFact::WalksParents,
            AgentFact::Symlinks,
            AgentFact::RecursiveSkillDirs
        ]
    );
    assert_eq!(
        agent("cursor").unknown_facts(),
        [AgentFact::WalksParents, AgentFact::ClashRule]
    );
    assert_eq!(AgentFact::ClashRule.field_name(), "clash_rule");
    assert_eq!(AgentFact::ParentClash.field_name(), "parent_clash");
    assert_eq!(
        AgentFact::RecursiveSkillDirs.field_name(),
        "recursive_skill_dirs"
    );
}
