//! The version picker's list (spec §8.2): which rows show for a search and
//! the open sections, and which of them the arrow keys stop on. Pure; the
//! element is drawn in `sheets_ui.rs`.

use crate::sheets::VersionOption;

/// Stable rows shown before `Show {n} more`.
pub const STABLE_SHOWN: usize = 5;

/// The picker's own state while it's open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerUi {
    /// Which picker is open (its element id).
    pub open: Option<&'static str>,
    /// Search text.
    pub query: String,
    /// `Show {n} more` was chosen.
    pub more: bool,
    /// The user opened (`Some(true)`) or closed the Pre-releases section;
    /// `None` uses the default (§8.2).
    pub pre_open: Option<bool>,
    /// Highlighted row (an index into [`picker_rows`]).
    pub highlight: usize,
}

/// One row of the open picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerRow {
    /// A version: its index in the options.
    Version(usize),
    /// A section heading.
    Section {
        /// `STABLE`, `PRE-RELEASES`.
        title: &'static str,
        /// Versions in it (matching the search).
        n: usize,
        /// Open (collapsible sections only).
        open: bool,
        /// It can be opened and closed.
        collapsible: bool,
    },
    /// `Show {n} more`.
    ShowMore(usize),
    /// `No tag matches "{query}".` (or the branch sentence).
    NoMatch(String),
}

impl PickerRow {
    /// The arrow keys stop here (§8.2 Keyboard: versions, `Show {n} more`,
    /// collapsible headers).
    pub fn stops(&self) -> bool {
        match self {
            PickerRow::Version(_) | PickerRow::ShowMore(_) => true,
            PickerRow::Section { collapsible, .. } => *collapsible,
            PickerRow::NoMatch(_) => false,
        }
    }
}

/// `1.3` matches `v1.3.0`; case-insensitive substring of the tag.
pub fn matches(option: &VersionOption, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let q = q.strip_prefix('v').unwrap_or(&q);
    let tag = crate::format::version_str(&option.query).to_lowercase();
    tag.contains(q) || option.query.to_lowercase().contains(q)
}

fn is_latest(i: usize, o: &VersionOption) -> bool {
    i == 0 && o.label.starts_with("Latest")
}

/// Branch names Skillmod recognizes without asking core (§8.2 Search).
fn looks_like_branch(query: &str) -> bool {
    matches!(query.trim(), "main" | "master" | "develop" | "trunk")
}

/// The rows for the options and the picker's state.
pub fn picker_rows(options: &[VersionOption], ui: &PickerUi) -> Vec<PickerRow> {
    let searching = !ui.query.trim().is_empty();
    let mut rows = Vec::new();
    let mut stable = Vec::new();
    let mut pre = Vec::new();
    for (i, o) in options.iter().enumerate() {
        if is_latest(i, o) {
            if !searching {
                rows.push(PickerRow::Version(i));
            }
            continue;
        }
        if !matches(o, &ui.query) {
            continue;
        }
        if o.prerelease {
            pre.push(i);
        } else {
            stable.push(i);
        }
    }
    if searching && stable.is_empty() && pre.is_empty() {
        let q = ui.query.trim();
        rows.push(PickerRow::NoMatch(if looks_like_branch(q) {
            format!(
                "\"{q}\" looks like a branch. Skillmod pins tags and commits, never branches, because a branch moves. Choose a tag, or paste the full ID of the commit you want."
            )
        } else {
            format!("No tag matches \"{q}\".")
        }));
        return rows;
    }
    if !stable.is_empty() {
        rows.push(PickerRow::Section {
            title: "STABLE",
            n: stable.len(),
            open: true,
            collapsible: false,
        });
        let shown = if searching || ui.more {
            stable.len()
        } else {
            stable.len().min(STABLE_SHOWN)
        };
        rows.extend(stable[..shown].iter().map(|&i| PickerRow::Version(i)));
        if shown < stable.len() {
            rows.push(PickerRow::ShowMore(stable.len() - shown));
        }
    }
    if !pre.is_empty() {
        // Open by default when the current pin is a pre-release, when there
        // are no stable tags, or when a search matches one.
        let default_open =
            searching || stable.is_empty() || pre.iter().any(|&i| options[i].current);
        let open = if searching {
            true
        } else {
            ui.pre_open.unwrap_or(default_open)
        };
        rows.push(PickerRow::Section {
            title: "PRE-RELEASES",
            n: pre.len(),
            open,
            collapsible: true,
        });
        if open {
            rows.extend(pre.iter().map(|&i| PickerRow::Version(i)));
        }
    }
    rows
}

/// Chips of a version row (§8.2): `current`, `Major`, `Pre-release`.
pub fn chips(o: &VersionOption) -> Vec<&'static str> {
    let mut out = Vec::new();
    if o.current {
        out.push("current");
    }
    if o.major {
        out.push("Major");
    }
    if o.prerelease {
        out.push("Pre-release");
    }
    out
}

/// The accessible name of a row (§13.5): a version's
/// `{version}, {kind}, {date}[, current][, new major][, downloaded]`, a
/// section's `{title}, {n}`.
pub fn row_a11y(options: &[VersionOption], row: &PickerRow) -> String {
    use crate::a11y::{VersionKind, VersionOptionFacts, version_option, version_section};
    match row {
        PickerRow::Version(i) => {
            let o = &options[*i];
            version_option(&VersionOptionFacts {
                version: o.label.clone(),
                kind: if o.prerelease {
                    VersionKind::PreRelease
                } else {
                    VersionKind::Stable
                },
                date: o.detail.clone(),
                current: o.current,
                new_major: o.major,
                downloaded: o.downloaded,
            })
        }
        PickerRow::Section { title, n, .. } => {
            let title = match *title {
                "STABLE" => "Stable",
                "PRE-RELEASES" => "Pre-releases",
                t => t,
            };
            version_section(title, *n)
        }
        PickerRow::ShowMore(n) => format!("Show {n} more"),
        PickerRow::NoMatch(t) => t.clone(),
    }
}

/// The next row the arrow keys stop on, from `from`, going `down` or up.
/// Stays put at either end.
pub fn step(rows: &[PickerRow], from: usize, down: bool) -> usize {
    let stops: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].stops()).collect();
    if stops.is_empty() {
        return 0;
    }
    if down {
        stops
            .iter()
            .copied()
            .find(|&i| i > from)
            .unwrap_or(*stops.last().unwrap_or(&0))
    } else {
        stops
            .iter()
            .rev()
            .copied()
            .find(|&i| i < from)
            .unwrap_or(stops[0])
    }
}

/// First (`Home`) or last (`End`) stop.
pub fn edge(rows: &[PickerRow], last: bool) -> usize {
    let mut stops = (0..rows.len()).filter(|&i| rows[i].stops());
    if last {
        stops.next_back().unwrap_or(0)
    } else {
        stops.next().unwrap_or(0)
    }
}

/// The helper line under the control for the chosen version (§8.2
/// Choosing).
pub fn choice_note(o: &VersionOption) -> Option<String> {
    if o.prerelease && !o.label.starts_with("Latest") {
        return Some(format!(
            "{} is a pre-release. It may change before the final release; Check for Updates won't move you to a pre-release on its own.",
            o.label
        ));
    }
    if o.major {
        return Some("This is a new major version and may include breaking changes.".to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(label: &str, pre: bool) -> VersionOption {
        VersionOption {
            label: label.to_owned(),
            query: label.trim_start_matches("Latest — ").to_owned(),
            detail: String::new(),
            current: false,
            major: false,
            prerelease: pre,
            downloaded: false,
        }
    }

    fn options() -> Vec<VersionOption> {
        let mut v = vec![opt("Latest — v1.7.0", false)];
        for n in (0..8).rev() {
            v.push(opt(&format!("v1.{n}.0"), false));
        }
        v.push(opt("v2.0.0-rc.1", true));
        v
    }

    #[test]
    fn latest_then_five_stable_then_more_then_collapsed_pre_releases() {
        let rows = picker_rows(&options(), &PickerUi::default());
        assert_eq!(rows[0], PickerRow::Version(0));
        assert!(matches!(
            rows[1],
            PickerRow::Section {
                title: "STABLE",
                n: 8,
                ..
            }
        ));
        assert_eq!(rows[2..7], [1, 2, 3, 4, 5].map(PickerRow::Version));
        assert_eq!(rows[7], PickerRow::ShowMore(3));
        assert_eq!(
            rows[8],
            PickerRow::Section {
                title: "PRE-RELEASES",
                n: 1,
                open: false,
                collapsible: true
            }
        );
        assert_eq!(rows.len(), 9);
        // Show more reveals the rest in place.
        let ui = PickerUi {
            more: true,
            ..PickerUi::default()
        };
        assert!(!picker_rows(&options(), &ui).contains(&PickerRow::ShowMore(3)));
    }

    #[test]
    fn search_drops_the_leading_v_and_opens_matching_sections() {
        let ui = PickerUi {
            query: "2.0".to_owned(),
            ..PickerUi::default()
        };
        let rows = picker_rows(&options(), &ui);
        assert_eq!(rows.last(), Some(&PickerRow::Version(9)));
        assert!(rows.iter().any(|r| matches!(
            r,
            PickerRow::Section {
                open: true,
                title: "PRE-RELEASES",
                ..
            }
        )));
        let ui = PickerUi {
            query: "v1.1".to_owned(),
            ..PickerUi::default()
        };
        assert!(picker_rows(&options(), &ui).contains(&PickerRow::Version(7)));
        let ui = PickerUi {
            query: "zzz".to_owned(),
            ..PickerUi::default()
        };
        assert_eq!(
            picker_rows(&options(), &ui),
            [PickerRow::NoMatch("No tag matches \"zzz\".".to_owned())]
        );
        let ui = PickerUi {
            query: "main".to_owned(),
            ..PickerUi::default()
        };
        assert!(
            matches!(&picker_rows(&options(), &ui)[0], PickerRow::NoMatch(t) if t.contains("looks like a branch"))
        );
    }

    #[test]
    fn arrows_skip_plain_headers_and_stop_at_the_ends() {
        let rows = picker_rows(&options(), &PickerUi::default());
        assert_eq!(step(&rows, 0, true), 2); // skips STABLE
        assert_eq!(step(&rows, 2, false), 0);
        assert_eq!(step(&rows, 0, false), 0);
        assert_eq!(edge(&rows, true), 8); // the collapsed header
        assert_eq!(step(&rows, 8, true), 8);
    }

    #[test]
    fn pre_releases_open_when_the_pin_is_one() {
        let mut o = options();
        o[9].current = true;
        assert!(picker_rows(&o, &PickerUi::default()).contains(&PickerRow::Version(9)));
        assert_eq!(chips(&o[9]), ["current", "Pre-release"]);
        assert!(choice_note(&o[9]).is_some_and(|n| n.contains("is a pre-release")));
        o[9].downloaded = true;
        assert_eq!(
            row_a11y(&o, &PickerRow::Version(9)),
            "v2.0.0-rc.1, pre-release, , current, downloaded"
        );
        let rows = picker_rows(&o, &PickerUi::default());
        assert!(rows.iter().any(|r| row_a11y(&o, r) == "Pre-releases, 1"));
    }
}
