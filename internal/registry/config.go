package registry

import (
	"net/http"
	"time"
)

const (
	defaultMaxBodyBytes      = int64(35 << 20)
	defaultMaxArtifactBytes  = int64(25 << 20)
	defaultMaxExtractedBytes = int64(100 << 20)
	defaultMaxFiles          = 10_000
)

// Config controls the registry HTTP service. Zero values use conservative
// defaults suitable for a small, internet-facing registry.
type Config struct {
	BootstrapToken string
	// RegistryURL is the canonical externally reachable registry base URL.
	// Registry-native module paths must begin with its host/path followed by
	// their namespace (for example, skills.example.com/acme/...).
	RegistryURL string
	OIDC        *OIDCConfig
	// OIDCProvider overrides discovery-backed OIDC, primarily for private
	// providers and tests. OIDC.PublicURL is still used as the callback base.
	OIDCProvider     OIDCProvider
	MaxBodyBytes     int64
	MaxArtifactBytes int64
	MaxExtractedSize int64
	MaxFiles         int
	Now              func() time.Time
}

// OIDCConfig enables browser-based authorization-code login. Access is still
// denied unless an owner has granted the identity a namespace role.
type OIDCConfig struct {
	Issuer       string
	ClientID     string
	ClientSecret string
	PublicURL    string
	HTTPClient   *http.Client
}

func (c Config) withDefaults() Config {
	if c.MaxBodyBytes <= 0 {
		c.MaxBodyBytes = defaultMaxBodyBytes
	}
	if c.MaxArtifactBytes <= 0 {
		c.MaxArtifactBytes = defaultMaxArtifactBytes
	}
	if c.MaxExtractedSize <= 0 {
		c.MaxExtractedSize = defaultMaxExtractedBytes
	}
	if c.MaxFiles <= 0 {
		c.MaxFiles = defaultMaxFiles
	}
	if c.Now == nil {
		c.Now = time.Now
	}
	return c
}
