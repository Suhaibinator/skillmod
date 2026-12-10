//! Canonical formatting.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::{Manifest, MapDecl};

/// Resolved skill names of mappings, keyed by [`map_key`]
/// (`(repo, dir)` → `SKILL.md` name).
pub type MapNames = BTreeMap<(String, String), String>;

impl Manifest {
    /// Renders the canonical text: `module` (if any), `skillmod 1`, then
    /// `repo` lines sorted by identity, `map` lines sorted by `(repo, dir)`,
    /// `replace` lines sorted by repository, `disable` lines sorted by name;
    /// groups separated by one blank line; strings quoted; trailing newline.
    ///
    /// Equal manifests format byte-for-byte equal. Single-line directives are
    /// always emitted (blocks are accepted on input but not produced).
    pub fn format(&self) -> String {
        self.format_with_names(&MapNames::new())
    }

    /// Like [`Manifest::format`], but sorts mappings by skill name as the
    /// spec's canonical form requires. `names` maps a mapping's
    /// `(repo, dir)` to its resolved `SKILL.md` name; mappings without a
    /// known name sort after named ones by `(repo, dir)`.
    pub fn format_with_names(&self, names: &MapNames) -> String {
        let mut out = String::new();
        if let Some(module) = &self.module {
            let _ = writeln!(out, "module {module}");
        }
        let _ = writeln!(out, "skillmod {}", super::FORMAT_VERSION);

        let mut repos: Vec<_> = self.repos.iter().collect();
        repos.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.version.cmp(&b.version)));
        if !repos.is_empty() {
            out.push('\n');
            for repo in repos {
                let _ = writeln!(
                    out,
                    "repo {} {} from git {}",
                    repo.path,
                    repo.version,
                    quote(repo.source.as_str())
                );
            }
        }

        let mut maps: Vec<(Option<&String>, &MapDecl)> = self
            .maps
            .iter()
            .map(|m| (names.get(&map_key(m)), m))
            .collect();
        maps.sort_by(|(an, a), (bn, b)| {
            // Named mappings first (by name), then unnamed by (repo, dir).
            match (an, bn) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.repo.cmp(&b.repo))
            .then_with(|| a.dir.cmp(&b.dir))
        });
        if !maps.is_empty() {
            out.push('\n');
            for (_, map) in maps {
                let _ = writeln!(out, "map {} {}", map.repo, quote(map.dir.as_str()));
            }
        }

        let mut replaces: Vec<_> = self.replaces.iter().collect();
        replaces.sort_by(|a, b| a.repo.cmp(&b.repo));
        if !replaces.is_empty() {
            out.push('\n');
            for replace in replaces {
                let _ = writeln!(
                    out,
                    "replace {} => local {}",
                    replace.repo,
                    quote(&replace.local_dir)
                );
            }
        }

        let mut disables: Vec<_> = self.disables.iter().collect();
        disables.sort_by(|a, b| a.name.cmp(&b.name));
        if !disables.is_empty() {
            out.push('\n');
            for disable in disables {
                let _ = writeln!(out, "disable {}", disable.name);
            }
        }
        out
    }
}

/// Key used by [`Manifest::format_with_names`] for a mapping.
pub fn map_key(map: &MapDecl) -> (String, String) {
    (map.repo.as_str().to_owned(), map.dir.as_str().to_owned())
}

/// Go `strconv.Quote`-compatible quoting (for the characters that matter):
/// printable characters are kept, quotes and backslashes are escaped, and
/// control characters use Go escapes.
pub(crate) fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xffff {
                    let _ = write!(out, "\\u{code:04x}");
                } else {
                    let _ = write!(out, "\\U{code:08x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse::unquote;

    #[test]
    fn quote_round_trips() {
        for value in [
            "plain",
            "with space",
            "q\"uote",
            "back\\slash",
            "tab\t",
            "é",
            "\x01\u{85}",
        ] {
            assert_eq!(unquote(&quote(value)).unwrap(), value, "{value:?}");
        }
        assert_eq!(quote("a\"b"), r#""a\"b""#);
    }
}
