package integration_test

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"testing"
)

var (
	repositoryRoot  string
	integrationRoot string
	skillmodBinary  string
	skillmoddBinary string
)

func TestMain(m *testing.M) {
	var err error
	repositoryRoot, err = filepath.Abs("..")
	if err != nil {
		fmt.Fprintln(os.Stderr, "resolve repository root:", err)
		os.Exit(1)
	}
	integrationRoot, err = os.MkdirTemp("", "skillmod-blackbox-")
	if err != nil {
		fmt.Fprintln(os.Stderr, "create integration directory:", err)
		os.Exit(1)
	}
	extension := ""
	if runtime.GOOS == "windows" {
		extension = ".exe"
	}
	skillmodBinary = filepath.Join(integrationRoot, "skillmod"+extension)
	skillmoddBinary = filepath.Join(integrationRoot, "skillmodd"+extension)
	for _, target := range []struct {
		path        string
		packagePath string
	}{
		{skillmodBinary, "./cmd/skillmod"},
		{skillmoddBinary, "./cmd/skillmodd"},
	} {
		command := exec.Command("go", "build", "-o", target.path, target.packagePath)
		command.Dir = repositoryRoot
		command.Env = mergedEnvironment(map[string]string{"GOFLAGS": "-buildvcs=false"})
		if output, buildErr := command.CombinedOutput(); buildErr != nil {
			fmt.Fprintf(os.Stderr, "build %s: %v\n%s", target.packagePath, buildErr, output)
			makeWritable(integrationRoot)
			_ = os.RemoveAll(integrationRoot)
			os.Exit(1)
		}
	}

	code := m.Run()
	makeWritable(integrationRoot)
	_ = os.RemoveAll(integrationRoot)
	os.Exit(code)
}

func TestServerlessDirectGitWorkflowAsProcesses(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	root := newIntegrationDirectory(t, "direct-git-")
	sourceRepository := filepath.Join(root, "source")
	applicationRepository := filepath.Join(root, "application")
	for _, directory := range []string{sourceRepository, applicationRepository} {
		if err := os.MkdirAll(directory, 0o755); err != nil {
			t.Fatal(err)
		}
	}

	writeFile(t, filepath.Join(sourceRepository, "skill.mod"), fmt.Sprintf(
		"module example.com/acme/skills\nskillmod 1\nsource git %q\n\nskill review ./skills/review\n",
		sourceRepository,
	))
	writeFile(t, filepath.Join(sourceRepository, "skills", "review", "SKILL.md"), "---\nname: review\ndescription: Review changes\n---\n")
	writeFile(t, filepath.Join(sourceRepository, "skills", "review", "scripts", "check.sh"), "#!/bin/sh\nexit 0\n")
	runGit(t, sourceRepository, "init", "-q")
	runGit(t, sourceRepository, "config", "user.email", "integration@example.com")
	runGit(t, sourceRepository, "config", "user.name", "Skillmod Integration")
	runGit(t, sourceRepository, "add", ".")
	runGit(t, sourceRepository, "commit", "-qm", "v1")
	runGit(t, sourceRepository, "tag", "v1.0.0")

	environment := map[string]string{
		"SKILLMODCACHE":  filepath.Join(root, "cache"),
		"SKILLMODCONFIG": filepath.Join(root, "config"),
		"SKILLMODSTATE":  filepath.Join(root, "state"),
		"SKILLPROXY":     "direct",
	}
	runSuccess(t, applicationRepository, environment, skillmodBinary, "init", "example.com/acme/application")
	runSuccess(t, applicationRepository, environment, skillmodBinary,
		"get", "example.com/acme/skills/review@v1.0.0", "--git", sourceRepository,
	)
	runSuccess(t, applicationRepository, environment, skillmodBinary, "sync", "--agent", "codex")

	projectedSkill := filepath.Join(applicationRepository, ".agents", "skills", "review", "SKILL.md")
	projected, err := os.ReadFile(projectedSkill)
	if err != nil {
		t.Fatalf("read projected skill: %v", err)
	}
	if !bytes.Contains(projected, []byte("name: review")) {
		t.Fatalf("unexpected projected SKILL.md:\n%s", projected)
	}
	runSuccess(t, applicationRepository, environment, skillmodBinary, "verify", "--agent", "codex")

	sumBefore, err := os.ReadFile(filepath.Join(applicationRepository, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	if len(bytes.Split(bytes.TrimSpace(sumBefore), []byte("\n"))) != 2 {
		t.Fatalf("skill.sum should contain tree and manifest hashes:\n%s", sumBefore)
	}

	// Make the origin unavailable. Frozen+offline must still resolve, verify,
	// and project exclusively from the immutable per-user cache.
	if err := os.Rename(sourceRepository, sourceRepository+".unavailable"); err != nil {
		t.Fatal(err)
	}
	runSuccess(t, applicationRepository, environment, skillmodBinary,
		"sync", "--offline", "--frozen", "--agent", "codex",
	)
	runSuccess(t, applicationRepository, environment, skillmodBinary,
		"download", "--offline", "--frozen",
	)

	listOutput := runSuccess(t, applicationRepository, environment, skillmodBinary,
		"list", "--json", "--offline",
	)
	var resolution struct {
		Skills []struct {
			Name string `json:"Name"`
		} `json:"Skills"`
	}
	if err := json.Unmarshal([]byte(listOutput), &resolution); err != nil {
		t.Fatalf("decode list JSON %q: %v", listOutput, err)
	}
	if len(resolution.Skills) != 1 || resolution.Skills[0].Name != "review" {
		t.Fatalf("unexpected resolved skills: %+v", resolution.Skills)
	}
	sumAfter, err := os.ReadFile(filepath.Join(applicationRepository, "skill.sum"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(sumBefore, sumAfter) {
		t.Fatalf("offline frozen workflow rewrote skill.sum:\nbefore:\n%s\nafter:\n%s", sumBefore, sumAfter)
	}
}

func TestRegistryDatabaseMigrationAndBackupAsProcesses(t *testing.T) {
	root := newIntegrationDirectory(t, "registry-db-")
	database := filepath.Join(root, "registry.db")
	backup := filepath.Join(root, "registry-backup.db")

	migrateOutput := runSuccess(t, root, nil, skillmoddBinary, "migrate", "--db", database)
	if !strings.Contains(migrateOutput, "migrated "+database) {
		t.Fatalf("unexpected migrate output: %q", migrateOutput)
	}
	if info, err := os.Stat(database); err != nil || info.Size() == 0 {
		t.Fatalf("migration did not create a database: info=%v err=%v", info, err)
	}

	backupOutput := runSuccess(t, root, nil, skillmoddBinary, "backup", "--db", database, "--out", backup)
	if !strings.Contains(backupOutput, "backed up "+database+" to "+backup) {
		t.Fatalf("unexpected backup output: %q", backupOutput)
	}
	backupBefore, err := os.ReadFile(backup)
	if err != nil {
		t.Fatal(err)
	}
	if len(backupBefore) == 0 {
		t.Fatal("backup is empty")
	}

	if output, err := runProcess(root, nil, skillmoddBinary, "backup", "--db", database, "--out", backup); err == nil {
		t.Fatalf("second backup unexpectedly overwrote its destination: %s", output)
	}
	backupAfter, err := os.ReadFile(backup)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(backupBefore, backupAfter) {
		t.Fatal("failed backup attempt changed the existing backup")
	}

	// Re-running migration against the backup proves that it is a usable SQLite
	// database, not merely a copied or partially flushed file.
	runSuccess(t, root, nil, skillmoddBinary, "migrate", "--db", backup)
}

func newIntegrationDirectory(t *testing.T, prefix string) string {
	t.Helper()
	directory, err := os.MkdirTemp(integrationRoot, prefix)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		makeWritable(directory)
		if err := os.RemoveAll(directory); err != nil {
			t.Errorf("remove integration directory: %v", err)
		}
	})
	return directory
}

func writeFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}

func runGit(t *testing.T, directory string, arguments ...string) string {
	t.Helper()
	return runSuccess(t, directory, nil, "git", arguments...)
}

func runSuccess(t *testing.T, directory string, environment map[string]string, program string, arguments ...string) string {
	t.Helper()
	output, err := runProcess(directory, environment, program, arguments...)
	if err != nil {
		t.Fatalf("%s %s failed: %v\n%s", program, strings.Join(arguments, " "), err, output)
	}
	return output
}

func runProcess(directory string, environment map[string]string, program string, arguments ...string) (string, error) {
	command := exec.Command(program, arguments...)
	command.Dir = directory
	command.Env = mergedEnvironment(environment)
	output, err := command.CombinedOutput()
	return string(output), err
}

func mergedEnvironment(overrides map[string]string) []string {
	values := make(map[string]string)
	for _, item := range os.Environ() {
		key, value, ok := strings.Cut(item, "=")
		if ok {
			values[key] = value
		}
	}
	for key, value := range overrides {
		values[key] = value
	}
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	environment := make([]string, 0, len(keys))
	for _, key := range keys {
		environment = append(environment, key+"="+values[key])
	}
	return environment
}

func makeWritable(root string) {
	_ = filepath.Walk(root, func(path string, info os.FileInfo, err error) error {
		if err != nil {
			return nil
		}
		if info.IsDir() {
			_ = os.Chmod(path, 0o755)
		} else {
			_ = os.Chmod(path, 0o644)
		}
		return nil
	})
}
