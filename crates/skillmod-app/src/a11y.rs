//! The accessibility contract as data (spec §13.4, §13.5).
//!
//! gpui 0.2.2 has no platform accessibility API: no roles, accessible
//! names, values, live regions, or AccessKit tree. So the app computes every
//! label, value, state, and announcement the spec asks for as plain strings,
//! from the same view model that draws the screen, and tests them. Nothing
//! here reaches VoiceOver, Narrator, or Orca yet; when the app moves to a
//! GPUI with an accessibility API, these are what get exposed (each element
//! with an element ID and the [`Role`] named here, announcements through one
//! shared live-region node). Until then:
//!
//! - icon-only controls use [`IconButton::tooltip`] (the label plus its
//!   shortcut) as their hover tooltip, so sighted users see the same words;
//! - announcements are queued and paced by [`Announcer`] (at most one per
//!   300 ms; a newer one of the same kind replaces a queued older one) and
//!   end in [`Announcer::spoken`], a log of what would have been spoken.
//!   Everything an announcement says is also on screen (a banner, the
//!   header's sync line, a toast, or the Activity popover).

use std::time::{Duration, Instant};

use crate::format;
use crate::model::GroupKind;

/// AccessKit roles to use once GPUI exposes them (§13.5 "Role").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Sidebar workspace row (in a `Tree`).
    TreeItem,
    /// Skills / Sources tab, agent tab, Settings tab (in a `TabList`).
    Tab,
    /// Group header (level 3).
    Heading,
    /// Skill row (in a `Grid`).
    Row,
    /// Status card; section header in the version picker.
    Group,
    /// Info and warning banners; toasts.
    Status,
    /// Danger banners.
    Alert,
    /// A sheet.
    Dialog,
    /// A confirmation sheet.
    AlertDialog,
    /// The Settings window.
    Window,
    /// Icon-only buttons.
    Button,
    /// The version picker.
    ComboBox,
    /// One version in the picker.
    ListBoxOption,
    /// Add Skills checkboxes; the hooks checkbox.
    CheckBox,
    /// `Who should get them?`.
    RadioGroup,
    /// Pane dividers.
    Splitter,
}

// ---------------------------------------------------------------------------
// Labels (§13.5 "Labels and states")

/// Sidebar workspace row: `{repo}` or `Me everywhere`, then the indicator's
/// tooltip when there is one (`api-server, 1 needs attention: Codex 1`).
pub fn sidebar_row(name: &str, indicator_tooltip: Option<&str>) -> String {
    match indicator_tooltip {
        Some(t) if !t.is_empty() => format!("{name}, {t}"),
        _ => name.to_owned(),
    }
}

/// Agent tab: `{Agent}, loads {n} skills`, plus `, needs attention` when it
/// shows the dot.
pub fn agent_tab(agent: &str, loaded: usize, attention: bool) -> String {
    format!(
        "{agent}, loads {}{}",
        format::plural(loaded, "skill", "skills"),
        if attention { ", needs attention" } else { "" }
    )
}

/// Group header: `{Group}, {n} loaded{, m not loaded}` (e.g. `Team, 7
/// loaded, 1 not loaded`); *Can't be inspected* counts places.
pub fn group_header(kind: GroupKind, loaded: usize, not_loaded: usize, places: usize) -> String {
    if kind == GroupKind::CantInspect {
        return format!(
            "{}, {}",
            kind.label(),
            format::plural(places, "place", "places")
        );
    }
    let mut text = format!("{}, {loaded} loaded", kind.label());
    if not_loaded > 0 {
        text.push_str(&format!(", {not_loaded} not loaded"));
    }
    text
}

/// Skill row: `{name}, {status}, {who gets it}, {source and version}`. The
/// status may carry its detail (`hidden, Claude Code uses the one from Me
/// everywhere`); `source` is left out when the row has none.
pub fn skill_row(name: &str, status: &str, who: &str, source: Option<&str>) -> String {
    let mut parts = vec![name.to_owned(), status.to_owned(), who.to_owned()];
    if let Some(s) = source.filter(|s| !s.is_empty()) {
        parts.push(s.to_owned());
    }
    parts.join(", ")
}

/// A version in the picker: `{version}, {stable | pre-release | other tag
/// saved as commit {short}}, {date}{, current}{, new major}{, downloaded}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionOptionFacts {
    /// Version as shown (`v1.2.0`).
    pub version: String,
    /// Kind.
    pub kind: VersionKind,
    /// Tag date as shown.
    pub date: String,
    /// The pinned version.
    pub current: bool,
    /// A newer major version than the pin.
    pub new_major: bool,
    /// Already in the download cache.
    pub downloaded: bool,
}

/// Kind of a version in the picker (§8.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VersionKind {
    /// A stable semantic version.
    #[default]
    Stable,
    /// A pre-release.
    PreRelease,
    /// Another tag, pinned as a pseudo-version of this commit.
    OtherTag {
        /// Short commit.
        commit: String,
    },
}

/// Accessible label of a version option.
pub fn version_option(o: &VersionOptionFacts) -> String {
    let kind = match &o.kind {
        VersionKind::Stable => "stable".to_owned(),
        VersionKind::PreRelease => "pre-release".to_owned(),
        VersionKind::OtherTag { commit } => format!("other tag saved as commit {commit}"),
    };
    let mut text = format!("{}, {kind}, {}", o.version, o.date);
    if o.current {
        text.push_str(", current");
    }
    if o.new_major {
        text.push_str(", new major");
    }
    if o.downloaded {
        text.push_str(", downloaded");
    }
    text
}

/// Section header in the picker: `Pre-releases, {n}`.
pub fn version_section(title: &str, n: usize) -> String {
    format!("{title}, {n}")
}

/// Add Skills checkbox: `{name}, {description}, {folder}`.
pub fn add_skill_checkbox(name: &str, description: &str, folder: &str) -> String {
    format!("{name}, {description}, {folder}")
}

/// The hooks checkbox (§16.2).
pub fn hooks_checkbox(repo: &str) -> String {
    format!("Sync {repo} after git checkout and git pull")
}

/// Checked state of a checkbox, including the hooks checkbox's *mixed*
/// (partly installed) state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    /// Checked.
    Checked,
    /// Unchecked.
    Unchecked,
    /// Partly (`–`).
    Mixed,
}

impl CheckState {
    /// The state as a screen reader would say it.
    pub fn spoken(self) -> &'static str {
        match self {
            CheckState::Checked => "checked",
            CheckState::Unchecked => "unchecked",
            CheckState::Mixed => "mixed",
        }
    }
}

/// Icon-only controls (§13.5): their label, and the tooltip that shows it
/// now (§13.4 "Visible equivalents").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconButton {
    /// Title-bar sidebar toggle, sidebar shown.
    HideSidebar,
    /// Title-bar sidebar toggle, sidebar hidden.
    ShowSidebar,
    /// Title-bar inspector toggle, inspector shown.
    HideInspector,
    /// Title-bar inspector toggle, inspector hidden.
    ShowInspector,
    /// Title-bar inspector toggle with a selection and the inspector hidden
    /// or closed (decision 25).
    ShowInspectorFor(String),
    /// Title-bar inspector toggle while the slide-over is open.
    CloseInspector,
    /// A row's or the inspector's `⋯`.
    MoreActions(String),
    /// The Activity button.
    Activity {
        /// Operations running.
        running: usize,
        /// The last sync failed.
        failed: bool,
    },
    /// Copy the Git URL (inspector).
    CopyGitUrl,
    /// Close the diff pane (review).
    CloseDiff,
    /// Add a repository (sidebar).
    AddRepository,
    /// Close (inspector, popovers).
    Close,
}

impl IconButton {
    /// Accessible label.
    pub fn label(&self) -> String {
        match self {
            IconButton::HideSidebar => "Hide Sidebar".to_owned(),
            IconButton::ShowSidebar => "Show Sidebar".to_owned(),
            IconButton::HideInspector => "Hide Inspector".to_owned(),
            IconButton::ShowInspector => "Show Inspector".to_owned(),
            IconButton::ShowInspectorFor(name) => format!("Show Inspector for \"{name}\""),
            IconButton::CloseInspector => "Close Inspector".to_owned(),
            IconButton::MoreActions(name) => format!("More actions for {name}"),
            IconButton::Activity { running, failed } => {
                if *running > 0 {
                    format!("Activity, {running} running")
                } else if *failed {
                    "Activity, last sync failed".to_owned()
                } else {
                    "Activity".to_owned()
                }
            }
            IconButton::CopyGitUrl => "Copy Git URL".to_owned(),
            IconButton::CloseDiff => "Close Diff".to_owned(),
            IconButton::AddRepository => "Add Repository".to_owned(),
            IconButton::Close => "Close".to_owned(),
        }
    }

    /// The shortcut shown after the label in the tooltip (§13.1).
    pub fn shortcut(&self) -> Option<&'static str> {
        match self {
            IconButton::HideSidebar | IconButton::ShowSidebar => Some("⌃⌘S"),
            IconButton::HideInspector
            | IconButton::ShowInspector
            | IconButton::ShowInspectorFor(_)
            | IconButton::CloseInspector => Some("⌘I"),
            IconButton::AddRepository => Some("⌘O"),
            IconButton::MoreActions(_)
            | IconButton::Activity { .. }
            | IconButton::CopyGitUrl
            | IconButton::CloseDiff
            | IconButton::Close => None,
        }
    }

    /// Tooltip: the label plus its shortcut.
    pub fn tooltip(&self) -> String {
        match self.shortcut() {
            Some(s) => format!("{} ({s})", self.label()),
            None => self.label(),
        }
    }

    /// The toggle is pressed (sidebar or inspector shown).
    pub fn pressed(&self) -> Option<bool> {
        match self {
            IconButton::HideSidebar | IconButton::HideInspector | IconButton::CloseInspector => {
                Some(true)
            }
            IconButton::ShowSidebar
            | IconButton::ShowInspector
            | IconButton::ShowInspectorFor(_) => Some(false),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Announcements (§13.5 "Announcements")

/// What an announcement is about. A newer announcement of the same kind
/// replaces a queued older one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnnounceKind {
    /// A sync the user asked for finished, or a sync failed.
    Sync,
    /// An edit was applied (the toast text) or other toasts.
    Toast,
    /// Undo / redo.
    UndoRedo,
    /// Filter results settled.
    Filter,
    /// The agent tab changed.
    Agent,
    /// Teammate preview started or stopped.
    Preview,
    /// Offline / back online.
    Connectivity,
    /// A checksum was trusted.
    Trust,
    /// An inline error appeared in a sheet.
    SheetError,
    /// A lookup in a sheet finished.
    SheetLookup,
    /// Git hooks toggled.
    Hooks,
    /// Pane shown / hidden, divider value after keyboard resizing (§4.1.4).
    Panes,
}

/// One announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    /// Kind.
    pub kind: AnnounceKind,
    /// Text.
    pub text: String,
    /// Assertive (interrupts); otherwise polite.
    pub assertive: bool,
}

/// Minimum time between two announcements.
pub const ANNOUNCE_GAP: Duration = Duration::from_millis(300);

/// Paces announcements: at most one per [`ANNOUNCE_GAP`]; a newer one of
/// the same kind replaces a queued older one; assertive ones go first.
#[derive(Debug, Default)]
pub struct Announcer {
    queue: Vec<Announcement>,
    last: Option<Instant>,
    /// Delivered announcements, oldest first (what a screen reader would
    /// have spoken; GPUI 0.2.2 has nowhere to send them).
    pub spoken: Vec<Announcement>,
}

impl Announcer {
    /// Queues an announcement and delivers what is due. Returns how long to
    /// wait before calling [`Announcer::drain`] again, if anything is left.
    pub fn push(&mut self, a: Announcement, now: Instant) -> Option<Duration> {
        self.queue.retain(|q| q.kind != a.kind);
        if a.assertive {
            let at = self.queue.iter().take_while(|q| q.assertive).count();
            self.queue.insert(at, a);
        } else {
            self.queue.push(a);
        }
        self.drain(now)
    }

    /// Delivers the next announcement if [`ANNOUNCE_GAP`] has passed since
    /// the last one. Returns the wait before the next one, if any is left.
    pub fn drain(&mut self, now: Instant) -> Option<Duration> {
        if self.queue.is_empty() {
            return None;
        }
        if let Some(last) = self.last {
            let since = now.saturating_duration_since(last);
            if since < ANNOUNCE_GAP {
                return Some(ANNOUNCE_GAP - since);
            }
        }
        let next = self.queue.remove(0);
        self.spoken.push(next);
        self.last = Some(now);
        (!self.queue.is_empty()).then_some(ANNOUNCE_GAP)
    }

    /// Announcements waiting for their turn.
    pub fn queued(&self) -> &[Announcement] {
        &self.queue
    }

    /// Texts delivered so far (tests).
    pub fn spoken_texts(&self) -> Vec<String> {
        self.spoken.iter().map(|a| a.text.clone()).collect()
    }
}

// Announcement texts. Each function returns the exact §13.5 string.

/// A sync the user asked for finished.
pub fn synced(repo: &str) -> String {
    format!("Synced {repo}.")
}

/// A whole sync failed (assertive).
pub fn sync_failed(repo: &str, short_reason: &str) -> String {
    format!("Couldn't sync {repo}. {short_reason}")
}

/// Some skills couldn't be put in place (assertive).
pub fn sync_partly_failed(repo: &str, skills: usize) -> String {
    format!(
        "{} couldn't be put in place in {repo}.",
        format::plural(skills, "skill", "skills")
    )
}

/// Undo.
pub fn undid(label: &str) -> String {
    format!("Undid: {label}.")
}

/// Redo.
pub fn redid(label: &str) -> String {
    format!("Redid: {label}.")
}

/// Filter results settled.
pub fn filter_results(n: usize) -> String {
    if n == 0 {
        "No skills match.".to_owned()
    } else {
        format!("{} shown.", format::plural(n, "skill", "skills"))
    }
}

/// The agent tab changed. `repo` is `None` in Me everywhere.
pub fn agent_changed(agent: &str, loaded: usize, repo: Option<&str>) -> String {
    match repo {
        Some(repo) => format!(
            "{agent}. Loads {} in {repo}.",
            format::plural(loaded, "skill", "skills")
        ),
        None => format!(
            "{agent}. Loads {} in every repository.",
            format::plural(loaded, "skill", "skills")
        ),
    }
}

/// Teammate preview started.
pub fn preview_started(agent: &str) -> String {
    format!("Previewing what a teammate's {agent} sees.")
}

/// Teammate preview stopped.
pub const PREVIEW_STOPPED: &str = "Preview stopped.";

/// Went offline.
pub const OFFLINE: &str = "You're offline. Skills already downloaded still work.";

/// Back online.
pub const ONLINE: &str = "Back online.";

/// A checksum was trusted.
pub fn trusted(source: &str, version: &str, still_waiting: usize) -> String {
    let rest = match still_waiting {
        1 => "1 source still waits.".to_owned(),
        n => format!("{n} sources still wait."),
    };
    format!("Recorded the checksum for {source} {version}. {rest}")
}

/// A lookup in a sheet found versions.
pub fn found_versions(n: usize) -> String {
    format!("Found {}.", format::plural(n, "version", "versions"))
}

/// A lookup in a sheet found skills.
pub fn found_skills(n: usize) -> String {
    format!("Found {}.", format::plural(n, "skill", "skills"))
}

/// A review is ready.
pub fn comparison_ready(n: usize) -> String {
    match n {
        1 => "Comparison ready: 1 skill changes.".to_owned(),
        n => format!("Comparison ready: {n} skills change."),
    }
}

/// Hooks installed.
pub fn hooks_installed(repo: &str) -> String {
    format!("Git hooks installed in {repo}.")
}

/// Hooks removed.
pub fn hooks_removed(repo: &str) -> String {
    format!("Git hooks removed from {repo}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_match_the_contract() {
        // Checklist 124.
        assert_eq!(
            skill_row(
                "notes",
                "hidden, Claude Code uses the one from Me everywhere",
                "Team",
                Some("acme/tools v1.2.0")
            ),
            "notes, hidden, Claude Code uses the one from Me everywhere, Team, acme/tools v1.2.0"
        );
        assert_eq!(
            skill_row("review", "loaded", "Team", Some("acme/tools v1.2.0")),
            "review, loaded, Team, acme/tools v1.2.0"
        );
        assert_eq!(
            agent_tab("Claude Code", 7, false),
            "Claude Code, loads 7 skills"
        );
        assert_eq!(
            agent_tab("Codex", 1, true),
            "Codex, loads 1 skill, needs attention"
        );
        assert_eq!(
            group_header(GroupKind::Team, 7, 1, 0),
            "Team, 7 loaded, 1 not loaded"
        );
        assert_eq!(
            group_header(GroupKind::OnlyMe, 2, 0, 0),
            "Only me here, 2 loaded"
        );
        assert_eq!(
            group_header(GroupKind::CantInspect, 0, 0, 3),
            "Can't be inspected, 3 places"
        );
        assert_eq!(
            sidebar_row("api-server", Some("1 needs attention: Codex 1")),
            "api-server, 1 needs attention: Codex 1"
        );
        assert_eq!(sidebar_row("Me everywhere", None), "Me everywhere");
        assert_eq!(
            version_option(&VersionOptionFacts {
                version: "v1.2.0".into(),
                kind: VersionKind::Stable,
                date: "Mar 3, 2026".into(),
                current: true,
                new_major: false,
                downloaded: true,
            }),
            "v1.2.0, stable, Mar 3, 2026, current, downloaded"
        );
        assert_eq!(
            version_option(&VersionOptionFacts {
                version: "nightly".into(),
                kind: VersionKind::OtherTag {
                    commit: "3f2a1c9".into()
                },
                date: "Mar 4, 2026".into(),
                current: false,
                new_major: false,
                downloaded: false,
            }),
            "nightly, other tag saved as commit 3f2a1c9, Mar 4, 2026"
        );
        assert_eq!(
            version_option(&VersionOptionFacts {
                version: "v2.0.0-rc.1".into(),
                kind: VersionKind::PreRelease,
                date: "Apr 1, 2026".into(),
                current: false,
                new_major: true,
                downloaded: false,
            }),
            "v2.0.0-rc.1, pre-release, Apr 1, 2026, new major"
        );
        assert_eq!(version_section("Pre-releases", 4), "Pre-releases, 4");
        assert_eq!(
            hooks_checkbox("product"),
            "Sync product after git checkout and git pull"
        );
        assert_eq!(CheckState::Mixed.spoken(), "mixed");
        assert_eq!(
            add_skill_checkbox("review", "Reviews diffs", "skills/review"),
            "review, Reviews diffs, skills/review"
        );
    }

    #[test]
    fn icon_buttons_label_and_tooltip() {
        // Checklist 124 (every icon-only button) and 126 (tooltip = label
        // plus shortcut).
        let cases: Vec<(IconButton, &str, &str)> = vec![
            (
                IconButton::HideSidebar,
                "Hide Sidebar",
                "Hide Sidebar (⌃⌘S)",
            ),
            (
                IconButton::ShowSidebar,
                "Show Sidebar",
                "Show Sidebar (⌃⌘S)",
            ),
            (
                IconButton::HideInspector,
                "Hide Inspector",
                "Hide Inspector (⌘I)",
            ),
            (
                IconButton::ShowInspector,
                "Show Inspector",
                "Show Inspector (⌘I)",
            ),
            (
                IconButton::ShowInspectorFor("review".into()),
                "Show Inspector for \"review\"",
                "Show Inspector for \"review\" (⌘I)",
            ),
            (
                IconButton::CloseInspector,
                "Close Inspector",
                "Close Inspector (⌘I)",
            ),
            (
                IconButton::MoreActions("review".into()),
                "More actions for review",
                "More actions for review",
            ),
            (
                IconButton::Activity {
                    running: 2,
                    failed: false,
                },
                "Activity, 2 running",
                "Activity, 2 running",
            ),
            (
                IconButton::Activity {
                    running: 0,
                    failed: true,
                },
                "Activity, last sync failed",
                "Activity, last sync failed",
            ),
            (
                IconButton::Activity {
                    running: 0,
                    failed: false,
                },
                "Activity",
                "Activity",
            ),
            (IconButton::CopyGitUrl, "Copy Git URL", "Copy Git URL"),
            (IconButton::CloseDiff, "Close Diff", "Close Diff"),
            (
                IconButton::AddRepository,
                "Add Repository",
                "Add Repository (⌘O)",
            ),
            (IconButton::Close, "Close", "Close"),
        ];
        for (button, label, tooltip) in cases {
            assert_eq!(button.label(), label);
            assert_eq!(button.tooltip(), tooltip);
        }
        assert_eq!(IconButton::HideSidebar.pressed(), Some(true));
        assert_eq!(IconButton::ShowInspector.pressed(), Some(false));
    }

    fn a(kind: AnnounceKind, text: &str) -> Announcement {
        Announcement {
            kind,
            text: text.to_owned(),
            assertive: false,
        }
    }

    #[test]
    fn announcer_paces_and_replaces() {
        // Checklist 125: at most one per 300 ms; a newer one of the same
        // kind replaces a queued older one.
        let t0 = Instant::now();
        let mut q = Announcer::default();
        assert_eq!(q.push(a(AnnounceKind::Filter, "3 skills shown."), t0), None);
        assert_eq!(q.spoken_texts(), ["3 skills shown."]);
        // 100 ms later: queued, not spoken.
        let wait = q.push(
            a(AnnounceKind::Filter, "2 skills shown."),
            t0 + Duration::from_millis(100),
        );
        assert_eq!(wait, Some(Duration::from_millis(200)));
        // A newer filter result replaces the queued one.
        q.push(
            a(AnnounceKind::Filter, "No skills match."),
            t0 + Duration::from_millis(150),
        );
        q.push(
            a(AnnounceKind::Agent, "Codex. Loads 2 skills in product."),
            t0 + Duration::from_millis(160),
        );
        assert_eq!(q.queued().len(), 2);
        // Still within 300 ms of the first: nothing new.
        q.drain(t0 + Duration::from_millis(299));
        assert_eq!(q.spoken.len(), 1);
        q.drain(t0 + Duration::from_millis(300));
        q.drain(t0 + Duration::from_millis(400));
        assert_eq!(
            q.spoken_texts(),
            ["3 skills shown.", "No skills match."],
            "only one per 300 ms"
        );
        q.drain(t0 + Duration::from_millis(600));
        assert_eq!(
            q.spoken_texts(),
            [
                "3 skills shown.",
                "No skills match.",
                "Codex. Loads 2 skills in product."
            ]
        );
        // Assertive ones jump the polite queue.
        let t1 = t0 + Duration::from_secs(5);
        q.push(a(AnnounceKind::Filter, "1 skill shown."), t1);
        q.push(a(AnnounceKind::Agent, "Codex."), t1);
        q.push(
            Announcement {
                kind: AnnounceKind::Sync,
                text: "Couldn't sync product. Git couldn't reach example.com.".into(),
                assertive: true,
            },
            t1,
        );
        q.drain(t1 + ANNOUNCE_GAP);
        assert_eq!(
            q.spoken.last().unwrap().text,
            "Couldn't sync product. Git couldn't reach example.com."
        );
    }

    #[test]
    fn announcement_texts() {
        // Checklist 125: the exact §13.5 strings.
        assert_eq!(synced("product"), "Synced product.");
        assert_eq!(
            sync_failed("product", "Git couldn't reach example.com."),
            "Couldn't sync product. Git couldn't reach example.com."
        );
        assert_eq!(
            sync_partly_failed("product", 2),
            "2 skills couldn't be put in place in product."
        );
        assert_eq!(undid("Add review to Team"), "Undid: Add review to Team.");
        assert_eq!(redid("Add review to Team"), "Redid: Add review to Team.");
        assert_eq!(filter_results(3), "3 skills shown.");
        assert_eq!(filter_results(1), "1 skill shown.");
        assert_eq!(filter_results(0), "No skills match.");
        assert_eq!(
            agent_changed("Codex", 4, Some("product")),
            "Codex. Loads 4 skills in product."
        );
        assert_eq!(
            preview_started("Claude Code"),
            "Previewing what a teammate's Claude Code sees."
        );
        assert_eq!(PREVIEW_STOPPED, "Preview stopped.");
        assert_eq!(
            OFFLINE,
            "You're offline. Skills already downloaded still work."
        );
        assert_eq!(ONLINE, "Back online.");
        assert_eq!(
            trusted("acme/tools", "v1.0.0", 2),
            "Recorded the checksum for acme/tools v1.0.0. 2 sources still wait."
        );
        assert_eq!(
            trusted("acme/tools", "v1.0.0", 1),
            "Recorded the checksum for acme/tools v1.0.0. 1 source still waits."
        );
        assert_eq!(found_versions(12), "Found 12 versions.");
        assert_eq!(found_skills(3), "Found 3 skills.");
        assert_eq!(comparison_ready(2), "Comparison ready: 2 skills change.");
        assert_eq!(
            hooks_installed("product"),
            "Git hooks installed in product."
        );
        assert_eq!(hooks_removed("product"), "Git hooks removed from product.");
    }
}
