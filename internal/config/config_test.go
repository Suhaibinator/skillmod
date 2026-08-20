package config

import (
	"path/filepath"
	"testing"
)

func TestUserPathsHonorsOverrides(t *testing.T) {
	root := t.TempDir()
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state"))
	paths, err := UserPaths()
	if err != nil {
		t.Fatal(err)
	}
	if paths.ModCache() != filepath.Join(root, "cache", "mod") ||
		paths.UserMod() != filepath.Join(root, "config", "skill.mod") ||
		paths.Projects() != filepath.Join(root, "state", "projects") {
		t.Fatalf("unexpected paths: %#v", paths)
	}
}
