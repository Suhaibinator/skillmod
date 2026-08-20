package main

import (
	"flag"
	"strings"
)

// parseFlags is like flag.FlagSet.Parse, but permits flags to appear after
// positional arguments. The standard flag package intentionally stops at the
// first positional argument; Go command-line tools conventionally accept the
// more convenient interspersed form.
func parseFlags(fs *flag.FlagSet, args []string) error {
	flags, positionals := splitFlagArgs(fs, args)
	return fs.Parse(append(flags, positionals...))
}

func splitFlagArgs(fs *flag.FlagSet, args []string) (flags, positionals []string) {
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" {
			positionals = append(positionals, args[i+1:]...)
			break
		}
		name, hasValue, isFlag := flagName(arg)
		if !isFlag {
			positionals = append(positionals, arg)
			continue
		}

		flags = append(flags, arg)
		defined := fs.Lookup(name)
		if defined == nil || hasValue || isBoolFlag(defined.Value) {
			continue
		}
		if i+1 < len(args) {
			i++
			flags = append(flags, args[i])
		}
	}
	if len(positionals) > 0 {
		// Preserve an explicit end-of-flags boundary. This keeps positional
		// values beginning with '-' positional after flags are reordered.
		for _, arg := range positionals {
			if strings.HasPrefix(arg, "-") && arg != "-" {
				flags = append(flags, "--")
				break
			}
		}
	}
	return flags, positionals
}

func flagName(arg string) (name string, hasValue, ok bool) {
	if len(arg) < 2 || arg == "-" || arg[0] != '-' {
		return "", false, false
	}
	trimmed := strings.TrimPrefix(arg, "-")
	trimmed = strings.TrimPrefix(trimmed, "-")
	if trimmed == "" {
		return "", false, false
	}
	if equal := strings.IndexByte(trimmed, '='); equal >= 0 {
		return trimmed[:equal], true, true
	}
	return trimmed, false, true
}

func isBoolFlag(value flag.Value) bool {
	type boolFlag interface {
		IsBoolFlag() bool
	}
	boolean, ok := value.(boolFlag)
	return ok && boolean.IsBoolFlag()
}
