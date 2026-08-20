package main

import (
	"bytes"
	"context"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

func TestVersion(t *testing.T) {
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"version"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 || !strings.HasPrefix(stdout.String(), "skillmod ") {
		t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
}

func TestInit(t *testing.T) {
	dir := t.TempDir()
	old, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chdir(dir); err != nil {
		t.Fatal(err)
	}
	defer os.Chdir(old)
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"init", "example.com/acme/project"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("code=%d stderr=%q", code, stderr.String())
	}
	data, err := os.ReadFile(filepath.Join(dir, "skill.mod"))
	if err != nil {
		t.Fatal(err)
	}
	if string(data) != "module example.com/acme/project\nskillmod 1\n" {
		t.Fatalf("unexpected skill.mod: %q", data)
	}
}

func TestInitRejectsInvalidModulePathBeforeWriting(t *testing.T) {
	for _, modulePath := range []string{
		"example.com/acme/../project",
		"example.com/acme/project\nrequire attacker.example/skills v1.0.0",
	} {
		t.Run(strings.ReplaceAll(modulePath, "\n", " newline "), func(t *testing.T) {
			dir := t.TempDir()
			withWorkingDirectory(t, dir, func() {
				var stdout, stderr bytes.Buffer
				code := run(context.Background(), []string{"init", modulePath}, strings.NewReader(""), &stdout, &stderr)
				if code == 0 || !strings.Contains(stderr.String(), "invalid module path") {
					t.Fatalf("invalid path accepted: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
				}
			})
			if _, err := os.Stat(filepath.Join(dir, "skill.mod")); !os.IsNotExist(err) {
				t.Fatalf("invalid init created skill.mod: %v", err)
			}
		})
	}
}

func TestInitRejectsInvalidInferredModulePathBeforeWriting(t *testing.T) {
	dir := t.TempDir()
	for _, args := range [][]string{
		{"init", "-q"},
		{"remote", "add", "origin", "https://example.com/acme/bad path.git"},
	} {
		command := exec.Command("git", args...)
		command.Dir = dir
		if output, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v failed: %v: %s", args, err, output)
		}
	}

	withWorkingDirectory(t, dir, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"init"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "invalid module path") {
			t.Fatalf("invalid inferred path accepted: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
	})
	if _, err := os.Stat(filepath.Join(dir, "skill.mod")); !os.IsNotExist(err) {
		t.Fatalf("invalid inferred init created skill.mod: %v", err)
	}
}

func TestParseFlagsInterspersed(t *testing.T) {
	flags := flag.NewFlagSet("test", flag.ContinueOnError)
	var stderr bytes.Buffer
	flags.SetOutput(&stderr)
	endpoint := flags.String("endpoint", "", "endpoint")
	dryRun := flags.Bool("dry-run", false, "dry run")
	if err := parseFlags(flags, []string{"first", "--endpoint", "https://example.test", "second", "--dry-run", "--", "-literal"}); err != nil {
		t.Fatal(err)
	}
	if *endpoint != "https://example.test" || !*dryRun {
		t.Fatalf("endpoint=%q dry-run=%v", *endpoint, *dryRun)
	}
	want := []string{"first", "second", "-literal"}
	if got := flags.Args(); strings.Join(got, "\x00") != strings.Join(want, "\x00") {
		t.Fatalf("args=%q want=%q", got, want)
	}
}

func TestSubcommandHelpAfterPositional(t *testing.T) {
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"pin", "example.com/acme/tool@v1.0.0", "-h"}, strings.NewReader(""), &stdout, &stderr)
	if code != 0 {
		t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
	if !strings.Contains(stderr.String(), "Usage of pin:") {
		t.Fatalf("help was not printed: %q", stderr.String())
	}
}

func TestReplaceScopesAndRemoval(t *testing.T) {
	dir := t.TempDir()
	repo := filepath.Join(dir, "repo")
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	mustWriteTestFile(t, filepath.Join(repo, "skill.mod"), "module example.com/acme/app\nskillmod 1\n")
	t.Setenv("SKILLMODCACHE", filepath.Join(dir, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(dir, "config"))
	t.Setenv("SKILLMODSTATE", filepath.Join(dir, "state"))

	withWorkingDirectory(t, repo, func() {
		assertCommandOK(t, []string{
			"replace", "example.com/acme/tool@v1.0.0", "=>", "example.com/acme/tool-fork@v1.1.0",
			"--git", "https://git.example/acme/tool-fork.git", "--subdir", "skills",
		})
		manifest, err := modfile.Read(filepath.Join(repo, "skill.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if len(manifest.Replaces) != 1 {
			t.Fatalf("repo replacements=%#v", manifest.Replaces)
		}
		replacement := manifest.Replaces[0]
		if replacement.OldVersion != "v1.0.0" || replacement.NewPath != "example.com/acme/tool-fork" || replacement.NewVersion != "v1.1.0" {
			t.Fatalf("unexpected repo replacement: %#v", replacement)
		}
		if replacement.Source == nil || replacement.Source.Kind != modfile.SourceGit || replacement.Source.Subdir != "skills" {
			t.Fatalf("unexpected repo source: %#v", replacement.Source)
		}

		// --local follows all positional arguments, matching the documented
		// Go-style command form.
		assertCommandOK(t, []string{"replace", "example.com/acme/tool", "local", "../tool-dev", "--local"})
		local, err := modfile.ReadOverlay(filepath.Join(repo, "skill.local.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if len(local.Replaces) != 1 || local.Replaces[0].LocalPath != "../tool-dev" {
			t.Fatalf("local replacements=%#v", local.Replaces)
		}

		assertCommandOK(t, []string{
			"replace", "example.com/acme/tool", "=>", "registry.example/acme/tool", "v1.2.0",
			"--registry", "https://registry.example", "--user",
		})
		user, err := modfile.ReadOverlay(filepath.Join(dir, "config", "skill.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if len(user.Replaces) != 1 || user.Replaces[0].Source == nil || user.Replaces[0].Source.Kind != modfile.SourceRegistry || user.Replaces[0].NewVersion != "v1.2.0" {
			t.Fatalf("user replacements=%#v", user.Replaces)
		}

		assertCommandOK(t, []string{"replace", "example.com/acme/tool@v1.0.0", "--remove"})
		manifest, err = modfile.Read(filepath.Join(repo, "skill.mod"))
		if err != nil {
			t.Fatal(err)
		}
		if len(manifest.Replaces) != 0 {
			t.Fatalf("replacement was not removed: %#v", manifest.Replaces)
		}
	})
}

func TestPublishDryRunAllowsTrailingFlags(t *testing.T) {
	dir := t.TempDir()
	mustWriteTestFile(t, filepath.Join(dir, "skill.mod"), "module example.com/acme/publisher\nskillmod 1\n")
	withWorkingDirectory(t, dir, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"publish", "v1.0.0", "--dry-run"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if !strings.Contains(stdout.String(), "valid") {
			t.Fatalf("stdout=%q", stdout.String())
		}
	})
}

func assertCommandOK(t *testing.T, args []string) {
	t.Helper()
	var stdout, stderr bytes.Buffer
	if code := run(context.Background(), args, strings.NewReader(""), &stdout, &stderr); code != 0 {
		t.Fatalf("skillmod %s: code=%d stdout=%q stderr=%q", strings.Join(args, " "), code, stdout.String(), stderr.String())
	}
}
