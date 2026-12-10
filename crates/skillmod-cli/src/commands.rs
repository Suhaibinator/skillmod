//! Command dispatch: translate parsed arguments into core requests.
//!
//! Each `cmd_*` function builds a request, runs it on the current thread
//! with a [`Task`] whose token is cancelled on Ctrl-C, and renders the
//! outcome with [`crate::output`].

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};
use skillmod_core::ops::diff::DiffRequest;
use skillmod_core::ops::disable::DisableRequest;
use skillmod_core::ops::get::GetRequest;
use skillmod_core::ops::hooks::HooksAction;
use skillmod_core::ops::list::ListRequest;
use skillmod_core::ops::map::{MapRequest, UnmapRequest};
use skillmod_core::ops::replace::{ReplaceRequest, UnreplaceRequest};
use skillmod_core::ops::skills::SkillsRequest;
use skillmod_core::ops::sync::SyncRequest;
use skillmod_core::ops::tidy::TidyRequest;
use skillmod_core::ops::update::UpdateRequest;
use skillmod_core::ops::verify::VerifyRequest;
use skillmod_core::ops::view::ViewRequest;
use skillmod_core::project::{AgentId, SkillName};
use skillmod_core::skillmod::{AgentsRequest, GcRequest, InitRequest};
use skillmod_core::store::manifest::SkillDir;
use skillmod_core::store::version::split_repo_query;
use skillmod_core::store::{GitUrl, Layer, RepoPath};
use skillmod_core::{Preconditions, Skillmod, Task};

use crate::cli::{CacheCommand, Cli, Command, FetchFlags, HooksCommand, LayerFlags};
use crate::output;

/// Exit code for a command that ran but found problems (e.g. `verify`,
/// partial `sync`).
pub const EXIT_PROBLEMS: u8 = 1;
/// Exit code for usage errors detected after clap parsing.
pub const EXIT_USAGE: u8 = 2;

/// Environment variable naming the desktop app binary (overrides the
/// search in [`find_app_binary`]).
pub const ENV_APP: &str = "SKILLMOD_APP";

/// A usage error detected after clap parsing (exit code 2).
#[derive(Debug)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

fn usage(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(UsageError(message.into()))
}

/// Runs one command.
pub fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Init { module_path } => cmd_init(module_path),
        Command::Get {
            target,
            git,
            skills,
            dirs,
            layer,
        } => cmd_get(&target, git, skills, dirs, layer),
        Command::Map {
            args,
            remove,
            layer,
        } => cmd_map(args, remove, layer),
        Command::Disable { name, local } => cmd_disable(&name, local),
        Command::Sync {
            fetch,
            agents,
            json,
        } => cmd_sync(fetch, agents, json),
        Command::Download { fetch } => cmd_download(fetch),
        Command::Update { repos, dry_run } => cmd_update(repos, dry_run),
        Command::Replace {
            args,
            remove,
            layer,
        } => cmd_replace(args, remove, layer),
        Command::List {
            repos,
            json,
            repo_only,
            offline,
        } => cmd_list(repos, json, repo_only, offline),
        Command::Skills { target, json } => cmd_skills(&target, json),
        Command::View { agent, json } => cmd_view(agent, json),
        Command::Diff {
            targets,
            git,
            offline,
            content,
        } => cmd_diff(targets, git, offline, content),
        Command::Verify { agents } => cmd_verify(agents),
        Command::Tidy { layer } => cmd_tidy(layer),
        Command::Agents { enable, disable } => cmd_agents(enable, disable),
        Command::Hooks { action } => cmd_hooks(action),
        Command::Cache {
            action: CacheCommand::Gc { delete },
        } => cmd_cache_gc(delete),
        Command::Env { json } => cmd_env(json),
        Command::App { path } => cmd_app(path),
    }
}

/// Maps `--local` / `--user` to a layer.
pub fn layer_of(flags: LayerFlags) -> Layer {
    if flags.local {
        Layer::Local
    } else if flags.user {
        Layer::User
    } else {
        Layer::Repository
    }
}

/// A task cancelled on Ctrl-C.
fn interruptible_task() -> Task {
    let task = Task::new();
    crate::interrupt::install(task.cancel_token());
    task
}

fn skillmod() -> Result<Skillmod> {
    Ok(Skillmod::from_env()?)
}

fn cwd() -> Result<PathBuf> {
    std::env::current_dir().context("cannot determine the current directory")
}

/// Opens the workspace for the current directory.
fn current_workspace(skillmod: &Skillmod) -> Result<skillmod_core::Workspace> {
    Ok(skillmod.open(&cwd()?)?)
}

fn ok() -> Result<ExitCode> {
    Ok(ExitCode::SUCCESS)
}

fn problems() -> Result<ExitCode> {
    Ok(ExitCode::from(EXIT_PROBLEMS))
}

fn parse_repo(value: &str) -> Result<RepoPath> {
    Ok(RepoPath::new(value)?)
}

fn parse_agents(values: &[String]) -> Vec<AgentId> {
    values.iter().map(AgentId::new).collect()
}

/// Parses a `--git` value. A relative path to an existing directory is
/// made absolute (sources must be absolute); everything else is checked
/// by core's URL rules.
fn parse_git(value: &str) -> Result<GitUrl> {
    match GitUrl::parse(value) {
        Ok(url) => Ok(url),
        Err(error) => {
            let path = Path::new(value);
            if !path.is_absolute() && path.is_dir() {
                let absolute =
                    dunce::canonicalize(path).with_context(|| format!("cannot resolve {value}"))?;
                Ok(GitUrl::parse(&absolute.to_string_lossy())?)
            } else {
                Err(error.into())
            }
        }
    }
}

fn parse_skill_name(value: &str) -> Result<SkillName> {
    SkillName::new(value).map_err(|violations| {
        anyhow!(
            "invalid skill name {value:?}: {}",
            violations
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })
}

/// Parses `["<repo>", "=>", "local", "<dir>"]` (or the `=>` and `local`
/// tokens joined, as some shells pass them) into repository and directory.
pub fn parse_replace_args(args: &[String]) -> Result<(String, PathBuf)> {
    let shape = "expected: replace <repo> => local <dir>";
    let (repo, rest) = args.split_first().ok_or_else(|| usage(shape))?;
    let dir = match rest {
        [arrow, local, dir] if arrow == "=>" && local == "local" => dir,
        [joined, dir] if joined.split_whitespace().collect::<Vec<_>>() == ["=>", "local"] => dir,
        [joined, dir] if joined == "=>local" => dir,
        _ => return Err(usage(shape)),
    };
    if dir.is_empty() {
        return Err(usage(shape));
    }
    Ok((repo.clone(), PathBuf::from(dir)))
}

/// Locates the desktop app: `$SKILLMOD_APP`, then `skillmod-app` next to
/// this executable, then on `PATH` (and, on macOS, the `Skillmod.app`
/// bundle).
pub fn find_app_binary() -> Option<PathBuf> {
    if let Some(app) = std::env::var_os(ENV_APP).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(app));
    }
    let name = format!("skillmod-app{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(&name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if cfg!(target_os = "macos") {
        let mut bundles = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            bundles.push(PathBuf::from(home).join("Applications"));
        }
        for dir in bundles {
            let candidate = dir.join("Skillmod.app/Contents/MacOS/skillmod-app");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn cmd_init(module_path: Option<String>) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let module = module_path.as_deref().map(parse_repo).transpose()?;
    let outcome = skillmod.init(&cwd()?, InitRequest { module }, &interruptible_task())?;
    output::init(&outcome);
    ok()
}

fn cmd_get(
    target: &str,
    git: Option<String>,
    skills: Vec<String>,
    dirs: Vec<String>,
    layer: LayerFlags,
) -> Result<ExitCode> {
    let (repo, query) = split_repo_query(target)?;
    let git = git.as_deref().map(parse_git).transpose()?;
    let skills = skills
        .iter()
        .map(|s| parse_skill_name(s))
        .collect::<Result<Vec<_>>>()?;
    let dirs = dirs
        .iter()
        .map(|d| SkillDir::new(d).map_err(anyhow::Error::from))
        .collect::<Result<Vec<_>>>()?;
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let layer = layer_of(layer);
    let outcome = workspace.get(
        GetRequest {
            repo: repo.clone(),
            query,
            git,
            skills,
            dirs,
            layer,
            offline: false,
            expect: Preconditions::none(),
        },
        &interruptible_task(),
    )?;
    output::get(&repo, &outcome, layer);
    ok()
}

fn cmd_map(args: Vec<String>, remove: bool, layer: LayerFlags) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let layer = layer_of(layer);
    let task = interruptible_task();
    if remove {
        let [name] = args.as_slice() else {
            return Err(usage("expected: map --remove <name>"));
        };
        let outcome = workspace.unmap(
            UnmapRequest {
                name: name.clone(),
                layer,
                offline: false,
                expect: Preconditions::none(),
            },
            &task,
        )?;
        output::unmapped(&outcome);
    } else {
        let [repo, dir] = args.as_slice() else {
            return Err(usage("expected: map <repo> <dir> (or map --remove <name>)"));
        };
        let outcome = workspace.map(
            MapRequest {
                repo: parse_repo(repo)?,
                dir: SkillDir::new(dir)?,
                layer,
                offline: false,
                expect: Preconditions::none(),
            },
            &task,
        )?;
        output::mapped(&outcome);
    }
    ok()
}

fn cmd_disable(name: &str, local: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let layer = if local {
        Layer::Local
    } else {
        Layer::Repository
    };
    let outcome = workspace.disable(
        DisableRequest {
            name: name.to_owned(),
            layer,
            expect: Preconditions::none(),
        },
        &interruptible_task(),
    )?;
    output::disabled(name, layer, &outcome);
    ok()
}

fn sync_request(fetch: FetchFlags, agents: &[String]) -> SyncRequest {
    SyncRequest {
        repo_only: fetch.repo_only,
        frozen: fetch.frozen,
        offline: fetch.offline,
        agents: (!agents.is_empty()).then(|| parse_agents(agents)),
        skip_user: false,
        frozen_committed: false,
        // One unreachable or broken source doesn't stop the others; each
        // failure is reported and the exit status is 1.
        isolate_sources: true,
    }
}

fn cmd_sync(fetch: FetchFlags, agents: Vec<String>, json: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let outcome = workspace.sync(sync_request(fetch, &agents), &interruptible_task())?;
    if json {
        output::print_json(&outcome)?;
    } else {
        output::sync(&workspace, &outcome, true);
    }
    if outcome.is_success() {
        ok()
    } else {
        problems()
    }
}

fn cmd_download(fetch: FetchFlags) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let outcome = workspace.download(sync_request(fetch, &[]), &interruptible_task())?;
    output::sync(&workspace, &outcome, false);
    if outcome.is_success() {
        ok()
    } else {
        problems()
    }
}

fn cmd_update(repos: Vec<String>, dry_run: bool) -> Result<ExitCode> {
    let repos = repos
        .iter()
        .map(|r| parse_repo(r))
        .collect::<Result<Vec<_>>>()?;
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let outcome = workspace.update(
        UpdateRequest {
            repos,
            layers: Vec::new(),
            dry_run,
            offline: false,
            expect: Preconditions::none(),
        },
        &interruptible_task(),
    )?;
    output::update(&outcome, dry_run);
    if outcome.failed.is_empty() {
        ok()
    } else {
        problems()
    }
}

fn cmd_replace(args: Vec<String>, remove: bool, layer: LayerFlags) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let layer = layer_of(layer);
    let task = interruptible_task();
    if remove {
        let [repo] = args.as_slice() else {
            return Err(usage("expected: replace --remove <repo>"));
        };
        let repo = parse_repo(repo)?;
        let outcome = workspace.unreplace(
            UnreplaceRequest {
                repo: repo.clone(),
                layer,
                expect: Preconditions::none(),
            },
            &task,
        )?;
        output::unreplaced(&repo, layer, &outcome);
    } else {
        let (repo, dir) = parse_replace_args(&args)?;
        let repo = parse_repo(&repo)?;
        let dir = workspace.replacement_dir_for(layer, &dir, &cwd()?);
        let outcome = workspace.replace(
            ReplaceRequest {
                repo: repo.clone(),
                dir,
                layer,
                expect: Preconditions::none(),
            },
            &task,
        )?;
        output::replaced(&repo, layer, &outcome);
    }
    ok()
}

fn cmd_list(repos: bool, json: bool, repo_only: bool, offline: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let listing = workspace.list(
        ListRequest {
            repos_only: repos,
            repo_only,
            offline,
        },
        &interruptible_task(),
    )?;
    if json {
        output::print_json(&listing)?;
    } else {
        output::list(&listing, repos);
    }
    ok()
}

fn cmd_skills(target: &str, json: bool) -> Result<ExitCode> {
    let (repo, query) = split_repo_query(target)?;
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let skills = workspace.skills(
        SkillsRequest {
            repo,
            query,
            git: None,
            offline: false,
        },
        &interruptible_task(),
    )?;
    if json {
        output::print_json(&skills)?;
    } else {
        output::skills(&skills);
    }
    ok()
}

fn cmd_view(agent: Option<String>, json: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let view = workspace.view(
        ViewRequest {
            agents: agent.into_iter().map(AgentId::new).collect(),
            start_dir: Some(cwd()?),
        },
        &interruptible_task(),
    )?;
    if json {
        output::print_json(&view)?;
    } else {
        output::view(&workspace, &view);
    }
    ok()
}

fn cmd_diff(
    targets: Vec<String>,
    git: Option<String>,
    offline: bool,
    content: bool,
) -> Result<ExitCode> {
    let (repo, from, to) = match targets.as_slice() {
        [to] => {
            let (repo, to) = split_repo_query(to)?;
            (repo, None, to)
        }
        [from, to] => {
            let (repo, from) = split_repo_query(from)?;
            let (repo_to, to) = split_repo_query(to)?;
            if repo != repo_to {
                return Err(usage(format!(
                    "both versions must be of the same repository ({repo} vs {repo_to})"
                )));
            }
            (repo, Some(from), to)
        }
        _ => {
            return Err(usage(
                "expected: diff <repo>@<to> | <repo>@<from> <repo>@<to>",
            ));
        }
    };
    let git = git.as_deref().map(parse_git).transpose()?;
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let diff = workspace.diff(
        DiffRequest {
            repo,
            from,
            to,
            git,
            from_git: None,
            offline,
            content,
        },
        &interruptible_task(),
    )?;
    output::diff(&diff);
    ok()
}

fn cmd_verify(agents: Vec<String>) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let report = workspace.verify(
        VerifyRequest {
            agents: (!agents.is_empty()).then(|| parse_agents(&agents)),
        },
        &interruptible_task(),
    )?;
    output::verify(&report);
    if report.ok() { ok() } else { problems() }
}

fn cmd_tidy(layer: LayerFlags) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    let layer = layer_of(layer);
    let outcome = workspace.tidy(
        TidyRequest {
            layer,
            expect: Preconditions::none(),
        },
        &interruptible_task(),
    )?;
    output::tidy(&outcome, layer);
    ok()
}

fn cmd_agents(enable: Vec<String>, disable: Vec<String>) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let report = skillmod.agents(AgentsRequest {
        enable: parse_agents(&enable),
        disable: parse_agents(&disable),
    })?;
    output::agents(&report);
    ok()
}

fn cmd_hooks(action: HooksCommand) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let workspace = current_workspace(&skillmod)?;
    if workspace.root().is_none() {
        bail!("not inside a repository; hooks are installed per Git work tree");
    }
    let action = match action {
        HooksCommand::Install => HooksAction::Install,
        HooksCommand::Remove => HooksAction::Remove,
        HooksCommand::Status => {
            output::hooks_status(&workspace.hooks_status()?);
            return ok();
        }
    };
    output::hooks(&workspace.hooks(action)?);
    ok()
}

fn cmd_cache_gc(delete: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let report = skillmod.cache_gc(GcRequest { delete }, &interruptible_task())?;
    output::cache_gc(&report);
    ok()
}

fn cmd_env(json: bool) -> Result<ExitCode> {
    let skillmod = skillmod()?;
    let report = skillmod.env();
    if json {
        output::print_json(&report)?;
    } else {
        output::env(&report);
    }
    ok()
}

fn cmd_app(path: Option<PathBuf>) -> Result<ExitCode> {
    let app = find_app_binary().ok_or_else(|| {
        anyhow!(
            "the Skillmod desktop app (skillmod-app) is not installed; build it with `cargo build -p skillmod-app` or set {ENV_APP}"
        )
    })?;
    let mut command = std::process::Command::new(&app);
    if let Some(path) = path {
        let absolute = dunce::canonicalize(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        command.arg(absolute);
    }
    command
        .stdin(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {}", app.display()))?;
    ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn replace_args_accept_both_shapes() {
        let (repo, dir) =
            parse_replace_args(&strings(&["example.com/a", "=>", "local", "../a"])).unwrap();
        assert_eq!(repo, "example.com/a");
        assert_eq!(dir, PathBuf::from("../a"));
        let (_, dir) = parse_replace_args(&strings(&["example.com/a", "=> local", "x"])).unwrap();
        assert_eq!(dir, PathBuf::from("x"));
        let (_, dir) = parse_replace_args(&strings(&["example.com/a", "=>local", "y"])).unwrap();
        assert_eq!(dir, PathBuf::from("y"));
        assert!(parse_replace_args(&strings(&["example.com/a", "->", "local", "x"])).is_err());
        assert!(parse_replace_args(&strings(&["example.com/a", "x"])).is_err());
    }

    #[test]
    fn layer_flags() {
        assert_eq!(layer_of(LayerFlags::default()), Layer::Repository);
        assert_eq!(
            layer_of(LayerFlags {
                local: true,
                user: false
            }),
            Layer::Local
        );
        assert_eq!(
            layer_of(LayerFlags {
                local: false,
                user: true
            }),
            Layer::User
        );
    }

    #[test]
    fn split_repo_query_preserves_at_in_exact_tag() {
        // Ported from cmd/skillmod: TestSplitRepoQueryPreservesAtInExactTag.
        let (repo, query) = split_repo_query("example.com/acme/tools@release@2026").unwrap();
        assert_eq!(repo.as_str(), "example.com/acme/tools");
        assert_eq!(query.to_string(), "release@2026");
    }
}
