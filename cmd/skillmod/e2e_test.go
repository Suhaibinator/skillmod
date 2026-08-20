package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/registry"
)

func TestChecksumGateStopsRetaggedParentBeforeTransitiveFetch(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })

	childRepo := filepath.Join(temp, "child")
	parentRepo := filepath.Join(temp, "parent")
	appRepo := filepath.Join(temp, "app")
	for _, dir := range []string{childRepo, parentRepo, appRepo} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	childManifest := fmt.Sprintf("module example.com/acme/child\nskillmod 1\nsource git %q\n", childRepo)
	mustWriteTestFile(t, filepath.Join(childRepo, "skill.mod"), childManifest)
	initTaggedTestRepo(t, childRepo, "child v1", "v1.0.0")

	parentSkillDir := filepath.Join(parentRepo, "skills", "review")
	if err := os.MkdirAll(parentSkillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(parentSkillDir, "SKILL.md"), "---\nname: review\ndescription: Parent review\n---\n")
	parentManifest := fmt.Sprintf("module example.com/acme/parent\nskillmod 1\nsource git %q\n\nskill review ./skills/review\n", parentRepo)
	mustWriteTestFile(t, filepath.Join(parentRepo, "skill.mod"), parentManifest)
	initTaggedTestRepo(t, parentRepo, "parent v1", "v1.0.0")
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), fmt.Sprintf(
		"module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/parent v1.0.0 from git %q\n\nuse example.com/acme/parent/review\n", parentRepo,
	))

	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"download"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("initial download failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
		}
	})

	// Force-move the immutable tag to a manifest which introduces a child. The
	// recorded parent checksum must fail before this manifest is parsed and the
	// resolver gets a chance to fetch the child.
	parentManifest += fmt.Sprintf("\nrequire example.com/acme/child v1.0.0 from git %q\n", childRepo)
	mustWriteTestFile(t, filepath.Join(parentRepo, "skill.mod"), parentManifest)
	runGit(t, parentRepo, "add", "skill.mod")
	runGit(t, parentRepo, "commit", "-qm", "retagged parent")
	runGit(t, parentRepo, "tag", "-f", "v1.0.0")

	// Drop only installed module artifacts; retain the VCS mirror so its forced
	// tag refresh observes the retagged source.
	makeTestTreeWritable(filepath.Join(cacheRoot, "mod"))
	if err := os.RemoveAll(filepath.Join(cacheRoot, "mod")); err != nil {
		t.Fatal(err)
	}
	rootManifestBefore, err := os.ReadFile(filepath.Join(appRepo, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "checksum mismatch for example.com/acme/parent@v1.0.0") {
			t.Fatalf("retagged tidy: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
	rootManifestAfter, err := os.ReadFile(filepath.Join(appRepo, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(rootManifestAfter, rootManifestBefore) {
		t.Fatalf("tidy wrote the root manifest before checksum validation:\nbefore:\n%s\nafter:\n%s", rootManifestBefore, rootManifestAfter)
	}
	childDigest := sha256.Sum256([]byte(childRepo))
	childMirror := filepath.Join(cacheRoot, "vcs", "git-"+hex.EncodeToString(childDigest[:]))
	if _, err := os.Stat(childMirror); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("transitive source was fetched before parent checksum validation: stat %s: %v", childMirror, err)
	}
	moduleCache, err := modcache.New(filepath.Join(cacheRoot, "mod"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := moduleCache.Lookup("example.com/acme/parent", "v1.0.0"); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("checksum-rejected parent persisted in module cache: %v", err)
	}

	// Restore the tag to its original accepted commit. Since the rejected bytes
	// never became immutable cache state, the corrected source can now install.
	runGit(t, parentRepo, "tag", "-f", "v1.0.0", "HEAD~1")
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"download"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("corrected source did not recover: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
	accepted, err := moduleCache.Lookup("example.com/acme/parent", "v1.0.0")
	if err != nil {
		t.Fatalf("corrected parent was not installed: %v", err)
	}
	if err := moduleCache.Verify(accepted); err != nil {
		t.Fatal(err)
	}
}

func TestInvalidFetchedManifestDoesNotPersist(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	sourceRepo := filepath.Join(temp, "source")
	appRepo := filepath.Join(temp, "app")
	for _, dir := range []string{sourceRepo, appRepo} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	mustWriteTestFile(t, filepath.Join(sourceRepo, "skill.mod"), "not a valid skill manifest\n")
	initTaggedTestRepo(t, sourceRepo, "invalid v1", "v1.0.0")
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), fmt.Sprintf(
		"module example.com/acme/app\nskillmod 1\n\nrequire example.com/acme/invalid v1.0.0 from git %q\n", sourceRepo,
	))
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"download"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "missing module directive") {
			t.Fatalf("invalid download: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
	moduleCache, err := modcache.New(filepath.Join(cacheRoot, "mod"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := moduleCache.Lookup("example.com/acme/invalid", "v1.0.0"); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("invalid manifest persisted in module cache: %v", err)
	}

	validManifest := fmt.Sprintf("module example.com/acme/invalid\nskillmod 1\nsource git %q\n", sourceRepo)
	mustWriteTestFile(t, filepath.Join(sourceRepo, "skill.mod"), validManifest)
	runGit(t, sourceRepo, "add", "skill.mod")
	runGit(t, sourceRepo, "commit", "-qm", "corrected v1")
	runGit(t, sourceRepo, "tag", "-f", "v1.0.0")
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"download"}, strings.NewReader(""), &stdout, &stderr); code != 0 {
			t.Fatalf("corrected manifest did not recover: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
}

func TestDirectGitGetAndSync(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	t.Cleanup(func() {
		_ = filepath.Walk(cacheRoot, func(path string, info os.FileInfo, err error) error {
			if err == nil {
				if info.IsDir() {
					_ = os.Chmod(path, 0o755)
				} else {
					_ = os.Chmod(path, 0o644)
				}
			}
			return nil
		})
	})
	sourceRepo := filepath.Join(temp, "source")
	appRepo := filepath.Join(temp, "app")
	for _, dir := range []string{sourceRepo, appRepo} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	skillDir := filepath.Join(sourceRepo, "skills", "review")
	if err := os.MkdirAll(skillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	sourceManifest := fmt.Sprintf("module example.com/acme/skills\nskillmod 1\nsource git %q\n\nskill review ./skills/review\n", sourceRepo)
	mustWriteTestFile(t, filepath.Join(sourceRepo, "skill.mod"), sourceManifest)
	mustWriteTestFile(t, filepath.Join(skillDir, "SKILL.md"), "---\nname: review\ndescription: Review code\n---\n# Review\n")
	runGit(t, sourceRepo, "init", "-q")
	runGit(t, sourceRepo, "config", "user.email", "skillmod@example.invalid")
	runGit(t, sourceRepo, "config", "user.name", "skillmod test")
	runGit(t, sourceRepo, "add", ".")
	runGit(t, sourceRepo, "commit", "-qm", "v1")
	runGit(t, sourceRepo, "tag", "v1.0.0")

	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	old, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chdir(appRepo); err != nil {
		t.Fatal(err)
	}
	defer os.Chdir(old)

	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"get", "example.com/acme/skills/review@v1.0.0", "--git", sourceRepo}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("get failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
	}
	stdout.Reset()
	stderr.Reset()
	code = run(context.Background(), []string{"sync", "--agent", "codex"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("sync failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
	}
	link := filepath.Join(appRepo, ".agents", "skills", "review")
	info, err := os.Lstat(link)
	if err != nil {
		t.Fatal(err)
	}
	if runtime.GOOS != "windows" && info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("%s is not a symlink", link)
	}
	data, err := os.ReadFile(filepath.Join(link, "SKILL.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(data), "name: review") {
		t.Fatalf("unexpected linked skill: %s", data)
	}
	if data, err := os.ReadFile(filepath.Join(appRepo, "skill.sum")); err != nil || !bytes.Contains(data, []byte("example.com/acme/skills v1.0.0")) {
		t.Fatalf("skill.sum missing module: data=%q err=%v", data, err)
	}
	stdout.Reset()
	stderr.Reset()
	code = run(context.Background(), []string{"verify", "--agent", "codex"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("verify failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
	}

	// A personal checksum must never authenticate the committed graph. Move
	// the otherwise-correct hashes into the local layer and prove repo-only
	// frozen sync still reports the missing committed checksums.
	repoSum, err := os.ReadFile(filepath.Join(appRepo, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.local.sum"), string(repoSum))
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.sum"), "")
	withWorkingDirectory(t, appRepo, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"sync", "--repo-only", "--frozen", "--offline", "--agent", "codex"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "missing checksum") {
			t.Fatalf("repo-only frozen sync accepted personal sums: code=%d stdout=%s stderr=%s", code, stdout.String(), stderr.String())
		}
	})
}

func TestRegistryPublishGetAndSync(t *testing.T) {
	temp := t.TempDir()
	db, err := registry.OpenDB(filepath.Join(temp, "registry.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	const token = "bootstrap-test-token"
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Skipf("loopback listeners are unavailable: %v", err)
	}
	server := &httptest.Server{Listener: listener, Config: &http.Server{}}
	registryURL := "http://" + listener.Addr().String()
	server.Config.Handler = registry.NewHandler(db, registry.Config{BootstrapToken: token, RegistryURL: registryURL})
	server.Start()
	defer server.Close()
	request, err := http.NewRequest(http.MethodPost, server.URL+"/api/v1/namespaces", strings.NewReader(`{"name":"acme"}`))
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Authorization", "Bearer "+token)
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = io.Copy(io.Discard, response.Body)
	response.Body.Close()
	if response.StatusCode != http.StatusCreated {
		t.Fatalf("create namespace status %s", response.Status)
	}

	cacheRoot := filepath.Join(temp, "cache")
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	t.Setenv("SKILLMOD_TOKEN", token)
	t.Setenv("SKILLMOD_REGISTRY", server.URL)
	publisher := filepath.Join(temp, "publisher")
	skillDir := filepath.Join(publisher, "skills", "review")
	if err := os.MkdirAll(skillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	modulePath := "127.0.0.1/acme/registry-skills"
	mustWriteTestFile(t, filepath.Join(publisher, "skill.mod"), fmt.Sprintf("module %s\nskillmod 1\nsource registry %q\n\nskill review ./skills/review\n", modulePath, server.URL))
	mustWriteTestFile(t, filepath.Join(skillDir, "SKILL.md"), "---\nname: review\ndescription: Review registry code\n---\n")
	withWorkingDirectory(t, publisher, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"publish", "v1.0.0", "--registry", server.URL, "--namespace", "acme"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("publish failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
		}
	})

	consumer := filepath.Join(temp, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(consumer, "skill.mod"), "module example.com/acme/consumer\nskillmod 1\n")
	withWorkingDirectory(t, consumer, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"get", modulePath + "/review@v1.0.0", "--registry", server.URL}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("registry get failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
		}
		stdout.Reset()
		stderr.Reset()
		code = run(context.Background(), []string{"sync", "--agent", "codex"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("registry sync failed: stdout=%s stderr=%s", stdout.String(), stderr.String())
		}
		if _, err := os.Stat(filepath.Join(consumer, ".agents", "skills", "review", "SKILL.md")); err != nil {
			t.Fatal(err)
		}
	})
}

func mustWriteTestFile(t *testing.T, path, content string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func runGit(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, output)
	}
}

func initTaggedTestRepo(t *testing.T, dir, message, tag string) {
	t.Helper()
	runGit(t, dir, "init", "-q")
	runGit(t, dir, "config", "user.email", "skillmod@example.invalid")
	runGit(t, dir, "config", "user.name", "skillmod test")
	runGit(t, dir, "add", ".")
	runGit(t, dir, "commit", "-qm", message)
	runGit(t, dir, "tag", tag)
}

func withWorkingDirectory(t *testing.T, dir string, fn func()) {
	t.Helper()
	old, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chdir(dir); err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := os.Chdir(old); err != nil {
			t.Errorf("restore working directory: %v", err)
		}
	}()
	fn()
}

func makeTestTreeWritable(root string) {
	_ = filepath.Walk(root, func(path string, info os.FileInfo, err error) error {
		if err == nil {
			if info.IsDir() {
				_ = os.Chmod(path, 0o755)
			} else {
				_ = os.Chmod(path, 0o644)
			}
		}
		return nil
	})
}
