//! Preview as a teammate (spec §5.4.1, F23; P1).
//!
//! Shows what a teammate's agent would see after cloning the repository and
//! syncing: the committed layer only (`skill.mod` as on disk now, decision
//! 27) plus skill folders committed to Git, from core's
//! `Workspace::teammate_preview`. Your *Only me here* and *Me everywhere*
//! skills, untracked folders, and your user-level folders are left out, and
//! a team source with no checksum in `skill.sum` shows *Waiting for your
//! OK*, as a teammate's automatic sync would leave it.
//!
//! The preview is read-only. It never writes in the repository or changes
//! links; it may download a committed version that isn't in the download
//! cache yet (frozen: checked against `skill.sum`, which is never written).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext, Context};
use skillmod_core::ops::preview::{TeammatePreview, TeammatePreviewRequest};
use skillmod_core::ops::sync::SyncRequest;
use skillmod_core::project::AgentSpec;
use skillmod_core::project::view::{PendingSkill, TeammateView};
use skillmod_core::store::Layer;
use skillmod_core::{CancelToken, RepoView, Task};

use crate::a11y::{self, AnnounceKind};
use crate::app::{Root, SkillmodApp, Ws};
use crate::format;
use crate::model::{
    EmptyState, Filter, GroupKind, ManifestFacts, RowRef, RowStatus, ScopeFilter, SkillsInput,
    SkillsScreen, SyncFacts, Tone, WsKind, skills_screen,
};
use crate::prefs::Tab;

/// Loading state shows after this long (§5.4.1 "Loading (> 300 ms)").
pub const LOADING_DELAY: Duration = Duration::from_millis(300);

/// Why the preview can't start (the menu item's tooltip, §5.4.1).
pub const NOT_IN_ME_EVERYWHERE: &str =
    "Teammates don't get your Me everywhere skills, so there's nothing to preview.";

/// The menu item's tooltip when `skill.mod` can't be read.
pub const FIX_SKILL_MOD: &str = "Fix skill.mod first";

/// A computed preview.
#[derive(Clone, Debug)]
pub struct PreviewData {
    /// Core's result.
    pub preview: TeammatePreview,
    /// One view per agent, wrapped with no actions (the preview is
    /// read-only).
    pub views: Vec<RepoView>,
}

impl PreviewData {
    fn new(preview: TeammatePreview) -> Self {
        let views = preview
            .views
            .iter()
            .map(|v| RepoView {
                view: v.view.clone(),
                actions: Vec::new(),
            })
            .collect();
        PreviewData { preview, views }
    }

    /// The teammate view for an agent.
    pub fn teammate(&self, agent: &str) -> Option<&TeammateView> {
        self.preview
            .views
            .iter()
            .find(|v| v.view.agent.as_str() == agent)
    }

    /// Committed skills not in the download cache, over all agents.
    pub fn not_downloaded(&self) -> usize {
        self.preview
            .views
            .iter()
            .map(|v| v.not_downloaded.len())
            .max()
            .unwrap_or(0)
    }
}

/// Where the preview is.
#[derive(Clone, Debug)]
pub enum PreviewLoad {
    /// Working it out.
    Loading,
    /// Ready.
    Ready(Arc<PreviewData>),
    /// Failed (reason).
    Failed(String),
}

/// A running preview, per workspace.
#[derive(Clone, Debug)]
pub struct PreviewState {
    /// Scope before the preview (restored on stop).
    pub prev_scope: ScopeFilter,
    /// Selection before the preview (restored if it still exists).
    pub prev_selected: Option<String>,
    /// State.
    pub load: PreviewLoad,
    /// `{source} {version}` being downloaded to check it.
    pub downloading: Option<String>,
    /// When it started (executor clock).
    pub started: Instant,
    /// Generation (stale results are dropped).
    pub generation: u64,
    /// Cancels the running core call.
    pub cancel: Option<CancelToken>,
    /// Committed versions that couldn't be downloaded: source → core's
    /// error (§9.6 short form on its rows and in the summary).
    pub download_errors: BTreeMap<String, skillmod_core::ErrorReport>,
}

impl PreviewState {
    /// The computed preview, if ready.
    pub fn data(&self) -> Option<&Arc<PreviewData>> {
        match &self.load {
            PreviewLoad::Ready(d) => Some(d),
            _ => None,
        }
    }
}

/// Inputs to [`preview_screen`].
pub struct PreviewInput<'a> {
    /// The repository.
    pub ws: &'a WsKind,
    /// Home (for `~/`).
    pub home: &'a Path,
    /// The agent.
    pub agent: &'static AgentSpec,
    /// Enabled agents.
    pub enabled: &'a [&'static AgentSpec],
    /// Core's teammate view for the agent.
    pub view: &'a TeammateView,
    /// Manifest facts (only the committed layer's are used).
    pub manifests: &'a ManifestFacts,
    /// Team sources missing from `skill.sum`.
    pub untrusted: &'a [String],
    /// Offline.
    pub offline: bool,
    /// Sources whose download failed: source → §9.6 short form.
    pub download_errors: &'a BTreeMap<String, String>,
    /// Toolbar state.
    pub filter: &'a Filter,
}

/// Only the committed layer's facts (a teammate has no `skill.local.mod`).
pub fn team_only(m: &ManifestFacts) -> ManifestFacts {
    let mut t = m.clone();
    t.repos.retain(|(l, _), _| *l == Layer::Repository);
    t.maps.retain(|(l, _, _)| *l == Layer::Repository);
    t.disables.retain(|(l, _)| *l == Layer::Repository);
    t.replaces.retain(|_, (l, _)| *l == Layer::Repository);
    t.errors.retain(|(l, _, _)| *l == Layer::Repository);
    t
}

/// The Skills tab as a teammate would see it (pure; unit-tested).
pub fn preview_screen(input: &PreviewInput<'_>) -> SkillsScreen {
    let mut ev = input.view.view.clone();
    ev.pending.clear();
    // Committed skills not downloaded here: listed so they aren't missed.
    for s in &input.view.not_downloaded {
        ev.pending.push(PendingSkill {
            skill: s.clone(),
            expected_at: s.target.clone(),
        });
    }
    let view = RepoView {
        view: ev,
        actions: Vec::new(),
    };
    let team = team_only(input.manifests);
    let sync = SyncFacts {
        untrusted: input.untrusted.to_vec(),
        offline: input.offline,
        ..SyncFacts::default()
    };
    let mut screen = skills_screen(&SkillsInput {
        ws: input.ws,
        home: input.home,
        agent: input.agent,
        enabled: input.enabled,
        view: &view,
        listing: None,
        manifests: &team,
        sync: &sync,
        filter: input.filter,
    });
    let agent = input.agent.display_name;
    let repo = match input.ws {
        WsKind::Repo { name, .. } => name.clone(),
        WsKind::User => String::new(),
    };

    // Not downloaded and not waiting for an OK: the name isn't known without
    // SKILL.md, so the row shows the folder.
    let waiting =
        |s: &&skillmod_core::project::view::ManagedSkill| !input.untrusted.contains(&s.source.repo);
    let cant_check = input
        .view
        .not_downloaded
        .iter()
        .filter(waiting)
        .filter(|s| !input.download_errors.contains_key(&s.source.repo))
        .count();
    // Failed downloads, per source: (skills, short reason).
    let mut failed: BTreeMap<&str, (usize, &str)> = BTreeMap::new();
    for s in input.view.not_downloaded.iter().filter(waiting) {
        if let Some(reason) = input.download_errors.get(&s.source.repo) {
            failed.entry(&s.source.repo).or_insert((0, reason)).0 += 1;
        }
    }
    for g in &mut screen.groups {
        for r in &mut g.rows {
            let RowRef::Pending(p) = &r.refers else {
                continue;
            };
            if r.status == RowStatus::WaitingForOk {
                continue;
            }
            r.name = p.skill.source.dir.clone();
            r.status = RowStatus::WaitingForSync;
            r.right_tone = Tone::Muted;
            r.right = match input.download_errors.get(&p.skill.source.repo) {
                // §9.6 short form: why it couldn't be checked.
                Some(reason) => {
                    r.right_tone = Tone::Danger;
                    reason.clone()
                }
                None if input.offline => "Can't check offline · not downloaded yet".to_owned(),
                None => "Not downloaded yet".to_owned(),
            };
            r.attention = None;
            // The accessible status says what the row shows.
            let status = r.right.trim_end_matches('.').to_lowercase();
            r.a11y = a11y::skill_row(
                &r.name,
                &status,
                g.kind.label(),
                Some(&format::short_source(&p.skill.source.repo)),
            );
        }
        if g.kind == GroupKind::CantInspect {
            g.secondary = "Depends on each teammate's setup".to_owned();
        }
    }

    // Summary (§5.4.1).
    let n = screen.loaded;
    screen.summary.first = if n == 0 {
        format!("A teammate's {agent} would load no skills in {repo}.")
    } else {
        format!(
            "A teammate's {agent} would load {} in {repo}.",
            format::plural(n, "skill", "skills")
        )
    };
    screen.summary.should_load_tooltip = None;
    screen.summary.second = screen
        .summary
        .second
        .replacen("They add about", "They'd add about", 1);
    if cant_check > 0 && input.offline {
        let extra = format!(
            "{} can't be checked until you're online.",
            format::plural(cant_check, "skill", "skills")
        );
        screen.summary.second = if screen.summary.second.is_empty() {
            extra
        } else {
            format!("{} {extra}", screen.summary.second)
        };
    }
    for (repo, (k, reason)) in &failed {
        let extra = format!(
            "{} from {} can't be checked: {}",
            format::plural(*k, "skill", "skills"),
            format::short_source(repo),
            reason
        );
        screen.summary.second = if screen.summary.second.is_empty() {
            extra
        } else {
            format!("{} {extra}", screen.summary.second)
        };
    }
    screen.summary.pending = None;
    screen.pending_changes = 0;

    // Empty states.
    let found = screen
        .groups
        .iter()
        .any(|g| g.kind == GroupKind::Found && (g.loaded + g.not_loaded) > 0);
    if !team.has_team_file {
        if found {
            for g in &mut screen.groups {
                if g.kind == GroupKind::Team && g.rows.is_empty() {
                    g.empty_body = Some(
                        "No team skills in skill.mod. Teammates still get the skills committed in these folders."
                            .to_owned(),
                    );
                }
            }
        } else {
            screen.empty = Some(EmptyState {
                title: "A teammate gets no skills here".to_owned(),
                body: format!(
                    "There's no skill.mod in {repo}, and no skills are committed in {agent}'s folders."
                ),
            });
        }
    }
    screen
}

impl SkillmodApp {
    /// Why the preview can't start in a workspace, if it can't.
    pub fn preview_unavailable(&self, ws: &Ws) -> Option<&'static str> {
        if ws.root.is_none() {
            return Some(NOT_IN_ME_EVERYWHERE);
        }
        let bad_team_file = ws.data.as_ref().is_some_and(|d| {
            d.manifests
                .errors
                .iter()
                .any(|(l, _, _)| *l == Layer::Repository)
        });
        bad_team_file.then_some(FIX_SKILL_MOD)
    }

    /// `⌥⌘P` and View ▸ Preview as a Teammate can do something now: stop
    /// the preview, or start one on a repository's Skills tab.
    pub fn preview_toggle_available(&self) -> bool {
        self.current().is_some_and(|ws| {
            ws.preview.is_some()
                || (ws.tab == crate::prefs::Tab::Skills && self.preview_unavailable(ws).is_none())
        })
    }

    /// The selected workspace is previewing.
    pub fn previewing(&self) -> bool {
        self.current().is_some_and(|w| w.preview.is_some())
    }

    /// `⌥⌘P`, the View menu, the palette: starts or stops the preview.
    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.previewing() {
            self.stop_preview(cx);
        } else {
            self.start_preview(cx);
        }
    }

    /// Starts the preview in the selected workspace (Skills tab).
    pub fn start_preview(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        let Some(ws) = self.ws(&root) else { return };
        if ws.preview.is_some() || self.preview_unavailable(ws).is_some() {
            return;
        }
        let agent = self.agent_for(ws).display_name;
        let now = cx.background_executor().now();
        let generation = {
            let ws = self.ws_mut(&root).expect("workspace");
            ws.preview_gen += 1;
            let state = PreviewState {
                prev_scope: ws.filter.scope,
                prev_selected: ws.selected.clone(),
                load: PreviewLoad::Loading,
                downloading: None,
                download_errors: BTreeMap::new(),
                started: now,
                generation: ws.preview_gen,
                cancel: None,
            };
            let g = state.generation;
            ws.preview = Some(state);
            ws.tab = Tab::Skills;
            ws.filter.scope = ScopeFilter::All;
            g
        };
        self.say(
            AnnounceKind::Preview,
            a11y::preview_started(agent),
            false,
            cx,
        );
        self.compute_preview(&root, generation, true, cx);
        // Show the loading state once 300 ms have passed.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOADING_DELAY).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
        cx.notify();
    }

    /// Runs core's preview, then (online) downloads committed versions that
    /// aren't cached yet and runs it again.
    fn compute_preview(
        &mut self,
        root: &Root,
        generation: u64,
        download: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let task = Task::new();
        let cancel = task.cancel_token();
        if let Some(p) = self.ws_mut(root).and_then(|w| w.preview.as_mut()) {
            p.cancel = Some(cancel);
        }
        let offline = self.offline;
        let root = root.clone();
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            workspace
                .teammate_preview(TeammatePreviewRequest::default(), &task)
                .map_err(|e| e.report())
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                let failed_reason = result.as_ref().err().map(|e| {
                    let url = e.repo.as_deref().and_then(|r| {
                        app.ws(&root)
                            .and_then(|w| w.data.as_ref())
                            .and_then(|d| d.manifests.url_of(r).map(str::to_owned))
                    });
                    crate::model::short_reason_url(e, url.as_deref())
                });
                let untrusted = app
                    .ws(&root)
                    .and_then(|w| w.data.as_ref())
                    .map(|d| {
                        d.untrusted
                            .iter()
                            .filter(|u| u.owner == Layer::Repository)
                            .map(|u| u.repo.to_string())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let Some(p) = app.ws_mut(&root).and_then(|w| w.preview.as_mut()) else {
                    return;
                };
                if p.generation != generation {
                    return;
                }
                p.cancel = None;
                match result {
                    Ok(preview) => {
                        let data = PreviewData::new(preview);
                        // Versions to download: committed, not cached, with a
                        // checksum in skill.sum (no checksum: not downloaded,
                        // shows Waiting for your OK).
                        let missing: Vec<String> = data
                            .preview
                            .views
                            .iter()
                            .flat_map(|v| v.not_downloaded.iter())
                            .filter(|s| !untrusted.contains(&s.source.repo))
                            .map(|s| {
                                format!(
                                    "{} {}",
                                    format::short_source(&s.source.repo),
                                    s.source
                                        .version
                                        .as_deref()
                                        .map(format::version_str)
                                        .unwrap_or_default()
                                )
                            })
                            .collect();
                        p.load = PreviewLoad::Ready(Arc::new(data));
                        if download && !offline && !missing.is_empty() {
                            p.downloading = missing.first().cloned();
                            app.download_for_preview(&root, generation, cx);
                        } else {
                            p.downloading = None;
                        }
                    }
                    Err(e) if e.kind == skillmod_core::ErrorKind::Cancelled => {}
                    // §9.6 short form, with the source's URL when it names one.
                    Err(_) => p.load = PreviewLoad::Failed(failed_reason.unwrap_or_default()),
                }
                app.reconcile_preview_selection(&root);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Downloads the committed layer's versions (frozen: checked against
    /// `skill.sum`, which is never written; no links change), then
    /// recomputes the preview.
    fn download_for_preview(&mut self, root: &Root, generation: u64, cx: &mut Context<Self>) {
        let Some(workspace) = self.ws(root).and_then(|w| w.workspace.clone()) else {
            return;
        };
        let task = Task::new();
        if let Some(p) = self.ws_mut(root).and_then(|w| w.preview.as_mut()) {
            p.cancel = Some(task.cancel_token());
        }
        let root = root.clone();
        self.spawned += 1;
        let job = cx.background_spawn(async move {
            let outcome = workspace.download(
                SyncRequest {
                    repo_only: true,
                    frozen: true,
                    skip_user: true,
                    isolate_sources: true,
                    ..SyncRequest::default()
                },
                &task,
            );
            // Each source's failure (or the whole download's), so its rows
            // can say why they can't be checked.
            match outcome {
                Ok(o) => Ok(o
                    .failed_repos()
                    .filter_map(|r| match &r.outcome {
                        skillmod_core::ops::sync::RepoOutcome::Offline { failure }
                        | skillmod_core::ops::sync::RepoOutcome::Failed { failure } => {
                            Some((r.repo.to_string(), failure.error.clone()))
                        }
                        _ => None,
                    })
                    .collect::<BTreeMap<_, _>>()),
                Err(e) => Err(e.report()),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |app, cx| {
                let Some(p) = app.ws_mut(&root).and_then(|w| w.preview.as_mut()) else {
                    return;
                };
                if p.generation != generation {
                    return;
                }
                p.downloading = None;
                p.download_errors = match result {
                    Ok(errors) => errors,
                    Err(e) if e.kind == skillmod_core::ErrorKind::Cancelled => BTreeMap::new(),
                    // The whole download failed: every missing source.
                    Err(e) => p
                        .data()
                        .map(|d| {
                            d.preview
                                .views
                                .iter()
                                .flat_map(|v| v.not_downloaded.iter())
                                .map(|s| (s.source.repo.clone(), e.clone()))
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                app.compute_preview(&root, generation, false, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `Cancel` while loading or downloading: stops the preview.
    pub fn cancel_preview(&mut self, cx: &mut Context<Self>) {
        self.stop_preview(cx);
    }

    /// `Try Again` after a preview error.
    pub fn retry_preview(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        let Some(ws) = self.ws_mut(&root) else { return };
        let Some(p) = ws.preview.as_mut() else { return };
        ws.preview_gen += 1;
        p.generation = ws.preview_gen;
        p.load = PreviewLoad::Loading;
        let g = p.generation;
        self.compute_preview(&root, g, true, cx);
        cx.notify();
    }

    /// Stops the preview in the selected workspace: the previous scope comes
    /// back, and the previous selection if it still exists.
    pub fn stop_preview(&mut self, cx: &mut Context<Self>) {
        let root = self.selected.clone();
        self.stop_preview_in(&root, cx);
    }

    /// Stops the preview in a workspace.
    pub fn stop_preview_in(&mut self, root: &Root, cx: &mut Context<Self>) {
        let Some(ws) = self.ws_mut(root) else { return };
        let Some(p) = ws.preview.take() else { return };
        if let Some(c) = &p.cancel {
            c.cancel();
        }
        ws.preview_gen += 1;
        ws.filter.scope = p.prev_scope;
        ws.selected = p.prev_selected.clone();
        let exists = {
            let ws = self.ws(root).expect("workspace");
            let agent = self.agent_for(ws);
            p.prev_selected
                .as_ref()
                .is_some_and(|k| self.all_rows(ws, agent).iter().any(|r| &r.key == k))
        };
        if !exists && let Some(ws) = self.ws_mut(root) {
            ws.selected = None;
        }
        self.say(AnnounceKind::Preview, a11y::PREVIEW_STOPPED, false, cx);
        cx.notify();
    }

    /// Keeps the selection pointing at a preview row (or clears it).
    fn reconcile_preview_selection(&mut self, root: &Root) {
        let keep = {
            let Some(ws) = self.ws(root) else { return };
            let agent = self.agent_for(ws);
            ws.selected
                .as_ref()
                .is_none_or(|k| self.all_rows(ws, agent).iter().any(|r| &r.key == k))
        };
        if !keep && let Some(ws) = self.ws_mut(root) {
            ws.selected = None;
        }
    }

    /// The preview screen for an agent, if the preview is ready.
    pub fn preview_screen_for(
        &self,
        ws: &Ws,
        agent: &'static AgentSpec,
        filter: &Filter,
    ) -> Option<SkillsScreen> {
        let p = ws.preview.as_ref()?;
        let data = p.data()?;
        let view = data.teammate(agent.id)?;
        let ws_data = ws.data.as_ref()?;
        let untrusted: Vec<String> = ws_data
            .untrusted
            .iter()
            .filter(|u| u.owner == Layer::Repository)
            .map(|u| u.repo.to_string())
            .collect();
        let kind = ws.kind();
        let download_errors: BTreeMap<String, String> = p
            .download_errors
            .iter()
            .map(|(repo, e)| {
                (
                    repo.clone(),
                    crate::model::short_reason_url(e, ws_data.manifests.url_of(repo)),
                )
            })
            .collect();
        Some(preview_screen(&PreviewInput {
            ws: &kind,
            home: &self.home,
            agent,
            enabled: &self.enabled,
            view,
            manifests: &ws_data.manifests,
            untrusted: &untrusted,
            offline: self.offline,
            download_errors: &download_errors,
            filter,
        }))
    }

    /// The preview has been loading for more than 300 ms.
    pub fn preview_loading_shown(&self, ws: &Ws, now: Instant) -> bool {
        ws.preview.as_ref().is_some_and(|p| {
            matches!(p.load, PreviewLoad::Loading)
                && now.saturating_duration_since(p.started) >= LOADING_DELAY
        })
    }

    /// The banner's first line (§5.4.1).
    pub fn preview_banner_text(&self, ws: &Ws) -> String {
        let agent = self.agent_for(ws).display_name;
        format!(
            "Previewing what a teammate's {agent} sees after cloning {} and syncing. Their own skills on their computer aren't included.",
            ws.name
        )
    }
}

/// The banner's uncommitted line (§5.4.1, §4.5).
pub const UNCOMMITTED_LINE: &str = "Includes changes to skill.mod that aren't committed yet. Teammates get them after you commit and push.";

/// Banner text for the loading state.
pub const LOADING_TEXT: &str = "Working out what a teammate sees…";

/// The inspector's last line in the preview.
pub const ACTIONS_OFF: &str = "Actions are off while you preview.";

/// The error summary.
pub fn error_text(reason: &str) -> String {
    format!("Couldn't work out what a teammate sees. {reason}")
}

/// The downloading line.
pub fn downloading_text(what: &str) -> String {
    format!("Downloading {what} to check it…")
}
