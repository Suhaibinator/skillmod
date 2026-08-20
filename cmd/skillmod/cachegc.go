package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/sumfile"
	"golang.org/x/mod/module"
)

const maxGCMetadataBytes = 1 << 20

type cacheGCCandidate struct {
	entry    modcache.Entry
	dir      string
	filesDir string
	size     int64
}

type cacheGCReachability struct {
	protected map[string]struct{}
	problems  []string
}

type cacheProjectState struct {
	Version  int               `json:"version"`
	RepoRoot string            `json:"repo_root"`
	Links    map[string]string `json:"links"`
}

func (c *command) cache(args []string) error {
	if len(args) == 0 || args[0] != "gc" {
		return errors.New("usage: skillmod cache gc [--delete]")
	}
	flags := flag.NewFlagSet("cache gc", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	remove := flags.Bool("delete", false, "delete reviewed unreferenced versions")
	if err := parseFlags(flags, args[1:]); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod cache gc [--delete]")
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	candidates, discoveryProblems := discoverCacheCandidates(paths.ModCache())
	reachability := collectCacheReachability(paths, candidates)
	reachability.problems = append(discoveryProblems, reachability.problems...)
	for _, problem := range reachability.problems {
		fmt.Fprintf(c.stderr, "warning: %s\n", problem)
	}
	if *remove && len(reachability.problems) > 0 {
		return errors.New("refusing cache deletion because global reachability could not be established safely")
	}

	unreferenced := make([]cacheGCCandidate, 0, len(candidates))
	var bytes int64
	for _, candidate := range candidates {
		if _, keep := reachability.protected[cacheModuleKey(candidate.entry.ModulePath, candidate.entry.Version)]; keep {
			continue
		}
		unreferenced = append(unreferenced, candidate)
		bytes += candidate.size
	}
	sort.Slice(unreferenced, func(i, j int) bool {
		if unreferenced[i].entry.ModulePath != unreferenced[j].entry.ModulePath {
			return unreferenced[i].entry.ModulePath < unreferenced[j].entry.ModulePath
		}
		return unreferenced[i].entry.Version < unreferenced[j].entry.Version
	})
	verb := "would remove"
	if *remove {
		verb = "removing"
	}
	for _, candidate := range unreferenced {
		fmt.Fprintf(c.stdout, "%s %s@%s (%d bytes)\n", verb, candidate.entry.ModulePath, candidate.entry.Version, candidate.size)
		if !*remove {
			continue
		}
		if err := deleteCacheCandidate(paths.ModCache(), candidate); err != nil {
			return err
		}
	}
	if *remove {
		fmt.Fprintf(c.stdout, "removed %d unreferenced module versions (%d bytes)\n", len(unreferenced), bytes)
	} else {
		fmt.Fprintf(c.stdout, "dry run: %d unreferenced module versions (%d bytes); rerun with --delete to remove them\n", len(unreferenced), bytes)
	}
	return nil
}

func discoverCacheCandidates(cacheRoot string) ([]cacheGCCandidate, []string) {
	root, err := filepath.Abs(cacheRoot)
	if err != nil {
		return nil, []string{fmt.Sprintf("resolve module cache: %v", err)}
	}
	if resolved, resolveErr := filepath.EvalSymlinks(root); resolveErr == nil {
		root = resolved
	} else if errors.Is(resolveErr, os.ErrNotExist) {
		return nil, nil
	} else {
		return nil, []string{fmt.Sprintf("resolve module cache: %v", resolveErr)}
	}
	var candidates []cacheGCCandidate
	var problems []string
	seenKeys := make(map[string]string)
	err = filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			problems = append(problems, fmt.Sprintf("inspect cache path %s: %v", path, walkErr))
			return nil
		}
		if entry.Type()&os.ModeSymlink != 0 {
			problems = append(problems, fmt.Sprintf("cache contains unexpected symlink %s", path))
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.IsDir() {
			return nil
		}
		if entry.Name() != "metadata.json" {
			return nil
		}
		directory := filepath.Clean(filepath.Dir(path))
		if filepath.Base(filepath.Dir(directory)) != "@v" {
			return nil
		}
		info, err := entry.Info()
		if err != nil {
			problems = append(problems, fmt.Sprintf("inspect cache metadata %s: %v", path, err))
			return nil
		}
		if info.Size() > maxGCMetadataBytes {
			problems = append(problems, fmt.Sprintf("cache metadata is unexpectedly large: %s", path))
			return nil
		}
		data, err := os.ReadFile(path)
		if err != nil {
			problems = append(problems, fmt.Sprintf("read cache metadata %s: %v", path, err))
			return nil
		}
		var cached modcache.Entry
		if err := json.Unmarshal(data, &cached); err != nil {
			problems = append(problems, fmt.Sprintf("decode cache metadata %s: %v", path, err))
			return nil
		}
		if cached.Hash == "" || cached.ModHash == "" {
			problems = append(problems, fmt.Sprintf("cache metadata is incomplete: %s", path))
			return nil
		}
		expected, err := expectedCacheVersionDir(root, cached.ModulePath, cached.Version)
		if err != nil {
			problems = append(problems, fmt.Sprintf("invalid cache metadata %s: %v", path, err))
			return nil
		}
		if directory != expected {
			problems = append(problems, fmt.Sprintf("cache metadata identity does not match directory %s", directory))
			return nil
		}
		key := cacheModuleKey(cached.ModulePath, cached.Version)
		if prior, exists := seenKeys[key]; exists {
			problems = append(problems, fmt.Sprintf("duplicate cache identity %s@%s in %s and %s", cached.ModulePath, cached.Version, prior, directory))
			return nil
		}
		size, err := safeTreeSize(directory)
		if err != nil {
			problems = append(problems, fmt.Sprintf("inspect cached module %s@%s: %v", cached.ModulePath, cached.Version, err))
			return nil
		}
		seenKeys[key] = directory
		cached.Dir = filepath.Join(directory, "files")
		candidates = append(candidates, cacheGCCandidate{entry: cached, dir: directory, filesDir: cached.Dir, size: size})
		return nil
	})
	if err != nil {
		problems = append(problems, fmt.Sprintf("walk module cache: %v", err))
	}
	sort.Slice(candidates, func(i, j int) bool { return candidates[i].dir < candidates[j].dir })
	sort.Strings(problems)
	return candidates, problems
}

func collectCacheReachability(paths config.Paths, candidates []cacheGCCandidate) cacheGCReachability {
	reachability := cacheGCReachability{protected: make(map[string]struct{})}
	roots := make(map[string]struct{})
	if root, err := findModuleRoot(""); err == nil {
		roots[root] = struct{}{}
	}

	projectsDir := paths.Projects()
	entries, err := os.ReadDir(projectsDir)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		reachability.problems = append(reachability.problems, fmt.Sprintf("read project ownership state: %v", err))
	}
	for _, entry := range entries {
		path := filepath.Join(projectsDir, entry.Name())
		if entry.Type()&os.ModeSymlink != 0 || entry.IsDir() || !strings.HasSuffix(entry.Name(), ".json") {
			reachability.problems = append(reachability.problems, fmt.Sprintf("unexpected project ownership entry %s", path))
			continue
		}
		info, infoErr := entry.Info()
		if infoErr != nil || info.Size() > maxGCMetadataBytes {
			reachability.problems = append(reachability.problems, fmt.Sprintf("invalid project ownership entry %s", path))
			continue
		}
		data, readErr := os.ReadFile(path)
		if readErr != nil {
			reachability.problems = append(reachability.problems, fmt.Sprintf("read project ownership entry %s: %v", path, readErr))
			continue
		}
		var state cacheProjectState
		if jsonErr := json.Unmarshal(data, &state); jsonErr != nil || state.Version != 1 || state.Links == nil || !filepath.IsAbs(state.RepoRoot) {
			reachability.problems = append(reachability.problems, fmt.Sprintf("invalid project ownership entry %s", path))
			continue
		}
		roots[filepath.Clean(state.RepoRoot)] = struct{}{}
		for _, target := range state.Links {
			if !filepath.IsAbs(target) {
				reachability.problems = append(reachability.problems, fmt.Sprintf("project ownership entry %s contains a relative target", path))
				continue
			}
			matched := false
			for _, candidate := range candidates {
				if pathWithin(candidate.filesDir, target) {
					reachability.protected[cacheModuleKey(candidate.entry.ModulePath, candidate.entry.Version)] = struct{}{}
					matched = true
					break
				}
			}
			if !matched && pathWithin(paths.ModCache(), target) {
				reachability.problems = append(reachability.problems, fmt.Sprintf("project ownership target is inside an unrecognized cache entry: %s", target))
			}
		}
	}

	protectManifestPath(&reachability, paths.UserMod(), true)
	protectSumPath(&reachability, paths.UserSum())
	for root := range roots {
		info, statErr := os.Stat(root)
		if errors.Is(statErr, os.ErrNotExist) {
			continue
		}
		if statErr != nil || !info.IsDir() {
			reachability.problems = append(reachability.problems, fmt.Sprintf("inspect known project %s: %v", root, statErr))
			continue
		}
		protectManifestPath(&reachability, filepath.Join(root, "skill.mod"), false)
		protectManifestPath(&reachability, filepath.Join(root, "skill.local.mod"), true)
		protectSumPath(&reachability, filepath.Join(root, "skill.sum"))
		protectSumPath(&reachability, filepath.Join(root, "skill.local.sum"))
	}
	sort.Strings(reachability.problems)
	return reachability
}

func protectManifestPath(reachability *cacheGCReachability, path string, overlay bool) {
	var manifest *modfile.File
	var err error
	if overlay {
		manifest, err = modfile.ReadOverlay(path)
	} else {
		manifest, err = modfile.Read(path)
	}
	if errors.Is(err, os.ErrNotExist) {
		if !overlay {
			reachability.problems = append(reachability.problems, fmt.Sprintf("known project manifest is missing: %s", path))
		}
		return
	}
	if err != nil {
		reachability.problems = append(reachability.problems, fmt.Sprintf("read manifest %s: %v", path, err))
		return
	}
	for _, requirement := range manifest.Requires {
		protectCacheVersion(reachability, requirement.Path, requirement.Version)
	}
	for _, pin := range manifest.Pins {
		protectCacheVersion(reachability, pin.Path, pin.Version)
	}
	for _, replacement := range manifest.Replaces {
		if replacement.OldVersion != "" {
			protectCacheVersion(reachability, replacement.OldPath, replacement.OldVersion)
		}
		if replacement.NewPath != "" {
			version := replacement.NewVersion
			if version == "" {
				version = replacement.OldVersion
			}
			if version != "" {
				protectCacheVersion(reachability, replacement.NewPath, version)
			}
		}
	}
}

func protectSumPath(reachability *cacheGCReachability, path string) {
	sums, err := sumfile.Read(path)
	if err != nil {
		reachability.problems = append(reachability.problems, fmt.Sprintf("read checksum file %s: %v", path, err))
		return
	}
	for _, entry := range sums.Entries() {
		protectCacheVersion(reachability, entry.Module, entry.Version)
	}
}

func protectCacheVersion(reachability *cacheGCReachability, modulePath, version string) {
	if modulePath != "" && version != "" {
		reachability.protected[cacheModuleKey(modulePath, version)] = struct{}{}
	}
}

func cacheModuleKey(modulePath, version string) string {
	return modulePath + "\x00" + version
}

func expectedCacheVersionDir(root, modulePath, version string) (string, error) {
	if err := module.Check(modulePath, version); err != nil {
		return "", err
	}
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return "", err
	}
	escapedVersion, err := module.EscapeVersion(version)
	if err != nil {
		return "", err
	}
	return filepath.Join(root, filepath.FromSlash(escapedPath), "@v", escapedVersion), nil
}

func safeTreeSize(root string) (int64, error) {
	var size int64
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("unexpected symlink %s", path)
		}
		if entry.IsDir() {
			return nil
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("unsupported cache path %s", path)
		}
		size += info.Size()
		return nil
	})
	return size, err
}

func pathWithin(root, target string) bool {
	root, err := bestEffortCanonicalPath(root)
	if err != nil {
		return false
	}
	target, err = bestEffortCanonicalPath(target)
	if err != nil {
		return false
	}
	relative, err := filepath.Rel(root, target)
	return err == nil && relative != ".." && !strings.HasPrefix(relative, ".."+string(filepath.Separator))
}

func bestEffortCanonicalPath(path string) (string, error) {
	absolute, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	current := absolute
	var suffix []string
	for {
		if resolved, resolveErr := filepath.EvalSymlinks(current); resolveErr == nil {
			for index := len(suffix) - 1; index >= 0; index-- {
				resolved = filepath.Join(resolved, suffix[index])
			}
			return filepath.Clean(resolved), nil
		}
		parent := filepath.Dir(current)
		if parent == current {
			return filepath.Clean(absolute), nil
		}
		suffix = append(suffix, filepath.Base(current))
		current = parent
	}
}

func deleteCacheCandidate(cacheRoot string, candidate cacheGCCandidate) error {
	root, err := filepath.Abs(cacheRoot)
	if err != nil {
		return err
	}
	if resolved, resolveErr := filepath.EvalSymlinks(root); resolveErr == nil {
		root = resolved
	} else {
		return resolveErr
	}
	expected, err := expectedCacheVersionDir(root, candidate.entry.ModulePath, candidate.entry.Version)
	if err != nil {
		return err
	}
	if filepath.Clean(candidate.dir) != expected || !pathWithin(root, expected) || expected == root {
		return fmt.Errorf("refusing unsafe cache deletion target %s", candidate.dir)
	}
	if err := makeCacheTreeWritable(expected); err != nil {
		return fmt.Errorf("prepare %s@%s for deletion: %w", candidate.entry.ModulePath, candidate.entry.Version, err)
	}
	if err := os.RemoveAll(expected); err != nil {
		return fmt.Errorf("delete %s@%s: %w", candidate.entry.ModulePath, candidate.entry.Version, err)
	}
	return nil
}

func makeCacheTreeWritable(root string) error {
	return filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("refusing cache tree containing symlink %s", path)
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		mode := info.Mode().Perm() | 0o200
		if entry.IsDir() {
			mode |= 0o100
		}
		return os.Chmod(path, mode)
	})
}
