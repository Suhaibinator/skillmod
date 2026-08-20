package engine

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

func TestLoaderRejectsRelativeGitSourceIndependentOfWorkingDirectory(t *testing.T) {
	for _, name := range []string{"first", "second"} {
		t.Run(name, func(t *testing.T) {
			workingDirectory := filepath.Join(t.TempDir(), name)
			repository := filepath.Join(workingDirectory, "repository")
			if err := os.MkdirAll(repository, 0o755); err != nil {
				t.Fatal(err)
			}
			t.Chdir(workingDirectory)
			loader, err := NewLoader(config.Paths{
				Cache: filepath.Join(workingDirectory, "cache"),
				State: filepath.Join(workingDirectory, "state"),
			}, nil, false)
			if err != nil {
				t.Fatal(err)
			}
			if _, err := loader.fetcher(&modfile.Source{Kind: modfile.SourceGit, URL: "./repository"}); err == nil || !strings.Contains(err.Error(), "relative Git source") {
				t.Fatalf("relative source from %s: %v", workingDirectory, err)
			}
			if _, err := loader.fetcher(&modfile.Source{Kind: modfile.SourceGit, URL: repository}); err != nil {
				t.Fatalf("absolute local source rejected: %v", err)
			}
		})
	}
}

func TestCheckEntrySumsEnforcesExistingAndFrozenChecksums(t *testing.T) {
	entry := modcache.Entry{
		ModulePath: "example.com/acme/skills",
		Version:    "v1.0.0",
		Hash:       "h1:tree",
		ModHash:    "h1:manifest",
	}
	correct := sumfile.New()
	for _, checksum := range entryChecksums(entry) {
		if err := correct.Add(checksum); err != nil {
			t.Fatal(err)
		}
	}
	wrong := sumfile.New()
	if err := wrong.Add(sumfile.Entry{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: "h1:wrong"}); err != nil {
		t.Fatal(err)
	}
	wrongManifest := sumfile.New()
	if err := wrongManifest.Add(sumfile.Entry{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash}); err != nil {
		t.Fatal(err)
	}
	if err := wrongManifest.Add(sumfile.Entry{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: "h1:wrong-manifest"}); err != nil {
		t.Fatal(err)
	}

	if err := checkEntrySums(entry, nil, false); err != nil {
		t.Fatalf("first use should allow missing sums: %v", err)
	}
	if err := checkEntrySums(entry, nil, true); err == nil || !strings.Contains(err.Error(), "missing checksum") {
		t.Fatalf("frozen missing checksum error = %v", err)
	}
	if err := checkEntrySums(entry, []*sumfile.File{wrong}, false); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("existing mismatch error = %v", err)
	}
	if err := checkEntrySums(entry, []*sumfile.File{wrongManifest}, false); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("existing manifest mismatch error = %v", err)
	}
	if err := checkEntrySums(entry, []*sumfile.File{sumfile.New(), correct}, true); err != nil {
		t.Fatalf("later applicable layer should authenticate entry: %v", err)
	}
	if err := checkEntrySums(entry, []*sumfile.File{correct}, true); err != nil {
		t.Fatalf("complete frozen sums failed: %v", err)
	}
}

func entryChecksums(entry modcache.Entry) []sumfile.Entry {
	return []sumfile.Entry{
		{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash},
		{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: entry.ModHash},
	}
}
