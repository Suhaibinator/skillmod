package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/source"
)

func TestDiffCachedVersionsSafely(t *testing.T) {
	temp := t.TempDir()
	cacheBase := filepath.Join(temp, "cache")
	t.Cleanup(func() { makeTestTreeWritable(cacheBase) })
	locator := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/review.git"}
	modulePath := "example.com/acme/review"
	installTestModule(t, filepath.Join(cacheBase, "mod"), modulePath, "v1.0.0", locator, "first\nold\x1b[31m\nlast\n")
	installTestModule(t, filepath.Join(cacheBase, "mod"), modulePath, "v1.1.0", locator, "first\nnew\nlast\n")
	t.Setenv("SKILLMODCACHE", cacheBase)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, temp, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{
			"diff", modulePath + "@v1.0.0", modulePath + "@v1.1.0",
			"--git", locator.URL, "--offline",
		}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("diff failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		output := stdout.String()
		for _, want := range []string{"M skills/review/SKILL.md", "-old\\x1b[31m", "+new"} {
			if !strings.Contains(output, want) {
				t.Fatalf("diff output missing %q:\n%s", want, output)
			}
		}
		if strings.ContainsRune(output, '\x1b') {
			t.Fatalf("diff emitted a terminal escape: %q", output)
		}
	})
}

func TestCacheGCDryRunAndProtectedReachability(t *testing.T) {
	temp := t.TempDir()
	cacheBase := filepath.Join(temp, "cache")
	configRoot := filepath.Join(temp, "config")
	stateRoot := filepath.Join(temp, "state")
	repo := filepath.Join(temp, "repo")
	for _, directory := range []string{configRoot, filepath.Join(stateRoot, "projects"), repo} {
		if err := os.MkdirAll(directory, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheBase) })
	locator := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/skills.git"}
	used := installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/used", "v1.0.0", locator, "used\n")
	personal := installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/personal", "v1.0.0", locator, "personal\n")
	owned := installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/owned", "v1.0.0", locator, "owned\n")
	unused := installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/unused", "v1.0.0", locator, "unused\n")

	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/used v1.0.0 from git \"https://git.example/acme/skills.git\"\n")
	mustWriteTestFile(t, filepath.Join(configRoot, "skill.mod"), "require example.com/acme/personal v1.0.0 from git \"https://git.example/acme/skills.git\"\n")
	state := cacheProjectState{
		Version: 1, RepoRoot: filepath.Join(temp, "removed-project"),
		Links: map[string]string{".agents/skills/review": filepath.Join(owned.Dir, "skills", "review")},
	}
	stateBytes, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(stateRoot, "projects", "owned.json"), string(stateBytes))
	t.Setenv("SKILLMODCACHE", cacheBase)
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", stateRoot)

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"cache", "gc"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("dry-run gc failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if !strings.Contains(stdout.String(), "would remove example.com/acme/unused@v1.0.0") || !strings.Contains(stdout.String(), "dry run:") {
			t.Fatalf("unexpected dry-run output:\n%s", stdout.String())
		}
		for _, protected := range []string{"example.com/acme/used", "example.com/acme/personal", "example.com/acme/owned"} {
			if strings.Contains(stdout.String(), "would remove "+protected) {
				t.Fatalf("gc considered protected module removable: %s\nstdout:\n%s\nstderr:\n%s", protected, stdout.String(), stderr.String())
			}
		}
		if _, err := os.Stat(unused.Dir); err != nil {
			t.Fatalf("dry run removed cache entry: %v", err)
		}

		stdout.Reset()
		stderr.Reset()
		code = run(context.Background(), []string{"cache", "gc", "--delete"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("deleting gc failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if _, err := os.Stat(unused.Dir); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("unreferenced entry still exists: %v", err)
		}
		for _, entry := range []modcache.Entry{used, personal, owned} {
			if _, err := os.Stat(entry.Dir); err != nil {
				t.Fatalf("protected entry %s was removed: %v", entry.ModulePath, err)
			}
		}
	})
}

func TestCacheGCRefusesDeleteWhenStateIsMalformed(t *testing.T) {
	temp := t.TempDir()
	cacheBase := filepath.Join(temp, "cache")
	stateRoot := filepath.Join(temp, "state")
	if err := os.MkdirAll(filepath.Join(stateRoot, "projects"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheBase) })
	locator := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/skills.git"}
	unused := installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/unused", "v1.0.0", locator, "unused\n")
	mustWriteTestFile(t, filepath.Join(stateRoot, "projects", "broken.json"), "not-json")
	t.Setenv("SKILLMODCACHE", cacheBase)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", stateRoot)

	withWorkingDirectory(t, temp, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"cache", "gc", "--delete"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "refusing cache deletion") {
			t.Fatalf("gc did not fail closed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if _, err := os.Stat(unused.Dir); err != nil {
			t.Fatalf("failed gc removed entry: %v", err)
		}
	})
}

func TestTidyPrunesOnlyRepositorySums(t *testing.T) {
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	configRoot := filepath.Join(temp, "config")
	for _, directory := range []string{repo, configRoot} {
		if err := os.MkdirAll(directory, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/unused v1.0.0 from git \"https://git.example/acme/unused.git\"\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.sum"), "example.com/acme/unused v1.0.0 h1:tree\nexample.com/acme/unused v1.0.0/skill.mod h1:manifest\n")
	localSum := "example.com/acme/local v1.0.0 h1:local\n"
	userSum := "example.com/acme/user v1.0.0 h1:user\n"
	mustWriteTestFile(t, filepath.Join(repo, "skill.local.sum"), localSum)
	mustWriteTestFile(t, filepath.Join(configRoot, "skill.sum"), userSum)
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("tidy failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		manifest, err := modfile.Read(filepath.Join(repo, "skill.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if len(manifest.Requires) != 0 {
			t.Fatalf("unused requirement remains: %#v", manifest.Requires)
		}
		if data, err := os.ReadFile(filepath.Join(repo, "skill.sum")); err != nil || len(data) != 0 {
			t.Fatalf("repo sum was not pruned: data=%q err=%v", data, err)
		}
		if data, err := os.ReadFile(filepath.Join(repo, "skill.local.sum")); err != nil || string(data) != localSum {
			t.Fatalf("local sum changed: data=%q err=%v", data, err)
		}
		if data, err := os.ReadFile(filepath.Join(configRoot, "skill.sum")); err != nil || string(data) != userSum {
			t.Fatalf("user sum changed: data=%q err=%v", data, err)
		}
	})
}

func TestTidyPreservesRootMinimumThatChangesMVS(t *testing.T) {
	temp := t.TempDir()
	cacheBase := filepath.Join(temp, "cache")
	repo := filepath.Join(temp, "repo")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheBase) })
	aSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/a.git"}
	bSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/b.git"}
	xSource := modfile.Source{Kind: modfile.SourceGit, URL: "https://git.example/acme/x.git"}
	bManifest := []byte("module example.com/acme/b\nskillmod 1\nsource git \"" + bSource.URL + "\"\n\nskill b ./skills/b\n")
	installTestArtifact(t, filepath.Join(cacheBase, "mod"), "example.com/acme/b", "v1.0.0", bSource, bManifest, "skills/b/SKILL.md", "---\nname: b\ndescription: B\n---\n")
	installTestArtifact(t, filepath.Join(cacheBase, "mod"), "example.com/acme/b", "v1.5.0", bSource, bManifest, "skills/b/SKILL.md", "---\nname: b\ndescription: B newer\n---\n")
	aManifest := []byte("module example.com/acme/a\nskillmod 1\nsource git \"" + aSource.URL + "\"\n\nskill a ./skills/a\n\nrequire example.com/acme/b v1.0.0 from git \"" + bSource.URL + "\"\n")
	installTestArtifact(t, filepath.Join(cacheBase, "mod"), "example.com/acme/a", "v1.0.0", aSource, aManifest, "skills/a/SKILL.md", "---\nname: a\ndescription: A\n---\n")
	installTestModule(t, filepath.Join(cacheBase, "mod"), "example.com/acme/x", "v1.0.0", xSource, "unused\n")
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/a v1.0.0 from git \""+aSource.URL+"\"\nrequire example.com/acme/b v1.5.0 from git \""+bSource.URL+"\"\nrequire example.com/acme/x v1.0.0 from git \""+xSource.URL+"\"\n\nuse example.com/acme/a/a\n")
	t.Setenv("SKILLMODCACHE", cacheBase)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("tidy failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		manifest, err := modfile.Read(filepath.Join(repo, "skill.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if findRequire(manifest, "example.com/acme/b") == nil {
			t.Fatal("tidy removed root B v1.5 minimum and would lower MVS to v1.0")
		}
		if findRequire(manifest, "example.com/acme/x") != nil {
			t.Fatal("tidy retained an unreachable requirement")
		}
	})
}

func TestRepoOnlyDoesNotReadOrRewritePersonalLayers(t *testing.T) {
	temp := t.TempDir()
	repo := filepath.Join(temp, "repo")
	configRoot := filepath.Join(temp, "config")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(configRoot, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n")
	personal := map[string]string{
		filepath.Join(repo, "skill.local.mod"): "this is not a manifest\n",
		filepath.Join(repo, "skill.local.sum"): "this is not a checksum\n",
		filepath.Join(configRoot, "skill.mod"): "this is not a manifest either\n",
		filepath.Join(configRoot, "skill.sum"): "this is not a checksum either\n",
	}
	for path, contents := range personal {
		mustWriteTestFile(t, path, contents)
	}
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, repo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"sync", "--repo-only", "--offline", "--agent", "codex"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("repo-only sync read a personal layer: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
	})
	for path, want := range personal {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if string(data) != want {
			t.Fatalf("repo-only sync rewrote %s: got %q want %q", path, data, want)
		}
	}
}

func TestAuthLogoutRemovesOnlySavedCredential(t *testing.T) {
	temp := t.TempDir()
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	t.Setenv("SKILLMOD_TOKEN", "")
	registryURL := "https://registry.example"
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"auth", "login", registryURL, "--token-stdin"}, strings.NewReader("secret\n"), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("login failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
	stdout.Reset()
	stderr.Reset()
	code = run(context.Background(), []string{"auth", "logout", registryURL}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("logout failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
	paths, err := config.UserPaths()
	if err != nil {
		t.Fatal(err)
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		t.Fatal(err)
	}
	if token := credentials.Token(registryURL); token != "" {
		t.Fatalf("credential remains after logout: %q", token)
	}
}

func TestHelpListsMaintenanceCommands(t *testing.T) {
	var stdout, stderr bytes.Buffer
	if code := run(context.Background(), []string{"help"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
		t.Fatalf("help failed: %s", stderr.String())
	}
	for _, command := range []string{"diff", "cache gc", "auth"} {
		if !strings.Contains(stdout.String(), command) {
			t.Fatalf("help omits %q:\n%s", command, stdout.String())
		}
	}
}

func TestEnvHonorsOverridesAndReportsRegistry(t *testing.T) {
	t.Setenv("SKILLMODCACHE", "/tmp/skillmod-env-cache")
	t.Setenv("SKILLMODCONFIG", "/tmp/skillmod-env-config")
	t.Setenv("SKILLMODSTATE", "/tmp/skillmod-env-state")
	t.Setenv("SKILLMOD_REGISTRY", "https://registry.example/base")
	t.Setenv("SKILLMOD_TOKEN", "must-not-be-printed")
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"env", "--json"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("env failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
	var values map[string]string
	if err := json.Unmarshal(stdout.Bytes(), &values); err != nil {
		t.Fatalf("invalid env JSON %q: %v", stdout.String(), err)
	}
	want := map[string]string{
		"SKILLMODCACHE": "/tmp/skillmod-env-cache", "SKILLMODCONFIG": "/tmp/skillmod-env-config",
		"SKILLMODSTATE": "/tmp/skillmod-env-state", "SKILLMOD_REGISTRY": "https://registry.example/base",
	}
	for key, value := range want {
		if values[key] != value {
			t.Fatalf("%s=%q want %q", key, values[key], value)
		}
	}
	if strings.Contains(stdout.String(), "must-not-be-printed") {
		t.Fatal("env output disclosed SKILLMOD_TOKEN")
	}
}

func installTestModule(t *testing.T, cacheRoot, modulePath, version string, locator modfile.Source, skillBody string) modcache.Entry {
	t.Helper()
	manifest := []byte("module " + modulePath + "\nskillmod 1\nsource " + string(locator.Kind) + " \"" + locator.URL + "\"\n\nskill review ./skills/review\n")
	return installTestArtifact(t, cacheRoot, modulePath, version, locator, manifest, "skills/review/SKILL.md", "---\nname: review\ndescription: Review code\n---\n"+skillBody)
}

func installTestArtifact(t *testing.T, cacheRoot, modulePath, version string, locator modfile.Source, manifest []byte, fileName, fileContent string) modcache.Entry {
	t.Helper()
	archive, err := source.BuildZip(modulePath, version, []source.File{
		{Name: "skill.mod", Mode: 0o644, Data: manifest},
		{Name: fileName, Mode: 0o644, Data: []byte(fileContent)},
	})
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256([]byte(locator.Key()))
	cache, err := modcache.New(cacheRoot)
	if err != nil {
		t.Fatal(err)
	}
	entry, err := cache.Install(source.Artifact{
		ModulePath: modulePath, Version: version, Mod: manifest, Zip: archive,
		SourceKey: "sha256:" + hex.EncodeToString(digest[:]),
	})
	if err != nil {
		t.Fatal(err)
	}
	return entry
}
