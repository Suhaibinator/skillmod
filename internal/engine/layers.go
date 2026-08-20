package engine

import (
	"errors"
	"os"
	"path/filepath"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modfile"
)

type Layers struct {
	Repo         *modfile.File
	Base         *modfile.File
	Local        *modfile.File
	RepoPath     string
	LocalPath    string
	RepoSumPath  string
	LocalSumPath string
	UserSumPath  string
	UserPresent  bool
	LocalPresent bool
}

type LoadLayerOptions struct {
	// RepoOnly prevents user and repository-local manifests from being read at
	// all. This is stronger than loading and later ignoring them: malformed or
	// inaccessible personal files must not affect a repository-only operation.
	RepoOnly bool
}

// LoadLayers reads the committed root, folds user defaults below it, and
// retains the repository-local overlay as the highest-precedence layer.
func LoadLayers(repoRoot string, paths config.Paths) (Layers, error) {
	return LoadLayersWithOptions(repoRoot, paths, LoadLayerOptions{})
}

// LoadLayersWithOptions reads the committed root and, unless RepoOnly is set,
// folds in the two personal configuration layers.
func LoadLayersWithOptions(repoRoot string, paths config.Paths, options LoadLayerOptions) (Layers, error) {
	repoPath := filepath.Join(repoRoot, "skill.mod")
	repo, err := modfile.Read(repoPath)
	if err != nil {
		return Layers{}, err
	}
	layers := Layers{
		Repo: repo, Base: repo.Clone(), RepoPath: repoPath,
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
		layers.Base = MergeUserDefaults(repo, user)
		layers.UserPresent = true
	} else if !errors.Is(err, os.ErrNotExist) {
		return Layers{}, err
	}
	local, err := modfile.ReadOverlay(layers.LocalPath)
	if err == nil {
		layers.Local = local
		layers.LocalPresent = true
	} else if !errors.Is(err, os.ErrNotExist) {
		return Layers{}, err
	}
	return layers, nil
}

// MergeUserDefaults applies a user overlay below the repository manifest.
// Repository requirements and root policies win conflicting user defaults;
// independent uses and constraints are retained.
func MergeUserDefaults(repo, user *modfile.File) *modfile.File {
	if user == nil {
		return repo.Clone()
	}
	out := repo.Clone()

	disabled := make(map[string]struct{}, len(user.Disables))
	for _, item := range user.Disables {
		disabled[item.Target] = struct{}{}
	}
	uses := make([]modfile.Use, 0, len(user.Uses)+len(repo.Uses))
	seenUses := make(map[string]struct{})
	for _, item := range user.Uses {
		if _, skip := disabled[item.Target]; skip {
			continue
		}
		if _, exists := seenUses[item.Target]; !exists {
			seenUses[item.Target] = struct{}{}
			uses = append(uses, item)
		}
	}
	for _, item := range repo.Uses {
		if _, exists := seenUses[item.Target]; !exists {
			seenUses[item.Target] = struct{}{}
			uses = append(uses, item)
		}
	}
	out.Uses = uses

	out.Requires = mergeRequires(user.Requires, repo.Requires)
	out.Pins = mergePins(user.Pins, repo.Pins)
	out.Replaces = mergeReplaces(user.Replaces, repo.Replaces)
	out.Excludes = mergeExcludes(user.Excludes, repo.Excludes)
	// User disable directives are consumed above. Repository directives remain
	// authoritative and may be further overridden by skill.local.mod.
	return out
}

func mergeRequires(low, high []modfile.Require) []modfile.Require {
	result := append([]modfile.Require(nil), low...)
	index := make(map[string]int, len(result))
	for i, item := range result {
		index[item.Path] = i
	}
	for _, item := range high {
		if i, exists := index[item.Path]; exists {
			result[i] = item
		} else {
			index[item.Path] = len(result)
			result = append(result, item)
		}
	}
	return result
}

func mergePins(low, high []modfile.Pin) []modfile.Pin {
	result := append([]modfile.Pin(nil), low...)
	index := make(map[string]int, len(result))
	for i, item := range result {
		index[item.Path] = i
	}
	for _, item := range high {
		if i, exists := index[item.Path]; exists {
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
	key := func(item modfile.Replace) string { return item.OldPath + "\x00" + item.OldVersion }
	for i, item := range result {
		index[key(item)] = i
	}
	for _, item := range high {
		if i, exists := index[key(item)]; exists {
			result[i] = item
		} else {
			index[key(item)] = len(result)
			result = append(result, item)
		}
	}
	return result
}

func mergeExcludes(low, high []modfile.Exclude) []modfile.Exclude {
	result := append([]modfile.Exclude(nil), low...)
	seen := make(map[string]struct{}, len(result))
	for _, item := range result {
		seen[item.Path+"\x00"+item.Version] = struct{}{}
	}
	for _, item := range high {
		key := item.Path + "\x00" + item.Version
		if _, exists := seen[key]; !exists {
			seen[key] = struct{}{}
			result = append(result, item)
		}
	}
	return result
}
