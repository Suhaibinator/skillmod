package modcache

import (
	"archive/zip"
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/suhaibinator/skillmod/internal/source"
)

func TestEnsureFromValidatedStagesRejectedArtifact(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	artifact := testArtifact(t, "example.com/acme/validated", "v1.0.0", "accepted")
	fetcher := staticFetcher{fetch: func() source.Artifact { return artifact }}
	rejected := errors.New("semantic rejection")

	_, err = cache.EnsureFromValidated(context.Background(), artifact.ModulePath, artifact.Version, "source-a", fetcher, func(Entry) error {
		return rejected
	})
	if !errors.Is(err, rejected) {
		t.Fatalf("EnsureFromValidated rejection = %v", err)
	}
	if _, err := cache.Lookup(artifact.ModulePath, artifact.Version); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("rejected artifact persisted: %v", err)
	}

	accepted, err := cache.EnsureFromValidated(context.Background(), artifact.ModulePath, artifact.Version, "source-a", fetcher, func(Entry) error { return nil })
	if err != nil {
		t.Fatal(err)
	}
	if err := cache.Verify(accepted); err != nil {
		t.Fatal(err)
	}
	_, err = cache.EnsureFromValidated(context.Background(), artifact.ModulePath, artifact.Version, "source-a", fetcher, func(Entry) error { return rejected })
	if !errors.Is(err, rejected) {
		t.Fatalf("pre-existing rejection = %v", err)
	}
	if _, err := cache.Lookup(artifact.ModulePath, artifact.Version); err != nil {
		t.Fatalf("validator deleted a pre-existing entry: %v", err)
	}
}

func TestEnsureFromValidatedRejectedCandidateDoesNotDeleteConcurrentWinner(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	artifact := testArtifact(t, "example.com/acme/concurrent", "v1.0.0", "snapshot")
	fetcher := staticFetcher{fetch: func() source.Artifact { return artifact }}
	rejected := errors.New("reject one candidate")
	start := make(chan struct{})
	results := make(chan error, 2)
	go func() {
		<-start
		_, err := cache.EnsureFromValidated(context.Background(), artifact.ModulePath, artifact.Version, "source-a", fetcher, func(Entry) error { return rejected })
		results <- err
	}()
	go func() {
		<-start
		_, err := cache.EnsureFromValidated(context.Background(), artifact.ModulePath, artifact.Version, "source-a", fetcher, func(Entry) error { return nil })
		results <- err
	}()
	close(start)
	var accepted, rejectedCount int
	for range 2 {
		err := <-results
		switch {
		case err == nil:
			accepted++
		case errors.Is(err, rejected):
			rejectedCount++
		default:
			t.Fatalf("concurrent EnsureFromValidated error: %v", err)
		}
	}
	if accepted != 1 || rejectedCount != 1 {
		t.Fatalf("accepted=%d rejected=%d, want one each", accepted, rejectedCount)
	}
	entry, err := cache.Lookup(artifact.ModulePath, artifact.Version)
	if err != nil {
		t.Fatalf("concurrent winner was deleted: %v", err)
	}
	if err := cache.Verify(entry); err != nil {
		t.Fatal(err)
	}
}

func TestInstallLookupAndVerifyManifestFreeSnapshot(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const identity = "example.com/acme/v1"
	const version = "v1.0.0"
	archive, err := source.BuildZip(identity, version, []source.File{
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\ndescription: Review code\n---\n")},
		{Name: "skills/review/scripts/check.sh", Mode: 0o755, Data: []byte("#!/bin/sh\n")},
	})
	if err != nil {
		t.Fatal(err)
	}
	wantTime := time.Unix(1_700_000_000, 0).UTC()
	entry, err := cache.Install(source.Artifact{
		ModulePath: identity,
		Version:    version,
		Revision:   "0123456789abcdef0123456789abcdef01234567",
		Time:       wantTime,
		Origin:     "https://example.com/acme/skills.git",
		SourceKey:  "source-a",
		Zip:        archive,
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := cache.Verify(entry); err != nil {
		t.Fatal(err)
	}
	lookedUp, err := cache.Lookup(identity, version)
	if err != nil {
		t.Fatal(err)
	}
	if lookedUp.Hash != entry.Hash || lookedUp.Dir != entry.Dir || lookedUp.Revision != entry.Revision || !lookedUp.Time.Equal(wantTime) || lookedUp.Origin != entry.Origin || lookedUp.SourceKey != entry.SourceKey {
		t.Fatalf("lookup = %#v, install = %#v", lookedUp, entry)
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(entry.Dir), "skill.mod")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("cache wrote a sibling skill.mod: %v", err)
	}
	metadata, err := os.ReadFile(filepath.Join(filepath.Dir(entry.Dir), "metadata.json"))
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(metadata, []byte("mod_hash")) {
		t.Fatalf("metadata contains legacy manifest hash: %s", metadata)
	}
	scriptInfo, err := os.Stat(filepath.Join(entry.Dir, "skills", "review", "scripts", "check.sh"))
	if err != nil {
		t.Fatal(err)
	}
	if scriptInfo.Mode().Perm() != 0o555 {
		t.Fatalf("cached executable mode = %o, want 555", scriptInfo.Mode().Perm())
	}
	moduleFile := filepath.Join(entry.Dir, "skills", "review", "SKILL.md")
	if err := os.Chmod(moduleFile, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(moduleFile, []byte("tampered"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := cache.Verify(entry); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("Verify after tampering = %v, want checksum mismatch", err)
	}
}

func TestRootSkillModIsJustRepositoryContent(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const identity = "example.com/acme/arbitrary"
	const version = "v1.0.0"
	archive, err := source.BuildZip(identity, version, []source.File{{Name: "skill.mod", Data: []byte("not a consumer manifest\n")}})
	if err != nil {
		t.Fatal(err)
	}
	entry, err := cache.Install(source.Artifact{ModulePath: identity, Version: version, Zip: archive})
	if err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(filepath.Join(entry.Dir, "skill.mod")); err != nil || string(data) != "not a consumer manifest\n" {
		t.Fatalf("ordinary repository skill.mod = %q, %v", data, err)
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(entry.Dir), "skill.mod")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("cache wrote a sibling skill.mod: %v", err)
	}
}

func TestEnsureFromDoesNotReuseAnotherSourceWithoutVerification(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const identity = "example.com/acme/skills"
	const version = "v1.0.0"
	artifact := func(contents string) source.Artifact { return testArtifact(t, identity, version, contents) }
	var firstFetches atomic.Int32
	first := staticFetcher{fetch: func() source.Artifact {
		firstFetches.Add(1)
		return artifact("first")
	}}
	if _, err := cache.EnsureFrom(context.Background(), identity, version, "source-a", first); err != nil {
		t.Fatal(err)
	}
	if _, err := cache.EnsureFrom(context.Background(), identity, version, "source-a", first); err != nil {
		t.Fatal(err)
	}
	if got := firstFetches.Load(); got != 1 {
		t.Fatalf("same source fetched %d times, want 1", got)
	}

	var secondFetches atomic.Int32
	second := staticFetcher{fetch: func() source.Artifact {
		secondFetches.Add(1)
		return artifact("different")
	}}
	if _, err := cache.EnsureFrom(context.Background(), identity, version, "source-b", second); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("different source error = %v, want immutable checksum mismatch", err)
	}
	if got := secondFetches.Load(); got != 1 {
		t.Fatalf("different source fetched %d times, want 1", got)
	}
}

func TestEnsureFromRejectsWrongArtifactIdentity(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	artifact := testArtifact(t, "example.com/wrong", "v1.0.0", "snapshot")
	fetcher := staticFetcher{fetch: func() source.Artifact { return artifact }}
	_, err = cache.EnsureFrom(context.Background(), "example.com/acme/skills", "v1.0.0", "source-a", fetcher)
	if err == nil || !strings.Contains(err.Error(), "for requested module") {
		t.Fatalf("EnsureFrom error = %v, want artifact identity mismatch", err)
	}
}

func TestIdentityAndVersionAreValidatedIndependently(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })

	// Unlike module.Check, repository identities do not impose path-major
	// compatibility on the selected snapshot version.
	artifact := testArtifact(t, "example.com/acme/skills/v2", "v1.0.0", "snapshot")
	if _, err := cache.Install(artifact); err != nil {
		t.Fatalf("Install rejected independently valid identity and version: %v", err)
	}
	for _, invalid := range []source.Artifact{
		{ModulePath: "bad path", Version: "v1.0.0"},
		{ModulePath: "example.com/acme/skills", Version: "v1.2"},
		{ModulePath: "example.com/acme/skills"},
	} {
		if _, err := cache.Install(invalid); err == nil {
			t.Errorf("Install accepted invalid identity/version %#v", invalid)
		}
	}
}

func TestHashArchiveRejectsTraversalAndCaseCollision(t *testing.T) {
	t.Parallel()
	makeArchive := func(names ...string) []byte {
		var buffer bytes.Buffer
		writer := zip.NewWriter(&buffer)
		for _, name := range names {
			entry, err := writer.Create(name)
			if err != nil {
				t.Fatal(err)
			}
			_, _ = entry.Write([]byte("contents"))
		}
		if err := writer.Close(); err != nil {
			t.Fatal(err)
		}
		return buffer.Bytes()
	}
	prefix := "example.com/acme/skills@v1.0.0/"
	for _, names := range [][]string{
		{prefix + "../outside"},
		{prefix + "Skill.md", prefix + "skill.md"},
		{prefix + "skills/Σ.md", prefix + "skills/ς.md"},
		{prefix + "skills/Σ/file.md", prefix + "skills/ς"},
	} {
		if _, err := HashArchive("example.com/acme/skills", "v1.0.0", makeArchive(names...), Limits{}); err == nil {
			t.Fatalf("HashArchive accepted unsafe paths %q", names)
		}
	}
}

func TestImmutableVersionRejectsDifferentContent(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	if _, err := cache.Install(testArtifact(t, "example.com/acme/skills", "v1.0.0", "first")); err != nil {
		t.Fatal(err)
	}
	if _, err := cache.Install(testArtifact(t, "example.com/acme/skills", "v1.0.0", "second")); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("second Install error = %v, want immutable checksum mismatch", err)
	}
}

func TestListCachedVersionsNewestFirst(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	for _, version := range []string{"v1.2.0", "v1.10.0", "v1.3.0"} {
		if _, err := cache.Install(testArtifact(t, "example.com/acme/skills", version, version)); err != nil {
			t.Fatal(err)
		}
	}
	entries, err := cache.List("example.com/acme/skills")
	if err != nil {
		t.Fatal(err)
	}
	got := make([]string, len(entries))
	for index, entry := range entries {
		got[index] = entry.Version
	}
	if strings.Join(got, ",") != "v1.10.0,v1.3.0,v1.2.0" {
		t.Fatalf("cached versions = %v", got)
	}
}

func testArtifact(t *testing.T, identity, version, contents string) source.Artifact {
	t.Helper()
	archive, err := source.BuildZip(identity, version, []source.File{{Name: "skills/review/SKILL.md", Data: []byte(contents)}})
	if err != nil {
		t.Fatal(err)
	}
	return source.Artifact{ModulePath: identity, Version: version, Zip: archive}
}

type staticFetcher struct {
	fetch func() source.Artifact
}

func (fetcher staticFetcher) List(context.Context, string) ([]source.Version, error) {
	return nil, nil
}

func (fetcher staticFetcher) Resolve(context.Context, string, string) (source.Version, error) {
	return source.Version{}, nil
}

func (fetcher staticFetcher) Fetch(context.Context, string, string) (source.Artifact, error) {
	return fetcher.fetch(), nil
}
