package resolve

import (
	"context"
	"fmt"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

type fakeLoader struct {
	files    map[string]*modfile.File
	versions map[string][]string
	requests []LoadRequest
}

func (l *fakeLoader) Versions(_ context.Context, request LoadRequest) ([]string, error) {
	versions, ok := l.versions[request.Path]
	if !ok {
		return nil, fmt.Errorf("no versions for %s", request.Path)
	}
	return append([]string(nil), versions...), nil
}

func (l *fakeLoader) Load(_ context.Context, request LoadRequest) (*modfile.File, error) {
	l.requests = append(l.requests, request)
	key := request.Path + "@" + request.Version
	if request.Local() {
		key = "local:" + request.LocalPath
	}
	file, ok := l.files[key]
	if !ok {
		return nil, fmt.Errorf("no fixture %s", key)
	}
	return file.Clone(), nil
}

func TestMVSAndSelectedSkillTraversal(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from registry "https://registry.example.com"
use skills.example.com/acme/a/review
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
skill review "./review"
require skills.example.com/acme/b v1.2.0 from registry "https://registry.example.com"
depends review skills.example.com/acme/b/helper
`),
		"skills.example.com/acme/b@v1.0.0": dependencyB(t, "v1.0.0"),
		"skills.example.com/acme/b@v1.2.0": dependencyB(t, "v1.2.0"),
	}}

	result, err := Resolve(context.Background(), root, loader)
	if err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if got := buildVersions(result); got != "skills.example.com/acme/root@,skills.example.com/acme/a@v1.0.0,skills.example.com/acme/b@v1.2.0" {
		t.Fatalf("build list = %s", got)
	}
	if got := selectedNames(result); got != "helper,review" {
		t.Fatalf("selected skills = %s", got)
	}
	if got := strings.Join(result.Skills[1].Dependencies, ","); got != "skills.example.com/acme/b/helper" {
		t.Fatalf("review dependencies = %q", got)
	}
	why := strings.Join(result.Why["skills.example.com/acme/b"], " -> ")
	if !strings.Contains(why, "skills.example.com/acme/a@v1.0.0") || !strings.HasSuffix(why, "skills.example.com/acme/b@v1.2.0") {
		t.Fatalf("why(b) = %s", why)
	}
}

func TestPinConflict(t *testing.T) {
	root, loader := graphWithTransitiveMinimum(t)
	overlay := mustOverlay(t, "/work/skill.local.mod", `pin skills.example.com/acme/b v1.1.0
`)
	_, err := Resolve(context.Background(), root, loader, overlay)
	if err == nil || !strings.Contains(err.Error(), "pin skills.example.com/acme/b v1.1.0 is lower than required minimum v1.2.0") {
		t.Fatalf("Resolve error = %v", err)
	}
}

func TestExcludedVersionSelectsNextAvailable(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/b v1.2.0 from registry "https://registry.example.com"
use skills.example.com/acme/b/helper
exclude skills.example.com/acme/b v1.2.0
`)
	loader := &fakeLoader{
		versions: map[string][]string{"skills.example.com/acme/b": {"v1.3.0", "v1.2.0", "v1.1.0"}},
		files: map[string]*modfile.File{
			"skills.example.com/acme/b@v1.3.0": dependencyB(t, "v1.3.0"),
		},
	}
	result, err := Resolve(context.Background(), root, loader)
	if err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if got := result.BuildList[1].Version; got != "v1.3.0" {
		t.Fatalf("selected version = %s, want v1.3.0", got)
	}
}

func TestExplicitSourceConsistency(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from git "https://github.com/acme/b.git"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from git "https://git.example.com/mirror/b.git"
`),
		"skills.example.com/acme/b@v1.0.0": mustFile(t, "b/skill.mod", `module skills.example.com/acme/b
skillmod 1
source git "https://github.com/acme/b.git"
`),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "conflicting sources") {
		t.Fatalf("Resolve error = %v, want source conflict", err)
	}
}

func TestExactReplacementDoesNotMaskOtherSourceConflict(t *testing.T) {
	root := mustFile(t, "/work/project/skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from git "https://github.com/acme/b.git"
require skills.example.com/acme/c v1.0.0 from git "https://github.com/acme/c.git"
replace skills.example.com/acme/x v1.0.0 => local "../x-dev"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
require skills.example.com/acme/x v1.0.0 from git "https://git.example.com/replaced-x.git"
`),
		"skills.example.com/acme/b@v1.0.0": mustFile(t, "b/skill.mod", `module skills.example.com/acme/b
skillmod 1
source git "https://github.com/acme/b.git"
require skills.example.com/acme/x v1.1.0 from git "https://github.com/acme/x.git"
`),
		"skills.example.com/acme/c@v1.0.0": mustFile(t, "c/skill.mod", `module skills.example.com/acme/c
skillmod 1
source git "https://github.com/acme/c.git"
require skills.example.com/acme/x v1.2.0 from git "https://attacker.example/x.git"
`),
		"local:/work/x-dev": mustFile(t, "/work/x-dev/skill.mod", `module skills.example.com/acme/x
skillmod 1
`),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "conflicting sources") {
		t.Fatalf("Resolve error = %v, want unreplaced source conflict", err)
	}
}

func TestLocalReplacement(t *testing.T) {
	root := mustFile(t, "/work/project/skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://github.com/acme/tool.git"
use skills.example.com/acme/tool/tool
`)
	overlay := mustOverlay(t, "/work/project/skill.local.mod", `replace skills.example.com/acme/tool => local "../tool-dev"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"local:/work/tool-dev": mustFile(t, "/work/tool-dev/skill.mod", `module skills.example.com/acme/tool
skillmod 1
skill tool "./skill"
`),
	}}
	result, err := Resolve(context.Background(), root, loader, overlay)
	if err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	if got := result.BuildList[1].LocalPath; got != "/work/tool-dev" {
		t.Fatalf("local path = %q", got)
	}
	if result.BuildList[1].Source != nil {
		t.Fatalf("local build entry source = %#v, want nil", result.BuildList[1].Source)
	}
	if got := result.Skills[0].LocalPath; got != "/work/tool-dev" {
		t.Fatalf("selected skill local path = %q", got)
	}
}

func TestModuleReplacementUsesEffectiveIdentityAndSource(t *testing.T) {
	root := mustFile(t, "/work/project/skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/tool v1.0.0 from git "https://github.com/acme/tool.git"
use skills.example.com/acme/tool/tool
replace skills.example.com/acme/tool v1.0.0 => skills.example.com/forks/tool v1.4.0 from registry "https://registry.example.com"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/forks/tool@v1.4.0": mustFile(t, "fork/skill.mod", `module skills.example.com/forks/tool
skillmod 1
source registry "https://registry.example.com"
skill tool "./tool"
`),
	}}
	result, err := Resolve(context.Background(), root, loader)
	if err != nil {
		t.Fatalf("Resolve: %v", err)
	}
	module := result.BuildList[1]
	if module.Path != "skills.example.com/acme/tool" || module.Version != "v1.0.0" {
		t.Fatalf("original identity = %s@%s", module.Path, module.Version)
	}
	if module.EffectivePath != "skills.example.com/forks/tool" || module.EffectiveVersion != "v1.4.0" {
		t.Fatalf("effective identity = %s@%s", module.EffectivePath, module.EffectiveVersion)
	}
	if module.Source == nil || module.Source.Kind != modfile.SourceRegistry {
		t.Fatalf("effective source = %#v", module.Source)
	}
	if result.Skills[0].Selector != "skills.example.com/acme/tool/tool" {
		t.Fatalf("selector lost original module identity: %s", result.Skills[0].Selector)
	}
}

func TestDisabledTransitiveSkillFailsWithPath(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
use skills.example.com/acme/a/one
disable skills.example.com/acme/a/two
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
skill one "./one"
skill two "./two"
depends one two
`),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "disabled but required") || !strings.Contains(err.Error(), "one -> skills.example.com/acme/a/two") {
		t.Fatalf("Resolve error = %v", err)
	}
}

func TestSkillCycle(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
use skills.example.com/acme/a/one
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
skill one "./one"
skill two "./two"
depends one two
depends two one
`),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "skill dependency cycle") {
		t.Fatalf("Resolve error = %v", err)
	}
}

func TestDuplicateEffectiveSkillName(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from git "https://github.com/acme/b.git"
use skills.example.com/acme/a/shared
use skills.example.com/acme/b/shared
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": singleSkillModule(t, "skills.example.com/acme/a", "https://github.com/acme/a.git", "shared"),
		"skills.example.com/acme/b@v1.0.0": singleSkillModule(t, "skills.example.com/acme/b", "https://github.com/acme/b.git", "shared"),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "effective skill name \"shared\"") {
		t.Fatalf("Resolve error = %v", err)
	}
}

func TestModuleCycle(t *testing.T) {
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.0.0 from git "https://github.com/acme/b.git"
`),
		"skills.example.com/acme/b@v1.0.0": mustFile(t, "b/skill.mod", `module skills.example.com/acme/b
skillmod 1
source git "https://github.com/acme/b.git"
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
`),
	}}
	_, err := Resolve(context.Background(), root, loader)
	if err == nil || !strings.Contains(err.Error(), "module dependency cycle") {
		t.Fatalf("Resolve error = %v", err)
	}
}

func graphWithTransitiveMinimum(t *testing.T) (*modfile.File, *fakeLoader) {
	t.Helper()
	root := mustFile(t, "skill.mod", `module skills.example.com/acme/root
skillmod 1
require skills.example.com/acme/a v1.0.0 from git "https://github.com/acme/a.git"
`)
	loader := &fakeLoader{files: map[string]*modfile.File{
		"skills.example.com/acme/a@v1.0.0": mustFile(t, "a/skill.mod", `module skills.example.com/acme/a
skillmod 1
source git "https://github.com/acme/a.git"
require skills.example.com/acme/b v1.2.0 from registry "https://registry.example.com"
`),
		"skills.example.com/acme/b@v1.1.0": dependencyB(t, "v1.1.0"),
	}}
	return root, loader
}

func dependencyB(t *testing.T, version string) *modfile.File {
	t.Helper()
	return mustFile(t, "b/"+version+"/skill.mod", `module skills.example.com/acme/b
skillmod 1
source registry "https://registry.example.com"
skill helper "./helper"
`)
}

func singleSkillModule(t *testing.T, modulePath, sourceURL, skill string) *modfile.File {
	t.Helper()
	return mustFile(t, modulePath+"/skill.mod", fmt.Sprintf(`module %s
skillmod 1
source git %q
skill %s "./%s"
`, modulePath, sourceURL, skill, skill))
}

func mustFile(t *testing.T, path, text string) *modfile.File {
	t.Helper()
	file, err := modfile.Parse(path, []byte(text))
	if err != nil {
		t.Fatalf("parse %s: %v", path, err)
	}
	return file
}

func mustOverlay(t *testing.T, path, text string) *modfile.File {
	t.Helper()
	file, err := modfile.ParseOverlay(path, []byte(text))
	if err != nil {
		t.Fatalf("parse overlay %s: %v", path, err)
	}
	return file
}

func buildVersions(result *Result) string {
	parts := make([]string, 0, len(result.BuildList))
	for _, item := range result.BuildList {
		parts = append(parts, item.Path+"@"+item.Version)
	}
	return strings.Join(parts, ",")
}

func selectedNames(result *Result) string {
	parts := make([]string, 0, len(result.Skills))
	for _, item := range result.Skills {
		parts = append(parts, item.Name)
	}
	return strings.Join(parts, ",")
}
