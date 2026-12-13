//! Rendering outcomes as human text or JSON.
//!
//! Human output goes to stdout, warnings and errors to stderr. `--json`
//! output is one pretty-printed JSON document on stdout using the core
//! types' `Serialize` implementations, so its shape is the core API's shape.

use std::io::Write;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use skillmod_core::ErrorReport;
use skillmod_core::Workspace;
use skillmod_core::env::EnvReport;
use skillmod_core::ops::diff::{ChangeKind, SkillChangeKind, SnapshotDiff};
use skillmod_core::ops::disable::DisableOutcome;
use skillmod_core::ops::get::{GetOutcome, RepoChange};
use skillmod_core::ops::hooks::{HookChange, HooksReport, HooksState, HooksStatus};
use skillmod_core::ops::list::{CacheState, Listing, ScopeListing, SkillState};
use skillmod_core::ops::map::MapOutcome;
use skillmod_core::ops::replace::ReplaceOutcome;
use skillmod_core::ops::skills::SnapshotSkills;
use skillmod_core::ops::sync::{ContentSource, RepoOutcome, ScopeSync, SyncOutcome};
use skillmod_core::ops::tidy::TidyOutcome;
use skillmod_core::ops::update::UpdateOutcome;
use skillmod_core::ops::verify::{VerifyProblem, VerifyReport};
use skillmod_core::project::projection::{LinkProblem, ScopeKind};
use skillmod_core::project::view::{DuplicateResolution, EntryStatus, Loaded, Origin, ViewEntry};
use skillmod_core::repo_view::{ClashOutcome, ViewOutcome};
use skillmod_core::skillmod::{AgentsReport, GcReport, InitOutcome};
use skillmod_core::store::{Layer, RepoPath};

/// Writes `value` as pretty JSON followed by a newline.
pub fn print_json<T: Serialize>(value: &T) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value)?;
    writeln!(stdout)?;
    Ok(())
}

/// Prints a warning line to stderr.
pub fn warn(message: &str) {
    eprintln!("warning: {message}");
}

fn error_line(context: &str, error: &ErrorReport) {
    eprintln!("error: {context}: {}", error.message);
    if let Some(hint) = &error.hint {
        eprintln!("hint: {hint}");
    }
}

fn layer_file(layer: Layer) -> &'static str {
    match layer {
        Layer::Repository => "skill.mod",
        Layer::Local => "skill.local.mod",
        Layer::User => "user skill.mod",
    }
}

/// `path` for display: relative to the repository root, `~/` under home.
fn show(workspace: &Workspace, path: &Path) -> String {
    if let Some(root) = workspace.root()
        && let Ok(rel) = path.strip_prefix(root)
    {
        return rel.display().to_string();
    }
    let home = &workspace.skillmod().dirs().home;
    if let Ok(rel) = path.strip_prefix(home) {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn sync_next_step() {
    eprintln!("run `skillmod sync` to link the change");
}

pub fn init(outcome: &InitOutcome) {
    match &outcome.module {
        Some(module) => println!("created {} (module {module})", outcome.path.display()),
        None => println!("created {}", outcome.path.display()),
    }
}

pub fn get(repo: &RepoPath, outcome: &GetOutcome, layer: Layer) {
    let file = layer_file(layer);
    let version = outcome
        .resolved
        .as_ref()
        .map(|r| r.version.to_string())
        .unwrap_or_default();
    match &outcome.change {
        RepoChange::Added => println!("added {repo} {version} to {file}"),
        RepoChange::Updated { from } => println!("updated {repo} {from} -> {version} in {file}"),
        RepoChange::Unchanged => println!("{repo} {version} is already in {file}"),
        RepoChange::SourceChanged { from } => println!(
            "changed the Git URL of {repo} {version} in {file} (was {from}; the new URL serves the same content)"
        ),
        RepoChange::Removed => {
            let maps = outcome.removed.as_ref().map(|r| r.maps.len()).unwrap_or(0);
            println!("removed {repo} from {file} (and {maps} mappings)");
        }
    }
    for skill in &outcome.mapped {
        println!("mapped {} ({} {})", skill.name, skill.repo, skill.dir);
    }
    if !outcome.mapped.is_empty() || outcome.change == RepoChange::Removed {
        sync_next_step();
    }
}

pub fn mapped(outcome: &MapOutcome) {
    let skill = &outcome.skill;
    if outcome.edits.is_empty() {
        println!(
            "{} ({} {}) is already mapped in {}",
            skill.name,
            skill.repo,
            skill.dir,
            layer_file(skill.layer)
        );
    } else {
        println!(
            "mapped {} ({} {}) in {}",
            skill.name,
            skill.repo,
            skill.dir,
            layer_file(skill.layer)
        );
        sync_next_step();
    }
}

pub fn unmapped(outcome: &MapOutcome) {
    let skill = &outcome.skill;
    println!(
        "removed mapping {} ({} {}) from {}",
        skill.name,
        skill.repo,
        skill.dir,
        layer_file(skill.layer)
    );
    sync_next_step();
}

pub fn disabled(name: &str, layer: Layer, outcome: &DisableOutcome) {
    if outcome.changed {
        println!("disabled {name} in {}", layer_file(layer));
        sync_next_step();
    } else {
        println!("{name} is already disabled in {}", layer_file(layer));
    }
}

pub fn replaced(repo: &RepoPath, layer: Layer, outcome: &ReplaceOutcome) {
    let dir = outcome
        .resolved_dir
        .as_ref()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    if outcome.changed {
        println!("{repo} now uses {dir} ({})", layer_file(layer));
        sync_next_step();
    } else {
        println!("{repo} already uses {dir} ({})", layer_file(layer));
    }
}

pub fn unreplaced(repo: &RepoPath, layer: Layer, outcome: &ReplaceOutcome) {
    if outcome.changed {
        println!(
            "removed the replacement of {repo} from {}",
            layer_file(layer)
        );
        sync_next_step();
    } else {
        println!("{repo} has no replacement in {}", layer_file(layer));
    }
}

pub fn update(outcome: &UpdateOutcome, dry_run: bool) {
    for change in &outcome.changes {
        println!(
            "{}{} {} -> {} ({})",
            if dry_run { "would update " } else { "updated " },
            change.repo,
            change.from,
            change.to,
            layer_file(change.layer)
        );
    }
    for repo in &outcome.current {
        println!("{repo} is up to date");
    }
    for failure in &outcome.failed {
        error_line(
            &format!("could not check {} {}", failure.repo, failure.version),
            &failure.error,
        );
    }
    if outcome.changes.is_empty() && outcome.current.is_empty() && outcome.failed.is_empty() {
        println!("nothing to update");
    }
    if !dry_run && !outcome.changes.is_empty() {
        sync_next_step();
    }
}

pub fn sync(workspace: &Workspace, outcome: &SyncOutcome, linking: bool) {
    let scopes = [
        ("repository", outcome.repository.as_ref()),
        ("user", outcome.user.as_ref()),
    ];
    for (label, scope) in scopes {
        match scope {
            None => {}
            Some(Ok(scope)) => sync_scope(workspace, label, scope, linking),
            Some(Err(error)) => error_line(&format!("{label} scope"), error),
        }
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn sync_scope(workspace: &Workspace, label: &str, scope: &ScopeSync, linking: bool) {
    let untouched = scope
        .links
        .as_ref()
        .is_none_or(|l| !l.changed() && l.unchanged.is_empty());
    if scope.repos.is_empty() && scope.skills.is_empty() && untouched {
        println!("{label}: nothing declared");
        for warning in &scope.warnings {
            warn(&format!("{label}: {warning}"));
        }
        return;
    }
    let downloaded = scope
        .repos
        .iter()
        .filter(|r| {
            matches!(
                r.source(),
                Some(ContentSource::Cache {
                    downloaded: true,
                    ..
                })
            )
        })
        .count();
    let replaced = scope
        .repos
        .iter()
        .filter(|r| matches!(r.source(), Some(ContentSource::Replacement { .. })))
        .count();
    let failed = scope.failed_repos().count();
    let mut line = format!(
        "{label}: verified {} ({downloaded} downloaded",
        plural(scope.repos.len() - failed, "repository", "repositories")
    );
    if replaced > 0 {
        line.push_str(&format!(", {replaced} replaced locally"));
    }
    line.push(')');
    if linking {
        let dirs: Vec<String> = scope
            .plan
            .as_ref()
            .map(|p| {
                p.dirs
                    .iter()
                    .map(|d| show(workspace, &d.absolute))
                    .collect()
            })
            .unwrap_or_default();
        line.push_str(&format!(
            "; {}",
            plural(scope.skills.len(), "skill", "skills")
        ));
        if !dirs.is_empty() {
            line.push_str(&format!(" linked into {}", dirs.join(", ")));
        }
        if let Some(links) = &scope.links {
            line.push_str(&format!(
                " (created {}, updated {}, removed {})",
                links.created.len(),
                links.updated.len(),
                links.removed.len()
            ));
        }
    }
    println!("{line}");
    for repo in scope.failed_repos() {
        let Some(failure) = repo.outcome.failure() else {
            continue;
        };
        let what = match &repo.outcome {
            RepoOutcome::Offline { .. } => "could not reach",
            _ => "could not sync",
        };
        error_line(
            &format!("{label}: {what} {} {}", repo.repo, repo.version),
            &failure.error,
        );
        if !failure.kept.is_empty() {
            eprintln!(
                "note: kept the links from the previous sync for {}",
                failure.kept.join(", ")
            );
        }
    }
    for path in &scope.sums_written {
        println!("{label}: recorded checksums in {}", show(workspace, path));
    }
    for warning in &scope.warnings {
        warn(&format!("{label}: {warning}"));
    }
}

pub fn list(listing: &Listing, repos_only: bool) {
    let scopes = [
        ("repository view", listing.repository.as_ref()),
        ("user layer", listing.user.as_ref()),
    ];
    let both = scopes.iter().filter(|(_, s)| s.is_some()).count() > 1;
    for (label, scope) in scopes {
        let Some(scope) = scope else {
            continue;
        };
        if both {
            println!("# {label}");
        }
        list_scope(scope, repos_only);
    }
}

fn list_scope(scope: &ScopeListing, repos_only: bool) {
    for repo in &scope.repos {
        let cache = match &repo.cache {
            CacheState::Cached { .. } => "cached".to_owned(),
            CacheState::Missing => "not downloaded".to_owned(),
            CacheState::Replaced { dir } => format!("replaced by {}", dir.display()),
        };
        let mut line = format!(
            "{}\t{}\t{}\t{cache}",
            repo.repo,
            repo.version,
            layer_file(repo.owner)
        );
        if let Some((layer, version)) = &repo.overrides {
            line.push_str(&format!("\toverrides {version} in {}", layer_file(*layer)));
        }
        if !repo.mapped {
            line.push_str("\tunmapped");
        }
        println!("{line}");
    }
    if repos_only {
        return;
    }
    if !scope.repos.is_empty() && !scope.skills.is_empty() {
        println!();
    }
    for skill in &scope.skills {
        let state = match &skill.state {
            SkillState::Active => "active".to_owned(),
            SkillState::Disabled { by } => format!("disabled by {}", layer_file(*by)),
            SkillState::Overridden { by } => format!("overridden by {}", layer_file(*by)),
            SkillState::Unresolved { error } => format!("unresolved: {}", error.message),
        };
        println!(
            "{}\t{state}\t{} {}\t{}",
            skill.name.as_deref().unwrap_or("?"),
            skill.repo,
            skill.dir,
            layer_file(skill.layer)
        );
    }
    for (layer, name) in &scope.unused_disables {
        warn(&format!(
            "disable {name} in {} matches nothing",
            layer_file(*layer)
        ));
    }
}

pub fn skills(skills: &SnapshotSkills) {
    println!("{} {}", skills.repo, skills.version.version);
    for skill in &skills.skills {
        let mapped = if skills.mapped_dirs.contains(&skill.dir) {
            " (mapped)"
        } else {
            ""
        };
        let name = skill.doc.name.as_deref().unwrap_or("?");
        if skill.doc.is_valid() {
            println!(
                "{name}\t{}{mapped}\t{}",
                skill.dir,
                one_line(skill.doc.description.as_deref().unwrap_or(""))
            );
        } else {
            let violations: Vec<String> =
                skill.doc.violations.iter().map(|v| v.to_string()).collect();
            println!(
                "{name}\t{}{mapped}\tinvalid: {}",
                skill.dir,
                violations.join("; ")
            );
        }
    }
    if skills.skills.is_empty() {
        println!("(no SKILL.md files found)");
    }
    if skills.truncated {
        warn("the scan stopped at its depth or directory limit; some skills may be missing");
    }
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        let cut: String = line.chars().take(77).collect();
        format!("{cut}...")
    } else {
        line
    }
}

fn origin_label(origin: &Origin) -> String {
    match origin {
        Origin::RepositoryLayer => "skill.mod".to_owned(),
        Origin::LocalLayer => "skill.local.mod".to_owned(),
        Origin::UserLayer => "user skill.mod".to_owned(),
        Origin::UnmanagedProject => "unmanaged (project)".to_owned(),
        Origin::UnmanagedUser => "unmanaged (user)".to_owned(),
        Origin::ParentDirectory { .. } => "parent directory".to_owned(),
        Origin::Plugin => "plugin".to_owned(),
        Origin::Other { source } => source.clone(),
    }
}

fn status_label(entry: &ViewEntry, view: &skillmod_core::RepoView) -> String {
    match &entry.status {
        EntryStatus::Active => "active".to_owned(),
        EntryStatus::Shadowed { winner, rule } => {
            let winner = view
                .view
                .entry(*winner)
                .map(|w| origin_label(&w.origin))
                .unwrap_or_default();
            format!("shadowed by {winner}: {}", rule.describe())
        }
        EntryStatus::Duplicate {
            resolution,
            same_target,
            ..
        } => {
            let how = match resolution {
                DuplicateResolution::LoadsAll => "loaded more than once",
                DuplicateResolution::VariesBySurface => "behaviour varies by surface",
                DuplicateResolution::Unknown => "behaviour unknown",
            };
            if *same_target {
                format!("duplicate (same skill, {how})")
            } else {
                format!("duplicate ({how})")
            }
        }
        EntryStatus::BrokenLink { target } => format!("broken link -> {}", target.display()),
        EntryStatus::Invalid { violations } => format!(
            "invalid: {}",
            violations
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

pub fn view(workspace: &Workspace, outcome: &ViewOutcome) {
    for (index, repo_view) in outcome.views.iter().enumerate() {
        let view = &repo_view.view;
        if index > 0 {
            println!();
        }
        match &view.repo_root {
            Some(root) => println!("{} in {}", view.agent_name, root.display()),
            None => println!("{} (outside any repository)", view.agent_name),
        }
        if view.entries.is_empty() {
            println!("  no skills");
        }
        for entry in &view.entries {
            let loaded = match entry.loaded {
                Loaded::Yes => "",
                Loaded::No => " [not loaded]",
                Loaded::Maybe => " [may load]",
            };
            let mut source = show(workspace, &entry.location.path);
            if let Some(link) = &entry.location.link {
                match (&link.repo, &link.version, &link.dir) {
                    (Some(repo), Some(version), Some(dir)) => {
                        source.push_str(&format!(" -> {repo}@{version} {dir}"))
                    }
                    (Some(repo), None, Some(dir)) => {
                        source.push_str(&format!(" -> {repo} {dir} (local replacement)"))
                    }
                    _ => source.push_str(&format!(" -> {}", link.target.display())),
                }
            }
            println!(
                "  {:<24} {:<20} ~{:>4} tokens  {}{loaded}",
                entry.name,
                origin_label(&entry.origin),
                entry.context_cost.tokens,
                status_label(entry, repo_view)
            );
            println!("  {:<24} {source}", "");
        }
        let totals = &view.totals;
        let mut summary = format!(
            "  {} active; startup cost ~{} tokens",
            totals.active, totals.startup_cost.tokens
        );
        if totals.startup_cost_upper != totals.startup_cost {
            summary.push_str(&format!(" (up to ~{})", totals.startup_cost_upper.tokens));
        }
        summary.push_str(" (estimate)");
        for (count, label) in [
            (totals.shadowed, "shadowed"),
            (totals.duplicates, "duplicate"),
            (totals.broken, "broken"),
            (totals.invalid, "invalid"),
        ] {
            if count > 0 {
                summary.push_str(&format!(", {count} {label}"));
            }
        }
        println!("{summary}");
        for pending in &view.pending {
            println!(
                "  pending: {} is not linked yet (run `skillmod sync`)",
                pending.skill.name
            );
        }
        for source in &view.unknown_sources {
            println!("  also may load (not inspectable): {}", source.description);
        }
        for caveat in &view.caveats {
            println!("  caveat: {}", caveat.message);
        }
    }
    for clash in &outcome.clashes {
        let resolutions: Vec<String> = clash
            .resolutions
            .iter()
            .map(|(agent, outcome)| {
                let how = match outcome {
                    ClashOutcome::UserWins => "user skill wins",
                    ClashOutcome::RepositoryWins => "repository skill wins",
                    ClashOutcome::BothLoaded => "loads both",
                    ClashOutcome::VariesBySurface => "varies by surface",
                    ClashOutcome::Unknown => "unknown",
                };
                format!("{agent}: {how}")
            })
            .collect();
        println!(
            "clash: {} is in the user layer and {} ({})",
            clash.name,
            layer_file(clash.repository_layer),
            resolutions.join("; ")
        );
    }
}

pub fn diff(diff: &SnapshotDiff) {
    println!("{} {} -> {}", diff.repo, diff.from.version, diff.to.version);
    for skill in &diff.skills {
        let mapped = if skill.mapped { " (mapped)" } else { "" };
        let what = match skill.kind {
            SkillChangeKind::Added => "added".to_owned(),
            SkillChangeKind::Removed => "removed".to_owned(),
            SkillChangeKind::Changed => "changed".to_owned(),
            SkillChangeKind::Renamed => format!(
                "renamed {} -> {}",
                skill.name_before.as_deref().unwrap_or("?"),
                skill.name_after.as_deref().unwrap_or("?")
            ),
            SkillChangeKind::BecameInvalid => "became invalid".to_owned(),
        };
        println!("skill {}{mapped}: {what}", skill.dir);
    }
    for file in &diff.files {
        let mark = match file.kind {
            ChangeKind::Added => "A",
            ChangeKind::Removed => "D",
            ChangeKind::Modified => "M",
            ChangeKind::ModeChanged => "X",
        };
        let note = if file.binary { " (binary)" } else { "" };
        println!("{mark} {}{note}", file.path);
    }
    for file in &diff.files {
        if let Some(patch) = &file.patch {
            print!("{patch}");
            if file.truncated {
                println!("... (truncated)");
            }
        }
    }
    if diff.files.is_empty() {
        println!("no changes");
    }
}

fn link_problem(problem: &LinkProblem) -> String {
    match problem {
        LinkProblem::Missing { path } => format!("missing link {}", path.display()),
        LinkProblem::WrongTarget {
            path,
            expected,
            actual,
        } => format!(
            "{} points to {} instead of {}",
            path.display(),
            actual.display(),
            expected.display()
        ),
        LinkProblem::NotALink { path } => format!("{} is not a link", path.display()),
        LinkProblem::NotOwned { path } => {
            format!("{} is not recorded as managed by skillmod", path.display())
        }
        LinkProblem::StaleOwnership { path } => {
            format!(
                "{} is recorded as managed but no longer wanted",
                path.display()
            )
        }
        LinkProblem::DanglingTarget { path, target } => {
            format!("{} points to missing {}", path.display(), target.display())
        }
    }
}

pub fn verify(report: &VerifyReport) {
    for problem in &report.problems {
        let line = match problem {
            VerifyProblem::Manifest { layer, error } => {
                format!("{}: {}", layer_file(*layer), error.message)
            }
            VerifyProblem::MissingChecksum { repo, layer } => {
                format!("{repo}: no checksum in the {layer} layer's sum file")
            }
            VerifyProblem::NotCached { repo } => {
                format!("{repo}: not downloaded (run `skillmod download`)")
            }
            VerifyProblem::CacheMismatch { repo, error } => format!("{repo}: {}", error.message),
            VerifyProblem::Skill { repo, dir, error } => {
                format!("{repo} {dir}: {}", error.message)
            }
            VerifyProblem::NameCollision { error } => error.message.clone(),
            VerifyProblem::Link { scope, problem } => {
                let scope = match scope {
                    ScopeKind::Repository => "repository",
                    ScopeKind::User => "user",
                };
                format!("{scope} links: {}", link_problem(problem))
            }
            VerifyProblem::Replacement { repo, dir } => {
                format!("{repo}: replacement directory {} is missing", dir.display())
            }
        };
        println!("problem: {line}");
    }
    if report.ok() {
        println!(
            "ok: {} repositories and {} skills verified",
            report.repos_checked, report.skills_checked
        );
    } else {
        println!(
            "{} problems in {} repositories and {} skills",
            report.problems.len(),
            report.repos_checked,
            report.skills_checked
        );
    }
}

pub fn tidy(outcome: &TidyOutcome, layer: Layer) {
    for repo in &outcome.removed_repos {
        println!("removed unused {repo} from {}", layer_file(layer));
    }
    for repo in &outcome.removed_replaces {
        println!("removed the replacement of {repo}");
    }
    if outcome.removed_sums > 0 {
        println!("removed {} stale checksum lines", outcome.removed_sums);
    }
    if outcome.edits.is_empty() {
        println!("{} is tidy", layer_file(layer));
    }
}

pub fn agents(report: &AgentsReport) {
    for row in &report.agents {
        let mark = if row.enabled { "x" } else { " " };
        let detected = if row.detected { "  (detected)" } else { "" };
        println!(
            "[{mark}] {:<8} {}{detected}",
            row.spec.id, row.spec.display_name
        );
    }
    if report.changed {
        println!("saved {}", report.settings_file.display());
    }
    if !report.agents.iter().any(|a| a.enabled) {
        warn("no agents are enabled; enable one with `skillmod agents --enable NAME`");
    }
}

pub fn hooks(report: &HooksReport) {
    for hook in &report.hooks {
        let change = match hook.change {
            HookChange::Created => "created",
            HookChange::Appended => "added skillmod to the existing hook",
            HookChange::Unchanged => "unchanged",
            HookChange::MadeExecutable => "made executable",
            HookChange::BlockRemoved => "removed skillmod, kept the rest",
            HookChange::Deleted => "deleted",
        };
        println!("{}: {change} ({})", hook.name, hook.path.display());
    }
}

pub fn hooks_status(status: &HooksStatus) {
    let state = match status.state {
        HooksState::Installed => "installed",
        HooksState::PartlyInstalled => "partly installed (run `skillmod hooks install` to finish)",
        HooksState::NotInstalled => "not installed",
    };
    println!("hooks: {state} ({})", status.dir.display());
    for hook in &status.hooks {
        let mut notes = Vec::new();
        if !hook.exists {
            notes.push("absent");
        } else if hook.has_block {
            notes.push("runs skillmod sync");
        } else {
            notes.push("no skillmod block");
        }
        if hook.exists && !hook.executable {
            notes.push("not executable");
        }
        if hook.foreign_content {
            notes.push("has other content (kept)");
        }
        println!("{}: {}", hook.name, notes.join(", "));
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn cache_gc(report: &GcReport) {
    for problem in &report.problems {
        warn(problem);
    }
    for candidate in &report.candidates {
        println!(
            "{} {} {} {}",
            if report.deleted {
                "removed"
            } else {
                "unreferenced"
            },
            candidate.repo,
            candidate.version,
            human_bytes(candidate.bytes)
        );
    }
    if report.deleted {
        println!(
            "removed {} unreferenced repository snapshots ({}); kept {}",
            report.candidates.len(),
            human_bytes(report.bytes),
            report.kept
        );
    } else {
        println!(
            "{} unreferenced repository snapshots ({}); kept {}; run `skillmod cache gc --delete` to remove them",
            report.candidates.len(),
            human_bytes(report.bytes),
            report.kept
        );
    }
}

pub fn env(report: &EnvReport) {
    let mark = |overridden: bool| {
        if overridden {
            " (from environment)"
        } else {
            ""
        }
    };
    println!("SKILLMOD_VERSION={}", report.version);
    println!(
        "SKILLMODCACHE={}{}",
        report.dirs.cache.display(),
        mark(report.overrides.cache)
    );
    println!(
        "SKILLMODCONFIG={}{}",
        report.dirs.config.display(),
        mark(report.overrides.config)
    );
    println!(
        "SKILLMODSTATE={}{}",
        report.dirs.state.display(),
        mark(report.overrides.state)
    );
    println!("HOME={}", report.dirs.home.display());
    println!("snapshot cache={}", report.snapshot_cache.display());
    println!("vcs cache={}", report.vcs_cache.display());
    println!("user manifest={}", report.user_manifest.display());
    println!("user checksums={}", report.user_sum.display());
    println!("settings={}", report.settings_file.display());
    match &report.git_version {
        Ok(version) => println!("git={} ({version})", report.git_program.display()),
        Err(error) => println!(
            "git={} (unavailable: {error})",
            report.git_program.display()
        ),
    }
    let agents: Vec<String> = report
        .enabled_agents
        .iter()
        .map(|a| a.to_string())
        .collect();
    println!(
        "agents={}",
        if agents.is_empty() {
            "(none)".to_owned()
        } else {
            agents.join(",")
        }
    );
    println!("agent table version={}", report.agent_table_version);
}
