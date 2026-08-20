package main

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

func TestTidyPreservesLayerReferencesAndPrunesStaleData(t *testing.T) {
	root := t.TempDir()
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state"))

	writeCommandTestFile(t, filepath.Join(consumer, "skill.mod"), `module example.com/acme/app
skillmod 1

repo example.com/acme/local-only v1.0.0 from git "https://example.com/acme/local-only.git"
repo example.com/acme/team v2.0.0 from git "https://example.com/acme/team.git"
repo example.com/acme/unused v3.0.0 from git "https://example.com/acme/unused.git"

map example.com/acme/team "skills/team" as team

replace example.com/acme/local-only => local "../local-only"
replace example.com/acme/unused => local "../unused"
`)
	writeCommandTestFile(t, filepath.Join(consumer, "skill.local.mod"), `map example.com/acme/local-only "skills/local" as local
disable team
`)
	writeCommandTestFile(t, filepath.Join(consumer, "skill.sum"), `example.com/acme/local-only v0.9.0 h1:old
example.com/acme/local-only v1.0.0 h1:local
example.com/acme/team v2.0.0 h1:team
example.com/acme/unused v3.0.0 h1:unused
`)

	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "tidy")
	})

	manifest, err := modfile.Read(filepath.Join(consumer, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	wantRepos := map[string]string{
		"example.com/acme/local-only": "v1.0.0",
		"example.com/acme/team":       "v2.0.0",
	}
	if len(manifest.Repos) != len(wantRepos) {
		t.Fatalf("repositories after tidy = %#v", manifest.Repos)
	}
	for _, repo := range manifest.Repos {
		if wantRepos[repo.Path] != repo.Version {
			t.Fatalf("unexpected repository after tidy: %#v", repo)
		}
	}
	if len(manifest.Replaces) != 1 || manifest.Replaces[0].Repo != "example.com/acme/local-only" {
		t.Fatalf("replacements after tidy = %#v", manifest.Replaces)
	}

	sums, err := sumfile.Read(filepath.Join(consumer, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	entries := sums.Entries()
	if len(entries) != 2 ||
		entries[0].Module != "example.com/acme/local-only" || entries[0].Version != "v1.0.0" ||
		entries[1].Module != "example.com/acme/team" || entries[1].Version != "v2.0.0" {
		t.Fatalf("checksums after tidy = %#v", entries)
	}
}

func TestTidyDoesNotMutateManifestWhenSumIsInvalid(t *testing.T) {
	root := t.TempDir()
	consumer := filepath.Join(root, "consumer")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	manifestPath := filepath.Join(consumer, "skill.mod")
	writeCommandTestFile(t, manifestPath, `module example.com/acme/app
skillmod 1

repo example.com/acme/unused v1.0.0 from git "https://example.com/acme/unused.git"
replace example.com/acme/unused => local "../unused"
`)
	writeCommandTestFile(t, filepath.Join(consumer, "skill.sum"), "not a valid checksum line\n")
	before, err := os.ReadFile(manifestPath)
	if err != nil {
		t.Fatal(err)
	}

	withCommandWorkingDirectory(t, consumer, func() {
		var stdout, stderr bytes.Buffer
		if code := run(context.Background(), []string{"tidy"}, strings.NewReader(""), &stdout, &stderr); code == 0 {
			t.Fatalf("tidy unexpectedly succeeded: stdout=%q stderr=%q", stdout.String(), stderr.String())
		}
	})
	after, err := os.ReadFile(manifestPath)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(after, before) {
		t.Fatalf("tidy mutated skill.mod before rejecting skill.sum:\nbefore:\n%s\nafter:\n%s", before, after)
	}
}

func TestUserScopedEditWorksOutsideProject(t *testing.T) {
	root := t.TempDir()
	work := filepath.Join(root, "not-a-project")
	if err := os.MkdirAll(work, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))

	withCommandWorkingDirectory(t, work, func() {
		assertCommandSuccess(t, "map", "example.com/acme/tools", "skills/review", "as", "review", "--user")
	})
	user, err := modfile.ReadOverlay(filepath.Join(root, "config", "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	if len(user.Maps) != 1 || user.Maps[0].Repo != "example.com/acme/tools" || user.Maps[0].Alias != "review" {
		t.Fatalf("user defaults = %#v", user)
	}
}

func TestGetOverlayInheritsCommittedGitSource(t *testing.T) {
	root := t.TempDir()
	sourceRepo := filepath.Join(root, "source")
	if err := os.MkdirAll(sourceRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	gitCommand(t, sourceRepo, "init")
	gitCommand(t, sourceRepo, "config", "user.email", "skillmod@example.test")
	gitCommand(t, sourceRepo, "config", "user.name", "Skillmod Test")
	writeCommandTestFile(t, filepath.Join(sourceRepo, "README.md"), "v1\n")
	gitCommand(t, sourceRepo, "add", ".")
	gitCommand(t, sourceRepo, "commit", "-m", "v1")
	gitCommand(t, sourceRepo, "tag", "v1.0.0")
	writeCommandTestFile(t, filepath.Join(sourceRepo, "README.md"), "v1.1\n")
	gitCommand(t, sourceRepo, "add", ".")
	gitCommand(t, sourceRepo, "commit", "-m", "v1.1")
	gitCommand(t, sourceRepo, "tag", "v1.1.0")

	for _, test := range []struct {
		name string
		flag string
	}{
		{name: "local", flag: "--local"},
		{name: "user", flag: "--user"},
	} {
		t.Run(test.name, func(t *testing.T) {
			consumer := filepath.Join(root, "consumer-"+test.name)
			if err := os.MkdirAll(consumer, 0o755); err != nil {
				t.Fatal(err)
			}
			configDir := filepath.Join(root, "config-"+test.name)
			t.Setenv("SKILLMODCONFIG", configDir)
			t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache-"+test.name))
			t.Setenv("SKILLMODSTATE", filepath.Join(root, "state-"+test.name))
			writeCommandTestFile(t, filepath.Join(consumer, "skill.mod"), fmt.Sprintf(`module example.com/acme/app
skillmod 1

repo example.com/acme/tools v1.0.0 from git %q
`, sourceRepo))

			withCommandWorkingDirectory(t, consumer, func() {
				assertCommandSuccess(t, "get", "example.com/acme/tools@v1.1.0", test.flag)
			})
			path := filepath.Join(consumer, "skill.local.mod")
			if test.flag == "--user" {
				path = filepath.Join(configDir, "skill.mod")
			}
			overlay, err := modfile.ReadOverlay(path)
			if err != nil {
				t.Fatal(err)
			}
			if len(overlay.Repos) != 1 || overlay.Repos[0].Version != "v1.1.0" ||
				overlay.Repos[0].Source == nil || overlay.Repos[0].Source.URL != sourceRepo {
				t.Fatalf("overlay repository = %#v", overlay.Repos)
			}
		})
	}
}

func TestSplitRepoQueryPreservesAtInExactTag(t *testing.T) {
	repo, query, err := splitRepoQuery("example.com/acme/tools@release@2026")
	if err != nil {
		t.Fatal(err)
	}
	if repo != "example.com/acme/tools" || query != "release@2026" {
		t.Fatalf("split = %q, %q", repo, query)
	}
}

func TestUpdatePseudoPinCanAdvanceToSemanticTag(t *testing.T) {
	root := t.TempDir()
	sourceRepo := filepath.Join(root, "source-update-pseudo")
	if err := os.MkdirAll(sourceRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	gitCommand(t, sourceRepo, "init")
	gitCommand(t, sourceRepo, "config", "user.email", "skillmod@example.test")
	gitCommand(t, sourceRepo, "config", "user.name", "Skillmod Test")
	writeCommandTestFile(t, filepath.Join(sourceRepo, "README.md"), "snapshot\n")
	gitCommand(t, sourceRepo, "add", ".")
	gitCommand(t, sourceRepo, "commit", "-m", "snapshot")
	commit := strings.TrimSpace(runCommandTestGitOutput(t, sourceRepo, "rev-parse", "HEAD"))

	consumer := filepath.Join(root, "consumer-update-pseudo")
	if err := os.MkdirAll(consumer, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache-update-pseudo"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config-update-pseudo"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state-update-pseudo"))
	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "init", "example.com/acme/app")
		assertCommandSuccess(t, "get", "example.com/acme/tools@"+commit, "--git", sourceRepo)
	})
	gitCommand(t, sourceRepo, "tag", "v2.0.0")
	withCommandWorkingDirectory(t, consumer, func() {
		assertCommandSuccess(t, "update", "example.com/acme/tools")
	})
	manifest, err := modfile.Read(filepath.Join(consumer, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	if len(manifest.Repos) != 1 || manifest.Repos[0].Version != "v2.0.0" {
		t.Fatalf("updated repositories = %#v", manifest.Repos)
	}
}

func runCommandTestGitOutput(t *testing.T, directory string, args ...string) string {
	t.Helper()
	command := exec.Command("git", args...)
	command.Dir = directory
	output, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, output)
	}
	return string(output)
}
