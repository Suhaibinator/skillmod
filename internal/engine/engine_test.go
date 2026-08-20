package engine

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

func TestMergeUsesRepositoryAndLocalPrecedence(t *testing.T) {
	user := &modfile.File{
		Overlay: true,
		Repos:   []modfile.Repo{{Path: "github.com/acme/tools", Version: "v1.0.0"}},
		Maps: []modfile.Map{
			{Repo: "github.com/acme/tools", Dir: "user", Alias: "review"},
			{Repo: "github.com/acme/tools", Dir: "notes", Alias: "notes"},
		},
	}
	repo := &modfile.File{
		Module: "github.com/acme/app", Skillmod: "1",
		Repos:    []modfile.Repo{{Path: "github.com/acme/tools", Version: "v1.2.0"}},
		Maps:     []modfile.Map{{Repo: "github.com/acme/tools", Dir: "team", Alias: "review"}},
		Disables: []modfile.Disable{{Alias: "notes"}},
	}
	base := MergeUserDefaults(repo, user)
	if len(base.Repos) != 1 || base.Repos[0].Version != "v1.2.0" {
		t.Fatalf("repository precedence = %#v", base.Repos)
	}
	if len(base.Maps) != 1 || base.Maps[0].Dir != "team" || base.Maps[0].Alias != "review" {
		t.Fatalf("mapping precedence = %#v", base.Maps)
	}
	local := &modfile.File{Overlay: true, Maps: []modfile.Map{{Repo: "github.com/acme/tools", Dir: "local", Alias: "review"}}}
	effective := Merge(base, local)
	if len(effective.Maps) != 1 || effective.Maps[0].Dir != "local" {
		t.Fatalf("local precedence = %#v", effective.Maps)
	}
}

func TestLoadLayersRepoOnlyIgnoresMalformedUserFile(t *testing.T) {
	root := t.TempDir()
	paths := config.Paths{Cache: filepath.Join(root, "cache"), Config: filepath.Join(root, "config"), State: filepath.Join(root, "state")}
	writeTestFile(t, filepath.Join(root, "skill.mod"), "module github.com/acme/app\nskillmod 1\n")
	writeTestFile(t, paths.UserMod(), "not valid\n")
	if _, err := LoadLayersWithOptions(root, paths, LoadLayerOptions{RepoOnly: true}); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadLayers(root, paths); err == nil {
		t.Fatal("LoadLayers accepted malformed user defaults")
	}
}

func TestCheckEntrySums(t *testing.T) {
	entry := modcache.Entry{ModulePath: "github.com/acme/tools", Version: "v1.0.0", Hash: "h1:tree"}
	file := sumfile.New()
	if err := checkEntrySums(entry, []*sumfile.File{file}, true); err == nil {
		t.Fatal("frozen check accepted missing sum")
	}
	if err := file.Add(sumfile.Entry{Module: entry.ModulePath, Version: entry.Version, Hash: entry.Hash}); err != nil {
		t.Fatal(err)
	}
	if err := checkEntrySums(entry, []*sumfile.File{file}, true); err != nil {
		t.Fatal(err)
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
