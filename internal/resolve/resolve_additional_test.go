package resolve

import (
	"context"
	"reflect"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

func TestResolutionIsDeterministicAcrossRequirementOrder(t *testing.T) {
	rootText := func(first, second string) string {
		return `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/` + first + ` v1.0.0 from git "https://example.com/` + first + `.git"
require skills.example.com/acme/` + second + ` v1.0.0 from git "https://example.com/` + second + `.git"
use skills.example.com/acme/c/review
`
	}
	files := map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://example.com/a.git"
require skills.example.com/acme/c v1.2.0 from registry "https://registry.example.com"
`),
		"skills.example.com/acme/b@v1.0.0": mustFile(t, "b/skill.mod", `module skills.example.com/acme/b
skillmod 1
source git "https://example.com/b.git"
require skills.example.com/acme/c v1.2.0 from registry "https://registry.example.com"
`),
		"skills.example.com/acme/c@v1.2.0": mustFile(t, "c/skill.mod", `module skills.example.com/acme/c
skillmod 1
source registry "https://registry.example.com"
skill review "./review"
`),
	}
	resolveOne := func(text string) *Result {
		loader := &fakeLoader{files: files}
		result, err := Resolve(context.Background(), mustFile(t, "skill.mod", text), loader)
		if err != nil {
			t.Fatal(err)
		}
		return result
	}
	first := resolveOne(rootText("a", "b"))
	second := resolveOne(rootText("b", "a"))

	if buildVersions(first) != buildVersions(second) {
		t.Fatalf("build list depends on requirement order: %s != %s", buildVersions(first), buildVersions(second))
	}
	if !reflect.DeepEqual(first.Skills, second.Skills) {
		t.Fatalf("selected skills depend on requirement order:\n%#v\n%#v", first.Skills, second.Skills)
	}
	wantWhy := []string{
		"skills.example.com/acme/root",
		"skills.example.com/acme/a@v1.0.0",
		"skills.example.com/acme/c@v1.2.0",
	}
	if !reflect.DeepEqual(first.Why["skills.example.com/acme/c"], wantWhy) ||
		!reflect.DeepEqual(second.Why["skills.example.com/acme/c"], wantWhy) {
		t.Fatalf("deterministic shortest why path not selected: first=%v second=%v", first.Why["skills.example.com/acme/c"], second.Why["skills.example.com/acme/c"])
	}
}

func TestReplacementPrecedenceByLayerThenSpecificity(t *testing.T) {
	const original = "skills.example.com/acme/tool"
	root := mustFile(t, "/work/skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://example.com/tool.git"
replace skills.example.com/acme/tool => skills.example.com/forks/broad v1.0.0 from git "https://example.com/broad.git"
replace skills.example.com/acme/tool v1.0.0 => skills.example.com/forks/exact v1.0.0 from git "https://example.com/exact.git"
`)

	t.Run("exact beats broad in same layer", func(t *testing.T) {
		loader := &fakeLoader{files: map[string]*modfile.File{
			"skills.example.com/forks/exact@v1.0.0": mustFile(t, "exact/skill.mod", `module skills.example.com/forks/exact
skillmod 1
source git "https://example.com/exact.git"
`),
		}}
		result, err := Resolve(context.Background(), root, loader)
		if err != nil {
			t.Fatal(err)
		}
		module := moduleByPath(t, result, original)
		if module.EffectivePath != "skills.example.com/forks/exact" {
			t.Fatalf("effective path = %s, want exact replacement", module.EffectivePath)
		}
	})

	t.Run("later overlay beats root exact", func(t *testing.T) {
		overlay := mustOverlay(t, "/work/skill.local.mod", `replace skills.example.com/acme/tool => skills.example.com/forks/overlay v1.1.0 from registry "https://registry.example.com"
`)
		loader := &fakeLoader{files: map[string]*modfile.File{
			"skills.example.com/forks/overlay@v1.1.0": mustFile(t, "overlay/skill.mod", `module skills.example.com/forks/overlay
skillmod 1
source registry "https://registry.example.com"
`),
		}}
		result, err := Resolve(context.Background(), root, loader, overlay)
		if err != nil {
			t.Fatal(err)
		}
		module := moduleByPath(t, result, original)
		if module.EffectivePath != "skills.example.com/forks/overlay" || module.EffectiveVersion != "v1.1.0" {
			t.Fatalf("effective replacement = %s@%s, want overlay", module.EffectivePath, module.EffectiveVersion)
		}
	})
}

func TestExcludedVersionRejectsMalformedLoaderVersion(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://example.com/tool.git"
exclude skills.example.com/acme/tool v1.0.0
`)
	loader := &fakeLoader{
		versions: map[string][]string{"skills.example.com/acme/tool": {"v1.2", "v1.1.0"}},
		files: map[string]*modfile.File{
			"skills.example.com/acme/tool@v1.1.0": mustFile(t, "tool/skill.mod", `module skills.example.com/acme/tool
skillmod 1
source git "https://example.com/tool.git"
`),
		},
	}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "invalid canonical semantic version") {
		t.Fatalf("Resolve malformed loader version error = %v", err)
	}
}

func TestDisabledDirectUseIsOmitted(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://example.com/tool.git"
use skills.example.com/acme/tool/review
disable skills.example.com/acme/tool/review
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/tool@v1.0.0": mustFile(t, "tool/skill.mod", `module skills.example.com/acme/tool
skillmod 1
source git "https://example.com/tool.git"
skill review "./review"
`),
	}}
	result, err := Resolve(context.Background(), root, loader)
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Skills) != 0 {
		t.Fatalf("disabled direct use selected skills: %#v", result.Skills)
	}
}

func TestSkillSelectorUsesLongestModulePrefix(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tools v1.0.0 from git "https://example.com/tools.git"
require skills.example.com/acme/tools/extra v1.0.0 from git "https://example.com/extra.git"
use skills.example.com/acme/tools/extra/review
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/tools@v1.0.0": mustFile(t, "tools/skill.mod", `module skills.example.com/acme/tools
skillmod 1
source git "https://example.com/tools.git"
skill extra "./extra"
`),
		"skills.example.com/acme/tools/extra@v1.0.0": mustFile(t, "extra/skill.mod", `module skills.example.com/acme/tools/extra
skillmod 1
source git "https://example.com/extra.git"
skill review "./review"
`),
	}}
	result, err := Resolve(context.Background(), root, loader)
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Skills) != 1 || result.Skills[0].ModulePath != "skills.example.com/acme/tools/extra" {
		t.Fatalf("selector resolved against wrong module: %#v", result.Skills)
	}
}

func TestResolveHonorsAlreadyCanceledContextBeforeLoading(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://example.com/tool.git"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{}}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	_, err := Resolve(ctx, root, loader)
	if err != context.Canceled {
		t.Fatalf("Resolve canceled context error = %v, want context.Canceled", err)
	}
	if len(loader.requests) != 0 {
		t.Fatalf("loader called after cancellation: %#v", loader.requests)
	}
}

func moduleByPath(t *testing.T, result *Result, path string) Module {
	t.Helper()
	for _, module := range result.BuildList {
		if module.Path == path {
			return module
		}
	}
	t.Fatalf("module %s not found in %#v", path, result.BuildList)
	return Module{}
}
