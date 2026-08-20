// Package source resolves and downloads immutable Git repository snapshots.
package source

import (
	"context"
	"fmt"
	"sort"
	"strings"
	"time"

	"golang.org/x/mod/semver"
)

// Version identifies an immutable repository revision. Version is either a
// canonical semantic-version tag or a pseudo-version derived from Revision.
type Version struct {
	Version  string    `json:"version"`
	Time     time.Time `json:"time,omitempty"`
	Revision string    `json:"revision,omitempty"`
}

// Artifact is an immutable repository snapshot. ModulePath is the consumer's
// stable identity for the repository; it does not need to be declared by the
// repository itself. Zip uses a Go-style archive layout so the cache can
// validate and extract it without trusting source-controlled paths.
type Artifact struct {
	ModulePath string
	Version    string
	Revision   string
	Time       time.Time
	Zip        []byte
	Origin     string
	// SourceKey binds cached bytes to the logical source declared by the
	// consumer. Transport implementations leave it empty; the engine stamps a
	// non-secret digest after fetching from the declared Git source.
	SourceKey string
}

// Fetcher resolves versions and downloads repository snapshots.
type Fetcher interface {
	List(context.Context, string) ([]Version, error)
	Resolve(context.Context, string, string) (Version, error)
	Fetch(context.Context, string, string) (Artifact, error)
}

// NotFoundError indicates that a source does not contain the requested
// repository or version.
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

// SortVersions sorts canonical semantic versions from newest to oldest.
func SortVersions(versions []Version) {
	sort.SliceStable(versions, func(i, j int) bool {
		return semver.Compare(versions[i].Version, versions[j].Version) > 0
	})
}

func normalizeQuery(query string) string {
	return strings.TrimSpace(query)
}
