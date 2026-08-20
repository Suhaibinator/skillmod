package source

import (
	"fmt"
	"net/http"
	"strings"
)

type Kind string

const (
	KindGit      Kind = "git"
	KindRegistry Kind = "registry"
)

// Spec is a transport locator from a skill.mod requirement.
type Spec struct {
	Kind    Kind
	URL     string
	Subdir  string
	Token   string
	Offline bool
}

// Manager constructs transport-specific Fetchers with shared defaults.
type Manager struct {
	VCSCacheDir string
	HTTPClient  *http.Client
	// RegistryToken returns a bearer token for a registry/proxy URL. An
	// explicit Spec.Token takes precedence.
	RegistryToken func(string) string
}

func (m Manager) Open(spec Spec) (Fetcher, error) {
	switch spec.Kind {
	case KindGit:
		return NewGit(spec.URL, GitOptions{Subdir: spec.Subdir, CacheDir: m.VCSCacheDir, Offline: spec.Offline})
	case KindRegistry:
		token := spec.Token
		if token == "" && m.RegistryToken != nil {
			token = m.RegistryToken(spec.URL)
		}
		return NewRegistry(spec.URL, RegistryOptions{Client: m.HTTPClient, Token: token})
	default:
		return nil, fmt.Errorf("unsupported source kind %q", spec.Kind)
	}
}

// ParseProxyList converts the comma-separated SKILLPROXY form into registry
// fetchers. The returned direct/off flags let the caller decide whether to add
// a declared Git source or disable all source access.
func (m Manager) ParseProxyList(value string) (proxies []Fetcher, direct, off bool, err error) {
	for _, raw := range strings.Split(value, ",") {
		entry := strings.TrimSpace(raw)
		if entry == "" {
			continue
		}
		switch entry {
		case "direct":
			direct = true
		case "off":
			off = true
		default:
			token := ""
			if m.RegistryToken != nil {
				token = m.RegistryToken(entry)
			}
			registry, openErr := NewRegistry(entry, RegistryOptions{Client: m.HTTPClient, Token: token})
			if openErr != nil {
				return nil, false, false, openErr
			}
			proxies = append(proxies, registry)
		}
	}
	if off && (direct || len(proxies) != 0) {
		return nil, false, false, fmt.Errorf("SKILLPROXY off cannot be combined with another source")
	}
	return proxies, direct, off, nil
}
