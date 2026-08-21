package main

import (
	"context"
	"fmt"
	"os/exec"
	"runtime"
)

// openBrowser starts the platform browser without tying its lifetime to the
// skillmod process. Failure is non-fatal to the UI server; callers print the
// URL so the user can still open it manually.
func openBrowser(ctx context.Context, rawURL string) error {
	name, args, err := browserCommand(runtime.GOOS, rawURL)
	if err != nil {
		return err
	}
	command := exec.CommandContext(ctx, name, args...)
	if err := command.Start(); err != nil {
		return fmt.Errorf("open browser: %w", err)
	}
	if err := command.Process.Release(); err != nil {
		return fmt.Errorf("release browser launcher: %w", err)
	}
	return nil
}

func browserCommand(goos, rawURL string) (string, []string, error) {
	switch goos {
	case "darwin":
		return "open", []string{rawURL}, nil
	case "windows":
		return "rundll32", []string{"url.dll,FileProtocolHandler", rawURL}, nil
	case "linux", "freebsd", "netbsd", "openbsd", "dragonfly", "solaris", "illumos":
		return "xdg-open", []string{rawURL}, nil
	default:
		return "", nil, fmt.Errorf("opening a browser is unsupported on %s", goos)
	}
}
