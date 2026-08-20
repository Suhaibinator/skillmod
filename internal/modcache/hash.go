package modcache

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"

	"golang.org/x/mod/module"
)

type hashRecord struct {
	name       string
	executable bool
	digest     [sha256.Size]byte
	size       int64
}

// HashMod returns a stable h1 hash after normalizing line endings and ensuring
// the canonical trailing newline used by skill.mod formatters.
func HashMod(data []byte) string {
	normalized := bytes.ReplaceAll(data, []byte("\r\n"), []byte("\n"))
	normalized = bytes.ReplaceAll(normalized, []byte("\r"), []byte("\n"))
	normalized = bytes.TrimRight(normalized, "\n")
	normalized = append(normalized, '\n')
	digest := sha256.Sum256(normalized)
	return "h1:" + base64.StdEncoding.EncodeToString(digest[:])
}

// HashArchive validates an archive's root and entries, then hashes normalized
// file names, executable bits, and contents. The result is independent of ZIP
// compression settings and timestamps.
func HashArchive(modulePath, version string, archive []byte, limits Limits) (string, error) {
	records, err := inspectArchive(modulePath, version, archive, limits, nil)
	if err != nil {
		return "", err
	}
	return hashRecords(records), nil
}

func HashDirectory(root string) (string, error) {
	var records []hashRecord
	err := filepath.WalkDir(root, func(filePath string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.IsDir() {
			return nil
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("cache contains non-regular path %q", filePath)
		}
		name, err := filepath.Rel(root, filePath)
		if err != nil {
			return err
		}
		name = filepath.ToSlash(name)
		file, err := os.Open(filePath)
		if err != nil {
			return err
		}
		digest := sha256.New()
		_, copyErr := io.Copy(digest, file)
		closeErr := file.Close()
		if copyErr != nil {
			return copyErr
		}
		if closeErr != nil {
			return closeErr
		}
		var sum [sha256.Size]byte
		copy(sum[:], digest.Sum(nil))
		records = append(records, hashRecord{name: name, executable: info.Mode()&0o111 != 0, digest: sum, size: info.Size()})
		return nil
	})
	if err != nil {
		return "", err
	}
	return hashRecords(records), nil
}

func hashRecords(records []hashRecord) string {
	sort.Slice(records, func(i, j int) bool { return records[i].name < records[j].name })
	hash := sha256.New()
	for _, record := range records {
		_, _ = io.WriteString(hash, record.name)
		_, _ = hash.Write([]byte{0})
		if record.executable {
			_, _ = io.WriteString(hash, "x")
		} else {
			_, _ = io.WriteString(hash, "-")
		}
		_, _ = hash.Write([]byte{0})
		_, _ = io.WriteString(hash, hex.EncodeToString(record.digest[:]))
		_, _ = hash.Write([]byte{'\n'})
	}
	return "h1:" + base64.StdEncoding.EncodeToString(hash.Sum(nil))
}

func inspectArchive(modulePath, version string, archive []byte, limits Limits, consume func(string, fs.FileMode, []byte) error) ([]hashRecord, error) {
	limits = limits.withDefaults()
	if int64(len(archive)) > limits.MaxCompressed {
		return nil, fmt.Errorf("module archive exceeds %d-byte compressed limit", limits.MaxCompressed)
	}
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		return nil, fmt.Errorf("open module archive: %w", err)
	}
	if len(reader.File) > limits.MaxFiles {
		return nil, fmt.Errorf("module archive contains %d entries (limit %d)", len(reader.File), limits.MaxFiles)
	}
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return nil, fmt.Errorf("escape module path: %w", err)
	}
	escapedVersion, err := module.EscapeVersion(version)
	if err != nil {
		return nil, fmt.Errorf("escape module version: %w", err)
	}
	prefix := escapedPath + "@" + escapedVersion + "/"
	records := make([]hashRecord, 0, len(reader.File))
	type pathNode struct {
		name string
		dir  bool
	}
	nodes := make(map[string]pathNode, len(reader.File))
	recordNode := func(name string, directory bool) error {
		folded := foldPath(name)
		if previous, exists := nodes[folded]; exists {
			if previous.name != name {
				return fmt.Errorf("archive paths %q and %q collide on case-insensitive filesystems", previous.name, name)
			}
			if previous.dir != directory {
				return fmt.Errorf("archive path %q is both a file and a directory", name)
			}
			if !directory {
				return fmt.Errorf("archive contains duplicate path %q", name)
			}
			return nil
		}
		nodes[folded] = pathNode{name: name, dir: directory}
		return nil
	}
	recordParents := func(name string) error {
		for parent := path.Dir(name); parent != "."; parent = path.Dir(parent) {
			if err := recordNode(parent, true); err != nil {
				return err
			}
		}
		return nil
	}
	var extracted int64
	for _, entry := range reader.File {
		if !strings.HasPrefix(entry.Name, prefix) {
			return nil, fmt.Errorf("archive path %q is outside expected root %q", entry.Name, prefix)
		}
		name := strings.TrimPrefix(entry.Name, prefix)
		if strings.HasSuffix(name, "/") && entry.FileInfo().IsDir() {
			directoryName, err := cleanRelativePath(strings.TrimSuffix(name, "/"))
			if err != nil {
				return nil, err
			}
			if err := recordParents(directoryName); err != nil {
				return nil, err
			}
			if err := recordNode(directoryName, true); err != nil {
				return nil, err
			}
			continue
		}
		clean, err := cleanRelativePath(name)
		if err != nil {
			return nil, err
		}
		if err := recordParents(clean); err != nil {
			return nil, err
		}
		mode := entry.Mode()
		if !mode.IsRegular() {
			return nil, fmt.Errorf("archive path %q is not a regular file", clean)
		}
		if err := recordNode(clean, false); err != nil {
			return nil, err
		}
		if entry.UncompressedSize64 > uint64(limits.MaxExtracted) {
			return nil, fmt.Errorf("archive path %q exceeds extraction limit", clean)
		}
		file, err := entry.Open()
		if err != nil {
			return nil, fmt.Errorf("open archive path %q: %w", clean, err)
		}
		data, readErr := io.ReadAll(io.LimitReader(file, limits.MaxExtracted-extracted+1))
		closeErr := file.Close()
		if readErr != nil {
			return nil, fmt.Errorf("read archive path %q: %w", clean, readErr)
		}
		if closeErr != nil {
			return nil, fmt.Errorf("close archive path %q: %w", clean, closeErr)
		}
		extracted += int64(len(data))
		if extracted > limits.MaxExtracted {
			return nil, fmt.Errorf("module archive exceeds %d-byte extraction limit", limits.MaxExtracted)
		}
		digest := sha256.Sum256(data)
		normalizedMode := fs.FileMode(0o644)
		if mode&0o111 != 0 {
			normalizedMode = 0o755
		}
		records = append(records, hashRecord{name: clean, executable: normalizedMode&0o111 != 0, digest: digest, size: int64(len(data))})
		if consume != nil {
			if err := consume(clean, normalizedMode, data); err != nil {
				return nil, err
			}
		}
	}
	return records, nil
}

// foldPath returns a canonical representative of each Unicode simple-fold
// equivalence class. In particular, strings.EqualFold(a, b) if and only if
// foldPath(a) == foldPath(b). strings.ToLower does not have this property for
// cases such as Greek sigma and final sigma.
//
// This follows the collision key used by golang.org/x/mod/zip.
func foldPath(name string) string {
	// Most archive paths are lowercase ASCII. Avoid allocating for that common
	// case while preserving the same representative chosen by the slow path.
	for i := 0; i < len(name); i++ {
		character := name[i]
		if character >= utf8.RuneSelf || 'A' <= character && character <= 'Z' {
			goto slow
		}
	}
	return name

slow:
	var folded strings.Builder
	for _, character := range name {
		// unicode.SimpleFold cycles through equivalent runes. Advancing until
		// the cycle wraps selects its minimum rune deterministically.
		for {
			previous := character
			character = unicode.SimpleFold(previous)
			if character <= previous {
				break
			}
		}
		// Match the lowercase-ASCII fast path representative.
		if 'A' <= character && character <= 'Z' {
			character += 'a' - 'A'
		}
		folded.WriteRune(character)
	}
	return folded.String()
}

func cleanRelativePath(name string) (string, error) {
	if name == "" || strings.ContainsRune(name, '\x00') || strings.Contains(name, "\\") {
		return "", fmt.Errorf("invalid archive path %q", name)
	}
	clean := path.Clean(name)
	if clean != name || clean == "." || strings.HasPrefix(clean, "../") || strings.HasPrefix(clean, "/") {
		return "", fmt.Errorf("unsafe archive path %q", name)
	}
	if err := module.CheckFilePath(clean); err != nil {
		return "", fmt.Errorf("invalid archive path %q: %w", name, err)
	}
	return clean, nil
}
