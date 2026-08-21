package app

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
)

type reachabilityRecord struct {
	Version  int               `json:"version"`
	RepoRoot string            `json:"repo_root"`
	Links    map[string]string `json:"links"`
}

// registerProject protects snapshots referenced by download-only workspaces
// from cache GC without colliding with the linker's ownership record.
func (manager *Manager) registerProject() error {
	root, err := filepath.EvalSymlinks(manager.root)
	if err != nil {
		return fmt.Errorf("resolve project root: %w", err)
	}
	root = filepath.Clean(root)
	digest := sha256.Sum256([]byte(root))
	path := filepath.Join(manager.paths.Projects(), hex.EncodeToString(digest[:])+".reach.json")
	record := reachabilityRecord{Version: 1, RepoRoot: root, Links: map[string]string{}}
	if matches, err := reachabilityMatches(path, record); err != nil || matches {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return fmt.Errorf("create project reachability directory: %w", err)
	}
	data, err := json.MarshalIndent(record, "", "  ")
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
		if matches, matchErr := reachabilityMatches(path, record); matchErr == nil && matches {
			return nil
		}
		return fmt.Errorf("commit project reachability record: %w", err)
	}
	return nil
}

func reachabilityMatches(path string, expected reachabilityRecord) (bool, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, fmt.Errorf("read project reachability record: %w", err)
	}
	var actual reachabilityRecord
	if err := json.Unmarshal(data, &actual); err != nil {
		return false, fmt.Errorf("decode project reachability record: %w", err)
	}
	if actual.Version != expected.Version || actual.RepoRoot != expected.RepoRoot || actual.Links == nil || len(actual.Links) != 0 {
		return false, fmt.Errorf("project reachability record does not match %s", expected.RepoRoot)
	}
	return true, nil
}
