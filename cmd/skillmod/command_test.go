package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestInitAndGitMappingLifecycle(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	if runtime.GOOS == "windows" {
		t.Skip("projection assertions require symlink or junction support")
	}
	root := t.TempDir()
	sourceRepo := filepath.Join(root, "source")
	consumer := filepath.Join(root, "consumer")
	for _, dir := range []string{sourceRepo, consumer} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	writeCommandTestFile(t, filepath.Join(sourceRepo, "odd", "layout", "SKILL.md"), "---\nname: upstream-name\ndescription: Works without an upstream manifest\n---\n\n# Skill\n")
	gitCommand(t, sourceRepo, "init")
	gitCommand(t, sourceRepo, "config", "user.email", "skillmod@example.test")
	gitCommand(t, sourceRepo, "config", "user.name", "Skillmod Test")
	gitCommand(t, sourceRepo, "add", ".")
	gitCommand(t, sourceRepo, "commit", "-m", "initial")
	gitCommand(t, sourceRepo, "tag", "v1.0.0")

	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state"))
	t.Cleanup(func() { makeCommandTestTreeWritable(filepath.Join(root, "cache")) })
	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "github.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/arbitrary@v1.0.0", "--git", sourceRepo, "--map", "local-alias=odd/layout")
		assertCommandSuccess(t, "sync", "--agent", "codex")
		assertCommandSuccess(t, "verify", "--agent", "codex")
	})

	linked := filepath.Join(consumer, ".agents", "skills", "local-alias", "SKILL.md")
	data, err := os.ReadFile(linked)
	if err != nil {
		t.Fatalf("read projected skill: %v", err)
	}
	if !strings.Contains(string(data), "name: upstream-name") {
		t.Fatalf("projection content = %q", data)
	}
	manifest, err := os.ReadFile(filepath.Join(consumer, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	text := string(manifest)
	if !strings.Contains(text, "repo example.com/acme/arbitrary v1.0.0 from git") ||
		!strings.Contains(text, `map example.com/acme/arbitrary "odd/layout" as local-alias`) {
		t.Fatalf("skill.mod =\n%s", text)
	}
	if _, err := os.Stat(filepath.Join(sourceRepo, "skill.mod")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("source repository unexpectedly has skill.mod: %v", err)
	}
	sums, err := os.ReadFile(filepath.Join(consumer, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Fields(string(sums))
	if len(lines) != 3 || lines[0] != "example.com/acme/arbitrary" || lines[1] != "v1.0.0" || !strings.HasPrefix(lines[2], "h1:") {
		t.Fatalf("skill.sum = %q", sums)
	}
}

func TestRegistryCommandsAreGone(t *testing.T) {
	for _, commandName := range []string{"publish", "search", "auth"} {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{commandName}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "unknown command") {
			t.Fatalf("%s: code=%d stdout=%q stderr=%q", commandName, code, stdout.String(), stderr.String())
		}
	}
}

func TestDeclaredRepositoryCanBeListedAndDownloadedWithoutMapping(t *testing.T) {
	requireCommandTestGit(t)
	root := t.TempDir()
	sourceRepo := newTaggedCommandTestRepository(t, root)
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)

	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "example.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/standalone@v1.0.0", "--git", sourceRepo)
		listed := assertCommandSuccess(t, "list", "--repos")
		if !strings.Contains(listed, "example.com/acme/standalone\tv1.0.0") {
			t.Fatalf("list --repos output = %q", listed)
		}
		var view map[string]json.RawMessage
		if output := assertCommandSuccess(t, "list", "--json"); json.Unmarshal([]byte(output), &view) != nil {
			t.Fatalf("list --json output = %q", output)
		}
		if view["Repos"] == nil || view["Mappings"] == nil || view["repositories"] != nil {
			t.Fatalf("list --json keys = %#v", view)
		}
		downloaded := assertCommandSuccess(t, "download")
		if !strings.Contains(downloaded, "downloaded 1 repositories") {
			t.Fatalf("download output = %q", downloaded)
		}
	})

	sums, err := os.ReadFile(filepath.Join(consumer, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	fields := strings.Fields(string(sums))
	if len(fields) != 3 || fields[0] != "example.com/acme/standalone" || fields[1] != "v1.0.0" || !strings.HasPrefix(fields[2], "h1:") {
		t.Fatalf("skill.sum = %q", sums)
	}
}

func TestCommittedMappingCanUseUserRepository(t *testing.T) {
	requireCommandTestGit(t)
	if runtime.GOOS == "windows" {
		t.Skip("projection assertions require symlink or junction support")
	}
	root := t.TempDir()
	sourceRepo := newTaggedCommandTestRepository(t, root)
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)

	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "example.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/user-repo@v1.0.0", "--git", sourceRepo, "--user")
		assertCommandSuccess(t, "map", "example.com/acme/user-repo", "odd/layout", "as", "cross-layer")
		assertCommandSuccess(t, "sync", "--agent", "codex")
	})

	linked := filepath.Join(consumer, ".agents", "skills", "cross-layer", "SKILL.md")
	if data, err := os.ReadFile(linked); err != nil || !strings.Contains(string(data), "name: upstream-name") {
		t.Fatalf("projected user repository skill = %q, %v", data, err)
	}
	userSums, err := os.ReadFile(filepath.Join(root, "config", "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(userSums), "example.com/acme/user-repo v1.0.0 h1:") {
		t.Fatalf("user skill.sum = %q", userSums)
	}
}

func TestFrozenChecksOnlyRepositoryOwningLayerSum(t *testing.T) {
	requireCommandTestGit(t)
	root := t.TempDir()
	sourceRepo := newTaggedCommandTestRepository(t, root)
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)

	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "example.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/owned@v1.0.0", "--git", sourceRepo, "--user")
		assertCommandSuccess(t, "download")

		// The committed declaration now owns this repository. The valid lower
		// user checksum must not satisfy frozen mode on its behalf.
		assertCommandSuccess(t, "get", "example.com/acme/owned@v1.0.0", "--git", sourceRepo)
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"download", "--frozen"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "missing checksum") {
			t.Fatalf("frozen download with only lower-layer sum: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}

		assertCommandSuccess(t, "download")
		writeCommandTestFile(t, filepath.Join(root, "config", "skill.sum"), "example.com/acme/owned v1.0.0 h1:stale-lower-layer\n")
		// Conversely, a stale non-owning checksum must not veto the valid sum
		// in the committed repository's owning layer.
		assertCommandSuccess(t, "download", "--frozen")
	})
}

func TestLocalReplacementDoesNotResolveUnavailableRemote(t *testing.T) {
	requireCommandTestGit(t)
	if runtime.GOOS == "windows" {
		t.Skip("projection assertions require symlink or junction support")
	}
	root := t.TempDir()
	sourceRepo := newTaggedCommandTestRepository(t, root)
	localRepo := filepath.Join(root, "local-replacement")
	writeCommandTestFile(t, filepath.Join(localRepo, "odd", "layout", "SKILL.md"), "---\nname: local-name\ndescription: Local replacement\n---\n\n# Local replacement\n")
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)

	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "example.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/replaced@v1.0.0", "--git", sourceRepo, "--map", "replaced=odd/layout")
		assertCommandSuccess(t, "replace", "example.com/acme/replaced", "=>", "local", localRepo, "--local")
		if err := os.Rename(sourceRepo, sourceRepo+".unavailable"); err != nil {
			t.Fatal(err)
		}
		assertCommandSuccess(t, "sync", "--agent", "codex", "--offline", "--frozen")
	})

	linked := filepath.Join(consumer, ".agents", "skills", "replaced", "SKILL.md")
	if data, err := os.ReadFile(linked); err != nil || !strings.Contains(string(data), "# Local replacement") {
		t.Fatalf("projected local replacement = %q, %v", data, err)
	}
	if sums, err := os.ReadFile(filepath.Join(consumer, "skill.sum")); err != nil && !errors.Is(err, os.ErrNotExist) || len(sums) != 0 {
		t.Fatalf("local replacement skill.sum = %q, %v", sums, err)
	}
}

func assertCommandSuccess(t *testing.T, args ...string) string {
	t.Helper()
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), args, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("skillmod %v failed: stdout=%q stderr=%q", args, stdout.String(), stderr.String())
	}
	return stdout.String()
}

func withCommandWorkingDirectory(t *testing.T, dir string, fn func()) {
	t.Helper()
	old, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chdir(dir); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chdir(old) })
	fn()
	if err := os.Chdir(old); err != nil {
		t.Fatal(err)
	}
}

func writeCommandTestFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}

func requireCommandTestGit(t *testing.T) {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
}

func newTaggedCommandTestRepository(t *testing.T, root string) string {
	t.Helper()
	repository := filepath.Join(root, "source")
	writeCommandTestFile(t, filepath.Join(repository, "odd", "layout", "SKILL.md"), "---\nname: upstream-name\ndescription: Works without an upstream manifest\n---\n\n# Skill\n")
	gitCommand(t, repository, "init")
	gitCommand(t, repository, "config", "user.email", "skillmod@example.test")
	gitCommand(t, repository, "config", "user.name", "Skillmod Test")
	gitCommand(t, repository, "add", ".")
	gitCommand(t, repository, "commit", "-m", "initial")
	gitCommand(t, repository, "tag", "v1.0.0")
	return repository
}

func configureCommandTestPaths(t *testing.T, root string) {
	t.Helper()
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state"))
	t.Cleanup(func() { makeCommandTestTreeWritable(filepath.Join(root, "cache")) })
}

func gitCommand(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, output)
	}
}

func makeCommandTestTreeWritable(root string) {
	_ = filepath.WalkDir(root, func(path string, entry os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return nil
		}
		if entry.IsDir() {
			_ = os.Chmod(path, 0o755)
		} else {
			_ = os.Chmod(path, 0o644)
		}
		return nil
	})
}
