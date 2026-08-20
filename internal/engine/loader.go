// Package engine connects the pure resolver to Git, registries, the immutable
// module cache, and checksum files.
package engine

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/resolve"
	"github.com/suhaibinator/skillmod/internal/source"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

type Loader struct {
	Paths       config.Paths
	Cache       *modcache.Cache
	Credentials *config.Credentials
	Proxy       string
	Offline     bool

	mu      sync.Mutex
	entries map[string]modcache.Entry
}

// EntryLookup provides the immutable cache entry used for one resolved module.
// A resolution-scoped loader implements this interface without sharing entries
// with earlier or later layered resolutions.
type EntryLookup interface {
	Entry(modulePath, version string) (modcache.Entry, bool)
	Entries() []modcache.Entry
}

// ResolutionLoader applies the checksum policy for one resolver invocation.
// Keeping the entry map on this value is important: overlays can replace the
// same original module version with different effective content, so a shared
// Loader entry map cannot safely describe more than one resolution result.
type ResolutionLoader struct {
	loader *Loader
	sums   []*sumfile.File
	frozen bool

	mu      sync.Mutex
	entries map[string]modcache.Entry
}

func NewLoader(paths config.Paths, credentials *config.Credentials, offline bool) (*Loader, error) {
	cache, err := modcache.New(paths.ModCache())
	if err != nil {
		return nil, err
	}
	return &Loader{
		Paths: paths, Cache: cache, Credentials: credentials,
		Proxy: os.Getenv("SKILLPROXY"), Offline: offline,
		entries: make(map[string]modcache.Entry),
	}, nil
}

// ForResolution returns a loader scoped to one dependency graph and its
// applicable checksum layers. Existing checksums are enforced before a
// dependency manifest is parsed. In frozen mode both the tree and manifest
// hashes must already be present.
func (loader *Loader) ForResolution(sums []*sumfile.File, frozen bool) *ResolutionLoader {
	return &ResolutionLoader{
		loader:  loader,
		sums:    append([]*sumfile.File(nil), sums...),
		frozen:  frozen,
		entries: make(map[string]modcache.Entry),
	}
}

func (loader *ResolutionLoader) Versions(ctx context.Context, request resolve.LoadRequest) ([]string, error) {
	return loader.loader.Versions(ctx, request)
}

func (loader *ResolutionLoader) Load(ctx context.Context, request resolve.LoadRequest) (*modfile.File, error) {
	return loader.loader.load(ctx, request, loader.checkEntry, loader.recordEntry)
}

func (loader *ResolutionLoader) Entry(modulePath, version string) (modcache.Entry, bool) {
	loader.mu.Lock()
	defer loader.mu.Unlock()
	entry, ok := loader.entries[entryKey(modulePath, version)]
	return entry, ok
}

// Entries returns every immutable artifact whose manifest was accepted during
// this resolution, including lower versions loaded by MVS but not selected in
// the final build list. Frozen reruns need checksums for those manifests too.
func (loader *ResolutionLoader) Entries() []modcache.Entry {
	loader.mu.Lock()
	defer loader.mu.Unlock()
	return uniqueEntries(loader.entries)
}

func (loader *ResolutionLoader) checkEntry(_ resolve.LoadRequest, entry modcache.Entry) error {
	return checkEntrySums(entry, loader.sums, loader.frozen)
}

func (loader *ResolutionLoader) recordEntry(request resolve.LoadRequest, entry modcache.Entry) {
	loader.mu.Lock()
	loader.entries[entryKey(request.OriginalPath, request.OriginalVersion)] = entry
	loader.entries[entryKey(request.Path, request.Version)] = entry
	loader.mu.Unlock()
}

func (loader *Loader) Versions(ctx context.Context, request resolve.LoadRequest) ([]string, error) {
	if request.Local() {
		if request.Version != "" {
			return []string{request.Version}, nil
		}
		return nil, nil
	}
	if err := validateStableSourceLocator(request.Source); err != nil {
		return nil, err
	}
	if loader.Offline {
		entries, err := loader.Cache.List(request.Path)
		if err != nil {
			return nil, err
		}
		versions := make([]string, 0, len(entries))
		for _, entry := range entries {
			versions = append(versions, entry.Version)
		}
		return versions, nil
	}
	fetcher, err := loader.fetcher(request.Source)
	if err != nil {
		return nil, err
	}
	versions, err := fetcher.List(ctx, request.Path)
	if err != nil {
		return nil, err
	}
	out := make([]string, 0, len(versions))
	for _, version := range versions {
		out = append(out, version.Version)
	}
	sort.Strings(out)
	return out, nil
}

func (loader *Loader) Load(ctx context.Context, request resolve.LoadRequest) (*modfile.File, error) {
	return loader.load(ctx, request, nil, loader.recordEntry)
}

func (loader *Loader) load(
	ctx context.Context,
	request resolve.LoadRequest,
	check func(resolve.LoadRequest, modcache.Entry) error,
	record func(resolve.LoadRequest, modcache.Entry),
) (*modfile.File, error) {
	if request.Local() {
		path := filepath.Join(request.LocalPath, "skill.mod")
		manifest, err := modfile.Read(path)
		if err != nil {
			return nil, err
		}
		if request.Path != "" && manifest.Module != request.Path {
			return nil, fmt.Errorf("local replacement %s declares module %s, want %s", path, manifest.Module, request.Path)
		}
		return manifest, nil
	}
	if request.Source == nil {
		return nil, fmt.Errorf("module %s has no explicit source", request.Path)
	}
	if err := validateStableSourceLocator(request.Source); err != nil {
		return nil, err
	}
	var entry modcache.Entry
	var manifest *modfile.File
	accept := func(candidate modcache.Entry) error {
		// Authenticate the immutable entry before parsing skill.mod. This
		// ordering prevents a modified manifest from introducing transitive
		// dependencies before its recorded checksum is checked.
		if check != nil {
			if err := check(request, candidate); err != nil {
				return err
			}
		}
		manifestPath := filepath.Join(filepath.Dir(candidate.Dir), "skill.mod")
		parsed, err := modfile.Read(manifestPath)
		if err != nil {
			return err
		}
		if parsed.Module != request.Path {
			return fmt.Errorf("%s@%s declares module %s", request.Path, request.Version, parsed.Module)
		}
		if parsed.Source != nil && !parsed.Source.Equal(*request.Source) {
			return fmt.Errorf(
				"%s@%s declares source %s, but was requested from %s",
				request.Path, request.Version, sourceDescription(parsed.Source), sourceDescription(request.Source),
			)
		}
		manifest = parsed
		return nil
	}
	var err error
	if loader.Offline {
		entry, err = loader.Cache.Lookup(request.Path, request.Version)
		if err == nil {
			expected := cacheSourceKey(request.Source)
			if entry.SourceKey != expected {
				return nil, fmt.Errorf("cached module %s@%s is not bound to its declared source; run an online sync", request.Path, request.Version)
			}
			err = loader.Cache.Verify(entry)
			if err == nil {
				err = accept(entry)
			}
		}
	} else {
		var fetcher source.Fetcher
		fetcher, err = loader.fetcher(request.Source)
		if err == nil {
			entry, err = loader.Cache.EnsureFromValidated(
				ctx, request.Path, request.Version, cacheSourceKey(request.Source), fetcher, accept,
			)
		}
	}
	if err != nil {
		return nil, err
	}
	if manifest == nil {
		return nil, fmt.Errorf("module %s@%s passed cache validation without a manifest", request.Path, request.Version)
	}
	finalManifestPath := filepath.Join(filepath.Dir(entry.Dir), "skill.mod")
	if manifest.Path != finalManifestPath {
		manifest, err = modfile.Read(finalManifestPath)
		if err != nil {
			return nil, err
		}
	}
	if record != nil {
		record(request, entry)
	}
	return manifest, nil
}

func (loader *Loader) recordEntry(request resolve.LoadRequest, entry modcache.Entry) {
	loader.mu.Lock()
	loader.entries[entryKey(request.OriginalPath, request.OriginalVersion)] = entry
	loader.entries[entryKey(request.Path, request.Version)] = entry
	loader.mu.Unlock()
}

func (loader *Loader) Entry(modulePath, version string) (modcache.Entry, bool) {
	loader.mu.Lock()
	defer loader.mu.Unlock()
	entry, ok := loader.entries[entryKey(modulePath, version)]
	return entry, ok
}

func (loader *Loader) Entries() []modcache.Entry {
	loader.mu.Lock()
	defer loader.mu.Unlock()
	return uniqueEntries(loader.entries)
}

// ResolveVersion applies the configured proxy chain and resolves a user-facing
// version query without installing the module.
func (loader *Loader) ResolveVersion(ctx context.Context, modulePath, query string, locator *modfile.Source) (source.Version, error) {
	fetcher, err := loader.fetcher(locator)
	if err != nil {
		return source.Version{}, err
	}
	return fetcher.Resolve(ctx, modulePath, query)
}

func (loader *Loader) fetcher(locator *modfile.Source) (source.Fetcher, error) {
	if locator == nil {
		return nil, errors.New("missing source locator")
	}
	if err := validateStableSourceLocator(locator); err != nil {
		return nil, err
	}
	token := ""
	if locator.Kind == modfile.SourceRegistry && loader.Credentials != nil {
		token = loader.Credentials.Token(locator.URL)
	}
	manager := source.Manager{VCSCacheDir: loader.Paths.VCSCache()}
	if loader.Credentials != nil {
		manager.RegistryToken = loader.Credentials.Token
	}
	direct, err := manager.Open(sourceSpec(*locator, token, loader.Offline))
	if err != nil {
		return nil, err
	}
	if loader.Proxy == "" || locator.Kind == modfile.SourceRegistry {
		return direct, nil
	}
	proxies, allowDirect, off, err := manager.ParseProxyList(loader.Proxy)
	if err != nil {
		return nil, err
	}
	if off {
		return nil, errors.New("module access disabled by SKILLPROXY=off")
	}
	chain := source.Chain(proxies)
	if allowDirect {
		chain = append(chain, direct)
	}
	if len(chain) == 0 {
		return nil, errors.New("SKILLPROXY contains no usable source")
	}
	return chain, nil
}

func sourceSpec(locator modfile.Source, token string, offline bool) source.Spec {
	return source.Spec{Kind: source.Kind(locator.Kind), URL: locator.URL, Subdir: locator.Subdir, Token: token, Offline: offline}
}

func cacheSourceKey(locator *modfile.Source) string {
	if locator == nil {
		return ""
	}
	digest := sha256.Sum256([]byte(locator.Key()))
	return "sha256:" + hex.EncodeToString(digest[:])
}

func validateStableSourceLocator(locator *modfile.Source) error {
	if locator == nil {
		return errors.New("missing source locator")
	}
	if locator.Kind == modfile.SourceGit && isRelativeGitLocator(locator.URL) {
		return fmt.Errorf("relative Git source %q is not stable for the global module cache; use an absolute URL or path (or replace => local for development)", locator.URL)
	}
	return nil
}

func isRelativeGitLocator(raw string) bool {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return false
	}
	if filepath.IsAbs(raw) || strings.HasPrefix(raw, `\\`) {
		return false
	}
	// Recognize an absolute Windows drive path even when validating a manifest
	// on a non-Windows machine.
	if len(raw) >= 2 && (('a' <= raw[0] && raw[0] <= 'z') || ('A' <= raw[0] && raw[0] <= 'Z')) && raw[1] == ':' {
		return len(raw) < 3 || raw[2] != '/' && raw[2] != '\\'
	}
	if parsed, err := url.Parse(raw); err == nil && parsed.Scheme != "" {
		return false
	}
	// Git's SCP-like SSH syntax (user@host:path) is a stable remote locator.
	colon := strings.IndexByte(raw, ':')
	separator := strings.IndexAny(raw, `/\\`)
	if colon > 0 && (separator < 0 || colon < separator) {
		return false
	}
	return true
}

func sourceDescription(locator *modfile.Source) string {
	if locator == nil {
		return "<none>"
	}
	description := fmt.Sprintf("%s %q", locator.Kind, locator.URL)
	if locator.Subdir != "" {
		description += fmt.Sprintf(" subdir %q", locator.Subdir)
	}
	return description
}

func checkEntrySums(entry modcache.Entry, sums []*sumfile.File, frozen bool) error {
	checksums := []sumfile.Entry{
		{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash},
		{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: entry.ModHash},
	}
	for _, checksum := range checksums {
		observed := false
		for _, file := range sums {
			found, err := file.Check(checksum)
			if err != nil {
				return err
			}
			observed = observed || found
		}
		if !observed && frozen {
			return fmt.Errorf("missing checksum for %s@%s in frozen mode", checksum.Module, checksum.Version)
		}
	}
	return nil
}

func uniqueEntries(entries map[string]modcache.Entry) []modcache.Entry {
	unique := make(map[string]modcache.Entry, len(entries))
	for _, entry := range entries {
		unique[entryKey(entry.ModulePath, entry.Version)] = entry
	}
	result := make([]modcache.Entry, 0, len(unique))
	for _, entry := range unique {
		result = append(result, entry)
	}
	sort.Slice(result, func(i, j int) bool {
		if result[i].ModulePath != result[j].ModulePath {
			return result[i].ModulePath < result[j].ModulePath
		}
		return result[i].Version < result[j].Version
	})
	return result
}

func entryKey(modulePath, version string) string { return modulePath + "\x00" + version }
