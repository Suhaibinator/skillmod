// Package app exposes root-aware, structured skillmod operations for both the
// command-line client and embedded API servers.
package app

import (
	"fmt"
	"sort"

	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/source"
)

// Scope identifies one manifest layer. Precedence is user, repo, then local.
type Scope string

const (
	ScopeRepo  Scope = "repo"
	ScopeLocal Scope = "local"
	ScopeUser  Scope = "user"
)

func (scope Scope) valid() bool {
	switch scope {
	case ScopeRepo, ScopeLocal, ScopeUser:
		return true
	default:
		return false
	}
}

// Manifest is the JSON-facing form of a skill.mod file. Source positions and
// filesystem-only parser state deliberately stay out of the API model.
type Manifest struct {
	Module   string        `json:"module,omitempty"`
	Skillmod string        `json:"skillmod,omitempty"`
	Repos    []Repository  `json:"repos"`
	Maps     []Mapping     `json:"maps"`
	Replaces []Replacement `json:"replaces"`
	Disables []string      `json:"disables"`
}

type Repository struct {
	Path    string `json:"path"`
	Version string `json:"version"`
	Source  string `json:"source"`
}

type Mapping struct {
	Repo  string `json:"repo"`
	Dir   string `json:"dir"`
	Alias string `json:"alias"`
}

type Replacement struct {
	Repo      string `json:"repo"`
	LocalPath string `json:"localPath"`
}

// LayerDocument is one on-disk manifest and its optimistic concurrency token.
type LayerDocument struct {
	Scope    Scope    `json:"scope"`
	Path     string   `json:"path"`
	Present  bool     `json:"present"`
	Revision string   `json:"revision"`
	Manifest Manifest `json:"manifest"`
}

type Provenance struct {
	Repositories map[string]Scope `json:"repositories"`
	Mappings     map[string]Scope `json:"mappings"`
	Replacements map[string]Scope `json:"replacements"`
	Disables     map[string]Scope `json:"disables"`
}

type CacheStatus struct {
	Repository string `json:"repository"`
	Version    string `json:"version"`
	Scope      Scope  `json:"scope"`
	State      string `json:"state"`
	Directory  string `json:"directory,omitempty"`
	Hash       string `json:"hash,omitempty"`
	Error      string `json:"error,omitempty"`
}

type MappingStatus struct {
	Alias        string `json:"alias"`
	Repository   string `json:"repository"`
	Directory    string `json:"directory"`
	MetadataName string `json:"metadataName,omitempty"`
	Description  string `json:"description,omitempty"`
	State        string `json:"state"`
	Error        string `json:"error,omitempty"`
}

type LinkHealth struct {
	State string `json:"state"`
	Error string `json:"error,omitempty"`
}

// WorkspaceSnapshot is assembled entirely from disk and process state. It
// never contacts a Git remote.
type WorkspaceSnapshot struct {
	Root       string                  `json:"root"`
	Layers     map[Scope]LayerDocument `json:"layers"`
	Effective  Manifest                `json:"effective"`
	Provenance Provenance              `json:"provenance"`
	Agents     []linker.Agent          `json:"agents"`
	Cache      []CacheStatus           `json:"cache"`
	Mappings   []MappingStatus         `json:"mappings"`
	Links      LinkHealth              `json:"links"`
}

// ConflictError reports an optimistic revision mismatch. HTTP adapters should
// translate it to status 409.
type ConflictError struct {
	Scope    Scope  `json:"scope"`
	Expected string `json:"expected"`
	Actual   string `json:"actual"`
}

func (err *ConflictError) Error() string {
	return fmt.Sprintf("%s manifest changed: expected revision %s, found %s", err.Scope, err.Expected, err.Actual)
}

type ApplyRequest struct {
	Scope            Scope    `json:"scope"`
	ExpectedRevision string   `json:"expectedRevision"`
	Manifest         Manifest `json:"manifest"`
}

type ApplyResult struct {
	Layer     LayerDocument `json:"layer"`
	Effective Manifest      `json:"effective"`
}

type VersionRequest struct {
	Repository string `json:"repository"`
	Query      string `json:"query,omitempty"`
	Source     string `json:"source,omitempty"`
	Offline    bool   `json:"offline,omitempty"`
}

type DownloadOptions struct {
	RepoOnly bool `json:"repoOnly,omitempty"`
	Frozen   bool `json:"frozen,omitempty"`
	Offline  bool `json:"offline,omitempty"`
}

type ResolvedRepository struct {
	Repository Repository `json:"repository"`
	Scope      Scope      `json:"scope"`
	LocalPath  string     `json:"localPath,omitempty"`
	Directory  string     `json:"directory"`
	Hash       string     `json:"hash,omitempty"`
}

type ResolvedSkill struct {
	Mapping      Mapping `json:"mapping"`
	MetadataName string  `json:"metadataName"`
	Description  string  `json:"description"`
	Directory    string  `json:"directory"`
}

type DownloadResult struct {
	Repositories []ResolvedRepository `json:"repositories"`
	Skills       []ResolvedSkill      `json:"skills"`
}

// InspectView preserves the CLI's original resolved-view JSON contract while
// still obtaining the data through Manager. Its exported field names are
// intentionally left untagged because they are the pre-UI CLI wire format.
type InspectView struct {
	Repos    []InspectRepository
	Mappings []InspectMapping
}

type InspectRepository struct {
	Config        modfile.Repo
	Entry         *modcache.Entry
	LocalRoot     string
	ChecksumScope uint8
}

type InspectMapping struct {
	Config       modfile.Map
	Repository   InspectRepository
	Dir          string
	MetadataName string
	Description  string
}

type SyncOptions struct {
	DownloadOptions
	Agents []linker.Agent `json:"agents,omitempty"`
}

type SyncResult struct {
	DownloadResult
	Links linker.Result `json:"links"`
}

type VerifyOptions struct {
	Agents []linker.Agent `json:"agents,omitempty"`
}

type VerifyResult struct {
	Repositories int `json:"repositories"`
	Skills       int `json:"skills"`
}

type DiscoverRequest struct {
	Repository string `json:"repository"`
	Version    string `json:"version,omitempty"`
	Source     string `json:"source,omitempty"`
	Offline    bool   `json:"offline,omitempty"`
}

type DiscoveredSkill struct {
	Dir         string `json:"dir"`
	Name        string `json:"name,omitempty"`
	Description string `json:"description,omitempty"`
	Error       string `json:"error,omitempty"`
}

type UpdateRequest struct {
	Scope        Scope    `json:"scope"`
	Repositories []string `json:"repositories,omitempty"`
	Offline      bool     `json:"offline,omitempty"`
	// Manifest selects an in-memory draft as the update base. Nil uses the
	// current on-disk layer.
	Manifest *Manifest `json:"manifest,omitempty"`
}

type VersionChange struct {
	Repository string `json:"repository"`
	From       string `json:"from"`
	To         string `json:"to"`
}

type UpdateResult struct {
	Manifest Manifest        `json:"manifest"`
	Changes  []VersionChange `json:"changes"`
}

type TidyRequest struct {
	ExpectedRevision string `json:"expectedRevision"`
}

type TidyResult struct {
	Layer        LayerDocument `json:"layer"`
	RemovedRepos []string      `json:"removedRepos"`
	RemovedSums  int           `json:"removedSums"`
}

type DiffRequest struct {
	Repository string `json:"repository"`
	From       string `json:"from,omitempty"`
	To         string `json:"to"`
	Source     string `json:"source,omitempty"`
	Offline    bool   `json:"offline,omitempty"`
	Content    bool   `json:"content,omitempty"`
}

type DiffChange struct {
	Path    string `json:"path"`
	Status  string `json:"status"`
	OldMode uint32 `json:"oldMode,omitempty"`
	NewMode uint32 `json:"newMode,omitempty"`
	Content string `json:"content,omitempty"`
}

type DiffResult struct {
	Repository  string       `json:"repository"`
	FromVersion string       `json:"fromVersion"`
	ToVersion   string       `json:"toVersion"`
	Changes     []DiffChange `json:"changes"`
}

// Version is re-exported as an alias so adapters do not need to import the
// transport package merely to expose resolution results.
type Version = source.Version

func manifestFromFile(file *modfile.File) Manifest {
	manifest := Manifest{Module: file.Module, Skillmod: file.Skillmod}
	manifest.Repos = make([]Repository, 0, len(file.Repos))
	for _, repo := range file.Repos {
		sourceURL := ""
		if repo.Source != nil {
			sourceURL = repo.Source.URL
		}
		manifest.Repos = append(manifest.Repos, Repository{Path: repo.Path, Version: repo.Version, Source: sourceURL})
	}
	manifest.Maps = make([]Mapping, 0, len(file.Maps))
	for _, mapping := range file.Maps {
		manifest.Maps = append(manifest.Maps, Mapping{Repo: mapping.Repo, Dir: mapping.Dir, Alias: mapping.Alias})
	}
	manifest.Replaces = make([]Replacement, 0, len(file.Replaces))
	for _, replacement := range file.Replaces {
		manifest.Replaces = append(manifest.Replaces, Replacement{Repo: replacement.Repo, LocalPath: replacement.LocalPath})
	}
	manifest.Disables = make([]string, 0, len(file.Disables))
	for _, disable := range file.Disables {
		manifest.Disables = append(manifest.Disables, disable.Alias)
	}
	sort.Slice(manifest.Repos, func(i, j int) bool {
		if manifest.Repos[i].Path != manifest.Repos[j].Path {
			return manifest.Repos[i].Path < manifest.Repos[j].Path
		}
		return manifest.Repos[i].Version < manifest.Repos[j].Version
	})
	sort.Slice(manifest.Maps, func(i, j int) bool {
		if manifest.Maps[i].Alias != manifest.Maps[j].Alias {
			return manifest.Maps[i].Alias < manifest.Maps[j].Alias
		}
		if manifest.Maps[i].Repo != manifest.Maps[j].Repo {
			return manifest.Maps[i].Repo < manifest.Maps[j].Repo
		}
		return manifest.Maps[i].Dir < manifest.Maps[j].Dir
	})
	sort.Slice(manifest.Replaces, func(i, j int) bool { return manifest.Replaces[i].Repo < manifest.Replaces[j].Repo })
	sort.Strings(manifest.Disables)
	return manifest
}

func (manifest Manifest) file(path string, overlay bool) *modfile.File {
	file := &modfile.File{Path: path, Overlay: overlay, Module: manifest.Module, Skillmod: manifest.Skillmod}
	position := modfile.Position{File: path, Line: 1, Column: 1}
	for _, repo := range manifest.Repos {
		var locator *modfile.Source
		if repo.Source != "" {
			locator = &modfile.Source{URL: repo.Source}
		}
		file.Repos = append(file.Repos, modfile.Repo{Path: repo.Path, Version: repo.Version, Source: locator, Pos: position})
	}
	for _, mapping := range manifest.Maps {
		file.Maps = append(file.Maps, modfile.Map{Repo: mapping.Repo, Dir: mapping.Dir, Alias: mapping.Alias, Pos: position})
	}
	for _, replacement := range manifest.Replaces {
		file.Replaces = append(file.Replaces, modfile.Replace{Repo: replacement.Repo, LocalPath: replacement.LocalPath, Pos: position})
	}
	for _, alias := range manifest.Disables {
		file.Disables = append(file.Disables, modfile.Disable{Alias: alias, Pos: position})
	}
	return file
}

func (manifest Manifest) clone() Manifest {
	clone := manifest
	clone.Repos = append([]Repository(nil), manifest.Repos...)
	clone.Maps = append([]Mapping(nil), manifest.Maps...)
	clone.Replaces = append([]Replacement(nil), manifest.Replaces...)
	clone.Disables = append([]string(nil), manifest.Disables...)
	return clone
}
