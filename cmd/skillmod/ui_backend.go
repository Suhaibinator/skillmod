package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"

	"github.com/suhaibinator/skillmod/internal/app"
	"github.com/suhaibinator/skillmod/internal/linker"
	"github.com/suhaibinator/skillmod/internal/webui"
)

type uiBackend struct{ manager *app.Manager }

func (backend uiBackend) Workspace(ctx context.Context) (webui.Workspace, error) {
	snapshot, err := backend.manager.Workspace(ctx)
	if err != nil {
		return webui.Workspace{}, err
	}
	layers := make(map[webui.Scope]webui.Layer, len(snapshot.Layers))
	for scope, layer := range snapshot.Layers {
		convertedScope := uiScope(scope)
		layers[convertedScope] = webui.Layer{
			Scope: convertedScope, Path: layer.Path, Present: layer.Present,
			Revision: layer.Revision, Manifest: uiManifest(layer.Manifest),
		}
	}
	provenance := make(map[string]webui.Provenance)
	for path, scope := range snapshot.Provenance.Repositories {
		provenance["repo:"+path] = webui.Provenance{Scope: uiScope(scope), Path: path}
	}
	for alias, scope := range snapshot.Provenance.Mappings {
		provenance["map:"+alias] = webui.Provenance{Scope: uiScope(scope), Path: alias}
	}
	for path, scope := range snapshot.Provenance.Replacements {
		provenance["replace:"+path] = webui.Provenance{Scope: uiScope(scope), Path: path}
	}
	for alias, scope := range snapshot.Provenance.Disables {
		provenance["disable:"+alias] = webui.Provenance{Scope: uiScope(scope), Path: alias}
	}
	detectedAgents := make(map[linker.Agent]bool, len(snapshot.Agents))
	for _, agent := range snapshot.Agents {
		detectedAgents[agent] = true
	}
	supportedAgents := []linker.Agent{
		linker.AgentCodex, linker.AgentCursor, linker.AgentGemini,
		linker.AgentCopilot, linker.AgentClaude,
	}
	agents := make([]webui.Agent, 0, len(supportedAgents))
	for _, agent := range supportedAgents {
		agents = append(agents, webui.Agent{Name: string(agent), Detected: detectedAgents[agent]})
	}
	linksReady := snapshot.Links.State == "ready"
	cacheReady := true
	cacheMessage := "all repository snapshots are ready"
	for _, status := range snapshot.Cache {
		if status.State != "ready" && status.State != "local" {
			cacheReady = false
			cacheMessage = fmt.Sprintf("%s@%s is %s", status.Repository, status.Version, status.State)
			if status.Error != "" {
				cacheMessage += ": " + status.Error
			}
			break
		}
	}
	if len(snapshot.Cache) == 0 {
		cacheMessage = "no repositories are declared"
	}
	linkMessage := snapshot.Links.Error
	if linksReady && linkMessage == "" {
		linkMessage = "managed skill links are current"
	}
	skills := make([]webui.Skill, 0, len(snapshot.Mappings))
	for _, skill := range snapshot.Mappings {
		skills = append(skills, webui.Skill{
			Alias: skill.Alias, Name: skill.MetadataName, Repo: skill.Repository,
			Dir: skill.Directory, Scope: uiScope(snapshot.Provenance.Mappings[skill.Alias]),
			Linked: linksReady && skill.State == "ready", Enabled: true,
		})
	}
	return webui.Workspace{
		Root: snapshot.Root, Module: snapshot.Effective.Module, Layers: layers,
		Effective: uiManifest(snapshot.Effective), Skills: skills,
		Provenance: provenance, Agents: agents,
		Health: &webui.WorkspaceHealth{
			Synced: cacheReady && linksReady,
			Cache:  &webui.HealthItem{OK: cacheReady, Message: cacheMessage},
			Links:  &webui.HealthItem{OK: linksReady, Message: linkMessage},
		},
	}, nil
}

func (backend uiBackend) ReadManifest(ctx context.Context, scope webui.Scope) (webui.Manifest, string, error) {
	manifest, revision, err := backend.manager.ReadManifest(ctx, appScope(scope))
	if err != nil {
		return webui.Manifest{}, "", err
	}
	return uiManifest(manifest), revision, nil
}

func (backend uiBackend) ValidateCandidate(_ context.Context, scope webui.Scope, manifest webui.Manifest) error {
	if _, err := backend.manager.ValidateCandidate(appScope(scope), appManifest(manifest)); err != nil {
		return webui.NewError(http.StatusUnprocessableEntity, "validation_failed", err.Error(), nil)
	}
	return nil
}

func (backend uiBackend) WriteManifest(ctx context.Context, scope webui.Scope, manifest webui.Manifest, expectedRevision string) (string, error) {
	revision, err := backend.manager.WriteManifest(ctx, appScope(scope), expectedRevision, appManifest(manifest))
	return revision, uiBackendError(err)
}

func (backend uiBackend) RunOperation(ctx context.Context, request webui.OperationRequest, progress webui.ProgressReporter) (any, error) {
	source := ""
	if request.Source != nil {
		source = request.Source.URL
	}
	progress.Phase(operationPhase(request.Type))
	var result any
	var err error
	switch request.Type {
	case webui.OperationResolve:
		result, err = backend.manager.ResolveVersion(ctx, app.VersionRequest{
			Repository: request.Repo, Query: request.Query, Source: source, Offline: request.Offline,
		})
	case webui.OperationVersionList:
		result, err = backend.manager.ListVersions(ctx, app.VersionRequest{
			Repository: request.Repo, Source: source, Offline: request.Offline,
		})
	case webui.OperationSkillDiscovery:
		result, err = backend.manager.DiscoverSkills(ctx, app.DiscoverRequest{
			Repository: request.Repo, Version: request.Query, Source: source, Offline: request.Offline,
		})
	case webui.OperationSync:
		result, err = backend.manager.Sync(ctx, app.SyncOptions{
			DownloadOptions: app.DownloadOptions{Offline: request.Offline, Frozen: request.Frozen},
			Agents:          appAgents(request.Agents),
		})
	case webui.OperationDownload:
		result, err = backend.manager.Download(ctx, app.DownloadOptions{Offline: request.Offline, Frozen: request.Frozen})
	case webui.OperationUpdateCheck:
		if request.Candidate == nil {
			err = errors.New("update-check candidate is missing")
			break
		}
		candidate := appManifest(*request.Candidate)
		var update app.UpdateResult
		update, err = backend.manager.CheckUpdates(ctx, app.UpdateRequest{
			Scope: appScopeOrDefault(request.Scope), Repositories: append([]string(nil), request.Repositories...),
			Manifest: &candidate, Offline: request.Offline,
		})
		if err == nil {
			updates := make([]webui.RepositoryUpdate, 0, len(update.Changes))
			for _, change := range update.Changes {
				updates = append(updates, webui.RepositoryUpdate{
					Path: change.Repository, Current: change.From, Latest: change.To,
				})
			}
			result = webui.UpdateCheckResult{
				Scope: uiScope(appScopeOrDefault(request.Scope)), Manifest: uiManifest(update.Manifest), Updates: updates,
			}
		}
	case webui.OperationTidy:
		_, revision, readErr := backend.manager.ReadManifest(ctx, app.ScopeRepo)
		if readErr != nil {
			err = readErr
			break
		}
		result, err = backend.manager.Tidy(ctx, app.TidyRequest{ExpectedRevision: revision})
	case webui.OperationVerify:
		result, err = backend.manager.Verify(ctx, app.VerifyOptions{Agents: appAgents(request.Agents)})
	case webui.OperationDiff:
		result, err = backend.manager.Diff(ctx, app.DiffRequest{
			Repository: request.Repo, From: request.From, To: request.To, Source: source,
			Offline: request.Offline, Content: request.Content,
		})
	default:
		err = fmt.Errorf("unsupported operation %q", request.Type)
	}
	if err != nil {
		progress.Log(err.Error())
		return result, uiBackendError(err)
	}
	progress.Phase("complete")
	return result, nil
}

func operationPhase(operation webui.OperationType) string {
	switch operation {
	case webui.OperationResolve:
		return "resolving tag or commit"
	case webui.OperationVersionList:
		return "reading repository versions"
	case webui.OperationSkillDiscovery:
		return "loading snapshot and scanning for skills"
	case webui.OperationSync:
		return "verifying snapshots and reconciling links"
	case webui.OperationDownload:
		return "resolving and verifying snapshots"
	case webui.OperationUpdateCheck:
		return "checking repositories for updates"
	case webui.OperationTidy:
		return "validating and pruning unused entries"
	case webui.OperationVerify:
		return "verifying checksums, cache, and links"
	case webui.OperationDiff:
		return "resolving and comparing snapshots"
	default:
		return "preparing operation"
	}
}

func uiBackendError(err error) error {
	if err == nil {
		return nil
	}
	if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
		return err
	}
	var conflict *app.ConflictError
	if errors.As(err, &conflict) {
		return webui.NewError(http.StatusConflict, "revision_conflict", conflict.Error(), conflict)
	}
	return webui.NewError(http.StatusUnprocessableEntity, "operation_failed", err.Error(), nil)
}

func appScope(scope webui.Scope) app.Scope { return app.Scope(scope) }

func appScopeOrDefault(scope webui.Scope) app.Scope {
	if scope == "" {
		return app.ScopeRepo
	}
	return appScope(scope)
}

func uiScope(scope app.Scope) webui.Scope { return webui.Scope(scope) }

func appAgents(agents []string) []linker.Agent {
	result := make([]linker.Agent, 0, len(agents))
	for _, agent := range agents {
		result = append(result, linker.Agent(agent))
	}
	return result
}

func uiManifest(manifest app.Manifest) webui.Manifest {
	result := webui.Manifest{Module: manifest.Module, Skillmod: manifest.Skillmod}
	result.Repos = make([]webui.Repository, 0, len(manifest.Repos))
	for _, repository := range manifest.Repos {
		var source *webui.GitSource
		if repository.Source != "" {
			source = &webui.GitSource{URL: repository.Source}
		}
		result.Repos = append(result.Repos, webui.Repository{
			Path: repository.Path, Version: repository.Version, Source: source,
		})
	}
	result.Maps = make([]webui.Mapping, 0, len(manifest.Maps))
	for _, mapping := range manifest.Maps {
		result.Maps = append(result.Maps, webui.Mapping{Repo: mapping.Repo, Dir: mapping.Dir, Alias: mapping.Alias})
	}
	result.Replaces = make([]webui.Replacement, 0, len(manifest.Replaces))
	for _, replacement := range manifest.Replaces {
		result.Replaces = append(result.Replaces, webui.Replacement{Repo: replacement.Repo, LocalPath: replacement.LocalPath})
	}
	result.Disables = make([]webui.Disable, 0, len(manifest.Disables))
	for _, alias := range manifest.Disables {
		result.Disables = append(result.Disables, webui.Disable{Alias: alias})
	}
	return result
}

func appManifest(manifest webui.Manifest) app.Manifest {
	result := app.Manifest{Module: manifest.Module, Skillmod: manifest.Skillmod}
	result.Repos = make([]app.Repository, 0, len(manifest.Repos))
	for _, repository := range manifest.Repos {
		source := ""
		if repository.Source != nil {
			source = repository.Source.URL
		}
		result.Repos = append(result.Repos, app.Repository{Path: repository.Path, Version: repository.Version, Source: source})
	}
	result.Maps = make([]app.Mapping, 0, len(manifest.Maps))
	for _, mapping := range manifest.Maps {
		result.Maps = append(result.Maps, app.Mapping{Repo: mapping.Repo, Dir: mapping.Dir, Alias: mapping.Alias})
	}
	result.Replaces = make([]app.Replacement, 0, len(manifest.Replaces))
	for _, replacement := range manifest.Replaces {
		result.Replaces = append(result.Replaces, app.Replacement{Repo: replacement.Repo, LocalPath: replacement.LocalPath})
	}
	result.Disables = make([]string, 0, len(manifest.Disables))
	for _, disable := range manifest.Disables {
		result.Disables = append(result.Disables, disable.Alias)
	}
	return result
}
