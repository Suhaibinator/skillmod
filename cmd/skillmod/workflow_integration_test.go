package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modcache"
)

// TestDirectGitOfflineLifecycle exercises the user-facing workflow across
// commands instead of testing each package in isolation. In particular, it
// proves that a version fetched for inspection can later be selected offline,
// that a failed frozen projection is atomic, and that tidy plus cache gc does
// not remove the version backing live links.
func TestDirectGitOfflineLifecycle(t *testing.T) {
	requireGitAndProjectionSupport(t)
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	stateRoot := filepath.Join(temp, "state")
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })

	const modulePath = "example.com/acme/workflow-skills"
	sourceRepo := filepath.Join(temp, "source")
	appRepo := filepath.Join(temp, "app")
	for _, directory := range []string{
		filepath.Join(sourceRepo, "skills", "review"),
		filepath.Join(sourceRepo, "skills", "lint"),
		appRepo,
	} {
		if err := os.MkdirAll(directory, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	manifest := fmt.Sprintf(
		"module %s\nskillmod 1\nsource git %q\n\nskill review ./skills/review\nskill lint ./skills/lint\n",
		modulePath, sourceRepo,
	)
	mustWriteTestFile(t, filepath.Join(sourceRepo, "skill.mod"), manifest)
	writeWorkflowSkill(t, sourceRepo, "review", "Review version 1.0")
	writeWorkflowSkill(t, sourceRepo, "lint", "Lint version 1.0")
	initTaggedTestRepo(t, sourceRepo, "version 1.0", "v1.0.0")

	writeWorkflowSkill(t, sourceRepo, "review", "Review version 1.1")
	writeWorkflowSkill(t, sourceRepo, "lint", "Lint version 1.1")
	runGit(t, sourceRepo, "add", ".")
	runGit(t, sourceRepo, "commit", "-qm", "version 1.1")
	runGit(t, sourceRepo, "tag", "v1.1.0")

	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", stateRoot)

	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "get", modulePath+"/review@v1.0.0", "--git", sourceRepo)
		// Once a module has a source, subsequent skills from it do not need to
		// repeat the locator.
		runWorkflowCommand(t, "get", modulePath+"/lint@v1.0.0")
		runWorkflowCommand(t, "sync", "--agent", "codex,claude")
	})
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "version 1.0")
	assertProjectedSkillContains(t, appRepo, ".claude", "lint", "version 1.0")

	// Diff is also a safe way to inspect and populate an immutable version
	// before deciding to select it.
	withWorkingDirectory(t, appRepo, func() {
		stdout := runWorkflowCommand(t,
			"diff", modulePath+"@v1.0.0", modulePath+"@v1.1.0", "--git", sourceRepo,
		)
		if !strings.Contains(stdout, "M skills/review/SKILL.md") || !strings.Contains(stdout, "+description: Review version 1.1") {
			t.Fatalf("version diff omitted the skill change:\n%s", stdout)
		}
	})

	modPath := filepath.Join(appRepo, "skill.mod")
	modData, err := os.ReadFile(modPath)
	if err != nil {
		t.Fatal(err)
	}
	updatedMod := bytes.ReplaceAll(modData, []byte("v1.0.0"), []byte("v1.1.0"))
	if bytes.Equal(updatedMod, modData) {
		t.Fatal("test setup did not update the selected version")
	}
	mustWriteTestFile(t, modPath, string(updatedMod))

	sumPath := filepath.Join(appRepo, "skill.sum")
	sumBefore := mustReadWorkflowFile(t, sumPath)
	stateBefore := mustReadSingleProjectState(t, stateRoot)
	withWorkingDirectory(t, appRepo, func() {
		stdout, stderr, code := runWorkflowCommandResult("sync", "--offline", "--frozen", "--agent", "codex,claude")
		if code == 0 || !strings.Contains(stderr, "missing checksum") {
			t.Fatalf("frozen sync unexpectedly changed versions: code=%d stdout=%q stderr=%q", code, stdout, stderr)
		}
	})
	if after := mustReadWorkflowFile(t, sumPath); !bytes.Equal(after, sumBefore) {
		t.Fatalf("failed frozen sync rewrote skill.sum:\nbefore:\n%s\nafter:\n%s", sumBefore, after)
	}
	if after := mustReadSingleProjectState(t, stateRoot); !bytes.Equal(after, stateBefore) {
		t.Fatalf("failed frozen sync rewrote link ownership state:\nbefore:\n%s\nafter:\n%s", stateBefore, after)
	}
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "version 1.0")
	assertProjectedSkillContains(t, appRepo, ".claude", "lint", "version 1.0")

	// No Git access is needed here: diff already installed v1.1.0. The
	// non-frozen command records its sums before atomically replacing links.
	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "sync", "--offline", "--agent", "codex,claude")
	})
	for _, root := range []string{".agents", ".claude"} {
		assertProjectedSkillContains(t, appRepo, root, "review", "version 1.1")
		assertProjectedSkillContains(t, appRepo, root, "lint", "version 1.1")
	}

	// Remove the source repository to make accidental online access fail, then
	// exercise offline maintenance and managed-link removal.
	if err := os.Rename(sourceRepo, sourceRepo+"-unavailable"); err != nil {
		t.Fatal(err)
	}
	unmanaged := filepath.Join(appRepo, ".agents", "skills", "README.local")
	mustWriteTestFile(t, unmanaged, "owned by the repository\n")
	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "verify", "--agent", "codex,claude")
		runWorkflowCommand(t, "get", modulePath+"/lint@none")
		runWorkflowCommand(t, "sync", "--offline", "--frozen", "--agent", "codex,claude")
	})
	for _, root := range []string{".agents", ".claude"} {
		assertProjectedSkillContains(t, appRepo, root, "review", "version 1.1")
		if _, err := os.Lstat(filepath.Join(appRepo, root, "skills", "lint")); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("stale managed %s lint link remains: %v", root, err)
		}
	}
	if got := mustReadWorkflowFile(t, unmanaged); string(got) != "owned by the repository\n" {
		t.Fatalf("sync changed an unmanaged file: %q", got)
	}

	// Tidy drops the old sums, making v1.0.0 collectable. The selected v1.1.0
	// remains protected by the manifest, sums, and live ownership state.
	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "tidy")
		dryRun := runWorkflowCommand(t, "cache", "gc")
		if !strings.Contains(dryRun, "would remove "+modulePath+"@v1.0.0") {
			t.Fatalf("cache gc did not find the obsolete version:\n%s", dryRun)
		}
		if strings.Contains(dryRun, "would remove "+modulePath+"@v1.1.0") {
			t.Fatalf("cache gc considered the live version removable:\n%s", dryRun)
		}
		runWorkflowCommand(t, "cache", "gc", "--delete")
		runWorkflowCommand(t, "verify", "--agent", "codex,claude")
	})
	cache, err := modcache.New(filepath.Join(cacheRoot, "mod"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := cache.Lookup(modulePath, "v1.0.0"); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("obsolete v1.0.0 cache entry remains: %v", err)
	}
	if entry, err := cache.Lookup(modulePath, "v1.1.0"); err != nil {
		t.Fatalf("live v1.1.0 cache entry was removed: %v", err)
	} else if err := cache.Verify(entry); err != nil {
		t.Fatalf("live cache entry no longer verifies: %v", err)
	}
}

// TestRepoUserLocalLayerWorkflow verifies the precedence model through the
// CLI: repository dependencies are committed, user defaults are independent,
// and a local disable can alter projection without mutating either lower
// layer or allowing its checksum file to authenticate them.
func TestRepoUserLocalLayerWorkflow(t *testing.T) {
	requireGitAndProjectionSupport(t)
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	configRoot := filepath.Join(temp, "config")
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })

	const teamModule = "example.com/acme/team-skills"
	const personalModule = "example.com/acme/personal-skills"
	teamRepo := createSingleSkillGitRepo(t, filepath.Join(temp, "team"), teamModule, "review", "Team review")
	personalRepo := createSingleSkillGitRepo(t, filepath.Join(temp, "personal"), personalModule, "notes", "Personal notes")
	appRepo := filepath.Join(temp, "app")
	if err := os.MkdirAll(appRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), "module example.com/acme/layered-app\nskillmod 1\n")
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "get", teamModule+"/review@v1.0.0", "--git", teamRepo)
		runWorkflowCommand(t, "get", personalModule+"/notes@v1.0.0", "--git", personalRepo, "--user")
		runWorkflowCommand(t, "disable", teamModule+"/review")
		runWorkflowCommand(t, "sync", "--agent", "codex")
	})

	repoManifest := mustReadWorkflowFile(t, filepath.Join(appRepo, "skill.mod"))
	userManifest := mustReadWorkflowFile(t, filepath.Join(configRoot, "skill.mod"))
	localManifest := mustReadWorkflowFile(t, filepath.Join(appRepo, "skill.local.mod"))
	if !bytes.Contains(repoManifest, []byte(teamModule)) || bytes.Contains(repoManifest, []byte(personalModule)) {
		t.Fatalf("repository layer contains the wrong dependencies:\n%s", repoManifest)
	}
	if !bytes.Contains(userManifest, []byte(personalModule)) || bytes.Contains(userManifest, []byte(teamModule)) {
		t.Fatalf("user layer contains the wrong dependencies:\n%s", userManifest)
	}
	if !bytes.Contains(localManifest, []byte("disable "+teamModule+"/review")) {
		t.Fatalf("local layer omitted its disable:\n%s", localManifest)
	}

	repoSum := mustReadWorkflowFile(t, filepath.Join(appRepo, "skill.sum"))
	userSum := mustReadWorkflowFile(t, filepath.Join(configRoot, "skill.sum"))
	if !bytes.Contains(repoSum, []byte(teamModule+" v1.0.0 ")) || bytes.Contains(repoSum, []byte(personalModule)) {
		t.Fatalf("repository checksums crossed layer boundaries:\n%s", repoSum)
	}
	if !bytes.Contains(userSum, []byte(personalModule+" v1.0.0 ")) || bytes.Contains(userSum, []byte(teamModule)) {
		t.Fatalf("user checksums crossed layer boundaries:\n%s", userSum)
	}
	assertProjectedSkillContains(t, appRepo, ".agents", "notes", "Personal notes")
	if _, err := os.Lstat(filepath.Join(appRepo, ".agents", "skills", "review")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("locally disabled repository skill was projected: %v", err)
	}

	withWorkingDirectory(t, appRepo, func() {
		// The fully layered graph is reproducible from only its cache and sums.
		runWorkflowCommand(t, "sync", "--offline", "--frozen", "--agent", "codex")
		listed := runWorkflowCommand(t, "list", "--offline")
		if !strings.Contains(listed, "notes") || strings.Contains(listed, "review") {
			t.Fatalf("effective list ignored the local disable:\n%s", listed)
		}

		// Repository-only mode removes the personal projection and restores the
		// committed one, while leaving the personal files byte-for-byte intact.
		runWorkflowCommand(t, "sync", "--repo-only", "--offline", "--frozen", "--agent", "codex")
	})
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "Team review")
	if _, err := os.Lstat(filepath.Join(appRepo, ".agents", "skills", "notes")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("repo-only sync retained a user skill: %v", err)
	}
	if after := mustReadWorkflowFile(t, filepath.Join(configRoot, "skill.mod")); !bytes.Equal(after, userManifest) {
		t.Fatalf("repo-only sync rewrote user manifest:\nbefore:\n%s\nafter:\n%s", userManifest, after)
	}
	if after := mustReadWorkflowFile(t, filepath.Join(configRoot, "skill.sum")); !bytes.Equal(after, userSum) {
		t.Fatalf("repo-only sync rewrote user sums:\nbefore:\n%s\nafter:\n%s", userSum, after)
	}

	withWorkingDirectory(t, appRepo, func() {
		// Restoring the effective graph and enabling the committed skill should
		// leave both independent selections projected and verifiable.
		runWorkflowCommand(t, "sync", "--offline", "--frozen", "--agent", "codex")
		runWorkflowCommand(t, "disable", "--enable", teamModule+"/review")
		runWorkflowCommand(t, "sync", "--offline", "--frozen", "--agent", "codex")
		runWorkflowCommand(t, "verify", "--agent", "codex")
	})
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "Team review")
	assertProjectedSkillContains(t, appRepo, ".agents", "notes", "Personal notes")
}

// TestDirectGitTransitiveMVSOfflineReplay crosses the source, resolver, cache,
// checksum, diagnostic, and linker boundaries with a real Git graph. Two
// parents request different versions of one transitive module; MVS must select
// the higher version while retaining checksums for both manifests it parsed.
func TestDirectGitTransitiveMVSOfflineReplay(t *testing.T) {
	requireGitAndProjectionSupport(t)
	temp := t.TempDir()
	cacheRoot := filepath.Join(temp, "cache")
	t.Cleanup(func() { makeTestTreeWritable(cacheRoot) })

	const foundationModule = "example.com/acme/foundation"
	const leftModule = "example.com/acme/left"
	const rightModule = "example.com/acme/right"
	foundationRepo := filepath.Join(temp, "foundation")
	if err := os.MkdirAll(filepath.Join(foundationRepo, "skills", "review"), 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(foundationRepo, "skill.mod"), fmt.Sprintf(
		"module %s\nskillmod 1\nsource git %q\n\nskill review ./skills/review\n",
		foundationModule, foundationRepo,
	))
	writeWorkflowSkill(t, foundationRepo, "review", "Foundation version 1.0")
	initTaggedTestRepo(t, foundationRepo, "foundation 1.0", "v1.0.0")
	writeWorkflowSkill(t, foundationRepo, "review", "Foundation version 1.2")
	runGit(t, foundationRepo, "add", ".")
	runGit(t, foundationRepo, "commit", "-qm", "foundation 1.2")
	runGit(t, foundationRepo, "tag", "v1.2.0")

	leftRepo := filepath.Join(temp, "left")
	rightRepo := filepath.Join(temp, "right")
	for _, parent := range []struct {
		repo       string
		modulePath string
		minimum    string
	}{
		{repo: leftRepo, modulePath: leftModule, minimum: "v1.0.0"},
		{repo: rightRepo, modulePath: rightModule, minimum: "v1.2.0"},
	} {
		if err := os.MkdirAll(parent.repo, 0o755); err != nil {
			t.Fatal(err)
		}
		mustWriteTestFile(t, filepath.Join(parent.repo, "skill.mod"), fmt.Sprintf(
			"module %s\nskillmod 1\nsource git %q\n\nrequire %s %s from git %q\n",
			parent.modulePath, parent.repo, foundationModule, parent.minimum, foundationRepo,
		))
		initTaggedTestRepo(t, parent.repo, "parent 1.0", "v1.0.0")
	}

	appRepo := filepath.Join(temp, "app")
	if err := os.MkdirAll(appRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), fmt.Sprintf(
		"module example.com/acme/transitive-app\nskillmod 1\n\n"+
			"require %s v1.0.0 from git %q\n"+
			"require %s v1.0.0 from git %q\n\n"+
			"use %s/review\n",
		leftModule, leftRepo, rightModule, rightRepo, foundationModule,
	))
	t.Setenv("SKILLMODCACHE", cacheRoot)
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "sync", "--agent", "codex")
		modules := runWorkflowCommand(t, "list", "--modules", "--offline")
		if !strings.Contains(modules, foundationModule+"\tv1.2.0") || strings.Contains(modules, foundationModule+"\tv1.0.0") {
			t.Fatalf("module list does not reflect MVS selection:\n%s", modules)
		}
		graph := runWorkflowCommand(t, "graph")
		for _, edge := range []string{
			leftModule + "@v1.0.0 " + foundationModule + "@v1.0.0",
			rightModule + "@v1.0.0 " + foundationModule + "@v1.2.0",
		} {
			if !strings.Contains(graph, edge) {
				t.Fatalf("graph omitted %q:\n%s", edge, graph)
			}
		}
		why := runWorkflowCommand(t, "why", foundationModule)
		if !strings.Contains(why, rightModule+"@v1.0.0") || !strings.Contains(why, foundationModule+"@v1.2.0") {
			t.Fatalf("why output does not explain the selected minimum:\n%s", why)
		}
	})
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "Foundation version 1.2")

	sums := mustReadWorkflowFile(t, filepath.Join(appRepo, "skill.sum"))
	for _, version := range []string{"v1.0.0", "v1.2.0"} {
		for _, suffix := range []string{" ", "/skill.mod "} {
			if !bytes.Contains(sums, []byte(foundationModule+" "+version+suffix)) {
				t.Fatalf("skill.sum omitted accepted transitive artifact %s@%s%s:\n%s", foundationModule, version, suffix, sums)
			}
		}
	}

	// Make every origin unavailable. Exact immutable artifacts and their
	// authenticated manifests are sufficient to recreate the graph.
	for _, repo := range []string{foundationRepo, leftRepo, rightRepo} {
		if err := os.Rename(repo, repo+"-unavailable"); err != nil {
			t.Fatal(err)
		}
	}
	withWorkingDirectory(t, appRepo, func() {
		runWorkflowCommand(t, "sync", "--offline", "--frozen", "--agent", "codex")
		runWorkflowCommand(t, "verify", "--agent", "codex")
	})
	assertProjectedSkillContains(t, appRepo, ".agents", "review", "Foundation version 1.2")
}

// TestUpdateFailureDoesNotPartiallyWriteManifest covers command-level
// atomicity. The first module has an available update, but checking the second
// module fails; the command must not persist the first in-memory mutation.
func TestUpdateFailureDoesNotPartiallyWriteManifest(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	temp := t.TempDir()
	alphaRepo := filepath.Join(temp, "alpha")
	if err := os.MkdirAll(alphaRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	const alphaModule = "example.com/acme/alpha"
	mustWriteTestFile(t, filepath.Join(alphaRepo, "skill.mod"), fmt.Sprintf(
		"module %s\nskillmod 1\nsource git %q\n", alphaModule, alphaRepo,
	))
	mustWriteTestFile(t, filepath.Join(alphaRepo, "VERSION"), "1.0\n")
	initTaggedTestRepo(t, alphaRepo, "alpha 1.0", "v1.0.0")
	mustWriteTestFile(t, filepath.Join(alphaRepo, "VERSION"), "1.1\n")
	runGit(t, alphaRepo, "add", "VERSION")
	runGit(t, alphaRepo, "commit", "-qm", "alpha 1.1")
	runGit(t, alphaRepo, "tag", "v1.1.0")

	appRepo := filepath.Join(temp, "app")
	if err := os.MkdirAll(appRepo, 0o755); err != nil {
		t.Fatal(err)
	}
	missingRepo := filepath.Join(temp, "missing-zeta.git")
	original := fmt.Sprintf(
		"module example.com/acme/app\nskillmod 1\n\n"+
			"require %s v1.0.0 from git %q\n"+
			"require example.com/acme/zeta v1.0.0 from git %q\n",
		alphaModule, alphaRepo, missingRepo,
	)
	mustWriteTestFile(t, filepath.Join(appRepo, "skill.mod"), original)
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	withWorkingDirectory(t, appRepo, func() {
		stdout, stderr, code := runWorkflowCommandResult("update")
		if code == 0 || !strings.Contains(stderr, "check example.com/acme/zeta") {
			t.Fatalf("update did not fail on the unavailable second source: code=%d stdout=%q stderr=%q", code, stdout, stderr)
		}
		if !strings.Contains(stdout, alphaModule+" v1.0.0 => v1.1.0") {
			t.Fatalf("test did not reach the first in-memory update before failing: %q", stdout)
		}
	})
	if after := mustReadWorkflowFile(t, filepath.Join(appRepo, "skill.mod")); string(after) != original {
		t.Fatalf("failed update partially rewrote skill.mod:\nbefore:\n%s\nafter:\n%s", original, after)
	}
	for _, path := range []string{
		filepath.Join(appRepo, "skill.sum"),
		filepath.Join(appRepo, ".agents"),
		filepath.Join(temp, "state", "projects"),
	} {
		if _, err := os.Lstat(path); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("failed update created workspace state at %s: %v", path, err)
		}
	}
}

func createSingleSkillGitRepo(t *testing.T, repo, modulePath, skillName, description string) string {
	t.Helper()
	if err := os.MkdirAll(filepath.Join(repo, "skills", skillName), 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), fmt.Sprintf(
		"module %s\nskillmod 1\nsource git %q\n\nskill %s ./skills/%s\n",
		modulePath, repo, skillName, skillName,
	))
	writeWorkflowSkill(t, repo, skillName, description)
	initTaggedTestRepo(t, repo, "version 1.0", "v1.0.0")
	return repo
}

func writeWorkflowSkill(t *testing.T, repo, skillName, description string) {
	t.Helper()
	mustWriteTestFile(t, filepath.Join(repo, "skills", skillName, "SKILL.md"), fmt.Sprintf(
		"---\nname: %s\ndescription: %s\n---\n# %s\n",
		skillName, description, description,
	))
}

func requireGitAndProjectionSupport(t *testing.T) {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	probe := t.TempDir()
	target := filepath.Join(probe, "target")
	link := filepath.Join(probe, "link")
	if err := os.Mkdir(target, 0o755); err != nil {
		t.Fatal(err)
	}
	if runtime.GOOS == "windows" {
		command := exec.Command("cmd", "/c", "mklink", "/J", link, target)
		if output, err := command.CombinedOutput(); err != nil {
			t.Skipf("directory junctions are unavailable: %v: %s", err, output)
		}
		return
	}
	if err := os.Symlink(target, link); err != nil {
		t.Skipf("directory symlinks are unavailable: %v", err)
	}
}

func runWorkflowCommand(t *testing.T, args ...string) string {
	t.Helper()
	stdout, stderr, code := runWorkflowCommandResult(args...)
	if code != 0 {
		t.Fatalf("skillmod %s: code=%d stdout=%q stderr=%q", strings.Join(args, " "), code, stdout, stderr)
	}
	return stdout
}

func runWorkflowCommandResult(args ...string) (stdout, stderr string, code int) {
	var stdoutBuffer, stderrBuffer bytes.Buffer
	code = run(context.Background(), args, strings.NewReader(""), &stdoutBuffer, &stderrBuffer)
	return stdoutBuffer.String(), stderrBuffer.String(), code
}

func assertProjectedSkillContains(t *testing.T, repo, agentRoot, skillName, want string) {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(repo, agentRoot, "skills", skillName, "SKILL.md"))
	if err != nil {
		t.Fatalf("read projected %s skill %s: %v", agentRoot, skillName, err)
	}
	if !bytes.Contains(data, []byte(want)) {
		t.Fatalf("projected %s skill %s does not contain %q:\n%s", agentRoot, skillName, want, data)
	}
}

func mustReadWorkflowFile(t *testing.T, path string) []byte {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func mustReadSingleProjectState(t *testing.T, stateRoot string) []byte {
	t.Helper()
	directory := filepath.Join(stateRoot, "projects")
	entries, err := os.ReadDir(directory)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 1 || entries[0].IsDir() || filepath.Ext(entries[0].Name()) != ".json" {
		t.Fatalf("expected one project state in %s, got %#v", directory, entries)
	}
	return mustReadWorkflowFile(t, filepath.Join(directory, entries[0].Name()))
}
