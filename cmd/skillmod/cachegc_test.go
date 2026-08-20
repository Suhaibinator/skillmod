package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestResolutionOnlyProjectRegistrationProtectsDownloadedSnapshots(t *testing.T) {
	requireCommandTestGit(t)
	root := t.TempDir()
	sourceRepo := newTaggedCommandTestRepository(t, root)

	for _, test := range []struct {
		name    string
		command []string
	}{
		{name: "download", command: []string{"download"}},
		{name: "list", command: []string{"list", "--repos"}},
	} {
		t.Run(test.name, func(t *testing.T) {
			caseRoot := filepath.Join(root, test.name)
			consumer := filepath.Join(caseRoot, "consumer")
			elsewhere := filepath.Join(caseRoot, "elsewhere")
			for _, directory := range []string{consumer, elsewhere} {
				if err := os.MkdirAll(directory, 0o755); err != nil {
					t.Fatal(err)
				}
			}
			configureCommandTestPaths(t, caseRoot)

			withCommandWorkingDirectory(t, consumer, func() {
				assertCommandSuccess(t, "init", "example.com/acme/app")
				assertCommandSuccess(t, "get", "example.com/acme/standalone@v1.0.0", "--git", sourceRepo)
				assertCommandSuccess(t, test.command...)
			})

			candidates, problems := discoverCacheCandidates(filepath.Join(caseRoot, "cache", "mod"))
			if len(problems) != 0 || len(candidates) != 1 {
				t.Fatalf("cache before GC: candidates=%#v problems=%v", candidates, problems)
			}
			registrations, err := os.ReadDir(filepath.Join(caseRoot, "state", "projects"))
			if err != nil {
				t.Fatal(err)
			}
			foundRegistration := false
			for _, registration := range registrations {
				if strings.HasSuffix(registration.Name(), ".reach.json") {
					foundRegistration = true
					break
				}
			}
			if !foundRegistration {
				t.Fatal("resolution-only command did not register its project root")
			}

			withCommandWorkingDirectory(t, elsewhere, func() {
				output := assertCommandSuccess(t, "cache", "gc", "--delete")
				if !strings.Contains(output, "removed 0 unreferenced repository snapshots") {
					t.Fatalf("cache gc output = %q", output)
				}
			})
			candidates, problems = discoverCacheCandidates(filepath.Join(caseRoot, "cache", "mod"))
			if len(problems) != 0 || len(candidates) != 1 {
				t.Fatalf("registered snapshot was collected: candidates=%#v problems=%v", candidates, problems)
			}
		})
	}
}
