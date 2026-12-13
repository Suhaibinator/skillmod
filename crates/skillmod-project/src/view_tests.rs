//! Effective-view tests against fixture directories. Every test uses a
//! fake home, repository, cache and system root inside temp directories.

use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::agents::find_agent;
use crate::projection::{LinkRequest, Linker, ProjectionScope, create_dir_link, plan_projection};

fn canon(p: &Path) -> PathBuf {
    fsutil::canonicalize(p).unwrap()
}

struct World {
    _dirs: Vec<tempfile::TempDir>,
    repo: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    sys: PathBuf,
    linker: Linker,
}

impl World {
    fn new() -> World {
        let dirs: Vec<tempfile::TempDir> = (0..5).map(|_| tempfile::tempdir().unwrap()).collect();
        let p = |i: usize| canon(dirs[i].path());
        let linker = Linker::new(p(4).join("projects"), "skillmod-test-no-git");
        World {
            repo: p(0),
            home: p(1),
            cache: p(2),
            sys: p(3),
            linker,
            _dirs: dirs,
        }
    }

    fn repo_scope(&self) -> ProjectionScope {
        ProjectionScope::Repository {
            root: self.repo.clone(),
        }
    }

    fn user_scope(&self) -> ProjectionScope {
        ProjectionScope::User {
            home: self.home.clone(),
        }
    }

    /// A managed skill whose content lives in the cache.
    fn managed(&self, name: &str, origin: ManagedOrigin, version: &str) -> ManagedSkill {
        let target = write_skill(&self.cache.join(version), name, &format!("{name} skill"));
        ManagedSkill {
            name: SkillName::new(name).unwrap(),
            origin,
            source: ManagedSource {
                repo: "github.com/acme/tools".into(),
                version: Some(version.into()),
                dir: format!("skills/{name}"),
                replacement: None,
            },
            target,
        }
    }

    fn sync(&self, scope: ProjectionScope, agents: &[&str], skills: &[&ManagedSkill]) {
        let specs: Vec<&AgentSpec> = agents.iter().map(|a| find_agent(a).unwrap()).collect();
        let plan = plan_projection(&scope, &specs);
        let links: Vec<LinkRequest> = skills
            .iter()
            .map(|m| LinkRequest {
                name: m.name.clone(),
                target: m.target.clone(),
            })
            .collect();
        self.linker.reconcile(&plan, &links).unwrap();
    }

    fn view(&self, agent: &str, managed: &[ManagedSkill], start: Option<&Path>) -> EffectiveView {
        self.view_with_repo(agent, managed, Some(&self.repo), start)
    }

    fn view_with_repo(
        &self,
        agent: &str,
        managed: &[ManagedSkill],
        repo: Option<&Path>,
        start: Option<&Path>,
    ) -> EffectiveView {
        self.view_spec(find_agent(agent).unwrap(), managed, repo, start)
    }

    fn view_spec(
        &self,
        agent: &AgentSpec,
        managed: &[ManagedSkill],
        repo: Option<&Path>,
        start: Option<&Path>,
    ) -> EffectiveView {
        let ownership = [
            self.linker.ownership(&self.repo_scope()).unwrap(),
            self.linker.ownership(&self.user_scope()).unwrap(),
        ];
        compute_view_in(
            &ViewInputs {
                agent,
                home: &self.home,
                repo_root: repo,
                start_dir: start,
                managed,
                ownership: &ownership,
            },
            Some(&self.sys),
            None,
        )
        .unwrap()
        .0
    }
}

fn write_skill(parent: &Path, name: &str, description: &str) -> PathBuf {
    write_skill_named(parent, name, name, description)
}

fn write_skill_named(parent: &Path, dir: &str, name: &str, description: &str) -> PathBuf {
    let dir = parent.join(dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nbody\n"),
    )
    .unwrap();
    dir
}

fn summary(view: &EffectiveView) -> Vec<(String, String, String)> {
    view.entries
        .iter()
        .map(|e| {
            let origin = match &e.origin {
                Origin::ParentDirectory { .. } => "parent".to_owned(),
                Origin::Other { .. } => "other".to_owned(),
                o => format!("{o:?}"),
            };
            let status = match &e.status {
                EntryStatus::Active => "active",
                EntryStatus::Shadowed { .. } => "shadowed",
                EntryStatus::Duplicate { .. } => "duplicate",
                EntryStatus::BrokenLink { .. } => "broken",
                EntryStatus::Invalid { .. } => "invalid",
            };
            (e.name.clone(), origin, status.to_owned())
        })
        .collect()
}

fn s(name: &str, origin: &str, status: &str) -> (String, String, String) {
    (name.into(), origin.into(), status.into())
}

impl World {
    /// Where the view reads Claude Code's enterprise skills (re-rooted
    /// under the fake system root).
    fn claude_managed_dir(&self) -> PathBuf {
        let sources = find_agent("claude").unwrap().extra_sources.known().unwrap();
        let dir = sources
            .iter()
            .find_map(|s| s.directory)
            .expect("an inspectable managed directory");
        let rest = match dir.split_once(':') {
            Some((drive, rest)) if drive.len() == 1 => rest,
            _ => dir,
        };
        fsutil::join_slash(&self.sys, rest)
    }
}

#[test]
fn estimate_and_rule_descriptions() {
    assert_eq!(estimate_context_cost("review", "test").tokens, 7);
    assert_eq!(estimate_context_cost("", "").tokens, 4);
    assert_eq!(
        ShadowRule::Tier {
            winner: Tier::User,
            loser: Tier::Project
        }
        .describe(),
        "user skills take precedence over project skills"
    );
    assert!(ShadowRule::DirectoryOrder.describe().contains("earlier"));
    assert!(ShadowRule::NearerDirectory.describe().contains("nearer"));
}

#[test]
fn claude_attributes_layers_and_personal_beats_project() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let lint = w.managed("lint", ManagedOrigin::LocalLayer, "v2.0.0");
    let mut personal = w.managed("review", ManagedOrigin::UserLayer, "v9.0.0");
    personal.source.repo = "github.com/me/skills".into();
    w.sync(w.repo_scope(), &["claude"], &[&review, &lint]);
    w.sync(w.user_scope(), &["claude"], &[&personal]);
    write_skill(&w.repo.join(".claude/skills"), "notes", "Project notes");
    write_skill(&w.home.join(".claude/skills"), "todo", "Personal todo");
    let managed = [review.clone(), lint.clone(), personal.clone()];

    let view = w.view("claude", &managed, None);
    assert_eq!(view.agent.as_str(), "claude");
    assert_eq!(view.agent_name, "Claude Code");
    assert_eq!(view.repo_root.as_deref(), Some(w.repo.as_path()));
    assert_eq!(view.start_dir.as_deref(), Some(w.repo.as_path()));
    assert_eq!(
        view.read_dirs,
        [
            w.repo.join(".claude/skills"),
            w.home.join(".claude/skills"),
            w.claude_managed_dir()
        ]
    );
    assert_eq!(
        summary(&view),
        [
            s("lint", "LocalLayer", "active"),
            s("notes", "UnmanagedProject", "active"),
            s("review", "RepositoryLayer", "shadowed"),
            s("review", "UserLayer", "active"),
            s("todo", "UnmanagedUser", "active"),
        ]
    );
    let repo_review = &view.entries[2];
    let user_review = &view.entries[3];
    assert_eq!(
        repo_review.status,
        EntryStatus::Shadowed {
            winner: user_review.id,
            rule: ShadowRule::Tier {
                winner: Tier::User,
                loser: Tier::Project
            }
        }
    );
    assert_eq!(repo_review.loaded, Loaded::No);
    assert_eq!(user_review.loaded, Loaded::Yes);
    let link = view.entries[0].location.link.as_ref().unwrap();
    assert_eq!(link.repo.as_deref(), Some("github.com/acme/tools"));
    assert_eq!(link.version.as_deref(), Some("v2.0.0"));
    assert_eq!(link.dir.as_deref(), Some("skills/lint"));
    assert!(link.target_exists);
    assert_eq!(
        user_review.location.link.as_ref().unwrap().repo.as_deref(),
        Some("github.com/me/skills")
    );
    assert_eq!(view.entries[1].location.link, None);
    assert_eq!(view.entries[1].location.tier, Tier::Project);
    assert_eq!(view.entries_named("review").count(), 2);
    assert_eq!(view.entry(user_review.id), Some(user_review));

    let loaded_cost: u32 = view
        .entries
        .iter()
        .filter(|e| e.loaded == Loaded::Yes)
        .map(|e| e.context_cost.tokens)
        .sum();
    assert_eq!(
        view.totals,
        ViewTotals {
            entries: 5,
            active: 4,
            shadowed: 1,
            duplicates: 0,
            broken: 0,
            invalid: 0,
            startup_cost: TokenEstimate {
                tokens: loaded_cost
            },
            startup_cost_upper: TokenEstimate {
                tokens: loaded_cost
            },
        }
    );
    assert_eq!(
        view.entries[1].context_cost,
        estimate_context_cost("notes", "Project notes")
    );
    let unknown: Vec<_> = view.unknown_sources.iter().map(|u| u.kind).collect();
    assert_eq!(
        unknown,
        [
            ExtraSourceKind::Plugin,
            ExtraSourceKind::BuiltIn,
            ExtraSourceKind::AccountSynced,
            ExtraSourceKind::Mcp
        ]
    );
    assert!(view.caveats.is_empty());
    assert!(view.pending.is_empty());
}

#[test]
fn claude_walks_parents_and_loads_every_depth() {
    let w = World::new();
    let start = w.repo.join("a/b");
    fs::create_dir_all(&start).unwrap();
    write_skill(&start.join(".claude/skills"), "x", "start");
    write_skill(&w.repo.join("a/.claude/skills"), "x", "middle");
    write_skill(&w.repo.join(".claude/skills"), "x", "root");

    let view = w.view("claude", &[], Some(&start));
    assert_eq!(
        view.read_dirs,
        [
            start.join(".claude/skills"),
            w.repo.join("a/.claude/skills"),
            w.repo.join(".claude/skills"),
            w.home.join(".claude/skills"),
            w.claude_managed_dir(),
        ]
    );
    // Claude Code docs: a project-root skill and a nested skill both load
    // (the nested one under a directory-qualified name).
    assert_eq!(
        summary(&view),
        [
            s("x", "UnmanagedProject", "active"),
            s("x", "parent", "duplicate"),
            s("x", "UnmanagedProject", "duplicate"),
        ]
    );
    assert_eq!(
        view.entries[1].origin,
        Origin::ParentDirectory {
            dir: w.repo.join("a")
        }
    );
    assert_eq!(
        view.entries[2].status,
        EntryStatus::Duplicate {
            others: vec![EntryId(0), EntryId(1)],
            resolution: DuplicateResolution::LoadsAll,
            same_target: false,
        }
    );
    assert!(view.entries.iter().all(|e| e.loaded == Loaded::Yes));

    // A personal skill still beats every project copy.
    write_skill(&w.home.join(".claude/skills"), "x", "personal");
    let view = w.view("claude", &[], Some(&start));
    assert_eq!(
        summary(&view),
        [
            s("x", "UnmanagedProject", "shadowed"),
            s("x", "parent", "shadowed"),
            s("x", "UnmanagedProject", "shadowed"),
            s("x", "UnmanagedUser", "active"),
        ]
    );
}

#[test]
fn parent_clash_rule_comes_from_the_table() {
    let w = World::new();
    let start = w.repo.join("a");
    write_skill(&start.join(".claude/skills"), "x", "start");
    write_skill(&w.repo.join(".claude/skills"), "x", "root");
    let mut spec = *find_agent("claude").unwrap();

    spec.parent_clash = Fact::Known(ParentClash::NearerWins);
    let view = w.view_spec(&spec, &[], Some(&w.repo), Some(&start));
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Shadowed {
            winner: EntryId(0),
            rule: ShadowRule::NearerDirectory
        }
    );
    assert_eq!(view.entries[1].loaded, Loaded::No);
    assert!(view.caveats.is_empty());

    spec.parent_clash = Fact::Unknown;
    let view = w.view_spec(&spec, &[], Some(&w.repo), Some(&start));
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Duplicate {
            others: vec![EntryId(0)],
            resolution: DuplicateResolution::Unknown,
            same_target: false,
        }
    );
    assert_eq!(view.entries[1].loaded, Loaded::Maybe);
    let facts: Vec<&str> = view.caveats.iter().map(|c| c.fact.as_str()).collect();
    assert_eq!(facts, ["parent_clash"]);
}

#[test]
fn claude_enterprise_skills_beat_personal_and_project() {
    let w = World::new();
    write_skill(&w.repo.join(".claude/skills"), "x", "project");
    write_skill(&w.home.join(".claude/skills"), "x", "personal");
    let managed_dir = w.claude_managed_dir();
    write_skill(&managed_dir, "x", "enterprise");
    write_skill(&managed_dir, "policy", "enterprise only");

    let view = w.view("claude", &[], None);
    assert_eq!(
        summary(&view),
        [
            s("x", "UnmanagedProject", "shadowed"),
            s("x", "UnmanagedUser", "shadowed"),
            s("policy", "other", "active"),
            s("x", "other", "active"),
        ]
    );
    for e in &view.entries[..2] {
        assert_eq!(
            e.status,
            EntryStatus::Shadowed {
                winner: EntryId(3),
                rule: ShadowRule::Tier {
                    winner: Tier::Other,
                    loser: e.location.tier
                }
            }
        );
        assert_eq!(e.loaded, Loaded::No);
    }
    assert_eq!(view.entries[3].location.tier, Tier::Other);
    assert_eq!(
        view.entries[3].origin,
        Origin::Other {
            source: "Enterprise skills in the managed settings directory".into()
        }
    );
}

#[test]
fn claude_skips_reserved_names() {
    let w = World::new();
    let user = w.home.join(".claude/skills");
    // claude.ai account skills live here; it is not a skill itself.
    write_skill(&user.join("synced"), "pdf", "synced from claude.ai");
    write_skill(
        &w.repo.join(".claude/skills"),
        "Synced",
        "reserved in any case",
    );
    write_skill(
        &w.repo.join(".claude/skills"),
        "anthropic-skills",
        "reserved",
    );
    write_skill(&user, "todo", "personal");

    let view = w.view("claude", &[], None);
    assert_eq!(summary(&view), [s("todo", "UnmanagedUser", "active")]);
    assert!(view.caveats.is_empty());
    // Other agents reading the same directory do not reserve the name.
    let cursor = w.view("cursor", &[], None);
    assert!(cursor.entries.iter().any(|e| e.name == "anthropic-skills"));
}

#[test]
fn unknown_recursion_is_a_caveat_when_a_folder_holds_skills() {
    let w = World::new();
    let dir = w.repo.join(".claude/skills");
    write_skill(&dir.join("shipping"), "land-it", "nested");
    fs::create_dir_all(dir.join("empty")).unwrap();

    let view = w.view("claude", &[], None);
    // Only immediate sub-directories are skills; the category folder is
    // reported as missing SKILL.md, with a caveat naming it.
    assert_eq!(
        summary(&view),
        [
            s("empty", "UnmanagedProject", "invalid"),
            s("shipping", "UnmanagedProject", "invalid"),
        ]
    );
    let facts: Vec<&str> = view.caveats.iter().map(|c| c.fact.as_str()).collect();
    assert_eq!(facts, ["recursive_skill_dirs"]);
    assert!(view.caveats[0].message.contains("shipping"));
    assert!(!view.caveats[0].message.contains("empty"));
}

#[test]
fn cursor_searches_skill_directories_recursively() {
    let w = World::new();
    let dir = w.repo.join(".cursor/skills");
    write_skill(&dir.join("shipping"), "land-it", "nested");
    write_skill(&dir.join("workflow/deep"), "tdd", "two levels down");
    write_skill(&dir, "top", "top level");
    fs::create_dir_all(dir.join("empty")).unwrap();
    write_skill(&w.home.join(".codex/skills"), "from-codex", "compat dir");

    let view = w.view("cursor", &[], None);
    assert_eq!(
        summary(&view),
        [
            s("land-it", "UnmanagedProject", "active"),
            s("top", "UnmanagedProject", "active"),
            s("tdd", "UnmanagedProject", "active"),
            s("from-codex", "UnmanagedUser", "active"),
        ]
    );
    assert_eq!(view.entries[0].location.read_dir, dir);
    assert_eq!(view.entries[0].location.path, dir.join("shipping/land-it"));
    assert_eq!(view.entries[2].location.path, dir.join("workflow/deep/tdd"));
    assert!(
        !view
            .caveats
            .iter()
            .any(|c| c.fact == "recursive_skill_dirs")
    );
}

#[test]
fn start_dir_outside_the_repository_is_an_error() {
    let w = World::new();
    let ownership = [];
    let err = compute_view(&ViewInputs {
        agent: find_agent("claude").unwrap(),
        home: &w.home,
        repo_root: Some(&w.repo),
        start_dir: Some(&w.home),
        managed: &[],
        ownership: &ownership,
    })
    .unwrap_err();
    assert!(matches!(err, ProjectError::EscapesRoot { .. }));
}

#[test]
fn codex_loads_every_copy_and_reads_its_system_directory() {
    let w = World::new();
    write_skill(&w.repo.join(".agents/skills"), "x", "project");
    write_skill(&w.home.join(".agents/skills"), "x", "user");
    let system = w.sys.join("etc/codex/skills");
    write_skill(&system, "x", "system");
    write_skill(&system, "y", "system only");

    let view = w.view("codex", &[], None);
    assert_eq!(view.read_dirs.last(), Some(&system));
    assert_eq!(
        summary(&view),
        [
            s("x", "UnmanagedProject", "active"),
            s("x", "UnmanagedUser", "duplicate"),
            s("x", "other", "duplicate"),
            s("y", "other", "active"),
        ]
    );
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Duplicate {
            others: vec![EntryId(0), EntryId(2)],
            resolution: DuplicateResolution::LoadsAll,
            same_target: false,
        }
    );
    assert_eq!(view.entries[2].location.tier, Tier::Other);
    assert_eq!(
        view.entries[3].origin,
        Origin::Other {
            source: "Codex system skills".into()
        }
    );
    assert!(view.entries.iter().all(|e| e.loaded == Loaded::Yes));
    assert_eq!(view.totals.duplicates, 2);
    assert_eq!(view.totals.active, 2);
    let all: u32 = view.entries.iter().map(|e| e.context_cost.tokens).sum();
    assert_eq!(view.totals.startup_cost.tokens, all);
    let unknown: Vec<_> = view.unknown_sources.iter().map(|u| u.kind).collect();
    assert_eq!(unknown, [ExtraSourceKind::BuiltIn, ExtraSourceKind::Plugin]);
}

#[test]
fn gemini_prefers_agents_dir_and_workspace_and_reports_unknowns() {
    let w = World::new();
    write_skill(&w.repo.join(".agents/skills"), "x", "agents");
    write_skill(&w.repo.join(".gemini/skills"), "x", "gemini");
    write_skill(&w.repo.join(".gemini/skills"), "y", "workspace");
    write_skill(&w.home.join(".agents/skills"), "y", "user");
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["gemini"], &[&review]);

    let view = w.view("gemini", std::slice::from_ref(&review), None);
    assert_eq!(
        summary(&view),
        [
            s("review", "RepositoryLayer", "active"),
            s("x", "UnmanagedProject", "active"),
            s("x", "UnmanagedProject", "shadowed"),
            s("y", "UnmanagedProject", "active"),
            s("y", "UnmanagedUser", "shadowed"),
        ]
    );
    assert_eq!(
        view.entries[2].status,
        EntryStatus::Shadowed {
            winner: EntryId(1),
            rule: ShadowRule::DirectoryOrder
        }
    );
    assert_eq!(
        view.entries[4].status,
        EntryStatus::Shadowed {
            winner: EntryId(3),
            rule: ShadowRule::Tier {
                winner: Tier::Project,
                loser: Tier::User
            }
        }
    );
    // Gemini CLI follows symlinks (its `skills link` command makes them).
    assert_eq!(view.entries[0].loaded, Loaded::Yes);
    assert_eq!(view.entries[1].loaded, Loaded::Yes);
    let facts: Vec<&str> = view.caveats.iter().map(|c| c.fact.as_str()).collect();
    assert_eq!(facts, ["walks_parents"]);
    assert!(view.caveats[0].message.contains("Gemini CLI"));
    let unknown: Vec<_> = view.unknown_sources.iter().map(|u| u.kind).collect();
    assert_eq!(unknown, [ExtraSourceKind::Plugin, ExtraSourceKind::BuiltIn]);
    assert_eq!(view.totals.startup_cost, view.totals.startup_cost_upper);
}

#[test]
fn copilot_double_read_of_one_projection_is_a_same_target_duplicate() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["claude", "codex", "copilot"], &[&review]);

    let view = w.view("copilot", std::slice::from_ref(&review), None);
    assert_eq!(
        summary(&view),
        [
            s("review", "RepositoryLayer", "active"),
            s("review", "RepositoryLayer", "duplicate"),
        ]
    );
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Duplicate {
            others: vec![EntryId(0)],
            resolution: DuplicateResolution::VariesBySurface,
            same_target: true,
        }
    );
    assert_eq!(view.entries[1].loaded, Loaded::Maybe);
    assert!(view.pending.is_empty());
}

#[test]
fn cursor_with_unknown_clash_rule_reports_duplicates() {
    let w = World::new();
    write_skill(&w.repo.join(".agents/skills"), "x", "a");
    write_skill(&w.repo.join(".cursor/skills"), "x", "b");
    let view = w.view("cursor", &[], None);
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Duplicate {
            others: vec![EntryId(0)],
            resolution: DuplicateResolution::Unknown,
            same_target: false,
        }
    );
    assert_eq!(view.entries[1].loaded, Loaded::Maybe);
    assert!(view.caveats.iter().any(|c| c.fact == "clash_rule"));
    assert!(view.caveats.iter().any(|c| c.fact == "symlinks"));
}

#[test]
fn broken_links_invalid_skills_and_non_skills() {
    let w = World::new();
    let dir = w.repo.join(".claude/skills");
    fs::create_dir_all(&dir).unwrap();
    create_dir_link(&dir.join("gone"), &w.cache.join("missing")).unwrap();
    write_skill_named(&dir, "bad", "Bad", "d");
    fs::create_dir_all(dir.join("empty")).unwrap();
    fs::create_dir_all(dir.join(".hidden")).unwrap();
    fs::write(dir.join("README.md"), "not a skill").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("README.md"), dir.join("file-link")).unwrap();
    // A broken link does not shadow a same-name skill elsewhere.
    write_skill(&w.home.join(".claude/skills"), "gone", "user copy");

    let view = w.view("claude", &[], None);
    assert_eq!(
        summary(&view),
        [
            s("Bad", "UnmanagedProject", "invalid"),
            s("empty", "UnmanagedProject", "invalid"),
            s("gone", "UnmanagedProject", "broken"),
            s("gone", "UnmanagedUser", "active"),
        ]
    );
    assert_eq!(
        view.entries[0].status,
        EntryStatus::Invalid {
            violations: vec![
                SpecViolation::NameInvalidCharacters,
                SpecViolation::NameDirectoryMismatch {
                    name: "Bad".into(),
                    directory: "bad".into()
                }
            ]
        }
    );
    assert_eq!(view.entries[0].loaded, Loaded::Maybe);
    assert_eq!(
        view.entries[1].status,
        EntryStatus::Invalid {
            violations: vec![SpecViolation::MissingFile]
        }
    );
    assert_eq!(view.entries[1].loaded, Loaded::No);
    assert_eq!(view.entries[1].context_cost.tokens, 0);
    assert_eq!(
        view.entries[2].status,
        EntryStatus::BrokenLink {
            target: w.cache.join("missing")
        }
    );
    assert_eq!(view.entries[2].loaded, Loaded::No);
    assert!(
        !view.entries[2]
            .location
            .link
            .as_ref()
            .unwrap()
            .target_exists
    );
    assert_eq!(view.totals.invalid, 2);
    assert_eq!(view.totals.broken, 1);
    assert_eq!(view.totals.active, 1);
    assert_eq!(
        view.totals.startup_cost_upper.tokens,
        view.totals.startup_cost.tokens + view.entries[0].context_cost.tokens
    );
}

#[test]
fn managed_link_with_deleted_target_is_broken_and_pending() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["claude"], &[&review]);
    fs::remove_dir_all(w.cache.join("v1.0.0")).unwrap();
    let view = w.view("claude", std::slice::from_ref(&review), None);
    assert_eq!(summary(&view), [s("review", "RepositoryLayer", "broken")]);
    assert_eq!(view.pending.len(), 1);
    assert_eq!(
        view.pending[0].expected_at,
        w.repo.join(".claude/skills/review")
    );
}

#[test]
fn only_owned_unchanged_links_count_as_managed() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let other = w.managed("other", ManagedOrigin::RepositoryLayer, "v1.0.0");
    // A link the user made by hand to the same cache directory.
    fs::create_dir_all(w.repo.join(".claude/skills")).unwrap();
    create_dir_link(&w.repo.join(".claude/skills/review"), &review.target).unwrap();
    w.sync(w.repo_scope(), &["codex"], &[&other]);
    // Retarget skillmod's own link behind its back.
    let owned = w.repo.join(".agents/skills/other");
    crate::projection::remove_link(&owned).unwrap();
    create_dir_link(&owned, &review.target).unwrap();

    let managed = [review.clone(), other.clone()];
    let claude = w.view("claude", &managed, None);
    assert_eq!(
        summary(&claude),
        [s("review", "UnmanagedProject", "active")]
    );
    let link = claude.entries[0].location.link.as_ref().unwrap();
    assert_eq!(link.repo, None);
    // The hand-made link still points at the right content, so the
    // managed skill is not pending for Claude.
    assert!(
        claude
            .pending
            .iter()
            .all(|p| p.skill.name.as_str() != "review")
    );

    let codex = w.view("codex", &managed, None);
    // The retargeted link is no longer skillmod's, and its SKILL.md name no
    // longer matches its directory name.
    assert_eq!(
        summary(&codex),
        [s("review", "UnmanagedProject", "invalid")]
    );
    assert!(matches!(
        &codex.entries[0].status,
        EntryStatus::Invalid { violations }
            if violations == &[SpecViolation::NameDirectoryMismatch {
                name: "review".into(),
                directory: "other".into()
            }]
    ));
    let pending: Vec<_> = codex
        .pending
        .iter()
        .map(|p| p.skill.name.as_str())
        .collect();
    assert_eq!(pending, ["review", "other"]);
    assert_eq!(
        codex.pending[1].expected_at,
        w.repo.join(".agents/skills/other")
    );
}

#[test]
fn owned_link_missing_from_manifests_keeps_the_scope_layer() {
    let w = World::new();
    let gone = w.managed("gone", ManagedOrigin::UserLayer, "v1.0.0");
    w.sync(w.user_scope(), &["claude"], &[&gone]);
    let view = w.view("claude", &[], None);
    assert_eq!(summary(&view), [s("gone", "UserLayer", "active")]);
    assert_eq!(view.entries[0].location.link.as_ref().unwrap().repo, None);
}

#[test]
fn pending_lists_unprojected_managed_skills() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let notes = w.managed("notes", ManagedOrigin::UserLayer, "v1.0.0");
    let managed = [review.clone(), notes.clone()];

    let view = w.view("codex", &managed, None);
    let pending: Vec<_> = view.pending.iter().map(|p| p.expected_at.clone()).collect();
    assert_eq!(
        pending,
        [
            w.repo.join(".agents/skills/review"),
            w.home.join(".agents/skills/notes")
        ]
    );

    // Outside a repository only user skills can be pending.
    let user_only = w.view_with_repo("codex", &managed, None, None);
    assert_eq!(user_only.pending.len(), 1);
    assert_eq!(user_only.repo_root, None);
    assert_eq!(user_only.start_dir, None);
    assert_eq!(
        user_only.read_dirs,
        [
            w.home.join(".agents/skills"),
            w.sys.join("etc/codex/skills")
        ]
    );

    w.sync(w.repo_scope(), &["codex"], &[&review]);
    w.sync(w.user_scope(), &["codex"], &[&notes]);
    assert!(w.view("codex", &managed, None).pending.is_empty());
}

#[test]
fn repository_at_home_reads_each_directory_once() {
    let w = World::new();
    write_skill(&w.home.join(".claude/skills"), "x", "d");
    let view = w.view_with_repo("claude", &[], Some(&w.home), None);
    assert_eq!(
        view.read_dirs,
        [w.home.join(".claude/skills"), w.claude_managed_dir()]
    );
    assert_eq!(summary(&view), [s("x", "UnmanagedProject", "active")]);
}

#[test]
fn invalid_winner_leaves_the_loser_possibly_loaded() {
    let w = World::new();
    write_skill(&w.repo.join(".claude/skills"), "x", "valid");
    let bad = w.home.join(".claude/skills/x");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("SKILL.md"), "---\nname: x\ndescription: ''\n---\n").unwrap();
    let view = w.view("claude", &[], None);
    assert_eq!(
        summary(&view),
        [
            s("x", "UnmanagedProject", "shadowed"),
            s("x", "UnmanagedUser", "invalid")
        ]
    );
    assert_eq!(view.entries[0].loaded, Loaded::Maybe);
}

fn snapshot_tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(path.clone());
                out.push((path, None));
            } else {
                out.push((path.clone(), fs::read(&path).ok()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn computing_a_view_never_writes() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["claude"], &[&review]);
    write_skill(&w.home.join(".claude/skills"), "todo", "d");
    let before = (
        snapshot_tree(&w.repo),
        snapshot_tree(&w.home),
        snapshot_tree(&w.cache),
    );
    for agent in ["claude", "codex", "gemini", "copilot", "cursor"] {
        w.view(agent, std::slice::from_ref(&review), None);
    }
    assert_eq!(
        (
            snapshot_tree(&w.repo),
            snapshot_tree(&w.home),
            snapshot_tree(&w.cache)
        ),
        before
    );
}

#[test]
fn teammate_view_shows_committed_skills_and_tracked_folders_only() {
    let w = World::new();
    // Committed skill, synced here; a local-layer skill and a user skill.
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let lint = w.managed("lint", ManagedOrigin::LocalLayer, "v1.0.0");
    let personal = w.managed("notes", ManagedOrigin::UserLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["claude"], &[&review, &lint]);
    w.sync(w.user_scope(), &["claude"], &[&personal]);
    // A committed folder, an untracked folder, and an unmanaged user skill.
    let skills = w.repo.join(".claude/skills");
    let team = write_skill(&skills, "team-notes", "Committed with the repository");
    write_skill(&skills, "scratch", "Only on this computer");
    write_skill(&w.home.join(".claude/skills"), "mine", "Personal");
    // A committed skill that is not downloaded here.
    let mut missing = w.managed("triage", ManagedOrigin::RepositoryLayer, "v2.0.0");
    missing.target = w.cache.join("not-downloaded/skills/triage");

    let tracked: BTreeSet<PathBuf> = [team.join("SKILL.md")].into_iter().collect();
    let ownership = [
        w.linker.ownership(&w.repo_scope()).unwrap(),
        w.linker.ownership(&w.user_scope()).unwrap(),
    ];
    let before = snapshot_tree(&w.repo);
    let preview = compute_teammate_view(&TeammateViewInputs {
        agent: find_agent("claude").unwrap(),
        repo_root: &w.repo,
        committed: &[review.clone(), missing.clone()],
        link_dirs: std::slice::from_ref(&skills),
        ownership: &ownership,
        tracked: &tracked,
    })
    .unwrap();
    assert_eq!(snapshot_tree(&w.repo), before, "the preview never writes");

    assert_eq!(
        summary(&preview.view),
        [
            s("review", "RepositoryLayer", "active"),
            s("team-notes", "UnmanagedProject", "active"),
        ]
    );
    let planned = preview.view.entry(preview.planned[0]).unwrap();
    assert_eq!(preview.planned.len(), 1);
    assert_eq!(planned.name, "review");
    assert_eq!(planned.location.path, skills.join("review"));
    assert_eq!(
        planned
            .location
            .link
            .as_ref()
            .and_then(|l| l.version.as_deref()),
        Some("v1.0.0")
    );
    assert_eq!(preview.not_downloaded, [missing]);
    assert!(preview.collisions.is_empty());
    let mut left_out = preview.left_out.clone();
    left_out.sort();
    assert_eq!(
        left_out,
        [
            skills.join("lint"),
            skills.join("review"),
            skills.join("scratch")
        ]
    );
    // Nothing from this computer's user directories or extra sources.
    assert!(
        preview
            .view
            .read_dirs
            .iter()
            .all(|d| d.starts_with(&w.repo))
    );
    assert!(
        preview
            .view
            .unknown_sources
            .iter()
            .all(|u| u.directory.is_none())
    );
    assert_eq!(
        preview.view.unknown_sources.len(),
        find_agent("claude")
            .unwrap()
            .extra_sources
            .known()
            .unwrap()
            .len()
    );
    assert!(preview.view.pending.is_empty());
    assert_eq!(preview.view.totals.active, 2);
}

#[test]
fn teammate_view_reports_a_committed_folder_in_the_way() {
    let w = World::new();
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let skills = w.repo.join(".claude/skills");
    let folder = write_skill(&skills, "review", "A committed copy");
    let tracked: BTreeSet<PathBuf> = [folder.join("SKILL.md")].into_iter().collect();
    let preview = compute_teammate_view(&TeammateViewInputs {
        agent: find_agent("claude").unwrap(),
        repo_root: &w.repo,
        committed: std::slice::from_ref(&review),
        link_dirs: std::slice::from_ref(&skills),
        ownership: &[],
        tracked: &tracked,
    })
    .unwrap();
    assert_eq!(preview.collisions, [skills.join("review")]);
    assert!(preview.planned.is_empty());
    assert_eq!(
        summary(&preview.view),
        [s("review", "UnmanagedProject", "active")]
    );
    assert_eq!(
        preview.view.entries[0].description.as_deref(),
        Some("A committed copy")
    );
}

#[test]
fn teammate_view_applies_the_clash_rule_across_planned_links() {
    let w = World::new();
    // Cursor's clash rule is unknown: a committed folder and a planned link
    // of the same name in different directories are both reported.
    let review = w.managed("review", ManagedOrigin::RepositoryLayer, "v1.0.0");
    let claude_dir = w.repo.join(".claude/skills");
    let agents_dir = w.repo.join(".agents/skills");
    let folder = write_skill(&claude_dir, "review", "Committed copy");
    let tracked: BTreeSet<PathBuf> = [folder.join("SKILL.md")].into_iter().collect();
    let preview = compute_teammate_view(&TeammateViewInputs {
        agent: find_agent("cursor").unwrap(),
        repo_root: &w.repo,
        committed: std::slice::from_ref(&review),
        link_dirs: std::slice::from_ref(&agents_dir),
        ownership: &[],
        tracked: &tracked,
    })
    .unwrap();
    assert_eq!(
        summary(&preview.view),
        [
            s("review", "RepositoryLayer", "active"),
            s("review", "UnmanagedProject", "duplicate"),
        ]
    );
    assert_eq!(preview.planned, [EntryId(0)]);
}

#[test]
fn parent_walk_reaches_the_git_work_tree_root_above_a_nested_skillmod_root() {
    let w = World::new();
    // The Git work tree is `repo`; skillmod's root is `repo/svc`.
    fs::create_dir_all(w.repo.join(".git")).unwrap();
    let svc = w.repo.join("svc");
    write_skill(&svc.join(".claude/skills"), "alpha", "nested");
    write_skill(&w.repo.join(".claude/skills"), "zeta", "top");
    let view = w.view_with_repo("claude", &[], Some(&svc), None);
    assert_eq!(
        summary(&view),
        [
            s("alpha", "UnmanagedProject", "active"),
            s("zeta", "parent", "active"),
        ]
    );
    assert_eq!(
        view.entries[1].origin,
        Origin::ParentDirectory {
            dir: w.repo.clone()
        }
    );
    // Gemini does not walk parents.
    let gemini = w.view_with_repo("gemini", &[], Some(&svc), None);
    assert!(gemini.entries.iter().all(|e| e.name != "zeta"));
}

#[cfg(unix)]
#[test]
fn an_unreadable_skill_is_reported_not_fatal() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let user = w.home.join(".claude/skills");
    let locked = write_skill(&user, "locked", "d");
    write_skill(&user, "todo", "personal");
    let file = locked.join("SKILL.md");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&file).is_ok() {
        return; // running as root
    }
    let view = w.view("claude", &[], None);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        summary(&view),
        [
            s("locked", "UnmanagedUser", "invalid"),
            s("todo", "UnmanagedUser", "active"),
        ]
    );
    assert_eq!(view.entries[0].loaded, Loaded::No);

    // An unreadable category folder (Cursor searches recursively) and an
    // unreadable skill directory are caveats, not errors.
    let category = w.repo.join(".cursor/skills/group");
    write_skill(&category, "inner", "d");
    write_skill(&w.repo.join(".cursor/skills"), "ok", "d");
    fs::set_permissions(&category, fs::Permissions::from_mode(0o000)).unwrap();
    let cursor_dir = w.home.join(".cursor/skills");
    fs::create_dir_all(&cursor_dir).unwrap();
    fs::set_permissions(&cursor_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let result = compute_view_in(
        &ViewInputs {
            agent: find_agent("cursor").unwrap(),
            home: &w.home,
            repo_root: Some(&w.repo),
            start_dir: None,
            managed: &[],
            ownership: &[],
        },
        Some(&w.sys),
        None,
    );
    fs::set_permissions(&category, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&cursor_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let view = result.unwrap().0;
    assert!(view.entries.iter().any(|e| e.name == "ok"));
    let unreadable: Vec<_> = view
        .caveats
        .iter()
        .filter(|c| c.message.contains("could not be read"))
        .collect();
    assert_eq!(unreadable.len(), 2, "{:?}", view.caveats);
}

#[test]
fn a_managed_skill_with_a_reserved_name_is_not_reported_as_unsynced() {
    let w = World::new();
    let synced = w.managed("synced", ManagedOrigin::RepositoryLayer, "v1.0.0");
    w.sync(w.repo_scope(), &["claude"], &[&synced]);
    let view = w.view("claude", std::slice::from_ref(&synced), None);
    assert!(view.pending.is_empty(), "{:?}", view.pending);
    assert!(
        view.caveats
            .iter()
            .any(|c| c.fact == "reserved_names" && c.message.contains("synced")),
        "{:?}",
        view.caveats
    );
    // Agents without the reservation load it.
    let cursor = w.view("cursor", std::slice::from_ref(&synced), None);
    assert!(cursor.caveats.iter().all(|c| c.fact != "reserved_names"));
}

#[test]
fn a_replacement_inside_a_projection_directory_is_managed_and_not_pending() {
    let w = World::new();
    let target = write_skill(&w.repo.join(".claude/skills"), "alpha", "working tree");
    let alpha = ManagedSkill {
        name: SkillName::new("alpha").unwrap(),
        origin: ManagedOrigin::LocalLayer,
        source: ManagedSource {
            repo: "example.com/src".into(),
            version: None,
            dir: "skills/alpha".into(),
            replacement: Some(w.repo.join(".claude")),
        },
        target,
    };
    w.sync(w.repo_scope(), &["claude", "codex"], &[&alpha]);
    let managed = [alpha];
    let view = w.view("claude", &managed, None);
    assert_eq!(summary(&view), [s("alpha", "LocalLayer", "active")]);
    assert!(view.pending.is_empty(), "{:?}", view.pending);
    let codex = w.view("codex", &managed, None);
    assert_eq!(summary(&codex), [s("alpha", "LocalLayer", "active")]);
    assert!(codex.pending.is_empty());
}
