//go:build windows

package linker

import (
	"os"
	"path/filepath"
	"testing"
)

func TestRootedJunctionToExternalSkillDirectory(t *testing.T) {
	repository := t.TempDir()
	target := filepath.Join(t.TempDir(), "review")
	if err := os.MkdirAll(target, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(target, "SKILL.md"), []byte("test"), 0o644); err != nil {
		t.Fatal(err)
	}
	root, err := os.OpenRoot(repository)
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	if err := root.MkdirAll(filepath.Join(".agents", "skills"), 0o755); err != nil {
		t.Fatal(err)
	}
	linkPath := filepath.Join(".agents", "skills", "review")
	if err := createDirectoryLink(root, repository, linkPath, target); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(filepath.Join(repository, linkPath, "SKILL.md"))
	if err != nil {
		t.Fatal(err)
	}
	if string(data) != "test" {
		t.Fatalf("junction contents = %q", data)
	}
	if err := removeDirectoryLink(root, linkPath); err != nil {
		t.Fatal(err)
	}
}
