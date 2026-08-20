package main

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
)

func TestSyncRecordsChecksumsForSupersededMVSManifests(t *testing.T) {
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	cacheRoot := filepath.Join(temp, "cache")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	aSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/a.git"}
	bSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/b.git"}
	bManifest := []byte("module example.com/acme/b\nskillmod 1\nsource git \"" + bSource.URL + "\"\n")
	installTestArtifact(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/b", "v1.0.0", bSource, bManifest, "NOTICE", "old")
	installTestArtifact(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/b", "v1.5.0", bSource, bManifest, "NOTICE", "selected")
	aManifest := []byte("module example.com/acme/a\nskillmod 1\nsource git \"" + aSource.URL + "\"\n\nskill a ./skills/a\n\nrequire example.com/acme/b v1.0.0 from git \"" + bSource.URL + "\"\n")
	installTestArtifact(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/a", "v1.0.0", aSource, aManifest, "skills/a/SKILL.md", "---\nname: a\ndescription: A\n---\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/a v1.0.0 from git \""+aSource.URL+"\"\nrequire example.com/acme/b v1.5.0 from git \""+bSource.URL+"\"\n\nuse example.com/acme/a/a\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"download", "--offline"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("initial download failed: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
		stdout.Reset()
		stderr.Reset()
		if code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("tidy failed: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
		stdout.Reset()
		stderr.Reset()
		if code := run(context.Background(), []string{"download", "--offline", "--frozen"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("frozen repeat failed: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
	sums, err := os.ReadFile(filepath.Join(repo, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"example.com/acme/b v1.0.0 ", "example.com/acme/b v1.0.0/skill.mod "} {
		if !bytes.Contains(sums, []byte(want)) {
			t.Fatalf("skill.sum omitted superseded MVS artifact %q:\n%s", want, sums)
		}
	}
}

func TestTidyRecordsNewlyAcceptedChecksums(t *testing.T) {
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	cacheRoot := filepath.Join(temp, "cache")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	locator := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/dependency.git"}
	manifest := []byte("module example.com/acme/dependency\nskillmod 1\nsource git \"" + locator.URL + "\"\n\nskill dep ./skills/dep\n")
	entry := installTestArtifact(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/dependency", "v1.0.0", locator, manifest, "skills/dep/SKILL.md", "---\nname: dep\ndescription: Dependency\n---\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/dependency v1.0.0 from git \""+locator.URL+"\"\n\nuse example.com/acme/dependency/dep\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("tidy failed: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
		stdout.Reset()
		stderr.Reset()
		if code := run(context.Background(), []string{"download", "--offline", "--frozen"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("frozen repeat failed: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
	sums, err := os.ReadFile(filepath.Join(repo, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{entry.Hash, entry.ModHash} {
		if !bytes.Contains(sums, []byte(want)) {
			t.Fatalf("tidy omitted checksum %q:\n%s", want, sums)
		}
	}
}

func TestFrozenChecksumLayerPolicy(t *testing.T) {
	const modulePath = "example.com/acme/dependency"
	const version = "v1.0.0"
	locator := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/dependency.git"}
	requirement := fmt.Sprintf("require %s %s from git %q\n", modulePath, version, locator.URL)

	t.Run("user sum authenticates user dependency", func(t *testing.T) {
		repo, configRoot, entry := setupChecksumLayerTest(t, modulePath, version, locator)
		mustWriteTestFile(t, filepath.Join(configRoot, "skill.mod"), requirement)
		mustWriteTestFile(t, filepath.Join(configRoot, "skill.sum"), sumText(entry))
		withWorkingDirectory(t, repo, func() {
			if _, err := resolveWorkspaceWithChecksums(context.Background(), false, true, true); err != nil {
				t.Fatalf("frozen user-layer resolution failed: %v", err)
			}
		})
	})

	t.Run("local sum cannot authenticate user dependency", func(t *testing.T) {
		repo, configRoot, entry := setupChecksumLayerTest(t, modulePath, version, locator)
		mustWriteTestFile(t, filepath.Join(configRoot, "skill.mod"), requirement)
		mustWriteTestFile(t, filepath.Join(repo, "skill.local.mod"), "\n")
		mustWriteTestFile(t, filepath.Join(repo, "skill.local.sum"), sumText(entry))
		withWorkingDirectory(t, repo, func() {
			_, err := resolveWorkspaceWithChecksums(context.Background(), false, true, true)
			if err == nil || !strings.Contains(err.Error(), "missing checksum") {
				t.Fatalf("base graph trusted local sum: %v", err)
			}
		})
	})

	t.Run("local sum authenticates local dependency", func(t *testing.T) {
		repo, _, entry := setupChecksumLayerTest(t, modulePath, version, locator)
		mustWriteTestFile(t, filepath.Join(repo, "skill.local.mod"), requirement)
		mustWriteTestFile(t, filepath.Join(repo, "skill.local.sum"), sumText(entry))
		withWorkingDirectory(t, repo, func() {
			if _, err := resolveWorkspaceWithChecksums(context.Background(), false, true, true); err != nil {
				t.Fatalf("frozen local-layer resolution failed: %v", err)
			}
		})
	})

	t.Run("user sum cannot authenticate repository dependency", func(t *testing.T) {
		repo, configRoot, entry := setupChecksumLayerTest(t, modulePath, version, locator)
		mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\n"+requirement)
		mustWriteTestFile(t, filepath.Join(configRoot, "skill.mod"), "\n")
		mustWriteTestFile(t, filepath.Join(configRoot, "skill.sum"), sumText(entry))
		withWorkingDirectory(t, repo, func() {
			_, err := resolveWorkspaceWithChecksums(context.Background(), false, true, true)
			if err == nil || !strings.Contains(err.Error(), "missing checksum") {
				t.Fatalf("repository graph trusted user sum: %v", err)
			}
		})
	})
}

func TestLayeredResolutionsKeepDistinctEffectiveEntries(t *testing.T) {
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	configRoot := filepath.Join(temp, "config")
	cacheRoot := filepath.Join(temp, "cache")
	for _, dir := range []string{repo, configRoot} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	originalSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/original.git"}
	forkSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/fork.git"}
	original := installTestModule(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/original", "v1.0.0", originalSource, "original\n")
	fork := installTestModule(t, filepath.Join(cacheRoot, "mod"), "example.com/acme/fork", "v1.0.0", forkSource, "fork\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), fmt.Sprintf(
		"module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/original v1.0.0 from git %q\n", originalSource.URL,
	))
	mustWriteTestFile(t, filepath.Join(repo, "skill.sum"), sumText(original))
	mustWriteTestFile(t, filepath.Join(repo, "skill.local.mod"), fmt.Sprintf(
		"replace example.com/acme/original v1.0.0 => example.com/acme/fork v1.0.0 from git %q\n", forkSource.URL,
	))
	mustWriteTestFile(t, filepath.Join(repo, "skill.local.sum"), sumText(fork))
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		workspace, err := resolveWorkspaceWithChecksums(context.Background(), false, true, true)
		if err != nil {
			t.Fatal(err)
		}
		repoEntry, ok := workspace.RepoEntries.Entry("example.com/acme/original", "v1.0.0")
		if !ok || repoEntry.ModulePath != "example.com/acme/original" {
			t.Fatalf("repository entry = %#v, found=%v", repoEntry, ok)
		}
		effectiveEntry, ok := workspace.EffectiveEntries.Entry("example.com/acme/original", "v1.0.0")
		if !ok || effectiveEntry.ModulePath != "example.com/acme/fork" {
			t.Fatalf("effective entry = %#v, found=%v", effectiveEntry, ok)
		}
	})
}

func setupChecksumLayerTest(t *testing.T, modulePath, version string, locator modfile.Source) (string, string, modcache.Entry) {
	t.Helper()
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	configRoot := filepath.Join(temp, "config")
	cacheRoot := filepath.Join(temp, "cache")
	for _, dir := range []string{repo, configRoot} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	entry := installTestModule(t, filepath.Join(cacheRoot, "mod"), modulePath, version, locator, "dependency\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	return repo, configRoot, entry
}

func sumText(entry modcache.Entry) string {
	return fmt.Sprintf("%s %s %s\n%s %s/skill.mod %s\n",
		entry.ModulePath, entry.Version, entry.Hash,
		entry.ModulePath, entry.Version, entry.ModHash,
	)
}
