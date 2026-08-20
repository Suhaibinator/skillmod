// Package modcache installs verified immutable skill module versions in a
// shared per-user cache.
package modcache

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/suhaibinator/skillmod/internal/source"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type Limits struct {
	MaxCompressed int64
	MaxExtracted  int64
	MaxFiles      int
}

func (limits Limits) withDefaults() Limits {
	if limits.MaxCompressed <= 0 {
		limits.MaxCompressed = 25 << 20
	}
	if limits.MaxExtracted <= 0 {
		limits.MaxExtracted = 100 << 20
	}
	if limits.MaxFiles <= 0 {
		limits.MaxFiles = 10_000
	}
	return limits
}

type Cache struct {
	Root   string
	Limits Limits
	mu     sync.Mutex
}

type Entry struct {
	ModulePath string    `json:"module_path"`
	Version    string    `json:"version"`
	Revision   string    `json:"revision,omitempty"`
	Time       time.Time `json:"time,omitempty"`
	Origin     string    `json:"origin,omitempty"`
	SourceKey  string    `json:"source_key,omitempty"`
	Hash       string    `json:"hash"`
	ModHash    string    `json:"mod_hash"`
	Dir        string    `json:"-"`
}

// EntryValidator performs acceptance checks against a verified cache entry.
// When an artifact is not already cached, validation runs against a private
// staging directory before the entry is made visible at its immutable path.
// Validators must be deterministic and side-effect free; a concurrent install
// winner may cause validation to run again against the winning entry.
type EntryValidator func(Entry) error

func New(root string) (*Cache, error) {
	if root == "" {
		var err error
		root, err = DefaultRoot()
		if err != nil {
			return nil, err
		}
	}
	absolute, err := filepath.Abs(root)
	if err != nil {
		return nil, fmt.Errorf("resolve module cache path: %w", err)
	}
	return &Cache{Root: filepath.Clean(absolute)}, nil
}

// Ensure returns an existing verified entry or fetches and installs it.
func (cache *Cache) Ensure(ctx context.Context, modulePath, version string, fetcher source.Fetcher) (Entry, error) {
	entry, err := cache.Lookup(modulePath, version)
	if err == nil {
		if verifyErr := cache.Verify(entry); verifyErr != nil {
			return Entry{}, verifyErr
		}
		return entry, nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return Entry{}, err
	}
	artifact, err := fetcher.Fetch(ctx, modulePath, version)
	if err != nil {
		return Entry{}, err
	}
	if err := validateFetchedIdentity(artifact, modulePath, version); err != nil {
		return Entry{}, err
	}
	return cache.Install(artifact)
}

// EnsureFrom is Ensure with an explicit, non-secret logical source binding.
// An entry cached for another source is never reused without fetching the
// requested source and proving that it produces identical immutable bytes.
func (cache *Cache) EnsureFrom(ctx context.Context, modulePath, version, sourceKey string, fetcher source.Fetcher) (Entry, error) {
	return cache.EnsureFromValidated(ctx, modulePath, version, sourceKey, fetcher, nil)
}

// EnsureFromValidated is EnsureFrom with an acceptance gate. Newly fetched
// bytes remain in a private staging directory until validate succeeds. A
// rejected artifact is removed without touching an entry which existed before
// this call or won a concurrent install race.
func (cache *Cache) EnsureFromValidated(
	ctx context.Context,
	modulePath, version, sourceKey string,
	fetcher source.Fetcher,
	validate EntryValidator,
) (Entry, error) {
	if sourceKey == "" {
		return Entry{}, errors.New("cache source key is required")
	}
	entry, err := cache.Lookup(modulePath, version)
	if err == nil {
		if verifyErr := cache.Verify(entry); verifyErr != nil {
			return Entry{}, verifyErr
		}
		if entry.SourceKey == sourceKey {
			if validate != nil {
				if validateErr := validate(entry); validateErr != nil {
					return Entry{}, validateErr
				}
			}
			return entry, nil
		}
	} else if !errors.Is(err, fs.ErrNotExist) {
		return Entry{}, err
	}
	artifact, err := fetcher.Fetch(ctx, modulePath, version)
	if err != nil {
		return Entry{}, err
	}
	if err := validateFetchedIdentity(artifact, modulePath, version); err != nil {
		return Entry{}, err
	}
	artifact.SourceKey = sourceKey
	entry, err = cache.installValidated(artifact, validate)
	if err != nil {
		return Entry{}, err
	}
	// Install may have proven equality with an entry bound to another source.
	// Return the binding verified for this invocation without rewriting the
	// immutable on-disk metadata; a later online use will re-prove equality.
	entry.SourceKey = sourceKey
	return entry, nil
}

func validateFetchedIdentity(artifact source.Artifact, modulePath, version string) error {
	if artifact.ModulePath != modulePath || artifact.Version != version {
		return fmt.Errorf(
			"source returned artifact %s@%s for requested module %s@%s",
			artifact.ModulePath, artifact.Version, modulePath, version,
		)
	}
	return nil
}

func (cache *Cache) Install(artifact source.Artifact) (Entry, error) {
	return cache.installValidated(artifact, nil)
}

func (cache *Cache) installValidated(artifact source.Artifact, validate EntryValidator) (Entry, error) {
	cache.mu.Lock()
	defer cache.mu.Unlock()

	if artifact.ModulePath == "" || artifact.Version == "" {
		return Entry{}, errors.New("artifact module path and version are required")
	}
	if err := module.Check(artifact.ModulePath, artifact.Version); err != nil {
		return Entry{}, fmt.Errorf("invalid module identity: %w", err)
	}
	if semver.Canonical(artifact.Version) != artifact.Version {
		return Entry{}, fmt.Errorf("module version %q is not canonical", artifact.Version)
	}
	finalDir, err := cache.versionDir(artifact.ModulePath, artifact.Version)
	if err != nil {
		return Entry{}, err
	}
	hash, err := HashArchive(artifact.ModulePath, artifact.Version, artifact.Zip, cache.Limits)
	if err != nil {
		return Entry{}, fmt.Errorf("verify %s@%s: %w", artifact.ModulePath, artifact.Version, err)
	}
	modHash := HashMod(artifact.Mod)
	if existing, lookupErr := cache.lookupAt(finalDir); lookupErr == nil {
		if existing.ModulePath != artifact.ModulePath || existing.Version != artifact.Version {
			return Entry{}, fmt.Errorf("cache metadata identity mismatch for %s@%s", artifact.ModulePath, artifact.Version)
		}
		if existing.Hash != hash || existing.ModHash != modHash {
			return Entry{}, fmt.Errorf("checksum mismatch for immutable cached module %s@%s", artifact.ModulePath, artifact.Version)
		}
		if artifact.SourceKey != "" && existing.SourceKey == "" {
			// A legacy/unbound entry has just been re-fetched and proven equal.
			// Keep the in-memory binding; persisting it would mutate an otherwise
			// immutable cache directory.
			existing.SourceKey = artifact.SourceKey
		}
		if err := cache.Verify(existing); err != nil {
			return Entry{}, err
		}
		if validate != nil {
			if err := validate(existing); err != nil {
				return Entry{}, err
			}
		}
		return existing, nil
	} else if !errors.Is(lookupErr, fs.ErrNotExist) {
		return Entry{}, lookupErr
	}

	parent := filepath.Dir(finalDir)
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return Entry{}, fmt.Errorf("create module cache directory: %w", err)
	}
	staging, err := os.MkdirTemp(parent, ".install-")
	if err != nil {
		return Entry{}, fmt.Errorf("create module cache staging directory: %w", err)
	}
	committed := false
	defer func() {
		if !committed {
			makeWritable(staging)
			_ = os.RemoveAll(staging)
		}
	}()
	filesDir := filepath.Join(staging, "files")
	if err := os.Mkdir(filesDir, 0o755); err != nil {
		return Entry{}, err
	}
	foundManifest := false
	_, err = inspectArchive(artifact.ModulePath, artifact.Version, artifact.Zip, cache.Limits, func(name string, mode fs.FileMode, data []byte) error {
		if name == "skill.mod" {
			foundManifest = true
			// The sibling .mod response and the archive manifest must be the
			// same bytes. HashMod intentionally normalizes line endings, but a
			// lone carriage return can also change parser line boundaries (and
			// therefore dependency semantics). A normalized-hash comparison is
			// not a sufficient cross-artifact consistency check.
			if !bytes.Equal(data, artifact.Mod) {
				return errors.New("proxy .mod response does not match skill.mod in module archive")
			}
		}
		destination := filepath.Join(filesDir, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(destination), 0o755); err != nil {
			return fmt.Errorf("create cache directory for %q: %w", name, err)
		}
		if err := os.WriteFile(destination, data, mode.Perm()); err != nil {
			return fmt.Errorf("write cache path %q: %w", name, err)
		}
		return nil
	})
	if err != nil {
		return Entry{}, err
	}
	if !foundManifest {
		return Entry{}, errors.New("module archive has no skill.mod at module root")
	}
	entry := Entry{
		ModulePath: artifact.ModulePath,
		Version:    artifact.Version,
		Revision:   artifact.Revision,
		Time:       artifact.Time,
		Origin:     artifact.Origin,
		SourceKey:  artifact.SourceKey,
		Hash:       hash,
		ModHash:    modHash,
		Dir:        filesDir,
	}
	metadata, err := json.MarshalIndent(entry, "", "  ")
	if err != nil {
		return Entry{}, err
	}
	metadata = append(metadata, '\n')
	if err := os.WriteFile(filepath.Join(staging, "metadata.json"), metadata, 0o644); err != nil {
		return Entry{}, fmt.Errorf("write module cache metadata: %w", err)
	}
	if err := os.WriteFile(filepath.Join(staging, "skill.mod"), artifact.Mod, 0o644); err != nil {
		return Entry{}, fmt.Errorf("write module cache manifest: %w", err)
	}
	if err := makeReadOnly(staging); err != nil {
		return Entry{}, fmt.Errorf("make cached module read-only: %w", err)
	}
	if err := cache.Verify(entry); err != nil {
		return Entry{}, fmt.Errorf("verify staged module: %w", err)
	}
	if validate != nil {
		if err := validate(entry); err != nil {
			return Entry{}, err
		}
	}
	if err := os.Rename(staging, finalDir); err != nil {
		if existing, lookupErr := cache.lookupAt(finalDir); lookupErr == nil {
			if existing.Hash != hash || existing.ModHash != modHash {
				return Entry{}, fmt.Errorf("checksum mismatch for concurrently installed module %s@%s", artifact.ModulePath, artifact.Version)
			}
			if verifyErr := cache.Verify(existing); verifyErr != nil {
				return Entry{}, verifyErr
			}
			if validate != nil {
				if validateErr := validate(existing); validateErr != nil {
					return Entry{}, validateErr
				}
			}
			return existing, nil
		}
		return Entry{}, fmt.Errorf("commit cached module: %w", err)
	}
	committed = true
	entry.Dir = filepath.Join(finalDir, "files")
	if err := cache.Verify(entry); err != nil {
		makeWritable(finalDir)
		if removeErr := os.RemoveAll(finalDir); removeErr != nil {
			return Entry{}, fmt.Errorf("post-verify installed module: %w (also failed to remove invalid cache entry: %v)", err, removeErr)
		}
		return Entry{}, fmt.Errorf("post-verify installed module: %w", err)
	}
	return entry, nil
}

func (cache *Cache) Lookup(modulePath, version string) (Entry, error) {
	if err := module.Check(modulePath, version); err != nil {
		return Entry{}, fmt.Errorf("invalid module identity: %w", err)
	}
	if semver.Canonical(version) != version {
		return Entry{}, fmt.Errorf("module version %q is not canonical", version)
	}
	directory, err := cache.versionDir(modulePath, version)
	if err != nil {
		return Entry{}, err
	}
	entry, err := cache.lookupAt(directory)
	if err != nil {
		return Entry{}, err
	}
	if entry.ModulePath != modulePath || entry.Version != version {
		return Entry{}, fmt.Errorf("cache metadata identity mismatch for %s@%s", modulePath, version)
	}
	return entry, nil
}

// List returns cached versions for modulePath from newest to oldest. It reads
// metadata but intentionally does not hash every tree; Load/Ensure verifies the
// selected entry before use.
func (cache *Cache) List(modulePath string) ([]Entry, error) {
	if err := module.CheckPath(modulePath); err != nil {
		return nil, fmt.Errorf("invalid module path: %w", err)
	}
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return nil, fmt.Errorf("escape module path: %w", err)
	}
	versionsDir := filepath.Join(cache.Root, filepath.FromSlash(escapedPath), "@v")
	directories, err := os.ReadDir(versionsDir)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("list cached versions for %s: %w", modulePath, err)
	}
	entries := make([]Entry, 0, len(directories))
	for _, directory := range directories {
		if !directory.IsDir() || strings.HasPrefix(directory.Name(), ".") {
			continue
		}
		version, err := module.UnescapeVersion(directory.Name())
		if err != nil || module.Check(modulePath, version) != nil || semver.Canonical(version) != version {
			continue
		}
		entry, err := cache.lookupAt(filepath.Join(versionsDir, directory.Name()))
		if err != nil {
			return nil, fmt.Errorf("read cached version %s@%s: %w", modulePath, version, err)
		}
		if entry.ModulePath != modulePath || entry.Version != version {
			return nil, fmt.Errorf("cache metadata identity mismatch for %s@%s", modulePath, version)
		}
		entries = append(entries, entry)
	}
	sort.Slice(entries, func(i, j int) bool {
		return semver.Compare(entries[i].Version, entries[j].Version) > 0
	})
	return entries, nil
}

func (cache *Cache) lookupAt(directory string) (Entry, error) {
	data, err := os.ReadFile(filepath.Join(directory, "metadata.json"))
	if err != nil {
		return Entry{}, err
	}
	var entry Entry
	if err := json.Unmarshal(data, &entry); err != nil {
		return Entry{}, fmt.Errorf("decode module cache metadata: %w", err)
	}
	entry.Dir = filepath.Join(directory, "files")
	if entry.ModulePath == "" || entry.Version == "" || entry.Hash == "" || entry.ModHash == "" {
		return Entry{}, fmt.Errorf("invalid module cache metadata in %s", directory)
	}
	return entry, nil
}

func (cache *Cache) Verify(entry Entry) error {
	hash, err := HashDirectory(entry.Dir)
	if err != nil {
		return fmt.Errorf("verify cached module %s@%s: %w", entry.ModulePath, entry.Version, err)
	}
	if hash != entry.Hash {
		return fmt.Errorf("cached module %s@%s checksum mismatch: got %s, want %s", entry.ModulePath, entry.Version, hash, entry.Hash)
	}
	manifest, err := os.ReadFile(filepath.Join(filepath.Dir(entry.Dir), "skill.mod"))
	if err != nil {
		return fmt.Errorf("read cached module manifest: %w", err)
	}
	if got := HashMod(manifest); got != entry.ModHash {
		return fmt.Errorf("cached module %s@%s manifest checksum mismatch: got %s, want %s", entry.ModulePath, entry.Version, got, entry.ModHash)
	}
	return nil
}

func (cache *Cache) versionDir(modulePath, version string) (string, error) {
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return "", fmt.Errorf("escape module path: %w", err)
	}
	escapedVersion, err := module.EscapeVersion(version)
	if err != nil {
		return "", fmt.Errorf("escape module version: %w", err)
	}
	return filepath.Join(cache.Root, filepath.FromSlash(escapedPath), "@v", escapedVersion), nil
}

func makeReadOnly(root string) error {
	var directories []string
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.IsDir() {
			directories = append(directories, path)
			return nil
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		mode := fs.FileMode(0o444)
		if info.Mode()&0o111 != 0 {
			mode = 0o555
		}
		return os.Chmod(path, mode)
	})
	if err != nil {
		return err
	}
	for index := len(directories) - 1; index >= 0; index-- {
		if err := os.Chmod(directories[index], 0o555); err != nil {
			return err
		}
	}
	return nil
}

func makeWritable(root string) {
	_ = filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return nil
		}
		if entry.IsDir() {
			_ = os.Chmod(path, 0o755)
		} else {
			_ = os.Chmod(path, 0o644)
		}
		return nil
	})
}

// IsCachePath reports whether target is within this cache root after resolving
// the target path lexically. It is useful to protect referenced entries in GC.
func (cache *Cache) IsCachePath(target string) bool {
	absolute, err := filepath.Abs(target)
	if err != nil {
		return false
	}
	relative, err := filepath.Rel(cache.Root, absolute)
	return err == nil && relative != ".." && !strings.HasPrefix(relative, ".."+string(filepath.Separator))
}
