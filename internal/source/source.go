// Package source resolves and downloads immutable skill modules.
//
// Fetcher intentionally describes both direct Git repositories and HTTP module
// proxies. Callers can therefore resolve a graph without knowing how a module
// is transported, then hand the returned Artifact to modcache.
package source

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"

	"golang.org/x/mod/semver"
)

// Version identifies an immutable source revision using its canonical module
// version. Revision is populated for Git-backed modules.
type Version struct {
	Version  string    `json:"version"`
	Time     time.Time `json:"time,omitempty"`
	Revision string    `json:"revision,omitempty"`
}

// Artifact is the proxy-compatible representation of a module version.
// Zip uses the Go module archive layout: every entry is rooted at
// <escaped-module>@<escaped-version>/.
type Artifact struct {
	ModulePath string
	Version    string
	Revision   string
	Time       time.Time
	Mod        []byte
	Zip        []byte
	Origin     string
	// SourceKey binds cached bytes to the logical source declared by the
	// consumer. Transport implementations leave it empty; the engine stamps a
	// non-secret digest after fetching through any configured proxy chain.
	SourceKey string
}

// Fetcher resolves versions and downloads module artifacts.
type Fetcher interface {
	List(context.Context, string) ([]Version, error)
	Resolve(context.Context, string, string) (Version, error)
	Fetch(context.Context, string, string) (Artifact, error)
}

// ErrPatchRequiresCurrentVersion is returned when Resolve receives the
// relative query "patch". A patch update cannot be selected safely without
// the caller's current semantic version; callers should use List and choose
// the highest version with the same major and minor components.
var ErrPatchRequiresCurrentVersion = errors.New("patch version query requires a current semantic version baseline")

// NotFoundError indicates that a source does not contain the requested module
// or version. It permits proxy chains to fall through without hiding transport
// or integrity failures.
type NotFoundError struct {
	Module  string
	Version string
	Source  string
}

func (e *NotFoundError) Error() string {
	item := e.Module
	if e.Version != "" {
		item += "@" + e.Version
	}
	if e.Source == "" {
		return item + ": not found"
	}
	return fmt.Sprintf("%s: not found in %s", item, e.Source)
}

func IsNotFound(err error) bool {
	var target *NotFoundError
	return errors.As(err, &target)
}

// Chain tries sources in order. It only falls through on NotFoundError;
// authentication, network, and integrity failures are returned immediately.
type Chain []Fetcher

func (c Chain) List(ctx context.Context, modulePath string) ([]Version, error) {
	var last error
	for _, fetcher := range c {
		versions, err := fetcher.List(ctx, modulePath)
		if err != nil {
			if IsNotFound(err) {
				last = err
				continue
			}
			return nil, err
		}
		SortVersions(versions)
		return versions, nil
	}
	if last != nil {
		return nil, last
	}
	return nil, &NotFoundError{Module: modulePath}
}

func (c Chain) Resolve(ctx context.Context, modulePath, query string) (Version, error) {
	var last error
	for _, fetcher := range c {
		version, err := fetcher.Resolve(ctx, modulePath, query)
		if err == nil {
			return version, nil
		}
		if !IsNotFound(err) {
			return Version{}, err
		}
		last = err
	}
	if last == nil {
		last = &NotFoundError{Module: modulePath, Version: query}
	}
	return Version{}, last
}

func (c Chain) Fetch(ctx context.Context, modulePath, version string) (Artifact, error) {
	var last error
	for _, fetcher := range c {
		artifact, err := fetcher.Fetch(ctx, modulePath, version)
		if err == nil {
			return artifact, nil
		}
		if !IsNotFound(err) {
			return Artifact{}, err
		}
		last = err
	}
	if last == nil {
		last = &NotFoundError{Module: modulePath, Version: version}
	}
	return Artifact{}, last
}

// SortVersions sorts canonical semantic versions from newest to oldest.
func SortVersions(versions []Version) {
	sort.SliceStable(versions, func(i, j int) bool {
		return semver.Compare(versions[i].Version, versions[j].Version) > 0
	})
}

func normalizeQuery(query string) string {
	return strings.TrimPrefix(strings.TrimSpace(query), "@")
}

func rejectUnboundedPatchQuery(modulePath, query string) error {
	if query != "patch" {
		return nil
	}
	return fmt.Errorf("%s: %w", modulePath, ErrPatchRequiresCurrentVersion)
}
