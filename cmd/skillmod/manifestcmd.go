package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/suhaibinator/skillmod/internal/app"
	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modfile"
)

type editScope uint8

const (
	scopeRepo editScope = iota
	scopeLocal
	scopeUser
)

type mapFlags []string

func (values *mapFlags) String() string { return strings.Join(*values, ",") }
func (values *mapFlags) Set(value string) error {
	*values = append(*values, value)
	return nil
}

func (c *command) get(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("get", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	gitURL := flags.String("git", "", "Git repository URL")
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user defaults")
	var mappings mapFlags
	flags.Var(&mappings, "map", "mapping in alias=repository/path form (repeatable)")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || (*local && *user) {
		return errors.New("usage: skillmod get <repo>@<tag|commit|latest|none> [--git URL] [--map alias=path] [--local|--user]")
	}
	repoPath, query, err := splitRepoQuery(flags.Arg(0))
	if err != nil {
		return err
	}
	scope := selectScope(*local, *user)
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	if query == "none" {
		var removedAliases []string
		for _, mapping := range manifest.Maps {
			if mapping.Repo == repoPath {
				removedAliases = append(removedAliases, mapping.Alias)
			}
		}
		removeRepo(manifest, repoPath)
		if scope != scopeUser {
			for _, alias := range removedAliases {
				upsertDisable(manifest, alias)
			}
		}
		if err := writeEditedManifest(ctx, scope, path, manifest); err != nil {
			return err
		}
		fmt.Fprintf(c.stdout, "removed %s and its mappings from %s\n", repoPath, path)
		return nil
	}
	existing := findRepo(manifest, repoPath)
	if *gitURL == "" && existing != nil && existing.Source != nil {
		*gitURL = existing.Source.URL
	}
	if *gitURL == "" {
		inherited, err := inheritedGitURL(scope, repoPath)
		if err != nil {
			return err
		}
		*gitURL = inherited
	}
	if *gitURL == "" {
		return errors.New("--git is required for a new repository")
	}
	source := &modfile.Source{URL: *gitURL}
	var resolvedVersion string
	manager, managerErr := currentAppManager()
	if managerErr == nil {
		resolved, resolveErr := manager.ResolveVersion(ctx, app.VersionRequest{Repository: repoPath, Query: query, Source: *gitURL})
		if resolveErr != nil {
			return fmt.Errorf("resolve %s@%s: %w", repoPath, query, resolveErr)
		}
		resolvedVersion = resolved.Version
	} else {
		if scope != scopeUser {
			return managerErr
		}
		paths, pathsErr := config.UserPaths()
		if pathsErr != nil {
			return pathsErr
		}
		loader, loaderErr := engine.NewLoader(paths, false)
		if loaderErr != nil {
			return loaderErr
		}
		resolved, resolveErr := loader.ResolveVersion(ctx, repoPath, query, source)
		if resolveErr != nil {
			return fmt.Errorf("resolve %s@%s: %w", repoPath, query, resolveErr)
		}
		resolvedVersion = resolved.Version
	}
	upsertRepo(manifest, modfile.Repo{Path: repoPath, Version: resolvedVersion, Source: source})
	for _, raw := range mappings {
		alias, dir, err := parseMapFlag(raw)
		if err != nil {
			return err
		}
		upsertMap(manifest, modfile.Map{Repo: repoPath, Dir: dir, Alias: alias})
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := writeEditedManifest(ctx, scope, path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "added %s@%s to %s\n", repoPath, resolvedVersion, path)
	return nil
}

func (c *command) mapSkill(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("map", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	remove := flags.String("remove", "", "remove or suppress an alias")
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user defaults")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if *local && *user {
		return errors.New("--local and --user are mutually exclusive")
	}
	scope := selectScope(*local, *user)
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	if *remove != "" {
		if flags.NArg() != 0 {
			return errors.New("usage: skillmod map --remove <alias> [--local|--user]")
		}
		removeMap(manifest, *remove)
		if scope != scopeUser {
			upsertDisable(manifest, *remove)
		}
		if err := writeEditedManifest(ctx, scope, path, manifest); err != nil {
			return err
		}
		fmt.Fprintf(c.stdout, "removed mapping %s from %s\n", *remove, path)
		return nil
	}
	if flags.NArg() != 4 || flags.Arg(2) != "as" {
		return errors.New("usage: skillmod map <repo> <path> as <alias> [--local|--user]")
	}
	item := modfile.Map{Repo: flags.Arg(0), Dir: flags.Arg(1), Alias: flags.Arg(3)}
	upsertMap(manifest, item)
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := writeEditedManifest(ctx, scope, path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "mapped %s:%s as %s in %s\n", item.Repo, item.Dir, item.Alias, path)
	return nil
}

func (c *command) replace(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("replace", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	remove := flags.Bool("remove", false, "remove the replacement")
	local := flags.Bool("local", false, "write the repository-local overlay")
	user := flags.Bool("user", false, "write the user defaults")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if *local && *user {
		return errors.New("--local and --user are mutually exclusive")
	}
	scope := selectScope(*local, *user)
	manifest, path, err := c.loadForEdit(scope)
	if err != nil {
		return err
	}
	if *remove {
		if flags.NArg() != 1 {
			return errors.New("usage: skillmod replace --remove <repo> [--local|--user]")
		}
		removeReplace(manifest, flags.Arg(0))
	} else {
		if flags.NArg() != 4 || flags.Arg(1) != "=>" || flags.Arg(2) != "local" {
			return errors.New("usage: skillmod replace <repo> => local <directory> [--local|--user]")
		}
		upsertReplace(manifest, modfile.Replace{Repo: flags.Arg(0), LocalPath: flags.Arg(3)})
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := writeEditedManifest(ctx, scope, path, manifest); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "updated replacement in %s\n", path)
	return nil
}

func (c *command) update(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("update", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	dryRun := flags.Bool("dry-run", false, "show changes without writing")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	manager, err := currentAppManager()
	if err != nil {
		return err
	}
	_, revision, err := manager.ReadManifest(ctx, app.ScopeRepo)
	if err != nil {
		return err
	}
	result, err := manager.CheckUpdates(ctx, app.UpdateRequest{Scope: app.ScopeRepo, Repositories: flags.Args()})
	if err != nil {
		return err
	}
	for _, change := range result.Changes {
		fmt.Fprintf(c.stdout, "%s: %s -> %s\n", change.Repository, change.From, change.To)
	}
	if len(result.Changes) == 0 || *dryRun {
		return nil
	}
	_, err = manager.WriteManifest(ctx, app.ScopeRepo, revision, result.Manifest)
	return err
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
	manager, err := currentAppManager()
	if err != nil {
		return err
	}
	_, revision, err := manager.ReadManifest(ctx, app.ScopeRepo)
	if err != nil {
		return err
	}
	_, err = manager.Tidy(ctx, app.TidyRequest{ExpectedRevision: revision})
	return err
}

func selectScope(local, user bool) editScope {
	if local {
		return scopeLocal
	}
	if user {
		return scopeUser
	}
	return scopeRepo
}

func (c *command) loadForEdit(scope editScope) (*modfile.File, string, error) {
	if scope == scopeUser {
		paths, err := config.UserPaths()
		if err != nil {
			return nil, "", err
		}
		path := paths.UserMod()
		file, err := readOverlayOrNew(path)
		return file, path, err
	}
	root, err := findModuleRoot("")
	if err != nil {
		return nil, "", err
	}
	switch scope {
	case scopeRepo:
		path := filepath.Join(root, "skill.mod")
		file, err := modfile.Read(path)
		return file, path, err
	case scopeLocal:
		path := filepath.Join(root, "skill.local.mod")
		file, err := readOverlayOrNew(path)
		return file, path, err
	default:
		return nil, "", errors.New("invalid edit scope")
	}
}

// inheritedGitURL reuses a source already known to the surrounding project.
// Local edits inherit the base view; user edits may use committed policy as a
// seed. This is a convenience only: user-scoped commands remain usable outside
// a project, where there is no committed source to inherit.
func inheritedGitURL(scope editScope, repoPath string) (string, error) {
	if scope == scopeRepo {
		return "", nil
	}
	root, err := findModuleRoot("")
	if err != nil {
		if scope == scopeUser {
			return "", nil
		}
		return "", err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return "", err
	}
	var file *modfile.File
	if scope == scopeLocal {
		layers, err := engine.LoadLayers(root, paths)
		if err != nil {
			return "", err
		}
		file = layers.Base
	} else {
		layers, err := engine.LoadLayersWithOptions(root, paths, engine.LoadLayerOptions{RepoOnly: true})
		if err != nil {
			// Inheriting a project source must not make an otherwise independent
			// user-scoped edit depend on project health.
			return "", nil
		}
		file = layers.Repo
	}
	repo := findRepo(file, repoPath)
	if repo == nil || repo.Source == nil {
		return "", nil
	}
	return repo.Source.URL, nil
}

func readOverlayOrNew(path string) (*modfile.File, error) {
	file, err := modfile.ReadOverlay(path)
	if errors.Is(err, os.ErrNotExist) {
		return &modfile.File{Path: path, Overlay: true}, nil
	}
	return file, err
}

func writeManifest(path string, file *modfile.File) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return modfile.Write(path, file)
}

func writeEditedManifest(ctx context.Context, scope editScope, path string, file *modfile.File) error {
	manager, err := currentAppManager()
	if err != nil {
		// User defaults intentionally remain editable outside a project or when
		// the surrounding project is unhealthy.
		if scope == scopeUser {
			return writeManifest(path, file)
		}
		return err
	}
	appScope := app.ScopeRepo
	switch scope {
	case scopeLocal:
		appScope = app.ScopeLocal
	case scopeUser:
		appScope = app.ScopeUser
	}
	_, revision, err := manager.ReadManifest(ctx, appScope)
	if err != nil {
		return err
	}
	_, err = manager.WriteManifest(ctx, appScope, revision, appManifestFromModfile(file))
	return err
}

func appManifestFromModfile(file *modfile.File) app.Manifest {
	manifest := app.Manifest{Module: file.Module, Skillmod: file.Skillmod}
	manifest.Repos = make([]app.Repository, 0, len(file.Repos))
	for _, repository := range file.Repos {
		source := ""
		if repository.Source != nil {
			source = repository.Source.URL
		}
		manifest.Repos = append(manifest.Repos, app.Repository{Path: repository.Path, Version: repository.Version, Source: source})
	}
	manifest.Maps = make([]app.Mapping, 0, len(file.Maps))
	for _, mapping := range file.Maps {
		manifest.Maps = append(manifest.Maps, app.Mapping{Repo: mapping.Repo, Dir: mapping.Dir, Alias: mapping.Alias})
	}
	manifest.Replaces = make([]app.Replacement, 0, len(file.Replaces))
	for _, replacement := range file.Replaces {
		manifest.Replaces = append(manifest.Replaces, app.Replacement{Repo: replacement.Repo, LocalPath: replacement.LocalPath})
	}
	manifest.Disables = make([]string, 0, len(file.Disables))
	for _, disable := range file.Disables {
		manifest.Disables = append(manifest.Disables, disable.Alias)
	}
	return manifest
}

func splitRepoQuery(value string) (string, string, error) {
	at := strings.Index(value, "@")
	if at <= 0 || at == len(value)-1 {
		return "", "", fmt.Errorf("expected <repo>@<tag|commit|latest>; got %q", value)
	}
	return value[:at], value[at+1:], nil
}

func parseMapFlag(value string) (alias, dir string, err error) {
	alias, dir, ok := strings.Cut(value, "=")
	if !ok || alias == "" || dir == "" {
		return "", "", fmt.Errorf("invalid --map %q; want alias=repository/path", value)
	}
	return alias, dir, nil
}

func findRepo(file *modfile.File, path string) *modfile.Repo {
	for i := range file.Repos {
		if file.Repos[i].Path == path {
			return &file.Repos[i]
		}
	}
	return nil
}

func upsertRepo(file *modfile.File, repo modfile.Repo) {
	for i := range file.Repos {
		if file.Repos[i].Path == repo.Path {
			file.Repos[i] = repo
			return
		}
	}
	file.Repos = append(file.Repos, repo)
}

func removeRepo(file *modfile.File, path string) {
	repos := file.Repos[:0]
	for _, repo := range file.Repos {
		if repo.Path != path {
			repos = append(repos, repo)
		}
	}
	file.Repos = repos
	maps := file.Maps[:0]
	for _, mapping := range file.Maps {
		if mapping.Repo != path {
			maps = append(maps, mapping)
		}
	}
	file.Maps = maps
	removeReplace(file, path)
}

func upsertMap(file *modfile.File, mapping modfile.Map) {
	removeDisable(file, mapping.Alias)
	for i := range file.Maps {
		if file.Maps[i].Alias == mapping.Alias {
			file.Maps[i] = mapping
			return
		}
	}
	file.Maps = append(file.Maps, mapping)
}

func removeMap(file *modfile.File, alias string) {
	maps := file.Maps[:0]
	for _, mapping := range file.Maps {
		if mapping.Alias != alias {
			maps = append(maps, mapping)
		}
	}
	file.Maps = maps
	removeDisable(file, alias)
}

func upsertDisable(file *modfile.File, alias string) {
	for _, item := range file.Disables {
		if item.Alias == alias {
			return
		}
	}
	file.Disables = append(file.Disables, modfile.Disable{Alias: alias})
}

func removeDisable(file *modfile.File, alias string) {
	items := file.Disables[:0]
	for _, item := range file.Disables {
		if item.Alias != alias {
			items = append(items, item)
		}
	}
	file.Disables = items
}

func upsertReplace(file *modfile.File, replacement modfile.Replace) {
	for i := range file.Replaces {
		if file.Replaces[i].Repo == replacement.Repo {
			file.Replaces[i] = replacement
			return
		}
	}
	file.Replaces = append(file.Replaces, replacement)
}

func removeReplace(file *modfile.File, repo string) {
	items := file.Replaces[:0]
	for _, item := range file.Replaces {
		if item.Repo != repo {
			items = append(items, item)
		}
	}
	file.Replaces = items
}
