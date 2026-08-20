package modfile

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRelativeGitSourceRejectedIndependentOfWorkingDirectory(t *testing.T) {
	manifest := []byte("module example.com/acme/skills\nskillmod 1\nsource git \"./repository\"\n")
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

func TestParseFormatRoundTrip(t *testing.T) {
	input := `// the order and blocks are intentionally non-canonical
module skills.example.com/acme/quality
skillmod 1
source git https://github.com/acme/quality.git subdir ./bundle

skill (
  repair ./skills/repair
  review "./skills/review"
)
require (
  skills.example.com/acme/ops v1.2.0 from registry https://registry.example.com
  skills.example.com/acme/git/v2 v2.1.3 from git https://github.com/acme/git.git subdir modules/v2
)
depends review skills.example.com/acme/git/v2/check
use skills.example.com/acme/ops/deploy
pin skills.example.com/acme/ops v1.2.1
exclude skills.example.com/acme/ops v1.2.2
replace skills.example.com/acme/git/v2 v2.1.3 => local ../git
replace skills.example.com/acme/ops => skills.example.com/forks/ops v1.3.0 from git https://github.com/acme/ops-fork.git
disable skills.example.com/acme/ops/legacy
`
	f, err := Parse("skill.mod", []byte(input))
	if err != nil {
		t.Fatalf("Parse: %v", err)
	}
	formatted := Format(f)
	for _, fragment := range []string{
		"skill repair \"./skills/repair\"",
		"require skills.example.com/acme/git/v2 v2.1.3 from git \"https://github.com/acme/git.git\" subdir \"modules/v2\"",
		"replace skills.example.com/acme/git/v2 v2.1.3 => local \"../git\"",
	} {
		if !strings.Contains(string(formatted), fragment) {
			t.Errorf("formatted manifest missing %q:\n%s", fragment, formatted)
		}
	}
	again, err := Parse("skill.mod", formatted)
	if err != nil {
		t.Fatalf("parse formatted output: %v\n%s", err, formatted)
	}
	if got := string(Format(again)); got != string(formatted) {
		t.Fatalf("format not idempotent:\nfirst:\n%s\nsecond:\n%s", formatted, got)
	}
}

func TestParseDiagnosticsHaveLine(t *testing.T) {
	_, err := Parse("bad.mod", []byte(`module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/dep v1.0.0
skill "unterminated
`))
	if err == nil {
		t.Fatal("Parse succeeded, want diagnostics")
	}
	message := err.Error()
	for _, want := range []string{
		"bad.mod:3:1: require skills.example.com/acme/dep must declare an explicit source",
		"bad.mod:4:7: unterminated quoted string",
	} {
		if !strings.Contains(message, want) {
			t.Errorf("diagnostic missing %q:\n%s", want, message)
		}
	}
}

func TestSkillmodVersionContract(t *testing.T) {
	for _, test := range []struct {
		name string
		text string
		want string
	}{
		{"missing", "module skills.example.com/acme/root\n", "missing skillmod 1 directive"},
		{"future", "module skills.example.com/acme/root\nskillmod 2\n", "unsupported skillmod version \"2\" (want 1)"},
	} {
		t.Run(test.name, func(t *testing.T) {
			_, err := Parse("skill.mod", []byte(test.text))
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestOverlayShape(t *testing.T) {
	overlay, err := ParseOverlay("skill.local.mod", []byte(`require skills.example.com/acme/personal v1.0.0 from git "https://github.com/acme/personal.git"
use skills.example.com/acme/personal/debug
pin skills.example.com/acme/personal v1.0.1
exclude skills.example.com/acme/personal v1.0.2
replace skills.example.com/acme/personal => local "../personal"
disable skills.example.com/acme/team/noisy
`))
	if err != nil {
		t.Fatalf("ParseOverlay: %v", err)
	}
	if !overlay.Overlay || len(overlay.Requires) != 1 || len(overlay.Replaces) != 1 {
		t.Fatalf("unexpected overlay: %#v", overlay)
	}

	_, err = ParseOverlay("skill.local.mod", []byte(`module skills.example.com/acme/not-allowed
skillmod 1
skill bad ./bad
depends bad skills.example.com/acme/other/skill
`))
	if err == nil {
		t.Fatal("invalid overlay succeeded")
	}
	for _, want := range []string{"module is not allowed", "skillmod is not allowed", "skill exports are not allowed", "depends is not allowed"} {
		if !strings.Contains(err.Error(), want) {
			t.Errorf("error missing %q: %v", want, err)
		}
	}
}

func TestMajorVersionSuffix(t *testing.T) {
	_, err := Parse("skill.mod", []byte(`module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/dep v2.0.0 from git "https://github.com/acme/dep.git"
`))
	if err == nil || !strings.Contains(err.Error(), "should be v0 or v1") {
		t.Fatalf("Parse error = %v, want major suffix diagnostic", err)
	}
}

func TestManifestSizeLimit(t *testing.T) {
	_, err := Parse("skill.mod", make([]byte, maxManifestBytes+1))
	if err == nil || !strings.Contains(err.Error(), "manifest exceeds") {
		t.Fatalf("Parse oversized manifest error = %v", err)
	}
}
