package source

import (
	"archive/zip"
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/mod/module"
)

func TestGitResolveAndFetchRepositorySnapshot(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "repository without a skill.mod\n")
	writeTestFile(t, filepath.Join(repository, "catalog", "review", "SKILL.md"), "---\nname: review\ndescription: Reviews code\n---\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-01-02T03:04:05Z", "GIT_COMMITTER_DATE=2025-01-02T03:04:05Z"}, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v2.0.0")

	writeTestFile(t, filepath.Join(repository, "catalog", "review", "notes.txt"), "new revision\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-02-03T04:05:06Z", "GIT_COMMITTER_DATE=2025-02-03T04:05:06Z"}, "commit", "-qm", "next")
	runTestGit(t, repository, "tag", "release/next")
	runTestGit(t, repository, "branch", "work")
	fullRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	const identity = "example.com/acme/skills" // deliberately lacks a /v2 suffix

	versions, err := fetcher.List(ctx, identity)
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 1 || versions[0].Version != "v2.0.0" {
		t.Fatalf("versions = %#v, want v2.0.0 without path-major filtering", versions)
	}
	latest, err := fetcher.Resolve(ctx, identity, "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Version != "v2.0.0" {
		t.Fatalf("latest version = %q, want v2.0.0", latest.Version)
	}

	byTag, err := fetcher.Resolve(ctx, identity, "release/next")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(byTag.Version, "v0.0.0-20250203040506-") || byTag.Revision != fullRevision {
		t.Fatalf("arbitrary tag resolved to %#v", byTag)
	}
	byCommit, err := fetcher.Resolve(ctx, identity, fullRevision)
	if err != nil {
		t.Fatal(err)
	}
	if byCommit != byTag {
		t.Fatalf("full commit resolution = %#v, tag resolution = %#v", byCommit, byTag)
	}

	for query, want := range map[string]string{
		"work":                 "branches",
		fullRevision[:12]:      "abbreviated commit IDs",
		"refs/heads/work":      "branches",
		"not a valid tag name": "unsupported",
	} {
		if _, err := fetcher.Resolve(ctx, identity, query); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("Resolve(%q) error = %v, want text %q", query, err, want)
		}
	}

	artifact, err := fetcher.Fetch(ctx, identity, byTag.Version)
	if err != nil {
		t.Fatal(err)
	}
	if artifact.ModulePath != identity || artifact.Version != byTag.Version || artifact.Revision != fullRevision || len(artifact.Zip) == 0 {
		t.Fatalf("fetch returned incomplete snapshot: %#v", artifact)
	}
	assertZipHasSuffixes(t, artifact.Zip, "/README.md", "/catalog/review/SKILL.md", "/catalog/review/notes.txt")

	// A newly added, higher tag on an ancestor must not invalidate a pseudo-
	// version that already names this immutable revision and its original base.
	runTestGit(t, repository, "tag", "v9.0.0", "HEAD~1")
	locked, err := fetcher.Resolve(ctx, identity, byTag.Version)
	if err != nil {
		t.Fatalf("resolve locked pseudo-version after adding ancestor tag: %v", err)
	}
	if locked != byTag {
		t.Fatalf("locked pseudo-version changed: got %#v, want %#v", locked, byTag)
	}

	forged := module.PseudoVersion("v2", "v2.9.0", byTag.Time, shortRevision(byTag.Revision))
	if _, err := fetcher.Resolve(ctx, identity, forged); err == nil || !strings.Contains(err.Error(), "not canonical") {
		t.Fatalf("Resolve accepted forged pseudo-version %q: %v", forged, err)
	}
}

func TestGitFullCommitCannotBeShadowedByHexTag(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "first\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-05-06T07:08:09Z", "GIT_COMMITTER_DATE=2025-05-06T07:08:09Z"}, "commit", "-qm", "first")
	first := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))
	writeTestFile(t, filepath.Join(repository, "README.md"), "second\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-06-07T08:09:10Z", "GIT_COMMITTER_DATE=2025-06-07T08:09:10Z"}, "commit", "-qm", "second")
	second := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))
	runTestGit(t, repository, "tag", first, second)

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	resolved, err := fetcher.Resolve(context.Background(), "example.com/acme/skills", first)
	if err != nil {
		t.Fatal(err)
	}
	if resolved.Revision != first {
		t.Fatalf("full commit resolved to tag target %s, want commit %s", resolved.Revision, first)
	}
}

func TestGitPseudoVersionSurvivesDeletedAncestorTagInFreshCache(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "tagged base\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-01T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-01T01:02:03Z"}, "commit", "-qm", "tagged base")
	runTestGit(t, repository, "tag", "v3.2.1")
	writeTestFile(t, filepath.Join(repository, "README.md"), "locked commit\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-02T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-02T01:02:03Z"}, "commit", "-qm", "locked commit")
	fullRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))

	first, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "first-vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/tag-independent-pseudo"
	locked, err := first.Resolve(context.Background(), identity, fullRevision)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(locked.Version, "v0.0.0-20250702010203-") {
		t.Fatalf("full commit resolved to %q, want a tag-independent v0 pseudo-version", locked.Version)
	}

	runTestGit(t, repository, "tag", "-d", "v3.2.1")
	second, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "second-vcs")})
	if err != nil {
		t.Fatal(err)
	}
	resolved, err := second.Resolve(context.Background(), identity, locked.Version)
	if err != nil {
		t.Fatalf("resolve locked pseudo-version after deleting ancestor tag: %v", err)
	}
	if resolved != locked {
		t.Fatalf("resolved pseudo-version after deleting ancestor tag = %#v, want %#v", resolved, locked)
	}
}

func TestGitPseudoVersionCannotBeShadowedByHexTag(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "locked commit\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-03T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-03T01:02:03Z"}, "commit", "-qm", "locked commit")
	lockedRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))

	first, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/tag-shadow"
	locked, err := first.Resolve(context.Background(), identity, lockedRevision)
	if err != nil {
		t.Fatal(err)
	}

	writeTestFile(t, filepath.Join(repository, "README.md"), "tag target\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-04T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-04T01:02:03Z"}, "commit", "-qm", "tag target")
	runTestGit(t, repository, "tag", shortRevision(lockedRevision), "HEAD")

	resolved, err := first.Resolve(context.Background(), identity, locked.Version)
	if err != nil {
		t.Fatalf("resolve locked pseudo-version shadowed by a hex tag: %v", err)
	}
	if resolved != locked {
		t.Fatalf("shadowed pseudo-version resolved to %#v, want %#v", resolved, locked)
	}
}

func TestGitIgnoresReplacementRefs(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "locked tree\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-05T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-05T01:02:03Z"}, "commit", "-qm", "locked commit")
	lockedRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))

	writeTestFile(t, filepath.Join(repository, "README.md"), "replacement tree\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-07-06T01:02:03Z", "GIT_COMMITTER_DATE=2025-07-06T01:02:03Z"}, "commit", "-qm", "replacement commit")
	replacementRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))
	runTestGit(t, repository, "replace", lockedRevision, replacementRevision)

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/replacement-ref"
	resolved, err := fetcher.Resolve(context.Background(), identity, lockedRevision)
	if err != nil {
		t.Fatal(err)
	}
	if got := resolved.Time.Format("20060102150405"); got != "20250705010203" {
		t.Fatalf("locked revision time = %s, want original commit time", got)
	}
	artifact, err := fetcher.Fetch(context.Background(), identity, resolved.Version)
	if err != nil {
		t.Fatal(err)
	}
	reader, err := zip.NewReader(bytes.NewReader(artifact.Zip), int64(len(artifact.Zip)))
	if err != nil {
		t.Fatal(err)
	}
	for _, file := range reader.File {
		if !strings.HasSuffix(file.Name, "/README.md") {
			continue
		}
		entry, err := file.Open()
		if err != nil {
			t.Fatal(err)
		}
		data, readErr := io.ReadAll(entry)
		closeErr := entry.Close()
		if readErr != nil {
			t.Fatal(readErr)
		}
		if closeErr != nil {
			t.Fatal(closeErr)
		}
		if string(data) != "locked tree\n" {
			t.Fatalf("locked revision archived replacement content %q", data)
		}
		return
	}
	t.Fatal("snapshot archive has no README.md")
}

func TestSelectDisambiguatedCommitRejectsAmbiguousCommitPrefix(t *testing.T) {
	const prefix = "0123456789ab"
	candidates := []string{
		prefix + "0000000000000000000000000000",
		prefix + "1111111111111111111111111111",
	}
	_, err := selectDisambiguatedCommit(prefix, candidates, func(string) (string, error) { return "commit", nil })
	if err == nil || !strings.Contains(err.Error(), "ambiguous") {
		t.Fatalf("selectDisambiguatedCommit error = %v, want ambiguous", err)
	}
}

func TestGitLatestPrefersReleaseAndListsOnlyCanonicalSemverTags(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "test\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	for _, tag := range []string{"v9.0.0", "v10.0.0-rc.1", "v11.0", "v12.0.0+build"} {
		runTestGit(t, repository, "tag", tag)
	}

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	const identity = "example.com/acme/skills/v42"
	versions, err := fetcher.List(ctx, identity)
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 2 || versions[0].Version != "v10.0.0-rc.1" || versions[1].Version != "v9.0.0" {
		t.Fatalf("canonical versions = %#v", versions)
	}
	latest, err := fetcher.Resolve(ctx, identity, "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Version != "v9.0.0" {
		t.Fatalf("latest release = %q, want v9.0.0", latest.Version)
	}
	prerelease, err := fetcher.Resolve(ctx, identity, "v10.0.0-rc.1")
	if err != nil || prerelease.Version != "v10.0.0-rc.1" {
		t.Fatalf("exact prerelease = %#v, %v", prerelease, err)
	}
	for _, arbitraryTag := range []string{"v11.0", "v12.0.0+build"} {
		resolved, err := fetcher.Resolve(ctx, identity, arbitraryTag)
		if err != nil {
			t.Fatalf("Resolve arbitrary tag %q: %v", arbitraryTag, err)
		}
		if !module.IsPseudoVersion(resolved.Version) {
			t.Fatalf("arbitrary tag %q resolved to non-pseudo-version %q", arbitraryTag, resolved.Version)
		}
	}
}

func TestGitLatestSkipsSemanticTagThatDoesNotPointToCommit(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "test\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")
	blob := strings.TrimSpace(runTestGitOutput(t, repository, "hash-object", "-w", "README.md"))
	runTestGit(t, repository, "tag", "v9.0.0", blob)

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/non-commit-tag"
	versions, err := fetcher.List(context.Background(), identity)
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 1 || versions[0].Version != "v1.0.0" {
		t.Fatalf("versions = %#v, want only v1.0.0", versions)
	}
	latest, err := fetcher.Resolve(context.Background(), identity, "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Version != "v1.0.0" {
		t.Fatalf("latest = %#v, want v1.0.0", latest)
	}
	_, err = fetcher.Resolve(context.Background(), identity, "v9.0.0")
	var notFound *NotFoundError
	if !errors.As(err, &notFound) {
		t.Fatalf("exact non-commit tag error = %v, want NotFound", err)
	}
}

func TestGitLatestFallsBackToHEADWithoutSemverTags(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "first\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-03-04T05:06:07Z", "GIT_COMMITTER_DATE=2025-03-04T05:06:07Z"}, "commit", "-qm", "first")
	runTestGit(t, repository, "tag", "spring-release")
	writeTestFile(t, filepath.Join(repository, "README.md"), "head\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-04-05T06:07:08Z", "GIT_COMMITTER_DATE=2025-04-05T06:07:08Z"}, "commit", "-qm", "head")
	head := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	latest, err := fetcher.Resolve(context.Background(), "example.com/acme/untagged", "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Revision != head || !strings.HasPrefix(latest.Version, "v0.0.0-20250405060708-") {
		t.Fatalf("latest fallback = %#v", latest)
	}
	if _, err := fetcher.Resolve(context.Background(), "example.com/acme/untagged", "HEAD"); err == nil || !strings.Contains(err.Error(), "branches") {
		t.Fatalf("explicit HEAD query was not rejected: %v", err)
	}
}

func TestGitRefreshPrunesDeletedSemanticTags(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "tag pruning\n")
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")
	runTestGit(t, repository, "tag", "v2.0.0")

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/pruned-tags"
	versions, err := fetcher.List(context.Background(), identity)
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 2 || versions[0].Version != "v2.0.0" || versions[1].Version != "v1.0.0" {
		t.Fatalf("initial versions = %#v", versions)
	}

	runTestGit(t, repository, "tag", "-d", "v2.0.0")
	versions, err = fetcher.List(context.Background(), identity)
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 1 || versions[0].Version != "v1.0.0" {
		t.Fatalf("versions after deleting v2.0.0 = %#v, want only v1.0.0", versions)
	}
}

func TestGitLatestTracksChangedRemoteHEAD(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "README.md"), "old default\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-06-01T01:02:03Z", "GIT_COMMITTER_DATE=2025-06-01T01:02:03Z"}, "commit", "-qm", "old default")

	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	const identity = "example.com/acme/default-head"
	initial, err := fetcher.Resolve(context.Background(), identity, "latest")
	if err != nil {
		t.Fatal(err)
	}

	runTestGit(t, repository, "checkout", "-qb", "next-default")
	writeTestFile(t, filepath.Join(repository, "README.md"), "new default\n")
	runTestGit(t, repository, "add", ".")
	runTestGitEnv(t, repository, []string{"GIT_AUTHOR_DATE=2025-06-02T01:02:03Z", "GIT_COMMITTER_DATE=2025-06-02T01:02:03Z"}, "commit", "-qm", "new default")
	wantRevision := strings.TrimSpace(runTestGitOutput(t, repository, "rev-parse", "HEAD"))
	if wantRevision == initial.Revision {
		t.Fatal("test setup did not change source HEAD")
	}

	latest, err := fetcher.Resolve(context.Background(), identity, "latest")
	if err != nil {
		t.Fatal(err)
	}
	if latest.Revision != wantRevision {
		t.Fatalf("latest revision after default-branch change = %s, want %s", latest.Revision, wantRevision)
	}
}

func TestGitArchiveResourceLimits(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "catalog", "review", "SKILL.md"), "---\nname: review\ndescription: Reviews code\n---\n")
	writeTestFile(t, filepath.Join(repository, "README.md"), strings.Repeat("x", 1024))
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

func TestGitRejectsSymlinksInRepositorySnapshot(t *testing.T) {
	requireTestGit(t)
	repository := newTestRepository(t)
	writeTestFile(t, filepath.Join(repository, "target.txt"), "target\n")
	if err := os.Symlink("target.txt", filepath.Join(repository, "link.txt")); err != nil {
		t.Fatal(err)
	}
	runTestGit(t, repository, "add", ".")
	runTestGit(t, repository, "commit", "-qm", "initial")
	runTestGit(t, repository, "tag", "v1.0.0")
	fetcher, err := NewGit(repository, GitOptions{CacheDir: filepath.Join(t.TempDir(), "vcs")})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := fetcher.Fetch(context.Background(), "example.com/acme/symlink", "v1.0.0"); err == nil || !strings.Contains(err.Error(), "non-regular") {
		t.Fatalf("symlink Fetch error = %v", err)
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
	t.Setenv("GIT_ALLOW_PROTOCOL", "ext")
	t.Setenv("GIT_NO_REPLACE_OBJECTS", "0")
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
		protocol := ""
		replacementSettings := 0
		for _, value := range command.Env {
			key, setting, _ := strings.Cut(value, "=")
			switch {
			case strings.EqualFold(key, "GIT_ALLOW_PROTOCOL"):
				protocol = setting
			case strings.EqualFold(key, "GIT_NO_REPLACE_OBJECTS"):
				replacementSettings++
				if setting != "1" {
					t.Fatalf("GIT_NO_REPLACE_OBJECTS = %q, want 1", setting)
				}
			}
		}
		if protocol == "" {
			t.Fatal("git command has no protocol allowlist")
		}
		if replacementSettings != 1 {
			t.Fatalf("git command has %d GIT_NO_REPLACE_OBJECTS settings, want 1", replacementSettings)
		}
		return protocol
	}
	if got := readProtocol(t, "https://github.com/acme/skills.git"); got != "file:https:ssh" {
		t.Fatalf("HTTPS protocol allowlist = %q", got)
	}
	if got := readProtocol(t, "http://localhost/acme/skills.git"); got != "file:https:ssh:http" {
		t.Fatalf("loopback HTTP protocol allowlist = %q", got)
	}
}

func assertZipHasSuffixes(t *testing.T, archive []byte, suffixes ...string) {
	t.Helper()
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		t.Fatal(err)
	}
	found := make(map[string]bool, len(suffixes))
	for _, file := range reader.File {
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
		for _, suffix := range suffixes {
			if strings.HasSuffix(file.Name, suffix) {
				found[suffix] = true
			}
		}
	}
	for _, suffix := range suffixes {
		if !found[suffix] {
			t.Errorf("snapshot archive has no entry ending in %q", suffix)
		}
	}
}

func requireTestGit(t *testing.T) {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
}

func newTestRepository(t *testing.T) string {
	t.Helper()
	repository := t.TempDir()
	runTestGit(t, repository, "init", "-q")
	runTestGit(t, repository, "config", "user.name", "Skillmod Test")
	runTestGit(t, repository, "config", "user.email", "skillmod@example.invalid")
	return repository
}

func runTestGit(t *testing.T, directory string, args ...string) {
	t.Helper()
	runTestGitEnv(t, directory, nil, args...)
}

func runTestGitOutput(t *testing.T, directory string, args ...string) string {
	t.Helper()
	command := exec.Command("git", append([]string{"-C", directory}, args...)...)
	output, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, output)
	}
	return string(output)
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
