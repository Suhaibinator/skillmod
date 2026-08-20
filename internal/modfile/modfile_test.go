package modfile

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestParseFormatRoundTrip(t *testing.T) {
	input := `// the order and blocks are intentionally non-canonical
module github.com/acme/product
skillmod 1

map (
  github.com/acme/quality-skills "./skills/review" as review
  github.com/acme/quality-skills ./skills/repair as fast-repair
)
repo (
  github.com/acme/quality-skills v2.1.3 from git https://github.com/acme/quality-skills.git
  github.com/acme/ops v0.0.0-20260819123456-0123456789ab from git "ssh://git@github.com/acme/ops.git"
)
disable (
  personal-note
  debug-tools
)
replace (
  github.com/acme/quality-skills => local ../quality-skills
  github.com/acme/ops => local "../ops skills"
)
`
	f, err := Parse("skill.mod", []byte(input))
	if err != nil {
		t.Fatalf("Parse: %v", err)
	}
	if len(f.Repos) != 2 || f.Repos[0].Source == nil || f.Repos[0].Source.URL != "https://github.com/acme/quality-skills.git" {
		t.Fatalf("unexpected repositories: %#v", f.Repos)
	}
	if len(f.Maps) != 2 || f.Maps[0].Alias != "review" {
		t.Fatalf("unexpected mappings: %#v", f.Maps)
	}

	want := `module github.com/acme/product
skillmod 1

repo github.com/acme/ops v0.0.0-20260819123456-0123456789ab from git "ssh://git@github.com/acme/ops.git"
repo github.com/acme/quality-skills v2.1.3 from git "https://github.com/acme/quality-skills.git"

map github.com/acme/quality-skills "./skills/repair" as fast-repair
map github.com/acme/quality-skills "./skills/review" as review

replace github.com/acme/ops => local "../ops skills"
replace github.com/acme/quality-skills => local "../quality-skills"

disable debug-tools
disable personal-note
`
	formatted := Format(f)
	if string(formatted) != want {
		t.Fatalf("Format mismatch:\ngot:\n%s\nwant:\n%s", formatted, want)
	}
	again, err := Parse("skill.mod", formatted)
	if err != nil {
		t.Fatalf("parse formatted output: %v\n%s", err, formatted)
	}
	if got := string(Format(again)); got != want {
		t.Fatalf("format not idempotent:\n%s", got)
	}
}

func TestRepoVersionsDoNotUsePathMajorCoupling(t *testing.T) {
	for _, version := range []string{
		"v2.0.0",
		"v18.4.1-rc.2",
		"v0.0.0-20260819123456-0123456789ab",
	} {
		t.Run(version, func(t *testing.T) {
			text := "module github.com/acme/root\nskillmod 1\nrepo github.com/acme/skills/v1 " + version + " from git \"https://github.com/acme/skills.git\"\n"
			if _, err := Parse("skill.mod", []byte(text)); err != nil {
				t.Fatalf("Parse rejected resolved version %s: %v", version, err)
			}
		})
	}

	for _, version := range []string{"main", "release-2026", "v1.2", "1.2.3", "v1.2.3+metadata"} {
		t.Run("reject_"+version, func(t *testing.T) {
			text := "module github.com/acme/root\nskillmod 1\nrepo github.com/acme/skills " + version + " from git \"https://github.com/acme/skills.git\"\n"
			_, err := Parse("skill.mod", []byte(text))
			if err == nil || !strings.Contains(err.Error(), "invalid canonical semantic version") {
				t.Fatalf("Parse error = %v, want invalid canonical semantic version", err)
			}
		})
	}
}

func TestMapMayReferenceRepoFromAnotherLayer(t *testing.T) {
	overlay, err := ParseOverlay("skill.local.mod", []byte(`map github.com/acme/not-declared-here "./skills/review" as local-review
`))
	if err != nil {
		t.Fatalf("ParseOverlay: %v", err)
	}
	if len(overlay.Maps) != 1 || overlay.Maps[0].Repo != "github.com/acme/not-declared-here" {
		t.Fatalf("unexpected overlay: %#v", overlay)
	}
}

func TestOverlayShape(t *testing.T) {
	overlay, err := ParseOverlay("skill.local.mod", []byte(`repo github.com/acme/personal v1.0.0 from git "https://github.com/acme/personal.git"
map github.com/acme/personal "./debug" as debug
replace github.com/acme/personal => local "../personal"
disable noisy
`))
	if err != nil {
		t.Fatalf("ParseOverlay: %v", err)
	}
	if !overlay.Overlay || len(overlay.Repos) != 1 || len(overlay.Maps) != 1 || len(overlay.Replaces) != 1 || len(overlay.Disables) != 1 {
		t.Fatalf("unexpected overlay: %#v", overlay)
	}

	_, err = ParseOverlay("skill.local.mod", []byte("module github.com/acme/not-allowed\nskillmod 1\n"))
	if err == nil {
		t.Fatal("invalid overlay succeeded")
	}
	for _, want := range []string{"module is not allowed", "skillmod is not allowed"} {
		if !strings.Contains(err.Error(), want) {
			t.Errorf("error missing %q: %v", want, err)
		}
	}
}

func TestOldDirectivesAreUnknown(t *testing.T) {
	for _, directive := range []string{"source", "skill", "require", "depends", "use", "pin", "exclude"} {
		t.Run(directive, func(t *testing.T) {
			text := "module github.com/acme/root\nskillmod 1\n" + directive + " anything\n"
			_, err := Parse("skill.mod", []byte(text))
			if err == nil || !strings.Contains(err.Error(), "unknown directive \""+directive+"\"") {
				t.Fatalf("Parse error = %v, want unknown directive", err)
			}
		})
	}
}

func TestRequiredHeader(t *testing.T) {
	for _, test := range []struct {
		name string
		text string
		want string
	}{
		{"missing module", "skillmod 1\n", "missing module directive"},
		{"missing version", "module github.com/acme/root\n", "missing skillmod 1 directive"},
		{"future version", "module github.com/acme/root\nskillmod 2\n", "unsupported skillmod version \"2\" (want 1)"},
	} {
		t.Run(test.name, func(t *testing.T) {
			_, err := Parse("skill.mod", []byte(test.text))
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestRelativeGitSourceRejectedIndependentOfWorkingDirectory(t *testing.T) {
	manifest := []byte("module github.com/acme/root\nskillmod 1\nrepo github.com/acme/skills v1.0.0 from git \"./repository\"\n")
	for _, name := range []string{"first", "second"} {
		t.Run(name, func(t *testing.T) {
			workingDirectory := filepath.Join(t.TempDir(), name)
			if err := os.MkdirAll(filepath.Join(workingDirectory, "repository"), 0o755); err != nil {
				t.Fatal(err)
			}
			t.Chdir(workingDirectory)
			_, err := Parse("skill.mod", manifest)
			if err == nil || !strings.Contains(err.Error(), "relative Git source") {
				t.Fatalf("Parse relative source from %s: %v", workingDirectory, err)
			}
		})
	}
}

func TestParseDiagnosticsHaveLine(t *testing.T) {
	_, err := Parse("bad.mod", []byte(`module github.com/acme/root
skillmod 1
repo github.com/acme/dep v1.0.0 from registry "https://registry.example.com"
map github.com/acme/dep "unterminated
`))
	if err == nil {
		t.Fatal("Parse succeeded, want diagnostics")
	}
	message := err.Error()
	for _, want := range []string{
		"bad.mod:3:38: unsupported source kind \"registry\" (want git)",
		"bad.mod:4:25: unterminated quoted string",
	} {
		if !strings.Contains(message, want) {
			t.Errorf("diagnostic missing %q:\n%s", want, message)
		}
	}
}

func TestManifestSizeLimit(t *testing.T) {
	_, err := Parse("skill.mod", make([]byte, maxManifestBytes+1))
	if err == nil || !strings.Contains(err.Error(), "manifest exceeds") {
		t.Fatalf("Parse oversized manifest error = %v", err)
	}
}
