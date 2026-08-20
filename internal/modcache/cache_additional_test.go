package modcache

import (
	"archive/zip"
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	"github.com/suhaibinator/skillmod/internal/source"
)

func TestInstallRejectsSemanticallyDifferentManifestWithSameNormalizedHash(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const modulePath = "example.com/acme/skills"
	const version = "v1.0.0"
	// In the archived form the require is part of a #-comment because Parse
	// does not treat a lone CR as a line ending. In the sibling response it is
	// a live directive. HashMod normalizes the CR to LF, so these intentionally
	// have the same normalized hash despite different dependency semantics.
	archived := []byte("module " + modulePath + "\nskillmod 1\n# comment\rrequire example.com/acme/hidden v1.0.0 from git \"https://example.com/hidden.git\"\n")
	sibling := []byte("module " + modulePath + "\nskillmod 1\n# comment\nrequire example.com/acme/hidden v1.0.0 from git \"https://example.com/hidden.git\"\n")
	if HashMod(archived) != HashMod(sibling) {
		t.Fatal("regression fixture must collide after HashMod normalization")
	}
	archive, err := source.BuildZip(modulePath, version, []source.File{{Name: "skill.mod", Data: archived}})
	if err != nil {
		t.Fatal(err)
	}
	_, err = cache.Install(source.Artifact{ModulePath: modulePath, Version: version, Mod: sibling, Zip: archive})
	if err == nil || !strings.Contains(err.Error(), "does not match") {
		t.Fatalf("Install semantic manifest mismatch error = %v", err)
	}
	if _, err := cache.Lookup(modulePath, version); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("mismatched artifact became visible in cache: %v", err)
	}
}

func TestConcurrentInstallAcrossCacheInstancesConverges(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	first, err := New(root)
	if err != nil {
		t.Fatal(err)
	}
	second, err := New(root)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(root) })
	const modulePath = "example.com/acme/convergent"
	const version = "v1.0.0"
	manifest := []byte("module " + modulePath + "\nskillmod 1\n")
	archive, err := source.BuildZip(modulePath, version, []source.File{
		{Name: "skill.mod", Data: manifest},
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\ndescription: test\n---\n")},
	})
	if err != nil {
		t.Fatal(err)
	}
	artifact := source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive}

	start := make(chan struct{})
	results := make(chan error, 2)
	var wait sync.WaitGroup
	for _, candidate := range []*Cache{first, second} {
		wait.Add(1)
		go func(cache *Cache) {
			defer wait.Done()
			<-start
			_, err := cache.Install(artifact)
			results <- err
		}(candidate)
	}
	close(start)
	wait.Wait()
	close(results)
	for err := range results {
		if err != nil {
			t.Fatalf("concurrent Install failed: %v", err)
		}
	}
	entry, err := first.Lookup(modulePath, version)
	if err != nil {
		t.Fatal(err)
	}
	if err := second.Verify(entry); err != nil {
		t.Fatalf("concurrent cache result is invalid: %v", err)
	}
}

func TestEnsureVerifiesExistingEntryBeforeReuse(t *testing.T) {
	t.Parallel()
	cache, err := New(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeWritable(cache.Root) })
	const modulePath = "example.com/acme/tamper"
	const version = "v1.0.0"
	manifest := []byte("module " + modulePath + "\nskillmod 1\n")
	archive, err := source.BuildZip(modulePath, version, []source.File{{Name: "skill.mod", Data: manifest}})
	if err != nil {
		t.Fatal(err)
	}
	entry, err := cache.Install(source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(filepath.Join(entry.Dir, "skill.mod"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(entry.Dir, "skill.mod"), []byte("tampered"), 0o644); err != nil {
		t.Fatal(err)
	}
	var fetches atomic.Int32
	fetcher := staticFetcher{fetch: func() source.Artifact {
		fetches.Add(1)
		return source.Artifact{ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive}
	}}
	_, err = cache.Ensure(context.Background(), modulePath, version, fetcher)
	if err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("Ensure tampered entry error = %v", err)
	}
	if got := fetches.Load(); got != 0 {
		t.Fatalf("Ensure fetched %d times instead of failing closed on cache corruption", got)
	}
}

func TestHashArchiveEnforcesEachResourceLimit(t *testing.T) {
	t.Parallel()
	const modulePath = "example.com/acme/limited"
	const version = "v1.0.0"
	archive, err := source.BuildZip(modulePath, version, []source.File{
		{Name: "skill.mod", Data: []byte("module " + modulePath + "\n")},
		{Name: "large.txt", Data: bytes.Repeat([]byte("x"), 128)},
	})
	if err != nil {
		t.Fatal(err)
	}
	tests := []struct {
		name   string
		limits Limits
		want   string
	}{
		{name: "compressed", limits: Limits{MaxCompressed: 1, MaxExtracted: 1 << 20, MaxFiles: 10}, want: "compressed limit"},
		{name: "extracted", limits: Limits{MaxCompressed: 1 << 20, MaxExtracted: 16, MaxFiles: 10}, want: "extraction limit"},
		{name: "files", limits: Limits{MaxCompressed: 1 << 20, MaxExtracted: 1 << 20, MaxFiles: 1}, want: "entries (limit 1)"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			_, err := HashArchive(modulePath, version, archive, test.limits)
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("HashArchive error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestHashDirectoryRejectsSymlink(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	outside := filepath.Join(t.TempDir(), "outside")
	if err := os.WriteFile(outside, []byte("secret"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(root, "linked")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := HashDirectory(root); err == nil || !strings.Contains(err.Error(), "non-regular") {
		t.Fatalf("HashDirectory symlink error = %v", err)
	}
}

func TestHashArchiveRejectsFileDirectoryConflict(t *testing.T) {
	t.Parallel()
	const prefix = "example.com/acme/skills@v1.0.0/"
	var buffer bytes.Buffer
	writer := zip.NewWriter(&buffer)
	for _, name := range []string{prefix + "skills", prefix + "skills/review/SKILL.md"} {
		entry, err := writer.Create(name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := entry.Write([]byte("contents")); err != nil {
			t.Fatal(err)
		}
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := HashArchive("example.com/acme/skills", "v1.0.0", buffer.Bytes(), Limits{}); err == nil || !strings.Contains(err.Error(), "both a file and a directory") {
		t.Fatalf("HashArchive file/directory conflict error = %v", err)
	}
}
