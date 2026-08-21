package app

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/linker"
)

func TestApplyManifestUsesOptimisticRevisionAndCanonicalWrite(t *testing.T) {
	manager := testManager(t, `module example.com/project
skillmod 1

repo example.com/tools v1.0.0 from git "https://example.com/tools.git"
`)
	ctx := context.Background()
	manifest, revision, err := manager.ReadManifest(ctx, ScopeLocal)
	if err != nil {
		t.Fatal(err)
	}
	if revision != missingRevision || len(manifest.Repos) != 0 {
		t.Fatalf("missing local layer = %#v, %q", manifest, revision)
	}
	manifest.Maps = []Mapping{{Repo: "example.com/tools", Dir: "skills/review", Alias: "review"}}
	writtenRevision, err := manager.WriteManifest(ctx, ScopeLocal, revision, manifest)
	if err != nil {
		t.Fatal(err)
	}
	if writtenRevision == revision || !strings.HasPrefix(writtenRevision, "sha256:") {
		t.Fatalf("written revision = %q", writtenRevision)
	}
	data, err := os.ReadFile(filepath.Join(manager.root, "skill.local.mod"))
	if err != nil {
		t.Fatal(err)
	}
	if got, want := string(data), "map example.com/tools \"skills/review\" as review\n"; got != want {
		t.Fatalf("canonical local manifest:\n%s\nwant:\n%s", got, want)
	}
	_, err = manager.WriteManifest(ctx, ScopeLocal, revision, manifest)
	var conflict *ConflictError
	if !errors.As(err, &conflict) {
		t.Fatalf("stale write error = %v, want ConflictError", err)
	}
	if conflict.Actual != writtenRevision {
		t.Fatalf("actual revision = %q, want %q", conflict.Actual, writtenRevision)
	}
}

func TestValidateCandidateChecksMergedReferences(t *testing.T) {
	manager := testManager(t, `module example.com/project
skillmod 1
`)
	_, err := manager.ValidateCandidate(ScopeLocal, Manifest{
		Maps: []Mapping{{Repo: "example.com/missing", Dir: "skill", Alias: "missing"}},
	})
	if err == nil || !strings.Contains(err.Error(), "undeclared repository") {
		t.Fatalf("ValidateCandidate error = %v", err)
	}
}

func TestWriteManifestHonorsCancellationBeforeMutation(t *testing.T) {
	manager := testManager(t, `module example.com/project
skillmod 1
`)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	_, err := manager.WriteManifest(ctx, ScopeLocal, missingRevision, Manifest{})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("WriteManifest error = %v, want context.Canceled", err)
	}
	if _, err := os.Stat(filepath.Join(manager.root, "skill.local.mod")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("cancelled write created manifest: %v", err)
	}
}

func TestWorkspaceAndDownloadUseLocalReplacementWithoutNetwork(t *testing.T) {
	root := t.TempDir()
	upstream := filepath.Join(root, "upstream")
	skillDir := filepath.Join(upstream, "skills", "review")
	if err := os.MkdirAll(skillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(skillDir, "SKILL.md"), []byte("---\nname: code-review\ndescription: Reviews code\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	manifest := `module example.com/project
skillmod 1

repo example.com/tools v1.0.0 from git "https://example.invalid/tools.git"

map example.com/tools "skills/review" as review

replace example.com/tools => local "upstream"
`
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte(manifest), 0o644); err != nil {
		t.Fatal(err)
	}
	paths := testPaths(t)
	manager, err := NewManager(root, paths)
	if err != nil {
		t.Fatal(err)
	}
	snapshot, err := manager.Workspace(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Cache) != 1 || snapshot.Cache[0].State != "local" {
		t.Fatalf("cache status = %#v", snapshot.Cache)
	}
	if len(snapshot.Mappings) != 1 || snapshot.Mappings[0].State != "ready" || snapshot.Mappings[0].MetadataName != "code-review" {
		t.Fatalf("mapping status = %#v", snapshot.Mappings)
	}
	if snapshot.Provenance.Repositories["example.com/tools"] != ScopeRepo {
		t.Fatalf("repository provenance = %#v", snapshot.Provenance.Repositories)
	}
	result, err := manager.Download(context.Background(), DownloadOptions{})
	if err != nil {
		t.Fatal(err)
	}
	canonicalUpstream, err := filepath.EvalSymlinks(upstream)
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Repositories) != 1 || result.Repositories[0].LocalPath != canonicalUpstream {
		t.Fatalf("download repositories = %#v", result.Repositories)
	}
	if len(result.Skills) != 1 || result.Skills[0].MetadataName != "code-review" {
		t.Fatalf("download skills = %#v", result.Skills)
	}
	view, err := manager.InspectResolved(context.Background(), DownloadOptions{})
	if err != nil {
		t.Fatal(err)
	}
	if len(view.Repos) != 1 || view.Repos[0].Config.Path != "example.com/tools" || view.Repos[0].LocalRoot != canonicalUpstream || view.Repos[0].ChecksumScope != 0 {
		t.Fatalf("resolved repositories = %#v", view.Repos)
	}
	if len(view.Mappings) != 1 || view.Mappings[0].Config.Alias != "review" || view.Mappings[0].Repository.LocalRoot != canonicalUpstream {
		t.Fatalf("resolved mappings = %#v", view.Mappings)
	}
	discovered, err := manager.DiscoverSkills(context.Background(), DiscoverRequest{Repository: "example.com/tools"})
	if err != nil {
		t.Fatal(err)
	}
	if len(discovered) != 1 || discovered[0].Dir != "skills/review" || discovered[0].Name != "code-review" {
		t.Fatalf("discovered = %#v", discovered)
	}
	synced, err := manager.Sync(context.Background(), SyncOptions{Agents: []linker.Agent{linker.AgentCodex}})
	if err != nil {
		t.Fatal(err)
	}
	if len(synced.Links.Created)+len(synced.Links.Updated)+len(synced.Links.Unchanged) != 1 {
		t.Fatalf("sync links = %#v", synced.Links)
	}
	verified, err := manager.Verify(context.Background(), VerifyOptions{Agents: []linker.Agent{linker.AgentCodex}})
	if err != nil {
		t.Fatal(err)
	}
	if verified.Repositories != 1 || verified.Skills != 1 {
		t.Fatalf("verify result = %#v", verified)
	}
}

func TestTidyRejectsStaleRevision(t *testing.T) {
	manager := testManager(t, `module example.com/project
skillmod 1

repo example.com/unused v1.0.0 from git "https://example.com/unused.git"
`)
	_, err := manager.Tidy(context.Background(), TidyRequest{ExpectedRevision: "sha256:stale"})
	var conflict *ConflictError
	if !errors.As(err, &conflict) {
		t.Fatalf("Tidy error = %v, want ConflictError", err)
	}
}

func TestCheckUpdatesUsesDraftManifest(t *testing.T) {
	manager := testManager(t, `module example.com/project
skillmod 1

repo example.com/on-disk v1.0.0 from git "https://example.invalid/on-disk.git"
`)
	draft := Manifest{Module: "example.com/project", Skillmod: "1"}
	_, err := manager.CheckUpdates(context.Background(), UpdateRequest{
		Scope: ScopeRepo, Repositories: []string{"example.com/on-disk"}, Manifest: &draft,
	})
	if err == nil || !strings.Contains(err.Error(), "not declared") {
		t.Fatalf("CheckUpdates draft error = %v", err)
	}
}

func TestDirectoryChangesAreStructuredAndBounded(t *testing.T) {
	oldRoot, newRoot := t.TempDir(), t.TempDir()
	if err := os.WriteFile(filepath.Join(oldRoot, "changed.txt"), []byte("old\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(newRoot, "changed.txt"), []byte("new\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(newRoot, "added.txt"), []byte("added\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	changes, err := directoryChanges(context.Background(), oldRoot, newRoot, true)
	if err != nil {
		t.Fatal(err)
	}
	if len(changes) != 2 || changes[0].Path != "added.txt" || changes[0].Status != "added" || changes[1].Status != "modified" {
		t.Fatalf("changes = %#v", changes)
	}
	if !strings.Contains(changes[1].Content, "-old") || !strings.Contains(changes[1].Content, "+new") {
		t.Fatalf("content diff = %q", changes[1].Content)
	}
	if !strings.Contains(changes[1].Content, "@@ -1,1 +1,1 @@") {
		t.Fatalf("content diff lacks bounded hunk = %q", changes[1].Content)
	}
}

func testManager(t *testing.T, manifest string) *Manager {
	t.Helper()
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte(manifest), 0o644); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(root, testPaths(t))
	if err != nil {
		t.Fatal(err)
	}
	return manager
}

func testPaths(t *testing.T) config.Paths {
	t.Helper()
	base := t.TempDir()
	return config.Paths{
		Cache: filepath.Join(base, "cache"), Config: filepath.Join(base, "config"), State: filepath.Join(base, "state"),
	}
}
