//! Versions, version queries, and the `latest` / `update` selection rules.
//!
//! Manifests only ever record a [`Version`]: a canonical semantic version
//! tag (`v1.2.0`, `v2.0.0-rc.1`) or a Go-style pseudo-version
//! (`v0.0.0-20260102150405-abcdefabcdef`). Exact non-semantic tags and full
//! commit IDs resolve to pseudo-versions with the fixed `v0.0.0` base, so a
//! commit lock does not depend on which tags exist later.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::repo_path::RepoPath;

/// A canonical semantic version or pseudo-version, always with a leading `v`.
///
/// Canonical means: `vMAJOR.MINOR.PATCH` with an optional pre-release and
/// *no* build metadata, no leading zeros, and no shorthand like `v1` or
/// `v1.2` (Go's `semver.Canonical(v) == v`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(String);

impl Version {
    /// Parses a canonical version. Non-canonical spellings are rejected
    /// rather than normalized, because a manifest must round-trip exactly.
    pub fn parse(value: &str) -> Result<Self> {
        match parse_semver(value) {
            Ok(parsed) if parsed.canonical => Ok(Version(value.to_owned())),
            Ok(_) => Err(StoreError::InvalidVersion {
                input: value.to_owned(),
                reason:
                    "not canonical (want vMAJOR.MINOR.PATCH[-PRERELEASE] without build metadata)"
                        .to_owned(),
            }),
            Err(reason) => Err(StoreError::InvalidVersion {
                input: value.to_owned(),
                reason,
            }),
        }
    }

    /// Builds the canonical `v0.0.0-<yyyymmddhhmmss>-<rev12>` pseudo-version
    /// for a commit at `time` (UTC, truncated to the second).
    pub fn pseudo(time: Timestamp, revision: &CommitId) -> Self {
        Version(format!("v0.0.0-{}-{}", time.to_compact(), revision.short()))
    }

    /// The version text, e.g. `v1.2.0`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The major component (`1` for `v1.2.0`).
    pub fn major(&self) -> u64 {
        let parsed = self.parts();
        parsed.major.parse().unwrap_or(u64::MAX)
    }

    /// The pre-release part without the leading `-`, if any. Pseudo-versions
    /// have a pre-release part.
    pub fn prerelease(&self) -> Option<&str> {
        self.parts().prerelease
    }

    /// True for a stable (non-pre-release) semantic version.
    pub fn is_stable(&self) -> bool {
        self.prerelease().is_none()
    }

    /// True if this is a Go-style pseudo-version.
    pub fn is_pseudo(&self) -> bool {
        self.pseudo_parts().is_some()
    }

    /// The 12-hex-digit revision prefix of a pseudo-version.
    pub fn pseudo_revision(&self) -> Option<&str> {
        self.pseudo_parts().map(|(_, rev)| rev)
    }

    /// The commit time encoded in a pseudo-version.
    pub fn pseudo_time(&self) -> Option<Timestamp> {
        self.pseudo_parts()
            .and_then(|(time, _)| Timestamp::from_compact(time))
    }

    fn parts(&self) -> Semver<'_> {
        parse_semver(&self.0).expect("Version holds a validated semantic version")
    }

    /// `(yyyymmddhhmmss, revision)` of a Go pseudo-version, following
    /// `module.IsPseudoVersion`:
    /// `^v\d+\.(0\.0-|\d+\.\d+-([^+]*\.)?0\.)\d{14}-[A-Za-z0-9]+$`.
    fn pseudo_parts(&self) -> Option<(&str, &str)> {
        let parts = self.parts();
        let pre = parts.prerelease?;
        if self.0.matches('-').count() < 2 {
            return None;
        }
        let (head, rev) = pre.rsplit_once('-')?;
        if rev.is_empty() || !rev.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        if head.len() < 14 {
            return None;
        }
        let (before, time) = head.split_at(head.len() - 14);
        if !time.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let ok = if before.is_empty() {
            parts.minor == "0" && parts.patch == "0"
        } else {
            before == "0." || before.ends_with(".0.")
        };
        ok.then_some((time, rev))
    }
}

/// A parsed semantic version (borrowing from the input).
struct Semver<'a> {
    major: &'a str,
    minor: &'a str,
    patch: &'a str,
    prerelease: Option<&'a str>,
    canonical: bool,
}

fn is_num(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

/// Parses Go-style semver (`golang.org/x/mod/semver`): shorthand `v1` and
/// `v1.2` parse but are not canonical; build metadata parses but is not
/// canonical.
fn parse_semver(v: &str) -> std::result::Result<Semver<'_>, String> {
    let rest = v
        .strip_prefix('v')
        .ok_or_else(|| "missing leading v".to_owned())?;
    let (core, build) = match rest.split_once('+') {
        Some((core, build)) => (core, Some(build)),
        None => (rest, None),
    };
    let (numbers, prerelease) = match core.split_once('-') {
        Some((numbers, pre)) => (numbers, Some(pre)),
        None => (core, None),
    };
    let fields: Vec<&str> = numbers.split('.').collect();
    if fields.len() > 3 || fields.iter().any(|f| !is_num(f)) {
        return Err("malformed MAJOR.MINOR.PATCH".to_owned());
    }
    if fields.len() < 3 && (prerelease.is_some() || build.is_some()) {
        return Err("pre-release or build requires MAJOR.MINOR.PATCH".to_owned());
    }
    if let Some(pre) = prerelease {
        for ident in pre.split('.') {
            if ident.is_empty() || !ident.bytes().all(is_ident_char) {
                return Err(format!("malformed pre-release identifier {ident:?}"));
            }
            if ident.bytes().all(|b| b.is_ascii_digit())
                && ident.len() > 1
                && ident.starts_with('0')
            {
                return Err(format!(
                    "pre-release identifier {ident:?} has a leading zero"
                ));
            }
        }
    }
    if let Some(build) = build {
        for ident in build.split('.') {
            if ident.is_empty() || !ident.bytes().all(is_ident_char) {
                return Err(format!("malformed build identifier {ident:?}"));
            }
        }
    }
    Ok(Semver {
        major: fields[0],
        minor: fields.get(1).copied().unwrap_or("0"),
        patch: fields.get(2).copied().unwrap_or("0"),
        prerelease,
        canonical: fields.len() == 3 && build.is_none(),
    })
}

fn cmp_num(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn cmp_prerelease(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let mut left = a.split('.');
            let mut right = b.split('.');
            loop {
                match (left.next(), right.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(x), Some(y)) => {
                        let xn = x.bytes().all(|c| c.is_ascii_digit());
                        let yn = y.bytes().all(|c| c.is_ascii_digit());
                        let ord = match (xn, yn) {
                            (true, true) => cmp_num(x, y),
                            (true, false) => Ordering::Less,
                            (false, true) => Ordering::Greater,
                            (false, false) => x.cmp(y),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

impl Ord for Version {
    /// Semantic-version precedence (pre-release identifiers compared per
    /// SemVer 2.0). Pseudo-versions order as the pre-releases they are.
    fn cmp(&self, other: &Self) -> Ordering {
        let a = self.parts();
        let b = other.parts();
        cmp_num(a.major, b.major)
            .then_with(|| cmp_num(a.minor, b.minor))
            .then_with(|| cmp_num(a.patch, b.patch))
            .then_with(|| cmp_prerelease(a.prerelease, b.prerelease))
            // Canonical versions that compare equal are byte-equal; this
            // keeps `Ord` consistent with `Eq` regardless.
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Version {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self> {
        Version::parse(s)
    }
}

impl TryFrom<String> for Version {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        Version::parse(&value)
    }
}

impl From<Version> for String {
    fn from(value: Version) -> String {
        value.0
    }
}

/// A full Git object ID: 40 (SHA-1) or 64 (SHA-256) lower-case hex digits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitId(String);

impl CommitId {
    /// Validates and lower-cases a full object ID. Abbreviated IDs are
    /// rejected.
    pub fn parse(value: &str) -> Result<Self> {
        let ok = (value.len() == 40 || value.len() == 64)
            && value.bytes().all(|b| b.is_ascii_hexdigit());
        if ok {
            Ok(CommitId(value.to_ascii_lowercase()))
        } else {
            Err(StoreError::InvalidVersion {
                input: value.to_owned(),
                reason: "not a full 40- or 64-digit hexadecimal commit ID".to_owned(),
            })
        }
    }

    /// The full hex ID.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The 12-character prefix used in pseudo-versions.
    pub fn short(&self) -> &str {
        &self.0[..12]
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for CommitId {
    type Error = StoreError;
    fn try_from(value: String) -> Result<Self> {
        CommitId::parse(&value)
    }
}

impl From<CommitId> for String {
    fn from(value: CommitId) -> String {
        value.0
    }
}

/// Seconds since the Unix epoch, UTC. Used for commit times and cache
/// metadata so the crate needs no date library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Timestamp(pub i64);

impl Timestamp {
    /// The current wall-clock time.
    pub fn now() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Timestamp(secs)
    }

    /// RFC 3339 rendering in UTC, e.g. `2026-01-02T15:04:05Z`.
    pub fn to_rfc3339(&self) -> String {
        let (y, mo, d, h, mi, s) = self.civil();
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
    }

    /// `yyyymmddhhmmss` in UTC, as used in pseudo-versions.
    pub(crate) fn to_compact(self) -> String {
        let (y, mo, d, h, mi, s) = self.civil();
        format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}")
    }

    /// Parses `yyyymmddhhmmss` (UTC).
    pub(crate) fn from_compact(text: &str) -> Option<Timestamp> {
        if text.len() != 14 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let num = |r: std::ops::Range<usize>| text[r].parse::<i64>().ok();
        let (y, mo, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
        let (h, mi, s) = (num(8..10)?, num(10..12)?, num(12..14)?);
        if !(1..=12).contains(&mo)
            || d < 1
            || d > days_in_month(y, mo)
            || h > 23
            || mi > 59
            || s > 59
        {
            return None;
        }
        Some(Timestamp(
            days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s,
        ))
    }

    fn civil(self) -> (i64, i64, i64, i64, i64, i64) {
        let days = self.0.div_euclid(86_400);
        let secs = self.0.rem_euclid(86_400);
        let (y, mo, d) = civil_from_days(days);
        (y, mo, d, secs / 3600, (secs % 3600) / 60, secs % 60)
    }
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(y) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (H. Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// What a user asked for on the command line or in the app.
///
/// Parsed from the text after `@` in `<repo>@<query>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VersionQuery {
    /// `latest`: the greatest stable semantic tag, else the greatest
    /// pre-release, else `HEAD` as a pseudo-version. The only query that may
    /// inspect `HEAD`.
    Latest,
    /// `none`: remove the declaration (only meaningful for `get`).
    None,
    /// A canonical semantic version or pseudo-version, which must name an
    /// existing tag or commit.
    Exact(Version),
    /// A full commit object ID, normalized to a pseudo-version.
    Commit(CommitId),
    /// Any other text, accepted only if it is an exact existing tag name
    /// (normalized to a pseudo-version). Branch names and abbreviated commit
    /// IDs fail at resolution with [`StoreError::UnsupportedQuery`].
    Tag(String),
}

impl VersionQuery {
    /// Classifies query text. Never touches the network.
    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim();
        if value.is_empty() {
            return Err(StoreError::UnsupportedQuery {
                query: value.to_owned(),
                reason: "empty version query".to_owned(),
            });
        }
        if value.chars().any(|c| c.is_control()) {
            return Err(StoreError::UnsupportedQuery {
                query: value.to_owned(),
                reason: "contains control characters".to_owned(),
            });
        }
        match value {
            "latest" => return Ok(VersionQuery::Latest),
            "none" => return Ok(VersionQuery::None),
            _ => {}
        }
        if let Ok(version) = Version::parse(value) {
            return Ok(VersionQuery::Exact(version));
        }
        if let Ok(commit) = CommitId::parse(value) {
            return Ok(VersionQuery::Commit(commit));
        }
        Ok(VersionQuery::Tag(value.to_owned()))
    }
}

impl fmt::Display for VersionQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VersionQuery::Latest => f.write_str("latest"),
            VersionQuery::None => f.write_str("none"),
            VersionQuery::Exact(v) => write!(f, "{v}"),
            VersionQuery::Commit(c) => write!(f, "{c}"),
            VersionQuery::Tag(t) => f.write_str(t),
        }
    }
}

/// Splits `<repo>@<query>` into its parts. The query is required.
pub fn split_repo_query(arg: &str) -> Result<(RepoPath, VersionQuery)> {
    let Some((repo, query)) = arg.split_once('@') else {
        return Err(StoreError::UnsupportedQuery {
            query: arg.to_owned(),
            reason: "expected <repo>@<version> (use @latest for the newest release)".to_owned(),
        });
    };
    let repo = RepoPath::new(repo)?;
    if query.trim().is_empty() {
        return Err(StoreError::UnsupportedQuery {
            query: arg.to_owned(),
            reason: "missing version after @".to_owned(),
        });
    }
    Ok((repo, VersionQuery::parse(query)?))
}

/// The result of resolving a query against a Git source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedVersion {
    /// The version a manifest records.
    pub version: Version,
    /// The commit it denotes.
    pub revision: CommitId,
    /// Commit time.
    pub time: Timestamp,
    /// The tag that was resolved, if any (`None` for commits and `HEAD`).
    pub tag: Option<String>,
}

/// Applies the `latest` rule to a set of semantic tags: the greatest stable
/// version, else the greatest pre-release. Pseudo-versions are ignored.
/// Returns `None` when there are no semantic tags (the caller then falls
/// back to `HEAD`).
pub fn select_latest(tags: &[Version]) -> Option<&Version> {
    let semantic = || tags.iter().filter(|v| !v.is_pseudo());
    semantic()
        .filter(|v| v.is_stable())
        .max()
        .or_else(|| semantic().max())
}

/// Applies the `update` rule.
///
/// - A semantic pin advances to the greatest *stable* tag with the same
///   major that is greater than the pin.
/// - A pseudo-version pin (commit or non-semantic tag) advances to the
///   greatest stable tag of any major.
///
/// Returns `None` when nothing newer qualifies.
pub fn select_update<'a>(current: &Version, available: &'a [Version]) -> Option<&'a Version> {
    let pseudo = current.is_pseudo();
    available
        .iter()
        .filter(|v| v.is_stable() && !v.is_pseudo())
        .filter(|v| pseudo || v.major() == current.major())
        .filter(|v| *v > current)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn vs(list: &[&str]) -> Vec<Version> {
        list.iter().map(|s| v(s)).collect()
    }

    #[test]
    fn parse_accepts_only_canonical() {
        for ok in [
            "v0.0.0",
            "v1.2.3",
            "v18.4.1-rc.2",
            "v2.0.0-alpha-1.x",
            "v0.0.0-20260819123456-0123456789ab",
            "v1.0.0-RC1",
        ] {
            v(ok);
        }
        for bad in [
            "",
            "1.2.3",
            "v1",
            "v1.2",
            "v1.2.3+meta",
            "v01.2.3",
            "v1.02.3",
            "v1.2.3-",
            "v1.2.3-01",
            "v1.2.3-a..b",
            "v1.2.3-a_b",
            "main",
            "release-2026",
            "V1.2.3",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ordering_follows_semver() {
        let mut list = vs(&[
            "v1.10.0",
            "v1.2.0",
            "v1.0.0-rc.1",
            "v1.0.0",
            "v1.0.0-alpha",
            "v1.0.0-alpha.1",
            "v1.0.0-alpha.beta",
            "v1.0.0-beta.11",
            "v1.0.0-beta.2",
            "v1.0.0-beta",
            "v0.0.0-20250101000000-abcdefabcdef",
            "v10.0.0",
        ]);
        list.sort();
        let got: Vec<&str> = list.iter().map(Version::as_str).collect();
        assert_eq!(
            got,
            [
                "v0.0.0-20250101000000-abcdefabcdef",
                "v1.0.0-alpha",
                "v1.0.0-alpha.1",
                "v1.0.0-alpha.beta",
                "v1.0.0-beta",
                "v1.0.0-beta.2",
                "v1.0.0-beta.11",
                "v1.0.0-rc.1",
                "v1.0.0",
                "v1.2.0",
                "v1.10.0",
                "v10.0.0",
            ]
        );
        assert_eq!(
            v("v99999999999999999999.0.0").cmp(&v("v2.0.0")),
            Ordering::Greater
        );
    }

    #[test]
    fn components() {
        assert_eq!(v("v2.1.3").major(), 2);
        assert_eq!(v("v2.1.3").prerelease(), None);
        assert!(v("v2.1.3").is_stable());
        assert_eq!(v("v2.1.3-rc.1").prerelease(), Some("rc.1"));
        assert!(!v("v2.1.3-rc.1").is_stable());
        assert!(!v("v2.1.3-rc.1").is_pseudo());
    }

    #[test]
    fn pseudo_versions() {
        let commit = CommitId::parse("0123456789ABCDEF0123456789abcdef01234567").unwrap();
        assert_eq!(commit.as_str(), "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(commit.short(), "0123456789ab");
        let time = Timestamp::from_compact("20250203040506").unwrap();
        assert_eq!(time.to_rfc3339(), "2025-02-03T04:05:06Z");
        let pseudo = Version::pseudo(time, &commit);
        assert_eq!(pseudo.as_str(), "v0.0.0-20250203040506-0123456789ab");
        assert!(pseudo.is_pseudo());
        assert_eq!(pseudo.pseudo_revision(), Some("0123456789ab"));
        assert_eq!(pseudo.pseudo_time(), Some(time));
        Version::parse(pseudo.as_str()).unwrap();

        // Other Go pseudo-version shapes are recognized (and later rejected
        // as non-canonical by resolution).
        assert!(v("v2.9.1-0.20250203040506-0123456789ab").is_pseudo());
        assert!(v("v2.9.0-rc.1.0.20250203040506-0123456789ab").is_pseudo());
        assert!(!v("v1.2.3-20250203040506-0123456789ab").is_pseudo());
        assert!(!v("v0.0.0-2025020304050-0123456789ab").is_pseudo());
        assert!(!v("v1.0.0-rc.1").is_pseudo());
    }

    #[test]
    fn timestamps() {
        assert_eq!(Timestamp(0).to_rfc3339(), "1970-01-01T00:00:00Z");
        assert_eq!(
            Timestamp(1_700_000_000).to_rfc3339(),
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(Timestamp(951_782_400).to_rfc3339(), "2000-02-29T00:00:00Z");
        assert_eq!(Timestamp(-1).to_rfc3339(), "1969-12-31T23:59:59Z");
        for secs in [0, 951_782_400, 1_700_000_000, 4_102_444_799] {
            let t = Timestamp(secs);
            assert_eq!(Timestamp::from_compact(&t.to_compact()), Some(t));
        }
        for bad in [
            "20250230000000",
            "20251301000000",
            "2025010100000",
            "2025010124000x",
        ] {
            assert_eq!(Timestamp::from_compact(bad), None, "{bad}");
        }
    }

    #[test]
    fn commit_ids() {
        CommitId::parse(&"a".repeat(64)).unwrap();
        for bad in ["", "0123456789ab", &"g".repeat(40), &"a".repeat(41)] {
            assert!(CommitId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn query_classification() {
        assert_eq!(VersionQuery::parse("latest").unwrap(), VersionQuery::Latest);
        assert_eq!(VersionQuery::parse(" none ").unwrap(), VersionQuery::None);
        assert_eq!(
            VersionQuery::parse("v1.2.3").unwrap(),
            VersionQuery::Exact(v("v1.2.3"))
        );
        let full = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            VersionQuery::parse(full).unwrap(),
            VersionQuery::Commit(CommitId::parse(full).unwrap())
        );
        for tag in [
            "v1.2",
            "release/next",
            "0123456789ab",
            "main",
            "HEAD",
            "v1.0.0+build",
        ] {
            assert_eq!(
                VersionQuery::parse(tag).unwrap(),
                VersionQuery::Tag(tag.to_owned())
            );
        }
        assert!(VersionQuery::parse("").is_err());
        assert!(VersionQuery::parse("a\u{7}").is_err());
        assert_eq!(
            VersionQuery::parse("release/next").unwrap().to_string(),
            "release/next"
        );
    }

    #[test]
    fn split_query() {
        let (repo, query) = split_repo_query("github.com/acme/tools@v1.2.0").unwrap();
        assert_eq!(repo.as_str(), "github.com/acme/tools");
        assert_eq!(query, VersionQuery::Exact(v("v1.2.0")));
        let (_, query) = split_repo_query("github.com/acme/tools@release/x@y").unwrap();
        assert_eq!(query, VersionQuery::Tag("release/x@y".to_owned()));
        assert!(split_repo_query("github.com/acme/tools").is_err());
        assert!(split_repo_query("github.com/acme/tools@").is_err());
        assert!(split_repo_query("../x@latest").is_err());
    }

    #[test]
    fn latest_rule() {
        let tags = vs(&["v9.0.0", "v10.0.0-rc.1", "v1.0.0"]);
        assert_eq!(select_latest(&tags).unwrap().as_str(), "v9.0.0");
        let pre = vs(&[
            "v1.0.0-rc.1",
            "v1.0.0-rc.2",
            "v0.0.0-20250101000000-abcdefabcdef",
        ]);
        assert_eq!(select_latest(&pre).unwrap().as_str(), "v1.0.0-rc.2");
        assert_eq!(
            select_latest(&vs(&["v0.0.0-20250101000000-abcdefabcdef"])),
            None
        );
        assert_eq!(select_latest(&[]), None);
    }

    #[test]
    fn update_rule() {
        let available = vs(&[
            "v1.2.0",
            "v1.3.0",
            "v1.4.0-rc.1",
            "v2.0.0",
            "v2.1.0",
            "v0.9.0",
        ]);
        let pick =
            |current: &str| select_update(&v(current), &available).map(|v| v.as_str().to_owned());
        assert_eq!(pick("v1.2.0").as_deref(), Some("v1.3.0"));
        assert_eq!(pick("v1.3.0"), None);
        assert_eq!(pick("v2.0.0").as_deref(), Some("v2.1.0"));
        assert_eq!(pick("v2.1.0"), None);
        assert_eq!(pick("v1.4.0-rc.0").as_deref(), None);
        assert_eq!(pick("v1.3.0-rc.1").as_deref(), Some("v1.3.0"));
        assert_eq!(pick("v0.1.0").as_deref(), Some("v0.9.0"));
        // Pseudo-versions advance to the highest stable tag of any major.
        assert_eq!(
            pick("v0.0.0-20250101000000-abcdefabcdef").as_deref(),
            Some("v2.1.0")
        );
        assert_eq!(
            select_update(
                &v("v0.0.0-20250101000000-abcdefabcdef"),
                &vs(&["v1.0.0-rc.1"])
            ),
            None
        );
    }
}
