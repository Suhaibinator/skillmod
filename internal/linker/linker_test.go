//go:build !windows

package linker

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestReconcileProjectsUpdatesAndPrunes(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	first := makeSkill(t, t.TempDir(), "review", "first")
	second := makeSkill(t, t.TempDir(), "review", "second")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	agents := []Agent{AgentCodex, AgentCursor, AgentGemini, AgentCopilot, AgentClaude}

	result, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: first}}, agents)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(result.Created), 2; got != want {
		t.Fatalf("created links = %d, want %d", got, want)
	}
	agentLink := filepath.Join(repository, ".agents", "skills", "review")
	claudeLink := filepath.Join(repository, ".claude", "skills", "review")
	assertLinkTarget(t, agentLink, first)
	assertLinkTarget(t, claudeLink, first)
	if err := linker.Verify(repository, []Export{{Name: "review", Dir: first}}, agents); err != nil {
		t.Fatalf("Verify after reconcile: %v", err)
	}

	result, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: first}}, agents)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(result.Unchanged), 2; got != want {
		t.Fatalf("unchanged links = %d, want %d", got, want)
	}

	result, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: second}}, agents)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(result.Updated), 2; got != want {
		t.Fatalf("updated links = %d, want %d", got, want)
	}
	assertLinkTarget(t, agentLink, second)

	result, err = linker.Reconcile(context.Background(), repository, nil, agents)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(result.Removed), 2; got != want {
		t.Fatalf("removed links = %d, want %d", got, want)
	}
	if _, err := os.Lstat(agentLink); !os.IsNotExist(err) {
		t.Fatalf("pruned link still exists: %v", err)
	}
}

func TestVerifyRejectsMissingManagedLink(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	exports := []Export{{Name: "review", Dir: target}}
	agents := []Agent{AgentCodex}
	if _, err := linker.Reconcile(context.Background(), repository, exports, agents); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(repository, ".agents", "skills", "review")); err != nil {
		t.Fatal(err)
	}
	if err := linker.Verify(repository, exports, agents); err == nil || !strings.Contains(err.Error(), "inspect managed projection") {
		t.Fatalf("Verify error = %v, want missing managed projection", err)
	}
}

func TestReconcileRefusesUnmanagedCollision(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	target := makeSkill(t, t.TempDir(), "review", "target")
	collision := filepath.Join(repository, ".agents", "skills", "review")
	if err := os.MkdirAll(collision, 0o755); err != nil {
		t.Fatal(err)
	}
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	_, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex})
	if err == nil || !strings.Contains(err.Error(), "not managed") {
		t.Fatalf("Reconcile error = %v, want unmanaged collision", err)
	}
}

func TestReconcileRejectsProjectionParentSymlinkOutsideRepository(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	outside := t.TempDir()
	if err := os.MkdirAll(filepath.Join(outside, "skills"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(repository, ".agents")); err != nil {
		t.Fatal(err)
	}
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	_, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex})
	if err == nil {
		t.Fatal("Reconcile followed a projection parent symlink outside the repository")
	}
	if _, err := os.Lstat(filepath.Join(outside, "skills", "review")); !os.IsNotExist(err) {
		t.Fatalf("linker wrote through escaping parent symlink: %v", err)
	}
}

func TestReconcileRejectsProjectionParentSymlinkInsideRepository(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	redirected := filepath.Join(repository, "tracked", "agent-data")
	if err := os.MkdirAll(filepath.Join(redirected, "skills"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join("tracked", "agent-data"), filepath.Join(repository, ".agents")); err != nil {
		t.Fatal(err)
	}
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	_, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex})
	if err == nil || !strings.Contains(err.Error(), "must not be a symlink") {
		t.Fatalf("Reconcile error = %v, want projection-parent symlink rejection", err)
	}
	if _, err := os.Lstat(filepath.Join(redirected, "skills", "review")); !os.IsNotExist(err) {
		t.Fatalf("linker wrote through internal parent symlink: %v", err)
	}
}

func TestReconcileRefusesChangedManagedLink(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	target := makeSkill(t, t.TempDir(), "review", "target")
	other := makeSkill(t, t.TempDir(), "review", "other")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	if _, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	linkPath := filepath.Join(repository, ".agents", "skills", "review")
	if err := os.Remove(linkPath); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(other, linkPath); err != nil {
		t.Fatal(err)
	}
	_, err = linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex})
	if err == nil || !strings.Contains(err.Error(), "changed outside skillmod") {
		t.Fatalf("Reconcile error = %v, want externally changed error", err)
	}
}

func TestReconcileUpdatesGitExclude(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	command := exec.Command("git", "-C", repository, "init", "-q")
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v\n%s", err, output)
	}
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	exclude, err := os.ReadFile(filepath.Join(repository, ".git", "info", "exclude"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(exclude), "/.agents/skills/review") {
		t.Fatalf("Git exclude does not contain projected path:\n%s", exclude)
	}
	if _, err := linker.Reconcile(context.Background(), repository, nil, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	exclude, err = os.ReadFile(filepath.Join(repository, ".git", "info", "exclude"))
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(exclude), "skillmod generated") {
		t.Fatalf("stale Git exclude block remains:\n%s", exclude)
	}
}

func TestReconcileLeavesNativeProjectionUnmanaged(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	native := makeSkill(t, filepath.Join(repository, ".agents", "skills"), "review", "native")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	result, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: native}}, []Agent{AgentCodex})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Created) != 0 || len(result.Unchanged) != 1 {
		t.Fatalf("native projection result = %#v", result)
	}
	info, err := os.Lstat(native)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode()&os.ModeSymlink != 0 {
		t.Fatal("native skill directory was replaced by a symlink")
	}
}

func TestReconcileCanPruneDanglingOwnedLink(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	targetRoot := t.TempDir()
	target := makeSkill(t, targetRoot, "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	if _, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(targetRoot); err != nil {
		t.Fatal(err)
	}
	result, err := linker.Reconcile(context.Background(), repository, nil, []Agent{AgentCodex})
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Removed) != 1 {
		t.Fatalf("removed links = %v, want dangling owned link", result.Removed)
	}
}

func makeSkill(t *testing.T, root, name, body string) string {
	t.Helper()
	directory := filepath.Join(root, name)
	if err := os.MkdirAll(directory, 0o755); err != nil {
		t.Fatal(err)
	}
	contents := "---\nname: " + name + "\ndescription: test\n---\n" + body + "\n"
	if err := os.WriteFile(filepath.Join(directory, "SKILL.md"), []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
	return directory
}

func assertLinkTarget(t *testing.T, linkPath, want string) {
	t.Helper()
	got, err := filepath.EvalSymlinks(linkPath)
	if err != nil {
		t.Fatal(err)
	}
	want, err = filepath.EvalSymlinks(want)
	if err != nil {
		t.Fatal(err)
	}
	if got != want {
		t.Fatalf("link %s -> %s, want %s", linkPath, got, want)
	}
}
