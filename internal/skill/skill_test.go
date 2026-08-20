package skill

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestParsePreservesExtensions(t *testing.T) {
	meta, err := Parse([]byte("---\nname: code-review\ndescription: Review code safely\nallowed-tools:\n  - shell\n---\n# Review\n"))
	if err != nil {
		t.Fatal(err)
	}
	if meta.Name != "code-review" || meta.Description != "Review code safely" {
		t.Fatalf("unexpected metadata: %#v", meta)
	}
	if _, ok := meta.Raw["allowed-tools"]; !ok {
		t.Fatal("host extension was discarded")
	}
}

func TestParseRejectsMissingDescription(t *testing.T) {
	_, err := Parse([]byte("---\nname: code-review\n---\nbody"))
	if err == nil || !strings.Contains(err.Error(), "description") {
		t.Fatalf("expected description error, got %v", err)
	}
}

func TestValidateExport(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "skills", "review")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "SKILL.md"), []byte("---\nname: review\ndescription: Review changes\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := ValidateExport(root, "./skills/review", "review"); err != nil {
		t.Fatal(err)
	}
	if _, err := ValidateExport(root, "./skills/review", "other"); err == nil {
		t.Fatal("expected name mismatch")
	}
}

func TestValidateExportRejectsSymlinkedParentEscape(t *testing.T) {
	root := t.TempDir()
	external := t.TempDir()
	outsideSkill := filepath.Join(external, "review")
	if err := os.Mkdir(outsideSkill, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(outsideSkill, "SKILL.md"), []byte("---\nname: review\ndescription: Outside\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(external, filepath.Join(root, "skills")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := ValidateExport(root, "skills/review", "review"); err == nil || !strings.Contains(err.Error(), "outside") {
		t.Fatalf("ValidateExport error = %v, want containment failure", err)
	}
}
