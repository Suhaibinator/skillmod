// Package config locates skillmod's per-user files and stores non-secret
// client preferences. Registry tokens are accepted from SKILLMOD_TOKEN and,
// when saved interactively, are kept in a mode-0600 credentials file.
package config

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"strings"
)

type Paths struct {
	Cache  string
	Config string
	State  string
}

func UserPaths() (Paths, error) {
	cache := os.Getenv("SKILLMODCACHE")
	if cache == "" {
		base, err := os.UserCacheDir()
		if err != nil {
			return Paths{}, err
		}
		cache = filepath.Join(base, "skillmod")
	}
	config := os.Getenv("SKILLMODCONFIG")
	if config == "" {
		base, err := os.UserConfigDir()
		if err != nil {
			return Paths{}, err
		}
		config = filepath.Join(base, "skillmod")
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
	return Paths{Cache: filepath.Clean(cache), Config: filepath.Clean(config), State: filepath.Clean(state)}, nil
}

func (p Paths) UserMod() string     { return filepath.Join(p.Config, "skill.mod") }
func (p Paths) UserSum() string     { return filepath.Join(p.Config, "skill.sum") }
func (p Paths) ModCache() string    { return filepath.Join(p.Cache, "mod") }
func (p Paths) VCSCache() string    { return filepath.Join(p.Cache, "vcs") }
func (p Paths) Projects() string    { return filepath.Join(p.State, "projects") }
func (p Paths) Credentials() string { return filepath.Join(p.Config, "credentials.json") }

type Credentials struct {
	Registries map[string]string `json:"registries"`
}

func LoadCredentials(paths Paths) (*Credentials, error) {
	out := &Credentials{Registries: make(map[string]string)}
	data, err := os.ReadFile(paths.Credentials())
	if errors.Is(err, os.ErrNotExist) {
		return out, nil
	}
	if err != nil {
		return nil, err
	}
	if err := json.Unmarshal(data, out); err != nil {
		return nil, fmt.Errorf("parse credentials: %w", err)
	}
	if out.Registries == nil {
		out.Registries = make(map[string]string)
	}
	return out, nil
}

func (c *Credentials) Token(registryURL string) string {
	key := registryKey(registryURL)
	if token := os.Getenv("SKILLMOD_TOKEN"); token != "" {
		// A bearer token must never be sent to an arbitrary registry named by a
		// repository manifest. Environment credentials are therefore useful
		// only when their intended origin is explicit.
		if origin := os.Getenv("SKILLMOD_REGISTRY"); origin != "" && registryKey(origin) == key {
			return token
		}
	}
	if c == nil {
		return ""
	}
	return c.Registries[key]
}

func (c *Credentials) Set(registryURL, token string) error {
	if c.Registries == nil {
		c.Registries = make(map[string]string)
	}
	key := registryKey(registryURL)
	if key == "" {
		return errors.New("invalid registry URL")
	}
	if token == "" {
		delete(c.Registries, key)
	} else {
		c.Registries[key] = strings.TrimSpace(token)
	}
	return nil
}

func (c *Credentials) Write(paths Paths) error {
	if err := os.MkdirAll(paths.Config, 0o700); err != nil {
		return err
	}
	data, err := json.MarshalIndent(c, "", "  ")
	if err != nil {
		return err
	}
	data = append(data, '\n')
	tmp, err := os.CreateTemp(paths.Config, ".credentials-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if err := tmp.Chmod(0o600); err != nil {
		tmp.Close()
		return err
	}
	if _, err := tmp.Write(data); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Sync(); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmpName, paths.Credentials())
}

func registryKey(raw string) string {
	parsed, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || parsed.Scheme == "" || parsed.Host == "" {
		return ""
	}
	parsed.Path = strings.TrimSuffix(parsed.EscapedPath(), "/")
	parsed.RawQuery = ""
	parsed.Fragment = ""
	return parsed.String()
}
