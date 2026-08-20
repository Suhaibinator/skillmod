//go:build !aix && !darwin && !dragonfly && !freebsd && !illumos && !linux && !netbsd && !openbsd && !solaris && !windows && !zos

package modcache

import (
	"errors"
	"os"
)

func lockCacheFile(_ *os.File, _ bool) error {
	return errors.New("cache locking is not supported on this platform")
}

func unlockCacheFile(_ *os.File) error { return nil }
