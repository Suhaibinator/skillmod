package source

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestGitOfflineUsesExistingMirrorAndNeverClones(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "manifest-free repository\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")
	cacheDir := filepath.Join(t.TempDir(), "vcs")
	online, err := NewGit(repository, GitOptions{CacheDir: cacheDir})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := online.List(context.Background(), "example.com/acme/offline"); err != nil {
		t.Fatal(err)
	}

	moved := repository + "-unavailable"
	if err := os.Rename(repository, moved); err != nil {
		t.Fatal(err)
	}
	offline, err := NewGit(repository, GitOptions{CacheDir: cacheDir, Offline: true})
	if err != nil {
		t.Fatal(err)
	}
	versions, err := offline.List(context.Background(), "example.com/acme/offline")
	if err != nil {
		t.Fatalf("offline List with cached mirror: %v", err)
	}
	if len(versions) != 1 || versions[0].Version != "v1.0.0" {
		t.Fatalf("offline versions = %#v", versions)
	}
	artifact, err := offline.Fetch(context.Background(), "example.com/acme/offline", "v1.0.0")
	if err != nil || len(artifact.Zip) == 0 {
		t.Fatalf("offline Fetch = %#v, %v", artifact, err)
	}

	uncached, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "empty-vcs"), Offline: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := uncached.List(context.Background(), "example.com/acme/offline"); err == nil || !strings.Contains(err.Error(), "not cached (offline mode)") {
		t.Fatalf("uncached offline List error = %v", err)
	}
}

func TestGitArchivesWholeRepositoryWithoutSubdirectorySemantics(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "repository root\n")
	writeTestFile(t, filepath.Join(repository, "collections", "quality", "review", "SKILL.md"), "---\nname: review\ndescription: test\n---\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "collections/quality/v1.0.0")
	runTestGit(t, repository, "tag", "v3.0.0")

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	versions, err := fetcher.List(context.Background(), "example.com/acme/quality")
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 1 || versions[0].Version != "v3.0.0" {
		t.Fatalf("root semantic versions = %#v", versions)
	}
	artifact, err := fetcher.Fetch(context.Background(), "example.com/acme/quality", "v3.0.0")
	if err != nil {
		t.Fatal(err)
	}
	assertZipHasSuffixes(t, artifact.Zip, "/README.md", "/collections/quality/review/SKILL.md")
	if resolved, err := fetcher.Resolve(context.Background(), "example.com/acme/quality", "collections/quality/v1.0.0"); err != nil || resolved.Version == "v1.0.0" {
		t.Fatalf("prefixed tag should be an arbitrary exact tag: %#v, %v", resolved, err)
	}
}
