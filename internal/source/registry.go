package source

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strings"
	"time"

	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

const (
	defaultRegistryResponseLimit         int64 = 25 << 20
	defaultRegistryRequestTimeout              = 60 * time.Second
	defaultRegistryResponseHeaderTimeout       = 15 * time.Second
)

var errRegistryRedirect = errors.New("registry redirects are not allowed")

type RegistryOptions struct {
	Client      *http.Client
	Token       string
	MaxResponse int64
}

// Registry consumes Go-proxy-shaped immutable read endpoints.
type Registry struct {
	base        *url.URL
	client      *http.Client
	token       string
	maxResponse int64
}

func NewRegistry(baseURL string, options RegistryOptions) (*Registry, error) {
	parsed, err := url.Parse(strings.TrimRight(strings.TrimSpace(baseURL), "/"))
	if err != nil {
		return nil, fmt.Errorf("parse registry URL: %w", err)
	}
	if parsed.Scheme != "https" && !(parsed.Scheme == "http" && isLoopbackRegistryHost(parsed.Hostname())) {
		return nil, fmt.Errorf("registry URL must use https (http is allowed only for loopback development servers)")
	}
	if parsed.Host == "" {
		return nil, fmt.Errorf("registry URL has no host")
	}
	if parsed.User != nil || parsed.RawQuery != "" || parsed.Fragment != "" {
		return nil, fmt.Errorf("registry URL must not contain user information, a query, or a fragment")
	}
	client := options.Client
	if client == nil {
		client = newDefaultRegistryHTTPClient()
	}
	limit := options.MaxResponse
	if limit <= 0 {
		limit = defaultRegistryResponseLimit
	}
	return &Registry{base: parsed, client: client, token: options.Token, maxResponse: limit}, nil
}

func newDefaultRegistryHTTPClient() *http.Client {
	dialer := &net.Dialer{
		Timeout:   30 * time.Second,
		KeepAlive: 30 * time.Second,
	}
	return &http.Client{
		Transport: &http.Transport{
			Proxy:                 http.ProxyFromEnvironment,
			DialContext:           dialer.DialContext,
			ForceAttemptHTTP2:     true,
			MaxIdleConns:          100,
			IdleConnTimeout:       90 * time.Second,
			TLSHandshakeTimeout:   10 * time.Second,
			ExpectContinueTimeout: 1 * time.Second,
			ResponseHeaderTimeout: defaultRegistryResponseHeaderTimeout,
		},
		Timeout:       defaultRegistryRequestTimeout,
		CheckRedirect: rejectRegistryRedirect,
	}
}

func rejectRegistryRedirect(*http.Request, []*http.Request) error {
	return errRegistryRedirect
}

func isLoopbackRegistryHost(host string) bool {
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

func (r *Registry) List(ctx context.Context, modulePath string) ([]Version, error) {
	body, err := r.get(ctx, modulePath, "", "list")
	if err != nil {
		return nil, err
	}
	versions := make([]Version, 0)
	for _, line := range strings.Split(string(body), "\n") {
		version := strings.TrimSpace(line)
		if !semver.IsValid(version) || semver.Canonical(version) != version || checkVersionMajor(modulePath, version) != nil {
			continue
		}
		versions = append(versions, Version{Version: version})
	}
	SortVersions(versions)
	return versions, nil
}

func (r *Registry) Resolve(ctx context.Context, modulePath, query string) (Version, error) {
	query = normalizeQuery(query)
	if err := rejectUnboundedPatchQuery(modulePath, query); err != nil {
		return Version{}, err
	}
	if query == "" || query == "latest" || query == "upgrade" {
		body, err := r.get(ctx, modulePath, "", "latest")
		if err != nil {
			return Version{}, err
		}
		return parseRegistryInfo(modulePath, body)
	}
	if !semver.IsValid(query) {
		return Version{}, fmt.Errorf("registry version query %q must be a semantic version or latest", query)
	}
	if semver.Canonical(query) != query {
		return Version{}, fmt.Errorf("registry version query %q is not canonical; use %q", query, semver.Canonical(query))
	}
	if err := checkVersionMajor(modulePath, query); err != nil {
		return Version{}, err
	}
	body, err := r.get(ctx, modulePath, query, "info")
	if err != nil {
		return Version{}, err
	}
	version, err := parseRegistryInfo(modulePath, body)
	if err != nil {
		return Version{}, err
	}
	if version.Version != query {
		return Version{}, fmt.Errorf("registry returned version %q for requested version %q", version.Version, query)
	}
	return version, nil
}

func (r *Registry) Fetch(ctx context.Context, modulePath, version string) (Artifact, error) {
	resolved, err := r.Resolve(ctx, modulePath, version)
	if err != nil {
		return Artifact{}, err
	}
	modFile, err := r.get(ctx, modulePath, resolved.Version, "mod")
	if err != nil {
		return Artifact{}, err
	}
	archive, err := r.get(ctx, modulePath, resolved.Version, "zip")
	if err != nil {
		return Artifact{}, err
	}
	return Artifact{
		ModulePath: modulePath,
		Version:    resolved.Version,
		Revision:   resolved.Revision,
		Time:       resolved.Time,
		Mod:        modFile,
		Zip:        archive,
		Origin:     r.base.String(),
	}, nil
}

func (r *Registry) get(ctx context.Context, modulePath, version, extension string) ([]byte, error) {
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return nil, fmt.Errorf("escape module path: %w", err)
	}
	suffix := "/" + escapedPath + "/@v/"
	if extension == "list" {
		suffix += "list"
	} else if extension == "latest" {
		suffix = "/" + escapedPath + "/@latest"
	} else {
		escapedVersion, escapeErr := module.EscapeVersion(version)
		if escapeErr != nil {
			return nil, fmt.Errorf("escape module version: %w", escapeErr)
		}
		suffix += escapedVersion + "." + extension
	}
	requestURL := strings.TrimRight(r.base.String(), "/") + suffix
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, requestURL, nil)
	if err != nil {
		return nil, fmt.Errorf("create registry request: %w", err)
	}
	request.Header.Set("Accept", "application/octet-stream, application/json")
	if r.token != "" {
		request.Header.Set("Authorization", "Bearer "+r.token)
	}
	// Clone the client value so an explicitly injected client is not mutated,
	// while still ensuring that bearer credentials cannot cross a redirect.
	client := *r.client
	client.CheckRedirect = rejectRegistryRedirect
	response, err := client.Do(request)
	if err != nil {
		if response != nil && response.Body != nil {
			_ = response.Body.Close()
		}
		return nil, fmt.Errorf("request registry %s: %w", r.base.Redacted(), err)
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound || response.StatusCode == http.StatusGone {
		return nil, &NotFoundError{Module: modulePath, Version: version, Source: r.base.Redacted()}
	}
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		message, _ := io.ReadAll(io.LimitReader(response.Body, 4096))
		return nil, fmt.Errorf("registry %s returned %s: %s", r.base.Redacted(), response.Status, strings.TrimSpace(string(message)))
	}
	body, err := io.ReadAll(io.LimitReader(response.Body, r.maxResponse+1))
	if err != nil {
		return nil, fmt.Errorf("read registry response: %w", err)
	}
	if int64(len(body)) > r.maxResponse {
		return nil, fmt.Errorf("registry response exceeds %d-byte limit", r.maxResponse)
	}
	return body, nil
}

func parseRegistryInfo(modulePath string, body []byte) (Version, error) {
	var info struct {
		Version  string    `json:"Version"`
		Time     time.Time `json:"Time"`
		Revision string    `json:"Revision,omitempty"`
	}
	if err := json.Unmarshal(body, &info); err != nil {
		return Version{}, fmt.Errorf("decode registry version info: %w", err)
	}
	if !semver.IsValid(info.Version) {
		return Version{}, fmt.Errorf("registry returned invalid version %q", info.Version)
	}
	if semver.Canonical(info.Version) != info.Version {
		return Version{}, fmt.Errorf("registry returned non-canonical version %q", info.Version)
	}
	if err := checkVersionMajor(modulePath, info.Version); err != nil {
		return Version{}, err
	}
	return Version{Version: info.Version, Time: info.Time, Revision: info.Revision}, nil
}

var _ Fetcher = (*Registry)(nil)
var _ Fetcher = (*Git)(nil)
