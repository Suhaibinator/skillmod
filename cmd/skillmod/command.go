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
	"golang.org/x/mod/module"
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
	fmt.Fprint(c.stdout, `skillmod manages versioned Agent Skill dependencies.

Usage:
  skillmod <command> [arguments]

Core commands:
  init       initialize a skill.mod file
  get        add, update, or remove a selected skill
  sync       resolve, cache, and link the effective skill set
  download   resolve and cache without changing agent links
  update     update selected modules within their major version
  pin        pin a module to an exact version
  exclude    exclude one module version
  replace    redirect a module to a local directory or another source
  disable    disable a skill in a local overlay
  list       list modules or effective skills
  diff       compare immutable module versions without executing skill content
  graph      print the resolved dependency graph
  why        explain why a skill is selected
  verify     verify sums, cache content, and managed links
  tidy       remove unused requirements and sums
  cache gc   find or explicitly delete unreferenced cached versions
  publish    publish to an optional registry
  search     search a configured registry
  auth       save or remove registry credentials
  env        print skillmod paths and configuration

Run "skillmod <command> -h" for command-specific help.
`)
}

func (c *command) env(args []string) error {
	fs := flag.NewFlagSet("env", flag.ContinueOnError)
	fs.SetOutput(c.stderr)
	jsonOutput := fs.Bool("json", false, "print JSON")
	if err := parseFlags(fs, args); err != nil {
		return err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	values := map[string]string{
		"SKILLMODCACHE":     paths.Cache,
		"SKILLMODCONFIG":    paths.Config,
		"SKILLMODSTATE":     paths.State,
		"SKILLMOD_REGISTRY": os.Getenv("SKILLMOD_REGISTRY"),
		"SKILLPROXY":        os.Getenv("SKILLPROXY"),
	}
	if *jsonOutput {
		encoder := json.NewEncoder(c.stdout)
		encoder.SetIndent("", "  ")
		return encoder.Encode(struct {
			Cache    string `json:"SKILLMODCACHE"`
			Config   string `json:"SKILLMODCONFIG"`
			State    string `json:"SKILLMODSTATE"`
			Registry string `json:"SKILLMOD_REGISTRY"`
			Proxy    string `json:"SKILLPROXY"`
		}{values["SKILLMODCACHE"], values["SKILLMODCONFIG"], values["SKILLMODSTATE"], values["SKILLMOD_REGISTRY"], values["SKILLPROXY"]})
	}
	for _, key := range []string{"SKILLMODCACHE", "SKILLMODCONFIG", "SKILLMODSTATE", "SKILLMOD_REGISTRY", "SKILLPROXY"} {
		fmt.Fprintf(c.stdout, "%s=%q\n", key, values[key])
	}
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
	if err := module.CheckPath(modulePath); err != nil {
		return fmt.Errorf("invalid module path %q: %w", modulePath, err)
	}
	data := []byte(fmt.Sprintf("module %s\nskillmod 1\n", modulePath))
	if err := writeNewFile(path, data); err != nil {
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
	remote := strings.TrimSpace(string(out))
	remote = strings.TrimSuffix(remote, ".git")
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
		f.Close()
		return err
	}
	return f.Close()
}

func (c *command) runModuleCommand(ctx context.Context, name string, args []string) error {
	switch name {
	case "get":
		return c.get(ctx, args)
	case "update":
		return c.update(ctx, args)
	case "sync":
		return c.sync(ctx, args)
	case "download":
		return c.download(ctx, args)
	case "list":
		return c.list(ctx, args)
	case "diff":
		return c.diff(ctx, args)
	case "graph":
		return c.graph(ctx, args)
	case "why":
		return c.why(ctx, args)
	case "verify":
		return c.verify(ctx, args)
	case "pin":
		return c.pin(args)
	case "unpin":
		return c.pin(append([]string{"--remove"}, args...))
	case "exclude":
		return c.exclude(args)
	case "replace":
		return c.replace(args)
	case "disable":
		return c.disable(args)
	case "tidy":
		return c.tidy(ctx, args)
	case "cache":
		return c.cache(args)
	case "publish":
		return c.publish(ctx, args)
	case "search":
		return c.search(ctx, args)
	case "auth":
		return c.auth(args)
	default:
		return fmt.Errorf("unknown command %q; run skillmod help", name)
	}
}
