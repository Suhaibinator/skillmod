package resolve

import (
	"fmt"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

type skillIndex struct {
	modules    map[string]*Module
	moduleList []string
	exports    map[string]map[string]modfile.Skill
}

type skillRef struct {
	module *Module
	skill  modfile.Skill
}

func (r skillRef) selector() string { return r.module.Path + "/" + r.skill.Name }

func (s *resolverState) selectSkills(buildList []Module) ([]SelectedSkill, error) {
	index := newSkillIndex(buildList)
	visitState := make(map[string]uint8)
	selected := make(map[string]SelectedSkill)
	names := make(map[string]string)

	var visit func(skillRef, []string, string, bool) error
	visit = func(ref skillRef, why []string, rawTarget string, rootUse bool) error {
		selector := ref.selector()
		if s.skillDisabled(rawTarget, selector) {
			if rootUse {
				return nil
			}
			return &ResolutionError{Message: fmt.Sprintf("skill %s is disabled but required by another selected skill", selector), Path: why}
		}
		switch visitState[selector] {
		case 1:
			return &ResolutionError{Message: "skill dependency cycle", Path: cycleFrom(why, selector)}
		case 2:
			if prior := s.why[selector]; len(prior) == 0 || len(why) < len(prior) {
				s.why[selector] = append([]string(nil), why...)
				item := selected[selector]
				item.Why = append([]string(nil), why...)
				selected[selector] = item
			}
			return nil
		}
		if prior, exists := names[ref.skill.Name]; exists && prior != selector {
			return &ResolutionError{
				Message: fmt.Sprintf("effective skill name %q is exported by both %s and %s", ref.skill.Name, prior, selector),
				Path:    why,
			}
		}
		names[ref.skill.Name] = selector
		visitState[selector] = 1

		dependencies := dependenciesFor(ref.module.File, ref.skill.Name)
		resolvedDependencies := make([]string, 0, len(dependencies))
		for _, dependency := range dependencies {
			next, err := index.resolve(dependency.Target, ref.module.Path)
			if err != nil {
				return &ResolutionError{Message: fmt.Sprintf("cannot resolve dependency %s of %s", dependency.Target, selector), Path: why, Cause: err}
			}
			nextSelector := next.selector()
			resolvedDependencies = append(resolvedDependencies, nextSelector)
			if err := visit(next, appendCopy(why, nextSelector), dependency.Target, false); err != nil {
				return err
			}
		}

		item := SelectedSkill{
			Selector: selector, Name: ref.skill.Name, Dir: ref.skill.Dir,
			ModulePath: ref.module.Path, ModuleVersion: ref.module.Version,
			Source: cloneSource(ref.module.Source), EffectivePath: ref.module.EffectivePath,
			LocalPath: ref.module.LocalPath, Root: ref.module.Root,
			Dependencies: resolvedDependencies, Why: append([]string(nil), why...),
		}
		selected[selector] = item
		s.why[selector] = append([]string(nil), why...)
		visitState[selector] = 2
		return nil
	}

	uses := append([]modfile.Use(nil), s.uses...)
	sort.SliceStable(uses, func(i, j int) bool { return uses[i].Target < uses[j].Target })
	seenUse := make(map[string]bool)
	for _, use := range uses {
		if seenUse[use.Target] {
			continue
		}
		seenUse[use.Target] = true
		ref, err := index.resolve(use.Target, s.root.Module)
		if err != nil {
			if s.skillDisabled(use.Target, "") {
				continue
			}
			return nil, &ResolutionError{Message: fmt.Sprintf("cannot resolve selected skill %s", use.Target), Path: []string{s.root.Module, use.Target}, Cause: err}
		}
		selector := ref.selector()
		if err := visit(ref, []string{s.root.Module, selector}, use.Target, true); err != nil {
			return nil, err
		}
	}

	result := make([]SelectedSkill, 0, len(selected))
	for _, item := range selected {
		result = append(result, item)
	}
	sort.Slice(result, func(i, j int) bool {
		if result[i].Name != result[j].Name {
			return result[i].Name < result[j].Name
		}
		return result[i].Selector < result[j].Selector
	})
	return result, nil
}

func newSkillIndex(buildList []Module) *skillIndex {
	index := &skillIndex{
		modules: make(map[string]*Module, len(buildList)),
		exports: make(map[string]map[string]modfile.Skill, len(buildList)),
	}
	for i := range buildList {
		item := &buildList[i]
		index.modules[item.Path] = item
		index.moduleList = append(index.moduleList, item.Path)
		exports := make(map[string]modfile.Skill, len(item.File.Skills))
		for _, skill := range item.File.Skills {
			exports[skill.Name] = skill
		}
		index.exports[item.Path] = exports
	}
	sort.Slice(index.moduleList, func(i, j int) bool {
		if len(index.moduleList[i]) != len(index.moduleList[j]) {
			return len(index.moduleList[i]) > len(index.moduleList[j])
		}
		return index.moduleList[i] < index.moduleList[j]
	})
	return index
}

func (i *skillIndex) resolve(target, contextModule string) (skillRef, error) {
	if target == "" {
		return skillRef{}, fmt.Errorf("empty skill selector")
	}
	if !strings.Contains(target, "/") {
		if skill, ok := i.exports[contextModule][target]; ok {
			return skillRef{module: i.modules[contextModule], skill: skill}, nil
		}
		return skillRef{}, fmt.Errorf("module %s does not export skill %s", contextModule, target)
	}
	for _, modulePath := range i.moduleList {
		prefix := modulePath + "/"
		if !strings.HasPrefix(target, prefix) {
			continue
		}
		name := strings.TrimPrefix(target, prefix)
		if strings.Contains(name, "/") {
			continue
		}
		if skill, ok := i.exports[modulePath][name]; ok {
			return skillRef{module: i.modules[modulePath], skill: skill}, nil
		}
		return skillRef{}, fmt.Errorf("module %s does not export skill %s", modulePath, name)
	}
	return skillRef{}, fmt.Errorf("selector %s does not belong to a module in the build list", target)
}

func dependenciesFor(file *modfile.File, skill string) []modfile.Depend {
	var result []modfile.Depend
	for _, dependency := range file.Depends {
		if dependency.Skill == skill {
			result = append(result, dependency)
		}
	}
	sort.Slice(result, func(i, j int) bool { return result[i].Target < result[j].Target })
	return result
}

func (s *resolverState) skillDisabled(raw, canonical string) bool {
	if _, ok := s.disabled[raw]; ok {
		return true
	}
	if canonical != "" {
		_, ok := s.disabled[canonical]
		return ok
	}
	return false
}

func cycleFrom(path []string, selector string) []string {
	start := 0
	for start < len(path) && path[start] != selector {
		start++
	}
	if start == len(path) {
		return appendCopy(path, selector)
	}
	return append(append([]string(nil), path[start:]...), selector)
}
