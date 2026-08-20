// Package sumfile parses and writes skill.sum files.
package sumfile

import (
	"bufio"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/repopath"
	"golang.org/x/mod/semver"
)

// Entry authenticates one immutable repository tree.
type Entry struct {
	Module  string
	Version string
	Hash    string
}

// File is the in-memory representation of a skill.sum file.
type File struct {
	entries map[string]Entry
}

// New returns an empty sum file.
func New() *File { return &File{entries: make(map[string]Entry)} }

// Read reads path. A missing file is treated as an empty sum file.
func Read(path string) (*File, error) {
	f, err := os.Open(path)
	if errors.Is(err, os.ErrNotExist) {
		return New(), nil
	}
	if err != nil {
		return nil, err
	}
	defer f.Close()

	out := New()
	scanner := bufio.NewScanner(f)
	for line := 1; scanner.Scan(); line++ {
		text := strings.TrimSpace(scanner.Text())
		if text == "" {
			continue
		}
		fields := strings.Fields(text)
		if len(fields) != 3 {
			return nil, fmt.Errorf("%s:%d: expected module, version, and hash", path, line)
		}
		entry := Entry{Module: fields[0], Version: fields[1], Hash: fields[2]}
		if err := validateEntry(entry); err != nil {
			return nil, fmt.Errorf("%s:%d: %w", path, line, err)
		}
		key := entryKey(entry.Module, entry.Version)
		if prior, ok := out.entries[key]; ok && prior.Hash != entry.Hash {
			return nil, fmt.Errorf("%s:%d: conflicting hashes for %s %s", path, line, entry.Module, entry.Version)
		}
		out.entries[key] = entry
	}
	if err := scanner.Err(); err != nil {
		return nil, fmt.Errorf("read %s: %w", path, err)
	}
	return out, nil
}

// Add records a hash. It returns an error rather than replacing an observation
// when the same module content was previously seen with a different hash.
func (f *File) Add(entry Entry) error {
	if f == nil {
		return errors.New("nil sum file")
	}
	if err := validateEntry(entry); err != nil {
		return err
	}
	if f.entries == nil {
		f.entries = make(map[string]Entry)
	}
	key := entryKey(entry.Module, entry.Version)
	if prior, ok := f.entries[key]; ok && prior.Hash != entry.Hash {
		return fmt.Errorf("checksum mismatch for %s@%s: have %s, got %s", entry.Module, entry.Version, prior.Hash, entry.Hash)
	}
	f.entries[key] = entry
	return nil
}

// Check verifies an entry if it has already been observed. The boolean is
// false when the entry is absent.
func (f *File) Check(entry Entry) (bool, error) {
	if f == nil {
		return false, nil
	}
	if err := validateEntry(entry); err != nil {
		return false, err
	}
	prior, ok := f.entries[entryKey(entry.Module, entry.Version)]
	if !ok {
		return false, nil
	}
	if prior.Hash != entry.Hash {
		return true, fmt.Errorf("checksum mismatch for %s@%s: have %s, got %s", entry.Module, entry.Version, prior.Hash, entry.Hash)
	}
	return true, nil
}

// Entries returns entries in canonical order.
func (f *File) Entries() []Entry {
	entries := make([]Entry, 0, len(f.entries))
	for _, entry := range f.entries {
		entries = append(entries, entry)
	}
	sort.Slice(entries, func(i, j int) bool {
		if entries[i].Module != entries[j].Module {
			return entries[i].Module < entries[j].Module
		}
		return entries[i].Version < entries[j].Version
	})
	return entries
}

// Format renders canonical skill.sum contents.
func (f *File) Format() []byte {
	var b strings.Builder
	for _, entry := range f.Entries() {
		fmt.Fprintf(&b, "%s %s %s\n", entry.Module, entry.Version, entry.Hash)
	}
	return []byte(b.String())
}

// Write atomically writes path with ordinary repository-file permissions.
func (f *File) Write(path string) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(filepath.Dir(path), ".skill-sum-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if err := tmp.Chmod(0o644); err != nil {
		tmp.Close()
		return err
	}
	if _, err := tmp.Write(f.Format()); err != nil {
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
	return os.Rename(tmpName, path)
}

func entryKey(modulePath, version string) string {
	return modulePath + "\x00" + version
}

func validateEntry(entry Entry) error {
	if err := repopath.Check(entry.Module); err != nil {
		return fmt.Errorf("invalid repository path %q: %w", entry.Module, err)
	}
	if !semver.IsValid(entry.Version) || semver.Canonical(entry.Version) != entry.Version {
		return fmt.Errorf("repository version %q is not canonical", entry.Version)
	}
	if !strings.HasPrefix(entry.Hash, "h1:") {
		return fmt.Errorf("unsupported hash %q", entry.Hash)
	}
	return nil
}
