package source

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/mod/module"
)

func TestGitResolveRejectsPatchWithoutCurrentVersion(t *testing.T) {
	t.Parallel()
	fetcher, err := NewGit(filepath.Join(t.TempDir(), "repository-that-does-not-exist"), GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	_, err = fetcher.Resolve(context.Background(), "example.com/acme/skills", "patch")
	if !errors.Is(err, ErrPatchRequiresCurrentVersion) {
		t.Fatalf("Resolve patch error = %v, want ErrPatchRequiresCurrentVersion", err)
	}
}

func TestGitResolveAndFetch(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	writeTestFile(t, filepath.Join(repository, "skill.mod"), "module example.com/acme/skills\n")
	writeTestFile(t, filepath.Join(repository, "skills", "review", "SKILL.md"), "---\nname: review\ndescription: Reviews code\n---\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-01-02T03:04:05Z", "GIT_COMMITTER_DATE=2025-01-02T03:04:05Z"}, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")

	writeTestFile(t, filepath.Join(repository, "skills", "review", "notes.txt"), "new revision\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-02-03T04:05:06Z", "GIT_COMMITTER_DATE=2025-02-03T04:05:06Z"}, "commit", "-qm", "next")

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	latest, err := fetcher.Resolve(ctx, "example.com/acme/skills", "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Version != "v1.0.0" {
		t.Fatalf("latest version = %q, want v1.0.0", latest.Version)
	}
	pseudo, err := fetcher.Resolve(ctx, "example.com/acme/skills", "HEAD")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(pseudo.Version, "v1.0.1-0.20250203040506-") {
		t.Fatalf("pseudo-version = %q", pseudo.Version)
	}
	artifact, err := fetcher.Fetch(ctx, "example.com/acme/skills", pseudo.Version)
	if err != nil {
		t.Fatal(err)
	}
	if string(artifact.Mod) != "module example.com/acme/skills\n" {
		t.Fatalf("unexpected manifest: %q", artifact.Mod)
	}
	if len(artifact.Zip) == 0 || artifact.Revision == "" {
		t.Fatal("fetch returned incomplete artifact")
	}
	forged := module.PseudoVersion("v1", "v1.9.0", pseudo.Time, shortRevision(pseudo.Revision))
	if _, err := fetcher.Resolve(ctx, "example.com/acme/skills", forged); err == nil || !strings.Contains(err.Error(), "not canonical") {
		t.Fatalf("Resolve accepted forged pseudo-version %q: %v", forged, err)
	}
}

func TestGitLatestPrefersReleaseAndFiltersNonCanonicalTags(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	writeTestFile(t, filepath.Join(repository, "skill.mod"), "module example.com/acme/skills\n")
	writeTestFile(t, filepath.Join(repository, "skills", "review", "SKILL.md"), "---\nname: review\ndescription: Reviews code\n---\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	for _, tag := range []string{"v1.0.0", "v1.1.0-rc.1", "v1.2", "v1.3.0+build"} {
		runTestGit(t, repository, "tag", tag)
	}

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	versions, err := fetcher.List(ctx, "example.com/acme/skills")
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(versions), 2; got != want {
		t.Fatalf("List returned %d canonical versions, want %d: %#v", got, want, versions)
	}
	latest, err := fetcher.Resolve(ctx, "example.com/acme/skills", "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Version != "v1.0.0" {
		t.Fatalf("latest version = %q, want stable v1.0.0", latest.Version)
	}
	prerelease, err := fetcher.Resolve(ctx, "example.com/acme/skills", "v1.1.0-rc.1")
	if err != nil {
		t.Fatal(err)
	}
	if prerelease.Version != "v1.1.0-rc.1" {
		t.Fatalf("exact prerelease = %q", prerelease.Version)
	}
	if _, err := fetcher.Resolve(ctx, "example.com/acme/skills", "v1.2"); err == nil || !strings.Contains(err.Error(), "not canonical") {
		t.Fatalf("Resolve accepted non-canonical version: %v", err)
	}
}

func TestGitArchiveResourceLimits(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	writeTestFile(t, filepath.Join(repository, "skill.mod"), "module example.com/acme/limited\n")
	writeTestFile(t, filepath.Join(repository, "skills", "review", "SKILL.md"), "---\nname: review\ndescription: Reviews code\n---\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")
	cacheDir := filepath.Join(t.TempDir(), "vcs")

	tests := []struct {
		name    string
		options GitOptions
		want    string
	}{
		{name: "raw bytes", options: GitOptions{CacheDir: cacheDir, MaxArchiveBytes: 512}, want: "raw archive limit"},
		{name: "extracted bytes", options: GitOptions{CacheDir: cacheDir, MaxExtractedSize: 8}, want: "extraction limit"},
		{name: "file count", options: GitOptions{CacheDir: cacheDir, MaxFiles: 1}, want: "more than 1 entries"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			fetcher, err := NewGit(repository, test.options)
			if err != nil {
				t.Fatal(err)
			}
			_, err = fetcher.Fetch(context.Background(), "example.com/acme/limited", "v1.0.0")
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Fetch error = %v, want %q", err, test.want)
			}
		})
	}
}

func TestNewGitTransportAllowlist(t *testing.T) {
	t.Parallel()
	local := t.TempDir()
	allowed := []string{
		local,
		"./relative-repository",
		"https://github.com/acme/skills.git",
		"ssh://git@github.com/acme/skills.git",
		"git@github.com:acme/skills.git",
		"file:///tmp/acme-skills.git",
		"http://localhost:8080/acme/skills.git",
		"http://127.0.0.1/acme/skills.git",
		"http://[::1]/acme/skills.git",
	}
	for _, repositoryURL := range allowed {
		if _, err := NewGit(repositoryURL, GitOptions{CacheDir: t.TempDir()}); err != nil {
			t.Errorf("NewGit(%q) rejected allowed source: %v", repositoryURL, err)
		}
	}
	rejected := []string{
		"ext::sh -c 'touch /tmp/pwned'",
		"helper://example.com/acme/skills",
		"-oProxyCommand@github.com:acme/skills.git",
		"git@-oProxyCommand:acme/skills.git",
		"ssh://-oProxyCommand@github.com/acme/skills.git",
		"ssh://%2DoProxyCommand@github.com/acme/skills.git",
		"ssh://git@-oProxyCommand/acme/skills.git",
		"ssh://git:secret@github.com/acme/skills.git",
		"https://token@github.com/acme/skills.git",
		"https://token:secret@github.com/acme/skills.git",
		"git://example.com/acme/skills.git",
		"http://example.com/acme/skills.git",
		"ftp://example.com/acme/skills.git",
		"file://example.com/share/skills.git",
		"relative-repository-that-does-not-exist",
	}
	for _, repositoryURL := range rejected {
		if _, err := NewGit(repositoryURL, GitOptions{CacheDir: t.TempDir()}); err == nil {
			t.Errorf("NewGit(%q) accepted unsafe source", repositoryURL)
		}
	}
}

func TestGitCommandRestrictsRemoteHelpers(t *testing.T) {
	t.Parallel()
	readProtocol := func(t *testing.T, repositoryURL string) string {
		t.Helper()
		fetcher, err := NewGit(repositoryURL, GitOptions{CacheDir: t.TempDir()})
		if err != nil {
			t.Fatal(err)
		}
		command := fetcher.command(context.Background(), "version")
		if len(command.Args) < 4 || command.Args[1] != "-c" || command.Args[2] != "http.followRedirects=false" {
			t.Fatalf("git command lacks redirect restriction: %v", command.Args)
		}
		for _, value := range command.Env {
			if strings.HasPrefix(value, "GIT_ALLOW_PROTOCOL=") {
				return strings.TrimPrefix(value, "GIT_ALLOW_PROTOCOL=")
			}
		}
		t.Fatal("git command has no protocol allowlist")
		return ""
	}
	if got := readProtocol(t, "https://github.com/acme/skills.git"); got != "file:https:ssh" {
		t.Fatalf("HTTPS protocol allowlist = %q", got)
	}
	if got := readProtocol(t, "http://localhost/acme/skills.git"); got != "file:https:ssh:http" {
		t.Fatalf("loopback HTTP protocol allowlist = %q", got)
	}
}

func runTestGit(t *testing.T, directory string, args ...string) {
	t.Helper()
	runTestGitEnv(t, directory, nil, args...)
}

func runTestGitEnv(t *testing.T, directory string, environment []string, args ...string) {
	t.Helper()
	command := exec.Command("git", append([]string{"-C", directory}, args...)...)
	command.Env = append(os.Environ(), environment...)
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, output)
	}
}

func writeTestFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}
