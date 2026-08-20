//go:build !windows

package linker

import (
	"os"
	"path/filepath"
)

func createDirectoryLink(root *os.Root, rootPath, linkPath, target string) error {
	relative, err := filepath.Rel(filepath.Dir(filepath.Join(rootPath, linkPath)), target)
	if err != nil {
		return err
	}
	return root.Symlink(relative, linkPath)
}

func removeDirectoryLink(root *os.Root, linkPath string) error { return root.Remove(linkPath) }
