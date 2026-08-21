//go:build !windows

package main

import (
	"os"
	"syscall"
)

var uiShutdownSignals = []os.Signal{os.Interrupt, syscall.SIGTERM}
