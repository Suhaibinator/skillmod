package modfile

import (
	"net/url"
	"path"
	"regexp"
	"strconv"
	"strings"

	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

var validSkillName = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)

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
		validateModulePath(f.Module, positionOr(f.ModulePos, defaultPos), &diagnostics)
	}
	if f.Skillmod != "" {
		version, err := strconv.Atoi(f.Skillmod)
		if err != nil || version != 1 {
			diagnostics.Add(positionOr(f.SkillmodPos, defaultPos), "unsupported skillmod version %q (want 1)", f.Skillmod)
		}
	}
	if f.Source != nil {
		validateSource(*f.Source, positionOr(f.SourcePos, defaultPos), &diagnostics)
	}

	skillNames := make(map[string]Position)
	for _, skill := range f.Skills {
		if !validSkillName.MatchString(skill.Name) {
			diagnostics.Add(skill.Pos, "invalid skill name %q: use lowercase letters, digits, and single hyphens", skill.Name)
		}
		if first, ok := skillNames[skill.Name]; ok {
			diagnostics.Add(skill.Pos, "duplicate skill %q (first declared at %s)", skill.Name, first)
		} else {
			skillNames[skill.Name] = skill.Pos
		}
		if skill.Dir == "" || path.IsAbs(filepathSlash(skill.Dir)) || escapesRoot(skill.Dir) {
			diagnostics.Add(skill.Pos, "skill %q directory must be a relative path within the module", skill.Name)
		}
	}

	requirePaths := make(map[string]Position)
	for _, req := range f.Requires {
		validateModuleVersion(req.Path, req.Version, req.Pos, &diagnostics)
		if first, ok := requirePaths[req.Path]; ok {
			diagnostics.Add(req.Pos, "duplicate requirement for %s (first declared at %s)", req.Path, first)
		} else {
			requirePaths[req.Path] = req.Pos
		}
		if req.Source == nil {
			diagnostics.Add(req.Pos, "require %s must declare an explicit source with from git or from registry", req.Path)
		} else {
			validateSource(*req.Source, req.Pos, &diagnostics)
		}
	}

	dependPairs := make(map[string]Position)
	for _, dep := range f.Depends {
		if _, ok := skillNames[dep.Skill]; !ok && !f.Overlay {
			diagnostics.Add(dep.Pos, "depends refers to unexported skill %q", dep.Skill)
		}
		if dep.Target == "" {
			diagnostics.Add(dep.Pos, "depends target cannot be empty")
		}
		key := dep.Skill + "\x00" + dep.Target
		if first, ok := dependPairs[key]; ok {
			diagnostics.Add(dep.Pos, "duplicate dependency from %s to %s (first declared at %s)", dep.Skill, dep.Target, first)
		} else {
			dependPairs[key] = dep.Pos
		}
	}

	uses := make(map[string]Position)
	for _, use := range f.Uses {
		if use.Target == "" {
			diagnostics.Add(use.Pos, "use target cannot be empty")
		}
		if first, ok := uses[use.Target]; ok {
			diagnostics.Add(use.Pos, "duplicate use of %s (first declared at %s)", use.Target, first)
		} else {
			uses[use.Target] = use.Pos
		}
	}

	pins := make(map[string]Position)
	for _, pin := range f.Pins {
		validateModuleVersion(pin.Path, pin.Version, pin.Pos, &diagnostics)
		if first, ok := pins[pin.Path]; ok {
			diagnostics.Add(pin.Pos, "duplicate pin for %s (first declared at %s)", pin.Path, first)
		} else {
			pins[pin.Path] = pin.Pos
		}
	}

	excludes := make(map[string]Position)
	for _, exclude := range f.Excludes {
		validateModuleVersion(exclude.Path, exclude.Version, exclude.Pos, &diagnostics)
		key := exclude.Path + "\x00" + exclude.Version
		if first, ok := excludes[key]; ok {
			diagnostics.Add(exclude.Pos, "duplicate exclusion of %s %s (first declared at %s)", exclude.Path, exclude.Version, first)
		} else {
			excludes[key] = exclude.Pos
		}
	}

	replacements := make(map[string]Position)
	for _, replace := range f.Replaces {
		validateModulePath(replace.OldPath, replace.Pos, &diagnostics)
		if replace.OldVersion != "" {
			validateModuleVersion(replace.OldPath, replace.OldVersion, replace.Pos, &diagnostics)
		}
		key := replace.OldPath + "\x00" + replace.OldVersion
		if first, ok := replacements[key]; ok {
			diagnostics.Add(replace.Pos, "duplicate replacement for %s (first declared at %s)", replace.OldPath, first)
		} else {
			replacements[key] = replace.Pos
		}
		if replace.IsLocal() {
			if replace.NewPath != "" || replace.NewVersion != "" || replace.Source != nil {
				diagnostics.Add(replace.Pos, "local replacement cannot also name a module or source")
			}
			if replace.LocalPath == "" {
				diagnostics.Add(replace.Pos, "local replacement directory cannot be empty")
			}
			continue
		}
		if replace.NewPath == "" {
			diagnostics.Add(replace.Pos, "replacement must name a module or local directory")
			continue
		}
		validateModulePath(replace.NewPath, replace.Pos, &diagnostics)
		if replace.NewVersion != "" {
			validateModuleVersion(replace.NewPath, replace.NewVersion, replace.Pos, &diagnostics)
		}
		if replace.Source != nil {
			validateSource(*replace.Source, replace.Pos, &diagnostics)
		}
	}

	disables := make(map[string]Position)
	for _, disable := range f.Disables {
		if disable.Target == "" {
			diagnostics.Add(disable.Pos, "disable target cannot be empty")
		}
		if first, ok := disables[disable.Target]; ok {
			diagnostics.Add(disable.Pos, "duplicate disable of %s (first declared at %s)", disable.Target, first)
		} else {
			disables[disable.Target] = disable.Pos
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
	if f.Source != nil {
		diagnostics.Add(f.SourcePos, "source is not allowed in an overlay")
	}
	for _, skill := range f.Skills {
		diagnostics.Add(skill.Pos, "skill exports are not allowed in an overlay")
	}
	for _, dep := range f.Depends {
		diagnostics.Add(dep.Pos, "depends is not allowed in an overlay")
	}
}

func validateSource(source Source, pos Position, diagnostics *Diagnostics) {
	if source.Kind != SourceGit && source.Kind != SourceRegistry {
		diagnostics.Add(pos, "unsupported source kind %q (want git or registry)", source.Kind)
	}
	if strings.TrimSpace(source.URL) == "" {
		diagnostics.Add(pos, "source URL cannot be empty")
	}
	if source.Kind == SourceGit && isRelativeGitSource(source.URL) {
		diagnostics.Add(pos, "relative Git source %q is not allowed; use an absolute URL or path (or replace => local for development)", source.URL)
	}
	if source.Subdir != "" && (path.IsAbs(filepathSlash(source.Subdir)) || escapesRoot(source.Subdir)) {
		diagnostics.Add(pos, "source subdir must stay within the source root")
	}
}

func isRelativeGitSource(raw string) bool {
	raw = strings.TrimSpace(raw)
	if raw == "" || path.IsAbs(filepathSlash(raw)) {
		return false
	}
	if len(raw) >= 2 && (('a' <= raw[0] && raw[0] <= 'z') || ('A' <= raw[0] && raw[0] <= 'Z')) && raw[1] == ':' {
		return len(raw) < 3 || raw[2] != '/' && raw[2] != '\\'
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

func validateModuleVersion(modulePath, version string, pos Position, diagnostics *Diagnostics) {
	validateModulePath(modulePath, pos, diagnostics)
	if !semver.IsValid(version) || semver.Canonical(version) != version {
		diagnostics.Add(pos, "invalid canonical semantic version %q for %s", version, modulePath)
		return
	}
	_, pathMajor, ok := module.SplitPathVersion(modulePath)
	if !ok {
		return // validateModulePath already reports the malformed path.
	}
	if err := module.CheckPathMajor(version, pathMajor); err != nil {
		diagnostics.Add(pos, "%v", err)
	}
}

func validateModulePath(modulePath string, pos Position, diagnostics *Diagnostics) {
	if err := module.CheckPath(modulePath); err != nil {
		diagnostics.Add(pos, "invalid module path %q: %v", modulePath, err)
	}
}

func filepathSlash(value string) string { return strings.ReplaceAll(value, "\\", "/") }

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
