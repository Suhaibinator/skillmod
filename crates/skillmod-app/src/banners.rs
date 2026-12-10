//! Workspace and checksum banners (spec §9.1, §9.5): pure view models built
//! from core's per-source sync results and untrusted sources. Rendering is
//! in `ui.rs`.

use skillmod_core::ErrorReport;
use skillmod_core::store::Layer;

use crate::format;
use crate::gitcopy::{self, Context, NextStep};
use crate::model::{is_missing_checksum, short_reason_url};

/// One source that failed in the last sync, with what the banner needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedSource {
    /// Repository identity.
    pub repo: String,
    /// Declared version.
    pub version: String,
    /// Layer owning the declaration.
    pub owner: Layer,
    /// Core's error.
    pub error: ErrorReport,
    /// Its Git URL, when declared.
    pub url: Option<String>,
    /// Skills affected (names).
    pub names: Vec<String>,
}

impl FailedSource {
    /// From core's persisted per-source failure.
    pub fn from_core(
        f: &skillmod_core::status::SourceFailure,
        url: Option<String>,
        names: Vec<String>,
    ) -> Self {
        FailedSource {
            repo: f.repo.to_string(),
            version: f.version.to_string(),
            owner: f.owner,
            error: f.error.clone(),
            url,
            names,
        }
    }

    /// True when the source couldn't be reached (core's offline outcome).
    pub fn unreachable(&self) -> bool {
        use skillmod_core::ErrorKind;
        self.error.kind == ErrorKind::Offline
            || (self.error.kind == ErrorKind::Network && self.error.retryable)
    }
}

/// One line of *Sync partly failed*.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialLine {
    /// Repository identity.
    pub repo: String,
    /// `{source} {version} — {short reason}`.
    pub text: String,
    /// Affected skill names (secondary).
    pub names: String,
    /// The reason's first next step.
    pub step: Option<NextStep>,
    /// The URL (for Copy Command, Change Git URL…).
    pub url: Option<String>,
}

/// *Sync partly failed* (§9.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialBanner {
    /// `{k} skills couldn't be put in place. Everything else is in place.`
    pub title: String,
    /// At most 3 lines.
    pub lines: Vec<PartialLine>,
    /// `and {n} more sources · Details…`.
    pub more: Option<String>,
    /// Names of every affected skill (`Show Affected Skills`).
    pub affected: Vec<String>,
}

/// Builds *Sync partly failed*. Missing team checksums (they have their own
/// banner, §9.5) and sources waiting for a connection while offline are
/// left out.
pub fn partial_banner(
    failures: &[FailedSource],
    user_scope: bool,
    offline: bool,
) -> Option<PartialBanner> {
    let shown: Vec<&FailedSource> = failures
        .iter()
        .filter(|f| !is_missing_checksum(&f.error))
        .filter(|f| !(offline && f.unreachable()))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let mut affected: Vec<String> = Vec::new();
    for f in &shown {
        for n in &f.names {
            if !affected.contains(n) {
                affected.push(n.clone());
            }
        }
    }
    let k = affected.len().max(shown.len());
    let title = if user_scope {
        format!("{k} of your skills couldn't be put in place. Everything else is in place.")
    } else if k == 1 {
        "1 skill couldn't be put in place. Everything else is in place.".to_owned()
    } else {
        format!("{k} skills couldn't be put in place. Everything else is in place.")
    };
    let lines = shown
        .iter()
        .take(3)
        .map(|f| {
            let source = format::short_source(&f.repo);
            let reason = short_reason_url(&f.error, f.url.as_deref());
            let step = f.url.as_deref().and_then(|url| {
                gitcopy::for_report(&f.error, url, &source, "Syncing", Context::Source)
                    .and_then(|c| c.steps.into_iter().next())
            });
            PartialLine {
                repo: f.repo.clone(),
                text: format!("{source} {} — {reason}", format::version_str(&f.version)),
                names: f.names.join(", "),
                step,
                url: f.url.clone(),
            }
        })
        .collect();
    let more =
        (shown.len() > 3).then(|| format!("and {} more sources · Details…", shown.len() - 3));
    Some(PartialBanner {
        title,
        lines,
        more,
        affected,
    })
}

/// The long reason for a source's sync failure (status card, Details),
/// with the team-access sentence for team sources (§9.6 first bullet).
pub fn long_reason(f: &FailedSource) -> String {
    let source = format::short_source(&f.repo);
    let Some(url) = f.url.as_deref() else {
        return short_reason_url(&f.error, None);
    };
    match gitcopy::for_report(&f.error, url, &source, "Syncing", Context::Source) {
        Some(c) => {
            let mut text = if c.inline.is_empty() {
                c.short
            } else {
                c.inline
            };
            if f.owner == Layer::Repository
                && let Some(suffix) = gitcopy::team_access_suffix(c.kind, &f.names)
            {
                text.push(' ');
                text.push_str(&suffix);
            }
            text
        }
        None => short_reason_url(&f.error, Some(url)),
    }
}

/// The *Offline* banner (§9.1): the line, and the second line when skills
/// here wait for a connection.
pub fn offline_banner(waiting: usize) -> (String, Option<String>) {
    (
        "You're offline. Skills already downloaded still work. Adding skills, checking for updates, and new versions need a connection.".to_owned(),
        (waiting > 0).then(|| {
            if waiting == 1 {
                "1 skill here isn't in place yet because it hasn't been downloaded. Skillmod places it when you're back online.".to_owned()
            } else {
                format!(
                    "{waiting} skills here aren't in place yet because they haven't been downloaded. Skillmod places them when you're back online."
                )
            }
        }),
    )
}

/// Header and sidebar text while offline (§4.3).
pub fn offline_header(waiting: usize) -> String {
    if waiting == 1 {
        "Offline — 1 skill waits for a connection".to_owned()
    } else {
        format!("Offline — {waiting} skills wait for a connection")
    }
}

/// The toast when the connection returns (§9.1).
pub fn back_online_toast(n: usize) -> String {
    if n == 1 {
        "You're back online. Syncing 1 repository that was waiting.".to_owned()
    } else {
        format!("You're back online. Syncing {n} repositories that were waiting.")
    }
}

/// A team source waiting for the user's OK (§9.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingSource {
    /// Identity.
    pub repo: String,
    /// Declared version.
    pub version: String,
    /// Git URL.
    pub url: String,
    /// Skills waiting on it.
    pub names: Vec<String>,
}

/// *Team checksums missing* (§9.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumBanner {
    /// Title line.
    pub title: String,
    /// `Usually someone forgot to commit skill.sum.`
    pub second: String,
    /// One line per source: (repo, `{source} {version}`, names).
    pub lines: Vec<(String, String, String)>,
    /// Lines beyond 4 (`Show {m} more`).
    pub hidden: usize,
    /// The `Ask a Teammate` message.
    pub message: String,
}

/// Builds the checksum banner; `expanded` is `Show {m} more`.
pub fn checksum_banner(
    repo_name: &str,
    sources: &[WaitingSource],
    expanded: bool,
) -> Option<ChecksumBanner> {
    if sources.is_empty() {
        return None;
    }
    let n: usize = sources.iter().map(|s| s.names.len().max(1)).sum();
    let label = |s: &WaitingSource| {
        format!(
            "{} {}",
            format::short_source(&s.repo),
            format::version_str(&s.version)
        )
    };
    let title = if sources.len() == 1 {
        format!(
            "{} {} aren't in place: skill.sum has no checksum for {}.",
            n,
            if n == 1 { "team skill" } else { "team skills" },
            label(&sources[0])
        )
    } else {
        format!(
            "{n} team skills aren't in place: skill.sum has no checksum for {} sources.",
            sources.len()
        )
    };
    let title = if n == 1 && sources.len() == 1 {
        title.replacen("aren't", "isn't", 1)
    } else {
        title
    };
    let limit = if expanded { sources.len() } else { 4 };
    let lines = sources
        .iter()
        .take(limit)
        .map(|s| (s.repo.clone(), label(s), s.names.join(", ")))
        .collect();
    Some(ChecksumBanner {
        title,
        second: "Usually someone forgot to commit skill.sum.".to_owned(),
        lines,
        hidden: sources.len().saturating_sub(limit),
        message: format!(
            "skill.sum in {repo_name} is missing checksums for {}. Could you run skillmod sync and commit skill.sum?",
            sources.iter().map(label).collect::<Vec<_>>().join(", ")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use skillmod_core::ErrorKind;

    fn failed(repo: &str, kind: ErrorKind, retryable: bool, names: &[&str]) -> FailedSource {
        FailedSource {
            repo: repo.to_owned(),
            version: "v1.0.0".to_owned(),
            owner: Layer::Repository,
            error: ErrorReport {
                kind,
                message: "x".to_owned(),
                layer: None,
                path: None,
                repo: Some(repo.to_owned()),
                retryable,
                hint: None,
                git: match kind {
                    ErrorKind::NotFound => Some(skillmod_core::GitAccess::RepositoryNotFound),
                    ErrorKind::Network if retryable => Some(skillmod_core::GitAccess::Unreachable),
                    _ => None,
                },
            },
            url: Some(format!("https://{repo}.git")),
            names: names.iter().map(|n| n.to_string()).collect(),
        }
    }

    /// Checklist 114: one line per source with its reason, names, and
    /// step; three at most, then `and {n} more sources · Details…`.
    #[test]
    fn partial_banner_lines_and_overflow() {
        let two = vec![
            failed(
                "github.com/acme/tools",
                ErrorKind::Network,
                true,
                &["review", "lint"],
            ),
            failed(
                "github.com/plat/skills",
                ErrorKind::NotFound,
                false,
                &["oncall"],
            ),
        ];
        let b = partial_banner(&two, false, false).unwrap();
        assert_eq!(
            b.title,
            "3 skills couldn't be put in place. Everything else is in place."
        );
        assert_eq!(b.lines.len(), 2);
        assert_eq!(
            b.lines[0].text,
            "acme/tools v1.0.0 — Can't reach github.com."
        );
        assert_eq!(b.lines[0].names, "review, lint");
        assert_eq!(b.lines[0].step, Some(NextStep::TryAgain));
        assert_eq!(
            b.lines[1].text,
            "plat/skills v1.0.0 — No repository at https://github.com/plat/skills.git."
        );
        assert_eq!(b.lines[1].step, Some(NextStep::ChangeGitUrl));
        assert!(b.more.is_none());
        let mut four = two.clone();
        four.push(failed("github.com/a/b", ErrorKind::Auth, false, &["x"]));
        four.push(failed("github.com/c/d", ErrorKind::Auth, false, &["y"]));
        let b = partial_banner(&four, false, false).unwrap();
        assert_eq!(b.lines.len(), 3);
        assert_eq!(b.more.as_deref(), Some("and 1 more sources · Details…"));
        assert_eq!(b.affected, vec!["review", "lint", "oncall", "x", "y"]);
    }

    /// Checklist 114/115: waiting-for-OK and offline sources never show.
    #[test]
    fn partial_banner_skips_waiting_for_ok_and_offline() {
        let mut checksum = failed("github.com/acme/tools", ErrorKind::Checksum, false, &["r"]);
        checksum.error.layer = Some(Layer::Repository);
        assert!(partial_banner(&[checksum], false, false).is_none());
        let unreachable = failed("github.com/acme/tools", ErrorKind::Network, true, &["r"]);
        assert!(partial_banner(std::slice::from_ref(&unreachable), false, true).is_none());
        // One unreachable host while online is *can't reach host*.
        assert!(partial_banner(&[unreachable], false, false).is_some());
    }

    /// Checklist 37/99: the team long form ends with the access sentence.
    #[test]
    fn long_reason_for_team_sources() {
        let f = failed("github.com/acme/tools", ErrorKind::Auth, false, &["review"]);
        let text = long_reason(&f);
        assert!(text.starts_with("Git's saved sign-in for github.com was refused."));
        assert!(text.ends_with(
            "If you think you should have access, ask whoever added it to skill.mod. Affected skills: review."
        ));
    }

    #[test]
    fn offline_copy() {
        let (line, second) = offline_banner(2);
        assert_eq!(
            line,
            "You're offline. Skills already downloaded still work. Adding skills, checking for updates, and new versions need a connection."
        );
        assert_eq!(
            second.unwrap(),
            "2 skills here aren't in place yet because they haven't been downloaded. Skillmod places them when you're back online."
        );
        assert_eq!(
            offline_header(3),
            "Offline — 3 skills wait for a connection"
        );
        assert_eq!(
            back_online_toast(2),
            "You're back online. Syncing 2 repositories that were waiting."
        );
    }

    /// Checklist 109: one line per source, each its own; four then more.
    #[test]
    fn checksum_banner_one_line_per_source() {
        let s = |r: &str, names: &[&str]| WaitingSource {
            repo: r.to_owned(),
            version: "v1.3.0".to_owned(),
            url: String::new(),
            names: names.iter().map(|n| n.to_string()).collect(),
        };
        let b = checksum_banner(
            "product",
            &[
                s("github.com/acme/tools", &["review", "lint"]),
                s("github.com/plat/skills", &["oncall"]),
            ],
            false,
        )
        .unwrap();
        assert_eq!(
            b.title,
            "3 team skills aren't in place: skill.sum has no checksum for 2 sources."
        );
        assert_eq!(b.lines.len(), 2);
        assert_eq!(b.lines[0].1, "acme/tools v1.3.0");
        assert_eq!(b.lines[0].2, "review, lint");
        assert_eq!(
            b.message,
            "skill.sum in product is missing checksums for acme/tools v1.3.0, plat/skills v1.3.0. Could you run skillmod sync and commit skill.sum?"
        );
        let one =
            checksum_banner("product", &[s("github.com/acme/tools", &["review"])], false).unwrap();
        assert_eq!(
            one.title,
            "1 team skill isn't in place: skill.sum has no checksum for acme/tools v1.3.0."
        );
        let many: Vec<WaitingSource> = (0..6)
            .map(|i| s(&format!("x.com/a/s{i}"), &["n"]))
            .collect();
        let b = checksum_banner("product", &many, false).unwrap();
        assert_eq!((b.lines.len(), b.hidden), (4, 2));
        assert_eq!(checksum_banner("product", &many, true).unwrap().hidden, 0);
    }
}
