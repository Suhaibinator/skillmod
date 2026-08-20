// Package repopath validates and escapes logical repository identities.
package repopath

import (
	"fmt"
	"strings"

	"golang.org/x/mod/module"
)

// Check reports whether identity is a portable, slash-separated repository
// identity. It deliberately does not apply Go module path-major rules: names
// such as github.com/acme/v1 are ordinary repository paths.
func Check(identity string) error {
	if err := module.CheckImportPath(identity); err != nil {
		return err
	}
	for _, element := range strings.Split(identity, "/") {
		if strings.HasPrefix(element, ".") {
			return fmt.Errorf("repository path element %q begins with a dot", element)
		}
	}
	return nil
}

// Escape returns a filesystem-safe, case-preserving representation compatible
// with Go's !-escape convention, without imposing Go module path-major rules.
func Escape(identity string) (string, error) {
	if err := Check(identity); err != nil {
		return "", err
	}
	var escaped strings.Builder
	escaped.Grow(len(identity))
	for i := 0; i < len(identity); i++ {
		character := identity[i]
		if 'A' <= character && character <= 'Z' {
			escaped.WriteByte('!')
			escaped.WriteByte(character + ('a' - 'A'))
		} else {
			escaped.WriteByte(character)
		}
	}
	return escaped.String(), nil
}
