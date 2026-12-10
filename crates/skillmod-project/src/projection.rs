//! Projection: linking effective skills into the directories agents read.
//!
//! Projection is separate from download and validation: it takes plain
//! `(name, target directory)` pairs ([`LinkRequest`]).
//!
//! For each scope (one repository, or the user's home), [`plan_projection`]
//! chooses the smallest set of skill directories such that every enabled
//! agent reads at least one of them, breaking ties by agent-table order.
//! With Claude Code and Codex enabled that is `.claude/skills` and
//! `.agents/skills`. When an enabled agent reads more than one chosen
//! directory it would see each skill twice; the plan records that as a
//! [`DoubleRead`] and the effective view reports the duplicates.
//!
//! [`Linker::reconcile`] then creates one link per skill in each chosen
//! directory. Links are symlinks (directory junctions on Windows) with
//! absolute targets pointing into the read-only cache or a local
//! replacement. An ownership record under the state directory
//! (`<state>/projects/<sha256(key)>.json`, where the key is the canonical
//! scope root for a repository and `user:<root>` for the user scope, so a
//! repository rooted at the home directory keeps a separate record)
//! records exactly which paths skillmod manages for each scope. Records
//! written by the Go implementation are read too.
//! Reconciliation:
//!
//! 1. rejects projection directories with a symlinked parent;
//! 2. rejects unmanaged collisions (an existing path that skillmod does not
//!    own) — it never overwrites user content. An owned link that was
//!    changed outside skillmod is a collision if it is still wanted;
//!    otherwise skillmod stops owning it and leaves it in place (with a
//!    warning);
//! 3. stages every new or changed link as a sibling temp link, then commits
//!    all of them by rename, rolling back on failure;
//! 4. persists the union of old and new ownership before pruning, so an
//!    interrupted run never orphans a link;
//! 5. prunes only previously owned links that are no longer desired;
//! 6. persists the final ownership and, for repositories, refreshes
//!    skillmod's block in `.git/info/exclude`.
//!
//! [`Linker::verify`] rechecks ownership and link targets without modifying
//! anything.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agents::{AGENTS, AgentId, AgentSpec, DirBase};
use crate::error::{ProjectError, Result};
use crate::fsutil;
use crate::git_exclude;
use crate::skill::{SKILL_FILE, SkillName, is_missing};

/// Repository or user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopeKind {
    /// A repository's project directories.
    Repository,
    /// The user's home directories.
    User,
}

/// Where links go.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectionScope {
    /// Project directories of the repository at `root`.
    Repository {
        /// Canonical repository root.
        root: PathBuf,
    },
    /// User directories under `home`.
    User {
        /// Home directory.
        home: PathBuf,
    },
}

impl ProjectionScope {
    /// The directory projection paths are relative to.
    pub fn base(&self) -> &Path {
        match self {
            ProjectionScope::Repository { root } => root,
            ProjectionScope::User { home } => home,
        }
    }

    /// Repository or user.
    pub fn kind(&self) -> ScopeKind {
        match self {
            ProjectionScope::Repository { .. } => ScopeKind::Repository,
            ProjectionScope::User { .. } => ScopeKind::User,
        }
    }
}

/// One chosen projection directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionDir {
    /// Slash path relative to the scope base, e.g. `.claude/skills`.
    pub relative: String,
    /// Absolute path.
    pub absolute: PathBuf,
    /// Enabled agents that read this directory.
    pub readers: Vec<AgentId>,
}

/// An enabled agent that reads more than one chosen directory and will
/// therefore see each projected skill more than once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoubleRead {
    /// The agent.
    pub agent: AgentId,
    /// The chosen directories it reads (relative).
    pub dirs: Vec<String>,
}

/// The directories one scope projects into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionPlan {
    /// The scope.
    pub scope: ProjectionScope,
    /// The enabled agents the plan serves, in table order.
    pub agents: Vec<AgentId>,
    /// Chosen directories, in table order of first reader.
    pub dirs: Vec<ProjectionDir>,
    /// Agents that read more than one chosen directory.
    pub double_reads: Vec<DoubleRead>,
}

/// Computes the minimum set of directories covering every agent.
///
/// Among sets of minimum size, picks the one whose directories appear
/// earliest when walking agents in table order and each agent's directories
/// in precedence order. Agents are given in table order. An empty agent list
/// yields an empty plan (which prunes every owned link on reconcile).
pub fn plan_projection(scope: &ProjectionScope, agents: &[&AgentSpec]) -> ProjectionPlan {
    let base = match scope.kind() {
        ScopeKind::Repository => DirBase::Project,
        ScopeKind::User => DirBase::Home,
    };
    // Agents in table order, de-duplicated; agents outside the table keep
    // their given order after it.
    let mut ordered: Vec<&AgentSpec> = Vec::new();
    for agent in agents {
        if !ordered.iter().any(|a| a.id == agent.id) {
            ordered.push(agent);
        }
    }
    let table_pos = |id: &str| AGENTS.iter().position(|a| a.id == id).unwrap_or(usize::MAX);
    ordered.sort_by_key(|a| table_pos(a.id));

    // Candidate directories in order of first appearance.
    let mut candidates: Vec<&'static str> = Vec::new();
    for agent in &ordered {
        for dir in agent.dirs(base) {
            if !candidates.contains(&dir.path) {
                candidates.push(dir.path);
            }
        }
    }
    let reads = |agent: &AgentSpec, dir: &str| agent.dirs(base).iter().any(|d| d.path == dir);
    let covers = |chosen: &[usize]| {
        ordered
            .iter()
            .all(|a| chosen.iter().any(|&i| reads(a, candidates[i])))
    };

    // Smallest covering subset; among equals, the lexicographically
    // smallest index set (earliest directories). Candidate counts are tiny,
    // so enumerate combinations by size.
    let mut chosen: Vec<usize> = Vec::new();
    if !ordered.is_empty() {
        'sizes: for size in 1..=candidates.len() {
            let mut combo: Vec<usize> = (0..size).collect();
            loop {
                if covers(&combo) {
                    chosen = combo;
                    break 'sizes;
                }
                if !next_combination(&mut combo, candidates.len()) {
                    break;
                }
            }
        }
    }

    let dirs: Vec<ProjectionDir> = chosen
        .iter()
        .map(|&i| ProjectionDir {
            relative: candidates[i].to_owned(),
            absolute: fsutil::join_slash(scope.base(), candidates[i]),
            readers: ordered
                .iter()
                .filter(|a| reads(a, candidates[i]))
                .map(|a| AgentId::new(a.id))
                .collect(),
        })
        .collect();
    let double_reads = ordered
        .iter()
        .filter_map(|a| {
            let read: Vec<String> = dirs
                .iter()
                .filter(|d| reads(a, &d.relative))
                .map(|d| d.relative.clone())
                .collect();
            (read.len() > 1).then(|| DoubleRead {
                agent: AgentId::new(a.id),
                dirs: read,
            })
        })
        .collect();
    ProjectionPlan {
        scope: scope.clone(),
        agents: ordered.iter().map(|a| AgentId::new(a.id)).collect(),
        dirs,
        double_reads,
    }
}

/// Advances `combo` (strictly increasing indices below `n`) to the next
/// combination in lexicographic order; false when exhausted.
fn next_combination(combo: &mut [usize], n: usize) -> bool {
    let k = combo.len();
    for i in (0..k).rev() {
        if combo[i] < n - k + i {
            combo[i] += 1;
            for j in i + 1..k {
                combo[j] = combo[j - 1] + 1;
            }
            return true;
        }
    }
    false
}

fn default_kind() -> ScopeKind {
    ScopeKind::Repository
}

/// One link to create: `<dir>/<name>` → `target`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRequest {
    /// Projected directory name (the skill name).
    pub name: SkillName,
    /// Absolute skill directory in the cache or a local replacement.
    pub target: PathBuf,
}

/// What reconciliation did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileReport {
    /// Links created.
    pub created: Vec<PathBuf>,
    /// Links re-pointed.
    pub updated: Vec<PathBuf>,
    /// Owned links pruned.
    pub removed: Vec<PathBuf>,
    /// Links already correct.
    pub unchanged: Vec<PathBuf>,
    /// Non-fatal problems (e.g. `.git/info/exclude` could not be updated).
    pub warnings: Vec<String>,
}

impl ReconcileReport {
    /// True if anything on disk changed.
    pub fn changed(&self) -> bool {
        !(self.created.is_empty() && self.updated.is_empty() && self.removed.is_empty())
    }
}

/// The ownership record of one scope.
///
/// Records written by the Go implementation (`repo_root`, no `kind`) are
/// read as repository records, so links it created are still recognized
/// and pruned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ownership {
    /// Record format version (1).
    pub version: u32,
    /// Scope kind.
    #[serde(default = "default_kind")]
    pub kind: ScopeKind,
    /// Canonical scope base.
    #[serde(alias = "repo_root")]
    pub root: PathBuf,
    /// Owned link paths (slash, relative to `root`) and their targets.
    pub links: BTreeMap<String, PathBuf>,
}

/// A discrepancy found by [`Linker::verify`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkProblem {
    /// A desired link does not exist.
    Missing {
        /// Link path.
        path: PathBuf,
    },
    /// A link points somewhere else.
    WrongTarget {
        /// Link path.
        path: PathBuf,
        /// Desired target.
        expected: PathBuf,
        /// Actual target.
        actual: PathBuf,
    },
    /// A path that should be a link is a regular file or directory.
    NotALink {
        /// The path.
        path: PathBuf,
    },
    /// A desired link exists but is not recorded as owned.
    NotOwned {
        /// The path.
        path: PathBuf,
    },
    /// Ownership records a link that is no longer desired.
    StaleOwnership {
        /// The path.
        path: PathBuf,
    },
    /// A link's target does not exist.
    DanglingTarget {
        /// Link path.
        path: PathBuf,
        /// Missing target.
        target: PathBuf,
    },
}

/// Creates, updates, prunes and verifies managed links.
///
/// All methods are blocking and safe to call from a worker thread. Calls
/// for the same scope are serialized within the process.
#[derive(Clone, Debug)]
pub struct Linker {
    ownership_dir: PathBuf,
    git_program: PathBuf,
}

impl Linker {
    /// A linker storing ownership in `ownership_dir`
    /// (`<state>/projects`) and running `git_program` for exclude paths.
    pub fn new(ownership_dir: impl Into<PathBuf>, git_program: impl Into<PathBuf>) -> Self {
        Linker {
            ownership_dir: ownership_dir.into(),
            git_program: git_program.into(),
        }
    }

    /// The ownership directory.
    pub fn ownership_dir(&self) -> &Path {
        &self.ownership_dir
    }

    /// Makes the scope's links exactly `links` in every directory of
    /// `plan` (see module docs). Names must be unique
    /// ([`crate::ProjectError::NameCollision`] otherwise).
    pub fn reconcile(
        &self,
        plan: &ProjectionPlan,
        links: &[LinkRequest],
    ) -> Result<ReconcileReport> {
        let _guard = scope_lock();
        let root = existing_root(&plan.scope)?;
        let kind = plan.scope.kind();
        let targets = link_targets(links, true)?;
        for dir in &plan.dirs {
            check_parents(&root, &dir.relative)?;
        }
        let (desired, native) = desired_links(&root, plan, &targets);
        let record_path = self.record_path(kind, &root);
        let mut owned = read_record(&record_path, kind, &root)?.links;

        let mut report = ReconcileReport {
            unchanged: native,
            ..ReconcileReport::default()
        };

        // Owned paths changed outside skillmod are no longer ours: refuse
        // to overwrite them, and never prune them.
        let mut released = Vec::new();
        for (rel, target) in &owned {
            let abs = fsutil::join_slash(&root, rel);
            match fs::symlink_metadata(&abs) {
                Err(e) if is_missing(&e) => {}
                Err(e) => return Err(ProjectError::io(abs, e)),
                Ok(meta) => {
                    if !(fsutil::is_link(&meta) && link_points_to(&abs, target)) {
                        if desired.contains_key(rel) {
                            return Err(ProjectError::UnmanagedCollision { path: abs });
                        }
                        report.warnings.push(format!(
                            "{} was changed outside skillmod; it is no longer managed and was left in place",
                            abs.display()
                        ));
                        released.push(rel.clone());
                    }
                }
            }
        }
        for rel in &released {
            owned.remove(rel);
        }

        // Unmanaged collisions.
        for rel in desired.keys() {
            if owned.contains_key(rel) {
                continue;
            }
            let abs = fsutil::join_slash(&root, rel);
            match fs::symlink_metadata(&abs) {
                Ok(_) => return Err(ProjectError::UnmanagedCollision { path: abs }),
                Err(e) if is_missing(&e) => {}
                Err(e) => return Err(ProjectError::io(abs, e)),
            }
        }

        // Stage every new or changed link next to its destination.
        let mut staged: Vec<Staged> = Vec::new();
        for (rel, target) in &desired {
            let dest = fsutil::join_slash(&root, rel);
            let up_to_date = owned
                .get(rel)
                .is_some_and(|prev| fsutil::same_dir(prev, target))
                && link_points_to(&dest, target);
            if up_to_date {
                report.unchanged.push(dest);
                continue;
            }
            if let Err(e) = stage_one(&root, rel, &dest, target, &mut staged) {
                cleanup_staged(&staged);
                return Err(e);
            }
        }

        // Commit by rename, keeping the previous link aside until the
        // ownership union is persisted.
        let mut committed: Vec<usize> = Vec::new();
        for index in 0..staged.len() {
            if let Err(e) = commit_one(&root, &mut staged[index]) {
                rollback(&mut staged, &committed);
                return Err(e);
            }
            committed.push(index);
        }

        // Persist the union first, so an interrupted prune never orphans an
        // owned link.
        let mut union = owned.clone();
        union.extend(desired.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Err(e) = write_record(&record_path, kind, &root, &union) {
            rollback(&mut staged, &committed);
            return Err(e);
        }
        for item in &mut staged {
            if let Some(old) = item.old.take() {
                let _ = remove_link(&old);
            }
            if item.existed {
                report.updated.push(item.dest.clone());
            } else {
                report.created.push(item.dest.clone());
            }
        }

        // Prune previously owned links that are no longer desired.
        for rel in owned.keys() {
            if desired.contains_key(rel) {
                continue;
            }
            let abs = fsutil::join_slash(&root, rel);
            let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            check_parents(&root, parent)?;
            match fs::symlink_metadata(&abs) {
                Err(e) if is_missing(&e) => continue,
                Err(e) => return Err(ProjectError::io(abs, e)),
                Ok(meta) if !fsutil::is_link(&meta) => continue,
                Ok(_) => {}
            }
            remove_link(&abs).map_err(|e| ProjectError::io(&abs, e))?;
            report.removed.push(abs);
        }

        write_record(&record_path, kind, &root, &desired)?;
        if kind == ScopeKind::Repository
            && let Err(e) = self.write_exclude(&root, &desired)
        {
            report
                .warnings
                .push(format!("could not update .git/info/exclude: {e}"));
        }
        report.unchanged.sort();
        Ok(report)
    }

    /// Checks that ownership exactly matches `plan` × `links` and every link
    /// points at its target. Never modifies anything.
    pub fn verify(&self, plan: &ProjectionPlan, links: &[LinkRequest]) -> Result<Vec<LinkProblem>> {
        let _guard = scope_lock();
        let root = existing_root(&plan.scope)?;
        let kind = plan.scope.kind();
        let targets = link_targets(links, false)?;
        for dir in &plan.dirs {
            check_parents(&root, &dir.relative)?;
        }
        let (desired, _native) = desired_links(&root, plan, &targets);
        let owned = read_record(&self.record_path(kind, &root), kind, &root)?.links;
        let mut problems = Vec::new();
        for (rel, target) in &desired {
            let path = fsutil::join_slash(&root, rel);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if is_missing(&e) => {
                    problems.push(LinkProblem::Missing { path });
                    continue;
                }
                Err(e) => return Err(ProjectError::io(path, e)),
            };
            if !fsutil::is_link(&meta) {
                problems.push(LinkProblem::NotALink { path });
                continue;
            }
            let actual = read_dir_link(&path)?
                .map(|raw| resolve_link_target(&path, &raw))
                .unwrap_or_default();
            if !link_points_to(&path, target) {
                problems.push(LinkProblem::WrongTarget {
                    path,
                    expected: target.clone(),
                    actual,
                });
                continue;
            }
            if !owned.get(rel).is_some_and(|t| fsutil::same_dir(t, target)) {
                problems.push(LinkProblem::NotOwned { path: path.clone() });
            }
            if !target.is_dir() {
                problems.push(LinkProblem::DanglingTarget {
                    path,
                    target: target.clone(),
                });
            }
        }
        for rel in owned.keys() {
            if !desired.contains_key(rel) {
                problems.push(LinkProblem::StaleOwnership {
                    path: fsutil::join_slash(&root, rel),
                });
            }
        }
        Ok(problems)
    }

    /// The ownership record of `scope` (empty if none).
    pub fn ownership(&self, scope: &ProjectionScope) -> Result<Ownership> {
        let root = fsutil::canonicalize_lenient(scope.base());
        read_record(&self.record_path(scope.kind(), &root), scope.kind(), &root)
    }

    /// Every ownership record, for cache GC reachability. Unreadable records
    /// are returned as problems rather than skipped silently.
    pub fn all_ownership(&self) -> Result<(Vec<Ownership>, Vec<String>)> {
        let entries = match fs::read_dir(&self.ownership_dir) {
            Ok(entries) => entries,
            Err(e) if is_missing(&e) => return Ok((Vec::new(), Vec::new())),
            Err(e) => return Err(ProjectError::io(&self.ownership_dir, e)),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| ProjectError::io(&self.ownership_dir, e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            paths.push(entry.path());
        }
        paths.sort();
        let mut records = Vec::new();
        let mut problems = Vec::new();
        for path in paths {
            match parse_record(&path).and_then(|r| {
                validate_record(&path, &r)?;
                Ok(r)
            }) {
                Ok(record) => records.push(record),
                Err(e) => problems.push(e.to_string()),
            }
        }
        Ok((records, problems))
    }

    /// Recomputes skillmod's `.git/info/exclude` block for a repository
    /// from its ownership record plus the local-layer files (see
    /// [`crate::git_exclude`]). Called after reconcile and whenever a local
    /// manifest is first written.
    pub fn refresh_git_exclude(&self, repo_root: &Path) -> Result<()> {
        let _guard = scope_lock();
        let root = fsutil::canonicalize(repo_root).map_err(|e| ProjectError::io(repo_root, e))?;
        let owned = read_record(
            &self.record_path(ScopeKind::Repository, &root),
            ScopeKind::Repository,
            &root,
        )?;
        self.write_exclude(&root, &owned.links)
    }

    fn write_exclude(&self, root: &Path, links: &BTreeMap<String, PathBuf>) -> Result<()> {
        let mut entries: Vec<String> = git_exclude::LOCAL_LAYER_ENTRIES
            .iter()
            .map(|e| (*e).to_owned())
            .collect();
        entries.extend(links.keys().map(|rel| format!("/{rel}")));
        git_exclude::write_block(&self.git_program, root, &entries).map(|_| ())
    }

    /// `<ownership_dir>/<sha256>.json`. Repository records hash the root
    /// path alone (as the Go implementation did); user records hash
    /// `user:<root>`, so a repository whose root is the home directory has
    /// a separate record from the user scope.
    fn record_path(&self, kind: ScopeKind, root: &Path) -> PathBuf {
        let key = match kind {
            ScopeKind::Repository => root.to_string_lossy().into_owned(),
            ScopeKind::User => format!("user:{}", root.to_string_lossy()),
        };
        let digest = Sha256::digest(key.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        self.ownership_dir.join(format!("{hex}.json"))
    }
}

/// Serializes linker mutations and verification within the process.
fn scope_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The canonical scope base, which must exist and be a directory.
fn existing_root(scope: &ProjectionScope) -> Result<PathBuf> {
    let base = scope.base();
    let root = fsutil::canonicalize(base).map_err(|e| ProjectError::io(base, e))?;
    if !root.is_dir() {
        return Err(ProjectError::io(
            base,
            io::Error::new(io::ErrorKind::NotADirectory, "not a directory"),
        ));
    }
    Ok(root)
}

/// Canonical targets by name. With `strict`, every target must be an
/// existing directory holding a `SKILL.md`; otherwise unresolvable targets
/// are kept as given (verification reports them as dangling).
fn link_targets(links: &[LinkRequest], strict: bool) -> Result<BTreeMap<String, PathBuf>> {
    let mut targets: BTreeMap<String, PathBuf> = BTreeMap::new();
    for link in links {
        let target = if strict {
            let target = fsutil::canonicalize(&link.target)
                .map_err(|e| ProjectError::io(&link.target, e))?;
            if !target.join(SKILL_FILE).is_file() {
                return Err(ProjectError::MissingSkillFile { dir: target });
            }
            target
        } else {
            fsutil::canonicalize(&link.target).unwrap_or_else(|_| link.target.clone())
        };
        match targets.get(link.name.as_str()) {
            Some(previous) if !fsutil::same_dir(previous, &target) => {
                return Err(ProjectError::NameCollision {
                    name: link.name.to_string(),
                    first: previous.display().to_string(),
                    second: target.display().to_string(),
                });
            }
            Some(_) => {}
            None => {
                targets.insert(link.name.to_string(), target);
            }
        }
    }
    Ok(targets)
}

/// Desired links (relative path → target) for every plan directory, and
/// the paths skipped because the skill directory already *is* the target
/// (a local replacement pointing into the projection directory).
fn desired_links(
    root: &Path,
    plan: &ProjectionPlan,
    targets: &BTreeMap<String, PathBuf>,
) -> (BTreeMap<String, PathBuf>, Vec<PathBuf>) {
    let mut desired = BTreeMap::new();
    let mut native = Vec::new();
    for dir in &plan.dirs {
        for (name, target) in targets {
            let rel = format!("{}/{name}", dir.relative.trim_end_matches('/'));
            let abs = fsutil::join_slash(root, &rel);
            if is_native(&abs, target) {
                native.push(abs);
            } else {
                desired.insert(rel, target.clone());
            }
        }
    }
    (desired, native)
}

/// True if `path` is a real directory (not a link) that is `target`.
fn is_native(path: &Path, target: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !fsutil::is_link(&meta) => {
            matches!(fsutil::canonicalize(path), Ok(real) if real == fsutil::canonicalize_lenient(target))
        }
        _ => false,
    }
}

/// Fails if any existing component of `root/relative` is a symlink (or
/// junction) or not a directory.
fn check_parents(root: &Path, relative: &str) -> Result<()> {
    let mut current = root.to_path_buf();
    for part in relative.split('/').filter(|p| !p.is_empty() && *p != ".") {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Err(e) if is_missing(&e) => return Ok(()),
            Err(e) => return Err(ProjectError::io(&current, e)),
            Ok(meta) if fsutil::is_link(&meta) => {
                return Err(ProjectError::SymlinkedProjectionParent { path: current });
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(ProjectError::UnmanagedCollision { path: current });
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// One link being replaced.
struct Staged {
    dest: PathBuf,
    /// The staged link; `None` once renamed into place.
    stage: Option<PathBuf>,
    /// The previous link moved aside; `None` if there was none or once
    /// removed.
    old: Option<PathBuf>,
    existed: bool,
}

fn stage_one(
    root: &Path,
    rel: &str,
    dest: &Path,
    target: &Path,
    staged: &mut Vec<Staged>,
) -> Result<()> {
    let parent_rel = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    let parent = fsutil::join_slash(root, parent_rel);
    check_parents(root, parent_rel)?;
    fs::create_dir_all(&parent).map_err(|e| ProjectError::io(&parent, e))?;
    // Re-check after creating, in case something raced us.
    check_parents(root, parent_rel)?;
    let stage = unique_sibling(dest, "skillmod-new")?;
    if let Err(e) = create_dir_link(&stage, target) {
        let _ = remove_link(&stage);
        return Err(e);
    }
    let existed = fs::symlink_metadata(dest).is_ok();
    staged.push(Staged {
        dest: dest.to_path_buf(),
        stage: Some(stage),
        old: None,
        existed,
    });
    Ok(())
}

fn commit_one(root: &Path, item: &mut Staged) -> Result<()> {
    let parent_rel = item
        .dest
        .parent()
        .and_then(|p| p.strip_prefix(root).ok())
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    check_parents(root, &parent_rel)?;
    if item.existed {
        let backup = unique_sibling(&item.dest, "skillmod-old")?;
        fs::rename(&item.dest, &backup).map_err(|e| ProjectError::io(&item.dest, e))?;
        item.old = Some(backup);
    }
    let stage = item.stage.as_ref().expect("staged link");
    if let Err(e) = fs::rename(stage, &item.dest) {
        if let Some(old) = item.old.take() {
            let _ = fs::rename(&old, &item.dest);
        }
        return Err(ProjectError::io(&item.dest, e));
    }
    item.stage = None;
    Ok(())
}

/// Undoes committed links (newest first) and removes leftover stages.
fn rollback(staged: &mut [Staged], committed: &[usize]) {
    for &index in committed.iter().rev() {
        let item = &mut staged[index];
        let _ = remove_link(&item.dest);
        if let Some(old) = item.old.take() {
            let _ = fs::rename(&old, &item.dest);
        }
    }
    cleanup_staged(staged);
}

fn cleanup_staged(staged: &[Staged]) {
    for item in staged {
        if let Some(stage) = &item.stage {
            let _ = remove_link(stage);
        }
    }
}

/// A free hidden sibling name `.<name>.<marker>-<suffix>`.
fn unique_sibling(dest: &Path, marker: &str) -> Result<PathBuf> {
    let parent = dest.parent().unwrap_or(Path::new("."));
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for _ in 0..100 {
        let candidate = parent.join(format!(".{name}.{marker}-{}", fsutil::unique_suffix()));
        match fs::symlink_metadata(&candidate) {
            Err(e) if is_missing(&e) => return Ok(candidate),
            Err(e) => return Err(ProjectError::io(candidate, e)),
            Ok(_) => continue,
        }
    }
    Err(ProjectError::io(
        dest,
        io::Error::other("could not allocate a unique staging name"),
    ))
}

/// Resolves a stored link target against the link's directory.
pub(crate) fn resolve_link_target(link: &Path, raw: &Path) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        link.parent().unwrap_or(Path::new("")).join(raw)
    }
}

/// True if the link at `link` points at `expected`.
pub(crate) fn link_points_to(link: &Path, expected: &Path) -> bool {
    match read_dir_link(link) {
        Ok(Some(raw)) => fsutil::same_dir(&resolve_link_target(link, &raw), expected),
        _ => false,
    }
}

fn parse_record(path: &Path) -> Result<Ownership> {
    let bytes = fs::read(path).map_err(|e| ProjectError::io(path, e))?;
    serde_json::from_slice(&bytes).map_err(|e| ProjectError::OwnershipState {
        path: path.to_path_buf(),
        message: e.to_string(),
    })
}

/// Reads and validates the record of `kind`/`root`; empty if absent.
fn read_record(path: &Path, kind: ScopeKind, root: &Path) -> Result<Ownership> {
    let empty = Ownership {
        version: 1,
        kind,
        root: root.to_path_buf(),
        links: BTreeMap::new(),
    };
    if !path.exists() {
        return Ok(empty);
    }
    let record = parse_record(path)?;
    validate_record(path, &record)?;
    if record.kind != kind || record.root != root {
        return Err(ProjectError::OwnershipState {
            path: path.to_path_buf(),
            message: format!(
                "record is for {:?} {}, not {:?} {}",
                record.kind,
                record.root.display(),
                kind,
                root.display()
            ),
        });
    }
    Ok(record)
}

/// Checks the version and that every recorded path is a link directly
/// inside a skill directory some agent reads, so a corrupted or malicious
/// record can never make skillmod delete an arbitrary path.
fn validate_record(path: &Path, record: &Ownership) -> Result<()> {
    let bad = |message: String| ProjectError::OwnershipState {
        path: path.to_path_buf(),
        message,
    };
    if record.version != 1 {
        return Err(bad(format!("unsupported version {}", record.version)));
    }
    let base = match record.kind {
        ScopeKind::Repository => DirBase::Project,
        ScopeKind::User => DirBase::Home,
    };
    for rel in record.links.keys() {
        if !safe_link_path(rel, base) {
            return Err(bad(format!("unsafe path {rel:?}")));
        }
    }
    Ok(())
}

fn safe_link_path(rel: &str, base: DirBase) -> bool {
    let Some((dir, name)) = rel.rsplit_once('/') else {
        return false;
    };
    let known_dir = AGENTS
        .iter()
        .flat_map(|a| a.dirs(base))
        .any(|d| d.path == dir);
    // Names: the Agent Skills rule, or the Go implementation's looser alias
    // rule so its records stay readable.
    let name_ok = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    known_dir && name_ok
}

fn write_record(
    path: &Path,
    kind: ScopeKind,
    root: &Path,
    links: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    if links.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if !is_missing(&e) => Err(ProjectError::io(path, e)),
            _ => Ok(()),
        };
    }
    let record = Ownership {
        version: 1,
        kind,
        root: root.to_path_buf(),
        links: links.clone(),
    };
    let mut data =
        serde_json::to_vec_pretty(&record).map_err(|e| ProjectError::OwnershipState {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
    data.push(b'\n');
    fsutil::write_atomic(path, &data, Some(0o600))
}

/// Removes a directory link (symlink or junction) without touching its
/// target.
pub(crate) fn remove_link(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        fs::remove_dir(path).or_else(|_| fs::remove_file(path))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

/// Creates a directory link (symlink, or junction on Windows).
///
/// Fails if `link` already exists.
pub fn create_dir_link(link: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|e| ProjectError::io(link, e))
    }
    #[cfg(windows)]
    {
        if fs::symlink_metadata(link).is_ok() {
            return Err(ProjectError::io(
                link,
                io::Error::new(io::ErrorKind::AlreadyExists, "already exists"),
            ));
        }
        // `junction::create` makes the directory first; remove it again if
        // turning it into a junction fails.
        junction::create(target, link).map_err(|e| {
            let _ = fs::remove_dir(link);
            ProjectError::io(link, e)
        })
    }
}

/// Reads a directory link's target, or `None` if `path` is not a link.
///
/// The target is returned as stored (relative targets stay relative),
/// without the Windows `\\?\` or `\??\` prefix.
pub fn read_dir_link(path: &Path) -> Result<Option<PathBuf>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if is_missing(&e) => return Ok(None),
        Err(e) => return Err(ProjectError::io(path, e)),
    };
    if !fsutil::is_link(&meta) {
        return Ok(None);
    }
    match fs::read_link(path) {
        Ok(target) => Ok(Some(fsutil::strip_verbatim(&target))),
        #[cfg(windows)]
        Err(_) => junction::get_target(path)
            .map(|t| Some(fsutil::strip_verbatim(&t)))
            .map_err(|e| ProjectError::io(path, e)),
        #[cfg(not(windows))]
        Err(e) => Err(ProjectError::io(path, e)),
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// Ported from the Go `TestRootedJunctionToExternalSkillDirectory`.
    #[test]
    fn junction_to_an_external_skill_directory() {
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("review");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join(SKILL_FILE), "test").unwrap();
        let dir = repo.path().join(".agents").join("skills");
        fs::create_dir_all(&dir).unwrap();
        let link = dir.join("review");
        create_dir_link(&link, &target).unwrap();
        assert!(fsutil::is_link(&fs::symlink_metadata(&link).unwrap()));
        assert_eq!(fs::read_to_string(link.join(SKILL_FILE)).unwrap(), "test");
        assert!(link_points_to(&link, &target));
        remove_link(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(target.join(SKILL_FILE).is_file(), "target untouched");
    }
}
