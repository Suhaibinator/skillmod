//! Manifest lexer and parser.
//!
//! Lexing rules (ported from Go `internal/modfile/parse.go`):
//! - `#` and `//` start comments that run to end of line;
//! - `(` `)` and `=>` are tokens on their own;
//! - `"..."` strings use Go/Rust-style escapes, `` `...` `` strings are raw;
//! - CRLF is accepted.
//!
//! Every error in a file is reported in one pass (see
//! [`crate::manifest::Diagnostics`]), not just the first.

use std::path::{Path, PathBuf};

use super::{
    Diagnostic, Diagnostics, DisableDecl, MAX_MANIFEST_BYTES, Manifest, MapDecl, Parsed, Position,
    ReplaceDecl, RepoDecl, Severity, SkillDir,
};
use crate::git::GitUrl;
use crate::layers::Layer;
use crate::repo_path::RepoPath;
use crate::version::Version;

#[derive(Clone, Debug)]
struct Token {
    text: String,
    /// True for `"..."` and `` `...` `` tokens, which are never punctuation.
    quoted: bool,
    line: u32,
    column: u32,
}

impl Token {
    fn is(&self, punct: &str) -> bool {
        !self.quoted && self.text == punct
    }
}

struct Parser {
    file: Option<PathBuf>,
    layer: Layer,
    diags: Vec<Diagnostic>,
    manifest: Manifest,
    module_pos: Option<Position>,
    skillmod_pos: Option<Position>,
}

impl Parser {
    fn pos(&self, token: &Token) -> Position {
        Position {
            file: self.file.clone(),
            line: token.line,
            column: token.column,
        }
    }

    fn error(&mut self, pos: Position, message: impl Into<String>) {
        self.diags.push(Diagnostic {
            severity: Severity::Error,
            pos: Some(pos),
            message: message.into(),
        });
    }

    fn directive(&mut self, tokens: &[Token]) {
        let name = &tokens[0];
        let args = &tokens[1..];
        let pos = self.pos(name);
        if name.quoted {
            self.error(
                pos,
                format!("expected a directive, found string {:?}", name.text),
            );
            return;
        }
        match name.text.as_str() {
            "module" => self.module(pos, args),
            "skillmod" => self.skillmod(pos, args),
            "repo" => self.repo(pos, args),
            "map" => self.map(pos, args),
            "replace" => self.replace(pos, args),
            "disable" => self.disable(pos, args),
            other => {
                let message = format!("unknown directive {other:?}");
                self.error(pos, message)
            }
        }
    }

    fn want(&mut self, pos: &Position, name: &str, args: &[Token], n: usize) -> bool {
        if args.len() == n {
            return true;
        }
        let plural = if n == 1 { "" } else { "s" };
        self.error(
            pos.clone(),
            format!("{name} expects {n} argument{plural}; got {}", args.len()),
        );
        false
    }

    fn repo_path(&mut self, token: &Token, kind: &str) -> Option<RepoPath> {
        match RepoPath::new(token.text.as_str()) {
            Ok(path) => Some(path),
            Err(err) => {
                let reason = match err {
                    crate::StoreError::InvalidRepoPath { reason, .. } => reason,
                    other => other.to_string(),
                };
                let pos = self.pos(token);
                self.error(
                    pos,
                    format!("invalid {kind} path {:?}: {reason}", token.text),
                );
                None
            }
        }
    }

    fn module(&mut self, pos: Position, args: &[Token]) {
        if !self.want(&pos, "module", args, 1) {
            return;
        }
        if let Some(first) = &self.module_pos {
            let message = format!("duplicate module directive (first declared at {first})");
            self.error(pos, message);
            return;
        }
        self.module_pos = Some(pos.clone());
        if self.layer != Layer::Repository {
            self.error(
                pos,
                format!(
                    "module is only allowed in the committed skill.mod, not in the {} layer",
                    self.layer
                ),
            );
            return;
        }
        if let Some(path) = self.repo_path(&args[0], "module") {
            self.manifest.module = Some(path);
        }
    }

    fn skillmod(&mut self, pos: Position, args: &[Token]) {
        if !self.want(&pos, "skillmod", args, 1) {
            return;
        }
        if let Some(first) = &self.skillmod_pos {
            let message = format!("duplicate skillmod directive (first declared at {first})");
            self.error(pos, message);
            return;
        }
        self.skillmod_pos = Some(pos.clone());
        if args[0].text != super::FORMAT_VERSION.to_string() {
            let message = format!("unsupported skillmod version {:?} (want 1)", args[0].text);
            self.error(pos, message);
        }
    }

    fn repo(&mut self, pos: Position, args: &[Token]) {
        if args.len() != 5 {
            self.error(
                pos,
                format!(
                    "repo expects <path> <version> from git <URL>; got {} arguments",
                    args.len()
                ),
            );
            return;
        }
        if args[2].text != "from" {
            let p = self.pos(&args[2]);
            self.error(
                p,
                format!("repo source must start with from; got {:?}", args[2].text),
            );
            return;
        }
        if args[3].text != "git" {
            let p = self.pos(&args[3]);
            self.error(
                p,
                format!("unsupported source kind {:?} (want git)", args[3].text),
            );
            return;
        }
        let path = self.repo_path(&args[0], "repository");
        let version = match Version::parse(&args[1].text) {
            Ok(v) => Some(v),
            Err(_) => {
                let p = self.pos(&args[1]);
                self.error(
                    p,
                    format!(
                        "invalid canonical semantic version {:?} for {}; versions must be canonical tags (v1.2.3) or pseudo-versions",
                        args[1].text, args[0].text
                    ),
                );
                None
            }
        };
        let source = match GitUrl::parse(&args[4].text) {
            Ok(url) => Some(url),
            Err(err) => {
                let reason = match err {
                    crate::StoreError::InvalidGitUrl { reason, .. } => reason,
                    other => other.to_string(),
                };
                let p = self.pos(&args[4]);
                self.error(p, format!("invalid Git source: {reason}"));
                None
            }
        };
        if let (Some(path), Some(version), Some(source)) = (path, version, source) {
            self.manifest.repos.push(RepoDecl {
                path,
                version,
                source,
                pos: Some(pos),
            });
        }
    }

    fn map(&mut self, pos: Position, args: &[Token]) {
        if args.len() != 2 {
            let hint = if args.len() == 4 && args[2].text == "as" {
                "; aliases are not supported (a skill's name comes from its SKILL.md)"
            } else {
                ""
            };
            self.error(
                pos,
                format!(
                    "map expects <repo> <directory>; got {} arguments{hint}",
                    args.len()
                ),
            );
            return;
        }
        let repo = self.repo_path(&args[0], "repository");
        let dir = match SkillDir::new(&args[1].text) {
            Ok(dir) => Some(dir),
            Err(err) => {
                let reason = match err {
                    crate::StoreError::UnsafePath { reason, .. } => reason,
                    other => other.to_string(),
                };
                let p = self.pos(&args[1]);
                self.error(
                    p,
                    format!(
                        "map directory {:?} must be a relative path within the repository: {reason}",
                        args[1].text
                    ),
                );
                None
            }
        };
        if let (Some(repo), Some(dir)) = (repo, dir) {
            self.manifest.maps.push(MapDecl {
                repo,
                dir,
                pos: Some(pos),
            });
        }
    }

    fn replace(&mut self, pos: Position, args: &[Token]) {
        if args.len() != 4 {
            self.error(
                pos,
                format!(
                    "replace expects <repo> => local <directory>; got {} arguments",
                    args.len()
                ),
            );
            return;
        }
        if !args[1].is("=>") {
            let p = self.pos(&args[1]);
            self.error(p, "replace is missing =>");
            return;
        }
        if args[2].text != "local" {
            let p = self.pos(&args[2]);
            self.error(
                p,
                format!("replacement target must be local; got {:?}", args[2].text),
            );
            return;
        }
        if let Some(repo) = self.repo_path(&args[0], "repository") {
            self.manifest.replaces.push(ReplaceDecl {
                repo,
                local_dir: args[3].text.clone(),
                pos: Some(pos),
            });
        }
    }

    fn disable(&mut self, pos: Position, args: &[Token]) {
        if !self.want(&pos, "disable", args, 1) {
            return;
        }
        self.manifest.disables.push(DisableDecl {
            name: args[0].text.clone(),
            pos: Some(pos),
        });
    }
}

fn repeatable(name: &str) -> bool {
    matches!(name, "repo" | "map" | "replace" | "disable")
}

impl Manifest {
    /// Parses and validates `text` as a manifest for `layer`.
    ///
    /// `path` is used only for diagnostic positions. On failure, every
    /// error found is returned; warnings never cause failure.
    pub fn parse(layer: Layer, path: Option<&Path>, text: &str) -> Result<Parsed, Diagnostics> {
        let file = path.map(Path::to_path_buf);
        let first_pos = Position {
            file: file.clone(),
            line: 1,
            column: 1,
        };
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(Diagnostics(vec![Diagnostic {
                severity: Severity::Error,
                pos: Some(first_pos),
                message: format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
            }]));
        }
        let mut parser = Parser {
            file,
            layer,
            diags: Vec::new(),
            manifest: Manifest::new(layer),
            module_pos: None,
            skillmod_pos: None,
        };
        let mut block: Option<Token> = None;
        for (index, raw_line) in text.split('\n').enumerate() {
            let line_no = (index + 1) as u32;
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let tokens = match lex_line(line, line_no) {
                Ok(tokens) => tokens,
                Err((column, message)) => {
                    let pos = Position {
                        file: parser.file.clone(),
                        line: line_no,
                        column,
                    };
                    parser.error(pos, message);
                    continue;
                }
            };
            if tokens.is_empty() {
                continue;
            }
            if let Some(open) = &block {
                if tokens[0].is(")") {
                    if tokens.len() != 1 {
                        let pos = parser.pos(&tokens[1]);
                        parser.error(pos, "unexpected tokens after )");
                    }
                    block = None;
                    continue;
                }
                let mut bad = false;
                for token in &tokens {
                    if token.is("(") || token.is(")") {
                        let pos = parser.pos(token);
                        let message =
                            format!("unexpected {} inside {} block", token.text, open.text);
                        parser.error(pos, message);
                        bad = true;
                    }
                }
                if bad {
                    continue;
                }
                let mut full = Vec::with_capacity(tokens.len() + 1);
                full.push(Token {
                    text: open.text.clone(),
                    quoted: false,
                    line: tokens[0].line,
                    column: tokens[0].column,
                });
                full.extend(tokens);
                parser.directive(&full);
                continue;
            }
            if tokens[0].is(")") {
                let pos = parser.pos(&tokens[0]);
                parser.error(pos, "unexpected )");
                continue;
            }
            if tokens.len() >= 2 && tokens[1].is("(") {
                if tokens.len() != 2 {
                    let pos = parser.pos(&tokens[2]);
                    parser.error(pos, "unexpected tokens after (");
                    continue;
                }
                if tokens[0].quoted || !repeatable(&tokens[0].text) {
                    let pos = parser.pos(&tokens[0]);
                    let message = format!("{} cannot be a block directive", tokens[0].text);
                    parser.error(pos, message);
                    continue;
                }
                block = Some(tokens[0].clone());
                continue;
            }
            parser.directive(&tokens);
        }
        if let Some(open) = block {
            let pos = parser.pos(&open);
            let message = format!("{} block is missing closing )", open.text);
            parser.error(pos, message);
        }
        if parser.skillmod_pos.is_none() {
            parser.error(first_pos, "missing skillmod 1 directive");
        }

        let Parser {
            mut diags,
            manifest,
            ..
        } = parser;
        let warnings = match super::validate::validate(&manifest) {
            Ok(warnings) => warnings,
            Err(Diagnostics(all)) => all,
        };
        diags.extend(warnings);
        let (errors, warnings): (Vec<_>, Vec<_>) = diags
            .into_iter()
            .partition(|d| d.severity == Severity::Error);
        if errors.is_empty() {
            Ok(Parsed { manifest, warnings })
        } else {
            let mut all = errors;
            all.extend(warnings);
            all.sort_by(|a, b| a.pos.cmp(&b.pos));
            Err(Diagnostics(all))
        }
    }
}

type LexError = (u32, String);

fn lex_line(line: &str, line_no: u32) -> Result<Vec<Token>, LexError> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\x0b' | b'\x0c');
    while i < bytes.len() {
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'#' || line[i..].starts_with("//") {
            break;
        }
        let column = (i + 1) as u32;
        let token = |text: &str, quoted: bool| Token {
            text: text.to_owned(),
            quoted,
            line: line_no,
            column,
        };
        match bytes[i] {
            b'(' | b')' => {
                tokens.push(token(&line[i..i + 1], false));
                i += 1;
                continue;
            }
            b'=' if line[i..].starts_with("=>") => {
                tokens.push(token("=>", false));
                i += 2;
                continue;
            }
            b'"' | b'`' => {
                let quote = bytes[i];
                let start = i;
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if quote == b'"' && bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return Err((column, "unterminated quoted string".to_owned()));
                }
                let literal = &line[start..i];
                let value = unquote(literal)
                    .map_err(|e| (column, format!("invalid quoted string: {e}")))?;
                tokens.push(token(&value, true));
                continue;
            }
            _ => {}
        }
        let start = i;
        while i < bytes.len()
            && !is_space(bytes[i])
            && bytes[i] != b'('
            && bytes[i] != b')'
            && !line[i..].starts_with("=>")
        {
            i += 1;
        }
        if start == i {
            i += 1;
        }
        // `i` may land inside a multi-byte character only if the loop above
        // stopped on an ASCII byte, so slicing is always on a boundary.
        tokens.push(token(&line[start..i], false));
    }
    Ok(tokens)
}

/// Go `strconv.Unquote` for `"..."` and `` `...` `` literals.
pub(crate) fn unquote(literal: &str) -> Result<String, String> {
    if literal.len() < 2 {
        return Err("too short".to_owned());
    }
    if let Some(inner) = literal.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
        if inner.contains('`') {
            return Err("unexpected backquote".to_owned());
        }
        return Ok(inner.replace('\r', ""));
    }
    let inner = literal
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "missing quotes".to_owned())?;
    let mut out: Vec<u8> = Vec::with_capacity(inner.len());
    let mut chars = inner.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => return Err("unescaped double quote".to_owned()),
            '\n' => return Err("newline in string".to_owned()),
            '\\' => {
                let (_, e) = chars
                    .next()
                    .ok_or_else(|| "trailing backslash".to_owned())?;
                let simple = match e {
                    'a' => Some(b'\x07'),
                    'b' => Some(b'\x08'),
                    'f' => Some(b'\x0c'),
                    'n' => Some(b'\n'),
                    'r' => Some(b'\r'),
                    't' => Some(b'\t'),
                    'v' => Some(b'\x0b'),
                    '\\' => Some(b'\\'),
                    '"' => Some(b'"'),
                    _ => None,
                };
                if let Some(b) = simple {
                    out.push(b);
                    continue;
                }
                let mut take = |n: usize, radix: u32| -> Result<u32, String> {
                    let mut value = 0u32;
                    for _ in 0..n {
                        let (_, d) = chars.next().ok_or_else(|| "short escape".to_owned())?;
                        let digit = d
                            .to_digit(radix)
                            .ok_or_else(|| format!("invalid escape digit {d:?}"))?;
                        value = value * radix + digit;
                    }
                    Ok(value)
                };
                match e {
                    'x' => out.push(take(2, 16)? as u8),
                    '0'..='7' => {
                        let rest = take(2, 8)?;
                        let value = (e as u32 - '0' as u32) * 64 + rest;
                        if value > 255 {
                            return Err("octal escape out of range".to_owned());
                        }
                        out.push(value as u8);
                    }
                    'u' | 'U' => {
                        let n = if e == 'u' { 4 } else { 8 };
                        let value = take(n, 16)?;
                        let c = char::from_u32(value)
                            .ok_or_else(|| "invalid Unicode code point".to_owned())?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                    other => return Err(format!("unknown escape \\{other}")),
                }
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    String::from_utf8(out).map_err(|_| "string is not valid UTF-8".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_punctuation_strings_and_comments() {
        let tokens = lex_line(r#"replace a/b=>local "x y" # c"#, 1).unwrap();
        let texts: Vec<_> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["replace", "a/b", "=>", "local", "x y"]);
        assert_eq!(tokens[1].column, 9);
        let tokens = lex_line("repo ( // comment", 3).unwrap();
        assert_eq!(tokens.len(), 2);
        assert!(lex_line(r#"map x "unterminated"#, 1).is_err());
    }

    #[test]
    fn unquote_go_escapes() {
        assert_eq!(unquote(r#""a\tb\"c\\""#).unwrap(), "a\tb\"c\\");
        assert_eq!(unquote(r#""\x41\101é\U0001F600""#).unwrap(), "AAé😀");
        assert_eq!(unquote("`raw\\n`").unwrap(), "raw\\n");
        assert!(unquote(r#""\q""#).is_err());
        assert!(unquote(r#""\xZZ""#).is_err());
    }
}
