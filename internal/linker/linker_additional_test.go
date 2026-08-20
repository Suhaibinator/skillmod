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

func TestReconcileRejectsUnsafeOwnershipStateWithoutTouchingOutsidePath(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	stateRoot := filepath.Join(t.TempDir(), "state")
	linker, err := New(stateRoot)
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	canonicalRoot, err := canonicalDirectory(repository)
	if err != nil {
		t.Fatal(err)
	}
	outside := filepath.Join(repository, "outside")
	if err := os.WriteFile(outside, []byte("keep"), 0o644); err != nil {
		t.Fatal(err)
	}
	statePath := linker.statePath(canonicalRoot)
	if err := writeState(statePath, projectState{
		Version:  1,
		RepoRoot: canonicalRoot,
		Links:    map[string]string{".agents/skills/../../outside": t.TempDir()},
	}); err != nil {
		t.Fatal(err)
	}

	_, err = linker.Reconcile(context.Background(), repository, nil, []Agent{AgentCodex})
	if err == nil || !strings.Contains(err.Error(), "unsafe path") {
		t.Fatalf("Reconcile poisoned ownership state error = %v", err)
	}
	data, readErr := os.ReadFile(outside)
	if readErr != nil || string(data) != "keep" {
		t.Fatalf("outside path changed: data=%q err=%v", data, readErr)
	}
}

func TestReconcileCanceledContextMakesNoChanges(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	linker.UpdateGitExclude = false
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	_, err = linker.Reconcile(ctx, repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex})
	if err != context.Canceled {
		t.Fatalf("Reconcile canceled context error = %v", err)
	}
	if _, err := os.Lstat(filepath.Join(repository, ".agents")); !os.IsNotExist(err) {
		t.Fatalf("Reconcile mutated repository after cancellation: %v", err)
	}
	if _, err := os.Stat(linker.statePath(repository)); !os.IsNotExist(err) {
		t.Fatalf("Reconcile wrote state after cancellation: %v", err)
	}
}

func TestVerifyRejectsRetargetedAndStaleManagedLinks(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	target := makeSkill(t, t.TempDir(), "review", "target")
	other := makeSkill(t, t.TempDir(), "review", "other")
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
	linkPath := filepath.Join(repository, ".agents", "skills", "review")
	if err := os.Remove(linkPath); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(other, linkPath); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if err := linker.Verify(repository, exports, agents); err == nil || !strings.Contains(err.Error(), "does not point") {
		t.Fatalf("Verify retargeted link error = %v", err)
	}

	// Restore the link, then ask Verify for an empty desired projection. The
	// ownership record must be rejected as stale rather than silently ignored.
	if err := os.Remove(linkPath); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, linkPath); err != nil {
		t.Fatal(err)
	}
	if err := linker.Verify(repository, nil, agents); err == nil || !strings.Contains(err.Error(), "stale projection") {
		t.Fatalf("Verify stale ownership error = %v", err)
	}
}

func TestProjectionRootsDeduplicateAliasesAndRejectUnknownAgent(t *testing.T) {
	t.Parallel()
	repository := t.TempDir()
	roots, err := projectionRoots(repository, []Agent{AgentCodex, AgentCursor, AgentGemini, AgentCopilot, AgentClaude, AgentClaude})
	if err != nil {
		t.Fatal(err)
	}
	if len(roots) != 2 || roots[0] != filepath.Join(repository, ".agents", "skills") || roots[1] != filepath.Join(repository, ".claude", "skills") {
		t.Fatalf("projection roots = %#v", roots)
	}
	if _, err := projectionRoots(repository, []Agent{Agent("unknown")}); err == nil || !strings.Contains(err.Error(), "unsupported agent") {
		t.Fatalf("unknown agent error = %v", err)
	}
}

func TestGitExcludeUpdatePreservesUserContent(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	repository := t.TempDir()
	command := exec.Command("git", "-C", repository, "init", "-q")
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v\n%s", err, output)
	}
	excludePath := filepath.Join(repository, ".git", "info", "exclude")
	seed := "# user entry\n/build\n\n# BEGIN skillmod generated skill links\n/.agents/skills/old\n# END skillmod generated skill links\n"
	if err := os.WriteFile(excludePath, []byte(seed), 0o640); err != nil {
		t.Fatal(err)
	}
	target := makeSkill(t, t.TempDir(), "review", "target")
	linker, err := New(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := linker.Reconcile(context.Background(), repository, []Export{{Name: "review", Dir: target}}, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	contents, err := os.ReadFile(excludePath)
	if err != nil {
		t.Fatal(err)
	}
	text := string(contents)
	if !strings.Contains(text, "# user entry\n/build") || strings.Contains(text, "/.agents/skills/old") || strings.Count(text, "# BEGIN skillmod") != 1 || !strings.Contains(text, "/.agents/skills/review") {
		t.Fatalf("unexpected reconciled Git exclude:\n%s", text)
	}
	if _, err := linker.Reconcile(context.Background(), repository, nil, []Agent{AgentCodex}); err != nil {
		t.Fatal(err)
	}
	contents, err = os.ReadFile(excludePath)
	if err != nil {
		t.Fatal(err)
	}
	if got := string(contents); got != "# user entry\n/build\n" {
		t.Fatalf("Git exclude after prune = %q", got)
	}
}
