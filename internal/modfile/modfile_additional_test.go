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
	manifest := &File{
		Module:   "github.com/acme/root",
		Skillmod: "1",
		Repos: []Repo{
			{Path: "github.com/acme/z", Version: "v1.2.0", Source: &Source{URL: "https://github.com/acme/z.git"}},
			{Path: "github.com/acme/a", Version: "v1.0.0", Source: &Source{URL: "https://github.com/acme/a.git"}},
		},
		Maps: []Map{
			{Repo: "github.com/acme/z", Dir: "./z", Alias: "z-last"},
			{Repo: "github.com/acme/a", Dir: "./a", Alias: "a-first"},
		},
		Replaces: []Replace{{Repo: "github.com/acme/z", LocalPath: "../z"}},
		Disables: []Disable{{Alias: "z-last"}, {Alias: "a-first"}},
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
	original := &File{Repos: []Repo{{
		Path: "github.com/acme/dep", Version: "v1.0.0",
		Source: &Source{URL: "https://github.com/acme/dep.git"},
	}}}
	clone := original.Clone()
	clone.Repos[0].Source.URL = "https://attacker.invalid/dep.git"
	clone.Maps = append(clone.Maps, Map{Alias: "extra"})

	if original.Repos[0].Source.URL != "https://github.com/acme/dep.git" || len(original.Maps) != 0 {
		t.Fatalf("mutating Clone changed original: %#v", original)
	}
}

func TestSourcePathValidationAcrossPlatforms(t *testing.T) {
	tests := []struct {
		name    string
		source  string
		wantErr string
	}{
		{name: "windows absolute", source: `C:\\work\\skills`},
		{name: "unix absolute", source: "/work/skills"},
		{name: "scp remote", source: "git@example.com:acme/skills.git"},
		{name: "ssh URL", source: "ssh://git@example.com/acme/skills.git"},
		{name: "windows drive relative", source: `C:skills`, wantErr: "relative Git source"},
		{name: "unix relative", source: "../skills", wantErr: "relative Git source"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			text := "module github.com/acme/root\nskillmod 1\nrepo github.com/acme/skills v1.0.0 from git " + quote(test.source) + "\n"
			_, err := Parse("skill.mod", []byte(text))
			if test.wantErr == "" && err != nil {
				t.Fatalf("Parse rejected stable source: %v", err)
			}
			if test.wantErr != "" && (err == nil || !strings.Contains(err.Error(), test.wantErr)) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.wantErr)
			}
		})
	}
}

func TestValidationRejectsDuplicateKeys(t *testing.T) {
	_, err := Parse("skill.mod", []byte(`module github.com/acme/root
skillmod 1
repo github.com/acme/skills v1.0.0 from git "https://github.com/acme/skills.git"
repo github.com/acme/skills v1.1.0 from git "https://github.com/acme/skills.git"
map github.com/acme/skills "./one" as shared
map github.com/acme/other "./two" as shared
replace github.com/acme/skills => local "../one"
replace github.com/acme/skills => local "../two"
disable shared
disable shared
`))
	if err == nil {
		t.Fatal("Parse succeeded, want duplicate diagnostics")
	}
	for _, want := range []string{
		"duplicate repository github.com/acme/skills",
		"duplicate map alias \"shared\"",
		"duplicate replacement for github.com/acme/skills",
		"duplicate disable of \"shared\"",
	} {
		if !strings.Contains(err.Error(), want) {
			t.Errorf("error missing %q:\n%v", want, err)
		}
	}
}

func TestMapValidation(t *testing.T) {
	tests := []struct {
		name  string
		dir   string
		alias string
		want  string
	}{
		{name: "root", dir: ".", alias: "root"},
		{name: "nested", dir: "./skills/review", alias: "code-review"},
		{name: "escape unix", dir: "../review", alias: "review", want: "directory must be a relative path"},
		{name: "escape windows", dir: `..\\review`, alias: "review", want: "directory must be a relative path"},
		{name: "absolute unix", dir: "/skills/review", alias: "review", want: "directory must be a relative path"},
		{name: "absolute windows", dir: `C:\\skills\\review`, alias: "review", want: "directory must be a relative path"},
		{name: "empty", dir: "", alias: "review", want: "directory must be a relative path"},
		{name: "uppercase alias", dir: "./review", alias: "CodeReview", want: "invalid map alias"},
		{name: "underscore alias", dir: "./review", alias: "code_review", want: "invalid map alias"},
		{name: "double hyphen", dir: "./review", alias: "code--review", want: "invalid map alias"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			text := "module github.com/acme/root\nskillmod 1\nmap github.com/acme/skills " + quote(test.dir) + " as " + test.alias + "\n"
			_, err := Parse("skill.mod", []byte(text))
			if test.want == "" && err != nil {
				t.Fatalf("Parse: %v", err)
			}
			if test.want != "" && (err == nil || !strings.Contains(err.Error(), test.want)) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestLogicalPathValidation(t *testing.T) {
	for _, test := range []struct {
		name string
		text string
		want string
	}{
		{name: "module", text: "module ../root\nskillmod 1\n", want: "invalid module path"},
		{name: "repo", text: "module github.com/acme/root\nskillmod 1\nrepo ../skills v1.0.0 from git \"https://github.com/acme/skills.git\"\n", want: "invalid repository path"},
		{name: "map repo", text: "module github.com/acme/root\nskillmod 1\nmap ../skills . as review\n", want: "invalid repository path"},
		{name: "replace repo", text: "module github.com/acme/root\nskillmod 1\nreplace ../skills => local ../skills\n", want: "invalid repository path"},
	} {
		t.Run(test.name, func(t *testing.T) {
			_, err := Parse("skill.mod", []byte(test.text))
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestReplaceIsLocalOnly(t *testing.T) {
	for _, line := range []string{
		"replace github.com/acme/skills => github.com/acme/fork",
		"replace github.com/acme/skills => ../skills",
		"replace github.com/acme/skills v1.0.0 => local ../skills",
	} {
		_, err := Parse("skill.mod", []byte("module github.com/acme/root\nskillmod 1\n"+line+"\n"))
		if err == nil || !strings.Contains(err.Error(), "replace expects") {
			t.Errorf("Parse(%q) error = %v, want local-only shape error", line, err)
		}
	}
}

func TestAliasCannotBeMappedAndDisabledInOneLayer(t *testing.T) {
	_, err := Parse("skill.mod", []byte(`module github.com/acme/root
skillmod 1
map github.com/acme/skills "skills/review" as review
disable review
`))
	if err == nil || !strings.Contains(err.Error(), "cannot be both mapped and disabled") {
		t.Fatalf("Parse error = %v", err)
	}
}

func TestWritePreservesModeAndCanonicalizes(t *testing.T) {
	directory := t.TempDir()
	path := filepath.Join(directory, "skill.mod")
	if err := os.WriteFile(path, []byte("old\n"), 0o640); err != nil {
		t.Fatal(err)
	}
	manifest, err := Parse("source.mod", []byte(`module github.com/acme/root
skillmod 1
map github.com/acme/z "./z" as z-last
map github.com/acme/a "./a" as a-first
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
	if strings.Index(string(data), " as a-first") > strings.Index(string(data), " as z-last") {
		t.Fatalf("Write did not use canonical ordering:\n%s", data)
	}
}
