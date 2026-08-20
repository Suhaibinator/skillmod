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

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/resolve"
	"golang.org/x/mod/module"
)

const (
	maxTextDiffBytes = 256 << 10
	maxTextDiffLines = 400
)

func (c *command) diff(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("diff", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	gitURL := flags.String("git", "", "Git repository URL")
	registryURL := flags.String("registry", "", "registry base URL")
	subdir := flags.String("subdir", "", "module subdirectory in a Git repository")
	offline := flags.Bool("offline", false, "use only immutable cached versions")
	showContent := flags.Bool("content", true, "show bounded text changes in addition to file names")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() < 1 || flags.NArg() > 2 {
		return errors.New("usage: skillmod diff [--git URL|--registry URL] [--offline] <module>@<to> | <module>@<from> <module>@<to>")
	}
	if *gitURL != "" && *registryURL != "" {
		return errors.New("--git and --registry are mutually exclusive")
	}
	if *subdir != "" && *gitURL == "" {
		return errors.New("--subdir requires --git")
	}

	toPath, toVersion, err := exactModuleVersion(flags.Arg(flags.NArg() - 1))
	if err != nil {
		return err
	}
	fromPath, fromVersion := "", ""
	if flags.NArg() == 2 {
		fromPath, fromVersion, err = exactModuleVersion(flags.Arg(0))
		if err != nil {
			return err
		}
		if fromPath != toPath {
			return fmt.Errorf("diff requires two versions of one module; got %s and %s", fromPath, toPath)
		}
	}

	var locator *modfile.Source
	if *gitURL != "" {
		locator = &modfile.Source{Kind: modfile.SourceGit, URL: *gitURL, Subdir: *subdir}
	} else if *registryURL != "" {
		locator = &modfile.Source{Kind: modfile.SourceRegistry, URL: *registryURL}
	}

	var loader *engine.Loader
	if fromVersion == "" || locator == nil {
		workspace, resolveErr := resolveWorkspace(ctx, false, *offline)
		if resolveErr != nil {
			return resolveErr
		}
		selected, ok := findDiffModule(workspace.Effective.BuildList, toPath)
		if !ok || selected.Root {
			return fmt.Errorf("module %s is not in the effective dependency graph; provide two versions and an explicit source", toPath)
		}
		if selected.LocalPath != "" {
			return fmt.Errorf("module %s is replaced by local directory %s and has no immutable version to compare", toPath, selected.LocalPath)
		}
		if locator == nil {
			locator = selected.Source
			if selected.Replacement != nil && selected.EffectivePath != toPath && flags.NArg() == 2 {
				return fmt.Errorf("module %s is replaced by %s; provide the effective module path and an explicit source", toPath, selected.EffectivePath)
			}
		}
		if fromVersion == "" {
			fromPath, fromVersion = selected.EffectivePath, selected.EffectiveVersion
			toPath = selected.EffectivePath
			if err := module.Check(toPath, toVersion); err != nil {
				return fmt.Errorf("target version does not match effective module %s: %w", toPath, err)
			}
		}
		loader = workspace.Loader
	}
	if locator == nil {
		return fmt.Errorf("module %s has no source; set --git or --registry", toPath)
	}
	if loader == nil {
		paths, err := config.UserPaths()
		if err != nil {
			return err
		}
		credentials, err := config.LoadCredentials(paths)
		if err != nil {
			return err
		}
		loader, err = engine.NewLoader(paths, credentials, *offline)
		if err != nil {
			return err
		}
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

func exactModuleVersion(value string) (string, string, error) {
	modulePath, version, err := splitModuleQuery(value)
	if err != nil {
		return "", "", err
	}
	if err := module.Check(modulePath, version); err != nil {
		return "", "", fmt.Errorf("invalid module version %s: %w", value, err)
	}
	return modulePath, version, nil
}

func findDiffModule(buildList []resolve.Module, modulePath string) (resolve.Module, bool) {
	for _, selected := range buildList {
		if selected.Path == modulePath || selected.EffectivePath == modulePath {
			return selected, true
		}
	}
	return resolve.Module{}, false
}

func loadDiffEntry(ctx context.Context, loader *engine.Loader, modulePath, version string, locator *modfile.Source) (modcache.Entry, error) {
	request := resolve.LoadRequest{
		Path: modulePath, Version: version, Source: locator,
		OriginalPath: modulePath, OriginalVersion: version,
	}
	if _, err := loader.Load(ctx, request); err != nil {
		return modcache.Entry{}, err
	}
	entry, ok := loader.Entry(modulePath, version)
	if !ok {
		return modcache.Entry{}, errors.New("loader did not record the immutable cache entry")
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
