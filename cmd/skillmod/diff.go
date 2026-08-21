package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/suhaibinator/skillmod/internal/app"
	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"golang.org/x/mod/semver"
)

const (
	maxTextDiffBytes = 256 << 10
	maxTextDiffLines = 400
)

func (c *command) diff(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("diff", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	gitURL := flags.String("git", "", "Git repository URL")
	offline := flags.Bool("offline", false, "use only immutable cached versions")
	showContent := flags.Bool("content", true, "show bounded text changes in addition to file names")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() < 1 || flags.NArg() > 2 {
		return errors.New("usage: skillmod diff [--git URL] [--offline] <repo>@<to> | <repo>@<from> <repo>@<to>")
	}

	toPath, toQuery, err := splitRepoQuery(flags.Arg(flags.NArg() - 1))
	if err != nil {
		return err
	}
	fromPath, fromQuery := "", ""
	if flags.NArg() == 2 {
		fromPath, fromQuery, err = splitRepoQuery(flags.Arg(0))
		if err != nil {
			return err
		}
		if fromPath != toPath {
			return fmt.Errorf("diff requires two versions of one repository; got %s and %s", fromPath, toPath)
		}
	}
	if manager, managerErr := currentAppManager(); managerErr == nil {
		result, diffErr := manager.Diff(ctx, app.DiffRequest{
			Repository: toPath, From: fromQuery, To: toQuery, Source: *gitURL,
			Offline: *offline, Content: *showContent,
		})
		if diffErr != nil {
			return diffErr
		}
		writeStructuredDiff(c.stdout, result)
		return nil
	}

	lease, err := acquireCacheUsageLease()
	if err != nil {
		return err
	}
	defer lease.Close()

	var locator *modfile.Source
	if *gitURL != "" {
		locator = &modfile.Source{URL: *gitURL}
	}
	workspace, resolveErr := resolveWorkspace(ctx, false, *offline)
	if resolveErr != nil && (locator == nil || fromQuery == "") {
		return resolveErr
	}
	if workspace != nil {
		for _, selected := range workspace.Effective.Repos {
			if selected.Config.Path != toPath {
				continue
			}
			if selected.LocalRoot != "" {
				return fmt.Errorf("repository %s is replaced by local directory %s", toPath, selected.LocalRoot)
			}
			if locator == nil {
				locator = selected.Config.Source
			}
			if fromQuery == "" {
				fromPath, fromQuery = toPath, selected.Config.Version
			}
		}
	}
	if locator == nil || fromQuery == "" {
		return fmt.Errorf("repository %s is not declared; provide two refs and --git", toPath)
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	loader, err := engine.NewLoader(paths, *offline)
	if err != nil {
		return err
	}
	fromVersion, err := resolveDiffVersion(ctx, loader, fromPath, fromQuery, locator)
	if err != nil {
		return err
	}
	toVersion, err := resolveDiffVersion(ctx, loader, toPath, toQuery, locator)
	if err != nil {
		return err
	}
	fromEntry, err := loadDiffEntry(ctx, loader, fromPath, fromVersion, locator)
	if err != nil {
		return fmt.Errorf("load %s@%s: %w", fromPath, fromVersion, err)
	}
	toEntry, err := loadDiffEntry(ctx, loader, toPath, toVersion, locator)
	if err != nil {
		return fmt.Errorf("load %s@%s: %w", toPath, toVersion, err)
	}
	fmt.Fprintf(c.stdout, "diff %s@%s %s@%s\n", fromPath, fromVersion, toPath, toVersion)
	changed, err := writeDirectoryDiff(c.stdout, fromPath+"@"+fromVersion, fromEntry.Dir, toPath+"@"+toVersion, toEntry.Dir, *showContent)
	if err != nil {
		return err
	}
	if changed == 0 {
		fmt.Fprintln(c.stdout, "no content changes")
	}
	return nil
}

func writeStructuredDiff(out io.Writer, result app.DiffResult) {
	fmt.Fprintf(out, "diff %s@%s %s@%s\n", result.Repository, result.FromVersion, result.Repository, result.ToVersion)
	for _, change := range result.Changes {
		status := "M"
		switch change.Status {
		case "added":
			status = "A"
		case "deleted":
			status = "D"
		}
		fmt.Fprintf(out, "%s %s\n", status, safeDiffText(change.Path))
		if change.OldMode != 0 && change.NewMode != 0 && change.OldMode != change.NewMode {
			fmt.Fprintf(out, "  mode %04o => %04o\n", change.OldMode, change.NewMode)
		}
		if change.Content != "" {
			fmt.Fprint(out, change.Content)
			if !strings.HasSuffix(change.Content, "\n") {
				fmt.Fprintln(out)
			}
		}
	}
	if len(result.Changes) == 0 {
		fmt.Fprintln(out, "no content changes")
	}
}

func resolveDiffVersion(ctx context.Context, loader *engine.Loader, repoPath, query string, locator *modfile.Source) (string, error) {
	if semver.IsValid(query) && semver.Canonical(query) == query {
		return query, nil
	}
	resolved, err := loader.ResolveVersion(ctx, repoPath, query, locator)
	if err != nil {
		return "", fmt.Errorf("resolve %s@%s: %w", repoPath, query, err)
	}
	return resolved.Version, nil
}

func loadDiffEntry(ctx context.Context, loader *engine.Loader, modulePath, version string, locator *modfile.Source) (modcache.Entry, error) {
	entry, err := loader.Load(ctx, modfile.Repo{Path: modulePath, Version: version, Source: locator}, nil, false)
	if err != nil {
		return modcache.Entry{}, err
	}
	return entry, nil
}

type diffFile struct {
	path string
	mode fs.FileMode
	size int64
	hash [sha256.Size]byte
}

func writeDirectoryDiff(out io.Writer, oldLabel, oldRoot, newLabel, newRoot string, showContent bool) (int, error) {
	oldFiles, err := scanDiffFiles(oldRoot)
	if err != nil {
		return 0, fmt.Errorf("scan %s: %w", oldLabel, err)
	}
	newFiles, err := scanDiffFiles(newRoot)
	if err != nil {
		return 0, fmt.Errorf("scan %s: %w", newLabel, err)
	}
	paths := make([]string, 0, len(oldFiles)+len(newFiles))
	seen := make(map[string]struct{}, cap(paths))
	for path := range oldFiles {
		seen[path] = struct{}{}
		paths = append(paths, path)
	}
	for path := range newFiles {
		if _, ok := seen[path]; !ok {
			paths = append(paths, path)
		}
	}
	sort.Strings(paths)

	changed := 0
	for _, path := range paths {
		oldFile, oldOK := oldFiles[path]
		newFile, newOK := newFiles[path]
		status := ""
		switch {
		case !oldOK:
			status = "A"
		case !newOK:
			status = "D"
		case oldFile.hash != newFile.hash || oldFile.mode.Perm() != newFile.mode.Perm():
			status = "M"
		default:
			continue
		}
		changed++
		fmt.Fprintf(out, "%s %s\n", status, safeDiffText(path))
		if oldOK && newOK && oldFile.mode.Perm() != newFile.mode.Perm() {
			fmt.Fprintf(out, "  mode %04o => %04o\n", oldFile.mode.Perm(), newFile.mode.Perm())
		}
		if !showContent || oldOK && newOK && oldFile.hash == newFile.hash {
			continue
		}
		if err := writeTextChange(out, oldLabel, oldRoot, oldFile, oldOK, newLabel, newRoot, newFile, newOK); err != nil {
			return changed, err
		}
	}
	return changed, nil
}

func scanDiffFiles(root string) (map[string]diffFile, error) {
	root, err := filepath.Abs(root)
	if err != nil {
		return nil, err
	}
	files := make(map[string]diffFile)
	err = filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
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
			return fmt.Errorf("unsupported cache file %s", path)
		}
		relative, err := filepath.Rel(root, path)
		if err != nil {
			return err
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
		var digest [sha256.Size]byte
		copy(digest[:], hash.Sum(nil))
		relative = filepath.ToSlash(relative)
		files[relative] = diffFile{path: path, mode: info.Mode(), size: info.Size(), hash: digest}
		return nil
	})
	return files, err
}

func writeTextChange(out io.Writer, oldLabel, oldRoot string, oldFile diffFile, oldOK bool, newLabel, newRoot string, newFile diffFile, newOK bool) error {
	if oldOK && oldFile.size > maxTextDiffBytes || newOK && newFile.size > maxTextDiffBytes {
		fmt.Fprintln(out, "  (text diff omitted: file is larger than 256 KiB)")
		return nil
	}
	var oldData, newData []byte
	var err error
	if oldOK {
		oldData, err = os.ReadFile(oldFile.path)
		if err != nil {
			return err
		}
	}
	if newOK {
		newData, err = os.ReadFile(newFile.path)
		if err != nil {
			return err
		}
	}
	if !textDiffSafe(oldData) || !textDiffSafe(newData) {
		fmt.Fprintln(out, "  (binary content changed)")
		return nil
	}
	oldLines := diffLines(oldData)
	newLines := diffLines(newData)
	if len(oldLines)+len(newLines) > maxTextDiffLines {
		fmt.Fprintln(out, "  (text diff omitted: change exceeds 400 lines)")
		return nil
	}
	path := newFile.path
	if !newOK {
		path = oldFile.path
	}
	relativeRoot := newRoot
	if !newOK {
		relativeRoot = oldRoot
	}
	relative, err := filepath.Rel(relativeRoot, path)
	if err != nil {
		return err
	}
	relative = filepath.ToSlash(relative)
	fmt.Fprintf(out, "--- %s/%s\n", safeDiffText(oldLabel), safeDiffText(relative))
	fmt.Fprintf(out, "+++ %s/%s\n", safeDiffText(newLabel), safeDiffText(relative))
	writeSingleHunk(out, oldLines, newLines)
	return nil
}

func textDiffSafe(data []byte) bool {
	return utf8.Valid(data) && !bytes.ContainsRune(data, '\x00')
}

func diffLines(data []byte) []string {
	if len(data) == 0 {
		return nil
	}
	text := string(data)
	if strings.HasSuffix(text, "\n") {
		text = strings.TrimSuffix(text, "\n")
	}
	return strings.Split(text, "\n")
}

func writeSingleHunk(out io.Writer, oldLines, newLines []string) {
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
	oldEnd := oldChangeEnd + 3
	if oldEnd > len(oldLines) {
		oldEnd = len(oldLines)
	}
	newEnd := newChangeEnd + 3
	if newEnd > len(newLines) {
		newEnd = len(newLines)
	}
	fmt.Fprintf(out, "@@ -%d,%d +%d,%d @@\n", start+1, oldEnd-start, start+1, newEnd-start)
	for _, line := range oldLines[start:prefix] {
		fmt.Fprintf(out, " %s\n", safeDiffText(line))
	}
	for _, line := range oldLines[prefix:oldChangeEnd] {
		fmt.Fprintf(out, "-%s\n", safeDiffText(line))
	}
	for _, line := range newLines[prefix:newChangeEnd] {
		fmt.Fprintf(out, "+%s\n", safeDiffText(line))
	}
	for _, line := range newLines[newChangeEnd:newEnd] {
		fmt.Fprintf(out, " %s\n", safeDiffText(line))
	}
}

func safeDiffText(value string) string {
	quoted := strconv.QuoteToGraphic(value)
	return quoted[1 : len(quoted)-1]
}
