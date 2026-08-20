// Package modfile parses and formats skill.mod files.
package modfile

import (
	"fmt"
	"path"
	"strings"
)

// Position identifies the start of a directive in a manifest.
type Position struct {
	File   string
	Line   int
	Column int
}

func (p Position) String() string {
	if p.File == "" {
		if p.Line == 0 {
			return ""
		}
		return fmt.Sprintf("%d:%d", p.Line, p.Column)
	}
	if p.Line == 0 {
		return p.File
	}
	return fmt.Sprintf("%s:%d:%d", p.File, p.Line, p.Column)
}

// SourceKind is a module transport understood by skillmod.
type SourceKind string

const (
	SourceGit      SourceKind = "git"
	SourceRegistry SourceKind = "registry"
)

// Source locates a module. Subdir addresses a module below the source root.
type Source struct {
	Kind   SourceKind
	URL    string
	Subdir string
}

// Equal reports whether two source locators are identical after harmless path
// normalization. URLs themselves are deliberately not rewritten.
func (s Source) Equal(other Source) bool {
	return s.Kind == other.Kind && s.URL == other.URL && cleanSubdir(s.Subdir) == cleanSubdir(other.Subdir)
}

// Key returns a stable representation suitable for consistency checks.
func (s Source) Key() string {
	return string(s.Kind) + "\x00" + s.URL + "\x00" + cleanSubdir(s.Subdir)
}

func cleanSubdir(dir string) string {
	dir = path.Clean(strings.ReplaceAll(dir, "\\", "/"))
	if dir == "." {
		return ""
	}
	return strings.TrimPrefix(dir, "./")
}

// File is the parsed form of a skill.mod or overlay file. Overlay files may
// contain requirements, uses, pins, exclusions, replacements, and disables,
// but may not declare or export a module.
type File struct {
	Path     string
	Overlay  bool
	Module   string
	Skillmod string
	Source   *Source

	ModulePos   Position
	SkillmodPos Position
	SourcePos   Position

	Skills   []Skill
	Requires []Require
	Depends  []Depend
	Uses     []Use
	Pins     []Pin
	Excludes []Exclude
	Replaces []Replace
	Disables []Disable
}

// Skill exports the directory Dir under Name.
type Skill struct {
	Name string
	Dir  string
	Pos  Position
}

// Require declares a minimum version for Path. Source may be nil when the
// loader can discover the module directly from its path.
type Require struct {
	Path    string
	Version string
	Source  *Source
	Pos     Position
}

// Depend makes one exported skill depend on another skill selector.
type Depend struct {
	Skill  string
	Target string
	Pos    Position
}

// Use selects a skill and its recursive skill dependencies for installation.
type Use struct {
	Target string
	Pos    Position
}

// Pin forces Path to Version. Resolution fails rather than violating a higher
// transitive minimum.
type Pin struct {
	Path    string
	Version string
	Pos     Position
}

// Exclude removes one module version from consideration.
type Exclude struct {
	Path    string
	Version string
	Pos     Position
}

// Replace redirects a module, optionally at one exact version. A replacement
// either names another module/source or a local directory.
type Replace struct {
	OldPath    string
	OldVersion string
	NewPath    string
	NewVersion string
	Source     *Source
	LocalPath  string
	Pos        Position
}

// IsLocal reports whether the replacement points at a working directory.
func (r Replace) IsLocal() bool { return r.LocalPath != "" }

// Disable removes a selected skill from an overlay. A disabled skill may not
// remain necessary as a dependency of another selected skill.
type Disable struct {
	Target string
	Pos    Position
}

// Clone returns an independent shallow-data copy of f.
func (f *File) Clone() *File {
	if f == nil {
		return nil
	}
	c := *f
	if f.Source != nil {
		s := *f.Source
		c.Source = &s
	}
	c.Skills = append([]Skill(nil), f.Skills...)
	c.Requires = cloneRequires(f.Requires)
	c.Depends = append([]Depend(nil), f.Depends...)
	c.Uses = append([]Use(nil), f.Uses...)
	c.Pins = append([]Pin(nil), f.Pins...)
	c.Excludes = append([]Exclude(nil), f.Excludes...)
	c.Replaces = cloneReplaces(f.Replaces)
	c.Disables = append([]Disable(nil), f.Disables...)
	return &c
}

func cloneRequires(in []Require) []Require {
	out := append([]Require(nil), in...)
	for i := range out {
		if out[i].Source != nil {
			s := *out[i].Source
			out[i].Source = &s
		}
	}
	return out
}

func cloneReplaces(in []Replace) []Replace {
	out := append([]Replace(nil), in...)
	for i := range out {
		if out[i].Source != nil {
			s := *out[i].Source
			out[i].Source = &s
		}
	}
	return out
}
