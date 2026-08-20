// Package resolve computes a deterministic module build list and selected
// skill graph from skill.mod files.
package resolve

import (
	"context"
	"fmt"
	"strings"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

// LoadRequest identifies the immutable module content a Loader should return.
// Path and Version are the effective target after replacement. OriginalPath
// and OriginalVersion retain the module identity used by MVS.
type LoadRequest struct {
	Path            string
	Version         string
	Source          *modfile.Source
	LocalPath       string
	OriginalPath    string
	OriginalVersion string
}

// Local reports whether this request addresses a developer working directory.
func (r LoadRequest) Local() bool { return r.LocalPath != "" }

// Loader abstracts Git, registry, cache, and local-directory module loading.
// Versions must return all available canonical semantic versions for Path.
// Load must return a parsed manifest for exactly the requested content.
type Loader interface {
	Versions(context.Context, LoadRequest) ([]string, error)
	Load(context.Context, LoadRequest) (*modfile.File, error)
}

// Resolver resolves layered manifests using Loader. Roots are ordered from the
// committed root manifest to successively higher-precedence overlays.
type Resolver struct {
	Loader Loader
}

// Result is a complete deterministic resolution.
type Result struct {
	// BuildList starts with the root module and then contains one selected
	// version per dependency module, sorted by module path.
	BuildList []Module
	// Skills contains only explicitly used skills and their recursive skill
	// dependencies, sorted by effective skill name.
	Skills []SelectedSkill
	// Why maps module paths and canonical skill selectors to one shortest known
	// path from the root that caused their inclusion.
	Why map[string][]string
}

// Module is one entry in the selected build list.
type Module struct {
	Path             string
	Version          string
	Source           *modfile.Source
	EffectivePath    string
	EffectiveVersion string
	LocalPath        string
	Replacement      *modfile.Replace
	File             *modfile.File
	Root             bool
	Why              []string
}

// SelectedSkill contains the source and export data needed to project a skill
// from a cache entry (or local replacement) into an agent skills directory.
type SelectedSkill struct {
	Selector      string
	Name          string
	Dir           string
	ModulePath    string
	ModuleVersion string
	Source        *modfile.Source
	EffectivePath string
	LocalPath     string
	Root          bool
	Dependencies  []string
	Why           []string
}

// ResolutionError includes a dependency path when one is available.
type ResolutionError struct {
	Message string
	Path    []string
	Cause   error
}

func (e *ResolutionError) Error() string {
	var b strings.Builder
	b.WriteString(e.Message)
	if len(e.Path) > 0 {
		b.WriteString(" (dependency path: ")
		b.WriteString(strings.Join(e.Path, " -> "))
		b.WriteByte(')')
	}
	if e.Cause != nil {
		fmt.Fprintf(&b, ": %v", e.Cause)
	}
	return b.String()
}

func (e *ResolutionError) Unwrap() error { return e.Cause }
