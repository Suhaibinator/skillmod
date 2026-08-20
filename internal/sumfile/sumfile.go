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
)

// Kind identifies the content authenticated by an Entry.
type Kind uint8

const (
	Tree Kind = iota
	Manifest
)

// Entry is one authenticated module artifact.
type Entry struct {
	Module  string
	Version string
	Kind    Kind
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
		version, kind := fields[1], Tree
		if strings.HasSuffix(version, "/skill.mod") {
			version = strings.TrimSuffix(version, "/skill.mod")
			kind = Manifest
		}
		entry := Entry{Module: fields[0], Version: version, Kind: kind, Hash: fields[2]}
		if !strings.HasPrefix(entry.Hash, "h1:") {
			return nil, fmt.Errorf("%s:%d: unsupported hash %q", path, line, entry.Hash)
		}
		key := entryKey(entry.Module, entry.Version, entry.Kind)
		if prior, ok := out.entries[key]; ok && prior.Hash != entry.Hash {
			return nil, fmt.Errorf("%s:%d: conflicting hashes for %s %s", path, line, entry.Module, fields[1])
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
	if entry.Module == "" || entry.Version == "" || !strings.HasPrefix(entry.Hash, "h1:") {
		return errors.New("invalid sum entry")
	}
	if f.entries == nil {
		f.entries = make(map[string]Entry)
	}
	key := entryKey(entry.Module, entry.Version, entry.Kind)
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
	prior, ok := f.entries[entryKey(entry.Module, entry.Version, entry.Kind)]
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
		if entries[i].Version != entries[j].Version {
			return entries[i].Version < entries[j].Version
		}
		return entries[i].Kind < entries[j].Kind
	})
	return entries
}

// Format renders canonical skill.sum contents.
func (f *File) Format() []byte {
	var b strings.Builder
	for _, entry := range f.Entries() {
		version := entry.Version
		if entry.Kind == Manifest {
			version += "/skill.mod"
		}
		fmt.Fprintf(&b, "%s %s %s\n", entry.Module, version, entry.Hash)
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

func entryKey(module, version string, kind Kind) string {
	return fmt.Sprintf("%s\x00%s\x00%d", module, version, kind)
}
