package modfile

import (
	"net/url"
	"path"
	"regexp"
	"strconv"
	"strings"

	"github.com/suhaibinator/skillmod/internal/repopath"
	"golang.org/x/mod/semver"
)

var validAlias = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)

// Validate checks the semantic invariants of f. Parse and ParseOverlay call it
// automatically; it is exported for programmatically assembled manifests.
func Validate(f *File) error {
	if f == nil {
		return Diagnostics{{Message: "nil manifest"}}
	}
	var diagnostics Diagnostics
	defaultPos := Position{File: f.Path, Line: 1, Column: 1}
	if f.Overlay {
		validateOverlayShape(f, &diagnostics)
	} else {
		if f.Module == "" {
			diagnostics.Add(defaultPos, "missing module directive")
		}
		if f.Skillmod == "" {
			diagnostics.Add(defaultPos, "missing skillmod 1 directive")
		}
	}
	if f.Module != "" {
		validateLogicalPath("module", f.Module, positionOr(f.ModulePos, defaultPos), &diagnostics)
	}
	if f.Skillmod != "" {
		version, err := strconv.Atoi(f.Skillmod)
		if err != nil || version != 1 {
			diagnostics.Add(positionOr(f.SkillmodPos, defaultPos), "unsupported skillmod version %q (want 1)", f.Skillmod)
		}
	}

	repositories := make(map[string]Position)
	for _, repo := range f.Repos {
		validateLogicalPath("repository", repo.Path, repo.Pos, &diagnostics)
		validateVersion(repo.Path, repo.Version, repo.Pos, &diagnostics)
		if first, ok := repositories[repo.Path]; ok {
			diagnostics.Add(repo.Pos, "duplicate repository %s (first declared at %s)", repo.Path, first)
		} else {
			repositories[repo.Path] = repo.Pos
		}
		if repo.Source == nil {
			diagnostics.Add(repo.Pos, "repo %s must declare an explicit Git source", repo.Path)
		} else {
			validateSource(*repo.Source, repo.Pos, &diagnostics)
		}
	}

	aliases := make(map[string]Position)
	for _, mapping := range f.Maps {
		validateLogicalPath("repository", mapping.Repo, mapping.Pos, &diagnostics)
		if mapping.Dir == "" || isAbsolutePath(mapping.Dir) || escapesRoot(mapping.Dir) {
			diagnostics.Add(mapping.Pos, "map %q directory must be a relative path within the repository", mapping.Alias)
		}
		validateAlias("map", mapping.Alias, mapping.Pos, &diagnostics)
		if first, ok := aliases[mapping.Alias]; ok {
			diagnostics.Add(mapping.Pos, "duplicate map alias %q (first declared at %s)", mapping.Alias, first)
		} else {
			aliases[mapping.Alias] = mapping.Pos
		}
	}

	replacements := make(map[string]Position)
	for _, replacement := range f.Replaces {
		validateLogicalPath("repository", replacement.Repo, replacement.Pos, &diagnostics)
		if first, ok := replacements[replacement.Repo]; ok {
			diagnostics.Add(replacement.Pos, "duplicate replacement for %s (first declared at %s)", replacement.Repo, first)
		} else {
			replacements[replacement.Repo] = replacement.Pos
		}
		if strings.TrimSpace(replacement.LocalPath) == "" {
			diagnostics.Add(replacement.Pos, "local replacement directory cannot be empty")
		}
	}

	disables := make(map[string]Position)
	for _, disable := range f.Disables {
		validateAlias("disable", disable.Alias, disable.Pos, &diagnostics)
		if mappedAt, ok := aliases[disable.Alias]; ok {
			diagnostics.Add(disable.Pos, "alias %q cannot be both mapped and disabled (map declared at %s)", disable.Alias, mappedAt)
		}
		if first, ok := disables[disable.Alias]; ok {
			diagnostics.Add(disable.Pos, "duplicate disable of %q (first declared at %s)", disable.Alias, first)
		} else {
			disables[disable.Alias] = disable.Pos
		}
	}
	return diagnostics.err()
}

// ValidateOverlay checks that f contains only directives meaningful in an
// overlay. It does not mutate f or set its Overlay flag.
func ValidateOverlay(f *File) error {
	if f == nil {
		return Diagnostics{{Message: "nil manifest"}}
	}
	copy := f.Clone()
	copy.Overlay = true
	return Validate(copy)
}

func validateOverlayShape(f *File, diagnostics *Diagnostics) {
	if f.Module != "" {
		diagnostics.Add(f.ModulePos, "module is not allowed in an overlay")
	}
	if f.Skillmod != "" {
		diagnostics.Add(f.SkillmodPos, "skillmod is not allowed in an overlay")
	}
}

func validateSource(source Source, pos Position, diagnostics *Diagnostics) {
	if strings.TrimSpace(source.URL) == "" {
		diagnostics.Add(pos, "Git source URL cannot be empty")
		return
	}
	if isRelativeGitSource(source.URL) {
		diagnostics.Add(pos, "relative Git source %q is not allowed; use an absolute URL or path (or replace => local for development)", source.URL)
	}
}

func isRelativeGitSource(raw string) bool {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return false
	}
	slashed := filepathSlash(raw)
	if path.IsAbs(slashed) {
		return false
	}
	if hasDrivePrefix(slashed) {
		return len(slashed) < 3 || slashed[2] != '/'
	}
	if parsed, err := url.Parse(raw); err == nil && parsed.Scheme != "" {
		return false
	}
	colon := strings.IndexByte(raw, ':')
	separator := strings.IndexAny(raw, `/\\`)
	if colon > 0 && (separator < 0 || colon < separator) {
		return false
	}
	return true
}

func validateVersion(repoPath, version string, pos Position, diagnostics *Diagnostics) {
	if !semver.IsValid(version) || semver.Canonical(version) != version {
		diagnostics.Add(pos, "invalid canonical semantic version %q for %s", version, repoPath)
	}
}

func validateLogicalPath(kind, value string, pos Position, diagnostics *Diagnostics) {
	if err := repopath.Check(value); err != nil {
		diagnostics.Add(pos, "invalid %s path %q: %v", kind, value, err)
	}
}

func validateAlias(directive, alias string, pos Position, diagnostics *Diagnostics) {
	if !validAlias.MatchString(alias) {
		diagnostics.Add(pos, "invalid %s alias %q: use lowercase letters, digits, and single hyphens", directive, alias)
	}
}

func filepathSlash(value string) string { return strings.ReplaceAll(value, "\\", "/") }

func isAbsolutePath(value string) bool {
	slashed := filepathSlash(value)
	if path.IsAbs(slashed) {
		return true
	}
	return hasDrivePrefix(slashed)
}

func hasDrivePrefix(value string) bool {
	return len(value) >= 2 && isASCIIAlpha(value[0]) && value[1] == ':'
}

func isASCIIAlpha(value byte) bool {
	return 'a' <= value && value <= 'z' || 'A' <= value && value <= 'Z'
}

func escapesRoot(value string) bool {
	clean := path.Clean(filepathSlash(value))
	return clean == ".." || strings.HasPrefix(clean, "../")
}

func positionOr(pos, fallback Position) Position {
	if pos.File == "" && pos.Line == 0 {
		return fallback
	}
	return pos
}
