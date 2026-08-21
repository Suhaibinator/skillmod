package app

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/skill"
	"github.com/suhaibinator/skillmod/internal/sumfile"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type resolvedWorkspace struct {
	layers engine.Layers
	loader *engine.Loader
	repos  []resolvedRepo
	skills []resolvedSkill
	sums   map[Scope]*sumfile.File
}

type resolvedRepo struct {
	config modfile.Repo
	scope  Scope
	entry  *modcache.Entry
	root   string
}

type resolvedSkill struct {
	config    modfile.Map
	directory string
	metadata  skill.Metadata
}

// Inspect resolves the effective workspace and returns structured repository
// and skill metadata without writing checksum files or changing projections.
// Existing checksums are still enforced before cached content is exposed.
func (manager *Manager) Inspect(ctx context.Context, options DownloadOptions) (DownloadResult, error) {
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return DownloadResult{}, err
	}
	defer lease.Close()
	workspace, err := manager.resolve(ctx, options)
	if err != nil {
		return DownloadResult{}, err
	}
	return workspace.result(), nil
}

// InspectResolved returns the resolved view encoded by `skillmod list
// --json` before the application-layer refactor. Keeping this adapter here
// lets the CLI retain that contract without bypassing Manager.
func (manager *Manager) InspectResolved(ctx context.Context, options DownloadOptions) (InspectView, error) {
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return InspectView{}, err
	}
	defer lease.Close()
	workspace, err := manager.resolve(ctx, options)
	if err != nil {
		return InspectView{}, err
	}
	return workspace.inspectView(), nil
}

// ResolveVersion resolves a tag, commit, pseudo-version, or latest query.
func (manager *Manager) ResolveVersion(ctx context.Context, request VersionRequest) (Version, error) {
	if strings.TrimSpace(request.Repository) == "" || strings.TrimSpace(request.Query) == "" {
		return Version{}, errors.New("repository and query are required")
	}
	locator, err := manager.locator(request.Repository, request.Source)
	if err != nil {
		return Version{}, err
	}
	loader, err := engine.NewLoader(manager.paths, request.Offline)
	if err != nil {
		return Version{}, err
	}
	return loader.ResolveVersion(ctx, request.Repository, request.Query, locator)
}

// ListVersions returns available semantic versions newest first.
func (manager *Manager) ListVersions(ctx context.Context, request VersionRequest) ([]Version, error) {
	if strings.TrimSpace(request.Repository) == "" {
		return nil, errors.New("repository is required")
	}
	locator, err := manager.locator(request.Repository, request.Source)
	if err != nil {
		return nil, err
	}
	loader, err := engine.NewLoader(manager.paths, request.Offline)
	if err != nil {
		return nil, err
	}
	return loader.Versions(ctx, request.Repository, locator)
}

func (manager *Manager) locator(repository, explicit string) (*modfile.Source, error) {
	if explicit != "" {
		return &modfile.Source{URL: explicit}, nil
	}
	layers, err := engine.LoadLayers(manager.root, manager.paths)
	if err != nil {
		return nil, err
	}
	for _, item := range layers.Effective.Repos {
		if item.Path == repository && item.Source != nil {
			return item.Source, nil
		}
	}
	return nil, fmt.Errorf("repository %s is not declared and no Git source was provided", repository)
}

// Download resolves and checksum-gates every effective repository and mapped
// skill without modifying projections.
func (manager *Manager) Download(ctx context.Context, options DownloadOptions) (DownloadResult, error) {
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return DownloadResult{}, err
	}
	defer lease.Close()
	workspace, err := manager.resolve(ctx, options)
	if err != nil {
		return DownloadResult{}, err
	}
	if err := manager.reconcileSums(workspace, options.Frozen); err != nil {
		return DownloadResult{}, err
	}
	return workspace.result(), nil
}

// Sync downloads and verifies repositories, updates sums, and reconciles skill
// projections for the selected (or auto-detected) agents.
func (manager *Manager) Sync(ctx context.Context, options SyncOptions) (SyncResult, error) {
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return SyncResult{}, err
	}
	defer lease.Close()
	workspace, err := manager.resolve(ctx, options.DownloadOptions)
	if err != nil {
		return SyncResult{}, err
	}
	if err := manager.reconcileSums(workspace, options.Frozen); err != nil {
		return SyncResult{}, err
	}
	projector, err := linker.New(manager.paths.State)
	if err != nil {
		return SyncResult{}, err
	}
	links, err := projector.Reconcile(ctx, manager.root, workspace.exports(), options.Agents)
	if err != nil {
		return SyncResult{}, err
	}
	return SyncResult{DownloadResult: workspace.result(), Links: links}, nil
}

// Verify performs an offline, frozen verification of sums, cache trees,
// mapped skill metadata, and projections.
func (manager *Manager) Verify(ctx context.Context, options VerifyOptions) (VerifyResult, error) {
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return VerifyResult{}, err
	}
	defer lease.Close()
	workspace, err := manager.resolve(ctx, DownloadOptions{Offline: true, Frozen: true})
	if err != nil {
		return VerifyResult{}, err
	}
	for _, repository := range workspace.repos {
		if repository.entry != nil {
			if err := workspace.loader.Cache.Verify(*repository.entry); err != nil {
				return VerifyResult{}, err
			}
		}
	}
	projector, err := linker.New(manager.paths.State)
	if err != nil {
		return VerifyResult{}, err
	}
	if err := projector.Verify(manager.root, workspace.exports(), options.Agents); err != nil {
		return VerifyResult{}, err
	}
	return VerifyResult{Repositories: len(workspace.repos), Skills: len(workspace.skills)}, nil
}

func (manager *Manager) resolve(ctx context.Context, options DownloadOptions) (*resolvedWorkspace, error) {
	layers, err := engine.LoadLayersWithOptions(manager.root, manager.paths, engine.LoadLayerOptions{RepoOnly: options.RepoOnly})
	if err != nil {
		return nil, err
	}
	loader, err := engine.NewLoader(manager.paths, options.Offline)
	if err != nil {
		return nil, err
	}
	sums := map[Scope]*sumfile.File{ScopeRepo: sumfile.New(), ScopeUser: sumfile.New(), ScopeLocal: sumfile.New()}
	sums[ScopeRepo], err = sumfile.Read(layers.RepoSumPath)
	if err != nil {
		return nil, err
	}
	if !options.RepoOnly && layers.UserPresent {
		sums[ScopeUser], err = sumfile.Read(layers.UserSumPath)
		if err != nil {
			return nil, err
		}
	}
	if !options.RepoOnly && layers.LocalPresent {
		sums[ScopeLocal], err = sumfile.Read(layers.LocalSumPath)
		if err != nil {
			return nil, err
		}
	}
	file := layers.Effective
	if options.RepoOnly {
		file = layers.Repo
	}
	owners := repositoryOwners(layers, options.RepoOnly)
	replacements := replacementIndex(file)
	workspace := &resolvedWorkspace{layers: layers, loader: loader, sums: sums}
	resolved := make(map[string]resolvedRepo, len(file.Repos))
	repositories := append([]modfile.Repo(nil), file.Repos...)
	sort.Slice(repositories, func(i, j int) bool { return repositories[i].Path < repositories[j].Path })
	for _, repository := range repositories {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		scope, ok := owners[repository.Path]
		if !ok {
			return nil, fmt.Errorf("repository %s has no checksum owner", repository.Path)
		}
		resolvedRepository := resolvedRepo{config: repository, scope: scope}
		if replacement, ok := replacements[repository.Path]; ok {
			resolvedRepository.root, err = resolveReplacementRoot(replacement, file)
			if err != nil {
				return nil, fmt.Errorf("resolve local replacement for %s: %w", repository.Path, err)
			}
		} else {
			entry, loadErr := loader.Load(ctx, repository, []*sumfile.File{sums[scope]}, options.Frozen)
			if loadErr != nil {
				return nil, fmt.Errorf("load %s@%s: %w", repository.Path, repository.Version, loadErr)
			}
			resolvedRepository.entry = &entry
			resolvedRepository.root = entry.Dir
		}
		resolved[repository.Path] = resolvedRepository
		workspace.repos = append(workspace.repos, resolvedRepository)
	}
	mappings := append([]modfile.Map(nil), file.Maps...)
	sort.Slice(mappings, func(i, j int) bool { return mappings[i].Alias < mappings[j].Alias })
	metadataNames := make(map[string]string)
	for _, mapping := range mappings {
		repository, ok := resolved[mapping.Repo]
		if !ok {
			return nil, fmt.Errorf("mapping references undeclared repository %s", mapping.Repo)
		}
		metadata, validateErr := skill.ValidateMapping(repository.root, mapping.Dir, mapping.Alias)
		if validateErr != nil {
			return nil, fmt.Errorf("validate mapping %s from %s: %w", mapping.Alias, mapping.Repo, validateErr)
		}
		if prior := metadataNames[metadata.Name]; prior != "" && prior != mapping.Alias {
			return nil, fmt.Errorf("SKILL.md name %q is mapped by both %s and %s", metadata.Name, prior, mapping.Alias)
		}
		metadataNames[metadata.Name] = mapping.Alias
		workspace.skills = append(workspace.skills, resolvedSkill{
			config: mapping, directory: filepath.Join(repository.root, filepath.Clean(mapping.Dir)), metadata: metadata,
		})
	}
	if err := manager.registerProject(); err != nil {
		return nil, err
	}
	return workspace, nil
}

func repositoryOwners(layers engine.Layers, repoOnly bool) map[string]Scope {
	owners := make(map[string]Scope)
	if !repoOnly && layers.UserPresent {
		for _, repository := range layers.User.Repos {
			owners[repository.Path] = ScopeUser
		}
	}
	for _, repository := range layers.Repo.Repos {
		owners[repository.Path] = ScopeRepo
	}
	if !repoOnly && layers.LocalPresent {
		for _, repository := range layers.Local.Repos {
			owners[repository.Path] = ScopeLocal
		}
	}
	return owners
}

func (manager *Manager) reconcileSums(workspace *resolvedWorkspace, frozen bool) error {
	for _, repository := range workspace.repos {
		if repository.entry == nil {
			continue
		}
		checksum := sumfile.Entry{Module: repository.entry.ModulePath, Version: repository.entry.Version, Hash: repository.entry.Hash}
		found, err := workspace.sums[repository.scope].Check(checksum)
		if err != nil {
			return err
		}
		if found {
			continue
		}
		if frozen {
			return fmt.Errorf("missing checksum for %s@%s in frozen mode", checksum.Module, checksum.Version)
		}
		if err := workspace.sums[repository.scope].Add(checksum); err != nil {
			return err
		}
	}
	if frozen {
		return nil
	}
	if err := workspace.sums[ScopeRepo].Write(workspace.layers.RepoSumPath); err != nil {
		return err
	}
	if workspace.layers.UserPresent {
		if err := workspace.sums[ScopeUser].Write(workspace.layers.UserSumPath); err != nil {
			return err
		}
	}
	if workspace.layers.LocalPresent {
		if err := workspace.sums[ScopeLocal].Write(workspace.layers.LocalSumPath); err != nil {
			return err
		}
	}
	return nil
}

func (workspace *resolvedWorkspace) exports() []linker.Export {
	exports := make([]linker.Export, 0, len(workspace.skills))
	for _, item := range workspace.skills {
		exports = append(exports, linker.Export{Name: item.config.Alias, Dir: item.directory})
	}
	return exports
}

func (workspace *resolvedWorkspace) result() DownloadResult {
	result := DownloadResult{
		Repositories: make([]ResolvedRepository, 0, len(workspace.repos)),
		Skills:       make([]ResolvedSkill, 0, len(workspace.skills)),
	}
	for _, item := range workspace.repos {
		repository := Repository{Path: item.config.Path, Version: item.config.Version}
		if item.config.Source != nil {
			repository.Source = item.config.Source.URL
		}
		resolved := ResolvedRepository{Repository: repository, Scope: item.scope, Directory: item.root}
		if item.entry != nil {
			resolved.Hash = item.entry.Hash
		} else {
			resolved.LocalPath = item.root
		}
		result.Repositories = append(result.Repositories, resolved)
	}
	for _, item := range workspace.skills {
		result.Skills = append(result.Skills, ResolvedSkill{
			Mapping:      Mapping{Repo: item.config.Repo, Dir: item.config.Dir, Alias: item.config.Alias},
			MetadataName: item.metadata.Name, Description: item.metadata.Description, Directory: item.directory,
		})
	}
	return result
}

func (workspace *resolvedWorkspace) inspectView() InspectView {
	view := InspectView{Repos: make([]InspectRepository, 0, len(workspace.repos)), Mappings: make([]InspectMapping, 0, len(workspace.skills))}
	repositories := make(map[string]InspectRepository, len(workspace.repos))
	for _, item := range workspace.repos {
		repository := InspectRepository{
			Config: item.config, Entry: item.entry, LocalRoot: item.root,
			ChecksumScope: inspectChecksumScope(item.scope),
		}
		if item.entry != nil {
			repository.LocalRoot = ""
		}
		repositories[item.config.Path] = repository
		view.Repos = append(view.Repos, repository)
	}
	for _, item := range workspace.skills {
		view.Mappings = append(view.Mappings, InspectMapping{
			Config: item.config, Repository: repositories[item.config.Repo], Dir: item.directory,
			MetadataName: item.metadata.Name, Description: item.metadata.Description,
		})
	}
	return view
}

func inspectChecksumScope(scope Scope) uint8 {
	switch scope {
	case ScopeUser:
		return 1
	case ScopeLocal:
		return 2
	default:
		return 0
	}
}

// DiscoverSkills scans one immutable snapshot (or its active local
// replacement) for directories containing valid SKILL.md files.
func (manager *Manager) DiscoverSkills(ctx context.Context, request DiscoverRequest) ([]DiscoveredSkill, error) {
	if request.Repository == "" {
		return nil, errors.New("repository is required")
	}
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return nil, err
	}
	defer lease.Close()
	layers, err := engine.LoadLayers(manager.root, manager.paths)
	if err != nil {
		return nil, err
	}
	var selected *modfile.Repo
	for i := range layers.Effective.Repos {
		if layers.Effective.Repos[i].Path == request.Repository {
			selected = &layers.Effective.Repos[i]
			break
		}
	}
	var root string
	if selected != nil && request.Version == "" && request.Source == "" {
		if replacement, ok := replacementIndex(layers.Effective)[request.Repository]; ok {
			root, err = resolveReplacementRoot(replacement, layers.Effective)
		}
	}
	if err != nil {
		return nil, err
	}
	if root == "" {
		version, sourceURL := request.Version, request.Source
		if selected != nil {
			if version == "" {
				version = selected.Version
			}
			if sourceURL == "" && selected.Source != nil {
				sourceURL = selected.Source.URL
			}
		}
		if version == "" || sourceURL == "" {
			return nil, errors.New("version and Git source are required for an undeclared repository")
		}
		loader, loadErr := engine.NewLoader(manager.paths, request.Offline)
		if loadErr != nil {
			return nil, loadErr
		}
		entry, loadErr := loader.Load(ctx, modfile.Repo{Path: request.Repository, Version: version, Source: &modfile.Source{URL: sourceURL}}, nil, false)
		if loadErr != nil {
			return nil, loadErr
		}
		root = entry.Dir
	}
	var discovered []DiscoveredSkill
	err = filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if entry.IsDir() && entry.Name() == ".git" {
			return filepath.SkipDir
		}
		if entry.Type()&os.ModeSymlink != 0 {
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.IsDir() || entry.Name() != "SKILL.md" {
			return nil
		}
		directory := filepath.Dir(path)
		relative, relErr := filepath.Rel(root, directory)
		if relErr != nil {
			return relErr
		}
		item := DiscoveredSkill{Dir: filepath.ToSlash(relative)}
		metadata, loadErr := skill.Load(directory)
		if loadErr != nil {
			item.Error = loadErr.Error()
		} else {
			item.Name, item.Description = metadata.Name, metadata.Description
		}
		discovered = append(discovered, item)
		return nil
	})
	if err != nil {
		return nil, err
	}
	sort.Slice(discovered, func(i, j int) bool { return discovered[i].Dir < discovered[j].Dir })
	if err := manager.registerProject(); err != nil {
		return nil, err
	}
	return discovered, nil
}

// CheckUpdates returns a draft candidate and never writes it.
func (manager *Manager) CheckUpdates(ctx context.Context, request UpdateRequest) (UpdateResult, error) {
	scope := request.Scope
	if scope == "" {
		scope = ScopeRepo
	}
	document, err := manager.ReadLayer(scope)
	if err != nil {
		return UpdateResult{}, err
	}
	manifest := document.Manifest.clone()
	if request.Manifest != nil {
		if _, err := manager.ValidateCandidate(scope, *request.Manifest); err != nil {
			return UpdateResult{}, err
		}
		manifest = request.Manifest.clone()
	}
	targets := make(map[string]struct{}, len(request.Repositories))
	for _, repository := range request.Repositories {
		targets[repository] = struct{}{}
	}
	loader, err := engine.NewLoader(manager.paths, request.Offline)
	if err != nil {
		return UpdateResult{}, err
	}
	result := UpdateResult{Manifest: manifest}
	for index, repository := range result.Manifest.Repos {
		if len(targets) > 0 {
			if _, ok := targets[repository.Path]; !ok {
				continue
			}
		}
		versions, listErr := loader.Versions(ctx, repository.Path, &modfile.Source{URL: repository.Source})
		if listErr != nil {
			return UpdateResult{}, fmt.Errorf("list %s versions: %w", repository.Path, listErr)
		}
		major := semver.Major(repository.Version)
		pseudo := module.IsPseudoVersion(repository.Version)
		for _, candidate := range versions {
			if semver.Prerelease(candidate.Version) != "" || (!pseudo && semver.Major(candidate.Version) != major) || semver.Compare(candidate.Version, repository.Version) <= 0 {
				continue
			}
			result.Manifest.Repos[index].Version = candidate.Version
			result.Changes = append(result.Changes, VersionChange{Repository: repository.Path, From: repository.Version, To: candidate.Version})
			break
		}
		delete(targets, repository.Path)
	}
	for target := range targets {
		return UpdateResult{}, fmt.Errorf("repository %s is not declared in %s", target, document.Path)
	}
	return result, nil
}

// Tidy removes unused committed repositories, their replacements, and stale
// committed sums using the same preservation rule as the CLI.
func (manager *Manager) Tidy(ctx context.Context, request TidyRequest) (TidyResult, error) {
	if err := ctx.Err(); err != nil {
		return TidyResult{}, err
	}
	manager.mu.Lock()
	defer manager.mu.Unlock()
	document, err := manager.ReadLayer(ScopeRepo)
	if err != nil {
		return TidyResult{}, err
	}
	if request.ExpectedRevision == "" {
		return TidyResult{}, errors.New("expectedRevision is required")
	}
	if request.ExpectedRevision != document.Revision {
		return TidyResult{}, &ConflictError{Scope: ScopeRepo, Expected: request.ExpectedRevision, Actual: document.Revision}
	}
	layers, err := engine.LoadLayers(manager.root, manager.paths)
	if err != nil {
		return TidyResult{}, err
	}
	manifest := layers.Repo.Clone()
	used := make(map[string]struct{})
	for _, mapping := range manifest.Maps {
		used[mapping.Repo] = struct{}{}
	}
	for _, mapping := range layers.Effective.Maps {
		used[mapping.Repo] = struct{}{}
	}
	var removed []string
	repositories := manifest.Repos[:0]
	for _, repository := range manifest.Repos {
		if _, ok := used[repository.Path]; ok {
			repositories = append(repositories, repository)
		} else {
			removed = append(removed, repository.Path)
		}
	}
	manifest.Repos = repositories
	replacements := manifest.Replaces[:0]
	for _, replacement := range manifest.Replaces {
		if _, ok := used[replacement.Repo]; ok {
			replacements = append(replacements, replacement)
		}
	}
	manifest.Replaces = replacements
	if _, err := manager.effectiveWith(ScopeRepo, manifest); err != nil {
		return TidyResult{}, err
	}
	sums, err := sumfile.Read(layers.RepoSumPath)
	if err != nil {
		return TidyResult{}, err
	}
	versions := make(map[string]string, len(manifest.Repos))
	for _, repository := range manifest.Repos {
		versions[repository.Path] = repository.Version
	}
	kept := sumfile.New()
	removedSums := 0
	for _, entry := range sums.Entries() {
		if versions[entry.Module] == entry.Version {
			if err := kept.Add(entry); err != nil {
				return TidyResult{}, err
			}
		} else {
			removedSums++
		}
	}
	if err := modfile.Write(layers.RepoPath, manifest); err != nil {
		return TidyResult{}, err
	}
	if err := kept.Write(layers.RepoSumPath); err != nil {
		return TidyResult{}, err
	}
	written, err := manager.ReadLayer(ScopeRepo)
	if err != nil {
		return TidyResult{}, err
	}
	return TidyResult{Layer: written, RemovedRepos: removed, RemovedSums: removedSums}, nil
}
