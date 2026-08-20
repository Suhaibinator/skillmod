package engine

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"net/url"
	"path/filepath"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/source"
	"github.com/suhaibinator/skillmod/internal/sumfile"
)

// Loader resolves Git references and installs immutable repository snapshots.
type Loader struct {
	Paths   config.Paths
	Cache   *modcache.Cache
	Offline bool
}

func NewLoader(paths config.Paths, offline bool) (*Loader, error) {
	cache, err := modcache.New(paths.ModCache())
	if err != nil {
		return nil, err
	}
	return &Loader{Paths: paths, Cache: cache, Offline: offline}, nil
}

func (loader *Loader) ResolveVersion(ctx context.Context, repoPath, query string, locator *modfile.Source) (source.Version, error) {
	fetcher, err := loader.fetcher(locator)
	if err != nil {
		return source.Version{}, err
	}
	return fetcher.Resolve(ctx, repoPath, query)
}

func (loader *Loader) Versions(ctx context.Context, repoPath string, locator *modfile.Source) ([]source.Version, error) {
	fetcher, err := loader.fetcher(locator)
	if err != nil {
		return nil, err
	}
	return fetcher.List(ctx, repoPath)
}

// Load returns a checksum-gated immutable snapshot. Existing sums are checked
// before any mapped content is accepted, and frozen mode requires an entry.
func (loader *Loader) Load(ctx context.Context, repo modfile.Repo, sums []*sumfile.File, frozen bool) (modcache.Entry, error) {
	if repo.Source == nil {
		return modcache.Entry{}, fmt.Errorf("repository %s has no Git source", repo.Path)
	}
	if err := validateStableSourceLocator(repo.Source); err != nil {
		return modcache.Entry{}, err
	}
	sourceKey := cacheSourceKey(repo.Source)
	validate := func(entry modcache.Entry) error { return checkEntrySums(entry, sums, frozen) }
	if loader.Offline {
		entry, err := loader.Cache.Lookup(repo.Path, repo.Version)
		if err != nil {
			if errors.Is(err, fs.ErrNotExist) {
				return modcache.Entry{}, fmt.Errorf("repository %s@%s is not cached (offline mode)", repo.Path, repo.Version)
			}
			return modcache.Entry{}, err
		}
		if err := loader.Cache.Verify(entry); err != nil {
			return modcache.Entry{}, err
		}
		if entry.SourceKey != sourceKey {
			return modcache.Entry{}, fmt.Errorf("cached repository %s@%s belongs to a different Git source", repo.Path, repo.Version)
		}
		if err := validate(entry); err != nil {
			return modcache.Entry{}, err
		}
		return entry, nil
	}
	fetcher, err := loader.fetcher(repo.Source)
	if err != nil {
		return modcache.Entry{}, err
	}
	entry, err := loader.Cache.EnsureFromValidated(ctx, repo.Path, repo.Version, sourceKey, fetcher, validate)
	if err != nil {
		return modcache.Entry{}, err
	}
	return entry, nil
}

func (loader *Loader) fetcher(locator *modfile.Source) (source.Fetcher, error) {
	if locator == nil {
		return nil, errors.New("missing Git source locator")
	}
	if err := validateStableSourceLocator(locator); err != nil {
		return nil, err
	}
	return source.NewGit(locator.URL, source.GitOptions{CacheDir: loader.Paths.VCSCache(), Offline: loader.Offline})
}

func checkEntrySums(entry modcache.Entry, sums []*sumfile.File, frozen bool) error {
	checksum := sumfile.Entry{Module: entry.ModulePath, Version: entry.Version, Hash: entry.Hash}
	observed := false
	for _, file := range sums {
		found, err := file.Check(checksum)
		if err != nil {
			return err
		}
		observed = observed || found
	}
	if frozen && !observed {
		return fmt.Errorf("missing checksum for %s@%s in frozen mode", entry.ModulePath, entry.Version)
	}
	return nil
}

func cacheSourceKey(locator *modfile.Source) string {
	digest := sha256.Sum256([]byte(locator.Key()))
	return "sha256:" + hex.EncodeToString(digest[:])
}

func validateStableSourceLocator(locator *modfile.Source) error {
	if locator == nil || strings.TrimSpace(locator.URL) == "" {
		return errors.New("missing Git source locator")
	}
	if isRelativeGitLocator(locator.URL) {
		return fmt.Errorf("relative Git source %q is not stable for the global cache; use an absolute URL or path", locator.URL)
	}
	return nil
}

func isRelativeGitLocator(raw string) bool {
	raw = strings.TrimSpace(raw)
	if raw == "" || filepath.IsAbs(raw) || strings.HasPrefix(raw, `\\`) {
		return false
	}
	if len(raw) >= 3 && ((raw[0] >= 'a' && raw[0] <= 'z') || (raw[0] >= 'A' && raw[0] <= 'Z')) && raw[1] == ':' {
		return raw[2] != '/' && raw[2] != '\\'
	}
	if parsed, err := url.Parse(raw); err == nil && parsed.Scheme != "" {
		return false
	}
	colon := strings.IndexByte(raw, ':')
	separator := strings.IndexAny(raw, `/\\`)
	return !(colon > 0 && (separator < 0 || colon < separator))
}
