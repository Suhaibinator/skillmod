package engine

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/resolve"
	"github.com/suhaibinator/skillmod/internal/source"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

func TestOfflineResolutionLoaderAuthenticatesAndLoadsBoundCacheEntry(t *testing.T) {
	t.Parallel()
	paths := testPaths(t)
	loader, err := NewLoader(paths, nil, true)
	if err != nil {
		t.Fatal(err)
	}
	const modulePath = "example.com/acme/offline"
	const version = "v1.0.0"
	locator := &modfile.Source{Kind: modfile.SourceGit, URL: "https://example.com/acme/offline.git"}
	manifest := []byte("module " + modulePath + "\nskillmod 1\nsource git \"" + locator.URL + "\"\n")
	entry := installEngineArtifact(t, loader.Cache, modulePath, version, manifest, cacheSourceKey(locator))
	sums := sumfile.New()
	for _, checksum := range entryChecksums(entry) {
		if err := sums.Add(checksum); err != nil {
			t.Fatal(err)
		}
	}
	resolution := loader.ForResolution([]*sumfile.File{sums}, true)
	request := resolve.LoadRequest{
		Path: modulePath, Version: version, Source: locator,
		OriginalPath: modulePath, OriginalVersion: version,
	}
	file, err := resolution.Load(context.Background(), request)
	if err != nil {
		t.Fatal(err)
	}
	if file.Module != modulePath {
		t.Fatalf("loaded module = %q", file.Module)
	}
	recorded, ok := resolution.Entry(modulePath, version)
	if !ok || recorded.Hash != entry.Hash {
		t.Fatalf("resolution entry = %#v, %v", recorded, ok)
	}
}

func TestOfflineLoaderRejectsCacheEntryBoundToDifferentSource(t *testing.T) {
	t.Parallel()
	paths := testPaths(t)
	loader, err := NewLoader(paths, nil, true)
	if err != nil {
		t.Fatal(err)
	}
	const modulePath = "example.com/acme/bound"
	const version = "v1.0.0"
	requested := &modfile.Source{Kind: modfile.SourceGit, URL: "https://example.com/requested.git"}
	manifest := []byte("module " + modulePath + "\nskillmod 1\nsource git \"" + requested.URL + "\"\n")
	installEngineArtifact(t, loader.Cache, modulePath, version, manifest, "sha256:different-source")
	_, err = loader.Load(context.Background(), resolve.LoadRequest{Path: modulePath, Version: version, Source: requested})
	if err == nil || !strings.Contains(err.Error(), "not bound to its declared source") {
		t.Fatalf("offline source-binding error = %v", err)
	}
}

func TestChecksumMismatchWinsBeforeDependencyManifestParse(t *testing.T) {
	t.Parallel()
	paths := testPaths(t)
	loader, err := NewLoader(paths, nil, true)
	if err != nil {
		t.Fatal(err)
	}
	const modulePath = "example.com/acme/untrusted"
	const version = "v1.0.0"
	locator := &modfile.Source{Kind: modfile.SourceRegistry, URL: "https://registry.example.com"}
	// Deliberately invalid: if parsed, this reports a missing skillmod
	// directive. The pre-parse checksum gate must reject it first.
	manifest := []byte("module " + modulePath + "\n")
	entry := installEngineArtifact(t, loader.Cache, modulePath, version, manifest, cacheSourceKey(locator))
	sums := sumfile.New()
	if err := sums.Add(sumfile.Entry{Module: modulePath, Version: version, Kind: sumfile.Tree, Hash: "h1:wrong"}); err != nil {
		t.Fatal(err)
	}
	if err := sums.Add(sumfile.Entry{Module: modulePath, Version: version, Kind: sumfile.Manifest, Hash: entry.ModHash}); err != nil {
		t.Fatal(err)
	}
	resolution := loader.ForResolution([]*sumfile.File{sums}, false)
	_, err = resolution.Load(context.Background(), resolve.LoadRequest{
		Path: modulePath, Version: version, Source: locator,
		OriginalPath: modulePath, OriginalVersion: version,
	})
	if err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("Load checksum gate error = %v", err)
	}
	if strings.Contains(err.Error(), "missing skillmod") {
		t.Fatalf("manifest was parsed before authentication: %v", err)
	}
}

func TestResolutionEntryMapsAreIsolatedAndMapEffectiveIdentity(t *testing.T) {
	t.Parallel()
	loader := &Loader{}
	first := loader.ForResolution(nil, false)
	second := loader.ForResolution(nil, false)
	entryA := modcache.Entry{ModulePath: "example.com/fork/a", Version: "v1.2.0", Hash: "h1:a"}
	entryB := modcache.Entry{ModulePath: "example.com/fork/b", Version: "v1.3.0", Hash: "h1:b"}
	request := resolve.LoadRequest{
		Path: "example.com/fork/a", Version: "v1.2.0",
		OriginalPath: "example.com/original", OriginalVersion: "v1.0.0",
	}
	first.recordEntry(request, entryA)
	request.Path, request.Version = "example.com/fork/b", "v1.3.0"
	second.recordEntry(request, entryB)

	if got, _ := first.Entry("example.com/original", "v1.0.0"); got.Hash != "h1:a" {
		t.Fatalf("first original mapping = %#v", got)
	}
	if got, _ := first.Entry("example.com/fork/a", "v1.2.0"); got.Hash != "h1:a" {
		t.Fatalf("first effective mapping = %#v", got)
	}
	if got, _ := second.Entry("example.com/original", "v1.0.0"); got.Hash != "h1:b" {
		t.Fatalf("second original mapping = %#v", got)
	}
	if got, _ := first.Entry("example.com/fork/b", "v1.3.0"); got.Hash != "" {
		t.Fatalf("resolution maps leaked across scopes: %#v", got)
	}
}

func TestLoadLayersPrecedenceAndRepoOnlyIsolation(t *testing.T) {
	repository := t.TempDir()
	paths := testPaths(t)
	writeEngineFile(t, filepath.Join(repository, "skill.mod"), `module example.com/acme/root
skillmod 1
require example.com/acme/shared v1.2.0 from git "https://example.com/shared.git"
use example.com/acme/shared/review
`)
	writeEngineFile(t, paths.UserMod(), `require example.com/acme/shared v1.0.0 from git "https://example.com/old.git"
require example.com/acme/personal v1.0.0 from registry "https://registry.example.com"
use example.com/acme/personal/debug
`)
	writeEngineFile(t, filepath.Join(repository, "skill.local.mod"), `pin example.com/acme/shared v1.2.0
`)
	layers, err := LoadLayers(repository, paths)
	if err != nil {
		t.Fatal(err)
	}
	if !layers.UserPresent || !layers.LocalPresent || len(layers.Base.Requires) != 2 || layers.Base.Requires[0].Version != "v1.2.0" {
		t.Fatalf("loaded layers = %#v", layers)
	}

	// Repo-only operations must not even parse personal layers. Corrupt both
	// and ensure the committed manifest remains independently usable.
	writeEngineFile(t, paths.UserMod(), "this is malformed\n")
	writeEngineFile(t, filepath.Join(repository, "skill.local.mod"), "this is malformed\n")
	repoOnly, err := LoadLayersWithOptions(repository, paths, LoadLayerOptions{RepoOnly: true})
	if err != nil {
		t.Fatalf("repo-only load read a malformed personal layer: %v", err)
	}
	if repoOnly.UserPresent || repoOnly.LocalPresent || !reflect.DeepEqual(repoOnly.Base, repoOnly.Repo) {
		t.Fatalf("repo-only layers unexpectedly include personal state: %#v", repoOnly)
	}
	if _, err := LoadLayers(repository, paths); err == nil {
		t.Fatal("ordinary layered load accepted malformed personal state")
	}
}

func testPaths(t *testing.T) config.Paths {
	t.Helper()
	root := t.TempDir()
	return config.Paths{
		Cache:  filepath.Join(root, "cache"),
		Config: filepath.Join(root, "config"),
		State:  filepath.Join(root, "state"),
	}
}

func installEngineArtifact(t *testing.T, cache *modcache.Cache, modulePath, version string, manifest []byte, sourceKey string) modcache.Entry {
	t.Helper()
	archive, err := source.BuildZip(modulePath, version, []source.File{{Name: "skill.mod", Data: manifest}})
	if err != nil {
		t.Fatal(err)
	}
	entry, err := cache.Install(source.Artifact{
		ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive, SourceKey: sourceKey,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = filepath.Walk(cache.Root, func(path string, info os.FileInfo, err error) error {
			if err == nil {
				_ = os.Chmod(path, 0o755)
			}
			return nil
		})
	})
	return entry
}

func writeEngineFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}
