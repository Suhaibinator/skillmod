//go:build darwin || dragonfly || freebsd || linux || netbsd || openbsd || (solaris && !illumos)

package modcache

import (
	"errors"
	"os"

	"golang.org/x/sys/unix"
)

func lockCacheFile(file *os.File, exclusive bool) error {
	operation := unix.LOCK_SH
	if exclusive {
		operation = unix.LOCK_EX
	}
	for {
		err := unix.Flock(int(file.Fd()), operation)
		if !errors.Is(err, unix.EINTR) {
			return err
		}
	}
}

func unlockCacheFile(file *os.File) error {
	return unix.Flock(int(file.Fd()), unix.LOCK_UN)
}
