package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/skill"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

type resolvedRepo struct {
	Config        modfile.Repo
	Entry         *modcache.Entry
	LocalRoot     string
	ChecksumScope checksumScope
}

type checksumScope uint8

const (
	checksumRepo checksumScope = iota
	checksumUser
	checksumLocal
)

type resolvedMapping struct {
	Config       modfile.Map
	Repository   resolvedRepo
	Dir          string
	MetadataName string
	Description  string
}

type resolvedView struct {
	Repos    []resolvedRepo
	Mappings []resolvedMapping
}

type workspaceResolution struct {
	Root      string
	Paths     config.Paths
	Layers    engine.Layers
	Loader    *engine.Loader
	Effective *resolvedView
	RepoOnly  bool

	RepoSum  *sumfile.File
	UserSum  *sumfile.File
	LocalSum *sumfile.File
}

type agentFlags []linker.Agent

func (values *agentFlags) String() string {
	parts := make([]string, len(*values))
	for i, value := range *values {
		parts[i] = string(value)
	}
	return strings.Join(parts, ",")
}

func (values *agentFlags) Set(raw string) error {
	for _, item := range strings.Split(raw, ",") {
		agent := linker.Agent(strings.TrimSpace(item))
		switch agent {
		case linker.AgentCodex, linker.AgentCursor, linker.AgentGemini, linker.AgentCopilot, linker.AgentClaude:
			*values = append(*values, agent)
		default:
			return fmt.Errorf("unknown agent %q", item)
		}
	}
	return nil
}

func (c *command) sync(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("sync", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	repoOnly := flags.Bool("repo-only", false, "ignore user and local overlays")
	frozen := flags.Bool("frozen", false, "fail instead of updating checksum files")
	offline := flags.Bool("offline", false, "use only cached repository snapshots")
	jsonOutput := flags.Bool("json", false, "print JSON")
	var agents agentFlags
	flags.Var(&agents, "agent", "target agent (repeatable or comma-separated)")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME] [--json]")
	}
	lease, err := acquireCacheUsageLease()
	if err != nil {
		return err
	}
	defer lease.Close()
	workspace, err := resolveWorkspaceWithChecksums(ctx, *repoOnly, *offline, *frozen)
	if err != nil {
		return err
	}
	if err := reconcileSums(workspace, *frozen); err != nil {
		return err
	}
	exports := projectionExports(workspace.Effective)
	projector, err := linker.New(workspace.Paths.State)
	if err != nil {
		return err
	}
	result, err := projector.Reconcile(ctx, workspace.Root, exports, agents)
	if err != nil {
		return err
	}
	if *jsonOutput {
		return json.NewEncoder(c.stdout).Encode(struct {
			Repositories int           `json:"repositories"`
			Skills       int           `json:"skills"`
			Links        linker.Result `json:"links"`
		}{len(workspace.Effective.Repos), len(exports), result})
	}
	for _, warning := range result.Warnings {
		fmt.Fprintf(c.stderr, "warning: %s\n", warning)
	}
	fmt.Fprintf(c.stdout, "synced %d repositories and %d skills (%d created, %d updated, %d removed)\n",
		len(workspace.Effective.Repos), len(exports), len(result.Created), len(result.Updated), len(result.Removed))
	return nil
}

func (c *command) download(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("download", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	repoOnly := flags.Bool("repo-only", false, "ignore user and local overlays")
	frozen := flags.Bool("frozen", false, "fail instead of updating checksum files")
	offline := flags.Bool("offline", false, "use only cached repository snapshots")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod download [--repo-only] [--frozen] [--offline]")
	}
	lease, err := acquireCacheUsageLease()
	if err != nil {
		return err
	}
	defer lease.Close()
	workspace, err := resolveWorkspaceWithChecksums(ctx, *repoOnly, *offline, *frozen)
	if err != nil {
		return err
	}
	if err := reconcileSums(workspace, *frozen); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "downloaded %d repositories\n", len(workspace.Effective.Repos))
	return nil
}

func resolveWorkspace(ctx context.Context, repoOnly, offline bool) (*workspaceResolution, error) {
	return resolveWorkspaceWithChecksums(ctx, repoOnly, offline, false)
}

func resolveWorkspaceWithChecksums(ctx context.Context, repoOnly, offline, frozen bool) (*workspaceResolution, error) {
	root, err := findModuleRoot("")
	if err != nil {
		return nil, err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return nil, err
	}
	layers, err := engine.LoadLayersWithOptions(root, paths, engine.LoadLayerOptions{RepoOnly: repoOnly})
	if err != nil {
		return nil, err
	}
	loader, err := engine.NewLoader(paths, offline)
	if err != nil {
		return nil, err
	}
	repoSum, err := sumfile.Read(layers.RepoSumPath)
	if err != nil {
		return nil, err
	}
	workspace := &workspaceResolution{
		Root: root, Paths: paths, Layers: layers, Loader: loader, RepoOnly: repoOnly,
		RepoSum: repoSum, UserSum: sumfile.New(), LocalSum: sumfile.New(),
	}
	if !repoOnly && layers.UserPresent {
		workspace.UserSum, err = sumfile.Read(layers.UserSumPath)
		if err != nil {
			return nil, err
		}
	}
	if !repoOnly && layers.LocalPresent {
		workspace.LocalSum, err = sumfile.Read(layers.LocalSumPath)
		if err != nil {
			return nil, err
		}
	}
	view := layers.Effective
	if repoOnly {
		view = layers.Repo
	}
	workspace.Effective, err = resolveView(ctx, view, loader, checksumOwners(layers, repoOnly), map[checksumScope]*sumfile.File{
		checksumRepo: workspace.RepoSum, checksumUser: workspace.UserSum, checksumLocal: workspace.LocalSum,
	}, frozen)
	if err != nil {
		return nil, err
	}
	if err := registerCacheProject(paths, root); err != nil {
		return nil, err
	}
	return workspace, nil
}

func checksumOwners(layers engine.Layers, repoOnly bool) map[string]checksumScope {
	owners := make(map[string]checksumScope)
	if !repoOnly && layers.UserPresent {
		for _, repo := range layers.User.Repos {
			owners[repo.Path] = checksumUser
		}
	}
	for _, repo := range layers.Repo.Repos {
		owners[repo.Path] = checksumRepo
	}
	if !repoOnly && layers.LocalPresent {
		for _, repo := range layers.Local.Repos {
			owners[repo.Path] = checksumLocal
		}
	}
	return owners
}

func resolveView(ctx context.Context, file *modfile.File, loader *engine.Loader, owners map[string]checksumScope, sums map[checksumScope]*sumfile.File, frozen bool) (*resolvedView, error) {
	repoConfigs := make(map[string]modfile.Repo, len(file.Repos))
	for _, repo := range file.Repos {
		repoConfigs[repo.Path] = repo
	}
	replacements := make(map[string]modfile.Replace, len(file.Replaces))
	for _, replacement := range file.Replaces {
		replacements[replacement.Repo] = replacement
	}
	view := &resolvedView{}
	resolved := make(map[string]resolvedRepo)
	paths := make([]string, 0, len(repoConfigs))
	for path := range repoConfigs {
		paths = append(paths, path)
	}
	sort.Strings(paths)
	for _, path := range paths {
		repo := repoConfigs[path]
		scope, ok := owners[path]
		if !ok {
			return nil, fmt.Errorf("repository %s has no checksum owner", path)
		}
		item := resolvedRepo{Config: repo, ChecksumScope: scope}
		if replacement, ok := replacements[path]; ok {
			root, err := replacementRoot(replacement, file)
			if err != nil {
				return nil, fmt.Errorf("resolve local replacement for %s: %w", path, err)
			}
			item.LocalRoot = root
		} else {
			entry, err := loader.Load(ctx, repo, []*sumfile.File{sums[scope]}, frozen)
			if err != nil {
				return nil, fmt.Errorf("load %s@%s: %w", path, repo.Version, err)
			}
			item.Entry = &entry
		}
		resolved[path] = item
		view.Repos = append(view.Repos, item)
	}

	metadataNames := make(map[string]string)
	mappings := append([]modfile.Map(nil), file.Maps...)
	sort.Slice(mappings, func(i, j int) bool { return mappings[i].Alias < mappings[j].Alias })
	for _, mapping := range mappings {
		repository, ok := resolved[mapping.Repo]
		if !ok {
			return nil, fmt.Errorf("mapping references undeclared repository %s", mapping.Repo)
		}
		root := repository.LocalRoot
		if repository.Entry != nil {
			root = repository.Entry.Dir
		}
		metadata, err := skill.ValidateMapping(root, mapping.Dir, mapping.Alias)
		if err != nil {
			return nil, fmt.Errorf("validate mapping %s from %s: %w", mapping.Alias, mapping.Repo, err)
		}
		if prior, exists := metadataNames[metadata.Name]; exists && prior != mapping.Alias {
			return nil, fmt.Errorf("SKILL.md name %q is mapped by both %s and %s", metadata.Name, prior, mapping.Alias)
		}
		metadataNames[metadata.Name] = mapping.Alias
		view.Mappings = append(view.Mappings, resolvedMapping{
			Config: mapping, Repository: repository, Dir: filepath.Join(root, filepath.Clean(mapping.Dir)),
			MetadataName: metadata.Name, Description: metadata.Description,
		})
	}
	return view, nil
}

func replacementRoot(replacement modfile.Replace, file *modfile.File) (string, error) {
	path := replacement.LocalPath
	if !filepath.IsAbs(path) {
		base := filepath.Dir(file.Path)
		if replacement.Pos.File != "" {
			base = filepath.Dir(replacement.Pos.File)
		}
		path = filepath.Join(base, path)
	}
	absolute, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(absolute)
	if err != nil {
		return "", err
	}
	info, err := os.Stat(resolved)
	if err != nil {
		return "", err
	}
	if !info.IsDir() {
		return "", fmt.Errorf("%s is not a directory", resolved)
	}
	return resolved, nil
}

func reconcileSums(workspace *workspaceResolution, frozen bool) error {
	if err := recordViewSums(workspace.Effective, workspace, frozen); err != nil {
		return err
	}
	if frozen {
		return nil
	}
	if err := workspace.RepoSum.Write(workspace.Layers.RepoSumPath); err != nil {
		return err
	}
	if workspace.Layers.UserPresent {
		if err := workspace.UserSum.Write(workspace.Layers.UserSumPath); err != nil {
			return err
		}
	}
	if workspace.Layers.LocalPresent {
		if err := workspace.LocalSum.Write(workspace.Layers.LocalSumPath); err != nil {
			return err
		}
	}
	return nil
}

func recordViewSums(view *resolvedView, workspace *workspaceResolution, frozen bool) error {
	for _, repo := range view.Repos {
		if repo.Entry == nil {
			continue
		}
		checksum := sumfile.Entry{Module: repo.Entry.ModulePath, Version: repo.Entry.Version, Hash: repo.Entry.Hash}
		destination := workspace.sumFor(repo.ChecksumScope)
		found, err := destination.Check(checksum)
		if err != nil {
			return err
		}
		if found {
			continue
		}
		if frozen {
			return fmt.Errorf("missing checksum for %s@%s in frozen mode", checksum.Module, checksum.Version)
		}
		if err := destination.Add(checksum); err != nil {
			return err
		}
	}
	return nil
}

func (workspace *workspaceResolution) sumFor(scope checksumScope) *sumfile.File {
	switch scope {
	case checksumRepo:
		return workspace.RepoSum
	case checksumUser:
		return workspace.UserSum
	case checksumLocal:
		return workspace.LocalSum
	default:
		panic("invalid checksum scope")
	}
}

func projectionExports(view *resolvedView) []linker.Export {
	exports := make([]linker.Export, 0, len(view.Mappings))
	for _, mapping := range view.Mappings {
		exports = append(exports, linker.Export{Name: mapping.Config.Alias, Dir: mapping.Dir})
	}
	return exports
}

func (c *command) list(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("list", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	reposOnly := flags.Bool("repos", false, "list repositories instead of mappings")
	jsonOutput := flags.Bool("json", false, "print JSON")
	repoOnly := flags.Bool("repo-only", false, "ignore user and local overlays")
	offline := flags.Bool("offline", false, "use only cached snapshots")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod list [--repos] [--json] [--repo-only] [--offline]")
	}
	lease, err := acquireCacheUsageLease()
	if err != nil {
		return err
	}
	defer lease.Close()
	workspace, err := resolveWorkspace(ctx, *repoOnly, *offline)
	if err != nil {
		return err
	}
	if *jsonOutput {
		return json.NewEncoder(c.stdout).Encode(workspace.Effective)
	}
	if *reposOnly {
		for _, item := range workspace.Effective.Repos {
			version := item.Config.Version
			if item.LocalRoot != "" {
				version += " => " + item.LocalRoot
			}
			fmt.Fprintf(c.stdout, "%s\t%s\n", item.Config.Path, version)
		}
		return nil
	}
	for _, item := range workspace.Effective.Mappings {
		fmt.Fprintf(c.stdout, "%s\t%s\t%s@%s:%s\n", item.Config.Alias, item.MetadataName, item.Config.Repo, item.Repository.Config.Version, item.Config.Dir)
	}
	return nil
}

func (c *command) verify(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("verify", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	var agents agentFlags
	flags.Var(&agents, "agent", "target agent (repeatable or comma-separated)")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod verify [--agent NAME]")
	}
	lease, err := acquireCacheUsageLease()
	if err != nil {
		return err
	}
	defer lease.Close()
	workspace, err := resolveWorkspaceWithChecksums(ctx, false, true, true)
	if err != nil {
		return err
	}
	for _, repo := range workspace.Effective.Repos {
		if repo.Entry != nil {
			if err := workspace.Loader.Cache.Verify(*repo.Entry); err != nil {
				return err
			}
		}
	}
	projector, err := linker.New(workspace.Paths.State)
	if err != nil {
		return err
	}
	if err := projector.Verify(workspace.Root, projectionExports(workspace.Effective), agents); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "verified %d repositories and %d skills\n", len(workspace.Effective.Repos), len(workspace.Effective.Mappings))
	return nil
}
