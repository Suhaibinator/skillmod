// Package config locates skillmod's per-user cache, configuration, and state.
package config

import (
	"os"
	"path/filepath"
)

// Paths contains every user-scoped location used by skillmod.
type Paths struct {
	Cache  string
	Config string
	State  string
}

// UserPaths resolves platform defaults, honoring public environment overrides.
func UserPaths() (Paths, error) {
	cache := os.Getenv("SKILLMODCACHE")
	if cache == "" {
		base, err := os.UserCacheDir()
		if err != nil {
			return Paths{}, err
		}
		cache = filepath.Join(base, "skillmod")
	}
	configuration := os.Getenv("SKILLMODCONFIG")
	if configuration == "" {
		base, err := os.UserConfigDir()
		if err != nil {
			return Paths{}, err
		}
		configuration = filepath.Join(base, "skillmod")
	}
	state := os.Getenv("SKILLMODSTATE")
	if state == "" {
		base := os.Getenv("XDG_STATE_HOME")
		if base == "" {
			home, err := os.UserHomeDir()
			if err != nil {
				return Paths{}, err
			}
			base = filepath.Join(home, ".local", "state")
		}
		state = filepath.Join(base, "skillmod")
	}
	return Paths{
		Cache: filepath.Clean(cache), Config: filepath.Clean(configuration), State: filepath.Clean(state),
	}, nil
}

func (p Paths) UserMod() string  { return filepath.Join(p.Config, "skill.mod") }
func (p Paths) UserSum() string  { return filepath.Join(p.Config, "skill.sum") }
func (p Paths) ModCache() string { return filepath.Join(p.Cache, "mod") }
func (p Paths) VCSCache() string { return filepath.Join(p.Cache, "vcs") }
func (p Paths) Projects() string { return filepath.Join(p.State, "projects") }
