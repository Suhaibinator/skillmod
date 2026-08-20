package source

import (
	"archive/zip"
	"bytes"
	"context"
	"errors"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

type scriptedFetcher struct {
	list    func(context.Context, string) ([]Version, error)
	resolve func(context.Context, string, string) (Version, error)
	fetch   func(context.Context, string, string) (Artifact, error)
}

func (f scriptedFetcher) List(ctx context.Context, module string) ([]Version, error) {
	return f.list(ctx, module)
}

func (f scriptedFetcher) Resolve(ctx context.Context, module, query string) (Version, error) {
	return f.resolve(ctx, module, query)
}

func (f scriptedFetcher) Fetch(ctx context.Context, module, version string) (Artifact, error) {
	return f.fetch(ctx, module, version)
}

func TestChainFallsThroughOnlyOnNotFoundForEveryOperation(t *testing.T) {
	t.Parallel()
	const modulePath = "example.com/acme/skills"
	first := scriptedFetcher{
		list: func(context.Context, string) ([]Version, error) {
			return nil, &NotFoundError{Module: modulePath, Source: "first"}
		},
		resolve: func(context.Context, string, string) (Version, error) {
			return Version{}, &NotFoundError{Module: modulePath, Version: "latest", Source: "first"}
		},
		fetch: func(context.Context, string, string) (Artifact, error) {
			return Artifact{}, &NotFoundError{Module: modulePath, Version: "v1.2.0", Source: "first"}
		},
	}
	second := scriptedFetcher{
		list: func(context.Context, string) ([]Version, error) {
			return []Version{{Version: "v1.0.0"}, {Version: "v1.2.0"}}, nil
		},
		resolve: func(context.Context, string, string) (Version, error) {
			return Version{Version: "v1.2.0"}, nil
		},
		fetch: func(context.Context, string, string) (Artifact, error) {
			return Artifact{ModulePath: modulePath, Version: "v1.2.0", Mod: []byte("manifest")}, nil
		},
	}
	chain := Chain{first, second}
	versions, err := chain.List(context.Background(), modulePath)
	if err != nil {
		t.Fatal(err)
	}
	if got := versions[0].Version; got != "v1.2.0" {
		t.Fatalf("List was not sorted newest first: %#v", versions)
	}
	resolved, err := chain.Resolve(context.Background(), modulePath, "latest")
	if err != nil || resolved.Version != "v1.2.0" {
		t.Fatalf("Resolve = %#v, %v", resolved, err)
	}
	artifact, err := chain.Fetch(context.Background(), modulePath, "v1.2.0")
	if err != nil || artifact.ModulePath != modulePath {
		t.Fatalf("Fetch = %#v, %v", artifact, err)
	}

	transportFailure := errors.New("authentication failed")
	secondCalled := false
	broken := scriptedFetcher{
		list:    func(context.Context, string) ([]Version, error) { return nil, transportFailure },
		resolve: func(context.Context, string, string) (Version, error) { return Version{}, transportFailure },
		fetch:   func(context.Context, string, string) (Artifact, error) { return Artifact{}, transportFailure },
	}
	shouldNotRun := scriptedFetcher{
		list:    func(context.Context, string) ([]Version, error) { secondCalled = true; return nil, nil },
		resolve: func(context.Context, string, string) (Version, error) { secondCalled = true; return Version{}, nil },
		fetch:   func(context.Context, string, string) (Artifact, error) { secondCalled = true; return Artifact{}, nil },
	}
	for name, call := range map[string]func() error{
		"list": func() error {
			_, err := (Chain{broken, shouldNotRun}).List(context.Background(), modulePath)
			return err
		},
		"resolve": func() error {
			_, err := (Chain{broken, shouldNotRun}).Resolve(context.Background(), modulePath, "latest")
			return err
		},
		"fetch": func() error {
			_, err := (Chain{broken, shouldNotRun}).Fetch(context.Background(), modulePath, "v1.0.0")
			return err
		},
	} {
		t.Run(name+" fatal", func(t *testing.T) {
			secondCalled = false
			if err := call(); !errors.Is(err, transportFailure) {
				t.Fatalf("fatal error = %v", err)
			}
			if secondCalled {
				t.Fatal("chain fell through a non-not-found failure")
			}
		})
	}
}

func TestManagerRejectsContradictoryProxyPolicy(t *testing.T) {
	t.Parallel()
	manager := Manager{}
	for _, value := range []string{"off,direct", "https://proxy.example,off"} {
		if _, _, _, err := manager.ParseProxyList(value); err == nil || !strings.Contains(err.Error(), "cannot be combined") {
			t.Errorf("ParseProxyList(%q) error = %v", value, err)
		}
	}
	proxies, direct, off, err := manager.ParseProxyList(" , direct, ")
	if err != nil || len(proxies) != 0 || !direct || off {
		t.Fatalf("ParseProxyList direct = %d, %v, %v, %v", len(proxies), direct, off, err)
	}
	if _, err := manager.Open(Spec{Kind: Kind("unknown"), URL: "https://example.com"}); err == nil {
		t.Fatal("Manager.Open accepted unsupported source kind")
	}
}

func TestRegistryEnforcesResponseLimitAndPreservesBasePath(t *testing.T) {
	t.Parallel()
	var requestedPath string
	client := &http.Client{Transport: roundTripFunc(func(request *http.Request) (*http.Response, error) {
		requestedPath = request.URL.EscapedPath()
		return response(http.StatusOK, []byte("v1.0.0\nv1.1.0\n")), nil
	})}
	registry, err := NewRegistry("https://registry.example/api/proxy", RegistryOptions{Client: client, MaxResponse: 4})
	if err != nil {
		t.Fatal(err)
	}
	_, err = registry.List(context.Background(), "example.com/Acme/skills")
	if err == nil || !strings.Contains(err.Error(), "response exceeds 4-byte limit") {
		t.Fatalf("List response-limit error = %v", err)
	}
	if requestedPath != "/api/proxy/example.com/!acme/skills/@v/list" {
		t.Fatalf("registry request path = %q", requestedPath)
	}
}

func TestGitOfflineUsesExistingMirrorAndNeverClones(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	writeTestFile(t, filepath.Join(repository, "skill.mod"), "module example.com/acme/offline\nskillmod 1\n")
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
	uncached, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "empty-vcs"), Offline: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := uncached.List(context.Background(), "example.com/acme/offline"); err == nil || !strings.Contains(err.Error(), "not cached (offline mode)") {
		t.Fatalf("uncached offline List error = %v", err)
	}
}

func TestGitSubdirectoryModuleUsesPrefixedTagsAndStripsArchivePrefix(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	moduleRoot := filepath.Join(repository, "modules", "bundle")
	manifest := "module example.com/acme/bundle\nskillmod 1\n"
	writeTestFile(t, filepath.Join(moduleRoot, "skill.mod"), manifest)
	writeTestFile(t, filepath.Join(moduleRoot, "skills", "review", "SKILL.md"), "---\nname: review\ndescription: test\n---\n")
	writeTestFile(t, filepath.Join(repository, "README.md"), "outside module\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "modules/bundle/v1.0.0")
	runTestGit(t, repository, "tag", "v1.9.0") // must not apply to the submodule

	git, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs"), Subdir: "modules/bundle"})
	if err != nil {
		t.Fatal(err)
	}
	versions, err := git.List(context.Background(), "example.com/acme/bundle")
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 1 || versions[0].Version != "v1.0.0" {
		t.Fatalf("subdirectory versions = %#v", versions)
	}
	artifact, err := git.Fetch(context.Background(), "example.com/acme/bundle", "v1.0.0")
	if err != nil {
		t.Fatal(err)
	}
	if string(artifact.Mod) != manifest {
		t.Fatalf("subdirectory manifest = %q", artifact.Mod)
	}
	reader, err := zip.NewReader(bytes.NewReader(artifact.Zip), int64(len(artifact.Zip)))
	if err != nil {
		t.Fatal(err)
	}
	for _, file := range reader.File {
		if strings.Contains(file.Name, "modules/bundle") || strings.HasSuffix(file.Name, "README.md") {
			t.Fatalf("archive retained repository/subdirectory prefix: %q", file.Name)
		}
		entry, err := file.Open()
		if err != nil {
			t.Fatal(err)
		}
		if _, err := io.Copy(io.Discard, entry); err != nil {
			entry.Close()
			t.Fatal(err)
		}
		if err := entry.Close(); err != nil {
			t.Fatal(err)
		}
	}
}
