package source

import (
	"archive/zip"
	"bytes"
	"fmt"
	"io"
	"io/fs"
	"path"
	"sort"
	"strings"
	"time"

	"github.com/suhaibinator/skillmod/internal/repopath"
	"golang.org/x/mod/module"
)

// File is a regular file in a repository tree. Names always use slash
// separators and are relative to the repository root.
type File struct {
	Name string
	Mode fs.FileMode
	Data []byte
}

// BuildZip creates a byte-for-byte deterministic repository snapshot using a
// Go-module-compatible archive prefix. Timestamps, owner metadata,
// compression, and ordering are fixed.
func BuildZip(modulePath, version string, files []File) ([]byte, error) {
	escapedPath, err := repopath.Escape(modulePath)
	if err != nil {
		return nil, fmt.Errorf("escape repository identity: %w", err)
	}
	escapedVersion, err := module.EscapeVersion(version)
	if err != nil {
		return nil, fmt.Errorf("escape repository version: %w", err)
	}
	prefix := escapedPath + "@" + escapedVersion + "/"

	ordered := append([]File(nil), files...)
	sort.Slice(ordered, func(i, j int) bool { return ordered[i].Name < ordered[j].Name })
	seen := make(map[string]struct{}, len(ordered))
	var buffer bytes.Buffer
	writer := zip.NewWriter(&buffer)
	for _, file := range ordered {
		name, err := cleanArchiveName(file.Name)
		if err != nil {
			_ = writer.Close()
			return nil, err
		}
		if _, ok := seen[name]; ok {
			_ = writer.Close()
			return nil, fmt.Errorf("duplicate archive path %q", name)
		}
		seen[name] = struct{}{}
		header := &zip.FileHeader{Name: prefix + name, Method: zip.Deflate}
		header.Modified = time.Unix(0, 0).UTC()
		mode := fs.FileMode(0o644)
		if file.Mode&0o111 != 0 {
			mode = 0o755
		}
		header.SetMode(mode)
		entry, err := writer.CreateHeader(header)
		if err != nil {
			_ = writer.Close()
			return nil, fmt.Errorf("create archive entry %q: %w", name, err)
		}
		if _, err := io.Copy(entry, bytes.NewReader(file.Data)); err != nil {
			_ = writer.Close()
			return nil, fmt.Errorf("write archive entry %q: %w", name, err)
		}
	}
	if err := writer.Close(); err != nil {
		return nil, fmt.Errorf("close archive: %w", err)
	}
	return buffer.Bytes(), nil
}

func cleanArchiveName(name string) (string, error) {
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
