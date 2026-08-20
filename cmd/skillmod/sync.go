package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/resolve"
	"github.com/suhaibinator/skillmod/internal/skill"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

type workspaceResolution struct {
	Root             string
	Paths            config.Paths
	Layers           engine.Layers
	Loader           *engine.Loader
	RepoEntries      engine.EntryLookup
	BaseEntries      engine.EntryLookup
	EffectiveEntries engine.EntryLookup
	Repo             *resolve.Result
	Base             *resolve.Result
	Effective        *resolve.Result
	RepoOnly         bool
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
	repoOnly := flags.Bool("repo-only", false, "ignore user and repository-local overlays")
	frozen := flags.Bool("frozen", false, "fail instead of updating checksum files")
	offline := flags.Bool("offline", false, "use only the local module cache")
	jsonOutput := flags.Bool("json", false, "print JSON")
	var agents agentFlags
	flags.Var(&agents, "agent", "target agent (repeatable or comma-separated)")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME]")
	}
	workspace, err := resolveWorkspaceWithChecksums(ctx, *repoOnly, *offline, *frozen)
	if err != nil {
		return err
	}
	if err := reconcileSums(workspace, *frozen); err != nil {
		return err
	}
	exports, err := projectionExports(workspace)
	if err != nil {
		return err
	}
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
			Modules int           `json:"modules"`
			Skills  int           `json:"skills"`
			Links   linker.Result `json:"links"`
		}{Modules: len(workspace.Effective.BuildList) - 1, Skills: len(exports), Links: result})
	}
	for _, warning := range result.Warnings {
		fmt.Fprintf(c.stderr, "warning: %s\n", warning)
	}
	fmt.Fprintf(c.stdout, "synced %d modules and %d skills (%d created, %d updated, %d removed)\n",
		len(workspace.Effective.BuildList)-1, len(exports), len(result.Created), len(result.Updated), len(result.Removed))
	return nil
}

func (c *command) download(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("download", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	repoOnly := flags.Bool("repo-only", false, "ignore user and repository-local overlays")
	frozen := flags.Bool("frozen", false, "fail instead of updating checksum files")
	offline := flags.Bool("offline", false, "use only the local module cache")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return errors.New("usage: skillmod download [--repo-only] [--frozen] [--offline]")
	}
	workspace, err := resolveWorkspaceWithChecksums(ctx, *repoOnly, *offline, *frozen)
	if err != nil {
		return err
	}
	if err := reconcileSums(workspace, *frozen); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "downloaded %d modules\n", len(workspace.Effective.BuildList)-1)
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
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return nil, err
	}
	layers, err := engine.LoadLayersWithOptions(root, paths, engine.LoadLayerOptions{RepoOnly: repoOnly})
	if err != nil {
		return nil, err
	}
	loader, err := engine.NewLoader(paths, credentials, offline)
	if err != nil {
		return nil, err
	}
	repoSum, err := sumfile.Read(layers.RepoSumPath)
	if err != nil {
		return nil, err
	}
	repoLoader := loader.ForResolution([]*sumfile.File{repoSum}, frozen)
	repoResult, err := resolve.Resolve(ctx, layers.Repo, repoLoader)
	if err != nil {
		return nil, err
	}
	workspace := &workspaceResolution{
		Root: root, Paths: paths, Layers: layers, Loader: loader,
		RepoEntries: repoLoader, BaseEntries: repoLoader, EffectiveEntries: repoLoader,
		Repo: repoResult, Base: repoResult, Effective: repoResult, RepoOnly: repoOnly,
	}
	if repoOnly {
		return workspace, nil
	}
	userSum := sumfile.New()
	if layers.UserPresent || layers.LocalPresent {
		userSum, err = sumfile.Read(layers.UserSumPath)
		if err != nil {
			return nil, err
		}
	}
	if layers.UserPresent {
		baseLoader := loader.ForResolution([]*sumfile.File{repoSum, userSum}, frozen)
		workspace.Base, err = resolve.Resolve(ctx, layers.Base, baseLoader)
		if err != nil {
			return nil, err
		}
		workspace.BaseEntries = baseLoader
		workspace.EffectiveEntries = baseLoader
		workspace.Effective = workspace.Base
	}
	if layers.LocalPresent {
		localSum, readErr := sumfile.Read(layers.LocalSumPath)
		if readErr != nil {
			return nil, readErr
		}
		effectiveLoader := loader.ForResolution([]*sumfile.File{repoSum, userSum, localSum}, frozen)
		workspace.Effective, err = resolve.Resolve(ctx, layers.Base, effectiveLoader, layers.Local)
		if err != nil {
			return nil, err
		}
		workspace.EffectiveEntries = effectiveLoader
	}
	return workspace, nil
}

func reconcileSums(workspace *workspaceResolution, frozen bool) error {
	repoSum, err := sumfile.Read(workspace.Layers.RepoSumPath)
	if err != nil {
		return err
	}
	if err := recordBuildSums(workspace.Repo, workspace.RepoEntries, repoSum, []*sumfile.File{repoSum}, frozen); err != nil {
		return err
	}
	if workspace.RepoOnly {
		if frozen {
			return nil
		}
		return repoSum.Write(workspace.Layers.RepoSumPath)
	}
	userSum := sumfile.New()
	if !workspace.RepoOnly && (workspace.Layers.UserPresent || workspace.Layers.LocalPresent) {
		userSum, err = sumfile.Read(workspace.Layers.UserSumPath)
		if err != nil {
			return err
		}
	}
	localSum := sumfile.New()
	if !workspace.RepoOnly && workspace.Layers.LocalPresent {
		localSum, err = sumfile.Read(workspace.Layers.LocalSumPath)
		if err != nil {
			return err
		}
	}
	if workspace.Layers.UserPresent {
		if err := recordBuildSums(workspace.Base, workspace.BaseEntries, userSum, []*sumfile.File{repoSum, userSum}, frozen); err != nil {
			return err
		}
	}
	if workspace.Layers.LocalPresent {
		if err := recordBuildSums(workspace.Effective, workspace.EffectiveEntries, localSum, []*sumfile.File{repoSum, userSum, localSum}, frozen); err != nil {
			return err
		}
	}
	if frozen {
		return nil
	}
	if err := repoSum.Write(workspace.Layers.RepoSumPath); err != nil {
		return err
	}
	if workspace.Layers.UserPresent {
		if err := userSum.Write(workspace.Layers.UserSumPath); err != nil {
			return err
		}
	}
	if workspace.Layers.LocalPresent {
		if err := localSum.Write(workspace.Layers.LocalSumPath); err != nil {
			return err
		}
	}
	return nil
}

func recordBuildSums(result *resolve.Result, entries engine.EntryLookup, destination *sumfile.File, all []*sumfile.File, frozen bool) error {
	for _, selected := range result.BuildList {
		if selected.Root || selected.LocalPath != "" {
			continue
		}
		if _, ok := entries.Entry(selected.Path, selected.Version); !ok {
			return fmt.Errorf("module %s@%s was resolved without a cache entry", selected.Path, selected.Version)
		}
	}
	// MVS may parse manifests for versions which are later superseded. Record
	// those accepted artifacts as well so a subsequent frozen resolution can
	// authenticate them before parsing and following their requirements.
	for _, entry := range entries.Entries() {
		checksums := []sumfile.Entry{
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash},
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: entry.ModHash},
		}
		for _, checksum := range checksums {
			observed := false
			for _, sums := range all {
				found, err := sums.Check(checksum)
				if err != nil {
					return err
				}
				observed = observed || found
			}
			if observed {
				continue
			}
			if frozen {
				return fmt.Errorf("missing checksum for %s@%s in frozen mode", checksum.Module, checksum.Version)
			}
			if err := destination.Add(checksum); err != nil {
				return err
			}
		}
	}
	return nil
}

func projectionExports(workspace *workspaceResolution) ([]linker.Export, error) {
	modules := make(map[string]resolve.Module, len(workspace.Effective.BuildList))
	for _, item := range workspace.Effective.BuildList {
		modules[item.Path] = item
	}
	exports := make([]linker.Export, 0, len(workspace.Effective.Skills))
	for _, selected := range workspace.Effective.Skills {
		module, ok := modules[selected.ModulePath]
		if !ok {
			return nil, fmt.Errorf("selected skill %s has no module", selected.Selector)
		}
		var moduleRoot string
		switch {
		case module.Root:
			moduleRoot = workspace.Root
		case module.LocalPath != "":
			moduleRoot = module.LocalPath
		default:
			entry, found := workspace.EffectiveEntries.Entry(module.Path, module.Version)
			if !found {
				return nil, fmt.Errorf("selected skill %s has no cached module", selected.Selector)
			}
			moduleRoot = entry.Dir
		}
		metadata, err := skill.ValidateExport(moduleRoot, selected.Dir, selected.Name)
		if err != nil {
			return nil, fmt.Errorf("validate %s: %w", selected.Selector, err)
		}
		if metadata.Name != selected.Name {
			return nil, fmt.Errorf("skill name mismatch for %s", selected.Selector)
		}
		exports = append(exports, linker.Export{Name: selected.Name, Dir: filepath.Join(moduleRoot, filepath.Clean(selected.Dir))})
	}
	sort.Slice(exports, func(i, j int) bool { return exports[i].Name < exports[j].Name })
	return exports, nil
}

func (c *command) list(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("list", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	modulesOnly := flags.Bool("modules", false, "list modules instead of effective skills")
	jsonOutput := flags.Bool("json", false, "print JSON")
	repoOnly := flags.Bool("repo-only", false, "ignore user and local overlays")
	offline := flags.Bool("offline", false, "use only cached modules")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	workspace, err := resolveWorkspace(ctx, *repoOnly, *offline)
	if err != nil {
		return err
	}
	if *jsonOutput {
		return json.NewEncoder(c.stdout).Encode(workspace.Effective)
	}
	if *modulesOnly {
		for _, item := range workspace.Effective.BuildList {
			version := item.Version
			if item.Root {
				version = "(root)"
			} else if item.LocalPath != "" {
				version += " => " + item.LocalPath
			}
			fmt.Fprintf(c.stdout, "%s\t%s\n", item.Path, version)
		}
		return nil
	}
	for _, item := range workspace.Effective.Skills {
		scope := "dependency"
		if item.Root {
			scope = "root"
		}
		fmt.Fprintf(c.stdout, "%s\t%s@%s\t%s\n", item.Name, item.ModulePath, item.ModuleVersion, scope)
	}
	return nil
}

func (c *command) graph(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("graph", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	workspace, err := resolveWorkspace(ctx, false, false)
	if err != nil {
		return err
	}
	for _, item := range workspace.Effective.BuildList {
		from := item.Path
		if !item.Root {
			from += "@" + item.Version
		}
		for _, requirement := range item.File.Requires {
			fmt.Fprintf(c.stdout, "%s %s@%s\n", from, requirement.Path, requirement.Version)
		}
	}
	for _, item := range workspace.Effective.Skills {
		for _, dependency := range item.Dependencies {
			fmt.Fprintf(c.stdout, "%s %s\n", item.Selector, dependency)
		}
	}
	return nil
}

func (c *command) why(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("why", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 {
		return errors.New("usage: skillmod why <module-or-skill>")
	}
	workspace, err := resolveWorkspace(ctx, false, false)
	if err != nil {
		return err
	}
	path, ok := workspace.Effective.Why[flags.Arg(0)]
	if !ok {
		return fmt.Errorf("%s is not in the effective graph", flags.Arg(0))
	}
	for _, step := range path {
		fmt.Fprintln(c.stdout, step)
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
	workspace, err := resolveWorkspaceWithChecksums(ctx, false, true, true)
	if err != nil {
		return err
	}
	if err := verifyBuildSums(workspace); err != nil {
		return err
	}
	exports, err := projectionExports(workspace)
	if err != nil {
		return err
	}
	projector, err := linker.New(workspace.Paths.State)
	if err != nil {
		return err
	}
	if err := projector.Verify(workspace.Root, exports, agents); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "verified %d cached modules and %d projected skills\n", len(workspace.Effective.BuildList)-1, len(exports))
	return nil
}

func verifyBuildSums(workspace *workspaceResolution) error {
	repoSum, err := sumfile.Read(workspace.Layers.RepoSumPath)
	if err != nil {
		return err
	}
	if err := verifyResultSums(workspace.Repo, workspace.Loader, workspace.RepoEntries, []*sumfile.File{repoSum}); err != nil {
		return err
	}
	userSum := sumfile.New()
	if workspace.Layers.UserPresent || workspace.Layers.LocalPresent {
		userSum, err = sumfile.Read(workspace.Layers.UserSumPath)
		if err != nil {
			return err
		}
	}
	if workspace.Layers.UserPresent {
		if err := verifyResultSums(workspace.Base, workspace.Loader, workspace.BaseEntries, []*sumfile.File{repoSum, userSum}); err != nil {
			return err
		}
	}
	localSum := sumfile.New()
	if workspace.Layers.LocalPresent {
		localSum, err = sumfile.Read(workspace.Layers.LocalSumPath)
		if err != nil {
			return err
		}
	}
	if workspace.Layers.LocalPresent {
		if err := verifyResultSums(workspace.Effective, workspace.Loader, workspace.EffectiveEntries, []*sumfile.File{repoSum, userSum, localSum}); err != nil {
			return err
		}
	}
	return nil
}

func verifyResultSums(result *resolve.Result, loader *engine.Loader, entries engine.EntryLookup, sums []*sumfile.File) error {
	for _, module := range result.BuildList {
		if module.Root || module.LocalPath != "" {
			continue
		}
		entry, ok := entries.Entry(module.Path, module.Version)
		if !ok {
			return fmt.Errorf("missing cache entry for %s@%s", module.Path, module.Version)
		}
		if err := loader.Cache.Verify(entry); err != nil {
			return err
		}
		for _, checksum := range []sumfile.Entry{
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Tree, Hash: entry.Hash},
			{Module: entry.ModulePath, Version: entry.Version, Kind: sumfile.Manifest, Hash: entry.ModHash},
		} {
			found := false
			for _, file := range sums {
				present, err := file.Check(checksum)
				if err != nil {
					return err
				}
				found = found || present
			}
			if !found {
				return fmt.Errorf("missing checksum for %s@%s", checksum.Module, checksum.Version)
			}
		}
	}
	return nil
}
