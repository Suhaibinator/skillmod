package app

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"

	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/skill"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

// Workspace returns a network-free snapshot of manifests, provenance, cache
// integrity, mapped skill metadata, detected agents, and managed link health.
func (manager *Manager) Workspace(ctx context.Context) (WorkspaceSnapshot, error) {
	if err := ctx.Err(); err != nil {
		return WorkspaceSnapshot{}, err
	}
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return WorkspaceSnapshot{}, err
	}
	defer lease.Close()

	layers := make(map[Scope]LayerDocument, 3)
	files := make(map[Scope]*modfile.File, 3)
	for _, scope := range []Scope{ScopeRepo, ScopeLocal, ScopeUser} {
		document, err := manager.ReadLayer(scope)
		if err != nil {
			return WorkspaceSnapshot{}, err
		}
		layers[scope] = document
		files[scope] = document.Manifest.file(document.Path, scope != ScopeRepo)
	}
	effective, err := effectiveFromFiles(files)
	if err != nil {
		return WorkspaceSnapshot{}, err
	}
	if err := manager.registerProject(); err != nil {
		return WorkspaceSnapshot{}, err
	}
	provenance := provenanceFor(files)
	agents := linker.DetectAgents(manager.root)
	snapshot := WorkspaceSnapshot{
		Root: manager.root, Layers: layers, Effective: manifestFromFile(effective),
		Provenance: provenance, Agents: agents,
	}

	cache, err := modcache.New(manager.paths.ModCache())
	if err != nil {
		return WorkspaceSnapshot{}, err
	}
	sums := map[Scope]*sumfile.File{ScopeRepo: sumfile.New(), ScopeLocal: sumfile.New(), ScopeUser: sumfile.New()}
	for _, scope := range []Scope{ScopeRepo, ScopeLocal, ScopeUser} {
		if scope != ScopeRepo && !layers[scope].Present {
			continue
		}
		sumPath := manager.sumPath(scope)
		sums[scope], err = sumfile.Read(sumPath)
		if err != nil {
			return WorkspaceSnapshot{}, err
		}
	}
	replacements := replacementIndex(effective)
	repositoryRoots := make(map[string]string, len(effective.Repos))
	for _, repository := range effective.Repos {
		status := CacheStatus{Repository: repository.Path, Version: repository.Version, Scope: provenance.Repositories[repository.Path]}
		if replacement, ok := replacements[repository.Path]; ok {
			root, resolveErr := resolveReplacementRoot(replacement, effective)
			if resolveErr != nil {
				status.State, status.Error = "invalid", resolveErr.Error()
			} else {
				status.State, status.Directory = "local", root
				repositoryRoots[repository.Path] = root
			}
			snapshot.Cache = append(snapshot.Cache, status)
			continue
		}
		entry, lookupErr := cache.Lookup(repository.Path, repository.Version)
		if errors.Is(lookupErr, fs.ErrNotExist) {
			status.State = "missing"
			snapshot.Cache = append(snapshot.Cache, status)
			continue
		}
		if lookupErr != nil {
			status.State, status.Error = "invalid", lookupErr.Error()
			snapshot.Cache = append(snapshot.Cache, status)
			continue
		}
		status.Directory, status.Hash = entry.Dir, entry.Hash
		if verifyErr := cache.Verify(entry); verifyErr != nil {
			status.State, status.Error = "invalid", verifyErr.Error()
			snapshot.Cache = append(snapshot.Cache, status)
			continue
		}
		if repository.Source == nil || entry.SourceKey != sourceKey(repository.Source.URL) {
			status.State, status.Error = "invalid", "cached snapshot belongs to a different Git source"
			snapshot.Cache = append(snapshot.Cache, status)
			continue
		}
		checksum := sumfile.Entry{Module: repository.Path, Version: repository.Version, Hash: entry.Hash}
		found, sumErr := sums[status.Scope].Check(checksum)
		switch {
		case sumErr != nil:
			status.State, status.Error = "invalid", sumErr.Error()
		case !found:
			status.State = "unverified"
			repositoryRoots[repository.Path] = entry.Dir
		default:
			status.State = "ready"
			repositoryRoots[repository.Path] = entry.Dir
		}
		snapshot.Cache = append(snapshot.Cache, status)
	}
	sort.Slice(snapshot.Cache, func(i, j int) bool { return snapshot.Cache[i].Repository < snapshot.Cache[j].Repository })

	allMappingsReady := true
	exports := make([]linker.Export, 0, len(effective.Maps))
	metadataNames := make(map[string]string)
	for _, mapping := range effective.Maps {
		mappingStatus := MappingStatus{Alias: mapping.Alias, Repository: mapping.Repo, Directory: mapping.Dir}
		root := repositoryRoots[mapping.Repo]
		if root == "" {
			mappingStatus.State = "unavailable"
			mappingStatus.Error = "repository snapshot is not ready"
			allMappingsReady = false
			snapshot.Mappings = append(snapshot.Mappings, mappingStatus)
			continue
		}
		metadata, validateErr := skill.ValidateMapping(root, mapping.Dir, mapping.Alias)
		if validateErr != nil {
			mappingStatus.State, mappingStatus.Error = "invalid", validateErr.Error()
			allMappingsReady = false
		} else if prior := metadataNames[metadata.Name]; prior != "" && prior != mapping.Alias {
			mappingStatus.State = "invalid"
			mappingStatus.Error = fmt.Sprintf("SKILL.md name %q is also mapped by %s", metadata.Name, prior)
			allMappingsReady = false
		} else {
			metadataNames[metadata.Name] = mapping.Alias
			mappingStatus.State = "ready"
			mappingStatus.MetadataName = metadata.Name
			mappingStatus.Description = metadata.Description
			directory := filepath.Join(root, filepath.Clean(mapping.Dir))
			exports = append(exports, linker.Export{Name: mapping.Alias, Dir: directory})
		}
		snapshot.Mappings = append(snapshot.Mappings, mappingStatus)
	}
	sort.Slice(snapshot.Mappings, func(i, j int) bool { return snapshot.Mappings[i].Alias < snapshot.Mappings[j].Alias })
	if !allMappingsReady {
		snapshot.Links = LinkHealth{State: "unavailable", Error: "one or more mappings are unavailable"}
		return snapshot, nil
	}
	projector, err := linker.New(manager.paths.State)
	if err != nil {
		return WorkspaceSnapshot{}, err
	}
	if err := projector.Verify(manager.root, exports, agents); err != nil {
		snapshot.Links = LinkHealth{State: "stale", Error: err.Error()}
	} else {
		snapshot.Links = LinkHealth{State: "ready"}
	}
	return snapshot, nil
}

func provenanceFor(files map[Scope]*modfile.File) Provenance {
	result := Provenance{
		Repositories: make(map[string]Scope), Mappings: make(map[string]Scope),
		Replacements: make(map[string]Scope), Disables: make(map[string]Scope),
	}
	for _, scope := range []Scope{ScopeUser, ScopeRepo, ScopeLocal} {
		file := files[scope]
		for _, repository := range file.Repos {
			result.Repositories[repository.Path] = scope
		}
		for _, replacement := range file.Replaces {
			result.Replacements[replacement.Repo] = scope
		}
		for _, disable := range file.Disables {
			result.Disables[disable.Alias] = scope
			delete(result.Mappings, disable.Alias)
		}
		for _, mapping := range file.Maps {
			result.Mappings[mapping.Alias] = scope
			delete(result.Disables, mapping.Alias)
		}
	}
	return result
}

func sourceKey(url string) string {
	digest := sha256.Sum256([]byte(url))
	return "sha256:" + hex.EncodeToString(digest[:])
}

func (manager *Manager) sumPath(scope Scope) string {
	switch scope {
	case ScopeLocal:
		return filepath.Join(manager.root, "skill.local.sum")
	case ScopeUser:
		return manager.paths.UserSum()
	default:
		return filepath.Join(manager.root, "skill.sum")
	}
}

func replacementIndex(file *modfile.File) map[string]modfile.Replace {
	index := make(map[string]modfile.Replace, len(file.Replaces))
	for _, replacement := range file.Replaces {
		index[replacement.Repo] = replacement
	}
	return index
}

func resolveReplacementRoot(replacement modfile.Replace, file *modfile.File) (string, error) {
	path := replacement.LocalPath
	if !filepath.IsAbs(path) {
		base := filepath.Dir(file.Path)
		if replacement.Pos.File != "" {
			base = filepath.Dir(replacement.Pos.File)
		}
		path = filepath.Join(base, path)
	}
	absolute, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(absolute)
	if err != nil {
		return "", err
	}
	info, err := os.Stat(resolved)
	if err != nil {
		return "", err
	}
	if !info.IsDir() {
		return "", fmt.Errorf("%s is not a directory", resolved)
	}
	return resolved, nil
}
