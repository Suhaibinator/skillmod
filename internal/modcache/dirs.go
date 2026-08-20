package modcache

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
)

// DefaultRoot returns the immutable repository cache location for the current OS.
func DefaultRoot() (string, error) {
	if root := os.Getenv("SKILLMODCACHE"); root != "" {
		return filepath.Join(filepath.Clean(root), "mod"), nil
	}
	root, err := os.UserCacheDir()
	if err != nil {
		return "", fmt.Errorf("locate user cache directory: %w", err)
	}
	return filepath.Join(root, "skillmod", "mod"), nil
}

// DefaultStateRoot returns a persistent per-user state directory. Unlike the
// cache, ownership records stored here must survive cache eviction.
func DefaultStateRoot() (string, error) {
	if value := os.Getenv("SKILLMODSTATE"); value != "" {
		return filepath.Clean(value), nil
	}
	if value := os.Getenv("XDG_STATE_HOME"); value != "" {
		return filepath.Join(value, "skillmod"), nil
	}
	home, err := os.UserHomeDir()
	if err != nil {
		return "", fmt.Errorf("locate user home directory: %w", err)
	}
	switch runtime.GOOS {
	case "darwin":
		return filepath.Join(home, "Library", "Application Support", "skillmod"), nil
	case "windows":
		if config, configErr := os.UserConfigDir(); configErr == nil {
			return filepath.Join(config, "skillmod"), nil
		}
		return filepath.Join(home, "AppData", "Local", "skillmod"), nil
	default:
		return filepath.Join(home, ".local", "state", "skillmod"), nil
	}
}
