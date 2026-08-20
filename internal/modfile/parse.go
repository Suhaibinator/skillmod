package modfile

import (
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"unicode"
)

type token struct {
	text string
	pos  Position
}

const maxManifestBytes = 4 << 20

// Parse parses and validates a regular skill.mod file.
func Parse(path string, data []byte) (*File, error) {
	return parse(path, data, false)
}

// ParseOverlay parses and validates a skill.local.mod or user overlay.
func ParseOverlay(path string, data []byte) (*File, error) {
	return parse(path, data, true)
}

// Read reads and parses a regular skill.mod file.
func Read(path string) (*File, error) {
	data, err := readManifestBytes(path)
	if err != nil {
		return nil, err
	}
	return Parse(path, data)
}

// ReadOverlay reads and parses a local or user overlay.
func ReadOverlay(path string) (*File, error) {
	data, err := readManifestBytes(path)
	if err != nil {
		return nil, err
	}
	return ParseOverlay(path, data)
}

func readManifestBytes(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	data, err := io.ReadAll(io.LimitReader(file, maxManifestBytes+1))
	if err != nil {
		return nil, err
	}
	return data, nil
}

func parse(path string, data []byte, overlay bool) (*File, error) {
	if len(data) > maxManifestBytes {
		return nil, Diagnostics{{
			Pos:     Position{File: path, Line: 1, Column: 1},
			Message: fmt.Sprintf("manifest exceeds %d bytes", maxManifestBytes),
		}}
	}
	f := &File{Path: path, Overlay: overlay}
	var diagnostics Diagnostics
	var block token

	lines := strings.Split(strings.ReplaceAll(string(data), "\r\n", "\n"), "\n")
	for lineNumber, line := range lines {
		tokens, lexErr := lexLine(path, lineNumber+1, line)
		if lexErr != nil {
			diagnostics = append(diagnostics, *lexErr)
			continue
		}
		if len(tokens) == 0 {
			continue
		}

		if block.text != "" {
			if tokens[0].text == ")" {
				if len(tokens) != 1 {
					diagnostics.Add(tokens[1].pos, "unexpected tokens after )")
				}
				block = token{}
				continue
			}
			for _, tok := range tokens {
				if tok.text == "(" || tok.text == ")" {
					diagnostics.Add(tok.pos, "unexpected %s inside %s block", tok.text, block.text)
					continue
				}
			}
			directive := token{text: block.text, pos: tokens[0].pos}
			parseDirective(f, append([]token{directive}, tokens...), &diagnostics)
			continue
		}

		if tokens[0].text == ")" {
			diagnostics.Add(tokens[0].pos, "unexpected )")
			continue
		}
		if len(tokens) >= 2 && tokens[1].text == "(" {
			if len(tokens) != 2 {
				diagnostics.Add(tokens[2].pos, "unexpected tokens after (")
				continue
			}
			if !repeatableDirective(tokens[0].text) {
				diagnostics.Add(tokens[0].pos, "%s cannot be a block directive", tokens[0].text)
				continue
			}
			block = tokens[0]
			continue
		}
		parseDirective(f, tokens, &diagnostics)
	}
	if block.text != "" {
		diagnostics.Add(block.pos, "%s block is missing closing )", block.text)
	}

	if err := Validate(f); err != nil {
		if ds, ok := err.(Diagnostics); ok {
			diagnostics = append(diagnostics, ds...)
		} else {
			diagnostics.Add(Position{File: path}, "%v", err)
		}
	}
	if err := diagnostics.err(); err != nil {
		return nil, err
	}
	return f, nil
}

func repeatableDirective(name string) bool {
	switch name {
	case "skill", "require", "depends", "use", "pin", "exclude", "replace", "disable":
		return true
	default:
		return false
	}
}

func parseDirective(f *File, tokens []token, diagnostics *Diagnostics) {
	if len(tokens) == 0 {
		return
	}
	name, args := tokens[0], tokens[1:]
	want := func(n int) bool {
		if len(args) == n {
			return true
		}
		diagnostics.Add(name.pos, "%s expects %d argument%s; got %d", name.text, n, plural(n), len(args))
		return false
	}

	switch name.text {
	case "module":
		if !want(1) {
			return
		}
		if f.Module != "" {
			diagnostics.Add(name.pos, "duplicate module directive (first declared at %s)", f.ModulePos)
			return
		}
		f.Module, f.ModulePos = args[0].text, name.pos
	case "skillmod":
		if !want(1) {
			return
		}
		if f.Skillmod != "" {
			diagnostics.Add(name.pos, "duplicate skillmod directive (first declared at %s)", f.SkillmodPos)
			return
		}
		f.Skillmod, f.SkillmodPos = args[0].text, name.pos
	case "source":
		if f.Source != nil {
			diagnostics.Add(name.pos, "duplicate source directive (first declared at %s)", f.SourcePos)
			return
		}
		source, next, ok := parseSource(args, 0, false, diagnostics, name.pos)
		if ok {
			if next != len(args) {
				diagnostics.Add(args[next].pos, "unexpected argument %q after source", args[next].text)
				return
			}
			f.Source, f.SourcePos = source, name.pos
		}
	case "skill":
		if !want(2) {
			return
		}
		f.Skills = append(f.Skills, Skill{Name: args[0].text, Dir: args[1].text, Pos: name.pos})
	case "require":
		if len(args) < 2 {
			diagnostics.Add(name.pos, "require expects a module path and version")
			return
		}
		req := Require{Path: args[0].text, Version: args[1].text, Pos: name.pos}
		if len(args) > 2 {
			source, next, ok := parseSource(args, 2, true, diagnostics, name.pos)
			if !ok {
				return
			}
			if next != len(args) {
				diagnostics.Add(args[next].pos, "unexpected require argument %q", args[next].text)
				return
			}
			req.Source = source
		}
		f.Requires = append(f.Requires, req)
	case "depends":
		if !want(2) {
			return
		}
		f.Depends = append(f.Depends, Depend{Skill: args[0].text, Target: args[1].text, Pos: name.pos})
	case "use":
		if !want(1) {
			return
		}
		f.Uses = append(f.Uses, Use{Target: args[0].text, Pos: name.pos})
	case "pin":
		if !want(2) {
			return
		}
		f.Pins = append(f.Pins, Pin{Path: args[0].text, Version: args[1].text, Pos: name.pos})
	case "exclude":
		if !want(2) {
			return
		}
		f.Excludes = append(f.Excludes, Exclude{Path: args[0].text, Version: args[1].text, Pos: name.pos})
	case "disable":
		if !want(1) {
			return
		}
		f.Disables = append(f.Disables, Disable{Target: args[0].text, Pos: name.pos})
	case "replace":
		parseReplace(f, name, args, diagnostics)
	default:
		diagnostics.Add(name.pos, "unknown directive %q", name.text)
	}
}

func parseReplace(f *File, directive token, args []token, diagnostics *Diagnostics) {
	arrow := -1
	for i := range args {
		if args[i].text == "=>" {
			if arrow >= 0 {
				diagnostics.Add(args[i].pos, "replace contains more than one =>")
				return
			}
			arrow = i
		}
	}
	if arrow < 0 {
		diagnostics.Add(directive.pos, "replace is missing =>")
		return
	}
	if arrow < 1 || arrow > 2 {
		diagnostics.Add(directive.pos, "replace left side must be a module path and optional version")
		return
	}
	if arrow == len(args)-1 {
		diagnostics.Add(args[arrow].pos, "replace is missing a target after =>")
		return
	}

	rep := Replace{OldPath: args[0].text, Pos: directive.pos}
	if arrow == 2 {
		rep.OldVersion = args[1].text
	}
	right := args[arrow+1:]
	if right[0].text == "local" {
		if len(right) != 2 {
			diagnostics.Add(right[0].pos, "local replacement expects exactly one directory")
			return
		}
		rep.LocalPath = right[1].text
		f.Replaces = append(f.Replaces, rep)
		return
	}
	if len(right) == 1 && looksLikeLocalPath(right[0].text) {
		rep.LocalPath = right[0].text
		f.Replaces = append(f.Replaces, rep)
		return
	}

	rep.NewPath = right[0].text
	i := 1
	if i < len(right) && right[i].text != "from" {
		rep.NewVersion = right[i].text
		i++
	}
	if i < len(right) {
		source, next, ok := parseSource(right, i, true, diagnostics, directive.pos)
		if !ok {
			return
		}
		rep.Source = source
		i = next
	}
	if i != len(right) {
		diagnostics.Add(right[i].pos, "unexpected replacement argument %q", right[i].text)
		return
	}
	f.Replaces = append(f.Replaces, rep)
}

func parseSource(tokens []token, at int, withFrom bool, diagnostics *Diagnostics, pos Position) (*Source, int, bool) {
	if withFrom {
		if at >= len(tokens) || tokens[at].text != "from" {
			if at < len(tokens) {
				diagnostics.Add(tokens[at].pos, "expected from; got %q", tokens[at].text)
			} else {
				diagnostics.Add(pos, "expected source after from")
			}
			return nil, at, false
		}
		at++
	}
	if len(tokens)-at < 2 {
		diagnostics.Add(pos, "source expects a kind and URL")
		return nil, at, false
	}
	kindToken, urlToken := tokens[at], tokens[at+1]
	kind := SourceKind(kindToken.text)
	if kind != SourceGit && kind != SourceRegistry {
		diagnostics.Add(kindToken.pos, "unsupported source kind %q (want git or registry)", kindToken.text)
		return nil, at, false
	}
	source := &Source{Kind: kind, URL: urlToken.text}
	at += 2
	if at < len(tokens) && tokens[at].text == "subdir" {
		if at+1 >= len(tokens) {
			diagnostics.Add(tokens[at].pos, "subdir expects a directory")
			return nil, at, false
		}
		source.Subdir = tokens[at+1].text
		at += 2
	}
	return source, at, true
}

func looksLikeLocalPath(path string) bool {
	return path == "." || path == ".." || strings.HasPrefix(path, "./") ||
		strings.HasPrefix(path, "../") || filepath.IsAbs(path) || filepath.VolumeName(path) != ""
}

func plural(n int) string {
	if n == 1 {
		return ""
	}
	return "s"
}

func lexLine(path string, lineNumber int, line string) ([]token, *Diagnostic) {
	var tokens []token
	for i := 0; i < len(line); {
		for i < len(line) && unicode.IsSpace(rune(line[i])) {
			i++
		}
		if i >= len(line) || line[i] == '#' || strings.HasPrefix(line[i:], "//") {
			break
		}
		pos := Position{File: path, Line: lineNumber, Column: i + 1}
		switch line[i] {
		case '(', ')':
			tokens = append(tokens, token{text: line[i : i+1], pos: pos})
			i++
			continue
		case '=', '>':
			if strings.HasPrefix(line[i:], "=>") {
				tokens = append(tokens, token{text: "=>", pos: pos})
				i += 2
				continue
			}
		case '"', '`':
			quote := line[i]
			start := i
			closed := false
			i++
			for i < len(line) {
				if quote == '"' && line[i] == '\\' {
					i += 2
					continue
				}
				if line[i] == quote {
					i++
					closed = true
					break
				}
				i++
			}
			if !closed {
				d := Diagnostic{Pos: pos, Message: "unterminated quoted string"}
				return nil, &d
			}
			value, err := strconv.Unquote(line[start:i])
			if err != nil {
				d := Diagnostic{Pos: pos, Message: fmt.Sprintf("invalid quoted string: %v", err)}
				return nil, &d
			}
			tokens = append(tokens, token{text: value, pos: pos})
			continue
		}

		start := i
		for i < len(line) && !unicode.IsSpace(rune(line[i])) && line[i] != '(' && line[i] != ')' {
			if strings.HasPrefix(line[i:], "=>") {
				break
			}
			i++
		}
		if start == i {
			i++
		}
		tokens = append(tokens, token{text: line[start:i], pos: pos})
	}
	return tokens, nil
}
