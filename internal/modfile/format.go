package modfile

import (
	"bytes"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"
)

// Format returns the canonical representation of f. Directive groups and
// entries are sorted so equal manifests have byte-for-byte equal output.
func Format(f *File) []byte {
	if f == nil {
		return nil
	}
	var b bytes.Buffer
	section := false
	blank := func() {
		if section {
			b.WriteByte('\n')
		}
		section = true
	}

	if f.Module != "" {
		fmt.Fprintf(&b, "module %s\n", f.Module)
		section = true
	}
	if f.Skillmod != "" {
		fmt.Fprintf(&b, "skillmod %s\n", f.Skillmod)
		section = true
	}
	if f.Source != nil {
		blank()
		fmt.Fprintf(&b, "source %s\n", formatSource(*f.Source, false))
	}

	skills := append([]Skill(nil), f.Skills...)
	sort.Slice(skills, func(i, j int) bool { return skills[i].Name < skills[j].Name })
	if len(skills) > 0 {
		blank()
		for _, skill := range skills {
			fmt.Fprintf(&b, "skill %s %s\n", skill.Name, quote(skill.Dir))
		}
	}

	requires := cloneRequires(f.Requires)
	sort.Slice(requires, func(i, j int) bool {
		if requires[i].Path != requires[j].Path {
			return requires[i].Path < requires[j].Path
		}
		return requires[i].Version < requires[j].Version
	})
	if len(requires) > 0 {
		blank()
		for _, req := range requires {
			fmt.Fprintf(&b, "require %s %s", req.Path, req.Version)
			if req.Source != nil {
				fmt.Fprintf(&b, " %s", formatSource(*req.Source, true))
			}
			b.WriteByte('\n')
		}
	}

	depends := append([]Depend(nil), f.Depends...)
	sort.Slice(depends, func(i, j int) bool {
		if depends[i].Skill != depends[j].Skill {
			return depends[i].Skill < depends[j].Skill
		}
		return depends[i].Target < depends[j].Target
	})
	if len(depends) > 0 {
		blank()
		for _, dep := range depends {
			fmt.Fprintf(&b, "depends %s %s\n", dep.Skill, dep.Target)
		}
	}

	uses := append([]Use(nil), f.Uses...)
	sort.Slice(uses, func(i, j int) bool { return uses[i].Target < uses[j].Target })
	if len(uses) > 0 {
		blank()
		for _, use := range uses {
			fmt.Fprintf(&b, "use %s\n", use.Target)
		}
	}

	pins := append([]Pin(nil), f.Pins...)
	sort.Slice(pins, func(i, j int) bool { return pins[i].Path < pins[j].Path })
	if len(pins) > 0 {
		blank()
		for _, pin := range pins {
			fmt.Fprintf(&b, "pin %s %s\n", pin.Path, pin.Version)
		}
	}

	excludes := append([]Exclude(nil), f.Excludes...)
	sort.Slice(excludes, func(i, j int) bool {
		if excludes[i].Path != excludes[j].Path {
			return excludes[i].Path < excludes[j].Path
		}
		return excludes[i].Version < excludes[j].Version
	})
	if len(excludes) > 0 {
		blank()
		for _, exclude := range excludes {
			fmt.Fprintf(&b, "exclude %s %s\n", exclude.Path, exclude.Version)
		}
	}

	replaces := cloneReplaces(f.Replaces)
	sort.Slice(replaces, func(i, j int) bool {
		if replaces[i].OldPath != replaces[j].OldPath {
			return replaces[i].OldPath < replaces[j].OldPath
		}
		return replaces[i].OldVersion < replaces[j].OldVersion
	})
	if len(replaces) > 0 {
		blank()
		for _, replace := range replaces {
			fmt.Fprintf(&b, "replace %s", replace.OldPath)
			if replace.OldVersion != "" {
				fmt.Fprintf(&b, " %s", replace.OldVersion)
			}
			b.WriteString(" => ")
			if replace.IsLocal() {
				fmt.Fprintf(&b, "local %s", quote(replace.LocalPath))
			} else {
				b.WriteString(replace.NewPath)
				if replace.NewVersion != "" {
					fmt.Fprintf(&b, " %s", replace.NewVersion)
				}
				if replace.Source != nil {
					fmt.Fprintf(&b, " %s", formatSource(*replace.Source, true))
				}
			}
			b.WriteByte('\n')
		}
	}

	disables := append([]Disable(nil), f.Disables...)
	sort.Slice(disables, func(i, j int) bool { return disables[i].Target < disables[j].Target })
	if len(disables) > 0 {
		blank()
		for _, disable := range disables {
			fmt.Fprintf(&b, "disable %s\n", disable.Target)
		}
	}
	return b.Bytes()
}

// Write validates and atomically writes f in canonical form.
func Write(path string, f *File) error {
	if err := Validate(f); err != nil {
		return err
	}
	mode := os.FileMode(0o644)
	if info, err := os.Stat(path); err == nil {
		mode = info.Mode().Perm()
	} else if !os.IsNotExist(err) {
		return err
	}
	temp, err := os.CreateTemp(dirOf(path), ".skillmod-*")
	if err != nil {
		return err
	}
	tempName := temp.Name()
	cleanup := func() {
		_ = temp.Close()
		_ = os.Remove(tempName)
	}
	if err := temp.Chmod(mode); err != nil {
		cleanup()
		return err
	}
	if _, err := temp.Write(Format(f)); err != nil {
		cleanup()
		return err
	}
	if err := temp.Sync(); err != nil {
		cleanup()
		return err
	}
	if err := temp.Close(); err != nil {
		_ = os.Remove(tempName)
		return err
	}
	if err := os.Rename(tempName, path); err != nil {
		_ = os.Remove(tempName)
		return err
	}
	return nil
}

func dirOf(name string) string {
	if i := strings.LastIndexAny(name, `/\\`); i >= 0 {
		if i == 0 {
			return name[:1]
		}
		return name[:i]
	}
	return "."
}

func formatSource(source Source, from bool) string {
	var b strings.Builder
	if from {
		b.WriteString("from ")
	}
	b.WriteString(string(source.Kind))
	b.WriteByte(' ')
	b.WriteString(quote(source.URL))
	if source.Subdir != "" {
		b.WriteString(" subdir ")
		b.WriteString(quote(cleanSubdir(source.Subdir)))
	}
	return b.String()
}

func quote(value string) string { return strconv.Quote(value) }
