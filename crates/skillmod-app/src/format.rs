//! Pure display formatting (UX spec §2 "Versions are displayed as follows",
//! §5.2 token rounding). No domain decisions are made here: every input is a
//! value core already computed.

use std::path::{Path, PathBuf};

use skillmod_core::store::{Timestamp, Version};

/// Token figures: exact below 1,000, otherwise rounded to the nearest 10,
/// always with thousands separators and never with decimals (§5.2).
pub fn tokens(n: u32) -> String {
    let rounded = if n < 1000 { n } else { ((n + 5) / 10) * 10 };
    thousands(rounded as u64)
}

/// `1234567` → `1,234,567`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "Source short name": the last two path segments of an identity
/// (`github.com/acme/tools` → `acme/tools`).
pub fn short_source(identity: &str) -> String {
    let parts: Vec<&str> = identity.trim_end_matches('/').split('/').collect();
    if parts.len() <= 2 {
        return identity.to_owned();
    }
    parts[parts.len() - 2..].join("/")
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Civil date from days since the Unix epoch (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `Nov 4, 2026`.
pub fn date(ts: Timestamp) -> String {
    let (y, m, d) = civil_from_days(ts.0.div_euclid(86_400));
    format!("{} {d}, {y}", MONTHS[(m - 1) as usize])
}

/// `Nov 28` (picker rows).
pub fn short_date(ts: Timestamp) -> String {
    let (_, m, d) = civil_from_days(ts.0.div_euclid(86_400));
    format!("{} {d}", MONTHS[(m - 1) as usize])
}

/// How a stored version is shown in primary UI (§2). A pseudo-version is
/// shown as `commit 3f2a1c9 · Nov 4, 2026`; the word "pseudo-version" never
/// appears.
pub fn version(v: &Version) -> String {
    if v.is_pseudo() {
        let rev = v.pseudo_revision().unwrap_or("");
        let short: String = rev.chars().take(7).collect();
        match v.pseudo_time() {
            Some(t) => format!("commit {short} · {}", date(t)),
            None => format!("commit {short}"),
        }
    } else {
        v.as_str().to_owned()
    }
}

/// Version text from a string (as carried in view entries).
pub fn version_str(v: &str) -> String {
    match Version::parse(v) {
        Ok(v) => version(&v),
        Err(_) => v.to_owned(),
    }
}

/// Tooltip for a version (§2): only pseudo-versions have one.
pub fn version_tooltip(v: &Version) -> Option<String> {
    v.is_pseudo()
        .then(|| format!("Pinned to an exact commit. Stored as {}.", v.as_str()))
}

/// True for a pre-release (shows the `Pre-release` chip).
pub fn is_prerelease(v: &Version) -> bool {
    !v.is_pseudo() && v.prerelease().is_some()
}

/// Relative time for sync lines: `just now`, `2 min ago`, `3 h ago`,
/// `Nov 4, 2026`.
pub fn relative(ts: Timestamp, now: Timestamp) -> String {
    let secs = (now.0 - ts.0).max(0);
    if secs < 60 {
        "just now".to_owned()
    } else if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else if secs < 86_400 {
        format!("{} h ago", secs / 3600)
    } else {
        date(ts)
    }
}

/// A path for display: `~/...` under `home`, relative to `base` when inside
/// it, otherwise absolute.
pub fn path_display(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

/// `path` relative to `base` if inside it (`.claude/skills`), else `None`.
pub fn relative_to(path: &Path, base: &Path) -> Option<String> {
    path.strip_prefix(base)
        .ok()
        .map(|p| p.display().to_string())
        .filter(|s| !s.is_empty())
}

/// The folder an agent reads, as shown in the right column: relative to the
/// repository, or `~/...` for user folders.
pub fn read_dir_display(dir: &Path, repo_root: Option<&Path>, home: &Path) -> String {
    if let Some(root) = repo_root
        && let Some(rel) = relative_to(dir, root)
    {
        return rel;
    }
    path_display(dir, Some(home))
}

/// Plural helper: `1 skill`, `2 skills`.
pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Folder name used as a repository label.
pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Parent folder for disambiguating two repositories with one name.
pub fn parent_display(path: &Path, home: Option<&Path>) -> String {
    path.parent()
        .map(|p| path_display(p, home))
        .unwrap_or_default()
}

/// Expands a leading `~/`.
pub fn expand_home(text: &str, home: &Path) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_rounding() {
        assert_eq!(tokens(0), "0");
        assert_eq!(tokens(42), "42");
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(1336), "1,340");
        assert_eq!(tokens(1334), "1,330");
        assert_eq!(tokens(123_456), "123,460");
    }

    #[test]
    fn short_names() {
        assert_eq!(short_source("github.com/acme/tools"), "acme/tools");
        assert_eq!(short_source("example.com/x"), "example.com/x");
    }

    #[test]
    fn pseudo_versions_read_as_commits() {
        let v = Version::parse("v0.0.0-20261104153012-3f2a1c9e0b7d").unwrap();
        assert_eq!(version(&v), "commit 3f2a1c9 · Nov 4, 2026");
        assert_eq!(
            version_tooltip(&v).unwrap(),
            "Pinned to an exact commit. Stored as v0.0.0-20261104153012-3f2a1c9e0b7d."
        );
        let v = Version::parse("v1.2.0").unwrap();
        assert_eq!(version(&v), "v1.2.0");
        assert!(version_tooltip(&v).is_none());
        assert!(is_prerelease(&Version::parse("v2.0.0-rc.1").unwrap()));
    }

    #[test]
    fn relative_times() {
        let now = Timestamp(1_000_000);
        assert_eq!(relative(Timestamp(999_990), now), "just now");
        assert_eq!(relative(Timestamp(1_000_000 - 120), now), "2 min ago");
    }
}

/// Shortens `text` to at most `max` characters by cutting its middle
/// (`https://github.com/ac…/tools.git`).
pub fn middle_truncate(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max || max < 3 {
        return text.to_owned();
    }
    let keep = max - 1;
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(n - tail).collect();
    format!("{start}…{end}")
}

/// A file-summary line with the URL in `from git "…"` shortened in the
/// middle; the full line goes in the tooltip.
pub fn summary_line_short(line: &str, max_url: usize) -> String {
    match line.split_once(" from git \"") {
        Some((head, rest)) => {
            let url = rest.trim_end_matches('"');
            format!("{head} from git \"{}\"", middle_truncate(url, max_url))
        }
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod truncate_tests {
    use super::*;

    #[test]
    fn middle_truncation_keeps_both_ends() {
        assert_eq!(middle_truncate("abcdef", 10), "abcdef");
        assert_eq!(middle_truncate("abcdefghij", 5), "ab…ij");
        let line = "+ repo example.com/acme/tools v1.1.0 from git \"https://example.com/some/very/long/path/to/tools.git\"";
        let short = summary_line_short(line, 24);
        assert!(
            short.starts_with("+ repo example.com/acme/tools v1.1.0 from git \"https://exam"),
            "{short}"
        );
        assert!(short.ends_with("tools.git\""), "{short}");
        assert!(short.contains('…'), "{short}");
    }
}
