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

	"github.com/suhaibinator/skillmod/internal/source"
)

func TestEnsureFromValidatedStagesRejectedArtifact(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const modulePath = "example.com/acme/validated"
	const version = "v1.0.0"
	manifest := []byte("module " + modulePath + "\nskillmod 1\n")
	archive, err := source.BuildZip(modulePath, version, []source.File{{Name: "skill.mod", Data: manifest}})
	if err != nil {
		t.Fatal(err)
	}
	fetcher := staticFetcher{fetch: func() source.Artifact {
		return source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive}
	}}
	rejected := errors.New("semantic rejection")
	_, err = cache.EnsureFromValidated(context.Background(), modulePath, version, "source-a", fetcher, func(Entry) error {
		return rejected
	})
	if !errors.Is(err, rejected) {
		t.Fatalf("EnsureFromValidated rejection = %v", err)
	}
	if _, err := cache.Lookup(modulePath, version); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("rejected artifact persisted: %v", err)
	}

	accepted, err := cache.EnsureFromValidated(context.Background(), modulePath, version, "source-a", fetcher, func(Entry) error { return nil })
	if err != nil {
		t.Fatalf("corrected acceptance failed: %v", err)
	}
	if err := cache.Verify(accepted); err != nil {
		t.Fatal(err)
	}
	_, err = cache.EnsureFromValidated(context.Background(), modulePath, version, "source-a", fetcher, func(Entry) error {
		return rejected
	})
	if !errors.Is(err, rejected) {
		t.Fatalf("pre-existing rejection = %v", err)
	}
	stillPresent, err := cache.Lookup(modulePath, version)
	if err != nil {
		t.Fatalf("validator deleted a pre-existing entry: %v", err)
	}
	if err := cache.Verify(stillPresent); err != nil {
		t.Fatal(err)
	}
}

func TestEnsureFromValidatedRejectedCandidateDoesNotDeleteConcurrentWinner(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const modulePath = "example.com/acme/concurrent"
	const version = "v1.0.0"
	manifest := []byte("module " + modulePath + "\nskillmod 1\n")
	archive, err := source.BuildZip(modulePath, version, []source.File{{Name: "skill.mod", Data: manifest}})
	if err != nil {
		t.Fatal(err)
	}
	fetcher := staticFetcher{fetch: func() source.Artifact {
		return source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive}
	}}
	rejected := errors.New("reject one candidate")
	start := make(chan struct{})
	results := make(chan error, 2)
	go func() {
		<-start
		_, err := cache.EnsureFromValidated(context.Background(), modulePath, version, "source-a", fetcher, func(Entry) error {
			return rejected
		})
		results <- err
	}()
	go func() {
		<-start
		_, err := cache.EnsureFromValidated(context.Background(), modulePath, version, "source-a", fetcher, func(Entry) error {
			return nil
		})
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
	entry, err := cache.Lookup(modulePath, version)
	if err != nil {
		t.Fatalf("concurrent winner was deleted: %v", err)
	}
	if err := cache.Verify(entry); err != nil {
		t.Fatal(err)
	}
}

func TestInstallLookupAndVerify(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	manifest := []byte("module example.com/acme/skills\n")
	archive, err := source.BuildZip("example.com/acme/skills", "v1.0.0", []source.File{
		{Name: "skill.mod", Data: manifest},
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\ndescription: Review code\n---\n")},
		{Name: "skills/review/scripts/check.sh", Mode: 0o755, Data: []byte("#!/bin/sh\n")},
	})
	if err != nil {
		t.Fatal(err)
	}
	entry, err := cache.Install(source.Artifact{ModulePath: "example.com/acme/skills", Version: "v1.0.0", Mod: manifest, Zip: archive})
	if err != nil {
		t.Fatal(err)
	}
	if err := cache.Verify(entry); err != nil {
		t.Fatal(err)
	}
	lookedUp, err := cache.Lookup(entry.ModulePath, entry.Version)
	if err != nil {
		t.Fatal(err)
	}
	if lookedUp.Hash != entry.Hash || lookedUp.Dir != entry.Dir {
		t.Fatalf("lookup = %#v, install = %#v", lookedUp, entry)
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

func TestEnsureFromDoesNotReuseAnotherSourceWithoutVerification(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const modulePath = "example.com/acme/skills"
	const version = "v1.0.0"
	manifest := []byte("module " + modulePath + "\n")
	artifact := func(contents string) source.Artifact {
		archive, err := source.BuildZip(modulePath, version, []source.File{
			{Name: "skill.mod", Data: manifest},
			{Name: "skills/review/SKILL.md", Data: []byte(contents)},
		})
		if err != nil {
			t.Fatal(err)
		}
		return source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive}
	}
	var firstFetches atomic.Int32
	first := staticFetcher{fetch: func() source.Artifact {
		firstFetches.Add(1)
		return artifact("first")
	}}
	if _, err := cache.EnsureFrom(context.Background(), modulePath, version, "source-a", first); err != nil {
		t.Fatal(err)
	}
	if _, err := cache.EnsureFrom(context.Background(), modulePath, version, "source-a", first); err != nil {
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
	if _, err := cache.EnsureFrom(context.Background(), modulePath, version, "source-b", second); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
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
	manifest := []byte("module example.com/wrong\n")
	archive, err := source.BuildZip("example.com/wrong", "v1.0.0", []source.File{{Name: "skill.mod", Data: manifest}})
	if err != nil {
		t.Fatal(err)
	}
	fetcher := staticFetcher{fetch: func() source.Artifact {
		return source.Artifact{ModulePath: "example.com/wrong", Version: "v1.0.0", Mod: manifest, Zip: archive}
	}}
	_, err = cache.EnsureFrom(context.Background(), "example.com/acme/skills", "v1.0.0", "source-a", fetcher)
	if err == nil || !strings.Contains(err.Error(), "for requested module") {
		t.Fatalf("EnsureFrom error = %v, want artifact identity mismatch", err)
	}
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

func TestInstallRejectsMismatchedManifest(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	archive, err := source.BuildZip("example.com/acme/skills", "v1.0.0", []source.File{{Name: "skill.mod", Data: []byte("module example.com/acme/skills\n")}})
	if err != nil {
		t.Fatal(err)
	}
	_, err = cache.Install(source.Artifact{
		ModulePath: "example.com/acme/skills",
		Version:    "v1.0.0",
		Mod:        []byte("module example.com/other\n"),
		Zip:        archive,
	})
	if err == nil || !strings.Contains(err.Error(), "does not match") {
		t.Fatalf("Install error = %v, want manifest mismatch", err)
	}
}

func TestInstallRejectsNonCanonicalVersion(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	_, err = cache.Install(source.Artifact{ModulePath: "example.com/acme/skills", Version: "v1.2"})
	if err == nil || !strings.Contains(err.Error(), "not canonical") {
		t.Fatalf("Install error = %v, want canonical-version failure", err)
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
	if _, err := HashArchive("example.com/acme/skills", "v1.0.0", makeArchive(prefix+"../outside"), Limits{}); err == nil {
		t.Fatal("HashArchive accepted path traversal")
	}
	if _, err := HashArchive("example.com/acme/skills", "v1.0.0", makeArchive(prefix+"Skill.md", prefix+"skill.md"), Limits{}); err == nil {
		t.Fatal("HashArchive accepted case-colliding paths")
	}
	if _, err := HashArchive("example.com/acme/skills", "v1.0.0", makeArchive(prefix+"skills/Σ.md", prefix+"skills/ς.md"), Limits{}); err == nil {
		t.Fatal("HashArchive accepted Unicode simple-fold-colliding paths")
	}
	if _, err := HashArchive("example.com/acme/skills", "v1.0.0", makeArchive(prefix+"skills/Σ/file.md", prefix+"skills/ς"), Limits{}); err == nil {
		t.Fatal("HashArchive accepted a Unicode-fold-colliding parent directory and file")
	}
}

func TestImmutableVersionRejectsDifferentContent(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	manifest := []byte("module example.com/acme/skills\n")
	artifact := func(contents string) source.Artifact {
		archive, err := source.BuildZip("example.com/acme/skills", "v1.0.0", []source.File{
			{Name: "skill.mod", Data: manifest},
			{Name: "skills/review/SKILL.md", Data: []byte(contents)},
		})
		if err != nil {
			t.Fatal(err)
		}
		return source.Artifact{ModulePath: "example.com/acme/skills", Version: "v1.0.0", Mod: manifest, Zip: archive}
	}
	if _, err := cache.Install(artifact("first")); err != nil {
		t.Fatal(err)
	}
	if _, err := cache.Install(artifact("second")); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("second Install error = %v, want immutable checksum mismatch", err)
	}
}

func TestHashModNormalizesLineEndings(t *testing.T) {
	t.Parallel()
	if HashMod([]byte("module x\r\n")) != HashMod([]byte("module x\n\n")) {
		t.Fatal("HashMod did not normalize line endings/trailing newline")
	}
}

func TestListCachedVersionsNewestFirst(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	manifest := []byte("module example.com/acme/skills\n")
	for _, version := range []string{"v1.2.0", "v1.10.0", "v1.3.0"} {
		archive, err := source.BuildZip("example.com/acme/skills", version, []source.File{{Name: "skill.mod", Data: manifest}})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := cache.Install(source.Artifact{ModulePath: "example.com/acme/skills", Version: version, Mod: manifest, Zip: archive}); err != nil {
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
