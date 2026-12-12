//! Projection planning, the linker, and ownership (ported from the Go
//! `internal/linker` tests, plus planning and user-scope cases).

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use skillmod_project::ProjectError;
use skillmod_project::agents::{AgentSpec, agent_table, find_agent};
use skillmod_project::projection::{
    LinkProblem, LinkRequest, Linker, Ownership, ProjectionPlan, ProjectionScope, ScopeKind,
    create_dir_link, plan_projection, read_dir_link,
};
use skillmod_project::skill::SkillName;
use support::{Tmp, canon, git_init, have_git, tree, write_skill};

fn agents(ids: &[&str]) -> Vec<&'static AgentSpec> {
    ids.iter().map(|id| find_agent(id).unwrap()).collect()
}

fn repo_scope(root: &Path) -> ProjectionScope {
    ProjectionScope::Repository {
        root: root.to_path_buf(),
    }
}

fn plan_dirs(plan: &ProjectionPlan) -> Vec<&str> {
    plan.dirs.iter().map(|d| d.relative.as_str()).collect()
}

fn req(name: &str, target: &Path) -> LinkRequest {
    LinkRequest {
        name: SkillName::new(name).unwrap(),
        target: target.to_path_buf(),
    }
}

/// A test fixture: a repository, a state directory, and a linker that
/// does not touch Git unless asked.
struct Fixture {
    repo: Tmp,
    _state: Tmp,
    cache: Tmp,
    linker: Linker,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture::with_git("skillmod-test-no-git")
    }

    fn with_git(git: &str) -> Fixture {
        let state = Tmp::new();
        let linker = Linker::new(state.join("projects"), git);
        Fixture {
            repo: Tmp::new(),
            _state: state,
            cache: Tmp::new(),
            linker,
        }
    }

    fn plan(&self, ids: &[&str]) -> ProjectionPlan {
        plan_projection(&repo_scope(&self.repo.path), &agents(ids))
    }

    fn skill(&self, version: &str, name: &str) -> PathBuf {
        write_skill(&self.cache.join(version), name, "test")
    }
}

fn assert_link(link: &Path, want: &Path) {
    assert_eq!(canon(link), canon(want), "{}", link.display());
    assert!(fs::symlink_metadata(link).unwrap().file_type().is_symlink());
}

// ---------------------------------------------------------------- planning

#[test]
fn plan_claude_and_codex_uses_both_native_directories() {
    let repo = Tmp::new();
    let plan = plan_projection(&repo_scope(&repo.path), &agents(&["codex", "claude"]));
    assert_eq!(plan_dirs(&plan), [".claude/skills", ".agents/skills"]);
    let ids: Vec<_> = plan.agents.iter().map(|a| a.as_str()).collect();
    assert_eq!(ids, ["claude", "codex"]);
    assert_eq!(plan.dirs[0].absolute, repo.join(".claude/skills"));
    assert_eq!(plan.dirs[0].readers.len(), 1);
    assert!(plan.double_reads.is_empty());
}

#[test]
fn plan_single_agents_use_their_first_directory() {
    let repo = Tmp::new();
    let scope = repo_scope(&repo.path);
    for (id, want) in [
        ("claude", ".claude/skills"),
        ("codex", ".agents/skills"),
        ("gemini", ".agents/skills"),
        ("copilot", ".github/skills"),
        ("cursor", ".agents/skills"),
    ] {
        assert_eq!(
            plan_dirs(&plan_projection(&scope, &agents(&[id]))),
            [want],
            "{id}"
        );
    }
}

#[test]
fn plan_shares_directories_and_reports_double_reads() {
    let repo = Tmp::new();
    let scope = repo_scope(&repo.path);
    let plan = plan_projection(&scope, &agents(&["claude", "copilot"]));
    assert_eq!(plan_dirs(&plan), [".claude/skills"]);
    let readers: Vec<_> = plan.dirs[0].readers.iter().map(|a| a.as_str()).collect();
    assert_eq!(readers, ["claude", "copilot"]);

    let all: Vec<&str> = agent_table().iter().map(|a| a.id).collect();
    let plan = plan_projection(&scope, &agents(&all));
    assert_eq!(plan_dirs(&plan), [".claude/skills", ".agents/skills"]);
    let doubles: Vec<(&str, Vec<&str>)> = plan
        .double_reads
        .iter()
        .map(|d| {
            (
                d.agent.as_str(),
                d.dirs.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        doubles,
        [
            ("copilot", vec![".claude/skills", ".agents/skills"]),
            ("cursor", vec![".claude/skills", ".agents/skills"]),
        ]
    );
}

#[test]
fn plan_user_scope_uses_home_directories() {
    let home = Tmp::new();
    let scope = ProjectionScope::User {
        home: home.path.clone(),
    };
    let plan = plan_projection(&scope, &agents(&["claude", "codex"]));
    assert_eq!(plan_dirs(&plan), [".claude/skills", ".agents/skills"]);
    assert_eq!(plan.dirs[1].absolute, home.join(".agents/skills"));
    assert_eq!(
        plan_dirs(&plan_projection(&scope, &agents(&["copilot"]))),
        [".copilot/skills"]
    );
    assert_eq!(
        plan_dirs(&plan_projection(&scope, &agents(&["gemini", "copilot"]))),
        [".agents/skills"]
    );
}

#[test]
fn plan_with_no_agents_is_empty() {
    let repo = Tmp::new();
    let plan = plan_projection(&repo_scope(&repo.path), &[]);
    assert!(plan.dirs.is_empty() && plan.agents.is_empty() && plan.double_reads.is_empty());
}

/// For every non-empty agent combination and both scopes: the plan covers
/// every agent, no smaller covering set exists, and among minimum sets it
/// is the one with the earliest directories.
#[test]
fn plan_is_minimal_and_earliest_for_every_combination() {
    let repo = Tmp::new();
    let table = agent_table();
    for scope in [
        repo_scope(&repo.path),
        ProjectionScope::User {
            home: repo.path.clone(),
        },
    ] {
        let dirs_of = |a: &AgentSpec| -> Vec<&'static str> {
            match scope.kind() {
                ScopeKind::Repository => a.project_dirs.iter().map(|d| d.path).collect(),
                ScopeKind::User => a.user_dirs.iter().map(|d| d.path).collect(),
            }
        };
        for mask in 1u32..(1 << table.len()) {
            let picked: Vec<&AgentSpec> = table
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, a)| a)
                .collect();
            let plan = plan_projection(&scope, &picked);
            let chosen = plan_dirs(&plan);
            for a in &picked {
                assert!(
                    dirs_of(a).iter().any(|d| chosen.contains(d)),
                    "{mask:b}: {} uncovered",
                    a.id
                );
            }
            // Candidates in order of first appearance.
            let mut candidates: Vec<&str> = Vec::new();
            for a in &picked {
                for d in dirs_of(a) {
                    if !candidates.contains(&d) {
                        candidates.push(d);
                    }
                }
            }
            let n = candidates.len();
            let mut best: Option<Vec<usize>> = None;
            for sub in 1u32..(1 << n) {
                let set: Vec<usize> = (0..n).filter(|i| sub & (1 << i) != 0).collect();
                let covers = picked
                    .iter()
                    .all(|a| set.iter().any(|&i| dirs_of(a).contains(&candidates[i])));
                if !covers {
                    continue;
                }
                let better = match &best {
                    None => true,
                    Some(b) => set.len() < b.len() || (set.len() == b.len() && set < *b),
                };
                if better {
                    best = Some(set);
                }
            }
            let want: Vec<&str> = best.unwrap().iter().map(|&i| candidates[i]).collect();
            assert_eq!(chosen, want, "mask {mask:b} scope {:?}", scope.kind());
        }
    }
}

// ------------------------------------------------------------------ linker

#[test]
fn reconcile_projects_updates_and_prunes() {
    let fx = Fixture::new();
    let first = fx.skill("v1", "review");
    let second = fx.skill("v2", "review");
    let all: Vec<&str> = agent_table().iter().map(|a| a.id).collect();
    let plan = fx.plan(&all);

    let report = fx
        .linker
        .reconcile(&plan, &[req("review", &first)])
        .unwrap();
    assert_eq!(report.created.len(), 2);
    assert!(report.changed());
    let agents_link = fx.repo.join(".agents/skills/review");
    let claude_link = fx.repo.join(".claude/skills/review");
    assert_link(&agents_link, &first);
    assert_link(&claude_link, &first);
    assert!(
        fx.linker
            .verify(&plan, &[req("review", &first)])
            .unwrap()
            .is_empty()
    );

    let report = fx
        .linker
        .reconcile(&plan, &[req("review", &first)])
        .unwrap();
    assert_eq!(report.unchanged.len(), 2);
    assert!(!report.changed());

    let report = fx
        .linker
        .reconcile(&plan, &[req("review", &second)])
        .unwrap();
    assert_eq!(report.updated.len(), 2);
    assert_link(&agents_link, &second);

    let report = fx.linker.reconcile(&plan, &[]).unwrap();
    assert_eq!(report.removed.len(), 2);
    assert!(fs::symlink_metadata(&agents_link).is_err());
    // No staging or backup leftovers; empty projection dirs are kept.
    assert_eq!(
        tree(&fx.repo.path),
        [".agents", ".agents/skills", ".claude", ".claude/skills"]
    );
    assert!(fx.linker.ownership(&plan.scope).unwrap().links.is_empty());
}

#[test]
fn reconcile_records_ownership_with_canonical_targets() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let plan = fx.plan(&["codex"]);
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    let owned = fx.linker.ownership(&plan.scope).unwrap();
    assert_eq!(owned.kind, ScopeKind::Repository);
    assert_eq!(owned.root, fx.repo.path);
    assert_eq!(
        owned.links,
        BTreeMap::from([(".agents/skills/review".to_owned(), canon(&target))])
    );
    let (all, problems) = fx.linker.all_ownership().unwrap();
    assert_eq!(all, vec![owned]);
    assert!(problems.is_empty());
}

#[test]
fn reconcile_with_an_empty_plan_prunes_everything() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    fx.linker
        .reconcile(&fx.plan(&["claude"]), &[req("review", &target)])
        .unwrap();
    let report = fx
        .linker
        .reconcile(&fx.plan(&[]), &[req("review", &target)])
        .unwrap();
    assert_eq!(report.removed, [fx.repo.join(".claude/skills/review")]);
}

#[test]
fn reconcile_moves_links_when_agents_change() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    fx.linker
        .reconcile(&fx.plan(&["claude"]), &[req("review", &target)])
        .unwrap();
    let report = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
        .unwrap();
    assert_eq!(report.created, [fx.repo.join(".agents/skills/review")]);
    assert_eq!(report.removed, [fx.repo.join(".claude/skills/review")]);
}

#[test]
fn reconcile_refuses_unmanaged_collision_and_leaves_it_alone() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let mine = write_skill(&fx.repo.join(".agents/skills"), "review", "mine");
    let err = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
        .unwrap_err();
    assert!(matches!(err, ProjectError::UnmanagedCollision { ref path } if *path == mine));
    assert!(err.to_string().contains("not managed"));
    assert!(mine.join("SKILL.md").is_file());
    assert!(
        fx.linker
            .ownership(&fx.plan(&["codex"]).scope)
            .unwrap()
            .links
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn reconcile_refuses_an_unmanaged_link_collision() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let other = fx.skill("other", "review");
    support::link(&fx.repo.join(".agents/skills/review"), &other);
    assert!(matches!(
        fx.linker
            .reconcile(&fx.plan(&["codex"]), &[req("review", &target)]),
        Err(ProjectError::UnmanagedCollision { .. })
    ));
    assert_link(&fx.repo.join(".agents/skills/review"), &other);
}

#[cfg(unix)]
#[test]
fn reconcile_rejects_projection_parent_symlink_outside_repository() {
    let fx = Fixture::new();
    let outside = Tmp::new();
    outside.mkdir("skills");
    std::os::unix::fs::symlink(&outside.path, fx.repo.join(".agents")).unwrap();
    let target = fx.skill("v1", "review");
    let err = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
        .unwrap_err();
    assert!(
        matches!(err, ProjectError::SymlinkedProjectionParent { .. }),
        "{err}"
    );
    assert!(fs::symlink_metadata(outside.join("skills/review")).is_err());
}

#[cfg(unix)]
#[test]
fn reconcile_rejects_projection_parent_symlink_inside_repository() {
    let fx = Fixture::new();
    let redirected = fx.repo.mkdir("tracked/agent-data/skills");
    std::os::unix::fs::symlink("tracked/agent-data", fx.repo.join(".agents")).unwrap();
    let target = fx.skill("v1", "review");
    let err = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
        .unwrap_err();
    assert!(err.to_string().contains("symlinked parent"), "{err}");
    assert!(fs::symlink_metadata(redirected.join("review")).is_err());
    // Verification refuses too, without modifying anything.
    assert!(
        fx.linker
            .verify(&fx.plan(&["codex"]), &[req("review", &target)])
            .is_err()
    );
}

#[test]
fn reconcile_rejects_a_file_where_a_projection_directory_belongs() {
    let fx = Fixture::new();
    fs::write(fx.repo.join(".agents"), "file").unwrap();
    let target = fx.skill("v1", "review");
    assert!(
        fx.linker
            .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.repo.join(".agents")).unwrap(), "file");
}

#[cfg(unix)]
#[test]
fn reconcile_refuses_to_overwrite_a_changed_managed_link() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let other = fx.skill("other", "review");
    let plan = fx.plan(&["codex"]);
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    let link = fx.repo.join(".agents/skills/review");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let err = fx
        .linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap_err();
    assert!(
        matches!(err, ProjectError::UnmanagedCollision { .. }),
        "{err}"
    );
    assert_link(&link, &other);
}

#[test]
fn reconcile_releases_a_changed_link_it_no_longer_wants() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let plan = fx.plan(&["codex"]);
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    // The user replaces the link with their own directory.
    let link = fx.repo.join(".agents/skills/review");
    skillmod_project::projection::read_dir_link(&link)
        .unwrap()
        .unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    let mine = write_skill(&fx.repo.join(".agents/skills"), "review", "mine");
    let report = fx.linker.reconcile(&plan, &[]).unwrap();
    assert!(report.removed.is_empty());
    let released: Vec<_> = report
        .warnings
        .iter()
        .filter(|w| w.contains("changed outside skillmod"))
        .collect();
    assert_eq!(released.len(), 1, "{:?}", report.warnings);
    assert!(mine.join("SKILL.md").is_file(), "user content untouched");
    assert!(fx.linker.ownership(&plan.scope).unwrap().links.is_empty());
}

#[test]
fn reconcile_can_prune_a_dangling_owned_link() {
    let fx = Fixture::new();
    let target = fx.skill("v1", "review");
    let plan = fx.plan(&["codex"]);
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    fs::remove_dir_all(fx.cache.join("v1")).unwrap();
    let report = fx.linker.reconcile(&plan, &[]).unwrap();
    assert_eq!(report.removed.len(), 1);
}

#[test]
fn reconcile_leaves_a_native_projection_unmanaged() {
    let fx = Fixture::new();
    let native = write_skill(&fx.repo.join(".agents/skills"), "review", "native");
    let report = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &native)])
        .unwrap();
    assert!(report.created.is_empty());
    assert_eq!(report.unchanged, vec![native.clone()]);
    assert!(
        !fs::symlink_metadata(&native)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fx.linker
            .verify(&fx.plan(&["codex"]), &[req("review", &native)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn reconcile_rejects_name_collisions_and_targets_without_skill_md() {
    let fx = Fixture::new();
    let a = fx.skill("a", "review");
    let b = fx.skill("b", "review");
    let plan = fx.plan(&["codex"]);
    match fx
        .linker
        .reconcile(&plan, &[req("review", &a), req("review", &b)])
    {
        Err(ProjectError::NameCollision { name, .. }) => assert_eq!(name, "review"),
        other => panic!("{other:?}"),
    }
    // The same target twice is fine.
    fx.linker
        .reconcile(&plan, &[req("review", &a), req("review", &a)])
        .unwrap();

    let empty = fx.cache.mkdir("empty/review");
    assert!(matches!(
        fx.linker.reconcile(&plan, &[req("review", &empty)]),
        Err(ProjectError::MissingSkillFile { .. })
    ));
    assert!(matches!(
        fx.linker
            .reconcile(&plan, &[req("review", &fx.cache.join("gone"))]),
        Err(ProjectError::Io { .. })
    ));
}

#[test]
fn reconcile_rejects_unsafe_ownership_state_without_touching_outside_paths() {
    let fx = Fixture::new();
    let outside = fx.repo.join("outside");
    fs::write(&outside, "keep").unwrap();
    let plan = fx.plan(&["codex"]);
    // Write a well-formed record with a poisoned path at the scope's
    // record location (found via a normal reconcile first).
    let target = fx.skill("v1", "review");
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    let record_path = single_record(&fx.linker);
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["links"] = serde_json::json!({ ".agents/skills/../../outside": target });
    fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();

    let err = fx.linker.reconcile(&plan, &[]).unwrap_err();
    assert!(err.to_string().contains("unsafe path"), "{err}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
    let (_, problems) = fx.linker.all_ownership().unwrap();
    assert_eq!(problems.len(), 1);

    for poisoned in [
        serde_json::json!({ "outside": target }),
        serde_json::json!({ "src/review": target }),
        serde_json::json!({ ".agents/skills/.hidden": target }),
        serde_json::json!({ ".agents/skills/": target }),
    ] {
        record["links"] = poisoned.clone();
        fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(fx.linker.reconcile(&plan, &[]).is_err(), "{poisoned}");
    }
    fs::write(&record_path, "{not json").unwrap();
    assert!(matches!(
        fx.linker.ownership(&plan.scope),
        Err(ProjectError::OwnershipState { .. })
    ));
}

fn single_record(linker: &Linker) -> PathBuf {
    let entries: Vec<PathBuf> = fs::read_dir(linker.ownership_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    entries.into_iter().next().unwrap()
}

#[test]
fn reconcile_reads_go_ownership_records_and_prunes_their_links() {
    let fx = Fixture::new();
    let old = fx.skill("v0", "review");
    let target = fx.skill("v1", "lint");
    // Simulate the Go implementation: link + `repo_root` record, no kind.
    let link = fx.repo.join(".agents/skills/Old_Alias");
    support::link(&link, &old);
    let plan = fx.plan(&["codex"]);
    fx.linker.reconcile(&plan, &[req("lint", &target)]).unwrap();
    let record_path = single_record(&fx.linker);
    let go_record = serde_json::json!({
        "version": 1,
        "repo_root": fx.repo.path,
        "links": {
            ".agents/skills/Old_Alias": old,
            ".agents/skills/lint": canon(&target),
        }
    });
    fs::write(&record_path, serde_json::to_vec_pretty(&go_record).unwrap()).unwrap();

    let report = fx.linker.reconcile(&plan, &[req("lint", &target)]).unwrap();
    assert_eq!(report.removed, [link]);
    assert_eq!(report.unchanged.len(), 1);
}

#[test]
fn user_scope_projects_into_a_fake_home_with_a_separate_record() {
    let home = Tmp::new();
    let state = Tmp::new();
    let cache = Tmp::new();
    let linker = Linker::new(state.join("projects"), "skillmod-test-no-git");
    let target = write_skill(&cache.path, "notes", "d");
    let user = ProjectionScope::User {
        home: home.path.clone(),
    };
    let user_plan = plan_projection(&user, &agents(&["claude"]));
    linker
        .reconcile(&user_plan, &[req("notes", &target)])
        .unwrap();
    assert_link(&home.join(".claude/skills/notes"), &target);

    // A repository whose root is the home directory has its own record;
    // the user's link is an unmanaged collision for it, never overwritten.
    let repo_plan = plan_projection(&repo_scope(&home.path), &agents(&["claude"]));
    assert!(matches!(
        linker.reconcile(&repo_plan, &[req("notes", &target)]),
        Err(ProjectError::UnmanagedCollision { .. })
    ));
    assert!(linker.ownership(&repo_plan.scope).unwrap().links.is_empty());
    let owned = linker.ownership(&user).unwrap();
    assert_eq!(owned.kind, ScopeKind::User);
    assert_eq!(owned.links.len(), 1);

    // The repository scope prunes its own links only.
    let other = write_skill(&cache.path, "other", "d");
    linker
        .reconcile(&repo_plan, &[req("other", &other)])
        .unwrap();
    linker.reconcile(&repo_plan, &[]).unwrap();
    assert_link(&home.join(".claude/skills/notes"), &target);
}

#[test]
fn ownership_of_a_scope_without_a_record_is_empty() {
    let fx = Fixture::new();
    let owned = fx
        .linker
        .ownership(&repo_scope(&fx.repo.join("not-created")))
        .unwrap();
    assert!(owned.links.is_empty());
    assert_eq!(owned.kind, ScopeKind::Repository);
    assert_eq!(
        fx.linker.all_ownership().unwrap(),
        (Vec::<Ownership>::new(), vec![])
    );
}

// ------------------------------------------------------------------ verify

#[test]
fn verify_reports_every_problem_kind_without_modifying_anything() {
    let fx = Fixture::new();
    let a = fx.skill("v1", "alpha");
    let b = fx.skill("v1", "beta");
    let c = fx.skill("v1", "gamma");
    let other = fx.skill("other", "beta");
    let plan = fx.plan(&["codex"]);
    let links = [req("alpha", &a), req("beta", &b), req("gamma", &c)];
    fx.linker.reconcile(&plan, &links).unwrap();
    assert!(fx.linker.verify(&plan, &links).unwrap().is_empty());

    let dir = fx.repo.join(".agents/skills");
    remove_link(&dir.join("alpha"));
    remove_link(&dir.join("beta"));
    support::link(&dir.join("beta"), &other);
    remove_link(&dir.join("gamma"));
    write_skill(&dir, "gamma", "now a real dir");
    let delta = fx.skill("v1", "delta");
    support::link(&dir.join("delta"), &delta);

    let before = tree(&fx.repo.path);
    let mut wanted = links.to_vec();
    wanted.push(req("delta", &delta));
    let problems = fx.linker.verify(&plan, &wanted).unwrap();
    assert_eq!(
        tree(&fx.repo.path),
        before,
        "verify must not modify anything"
    );
    assert_eq!(
        problems,
        vec![
            LinkProblem::Missing {
                path: dir.join("alpha")
            },
            LinkProblem::WrongTarget {
                path: dir.join("beta"),
                expected: canon(&b),
                actual: other.clone(),
            },
            LinkProblem::NotOwned {
                path: dir.join("delta")
            },
            LinkProblem::NotALink {
                path: dir.join("gamma")
            },
        ]
    );

    // Asking for nothing reports every owned record as stale.
    let stale = fx.linker.verify(&plan, &[]).unwrap();
    assert_eq!(stale.len(), 3);
    assert!(
        stale
            .iter()
            .all(|p| matches!(p, LinkProblem::StaleOwnership { .. }))
    );
}

#[test]
fn verify_reports_dangling_targets() {
    let fx = Fixture::new();
    let a = fx.skill("v1", "alpha");
    let plan = fx.plan(&["codex"]);
    fx.linker.reconcile(&plan, &[req("alpha", &a)]).unwrap();
    fs::remove_dir_all(fx.cache.join("v1")).unwrap();
    let problems = fx.linker.verify(&plan, &[req("alpha", &a)]).unwrap();
    assert_eq!(
        problems,
        vec![LinkProblem::DanglingTarget {
            path: fx.repo.join(".agents/skills/alpha"),
            target: a.clone(),
        }]
    );
}

fn remove_link(path: &Path) {
    #[cfg(windows)]
    fs::remove_dir(path).unwrap();
    #[cfg(not(windows))]
    fs::remove_file(path).unwrap();
}

// ------------------------------------------------------------- git exclude

#[test]
fn reconcile_maintains_the_git_exclude_block() {
    if !have_git() {
        return;
    }
    let fx = Fixture::with_git("git");
    git_init(&fx.repo.path);
    let exclude = fx.repo.join(".git/info/exclude");
    fs::write(
        &exclude,
        "# user entry\n/build\n\n# BEGIN skillmod generated skill links\n/.agents/skills/old\n# END skillmod generated skill links\n",
    )
    .unwrap();
    let target = fx.skill("v1", "review");
    let plan = fx.plan(&["claude", "codex"]);
    let report = fx
        .linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        fs::read_to_string(&exclude).unwrap(),
        "# user entry\n/build\n\n# BEGIN skillmod\n/skill.local.mod\n/skill.local.sum\n/.agents/skills/review\n/.claude/skills/review\n# END skillmod\n"
    );

    fx.linker.reconcile(&plan, &[]).unwrap();
    assert_eq!(
        fs::read_to_string(&exclude).unwrap(),
        "# user entry\n/build\n\n# BEGIN skillmod\n/skill.local.mod\n/skill.local.sum\n# END skillmod\n"
    );
    // The repository status is clean: nothing skillmod made is untracked.
    fx.linker
        .reconcile(&plan, &[req("review", &target)])
        .unwrap();
    fs::write(fx.repo.join("skill.local.mod"), "skillmod 1\n").unwrap();
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&fx.repo.path)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
}

#[test]
fn refresh_git_exclude_uses_the_ownership_record() {
    if !have_git() {
        return;
    }
    let fx = Fixture::with_git("git");
    git_init(&fx.repo.path);
    fx.linker.refresh_git_exclude(&fx.repo.path).unwrap();
    let text = fs::read_to_string(fx.repo.join(".git/info/exclude")).unwrap();
    assert!(
        text.ends_with("# BEGIN skillmod\n/skill.local.mod\n/skill.local.sum\n# END skillmod\n"),
        "{text}"
    );
}

/// Runs `git` in `dir` with an isolated configuration and returns stdout.
fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join(".no-global-gitconfig"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn untracked(dir: &Path) -> String {
    git_in(dir, &["status", "--porcelain", "--untracked-files=all"])
}

#[test]
fn exclude_entries_are_anchored_at_a_nested_skillmod_root() {
    if !have_git() {
        return;
    }
    let fx = Fixture::with_git("git");
    git_init(&fx.repo.path);
    let svc = fx.repo.mkdir("svc");
    let other = fx.repo.mkdir("other");
    let target = fx.skill("v1", "alpha");
    let beta = fx.skill("v1", "beta");
    for (root, skill, name) in [(&svc, &target, "alpha"), (&other, &beta, "beta")] {
        let plan = plan_projection(&repo_scope(root), &agents(&["claude", "codex"]));
        let report = fx.linker.reconcile(&plan, &[req(name, skill)]).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        fs::write(root.join("skill.local.mod"), "skillmod 1\n").unwrap();
        fs::write(root.join("skill.local.sum"), "").unwrap();
    }
    // Both nested roots keep their own entries; nothing is left untracked.
    assert_eq!(untracked(&fx.repo.path), "");
    // Re-syncing one root keeps the other's block.
    fx.linker
        .reconcile(
            &plan_projection(&repo_scope(&svc), &agents(&["claude", "codex"])),
            &[req("alpha", &target)],
        )
        .unwrap();
    assert_eq!(untracked(&fx.repo.path), "");
}

#[test]
fn linked_worktrees_keep_each_others_exclude_entries() {
    if !have_git() {
        return;
    }
    let fx = Fixture::with_git("git");
    git_init(&fx.repo.path);
    git_in(
        &fx.repo.path,
        &["commit", "-q", "--allow-empty", "-m", "init"],
    );
    let parent = Tmp::new();
    let wt = parent.join("wt");
    git_in(
        &fx.repo.path,
        &["worktree", "add", "-q", wt.to_str().unwrap()],
    );
    let wt = canon(&wt);
    let alpha = fx.skill("v1", "alpha");
    let beta = fx.skill("v1", "beta");
    let ids = agents(&["claude", "codex"]);
    fx.linker
        .reconcile(
            &plan_projection(&repo_scope(&wt), &ids),
            &[req("beta", &beta)],
        )
        .unwrap();
    fs::write(wt.join("skill.local.mod"), "skillmod 1\n").unwrap();
    assert_eq!(untracked(&wt), "");
    fx.linker
        .reconcile(
            &plan_projection(&repo_scope(&fx.repo.path), &ids),
            &[req("alpha", &alpha)],
        )
        .unwrap();
    assert_eq!(untracked(&fx.repo.path), "");
    assert_eq!(untracked(&wt), "", "the main worktree's sync un-ignored wt");
    // A removed worktree's block is dropped on the next write.
    let removed = std::process::Command::new("git")
        .arg("-C")
        .arg(&fx.repo.path)
        .args(["worktree", "remove", "--force"])
        .arg(&wt)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fx.repo.join(".no-global-gitconfig"))
        .output()
        .unwrap();
    let git_said = format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        removed.status,
        String::from_utf8_lossy(&removed.stdout),
        String::from_utf8_lossy(&removed.stderr)
    );
    // Removing the worktree must never reach through a skill link into
    // the snapshot it points at.
    assert!(beta.join("SKILL.md").is_file(), "{git_said}");
    // Git for Windows leaves the skill junctions and their parents behind;
    // the block must still be dropped once Git no longer lists the worktree.
    fs::create_dir_all(wt.join(".claude/skills/beta")).unwrap();
    fx.linker.refresh_git_exclude(&fx.repo.path).unwrap();
    let text = fs::read_to_string(fx.repo.join(".git/info/exclude")).unwrap();
    let left = if wt.exists() {
        format!("{:?}", support::tree(&wt))
    } else {
        "gone".to_owned()
    };
    assert!(
        !text.contains("beta"),
        "{text}\nworktree after removal: {left}\ngit: {git_said}"
    );
}

#[test]
fn reconcile_reports_exclude_failures_as_warnings() {
    let fx = Fixture::with_git("/nonexistent/skillmod-test-git");
    let target = fx.skill("v1", "review");
    let report = fx
        .linker
        .reconcile(&fx.plan(&["codex"]), &[req("review", &target)])
        .unwrap();
    assert_eq!(report.created.len(), 1);
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
}

// --------------------------------------------------------- link primitives

#[test]
fn link_primitives_round_trip() {
    let tmp = Tmp::new();
    let target = write_skill(&tmp.path, "review", "d");
    let link = tmp.join("link");
    create_dir_link(&link, &target).unwrap();
    assert_eq!(read_dir_link(&link).unwrap(), Some(target.clone()));
    assert_eq!(
        fs::read_to_string(link.join("SKILL.md")).unwrap(),
        fs::read_to_string(target.join("SKILL.md")).unwrap()
    );
    assert!(create_dir_link(&link, &target).is_err(), "never replaces");
    assert_eq!(read_dir_link(&target).unwrap(), None);
    assert_eq!(read_dir_link(&tmp.join("missing")).unwrap(), None);
}
