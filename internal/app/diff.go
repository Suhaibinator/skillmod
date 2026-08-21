package app

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"golang.org/x/mod/semver"
)

const (
	maxDiffBytes = 256 << 10
	maxDiffLines = 400
)

type scannedFile struct {
	path string
	mode fs.FileMode
	size int64
	hash [sha256.Size]byte
}

// Diff compares two immutable versions and returns structured file changes.
func (manager *Manager) Diff(ctx context.Context, request DiffRequest) (DiffResult, error) {
	if request.Repository == "" || request.To == "" {
		return DiffResult{}, errors.New("repository and to version are required")
	}
	lease, err := modcache.AcquireLease(manager.paths.ModCache(), false)
	if err != nil {
		return DiffResult{}, err
	}
	defer lease.Close()
	from, sourceURL := request.From, request.Source
	layers, loadErr := engine.LoadLayers(manager.root, manager.paths)
	if loadErr == nil {
		if err := manager.registerProject(); err != nil {
			return DiffResult{}, err
		}
		for _, repository := range layers.Effective.Repos {
			if repository.Path != request.Repository {
				continue
			}
			if _, replaced := replacementIndex(layers.Effective)[repository.Path]; replaced {
				return DiffResult{}, fmt.Errorf("repository %s is replaced by a local directory", repository.Path)
			}
			if from == "" {
				from = repository.Version
			}
			if sourceURL == "" && repository.Source != nil {
				sourceURL = repository.Source.URL
			}
			break
		}
	}
	if from == "" || sourceURL == "" {
		return DiffResult{}, fmt.Errorf("repository %s is not declared; provide from and source", request.Repository)
	}
	loader, err := engine.NewLoader(manager.paths, request.Offline)
	if err != nil {
		return DiffResult{}, err
	}
	locator := &modfile.Source{URL: sourceURL}
	fromVersion, err := resolveVersionForDiff(ctx, loader, request.Repository, from, locator)
	if err != nil {
		return DiffResult{}, err
	}
	toVersion, err := resolveVersionForDiff(ctx, loader, request.Repository, request.To, locator)
	if err != nil {
		return DiffResult{}, err
	}
	fromEntry, err := loader.Load(ctx, modfile.Repo{Path: request.Repository, Version: fromVersion, Source: locator}, nil, false)
	if err != nil {
		return DiffResult{}, fmt.Errorf("load %s@%s: %w", request.Repository, fromVersion, err)
	}
	toEntry, err := loader.Load(ctx, modfile.Repo{Path: request.Repository, Version: toVersion, Source: locator}, nil, false)
	if err != nil {
		return DiffResult{}, fmt.Errorf("load %s@%s: %w", request.Repository, toVersion, err)
	}
	oldLabel := request.Repository + "@" + fromVersion
	newLabel := request.Repository + "@" + toVersion
	changes, err := directoryChangesLabeled(ctx, fromEntry.Dir, toEntry.Dir, request.Content, oldLabel, newLabel)
	if err != nil {
		return DiffResult{}, err
	}
	return DiffResult{Repository: request.Repository, FromVersion: fromVersion, ToVersion: toVersion, Changes: changes}, nil
}

func resolveVersionForDiff(ctx context.Context, loader *engine.Loader, repository, query string, locator *modfile.Source) (string, error) {
	if semver.IsValid(query) && semver.Canonical(query) == query {
		return query, nil
	}
	resolved, err := loader.ResolveVersion(ctx, repository, query, locator)
	if err != nil {
		return "", fmt.Errorf("resolve %s@%s: %w", repository, query, err)
	}
	return resolved.Version, nil
}

func directoryChanges(ctx context.Context, oldRoot, newRoot string, content bool) ([]DiffChange, error) {
	return directoryChangesLabeled(ctx, oldRoot, newRoot, content, "old", "new")
}

func directoryChangesLabeled(ctx context.Context, oldRoot, newRoot string, content bool, oldLabel, newLabel string) ([]DiffChange, error) {
	oldFiles, err := scanFiles(ctx, oldRoot)
	if err != nil {
		return nil, err
	}
	newFiles, err := scanFiles(ctx, newRoot)
	if err != nil {
		return nil, err
	}
	paths := make([]string, 0, len(oldFiles)+len(newFiles))
	seen := make(map[string]struct{}, len(oldFiles)+len(newFiles))
	for path := range oldFiles {
		paths = append(paths, path)
		seen[path] = struct{}{}
	}
	for path := range newFiles {
		if _, ok := seen[path]; !ok {
			paths = append(paths, path)
		}
	}
	sort.Strings(paths)
	var changes []DiffChange
	for _, path := range paths {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		oldFile, oldOK := oldFiles[path]
		newFile, newOK := newFiles[path]
		change := DiffChange{Path: path}
		switch {
		case !oldOK:
			change.Status = "added"
		case !newOK:
			change.Status = "deleted"
		case oldFile.hash != newFile.hash || oldFile.mode.Perm() != newFile.mode.Perm():
			change.Status = "modified"
		default:
			continue
		}
		if oldOK {
			change.OldMode = uint32(oldFile.mode.Perm())
		}
		if newOK {
			change.NewMode = uint32(newFile.mode.Perm())
		}
		if content && (!oldOK || !newOK || oldFile.hash != newFile.hash) {
			change.Content = boundedContentDiff(path, oldFile, oldOK, newFile, newOK, oldLabel, newLabel)
		}
		changes = append(changes, change)
	}
	return changes, nil
}

func scanFiles(ctx context.Context, root string) (map[string]scannedFile, error) {
	files := make(map[string]scannedFile)
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if err := ctx.Err(); err != nil {
			return err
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
			return fmt.Errorf("unsupported cache file %s", path)
		}
		file, err := os.Open(path)
		if err != nil {
			return err
		}
		hash := sha256.New()
		_, copyErr := io.Copy(hash, file)
		closeErr := file.Close()
		if copyErr != nil {
			return copyErr
		}
		if closeErr != nil {
			return closeErr
		}
		relative, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		var digest [sha256.Size]byte
		copy(digest[:], hash.Sum(nil))
		files[filepath.ToSlash(relative)] = scannedFile{path: path, mode: info.Mode(), size: info.Size(), hash: digest}
		return nil
	})
	return files, err
}

func boundedContentDiff(path string, oldFile scannedFile, oldOK bool, newFile scannedFile, newOK bool, oldLabel, newLabel string) string {
	if (oldOK && oldFile.size > maxDiffBytes) || (newOK && newFile.size > maxDiffBytes) {
		return "  (text diff omitted: file is larger than 256 KiB)"
	}
	var oldData, newData []byte
	if oldOK {
		oldData, _ = os.ReadFile(oldFile.path)
	}
	if newOK {
		newData, _ = os.ReadFile(newFile.path)
	}
	if bytes.IndexByte(oldData, 0) >= 0 || bytes.IndexByte(newData, 0) >= 0 || !utf8.Valid(oldData) || !utf8.Valid(newData) {
		return "  (binary content changed)"
	}
	oldLines := contentDiffLines(oldData)
	newLines := contentDiffLines(newData)
	if len(oldLines)+len(newLines) > maxDiffLines {
		return "  (text diff omitted: change exceeds 400 lines)"
	}
	var output strings.Builder
	fmt.Fprintf(&output, "--- %s/%s\n", safeDiffText(oldLabel), safeDiffText(path))
	fmt.Fprintf(&output, "+++ %s/%s\n", safeDiffText(newLabel), safeDiffText(path))
	writeContentHunk(&output, oldLines, newLines)
	return output.String()
}

func contentDiffLines(data []byte) []string {
	if len(data) == 0 {
		return nil
	}
	text := string(data)
	if strings.HasSuffix(text, "\n") {
		text = strings.TrimSuffix(text, "\n")
	}
	return strings.Split(text, "\n")
}

func writeContentHunk(output *strings.Builder, oldLines, newLines []string) {
	prefix := 0
	for prefix < len(oldLines) && prefix < len(newLines) && oldLines[prefix] == newLines[prefix] {
		prefix++
	}
	suffix := 0
	for suffix < len(oldLines)-prefix && suffix < len(newLines)-prefix && oldLines[len(oldLines)-1-suffix] == newLines[len(newLines)-1-suffix] {
		suffix++
	}
	oldChangeEnd := len(oldLines) - suffix
	newChangeEnd := len(newLines) - suffix
	start := prefix - 3
	if start < 0 {
		start = 0
	}
	oldEnd := min(oldChangeEnd+3, len(oldLines))
	newEnd := min(newChangeEnd+3, len(newLines))
	fmt.Fprintf(output, "@@ -%d,%d +%d,%d @@\n", start+1, oldEnd-start, start+1, newEnd-start)
	for _, line := range oldLines[start:prefix] {
		fmt.Fprintf(output, " %s\n", safeDiffText(line))
	}
	for _, line := range oldLines[prefix:oldChangeEnd] {
		fmt.Fprintf(output, "-%s\n", safeDiffText(line))
	}
	for _, line := range newLines[prefix:newChangeEnd] {
		fmt.Fprintf(output, "+%s\n", safeDiffText(line))
	}
	for _, line := range newLines[newChangeEnd:newEnd] {
		fmt.Fprintf(output, " %s\n", safeDiffText(line))
	}
}

func safeDiffText(value string) string {
	quoted := strconv.QuoteToGraphic(value)
	return quoted[1 : len(quoted)-1]
}
