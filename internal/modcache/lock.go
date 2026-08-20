package modcache

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"
)

// Lease coordinates cache consumers with destructive maintenance. Shared
// leases may coexist; an exclusive lease waits for every shared lease to end.
// The operating-system lock makes this contract apply across processes, while
// the in-process lock also makes it reliable for embedded callers and tests.
type Lease struct {
	file      *os.File
	local     *sync.RWMutex
	exclusive bool
	once      sync.Once
	err       error
}

var cacheLeaseLocks sync.Map

// AcquireLease obtains a lease for cacheRoot. Ordinary cache users should use
// a shared lease (exclusive=false) for the entire interval in which paths from
// the cache remain live. Destructive maintenance uses an exclusive lease.
func AcquireLease(cacheRoot string, exclusive bool) (*Lease, error) {
	root, err := canonicalLockRoot(cacheRoot)
	if err != nil {
		return nil, err
	}
	lockPath := root + ".lock"
	if err := os.MkdirAll(filepath.Dir(lockPath), 0o755); err != nil {
		return nil, fmt.Errorf("create cache lock directory: %w", err)
	}
	localValue, _ := cacheLeaseLocks.LoadOrStore(lockPath, &sync.RWMutex{})
	local := localValue.(*sync.RWMutex)
	if exclusive {
		local.Lock()
	} else {
		local.RLock()
	}
	unlockLocal := func() {
		if exclusive {
			local.Unlock()
		} else {
			local.RUnlock()
		}
	}

	file, err := os.OpenFile(lockPath, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		unlockLocal()
		return nil, fmt.Errorf("open cache lock: %w", err)
	}
	if err := lockCacheFile(file, exclusive); err != nil {
		_ = file.Close()
		unlockLocal()
		return nil, fmt.Errorf("acquire cache lock: %w", err)
	}
	return &Lease{file: file, local: local, exclusive: exclusive}, nil
}

// Close releases the lease. It is safe to call more than once.
func (lease *Lease) Close() error {
	if lease == nil {
		return nil
	}
	lease.once.Do(func() {
		unlockErr := unlockCacheFile(lease.file)
		closeErr := lease.file.Close()
		lease.err = errors.Join(unlockErr, closeErr)
		if lease.exclusive {
			lease.local.Unlock()
		} else {
			lease.local.RUnlock()
		}
	})
	return lease.err
}

func canonicalLockRoot(cacheRoot string) (string, error) {
	if cacheRoot == "" {
		return "", errors.New("cache root is required")
	}
	absolute, err := filepath.Abs(cacheRoot)
	if err != nil {
		return "", fmt.Errorf("resolve cache root: %w", err)
	}
	current := filepath.Clean(absolute)
	var suffix []string
	for {
		resolved, resolveErr := filepath.EvalSymlinks(current)
		if resolveErr == nil {
			for index := len(suffix) - 1; index >= 0; index-- {
				resolved = filepath.Join(resolved, suffix[index])
			}
			return filepath.Clean(resolved), nil
		}
		if !errors.Is(resolveErr, os.ErrNotExist) {
			return "", fmt.Errorf("resolve cache root: %w", resolveErr)
		}
		parent := filepath.Dir(current)
		if parent == current {
			return filepath.Clean(absolute), nil
		}
		suffix = append(suffix, filepath.Base(current))
		current = parent
	}
}
