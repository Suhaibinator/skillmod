//go:build windows

package main

import "os"

var uiShutdownSignals = []os.Signal{os.Interrupt}
