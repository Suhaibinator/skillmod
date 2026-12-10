//! Git access error copy (spec §9.6). Pure: maps core's error report and
//! the source's URL to the kind, short and inline text, and next steps.
//!
//! The kind comes from core's classification (`ErrorKind`, whether it is
//! retryable, and `ErrorReport::git`), never from Git's own text (§9.6 last
//! bullet). Where core can't tell two of the table's kinds apart, the more
//! general kind is used: an SSH host-key failure core can't place is
//! *other* (never *unknown SSH host*, so a changed key, which may be an
//! interception, is never shown as a first-time setup step), and an SSH
//! refusal is *SSH key refused* (an empty agent looks the same to Git).
//! One check is the app's own: a local path that doesn't exist on disk is
//! *repository not found*.

use skillmod_core::{ErrorKind, ErrorReport, GitAccess};

use crate::format;

/// One row of the §9.6 table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitErrorKind {
    /// Can't reach host.
    CantReach,
    /// Repository not found.
    NotFound,
    /// Sign-in needed (HTTPS).
    SignInNeeded,
    /// Sign-in refused (HTTPS).
    SignInRefused,
    /// SSH key not loaded.
    SshKeyNotLoaded,
    /// SSH key refused.
    SshKeyRefused,
    /// Unknown SSH host.
    UnknownHost,
    /// SSH host key changed.
    HostKeyChanged,
    /// Offline.
    Offline,
    /// Other Git failure.
    Other,
}

/// A next-step button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NextStep {
    /// `Try Again`.
    TryAgain,
    /// `Edit URL` (sheets).
    EditUrl,
    /// `Change Git URL…` (sources and sync).
    ChangeGitUrl,
    /// `Copy Command` with the exact command.
    CopyCommand(String),
    /// `Copy Details`.
    CopyDetails,
}

impl NextStep {
    /// Button label.
    pub fn label(&self) -> &'static str {
        match self {
            NextStep::TryAgain => "Try Again",
            NextStep::EditUrl => "Edit URL",
            NextStep::ChangeGitUrl => "Change Git URL…",
            NextStep::CopyCommand(_) => "Copy Command",
            NextStep::CopyDetails => "Copy Details",
        }
    }
}

/// Where the error is shown (the next steps differ, §9.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// Inline under a sheet field.
    Sheet,
    /// A source card, a sync failure, a banner.
    Source,
}

/// The parts of a URL the copy needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlParts {
    /// The URL as given.
    pub url: String,
    /// Host (`github.com`), or the path for local sources.
    pub host: String,
    /// SSH user (`git`) for SSH URLs.
    pub ssh_user: Option<String>,
    /// A local path or `file://` URL.
    pub local: bool,
}

/// Splits a Git URL into host, SSH user, and kind.
pub fn url_parts(url: &str) -> UrlParts {
    let url = url.trim();
    let local = url.starts_with("file://") || url.starts_with('/') || url.starts_with('~');
    if local {
        return UrlParts {
            url: url.to_owned(),
            host: url.trim_start_matches("file://").to_owned(),
            ssh_user: None,
            local: true,
        };
    }
    if let Some(rest) = url.strip_prefix("ssh://") {
        let (user, rest) = match rest.split_once('@') {
            Some((u, r)) => (Some(u.to_owned()), r),
            None => (None, rest),
        };
        let host = rest.split(['/', ':']).next().unwrap_or(rest).to_owned();
        return UrlParts {
            url: url.to_owned(),
            host,
            ssh_user: Some(user.unwrap_or_else(|| "git".to_owned())),
            local: false,
        };
    }
    if let Some((user, rest)) = url.split_once('@')
        && !user.contains('/')
        && !user.contains(':')
        && let Some((host, _)) = rest.split_once(':')
    {
        // scp-like `git@github.com:acme/tools.git`.
        return UrlParts {
            url: url.to_owned(),
            host: host.to_owned(),
            ssh_user: Some(user.to_owned()),
            local: false,
        };
    }
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    UrlParts {
        url: url.to_owned(),
        host: rest.split(['/', ':']).next().unwrap_or(rest).to_owned(),
        ssh_user: None,
        local: false,
    }
}

/// The §9.6 kind of a core error, or `None` when it isn't a Git access
/// error (checksums, projection, a missing version, …).
pub fn classify(report: &ErrorReport, url: &str) -> Option<GitErrorKind> {
    let parts = url_parts(url);
    let ssh = parts.ssh_user.is_some();
    if report.kind == ErrorKind::Offline {
        return Some(GitErrorKind::Offline);
    }
    // A local path with nothing there: not a connection problem.
    if parts.local
        && matches!(
            report.kind,
            ErrorKind::Network | ErrorKind::NotFound | ErrorKind::Auth
        )
        && !local_path(&parts.host).exists()
    {
        return Some(GitErrorKind::NotFound);
    }
    if let Some(access) = report.git {
        return Some(match access {
            GitAccess::RepositoryNotFound => GitErrorKind::NotFound,
            GitAccess::SignInNeeded if ssh => GitErrorKind::SshKeyRefused,
            GitAccess::SignInNeeded => GitErrorKind::SignInNeeded,
            GitAccess::Refused if ssh => GitErrorKind::SshKeyRefused,
            GitAccess::Refused => GitErrorKind::SignInRefused,
            GitAccess::UnknownHost => GitErrorKind::UnknownHost,
            GitAccess::HostKeyChanged => GitErrorKind::HostKeyChanged,
            GitAccess::Unreachable => GitErrorKind::CantReach,
            // Unknown or changed: the general kind (see the module notes).
            GitAccess::HostKey | GitAccess::Other => GitErrorKind::Other,
            _ => GitErrorKind::Other,
        });
    }
    // Reports without core's access kind (persisted before it existed, or
    // not from a Git command): only what the kind itself says.
    Some(match report.kind {
        ErrorKind::Auth if ssh => GitErrorKind::SshKeyRefused,
        ErrorKind::Auth => GitErrorKind::SignInRefused,
        ErrorKind::Network if report.retryable => GitErrorKind::CantReach,
        ErrorKind::Network => GitErrorKind::Other,
        _ => return None,
    })
}

/// The filesystem path of a local URL (`file://` stripped, `~` expanded).
fn local_path(path: &str) -> std::path::PathBuf {
    let path = path.trim_start_matches("file://");
    match path.strip_prefix('~') {
        Some(rest) => std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join(rest.trim_start_matches('/')),
        None => std::path::PathBuf::from(path),
    }
}

/// The copy for one Git access error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitErrorCopy {
    /// Kind.
    pub kind: GitErrorKind,
    /// Short form (rows, header, banners, Activity).
    pub short: String,
    /// Inline (long) form.
    pub inline: String,
    /// Next steps, first is the banner's one button.
    pub steps: Vec<NextStep>,
    /// Danger styling (host key changed).
    pub danger: bool,
}

/// Copy for a kind. `source` is the short name (`acme/tools`); `what` is
/// the operation for the offline form (`Adding skills`).
pub fn copy(kind: GitErrorKind, url: &str, source: &str, what: &str, ctx: Context) -> GitErrorCopy {
    let p = url_parts(url);
    let host = &p.host;
    let ls_remote = format!("git ls-remote {url}");
    let edit = match ctx {
        Context::Sheet => NextStep::EditUrl,
        Context::Source => NextStep::ChangeGitUrl,
    };
    let (short, inline, steps) = match kind {
        GitErrorKind::CantReach => (
            format!("Can't reach {host}."),
            format!(
                "Skillmod couldn't connect to {host}. Check your internet connection or VPN, then try again."
            ),
            vec![NextStep::TryAgain],
        ),
        GitErrorKind::NotFound if p.local => (
            format!("There's no Git repository at {host}."),
            format!("There's no Git repository at {host}."),
            vec![edit, NextStep::CopyDetails],
        ),
        GitErrorKind::NotFound => (
            format!("No repository at {url}."),
            format!(
                "{host} says there's no repository at {url}. Check the address for typos. If the repository is private, {host} may say this when your account can't see it: check that Git is signed in to an account that has access."
            ),
            vec![edit, NextStep::CopyDetails],
        ),
        GitErrorKind::SignInNeeded => (
            format!("{host} needs you to sign in."),
            format!(
                "Git has no saved sign-in for {host}, and Skillmod doesn't ask for passwords. Sign in once in a terminal — run the copied command and follow Git's prompts, or use your host's command-line tool — then try again."
            ),
            vec![NextStep::CopyCommand(ls_remote), NextStep::TryAgain],
        ),
        GitErrorKind::SignInRefused => (
            format!("{host} didn't accept your sign-in."),
            format!(
                "Git's saved sign-in for {host} was refused. It may have expired, or this account may not have access to {source}. Sign in again in a terminal, then try again."
            ),
            vec![NextStep::CopyCommand(ls_remote), NextStep::TryAgain],
        ),
        GitErrorKind::SshKeyNotLoaded => (
            "Your SSH key isn't loaded.".to_owned(),
            format!(
                "Git needs your SSH key to reach {host}, but the key isn't loaded in ssh-agent, and Skillmod can't ask for its passphrase. Load it in a terminal with the copied command, then try again."
            ),
            vec![
                NextStep::CopyCommand("ssh-add".to_owned()),
                NextStep::TryAgain,
            ],
        ),
        GitErrorKind::SshKeyRefused => (
            format!("{host} refused your SSH key."),
            format!(
                "{host} didn't accept the SSH keys on this computer. Check that your key is added to your {host} account, and that the account can access {source}."
            ),
            vec![NextStep::TryAgain, NextStep::CopyDetails],
        ),
        GitErrorKind::UnknownHost => (
            format!("{host} isn't a known SSH host yet."),
            format!(
                "This computer hasn't connected to {host} over SSH before, and Skillmod won't trust a new host on its own. Connect once in a terminal with the copied command and check the fingerprint it shows against {host}'s published one, then try again."
            ),
            vec![
                NextStep::CopyCommand(format!(
                    "ssh -T {}@{host}",
                    p.ssh_user.clone().unwrap_or_else(|| "git".to_owned())
                )),
                NextStep::TryAgain,
            ],
        ),
        GitErrorKind::HostKeyChanged => (
            format!("{host}'s SSH identity changed."),
            format!(
                "The key {host} presented doesn't match the one this computer saved. The host may have changed its key, or someone may be intercepting the connection. Skillmod won't connect. Check with whoever runs {host} before you change anything."
            ),
            vec![NextStep::CopyDetails],
        ),
        GitErrorKind::Offline => (
            "You're offline.".to_owned(),
            format!("{what} needs a connection."),
            Vec::new(),
        ),
        GitErrorKind::Other => (
            format!("Git couldn't reach {source}."),
            String::new(),
            vec![NextStep::CopyDetails, NextStep::TryAgain],
        ),
    };
    GitErrorCopy {
        kind,
        short,
        inline,
        steps,
        danger: kind == GitErrorKind::HostKeyChanged,
    }
}

/// Copy for a core error, if it is a Git access error. For *other*, the
/// inline form is Git's own message (first 3 lines).
pub fn for_report(
    report: &ErrorReport,
    url: &str,
    source: &str,
    what: &str,
    ctx: Context,
) -> Option<GitErrorCopy> {
    let kind = classify(report, url)?;
    let mut c = copy(kind, url, source, what, ctx);
    if kind == GitErrorKind::Other {
        c.inline = report
            .message
            .lines()
            .take(3)
            .collect::<Vec<_>>()
            .join("\n");
    }
    Some(c)
}

/// The sentence ending a team source's sync failure for kinds where access
/// may be the problem (§9.6 first bullet).
pub fn team_access_suffix(kind: GitErrorKind, names: &[String]) -> Option<String> {
    matches!(
        kind,
        GitErrorKind::NotFound | GitErrorKind::SignInRefused | GitErrorKind::SshKeyRefused
    )
    .then(|| {
        format!(
            "If you think you should have access, ask whoever added it to skill.mod. Affected skills: {}.",
            names.join(", ")
        )
    })
}

/// Short form for a report whose URL may be unknown (rows): falls back to
/// the identity's host.
pub fn short_for(report: &ErrorReport, url: Option<&str>) -> Option<String> {
    let repo = report.repo.as_deref().unwrap_or_default();
    let fallback;
    let url = match url {
        Some(u) => u,
        None => {
            fallback = format!("https://{repo}.git");
            &fallback
        }
    };
    let source = format::short_source(repo);
    for_report(report, url, &source, "This", Context::Source).map(|c| c.short)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(kind: ErrorKind, retryable: bool, git: Option<GitAccess>) -> ErrorReport {
        ErrorReport {
            kind,
            message: "fatal: x\nline 2\nline 3\nline 4".to_owned(),
            layer: None,
            path: None,
            repo: Some("github.com/acme/tools".to_owned()),
            retryable,
            hint: None,
            git,
        }
    }

    const HTTPS: &str = "https://github.com/acme/tools.git";
    const SSH: &str = "git@github.com:acme/tools.git";

    #[test]
    fn url_parts_cover_https_ssh_scp_and_local() {
        assert_eq!(url_parts(HTTPS).host, "github.com");
        assert_eq!(url_parts(HTTPS).ssh_user, None);
        let scp = url_parts(SSH);
        assert_eq!(
            (scp.host.as_str(), scp.ssh_user.as_deref()),
            ("github.com", Some("git"))
        );
        let ssh = url_parts("ssh://deploy@git.example.com:2222/acme/tools.git");
        assert_eq!(
            (ssh.host.as_str(), ssh.ssh_user.as_deref()),
            ("git.example.com", Some("deploy"))
        );
        assert!(url_parts("/srv/git/tools").local);
        assert!(url_parts("file:///srv/git/tools").local);
    }

    /// Checklist 97: not found and can't reach are different strings with
    /// different buttons.
    #[test]
    fn not_found_and_cant_reach_differ() {
        let nf = for_report(
            &report(
                ErrorKind::NotFound,
                false,
                Some(GitAccess::RepositoryNotFound),
            ),
            HTTPS,
            "acme/tools",
            "Adding skills",
            Context::Sheet,
        )
        .unwrap();
        assert_eq!(nf.kind, GitErrorKind::NotFound);
        assert_eq!(nf.short, format!("No repository at {HTTPS}."));
        assert_eq!(nf.steps[0], NextStep::EditUrl);
        let cr = for_report(
            &report(ErrorKind::Network, true, Some(GitAccess::Unreachable)),
            HTTPS,
            "acme/tools",
            "Adding skills",
            Context::Sheet,
        )
        .unwrap();
        assert_eq!(cr.short, "Can't reach github.com.");
        assert_eq!(cr.steps, vec![NextStep::TryAgain]);
        assert_ne!(nf.short, cr.short);
        // In sources and sync the edit step is Change Git URL….
        let src = copy(
            GitErrorKind::NotFound,
            HTTPS,
            "acme/tools",
            "",
            Context::Source,
        );
        assert_eq!(src.steps[0].label(), "Change Git URL…");
        // A missing version is not "repository not found".
        assert_eq!(
            classify(&report(ErrorKind::NotFound, false, None), HTTPS),
            None
        );
    }

    /// Checklist 98: SSH and sign-in copy with the exact commands.
    #[test]
    fn ssh_and_sign_in_copy() {
        let c = copy(
            GitErrorKind::SshKeyNotLoaded,
            SSH,
            "acme/tools",
            "",
            Context::Sheet,
        );
        assert_eq!(c.short, "Your SSH key isn't loaded.");
        assert_eq!(c.steps[0], NextStep::CopyCommand("ssh-add".to_owned()));
        let c = copy(
            GitErrorKind::UnknownHost,
            SSH,
            "acme/tools",
            "",
            Context::Sheet,
        );
        assert_eq!(c.short, "github.com isn't a known SSH host yet.");
        assert_eq!(
            c.steps[0],
            NextStep::CopyCommand("ssh -T git@github.com".to_owned())
        );
        let c = copy(
            GitErrorKind::SignInNeeded,
            HTTPS,
            "acme/tools",
            "",
            Context::Sheet,
        );
        assert_eq!(c.short, "github.com needs you to sign in.");
        assert_eq!(
            c.steps[0],
            NextStep::CopyCommand(format!("git ls-remote {HTTPS}"))
        );
        // Core's access kind, per protocol.
        let kind = |k, r, g, url| classify(&report(k, r, Some(g)), url);
        assert_eq!(
            kind(ErrorKind::Auth, false, GitAccess::SignInNeeded, HTTPS),
            Some(GitErrorKind::SignInNeeded)
        );
        assert_eq!(
            kind(ErrorKind::Auth, false, GitAccess::Refused, HTTPS),
            Some(GitErrorKind::SignInRefused)
        );
        assert_eq!(
            kind(ErrorKind::Auth, false, GitAccess::Refused, SSH),
            Some(GitErrorKind::SshKeyRefused)
        );
        assert_eq!(
            kind(ErrorKind::Network, false, GitAccess::UnknownHost, SSH),
            Some(GitErrorKind::UnknownHost)
        );
        assert_eq!(
            kind(ErrorKind::Network, false, GitAccess::HostKeyChanged, SSH),
            Some(GitErrorKind::HostKeyChanged)
        );
        // Without core's access kind, only the general kinds.
        assert_eq!(
            classify(&report(ErrorKind::Auth, false, None), SSH),
            Some(GitErrorKind::SshKeyRefused)
        );
        assert_eq!(
            classify(&report(ErrorKind::Auth, false, None), HTTPS),
            Some(GitErrorKind::SignInRefused)
        );
    }

    /// A host-key failure core can't place is never "unknown host": a
    /// changed key may be an interception, so it gets the general kind
    /// (Copy Details, Try Again), not an `ssh -T` setup command.
    #[test]
    fn unplaced_host_key_failures_are_other() {
        for git in [Some(GitAccess::HostKey), None] {
            let c = for_report(
                &report(ErrorKind::Network, false, git),
                SSH,
                "acme/tools",
                "",
                Context::Source,
            )
            .unwrap();
            assert_eq!(c.kind, GitErrorKind::Other, "{git:?}");
            assert!(
                !c.steps
                    .iter()
                    .any(|s| matches!(s, NextStep::CopyCommand(_))),
                "{:?}",
                c.steps
            );
        }
    }

    /// Not found comes from core's access kind, not from hint wording.
    #[test]
    fn not_found_needs_core_s_access_kind() {
        let mut r = report(ErrorKind::NotFound, false, None);
        r.hint = Some("check the Git URL".to_owned());
        assert_eq!(classify(&r, HTTPS), None);
        let r = report(
            ErrorKind::NotFound,
            false,
            Some(GitAccess::RepositoryNotFound),
        );
        assert_eq!(classify(&r, HTTPS), Some(GitErrorKind::NotFound));
    }

    /// A local path that doesn't exist is "no Git repository", whatever
    /// core called the failure.
    #[test]
    fn a_missing_local_path_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nowhere");
        let missing = missing.to_string_lossy();
        for (kind, retryable, git) in [
            (ErrorKind::Network, true, Some(GitAccess::Other)),
            (ErrorKind::Network, true, None),
            (
                ErrorKind::NotFound,
                false,
                Some(GitAccess::RepositoryNotFound),
            ),
        ] {
            let c = for_report(
                &report(kind, retryable, git),
                &missing,
                "nowhere",
                "",
                Context::Sheet,
            )
            .unwrap();
            assert_eq!(c.kind, GitErrorKind::NotFound);
            assert_eq!(c.short, format!("There's no Git repository at {missing}."));
            assert_eq!(c.steps[0], NextStep::EditUrl);
        }
        // An existing folder that fails for another reason keeps its kind.
        let here = dir.path().to_string_lossy();
        assert_eq!(
            classify(&report(ErrorKind::Network, true, None), &here),
            Some(GitErrorKind::CantReach)
        );
    }

    /// Checklist 99: the team suffix and the host-key danger form.
    #[test]
    fn team_suffix_and_host_key_changed() {
        let names = vec!["review".to_owned(), "lint".to_owned()];
        for kind in [
            GitErrorKind::NotFound,
            GitErrorKind::SignInRefused,
            GitErrorKind::SshKeyRefused,
        ] {
            assert_eq!(
                team_access_suffix(kind, &names).unwrap(),
                "If you think you should have access, ask whoever added it to skill.mod. Affected skills: review, lint."
            );
        }
        assert_eq!(team_access_suffix(GitErrorKind::CantReach, &names), None);
        let c = copy(
            GitErrorKind::HostKeyChanged,
            SSH,
            "acme/tools",
            "",
            Context::Source,
        );
        assert!(c.danger);
        assert_eq!(c.steps, vec![NextStep::CopyDetails]);
    }

    #[test]
    fn other_uses_gits_first_three_lines_and_offline_names_the_operation() {
        let c = for_report(
            &report(ErrorKind::Network, false, Some(GitAccess::Other)),
            HTTPS,
            "acme/tools",
            "",
            Context::Sheet,
        )
        .unwrap();
        assert_eq!(c.kind, GitErrorKind::Other);
        assert_eq!(c.short, "Git couldn't reach acme/tools.");
        assert_eq!(c.inline, "fatal: x\nline 2\nline 3");
        let c = copy(
            GitErrorKind::Offline,
            HTTPS,
            "acme/tools",
            "Adding skills",
            Context::Sheet,
        );
        assert_eq!(c.inline, "Adding skills needs a connection.");
        assert!(c.steps.is_empty());
    }

    #[test]
    fn local_sources_say_no_git_repository() {
        let c = copy(
            GitErrorKind::NotFound,
            "/srv/git/tools",
            "tools",
            "",
            Context::Sheet,
        );
        assert_eq!(c.short, "There's no Git repository at /srv/git/tools.");
    }
}
