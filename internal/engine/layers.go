package engine

import (
	"errors"
	"os"
	"path/filepath"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modfile"
)

// Layers are the committed, user-default, and repository-local configuration
// views. Repo is always the committed view, Base includes user defaults below
// it, and Effective additionally includes local overrides above it.
type Layers struct {
	Repo      *modfile.File
	User      *modfile.File
	Base      *modfile.File
	Effective *modfile.File
	Local     *modfile.File

	RepoPath     string
	LocalPath    string
	RepoSumPath  string
	LocalSumPath string
	UserSumPath  string
	UserPresent  bool
	LocalPresent bool
}

type LoadLayerOptions struct{ RepoOnly bool }

func LoadLayers(repoRoot string, paths config.Paths) (Layers, error) {
	return LoadLayersWithOptions(repoRoot, paths, LoadLayerOptions{})
}

func LoadLayersWithOptions(repoRoot string, paths config.Paths, options LoadLayerOptions) (Layers, error) {
	repoPath := filepath.Join(repoRoot, "skill.mod")
	repo, err := modfile.Read(repoPath)
	if err != nil {
		return Layers{}, err
	}
	layers := Layers{
		Repo: repo, Base: repo.Clone(), Effective: repo.Clone(), RepoPath: repoPath,
		LocalPath:    filepath.Join(repoRoot, "skill.local.mod"),
		RepoSumPath:  filepath.Join(repoRoot, "skill.sum"),
		LocalSumPath: filepath.Join(repoRoot, "skill.local.sum"),
		UserSumPath:  paths.UserSum(),
	}
	if options.RepoOnly {
		return layers, nil
	}
	user, err := modfile.ReadOverlay(paths.UserMod())
	if err == nil {
		layers.User = user
		layers.Base = Merge(user, repo)
		layers.Effective = layers.Base.Clone()
		layers.UserPresent = true
	} else if !errors.Is(err, os.ErrNotExist) {
		return Layers{}, err
	}
	local, err := modfile.ReadOverlay(layers.LocalPath)
	if err == nil {
		layers.Local = local
		layers.Effective = Merge(layers.Base, local)
		layers.LocalPresent = true
	} else if !errors.Is(err, os.ErrNotExist) {
		return Layers{}, err
	}
	return layers, nil
}

// Merge applies high over low. Repositories are keyed by logical path,
// mappings and disables by alias, and replacements by repository path.
func Merge(low, high *modfile.File) *modfile.File {
	if low == nil {
		return high.Clone()
	}
	out := low.Clone()
	if high == nil {
		return out
	}
	out.Path, out.Overlay = high.Path, high.Overlay
	if high.Module != "" {
		out.Module, out.ModulePos = high.Module, high.ModulePos
	}
	if high.Skillmod != "" {
		out.Skillmod, out.SkillmodPos = high.Skillmod, high.SkillmodPos
	}
	out.Repos = mergeRepos(out.Repos, high.Repos)
	out.Replaces = mergeReplaces(out.Replaces, high.Replaces)

	maps := make(map[string]modfile.Map, len(out.Maps)+len(high.Maps))
	for _, item := range out.Maps {
		maps[item.Alias] = item
	}
	disabled := make(map[string]modfile.Disable, len(out.Disables)+len(high.Disables))
	for _, item := range out.Disables {
		disabled[item.Alias] = item
		delete(maps, item.Alias)
	}
	for _, item := range high.Disables {
		disabled[item.Alias] = item
		delete(maps, item.Alias)
	}
	for _, item := range high.Maps {
		maps[item.Alias] = item
		delete(disabled, item.Alias)
	}
	out.Maps = out.Maps[:0]
	for _, item := range maps {
		out.Maps = append(out.Maps, item)
	}
	out.Disables = out.Disables[:0]
	for _, item := range disabled {
		out.Disables = append(out.Disables, item)
	}
	return out
}

func MergeUserDefaults(repo, user *modfile.File) *modfile.File { return Merge(user, repo) }

func mergeRepos(low, high []modfile.Repo) []modfile.Repo {
	result := append([]modfile.Repo(nil), low...)
	index := make(map[string]int, len(result))
	for i, item := range result {
		index[item.Path] = i
	}
	for _, item := range high {
		if i, ok := index[item.Path]; ok {
			result[i] = item
		} else {
			index[item.Path] = len(result)
			result = append(result, item)
		}
	}
	return result
}

func mergeReplaces(low, high []modfile.Replace) []modfile.Replace {
	result := append([]modfile.Replace(nil), low...)
	index := make(map[string]int, len(result))
	for i, item := range result {
		index[item.Repo] = i
	}
	for _, item := range high {
		if i, ok := index[item.Repo]; ok {
			result[i] = item
		} else {
			index[item.Repo] = len(result)
			result = append(result, item)
		}
	}
	return result
}
