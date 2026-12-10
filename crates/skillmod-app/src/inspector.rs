//! Inspector view model (§5.8). Built from a [`crate::model::Row`] and the
//! core view; the available actions come from core's `EntryAction`s (D3).

use std::path::{Path, PathBuf};

use skillmod_core::EntryAction;
use skillmod_core::RepoView;
use skillmod_core::project::agents::{AGENTS, AgentFact, AgentSpec, ExtraSourceKind, Fact};
use skillmod_core::project::view::{EntryStatus, Loaded, Origin, ViewEntry};
use skillmod_core::store::Layer;

use crate::format;
use crate::model::{
    GroupKind, ManifestFacts, Row, RowRef, RowStatus, Tone, WsKind, group_of, provenance,
    replacement_layer, rule_sentence, rule_tooltip, shown_violations, symlink_caveat,
    violation_text_with_name,
};

/// Something the user can do from the inspector, a row menu, or the
/// command palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    /// Local `disable` of a team skill.
    TurnOff {
        /// Skill.
        name: String,
    },
    /// Remove a `disable`.
    TurnBackOn {
        /// Skill.
        name: String,
        /// Layer of the disable.
        layer: Layer,
    },
    /// Move a team mapping to the local layer (confirmation).
    MoveToOnlyMe {
        /// Skill.
        name: String,
    },
    /// Move a local mapping to the team (confirmation).
    ShareWithTeam {
        /// Skill.
        name: String,
    },
    /// Change version sheet.
    ChangeVersion {
        /// Repository identity.
        repo: String,
        /// Layer owning the declaration.
        layer: Layer,
    },
    /// Change Git URL sheet (§8.8).
    ChangeGitUrl {
        /// Repository identity.
        repo: String,
        /// Layer owning the declaration.
        layer: Layer,
    },
    /// Use a local folder sheet.
    UseLocalFolder {
        /// Repository identity.
        repo: String,
    },
    /// Stop using a local folder (confirmation).
    StopUsingLocalFolder {
        /// Repository identity.
        repo: String,
        /// Layer of the replacement.
        layer: Layer,
    },
    /// Open `SKILL.md` (read-only for downloaded copies).
    OpenSkillMd {
        /// The skill directory.
        path: PathBuf,
        /// Downloaded copy.
        read_only: bool,
    },
    /// Reveal in Finder.
    Reveal {
        /// Path.
        path: PathBuf,
    },
    /// Remove the mapping (confirmation).
    Remove {
        /// Skill.
        name: String,
        /// Layer.
        layer: Layer,
    },
    /// Adopt sheet.
    Adopt {
        /// The unmanaged folder.
        path: PathBuf,
        /// Skill name.
        name: String,
    },
    /// Sync now (repair).
    Sync,
    /// Select another row.
    Select {
        /// Row key.
        key: String,
    },
    /// Open Settings → Agents.
    AgentSettings,
    /// Trust and record a checksum (team sources).
    TrustChecksum {
        /// Repository identity.
        repo: String,
    },
}

/// An action with its label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionItem {
    /// What to do.
    pub action: UiAction,
    /// Button / menu label.
    pub label: String,
    /// Second line in menus (§5.8.4).
    pub detail: Option<String>,
    /// Destructive (after a separator, last).
    pub destructive: bool,
}

impl ActionItem {
    fn new(action: UiAction, label: impl Into<String>) -> Self {
        ActionItem {
            action,
            label: label.into(),
            detail: None,
            destructive: false,
        }
    }
}

/// The status card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusCard {
    /// Color role.
    pub tone: Tone,
    /// Icon name.
    pub icon: &'static str,
    /// Title.
    pub title: String,
    /// Body paragraphs.
    pub body: Vec<String>,
    /// Bullets (format problems).
    pub bullets: Vec<String>,
    /// Rule sentence with its tooltip.
    pub rule: Option<(String, String)>,
    /// Suggested fix.
    pub fix: Option<ActionItem>,
    /// Unknown agent fact note.
    pub unknown_fact: Option<String>,
}

/// "Comes from" section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComesFrom {
    /// Short source name or local folder line.
    pub title: String,
    /// Full identity.
    pub identity: String,
    /// Git URL.
    pub url: Option<String>,
    /// Folder in the source.
    pub folder: Option<String>,
    /// Version text.
    pub version: Option<String>,
    /// Version tooltip.
    pub version_tooltip: Option<String>,
    /// Note under a local folder.
    pub local_note: Option<String>,
    /// Declared differs from disk: `v1.3.0 after sync`.
    pub after_sync: Option<String>,
}

/// The same-name comparison (§5.8.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// `TWO SKILLS NAMED "review"`.
    pub title: String,
    /// Column headers (status).
    pub status: (String, String),
    /// Who gets it.
    pub who: (String, String),
    /// Comes from.
    pub from: (String, String),
    /// Where.
    pub place: (String, String),
    /// Rule line and optional tooltip.
    pub rule: (String, Option<String>),
    /// Fix buttons.
    pub fixes: Vec<ActionItem>,
    /// Closing sentence when no in-app fix exists.
    pub no_fix: Option<String>,
}

/// Everything the inspector shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectorModel {
    /// Skill name.
    pub name: String,
    /// Description.
    pub description: Option<String>,
    /// Status card.
    pub card: StatusCard,
    /// Who gets it: group and explanation.
    pub who: (GroupKind, String),
    /// Comes from.
    pub comes_from: Option<ComesFrom>,
    /// `WHERE CLAUDE CODE READS IT`: heading, path, link line.
    pub reads: Option<(String, String, Option<String>)>,
    /// Startup cost line.
    pub cost: Option<String>,
    /// Other agents.
    pub other_agents: Vec<(String, String)>,
    /// Same-name comparison.
    pub comparison: Option<Comparison>,
    /// Footer actions (first two as buttons).
    pub actions: Vec<ActionItem>,
    /// `Actions apply to all your agents …`.
    pub footer_note: Option<String>,
    /// Found-in-folder sentence.
    pub found_note: Option<String>,
    /// Technical details.
    pub technical: Vec<(String, String)>,
    /// Downloaded copy (offers `Use a Local Folder to Edit…`).
    pub downloaded_copy: bool,
}

/// Inputs to [`inspector`].
pub struct InspectorInput<'a> {
    /// Workspace.
    pub ws: &'a WsKind,
    /// Home.
    pub home: &'a Path,
    /// The agent.
    pub agent: &'static AgentSpec,
    /// Enabled agents.
    pub enabled: &'a [&'static AgentSpec],
    /// The agent's view.
    pub view: &'a RepoView,
    /// Views of every agent (for "Other agents").
    pub all_views: &'a [RepoView],
    /// Manifest facts.
    pub manifests: &'a ManifestFacts,
    /// All rows (unfiltered) of this agent's screen.
    pub rows: &'a [Row],
}

fn who_text(group: GroupKind, ws: &WsKind) -> String {
    let repo = match ws {
        WsKind::Repo { name, .. } => name.as_str(),
        WsKind::User => "this repository",
    };
    match group {
        GroupKind::Team => {
            format!("Everyone who clones {repo}, once skill.mod is committed. Listed in skill.mod.")
        }
        GroupKind::OnlyMe => {
            "Only you, in this repository. Never committed. Listed in skill.local.mod.".to_owned()
        }
        GroupKind::MeEverywhere => "Me, in every repository on this computer.".to_owned(),
        GroupKind::Found => "Not managed by Skillmod.".to_owned(),
        GroupKind::CantInspect => {
            "Skills the agent may load from places Skillmod can't read.".to_owned()
        }
    }
}

fn layer_of_group(group: GroupKind) -> Option<Layer> {
    match group {
        GroupKind::Team => Some(Layer::Repository),
        GroupKind::OnlyMe => Some(Layer::Local),
        GroupKind::MeEverywhere => Some(Layer::User),
        _ => None,
    }
}

/// Maps core's entry actions to labelled UI actions in §5.8.4 order.
fn map_actions(
    actions: &[EntryAction],
    group: GroupKind,
    skill_dir: Option<&Path>,
    downloaded: bool,
) -> Vec<ActionItem> {
    let mut out: Vec<(u8, ActionItem)> = Vec::new();
    let mut destructive = Vec::new();
    for a in actions {
        match a {
            EntryAction::DisableForMe { name } => {
                let mut item = ActionItem::new(
                    UiAction::TurnOff { name: name.clone() },
                    "Turn Off for Me Here",
                );
                item.detail = Some(
                    "Your team keeps it. You stop getting it in this repository, with all your agents."
                        .to_owned(),
                );
                out.push((0, item));
            }
            EntryAction::MoveToLayer { name, from, to } => {
                if *from == Layer::Repository && *to == Layer::Local {
                    let mut item = ActionItem::new(
                        UiAction::MoveToOnlyMe { name: name.clone() },
                        "Move to Only Me Here…",
                    );
                    item.detail =
                        Some("Removes it from the team's skill.mod. You keep it.".to_owned());
                    out.push((1, item));
                } else if *from == Layer::Local && *to == Layer::Repository {
                    out.push((
                        0,
                        ActionItem::new(
                            UiAction::ShareWithTeam { name: name.clone() },
                            "Share with Team…",
                        ),
                    ));
                }
            }
            EntryAction::ChangeVersion { repo, layer, .. } => {
                out.push((
                    2,
                    ActionItem::new(
                        UiAction::ChangeVersion {
                            repo: repo.to_string(),
                            layer: *layer,
                        },
                        "Change Version…",
                    ),
                ));
                out.push((
                    5,
                    ActionItem::new(
                        UiAction::ChangeGitUrl {
                            repo: repo.to_string(),
                            layer: *layer,
                        },
                        "Change Git URL…",
                    ),
                ));
            }
            EntryAction::EditReplacement { repo, current } => match current {
                None => out.push((
                    3,
                    ActionItem::new(
                        UiAction::UseLocalFolder {
                            repo: repo.to_string(),
                        },
                        "Use a Local Folder…",
                    ),
                )),
                Some(layer) => out.push((
                    6,
                    ActionItem::new(
                        UiAction::StopUsingLocalFolder {
                            repo: repo.to_string(),
                            layer: *layer,
                        },
                        "Stop Using Local Folder…",
                    ),
                )),
            },
            EntryAction::Remove { name, layer } => {
                let label = match (group, layer) {
                    (_, Layer::Repository) => "Remove from Team…",
                    (_, Layer::Local) => "Remove…",
                    (_, Layer::User) => "Remove from Every Repository…",
                };
                let mut item = ActionItem::new(
                    UiAction::Remove {
                        name: name.clone(),
                        layer: *layer,
                    },
                    label,
                );
                item.destructive = true;
                destructive.push(item);
            }
            EntryAction::Adopt { path } => out.push((
                0,
                ActionItem::new(
                    UiAction::Adopt {
                        path: path.clone(),
                        name: path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    },
                    "Manage with Skillmod…",
                ),
            )),
            EntryAction::Resync => out.push((0, ActionItem::new(UiAction::Sync, "Sync to Repair"))),
            EntryAction::Reveal { path } => out.push((
                5,
                ActionItem::new(UiAction::Reveal { path: path.clone() }, "Reveal in Finder"),
            )),
            EntryAction::Enable { name, layer } => out.push((
                0,
                ActionItem::new(
                    UiAction::TurnBackOn {
                        name: name.clone(),
                        layer: *layer,
                    },
                    "Turn Back On",
                ),
            )),
            EntryAction::ShowDiff { .. } => {}
        }
    }
    if let Some(dir) = skill_dir {
        let label = if downloaded {
            "View SKILL.md (Read-Only)"
        } else {
            "Open SKILL.md"
        };
        out.push((
            4,
            ActionItem::new(
                UiAction::OpenSkillMd {
                    path: dir.to_path_buf(),
                    read_only: downloaded,
                },
                label,
            ),
        ));
    }
    out.sort_by_key(|(rank, _)| *rank);
    let mut items: Vec<ActionItem> = Vec::new();
    for (_, item) in out {
        if !items.iter().any(|i| i.action == item.action) {
            items.push(item);
        }
    }
    items.extend(destructive);
    items
}

fn status_of_name(view: &RepoView, name: &str) -> String {
    let mut best: Option<&ViewEntry> = None;
    for e in view.view.entries_named(name) {
        if best.is_none() || e.loaded == Loaded::Yes {
            best = Some(e);
        }
    }
    match best {
        None => {
            if view
                .view
                .pending
                .iter()
                .any(|p| p.skill.name.as_str() == name)
            {
                "Waiting for sync".to_owned()
            } else {
                "Not loaded".to_owned()
            }
        }
        Some(e) => match e.status {
            EntryStatus::Active => "Loaded".to_owned(),
            EntryStatus::Shadowed { .. } => "Hidden".to_owned(),
            EntryStatus::Duplicate { .. } => "Loaded twice".to_owned(),
            EntryStatus::BrokenLink { .. } => "Broken link".to_owned(),
            EntryStatus::Invalid { .. } => "Format problem".to_owned(),
        },
    }
}

fn place_text(entry: &ViewEntry, ws: &WsKind, home: &Path) -> String {
    let root = match ws {
        WsKind::Repo { root, .. } => Some(root.as_path()),
        WsKind::User => None,
    };
    let dir = format::read_dir_display(&entry.location.read_dir, root, home);
    format!(
        "{dir}/{}",
        entry
            .location
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    )
}

fn from_text(entry: &ViewEntry, manifests: &ManifestFacts, view: &RepoView) -> String {
    match &entry.location.link {
        Some(link) if entry.origin.is_managed() => {
            let repo = link.repo.clone().unwrap_or_default();
            if replacement_layer(view, entry.id).is_some() {
                let dir = manifests
                    .replaces
                    .get(&repo)
                    .map(|(_, d)| d.clone())
                    .unwrap_or_default();
                format!("Your local folder {dir}")
            } else {
                format!(
                    "{} {}",
                    format::short_source(&repo),
                    link.version
                        .as_deref()
                        .map(format::version_str)
                        .unwrap_or_default()
                )
            }
        }
        _ => "A folder on disk".to_owned(),
    }
}

/// Builds the inspector for `row`.
pub fn inspector(input: &InspectorInput<'_>, row: &Row) -> InspectorModel {
    let agent = input.agent;
    let an = agent.display_name;
    let view = &input.view.view;
    let repo_root = match input.ws {
        WsKind::Repo { root, .. } => Some(root.as_path()),
        WsKind::User => None,
    };
    let entry = match row.refers {
        RowRef::Entry(id) => view.entry(id),
        _ => None,
    };
    let managed = entry.is_some_and(|e| e.origin.is_managed());
    let local_folder = entry.and_then(|e| replacement_layer(input.view, e.id));
    let downloaded = managed && local_folder.is_none();
    let actions_core: &[EntryAction] = entry
        .and_then(|e| input.view.actions.iter().find(|a| a.entry == e.id))
        .map(|a| a.actions.as_slice())
        .unwrap_or(&[]);

    // Actions.
    let mut actions = match &row.refers {
        RowRef::Entry(_) => map_actions(
            actions_core,
            row.group,
            entry.map(|e| e.location.path.as_path()),
            downloaded,
        ),
        RowRef::Mapping { name, layer, .. } => match row.status {
            RowStatus::TurnedOff => vec![ActionItem::new(
                UiAction::TurnBackOn {
                    name: name.clone(),
                    layer: Layer::Local,
                },
                "Turn Back On",
            )],
            _ => {
                let mine = input
                    .rows
                    .iter()
                    .find(|r| r.group == GroupKind::OnlyMe && &r.name == name)
                    .map(|r| r.key.clone());
                let _ = layer;
                mine.map(|key| vec![ActionItem::new(UiAction::Select { key }, "Show Mine")])
                    .unwrap_or_default()
            }
        },
        RowRef::Pending(p) => {
            let layer = layer_of_group(row.group).unwrap_or(Layer::Repository);
            let mut v = Vec::new();
            if row.status == RowStatus::WaitingForOk {
                v.push(ActionItem::new(
                    UiAction::TrustChecksum {
                        repo: p.skill.source.repo.clone(),
                    },
                    "Trust and Record Checksum…",
                ));
            } else {
                v.push(ActionItem::new(UiAction::Sync, "Sync Now"));
            }
            if p.skill.source.version.is_some() {
                v.push(ActionItem::new(
                    UiAction::ChangeVersion {
                        repo: p.skill.source.repo.clone(),
                        layer,
                    },
                    "Change Version…",
                ));
            }
            let mut rm = ActionItem::new(
                UiAction::Remove {
                    name: p.skill.name.as_str().to_owned(),
                    layer,
                },
                match layer {
                    Layer::Repository => "Remove from Team…",
                    Layer::Local => "Remove…",
                    Layer::User => "Remove from Every Repository…",
                },
            );
            rm.destructive = true;
            v.push(rm);
            v
        }
        RowRef::Unknown(_) => Vec::new(),
    };

    // Status card.
    let unknown_fact = {
        let mut facts = Vec::new();
        if agent.clash_rule == Fact::Unknown {
            facts.push("same-name skills");
        }
        if agent.symlinks == Fact::Unknown {
            facts.push("links");
        }
        if agent.walks_parents == Fact::Unknown {
            facts.push("parent folders");
        }
        (!facts.is_empty()).then(|| {
            format!(
                "Skillmod doesn't know how {an} handles {}. This may differ in practice.",
                facts.join(", ")
            )
        })
    };
    let name = row.name.clone();
    let mut card = StatusCard {
        tone: row.status.tone(),
        icon: row.status.icon().unwrap_or("check"),
        title: String::new(),
        body: Vec::new(),
        bullets: Vec::new(),
        rule: None,
        fix: None,
        unknown_fact,
    };
    let find_action = |pred: &dyn Fn(&UiAction) -> bool, actions: &[ActionItem]| {
        actions.iter().find(|a| pred(&a.action)).cloned()
    };
    match row.status {
        RowStatus::Loaded => {
            card.tone = Tone::Ok;
            card.icon = "check";
            if let (Some(state), true) = (symlink_caveat(agent), row.skillmod_link) {
                card.title = format!("{an} should load this skill.");
                card.body.push(format!(
                    "It's a link Skillmod placed. {an}'s support for links is {state} ({}).",
                    provenance(agent, AgentFact::Symlinks)
                ));
            } else {
                card.title = format!("{an} loads this skill.");
            }
        }
        RowStatus::BothShown | RowStatus::LoadedTwice | RowStatus::SameNameAsMine
            if entry.is_some_and(|e| {
                view.entries_named(&e.name)
                    .any(|o| o.id != e.id && group_of(&o.origin) != group_of(&e.origin))
            }) && agent.clash_rule.known().is_some() =>
        {
            card.title = format!("{an} loads this skill and another one with the same name.");
            card.body.push(format!(
                "{an} shows both \"{name}\" skills. Which one it uses may depend on the request."
            ));
            card.rule = Some((rule_sentence(agent), rule_tooltip(agent)));
        }
        RowStatus::Hidden => {
            card.title = format!("{an} doesn't load this skill.");
            let winner = entry.and_then(|e| match e.status {
                EntryStatus::Shadowed { winner, .. } => view.entry(winner),
                _ => None,
            });
            if let Some(w) = winner {
                card.body.push(format!(
                    "Another skill named \"{name}\" wins: the one in {} ({}).",
                    group_of(&w.origin).label(),
                    place_text(w, input.ws, input.home)
                ));
                card.fix = Some(ActionItem::new(
                    UiAction::Select {
                        key: format!("entry:{}", w.location.path.display()),
                    },
                    format!("Show the Other \"{name}\""),
                ));
            }
            card.rule = Some((rule_sentence(agent), rule_tooltip(agent)));
        }
        RowStatus::ReplacedForYou => {
            card.title = "Replaced for you in this repository.".to_owned();
            card.body.push(format!(
                "Your Only me here \"{name}\" replaces the team's \"{name}\" in this repository. This is Skillmod's rule: only one of them is put in place, so your agents see only yours. Teammates still get the team's."
            ));
            card.fix = find_action(&|a| matches!(a, UiAction::Select { .. }), &actions);
        }
        RowStatus::LoadedTwice => {
            card.title = format!("{an} sees this skill twice.");
            if let Some(e) = entry {
                let others: Vec<&ViewEntry> = view
                    .entries_named(&e.name)
                    .filter(|o| o.id != e.id)
                    .collect();
                let a = format::read_dir_display(&e.location.read_dir, repo_root, input.home);
                let b = others
                    .first()
                    .map(|o| format::read_dir_display(&o.location.read_dir, repo_root, input.home))
                    .unwrap_or_default();
                let cause = if others
                    .iter()
                    .any(|o| matches!(o.origin, Origin::ParentDirectory { .. }))
                {
                    format!("A parent folder also has \"{name}\".")
                } else if others.iter().any(|o| !o.origin.is_managed()) || !e.origin.is_managed() {
                    format!(
                        "There's also an unmanaged copy in {}.",
                        if e.origin.is_managed() {
                            b.clone()
                        } else {
                            a.clone()
                        }
                    )
                } else {
                    String::new()
                };
                card.body.push(
                    format!("{an} reads both {a} and {b}, and \"{name}\" is in each. {cause}")
                        .trim()
                        .to_owned(),
                );
            }
            card.fix = find_action(&|a| matches!(a, UiAction::Adopt { .. }), &actions)
                .or_else(|| find_action(&|a| matches!(a, UiAction::Reveal { .. }), &actions));
        }
        RowStatus::LoadedTwiceExpected => {
            let dirs: Vec<String> = entry
                .map(|e| {
                    view.entries_named(&e.name)
                        .map(|o| {
                            format::read_dir_display(&o.location.read_dir, repo_root, input.home)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let a = dirs.first().cloned().unwrap_or_default();
            let b = dirs.get(1).cloned().unwrap_or_default();
            match entry.map(crate::model::expected_form) {
                Some(crate::model::ExpectedForm::UsesOne) => {
                    card.title = format!("{an} loads this skill once.");
                    card.body.push(format!(
                        "Skillmod put it in {a} and {b} for your other agents. {an} reads both and uses the copy in {a}; they're identical."
                    ));
                    card.rule = Some((rule_sentence(agent), rule_tooltip(agent)));
                }
                Some(crate::model::ExpectedForm::ShowsBoth) => {
                    card.title = format!("{an} sees this skill twice (expected).");
                    card.body.push(format!(
                        "Skillmod put it in {a} and {b} for your other agents, and {an} reads both."
                    ));
                    card.fix = Some(ActionItem::new(UiAction::AgentSettings, "Agent Settings…"));
                }
                _ => {
                    card.title = format!("{an} should load this skill.");
                    card.body.push(format!(
                        "Skillmod put it in {a} and {b} for your other agents, and {an} reads both. Skillmod doesn't know whether {an} lists it once or twice."
                    ));
                    card.fix = Some(ActionItem::new(UiAction::AgentSettings, "Agent Settings…"));
                }
            }
        }
        RowStatus::BothShown | RowStatus::SameNameAsMine => {
            card.title = format!("{an} loads this skill and another one with the same name.");
            card.body.push(format!(
                "{an} shows both \"{name}\" skills. Which one it uses may depend on the request."
            ));
            card.rule = Some((rule_sentence(agent), rule_tooltip(agent)));
        }
        RowStatus::BrokenLink => {
            card.title = "This link is broken.".to_owned();
            if let Some(e) = entry
                && let EntryStatus::BrokenLink { target } = &e.status
            {
                card.body.push(format!(
                    "{} points to {}, which doesn't exist.",
                    place_text(e, input.ws, input.home),
                    target.display()
                ));
                if !e.origin.is_managed() {
                    card.body.push(
                        "Skillmod didn't create this link, so it won't remove it.".to_owned(),
                    );
                }
            }
            card.fix = if managed {
                Some(ActionItem::new(UiAction::Sync, "Sync to Repair"))
            } else {
                find_action(&|a| matches!(a, UiAction::Reveal { .. }), &actions)
            };
        }
        RowStatus::FormatProblem => {
            card.title = "This skill doesn't follow the skill format.".to_owned();
            if let Some(e) = entry {
                for v in shown_violations(e) {
                    card.bullets
                        .push(violation_text_with_name(v, Some(&e.name)));
                }
            }
            card.body
                .push(format!("{an} may still load it, but other agents may not."));
            if downloaded {
                let source = entry
                    .and_then(|e| e.location.link.as_ref())
                    .and_then(|l| l.repo.clone())
                    .map(|r| format::short_source(&r))
                    .unwrap_or_default();
                card.body.push(format!(
                    "Skillmod never edits downloaded skills. Fix it in {source}, or choose another version."
                ));
                card.fix = find_action(&|a| matches!(a, UiAction::ChangeVersion { .. }), &actions);
            } else {
                card.fix = find_action(&|a| matches!(a, UiAction::OpenSkillMd { .. }), &actions);
            }
        }
        RowStatus::TurnedOff => {
            card.title = "Turned off for you.".to_owned();
            card.body.push(
                "This team skill stays in skill.mod for everyone else. You don't get it in this repository, with any of your agents."
                    .to_owned(),
            );
            card.fix = actions.first().cloned();
        }
        RowStatus::WaitingForSync => {
            card.title = "Waiting for sync.".to_owned();
            card.body.push(format!(
                "It's listed, but Skillmod hasn't put it in {an}'s folder on this computer yet."
            ));
            card.fix = Some(ActionItem::new(UiAction::Sync, "Sync Now"));
        }
        RowStatus::CouldntBePlaced => {
            card.title = "Skillmod couldn't put this skill in place.".to_owned();
            card.body.push(
                row.right
                    .trim_start_matches("Couldn't be placed · ")
                    .to_owned(),
            );
            card.fix = Some(ActionItem::new(UiAction::Sync, "Retry"));
        }
        RowStatus::WaitingForOk => {
            card.title = "Not in place: your team hasn't recorded a checksum.".to_owned();
            if let RowRef::Pending(p) = &row.refers {
                let version = p
                    .skill
                    .source
                    .version
                    .as_deref()
                    .map(format::version_str)
                    .unwrap_or_default();
                card.body.push(format!(
                    "skill.mod lists {} {version}, but skill.sum has no checksum for it, so Skillmod won't trust the download on its own. Usually someone forgot to commit skill.sum. Ask them, or check the source and record the checksum yourself.",
                    format::short_source(&p.skill.source.repo)
                ));
            }
            card.fix = actions.first().cloned();
        }
        RowStatus::CantInspect => {
            card.title = "Skillmod can't see inside this place.".to_owned();
            let kind = match &row.refers {
                RowRef::Unknown(i) => view.unknown_sources.get(*i).map(|u| u.kind),
                _ => None,
            };
            card.body.push(match kind {
                Some(ExtraSourceKind::AccountSynced) => format!(
                    "{an} may load skills synced from your Claude account. They live in ~/.claude/skills/synced, which {an} manages; Skillmod never changes it. They aren't counted above."
                ),
                Some(ExtraSourceKind::Mcp) => format!(
                    "{an} may load skills from MCP servers you connected. Skillmod can't ask them which skills they provide, so they aren't counted above."
                ),
                _ => format!(
                    "{an} may load skills from {}. Skillmod doesn't know which ones, so they aren't counted above.",
                    row.name
                ),
            });
        }
    }
    // The card's fix goes first in the footer.
    if let Some(fix) = &card.fix
        && let Some(pos) = actions.iter().position(|a| a.action == fix.action)
    {
        let item = actions.remove(pos);
        actions.insert(0, item);
    }

    // Comes from.
    let comes_from = match (&row.refers, entry) {
        (RowRef::Entry(_), Some(e)) if e.origin.is_managed() => e.location.link.as_ref().map(|link| {
            let repo = link.repo.clone().unwrap_or_default();
            let url = input
                .manifests
                .repos
                .iter()
                .find(|((_, r), _)| *r == repo)
                .map(|(_, (_, u))| u.clone());
            let team_version = input
                .manifests
                .repos
                .get(&(Layer::Repository, repo.clone()))
                .map(|(v, _)| format::version_str(v));
            if let Some(layer) = local_folder {
                let dir = input
                    .manifests
                    .replaces
                    .get(&repo)
                    .map(|(_, d)| d.clone())
                    .unwrap_or_default();
                let (title, note) = match layer {
                    Layer::Repository => (
                        format!("Team local folder {dir}"),
                        format!("For everyone on the team. Each clone needs {dir} at the same place."),
                    ),
                    _ => (
                        format!("Your local folder {dir}"),
                        match team_version {
                            Some(v) => format!("For you only. The team uses {v}."),
                            None => "For you only.".to_owned(),
                        },
                    ),
                };
                ComesFrom {
                    title,
                    identity: repo.clone(),
                    url,
                    folder: link.dir.clone(),
                    version: None,
                    version_tooltip: None,
                    local_note: Some(note),
                    after_sync: None,
                }
            } else {
                let version = link.version.clone();
                let after = input
                    .view
                    .view
                    .pending
                    .iter()
                    .find(|p| p.skill.name.as_str() == e.name)
                    .and_then(|p| p.skill.source.version.clone())
                    .filter(|v| Some(v) != version.as_ref())
                    .map(|v| format!("{} after sync", format::version_str(&v)));
                ComesFrom {
                    title: format::short_source(&repo),
                    identity: repo.clone(),
                    url,
                    folder: link.dir.clone(),
                    version: version.as_deref().map(format::version_str),
                    version_tooltip: version.as_deref().and_then(|v| {
                        skillmod_core::store::Version::parse(v)
                            .ok()
                            .and_then(|v| format::version_tooltip(&v))
                    }),
                    local_note: None,
                    after_sync: after,
                }
            }
        }),
        (RowRef::Pending(p), _) => Some(ComesFrom {
            title: format::short_source(&p.skill.source.repo),
            identity: p.skill.source.repo.clone(),
            url: input
                .manifests
                .repos
                .iter()
                .find(|((_, r), _)| *r == p.skill.source.repo)
                .map(|(_, (_, u))| u.clone()),
            folder: Some(p.skill.source.dir.clone()),
            version: p.skill.source.version.as_deref().map(format::version_str),
            version_tooltip: None,
            local_note: None,
            after_sync: None,
        }),
        (RowRef::Mapping { repo, dir, .. }, _) => Some(ComesFrom {
            title: format::short_source(repo),
            identity: repo.clone(),
            url: input
                .manifests
                .repos
                .get(&(Layer::Repository, repo.clone()))
                .map(|(_, u)| u.clone()),
            folder: Some(dir.clone()),
            version: input
                .manifests
                .repos
                .get(&(Layer::Repository, repo.clone()))
                .map(|(v, _)| format::version_str(v)),
            version_tooltip: None,
            local_note: None,
            after_sync: None,
        }),
        _ => None,
    };

    // Where the agent reads it.
    let reads = entry.map(|e| {
        let heading = format!("WHERE {} READS IT", an.to_uppercase());
        let path = place_text(e, input.ws, input.home);
        let link_line = e.location.link.as_ref().map(|l| {
            if e.origin.is_managed() {
                if local_folder.is_some() {
                    format!("→ {}", format::path_display(&l.target, Some(input.home)))
                } else {
                    "→ downloaded copy (read-only)".to_owned()
                }
            } else {
                format!("→ {}", format::path_display(&l.target, Some(input.home)))
            }
        });
        (heading, path, link_line)
    });

    let cost = entry.filter(|e| e.loaded != Loaded::No).map(|e| {
        format!(
            "About {} tokens per session (estimate)",
            format::tokens(e.context_cost.tokens)
        )
    });

    // Other agents (D5).
    let other_agents = if matches!(row.refers, RowRef::Unknown(_)) {
        Vec::new()
    } else {
        AGENTS
            .iter()
            .filter(|a| a.id != agent.id)
            .map(|a| {
                let enabled = input.enabled.iter().any(|e| e.id == a.id);
                let status = if !enabled {
                    "Not set up".to_owned()
                } else {
                    input
                        .all_views
                        .iter()
                        .find(|v| v.view.agent.as_str() == a.id)
                        .map(|v| status_of_name(v, &name))
                        .unwrap_or_else(|| "Not loaded".to_owned())
                };
                // Waiting for your OK is about the source, so it applies to
                // every agent the same way.
                let status =
                    if row.status == RowStatus::WaitingForOk && status == "Waiting for sync" {
                        "Waiting for your OK".to_owned()
                    } else {
                        status
                    };
                (a.display_name.to_owned(), status)
            })
            .collect()
    };

    // Comparison (§5.8.3).
    let comparison = comparison(input, row, entry);

    let footer_note = (!actions.is_empty()).then(|| {
        if input.ws.is_user() {
            "Actions apply to all your agents in every repository.".to_owned()
        } else {
            "Actions apply to all your agents in this repository.".to_owned()
        }
    });
    let found_note = (row.group == GroupKind::Found).then(|| {
        "Skillmod can't turn this off because it doesn't manage it. Manage it with Skillmod, or move the folder yourself."
            .to_owned()
    });

    // Technical details.
    let mut technical = Vec::new();
    if let Some(e) = entry {
        technical.push((
            "Origin".to_owned(),
            match &e.origin {
                Origin::RepositoryLayer => "repository layer (skill.mod)".to_owned(),
                Origin::LocalLayer => "local layer (skill.local.mod)".to_owned(),
                Origin::UserLayer => "user layer (skill.mod in your config folder)".to_owned(),
                Origin::UnmanagedProject => "unmanaged project directory".to_owned(),
                Origin::UnmanagedUser => "unmanaged user directory".to_owned(),
                Origin::ParentDirectory { dir } => format!("parent directory {}", dir.display()),
                Origin::Plugin => "plugin".to_owned(),
                Origin::Other { source } => source.clone(),
            },
        ));
        technical.push((
            "Placement".to_owned(),
            if e.location.link.is_some() {
                "in place (link)"
            } else {
                "folder"
            }
            .to_owned(),
        ));
        if let Some(l) = &e.location.link {
            if let Some(r) = &l.repo {
                technical.push(("Identity".to_owned(), r.clone()));
            }
            if let Some(v) = &l.version {
                technical.push(("Version".to_owned(), v.clone()));
            }
            if let Some(d) = &l.dir {
                technical.push(("Directory".to_owned(), d.clone()));
            }
        }
        technical.push((
            "Agent reads".to_owned(),
            e.location.path.display().to_string(),
        ));
        if let Some(l) = &e.location.link {
            technical.push(("Link target".to_owned(), l.target.display().to_string()));
        }
        if let EntryStatus::Shadowed { rule, .. } = &e.status {
            technical.push(("Rule".to_owned(), rule.describe()));
        }
    } else if let RowRef::Pending(p) = &row.refers {
        technical.push(("Placement".to_owned(), "waiting for sync".to_owned()));
        technical.push(("Identity".to_owned(), p.skill.source.repo.clone()));
        if let Some(v) = &p.skill.source.version {
            technical.push(("Version".to_owned(), v.clone()));
        }
        technical.push(("Directory".to_owned(), p.skill.source.dir.clone()));
        technical.push((
            "Expected at".to_owned(),
            p.expected_at.display().to_string(),
        ));
    }

    InspectorModel {
        name,
        description: row.description.clone(),
        card,
        who: (row.group, who_text(row.group, input.ws)),
        comes_from,
        reads,
        cost,
        other_agents,
        comparison,
        actions,
        footer_note,
        found_note,
        technical,
        downloaded_copy: downloaded,
    }
}

fn comparison(
    input: &InspectorInput<'_>,
    row: &Row,
    entry: Option<&ViewEntry>,
) -> Option<Comparison> {
    let agent = input.agent;
    let an = agent.display_name;
    let view = &input.view.view;
    let name = row.name.clone();
    // Only me here / Team pair: Skillmod's rule.
    let replaced_team = input
        .rows
        .iter()
        .find(|r| r.status == RowStatus::ReplacedForYou && r.name == name);
    let mine = input
        .rows
        .iter()
        .find(|r| r.group == GroupKind::OnlyMe && r.name == name);
    if let (Some(team), Some(mine)) = (replaced_team, mine)
        && (row.key == team.key || row.key == mine.key)
    {
        let mut remove = ActionItem::new(
            UiAction::Remove {
                name: name.clone(),
                layer: Layer::Local,
            },
            "Remove Mine…",
        );
        remove.destructive = true;
        return Some(Comparison {
            title: format!("TWO SKILLS NAMED \"{name}\""),
            status: ("✓ Used".to_owned(), "Replaced for you".to_owned()),
            who: ("Only me here".to_owned(), "Team".to_owned()),
            from: (mine.right.clone(), team.right_tooltip.clone().map(|r| format::short_source(&r)).unwrap_or_default()),
            place: (String::new(), String::new()),
            rule: (
                "Skillmod uses your Only me here version in this repository. Your agents only see yours."
                    .to_owned(),
                None,
            ),
            fixes: vec![remove],
            no_fix: None,
        });
    }
    let e = entry?;
    let other = view
        .entries_named(&e.name)
        .find(|o| o.id != e.id && o.location.read_dir != e.location.read_dir)?;
    // Order: the loaded one first.
    let (a, b) = if e.loaded == Loaded::Yes || matches!(other.status, EntryStatus::Shadowed { .. })
    {
        (e, other)
    } else {
        (other, e)
    };
    let status_of = |x: &ViewEntry| match x.status {
        EntryStatus::Active | EntryStatus::Duplicate { .. } if x.loaded != Loaded::No => {
            format!("✓ Loaded by {an}")
        }
        EntryStatus::Shadowed { .. } => "Hidden".to_owned(),
        EntryStatus::BrokenLink { .. } => "Broken link".to_owned(),
        EntryStatus::Invalid { .. } => "Format problem".to_owned(),
        _ => "Not loaded".to_owned(),
    };
    let ga = group_of(&a.origin);
    let gb = group_of(&b.origin);
    let mut fixes = Vec::new();
    let mut no_fix = None;
    let groups = (ga, gb);
    let has = |g: GroupKind| groups.0 == g || groups.1 == g;
    let mine_everywhere = [a, b]
        .into_iter()
        .find(|x| group_of(&x.origin) == GroupKind::MeEverywhere);
    if has(GroupKind::MeEverywhere) && has(GroupKind::Team) {
        let mut item = ActionItem::new(
            UiAction::TurnOff { name: name.clone() },
            "Turn Off the Team One for Me Here",
        );
        item.detail = Some(
            "Your team keeps it. You stop getting it in this repository, with all your agents."
                .to_owned(),
        );
        fixes.push(item);
        let mut rm = ActionItem::new(
            UiAction::Remove {
                name: name.clone(),
                layer: Layer::User,
            },
            "Remove Mine from Every Repository…",
        );
        rm.destructive = true;
        fixes.push(rm);
    } else if has(GroupKind::MeEverywhere) && has(GroupKind::OnlyMe) {
        let mut rm = ActionItem::new(
            UiAction::Remove {
                name: name.clone(),
                layer: Layer::Local,
            },
            "Remove Mine…",
        );
        rm.destructive = true;
        fixes.push(rm);
        let mut rm2 = ActionItem::new(
            UiAction::Remove {
                name: name.clone(),
                layer: Layer::User,
            },
            "Remove Mine from Every Repository…",
        );
        rm2.destructive = true;
        fixes.push(rm2);
    } else if has(GroupKind::Found) && (a.origin.is_managed() || b.origin.is_managed()) {
        let found = if ga == GroupKind::Found { a } else { b };
        fixes.push(ActionItem::new(
            UiAction::Adopt {
                path: found.location.path.clone(),
                name: name.clone(),
            },
            "Manage with Skillmod…",
        ));
        fixes.push(ActionItem::new(
            UiAction::Reveal {
                path: found.location.path.clone(),
            },
            "Reveal in Finder",
        ));
    } else if ga == GroupKind::Found && gb == GroupKind::Found {
        fixes.push(ActionItem::new(
            UiAction::Reveal {
                path: a.location.path.clone(),
            },
            "Reveal in Finder",
        ));
    }
    if fixes.is_empty() {
        no_fix = Some(format!(
            "To change which one {an} loads, rename or remove one of them at its source."
        ));
    }
    let _ = mine_everywhere;
    let rule_known = !matches!(agent.clash_rule, Fact::Unknown);
    Some(Comparison {
        title: format!("TWO SKILLS NAMED \"{name}\""),
        status: (status_of(a), status_of(b)),
        who: (ga.label().to_owned(), gb.label().to_owned()),
        from: (
            from_text(a, input.manifests, input.view),
            from_text(b, input.manifests, input.view),
        ),
        place: (
            place_text(a, input.ws, input.home),
            place_text(b, input.ws, input.home),
        ),
        rule: (
            rule_sentence(agent),
            rule_known
                .then(|| rule_tooltip(agent))
                .or_else(|| Some(rule_tooltip(agent))),
        ),
        fixes,
        no_fix,
    })
}
