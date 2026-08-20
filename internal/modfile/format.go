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

	repositories := cloneRepos(f.Repos)
	sort.Slice(repositories, func(i, j int) bool {
		if repositories[i].Path != repositories[j].Path {
			return repositories[i].Path < repositories[j].Path
		}
		return repositories[i].Version < repositories[j].Version
	})
	if len(repositories) > 0 {
		blank()
		for _, repo := range repositories {
			fmt.Fprintf(&b, "repo %s %s", repo.Path, repo.Version)
			if repo.Source != nil {
				fmt.Fprintf(&b, " from git %s", quote(repo.Source.URL))
			}
			b.WriteByte('\n')
		}
	}

	mappings := append([]Map(nil), f.Maps...)
	sort.Slice(mappings, func(i, j int) bool {
		if mappings[i].Alias != mappings[j].Alias {
			return mappings[i].Alias < mappings[j].Alias
		}
		if mappings[i].Repo != mappings[j].Repo {
			return mappings[i].Repo < mappings[j].Repo
		}
		return mappings[i].Dir < mappings[j].Dir
	})
	if len(mappings) > 0 {
		blank()
		for _, mapping := range mappings {
			fmt.Fprintf(&b, "map %s %s as %s\n", mapping.Repo, quote(mapping.Dir), mapping.Alias)
		}
	}

	replacements := append([]Replace(nil), f.Replaces...)
	sort.Slice(replacements, func(i, j int) bool {
		return replacements[i].Repo < replacements[j].Repo
	})
	if len(replacements) > 0 {
		blank()
		for _, replacement := range replacements {
			fmt.Fprintf(&b, "replace %s => local %s\n", replacement.Repo, quote(replacement.LocalPath))
		}
	}

	disables := append([]Disable(nil), f.Disables...)
	sort.Slice(disables, func(i, j int) bool { return disables[i].Alias < disables[j].Alias })
	if len(disables) > 0 {
		blank()
		for _, disable := range disables {
			fmt.Fprintf(&b, "disable %s\n", disable.Alias)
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

func quote(value string) string { return strconv.Quote(value) }
