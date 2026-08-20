package modfile

import (
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
)

func TestReadEnforcesManifestSizeLimit(t *testing.T) {
	path := filepath.Join(t.TempDir(), "skill.mod")
	data := make([]byte, maxManifestBytes+1)
	if err := os.WriteFile(path, data, 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := Read(path); err == nil || !strings.Contains(err.Error(), "manifest exceeds") {
		t.Fatalf("Read oversized manifest error = %v", err)
	}
}

func TestFormatIsDeterministicAndDoesNotMutateManifest(t *testing.T) {
	sourceA := &Source{Kind: SourceGit, URL: "https://example.com/z.git", Subdir: "./module"}
	sourceB := &Source{Kind: SourceRegistry, URL: "https://registry.example.com"}
	manifest := &File{
		Module:   "example.com/acme/root",
		Skillmod: "1",
		Skills: []Skill{
			{Name: "z-last", Dir: "./z"},
			{Name: "a-first", Dir: "./a"},
		},
		Requires: []Require{
			{Path: "example.com/z", Version: "v1.2.0", Source: sourceA},
			{Path: "example.com/a", Version: "v1.0.0", Source: sourceB},
		},
		Replaces: []Replace{
			{OldPath: "example.com/z", NewPath: "example.com/fork/z", NewVersion: "v1.3.0", Source: sourceA},
		},
	}
	before := manifest.Clone()

	first := Format(manifest)
	second := Format(manifest)
	if string(first) != string(second) {
		t.Fatalf("Format changed between calls:\nfirst:\n%s\nsecond:\n%s", first, second)
	}
	if !reflect.DeepEqual(manifest, before) {
		t.Fatalf("Format mutated its input:\nbefore: %#v\nafter:  %#v", before, manifest)
	}
}

func TestCloneOwnsNestedSourceValues(t *testing.T) {
	original := &File{
		Source: &Source{Kind: SourceGit, URL: "https://example.com/root.git"},
		Requires: []Require{{
			Path: "example.com/dep", Version: "v1.0.0",
			Source: &Source{Kind: SourceRegistry, URL: "https://registry.example.com"},
		}},
		Replaces: []Replace{{
			OldPath: "example.com/dep", NewPath: "example.com/fork", NewVersion: "v1.1.0",
			Source: &Source{Kind: SourceGit, URL: "https://example.com/fork.git"},
		}},
	}
	clone := original.Clone()
	clone.Source.URL = "https://attacker.invalid/root.git"
	clone.Requires[0].Source.URL = "https://attacker.invalid/dep"
	clone.Replaces[0].Source.URL = "https://attacker.invalid/fork.git"

	if original.Source.URL != "https://example.com/root.git" ||
		original.Requires[0].Source.URL != "https://registry.example.com" ||
		original.Replaces[0].Source.URL != "https://example.com/fork.git" {
		t.Fatalf("mutating Clone changed original nested sources: %#v", original)
	}
}

func TestSourcePathValidationAcrossPlatforms(t *testing.T) {
	tests := []struct {
		name    string
		source  string
		subdir  string
		wantErr string
	}{
		{name: "windows absolute", source: `C:\\work\\skills`, subdir: `modules\\one`},
		{name: "scp remote", source: "git@example.com:acme/skills.git", subdir: "modules/one"},
		{name: "windows drive relative", source: `C:skills`, wantErr: "relative Git source"},
		{name: "escaping subdir unix", source: "https://example.com/acme.git", subdir: "../outside", wantErr: "subdir must stay"},
		{name: "escaping subdir windows", source: "https://example.com/acme.git", subdir: `..\\outside`, wantErr: "subdir must stay"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			text := "module example.com/acme/root\nskillmod 1\nsource git " + quote(test.source)
			if test.subdir != "" {
				text += " subdir " + quote(test.subdir)
			}
			_, err := Parse("skill.mod", []byte(text+"\n"))
			if test.wantErr == "" && err != nil {
				t.Fatalf("Parse rejected stable source: %v", err)
			}
			if test.wantErr != "" && (err == nil || !strings.Contains(err.Error(), test.wantErr)) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.wantErr)
			}
		})
	}
}

func TestWritePreservesModeAndCanonicalizes(t *testing.T) {
	directory := t.TempDir()
	path := filepath.Join(directory, "skill.mod")
	if err := os.WriteFile(path, []byte("old\n"), 0o640); err != nil {
		t.Fatal(err)
	}
	manifest, err := Parse("source.mod", []byte(`module example.com/acme/root
skillmod 1
skill z "./z"
skill a "./a"
`))
	if err != nil {
		t.Fatal(err)
	}
	if err := Write(path, manifest); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if got := info.Mode().Perm(); runtime.GOOS != "windows" && got != 0o640 {
		t.Fatalf("mode after Write = %o, want 640", got)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Index(string(data), "skill a") > strings.Index(string(data), "skill z") {
		t.Fatalf("Write did not use canonical ordering:\n%s", data)
	}
}
