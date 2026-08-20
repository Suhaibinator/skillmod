package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/resolve"
	"github.com/suhaibinator/skillmod/internal/sumfile"
	"golang.org/x/mod/semver"
)

type editScope uint8

const (
	scopeRepo editScope = iota
	scopeLocal
	scopeUser
)

func (c *command) get(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("get", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	gitURL := flags.String("git", "", "Git repository URL")
	registryURL := flags.String("registry", "", "registry base URL")
	subdir := flags.String("subdir", "", "module subdirectory in a Git repository")
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user manifest")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || (*local && *user) {
		return errors.New("usage: skillmod get [--git URL|--registry URL] [--local|--user] <module>/<skill>@<version>")
	}
	selector, query, err := splitSelectorQuery(flags.Arg(0))
	if err != nil {
		return err
	}
	modulePath, _, err := splitSelector(selector)
	if err != nil {
		return err
	}
	scope := scopeRepo
	if *local {
		scope = scopeLocal
	} else if *user {
		scope = scopeUser
	}
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	if query == "none" {
		removeUse(manifest, selector)
		removeUnreferencedRequirement(manifest, modulePath)
		if err := modfile.Write(path, manifest); err != nil {
			return err
		}
		fmt.Fprintf(c.stdout, "removed %s from %s\n", selector, path)
		return nil
	}

	existing := findRequire(manifest, modulePath)
	var manifestSource *modfile.Source
	switch {
	case *gitURL != "" && *registryURL != "":
		return errors.New("--git and --registry are mutually exclusive")
	case *gitURL != "":
		manifestSource = &modfile.Source{Kind: modfile.SourceGit, URL: *gitURL, Subdir: *subdir}
	case *registryURL != "":
		manifestSource = &modfile.Source{Kind: modfile.SourceRegistry, URL: *registryURL}
	case existing != nil && existing.Source != nil:
		manifestSource = existing.Source
	default:
		return errors.New("a source is required for a new module (--git or --registry)")
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	loader, err := engine.NewLoader(paths, credentials, false)
	if err != nil {
		return err
	}
	resolved, err := loader.ResolveVersion(ctx, modulePath, query, manifestSource)
	if err != nil {
		return fmt.Errorf("resolve %s@%s: %w", modulePath, query, err)
	}
	upsertRequire(manifest, modfile.Require{Path: modulePath, Version: resolved.Version, Source: manifestSource})
	addUse(manifest, selector)
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "added %s@%s to %s\n", selector, resolved.Version, path)
	return nil
}

func (c *command) pin(args []string) error {
	flags := flag.NewFlagSet("pin", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user manifest")
	remove := flags.Bool("remove", false, "remove an existing pin")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || (*local && *user) {
		return errors.New("usage: skillmod pin [--local|--user] [--remove] <module>@<version>")
	}
	modulePath, version, err := splitModuleQuery(flags.Arg(0))
	if err != nil {
		return err
	}
	if !*remove && !semver.IsValid(version) {
		return fmt.Errorf("pin requires a canonical semantic or pseudo-version; got %q", version)
	}
	scope := scopeRepo
	if *local {
		scope = scopeLocal
	} else if *user {
		scope = scopeUser
	}
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	filtered := manifest.Pins[:0]
	for _, pin := range manifest.Pins {
		if pin.Path != modulePath {
			filtered = append(filtered, pin)
		}
	}
	manifest.Pins = filtered
	if !*remove {
		manifest.Pins = append(manifest.Pins, modfile.Pin{Path: modulePath, Version: version})
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	verb := "pinned"
	if *remove {
		verb = "unpinned"
	}
	fmt.Fprintf(c.stdout, "%s %s in %s\n", verb, modulePath, path)
	return nil
}

func (c *command) disable(args []string) error {
	flags := flag.NewFlagSet("disable", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	local := flags.Bool("local", false, "write the repository-local overlay (default)")
	user := flags.Bool("user", false, "write the user manifest instead of the repo-local overlay")
	enable := flags.Bool("enable", false, "remove a disable directive")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || (*local && *user) {
		return errors.New("usage: skillmod disable [--local|--user] [--enable] <module>/<skill>")
	}
	selector := flags.Arg(0)
	if _, _, err := splitSelector(selector); err != nil {
		return err
	}
	scope := scopeLocal
	if *user {
		scope = scopeUser
	}
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	filtered := manifest.Disables[:0]
	for _, disabled := range manifest.Disables {
		if disabled.Target != selector {
			filtered = append(filtered, disabled)
		}
	}
	manifest.Disables = filtered
	if !*enable {
		manifest.Disables = append(manifest.Disables, modfile.Disable{Target: selector})
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "updated %s\n", path)
	return nil
}

func (c *command) exclude(args []string) error {
	flags := flag.NewFlagSet("exclude", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user manifest")
	remove := flags.Bool("remove", false, "remove the exclusion")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || (*local && *user) {
		return errors.New("usage: skillmod exclude [--local|--user] [--remove] <module>@<version>")
	}
	modulePath, version, err := splitModuleQuery(flags.Arg(0))
	if err != nil {
		return err
	}
	if !semver.IsValid(version) {
		return fmt.Errorf("exclude requires a canonical semantic or pseudo-version; got %q", version)
	}
	scope := scopeRepo
	if *local {
		scope = scopeLocal
	} else if *user {
		scope = scopeUser
	}
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	filtered := manifest.Excludes[:0]
	for _, excluded := range manifest.Excludes {
		if excluded.Path != modulePath || excluded.Version != version {
			filtered = append(filtered, excluded)
		}
	}
	manifest.Excludes = filtered
	if !*remove {
		manifest.Excludes = append(manifest.Excludes, modfile.Exclude{Path: modulePath, Version: version})
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "updated %s\n", path)
	return nil
}

func (c *command) replace(args []string) error {
	flags := flag.NewFlagSet("replace", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	localScope := flags.Bool("local", false, "write the repository-local overlay")
	userScope := flags.Bool("user", false, "write the user manifest")
	remove := flags.Bool("remove", false, "remove the matching replacement")
	gitURL := flags.String("git", "", "replacement Git repository URL")
	registryURL := flags.String("registry", "", "replacement registry base URL")
	subdir := flags.String("subdir", "", "replacement module subdirectory in a Git repository")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if *localScope && *userScope {
		return errors.New("--local and --user are mutually exclusive")
	}
	if *gitURL != "" && *registryURL != "" {
		return errors.New("--git and --registry are mutually exclusive")
	}
	if *subdir != "" && *gitURL == "" {
		return errors.New("--subdir requires --git")
	}

	positionals := flags.Args()
	if *remove {
		if len(positionals) != 1 || *gitURL != "" || *registryURL != "" || *subdir != "" {
			return errors.New("usage: skillmod replace [--local|--user] --remove <module>[@<version>]")
		}
	} else if len(positionals) < 2 {
		return errors.New("usage: skillmod replace [--local|--user] <module>[@<version>] [=>] local <directory> | <module>[@<version>] [--git URL|--registry URL]")
	}

	oldPath, oldVersion, err := splitOptionalModuleVersion(positionals[0])
	if err != nil {
		return err
	}
	if err := checkOptionalVersion(oldPath, oldVersion); err != nil {
		return fmt.Errorf("replacement source: %w", err)
	}

	scope := scopeRepo
	if *localScope {
		scope = scopeLocal
	} else if *userScope {
		scope = scopeUser
	}
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}

	filtered := manifest.Replaces[:0]
	found := false
	for _, existing := range manifest.Replaces {
		if existing.OldPath == oldPath && existing.OldVersion == oldVersion {
			found = true
			continue
		}
		filtered = append(filtered, existing)
	}
	manifest.Replaces = filtered
	if *remove && !found {
		fmt.Fprintf(c.stdout, "no replacement for %s in %s\n", moduleVersionLabel(oldPath, oldVersion), path)
		return nil
	}
	if !*remove {
		right, err := replacementRight(positionals[1:])
		if err != nil {
			return err
		}
		replacement := modfile.Replace{
			OldPath: oldPath, OldVersion: oldVersion,
			Pos: modfile.Position{File: path},
		}
		if right.localPath != "" {
			if *gitURL != "" || *registryURL != "" {
				return errors.New("a local replacement cannot use --git or --registry")
			}
			replacement.LocalPath = right.localPath
		} else {
			if *gitURL == "" && *registryURL == "" {
				return errors.New("a remote replacement requires --git or --registry")
			}
			replacement.NewPath = right.modulePath
			replacement.NewVersion = right.version
			if err := checkOptionalVersion(right.modulePath, right.version); err != nil {
				return fmt.Errorf("replacement target: %w", err)
			}
			if *gitURL != "" {
				replacement.Source = &modfile.Source{Kind: modfile.SourceGit, URL: *gitURL, Subdir: *subdir}
			} else {
				replacement.Source = &modfile.Source{Kind: modfile.SourceRegistry, URL: *registryURL}
			}
		}
		manifest.Replaces = append(manifest.Replaces, replacement)
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	if *remove {
		fmt.Fprintf(c.stdout, "removed replacement for %s from %s\n", moduleVersionLabel(oldPath, oldVersion), path)
		return nil
	}
	fmt.Fprintf(c.stdout, "replaced %s in %s\n", moduleVersionLabel(oldPath, oldVersion), path)
	return nil
}

type replacementTarget struct {
	localPath  string
	modulePath string
	version    string
}

func replacementRight(args []string) (replacementTarget, error) {
	if len(args) > 0 && args[0] == "=>" {
		args = args[1:]
	}
	if len(args) == 0 {
		return replacementTarget{}, errors.New("replacement is missing a target")
	}
	if args[0] == "local" {
		if len(args) != 2 || strings.TrimSpace(args[1]) == "" {
			return replacementTarget{}, errors.New("local replacement expects exactly one directory")
		}
		return replacementTarget{localPath: args[1]}, nil
	}
	if len(args) > 2 {
		return replacementTarget{}, errors.New("remote replacement expects <module>[@<version>]")
	}
	modulePath, version, err := splitOptionalModuleVersion(args[0])
	if err != nil {
		return replacementTarget{}, err
	}
	if len(args) == 2 {
		if version != "" {
			return replacementTarget{}, errors.New("replacement target version was provided twice")
		}
		version = args[1]
	}
	return replacementTarget{modulePath: modulePath, version: version}, nil
}

func splitOptionalModuleVersion(value string) (modulePath, version string, err error) {
	at := strings.LastIndex(value, "@")
	if at < 0 {
		if strings.TrimSpace(value) == "" {
			return "", "", errors.New("module path cannot be empty")
		}
		return value, "", nil
	}
	if at == 0 || at == len(value)-1 {
		return "", "", fmt.Errorf("invalid module version %q", value)
	}
	return value[:at], value[at+1:], nil
}

func checkOptionalVersion(modulePath, version string) error {
	if strings.TrimSpace(modulePath) == "" {
		return errors.New("module path cannot be empty")
	}
	if version != "" && (!semver.IsValid(version) || semver.Canonical(version) != version) {
		return fmt.Errorf("version for %s must be canonical; got %q", modulePath, version)
	}
	return nil
}

func moduleVersionLabel(modulePath, version string) string {
	if version == "" {
		return modulePath
	}
	return modulePath + "@" + version
}

func (c *command) tidy(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("tidy", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod tidy")
	}
	root, err := findModuleRoot("")
	if err != nil {
		return err
	}
	path := filepath.Join(root, "skill.mod")
	manifest, err := modfile.Read(path)
	if err != nil {
		return err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	loader, err := engine.NewLoader(paths, credentials, false)
	if err != nil {
		return err
	}
	sumPath := filepath.Join(root, "skill.sum")
	repoSum, err := sumfile.Read(sumPath)
	if err != nil {
		return err
	}
	var maybeUnused []modfile.Require
	for _, requirement := range manifest.Requires {
		if !moduleReferenced(manifest, requirement.Path) {
			maybeUnused = append(maybeUnused, requirement)
		}
	}
	trimmed := manifest.Clone()
	for _, requirement := range maybeUnused {
		removeRequirementByPath(trimmed, requirement.Path)
	}
	resolutionLoader := loader.ForResolution([]*sumfile.File{repoSum}, false)
	result, err := resolve.Resolve(ctx, trimmed, resolutionLoader)
	if err != nil {
		return fmt.Errorf("resolve trimmed module graph: %w", err)
	}
	manifest = trimmed
	requirementsRemoved := len(maybeUnused)
	for _, requirement := range maybeUnused {
		selected, present := resolvedModule(result, requirement.Path)
		if !present {
			continue
		}
		sourceUnchanged := selected.Replacement != nil ||
			requirement.Source != nil && selected.Source != nil && requirement.Source.Equal(*selected.Source)
		if semver.Compare(selected.Version, requirement.Version) >= 0 && sourceUnchanged {
			continue
		}
		upsertRequire(manifest, requirement)
		resolutionLoader = loader.ForResolution([]*sumfile.File{repoSum}, false)
		result, err = resolve.Resolve(ctx, manifest, resolutionLoader)
		if err != nil {
			return fmt.Errorf("resolve graph with retained minimum %s@%s: %w", requirement.Path, requirement.Version, err)
		}
		requirementsRemoved--
	}
	reachable := make(map[string]struct{}, len(result.BuildList)-1)
	for _, selected := range result.BuildList {
		if selected.Root || selected.LocalPath != "" {
			continue
		}
		if _, ok := resolutionLoader.Entry(selected.Path, selected.Version); !ok {
			return fmt.Errorf("module %s@%s was resolved without a cache entry", selected.Path, selected.Version)
		}
	}
	for _, entry := range resolutionLoader.Entries() {
		reachable[moduleSumKey(entry.ModulePath, entry.Version)] = struct{}{}
	}

	prunedSum := sumfile.New()
	sumsRemoved := 0
	for _, entry := range repoSum.Entries() {
		if _, keep := reachable[moduleSumKey(entry.Module, entry.Version)]; !keep {
			sumsRemoved++
			continue
		}
		if err := prunedSum.Add(entry); err != nil {
			return err
		}
	}
	// Tidy resolves the retained graph and may download an artifact that was not
	// present in skill.sum yet. Persist every manifest accepted by the checksum
	// gate (including an MVS version later superseded), otherwise the next
	// frozen command cannot authenticate the same resolution.
	for _, entry := range resolutionLoader.Entries() {
		for _, checksum := range []sumfile.Entry{
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash},
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: entry.ModHash},
		} {
			if err := prunedSum.Add(checksum); err != nil {
				return err
			}
		}
	}
	if err := modfile.Write(path, manifest); err != nil {
		return err
	}
	if _, statErr := os.Stat(sumPath); statErr == nil || errors.Is(statErr, os.ErrNotExist) && len(prunedSum.Entries()) > 0 {
		if err := prunedSum.Write(sumPath); err != nil {
			return err
		}
	} else if !errors.Is(statErr, os.ErrNotExist) {
		return statErr
	}
	fmt.Fprintf(c.stdout, "tidied %s (%d unused requirements, %d obsolete sums removed)\n", path, requirementsRemoved, sumsRemoved)
	return nil
}

func moduleSumKey(modulePath, version string) string {
	return modulePath + "\x00" + version
}

func removeRequirementByPath(manifest *modfile.File, modulePath string) {
	filtered := manifest.Requires[:0]
	for _, requirement := range manifest.Requires {
		if requirement.Path != modulePath {
			filtered = append(filtered, requirement)
		}
	}
	manifest.Requires = filtered
}

func resolvedModule(result *resolve.Result, modulePath string) (resolve.Module, bool) {
	for _, selected := range result.BuildList {
		if selected.Path == modulePath {
			return selected, true
		}
	}
	return resolve.Module{}, false
}

func (c *command) update(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("update", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	dryRun := flags.Bool("dry-run", false, "show available updates without writing")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	root, err := findModuleRoot("")
	if err != nil {
		return err
	}
	path := filepath.Join(root, "skill.mod")
	manifest, err := modfile.Read(path)
	if err != nil {
		return err
	}
	targets := make(map[string]struct{})
	for _, raw := range flags.Args() {
		modulePath := raw
		if findRequire(manifest, raw) == nil {
			candidate, _, splitErr := splitSelector(raw)
			if splitErr != nil {
				return fmt.Errorf("%s is not a direct requirement or selected skill", raw)
			}
			modulePath = candidate
		}
		targets[modulePath] = struct{}{}
	}
	pinned := make(map[string]struct{}, len(manifest.Pins))
	for _, pin := range manifest.Pins {
		pinned[pin.Path] = struct{}{}
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	loader, err := engine.NewLoader(paths, credentials, false)
	if err != nil {
		return err
	}
	changed := 0
	for i := range manifest.Requires {
		requirement := &manifest.Requires[i]
		if len(targets) > 0 {
			if _, selected := targets[requirement.Path]; !selected {
				continue
			}
		}
		if _, skip := pinned[requirement.Path]; skip {
			fmt.Fprintf(c.stdout, "%s %s (pinned)\n", requirement.Path, requirement.Version)
			continue
		}
		if requirement.Source == nil {
			return fmt.Errorf("requirement %s has no source", requirement.Path)
		}
		latest, err := loader.ResolveVersion(ctx, requirement.Path, "upgrade", requirement.Source)
		if err != nil {
			return fmt.Errorf("check %s: %w", requirement.Path, err)
		}
		if semver.Compare(latest.Version, requirement.Version) <= 0 {
			fmt.Fprintf(c.stdout, "%s %s (current)\n", requirement.Path, requirement.Version)
			continue
		}
		fmt.Fprintf(c.stdout, "%s %s => %s\n", requirement.Path, requirement.Version, latest.Version)
		changed++
		if !*dryRun {
			requirement.Version = latest.Version
		}
	}
	if len(targets) > 0 {
		for target := range targets {
			found := false
			for _, requirement := range manifest.Requires {
				if requirement.Path == target {
					found = true
					break
				}
			}
			if !found {
				return fmt.Errorf("module %s is not a direct requirement", target)
			}
		}
	}
	if changed > 0 && !*dryRun {
		if err := modfile.Write(path, manifest); err != nil {
			return err
		}
	}
	return nil
}

func (c *command) loadForEdit(scope editScope) (*modfile.File, string, error) {
	paths, err := config.UserPaths()
	if err != nil {
		return nil, "", err
	}
	if scope == scopeUser {
		path := paths.UserMod()
		manifest, err := readOverlayOrNew(path)
		return manifest, path, err
	}
	root, err := findModuleRoot("")
	if err != nil {
		return nil, "", err
	}
	if scope == scopeLocal {
		path := filepath.Join(root, "skill.local.mod")
		manifest, err := readOverlayOrNew(path)
		return manifest, path, err
	}
	path := filepath.Join(root, "skill.mod")
	manifest, err := modfile.Read(path)
	return manifest, path, err
}

func readOverlayOrNew(path string) (*modfile.File, error) {
	manifest, err := modfile.ReadOverlay(path)
	if errors.Is(err, os.ErrNotExist) {
		return &modfile.File{Path: path, Overlay: true}, nil
	}
	return manifest, err
}

func splitSelectorQuery(value string) (selector, query string, err error) {
	at := strings.LastIndex(value, "@")
	if at < 0 {
		return value, "latest", nil
	}
	if at == 0 || at == len(value)-1 {
		return "", "", fmt.Errorf("invalid selector query %q", value)
	}
	return value[:at], strings.TrimPrefix(value[at+1:], "@"), nil
}

func splitModuleQuery(value string) (modulePath, query string, err error) {
	at := strings.LastIndex(value, "@")
	if at <= 0 || at == len(value)-1 {
		return "", "", fmt.Errorf("expected <module>@<version>; got %q", value)
	}
	return value[:at], value[at+1:], nil
}

func splitSelector(selector string) (modulePath, skillName string, err error) {
	slash := strings.LastIndex(strings.TrimSuffix(selector, "/"), "/")
	if slash <= 0 || slash == len(selector)-1 {
		return "", "", fmt.Errorf("expected <module>/<skill>; got %q", selector)
	}
	return selector[:slash], selector[slash+1:], nil
}

func findRequire(manifest *modfile.File, modulePath string) *modfile.Require {
	for i := range manifest.Requires {
		if manifest.Requires[i].Path == modulePath {
			return &manifest.Requires[i]
		}
	}
	return nil
}

func upsertRequire(manifest *modfile.File, requirement modfile.Require) {
	for i := range manifest.Requires {
		if manifest.Requires[i].Path == requirement.Path {
			manifest.Requires[i] = requirement
			return
		}
	}
	manifest.Requires = append(manifest.Requires, requirement)
}

func addUse(manifest *modfile.File, selector string) {
	for _, use := range manifest.Uses {
		if use.Target == selector {
			return
		}
	}
	manifest.Uses = append(manifest.Uses, modfile.Use{Target: selector})
}

func removeUse(manifest *modfile.File, selector string) {
	filtered := manifest.Uses[:0]
	for _, use := range manifest.Uses {
		if use.Target != selector {
			filtered = append(filtered, use)
		}
	}
	manifest.Uses = filtered
}

func removeUnreferencedRequirement(manifest *modfile.File, modulePath string) {
	if moduleReferenced(manifest, modulePath) {
		return
	}
	filtered := manifest.Requires[:0]
	for _, requirement := range manifest.Requires {
		if requirement.Path != modulePath {
			filtered = append(filtered, requirement)
		}
	}
	manifest.Requires = filtered
}

func moduleReferenced(manifest *modfile.File, modulePath string) bool {
	prefix := modulePath + "/"
	for _, use := range manifest.Uses {
		if strings.HasPrefix(use.Target, prefix) {
			return true
		}
	}
	for _, dependency := range manifest.Depends {
		if strings.HasPrefix(dependency.Target, prefix) {
			return true
		}
	}
	for _, pin := range manifest.Pins {
		if pin.Path == modulePath {
			return true
		}
	}
	return false
}

func sortedRequirements(manifest *modfile.File) []modfile.Require {
	out := append([]modfile.Require(nil), manifest.Requires...)
	sort.Slice(out, func(i, j int) bool { return out[i].Path < out[j].Path })
	return out
}
