package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
)

func acquireCacheUsageLease() (*modcache.Lease, error) {
	paths, err := config.UserPaths()
	if err != nil {
		return nil, err
	}
	return modcache.AcquireLease(paths.ModCache(), false)
}

// registerCacheProject records roots which resolve cached snapshots without
// necessarily creating projections (download, list, verify, and similar
// operations). Its separate record avoids racing with or overwriting the
// linker's ownership record for the same project.
func registerCacheProject(paths config.Paths, repoRoot string) error {
	root, err := filepath.Abs(repoRoot)
	if err != nil {
		return fmt.Errorf("resolve project root: %w", err)
	}
	root, err = filepath.EvalSymlinks(root)
	if err != nil {
		return fmt.Errorf("resolve project root: %w", err)
	}
	root = filepath.Clean(root)
	digest := sha256.Sum256([]byte(root))
	path := filepath.Join(paths.Projects(), hex.EncodeToString(digest[:])+".reach.json")
	state := cacheProjectState{Version: 1, RepoRoot: root, Links: map[string]string{}}
	if matches, err := cacheProjectRegistrationMatches(path, state); err != nil || matches {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return fmt.Errorf("create project reachability directory: %w", err)
	}
	data, err := json.MarshalIndent(state, "", "  ")
	if err != nil {
		return err
	}
	data = append(data, '\n')
	temporary, err := os.CreateTemp(filepath.Dir(path), ".reach-")
	if err != nil {
		return fmt.Errorf("create project reachability record: %w", err)
	}
	temporaryPath := temporary.Name()
	defer os.Remove(temporaryPath)
	if err := temporary.Chmod(0o600); err != nil {
		_ = temporary.Close()
		return err
	}
	if _, err := temporary.Write(data); err != nil {
		_ = temporary.Close()
		return err
	}
	if err := temporary.Sync(); err != nil {
		_ = temporary.Close()
		return err
	}
	if err := temporary.Close(); err != nil {
		return err
	}
	if err := os.Rename(temporaryPath, path); err != nil {
		// Windows does not replace an existing destination. A concurrent
		// registration of the identical canonical root is already success.
		if matches, matchErr := cacheProjectRegistrationMatches(path, state); matchErr == nil && matches {
			return nil
		}
		return fmt.Errorf("commit project reachability record: %w", err)
	}
	return nil
}

func cacheProjectRegistrationMatches(path string, expected cacheProjectState) (bool, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, fmt.Errorf("read project reachability record: %w", err)
	}
	var actual cacheProjectState
	if err := json.Unmarshal(data, &actual); err != nil {
		return false, fmt.Errorf("decode project reachability record: %w", err)
	}
	if actual.Version != expected.Version || actual.RepoRoot != expected.RepoRoot || actual.Links == nil || len(actual.Links) != 0 {
		return false, fmt.Errorf("project reachability record does not match %s", expected.RepoRoot)
	}
	return true, nil
}
