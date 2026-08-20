// Package modfile parses and formats skill.mod files.
package modfile

import "fmt"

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

// Source locates a Git repository.
//
// The source kind is intentionally not represented: Git is the only transport
// understood by skillmod manifests.
type Source struct {
	URL string
}

// Key returns a stable representation suitable for consistency checks.
func (s Source) Key() string { return s.URL }

// File is the parsed form of a skill.mod or overlay file. Regular files must
// declare a module and language version. Overlays contain only repository,
// mapping, replacement, and disable directives.
type File struct {
	Path     string
	Overlay  bool
	Module   string
	Skillmod string

	ModulePos   Position
	SkillmodPos Position

	Repos    []Repo
	Maps     []Map
	Replaces []Replace
	Disables []Disable
}

// Repo declares the immutable Version of a repository identified by Path.
type Repo struct {
	Path    string
	Version string
	Source  *Source
	Pos     Position
}

// Map projects Dir from Repo into the consumer's skill roots as Alias.
type Map struct {
	Repo  string
	Dir   string
	Alias string
	Pos   Position
}

// Replace redirects Repo to a local working directory.
type Replace struct {
	Repo      string
	LocalPath string
	Pos       Position
}

// Disable suppresses a mapping with Alias from a lower-precedence layer.
type Disable struct {
	Alias string
	Pos   Position
}

// Clone returns an independent shallow-data copy of f.
func (f *File) Clone() *File {
	if f == nil {
		return nil
	}
	c := *f
	c.Repos = cloneRepos(f.Repos)
	c.Maps = append([]Map(nil), f.Maps...)
	c.Replaces = append([]Replace(nil), f.Replaces...)
	c.Disables = append([]Disable(nil), f.Disables...)
	return &c
}

func cloneRepos(in []Repo) []Repo {
	out := append([]Repo(nil), in...)
	for i := range out {
		if out[i].Source != nil {
			source := *out[i].Source
			out[i].Source = &source
		}
	}
	return out
}
