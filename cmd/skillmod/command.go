package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/repopath"
)

func (c *command) run(ctx context.Context, args []string) error {
	if len(args) == 0 {
		c.help()
		return nil
	}
	switch args[0] {
	case "help", "-h", "--help":
		c.help()
		return nil
	case "version", "--version":
		fmt.Fprintln(c.stdout, versionLine())
		return nil
	case "env":
		return c.env(args[1:])
	case "init":
		return c.init(ctx, args[1:])
	default:
		return c.runModuleCommand(ctx, args[0], args[1:])
	}
}

func (c *command) help() {
	fmt.Fprint(c.stdout, `skillmod maps versioned Git repository skills into agent workspaces.

Usage:
  skillmod <command> [arguments]

Commands:
  init       initialize skill.mod
  get        add or update an immutable Git repository
  map        map a repository directory to a local skill alias
  sync       download, verify, and reconcile skill links
  download   download and verify without changing links
  update     update repositories to newer semantic tags
  replace    use a local repository checkout
  list       list effective repositories or mappings
  diff       compare two immutable repository versions
  verify     verify sums, cached trees, mapped skills, and links
  tidy       remove unused repositories and stale sums
  cache gc   report or delete unreferenced cached snapshots
  env        print cache, configuration, and state paths
  ui         open the embedded local skill manager
`)
}

func (c *command) env(args []string) error {
	fs := flag.NewFlagSet("env", flag.ContinueOnError)
	fs.SetOutput(c.stderr)
	jsonOutput := fs.Bool("json", false, "print JSON")
	if err := parseFlags(fs, args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return errors.New("usage: skillmod env [--json]")
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	values := struct {
		Cache  string `json:"SKILLMODCACHE"`
		Config string `json:"SKILLMODCONFIG"`
		State  string `json:"SKILLMODSTATE"`
	}{paths.Cache, paths.Config, paths.State}
	if *jsonOutput {
		encoder := json.NewEncoder(c.stdout)
		encoder.SetIndent("", "  ")
		return encoder.Encode(values)
	}
	fmt.Fprintf(c.stdout, "SKILLMODCACHE=%q\nSKILLMODCONFIG=%q\nSKILLMODSTATE=%q\n", values.Cache, values.Config, values.State)
	return nil
}

func (c *command) init(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("init", flag.ContinueOnError)
	fs.SetOutput(c.stderr)
	if err := parseFlags(fs, args); err != nil {
		return err
	}
	if fs.NArg() > 1 {
		return errors.New("usage: skillmod init [module-path]")
	}
	cwd, err := os.Getwd()
	if err != nil {
		return err
	}
	path := filepath.Join(cwd, "skill.mod")
	if _, err := os.Stat(path); err == nil {
		return fmt.Errorf("%s already exists", path)
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	modulePath := ""
	if fs.NArg() == 1 {
		modulePath = fs.Arg(0)
	} else {
		modulePath = inferModulePath(ctx, cwd)
	}
	if modulePath == "" {
		return errors.New("module path is required when it cannot be inferred from the Git remote")
	}
	if err := repopath.Check(modulePath); err != nil {
		return fmt.Errorf("invalid module path %q: %w", modulePath, err)
	}
	if err := writeNewFile(path, []byte(fmt.Sprintf("module %s\nskillmod 1\n", modulePath))); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "created %s\n", path)
	return nil
}

func inferModulePath(ctx context.Context, dir string) string {
	cmd := exec.CommandContext(ctx, "git", "remote", "get-url", "origin")
	cmd.Dir = dir
	out, err := cmd.Output()
	if err != nil {
		return ""
	}
	remote := strings.TrimSuffix(strings.TrimSpace(string(out)), ".git")
	if strings.HasPrefix(remote, "git@") {
		parts := strings.SplitN(strings.TrimPrefix(remote, "git@"), ":", 2)
		if len(parts) == 2 {
			return parts[0] + "/" + parts[1]
		}
	}
	for _, prefix := range []string{"https://", "http://", "ssh://git@"} {
		if strings.HasPrefix(remote, prefix) {
			return strings.TrimPrefix(remote, prefix)
		}
	}
	return ""
}

func writeNewFile(path string, data []byte) error {
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o644)
	if err != nil {
		return err
	}
	if _, err := f.Write(data); err != nil {
		_ = f.Close()
		return err
	}
	return f.Close()
}

func (c *command) runModuleCommand(ctx context.Context, name string, args []string) error {
	switch name {
	case "get":
		return c.get(ctx, args)
	case "map":
		return c.mapSkill(ctx, args)
	case "sync":
		return c.sync(ctx, args)
	case "download":
		return c.download(ctx, args)
	case "update":
		return c.update(ctx, args)
	case "replace":
		return c.replace(ctx, args)
	case "list":
		return c.list(ctx, args)
	case "diff":
		return c.diff(ctx, args)
	case "verify":
		return c.verify(ctx, args)
	case "tidy":
		return c.tidy(ctx, args)
	case "cache":
		return c.cache(args)
	case "ui":
		return c.ui(ctx, args)
	default:
		return fmt.Errorf("unknown command %q; run skillmod help", name)
	}
}

func findModuleRoot(start string) (string, error) {
	if start == "" {
		var err error
		start, err = os.Getwd()
		if err != nil {
			return "", err
		}
	}
	dir, err := filepath.Abs(start)
	if err != nil {
		return "", err
	}
	for {
		if info, err := os.Stat(filepath.Join(dir, "skill.mod")); err == nil && !info.IsDir() {
			return dir, nil
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return "", errors.New("skill.mod not found; run skillmod init")
		}
		dir = parent
	}
}
