//go:build aix || illumos || zos

package modcache

import (
	"errors"
	"os"

	"golang.org/x/sys/unix"
)

func lockCacheFile(file *os.File, exclusive bool) error {
	lockType := int16(unix.F_RDLCK)
	if exclusive {
		lockType = int16(unix.F_WRLCK)
	}
	lock := unix.Flock_t{Type: lockType, Whence: 0, Start: 0, Len: 1}
	for {
		err := unix.FcntlFlock(file.Fd(), unix.F_SETLKW, &lock)
		if !errors.Is(err, unix.EINTR) {
			return err
		}
	}
}

func unlockCacheFile(file *os.File) error {
	lock := unix.Flock_t{Type: int16(unix.F_UNLCK), Whence: 0, Start: 0, Len: 1}
	return unix.FcntlFlock(file.Fd(), unix.F_SETLK, &lock)
}
