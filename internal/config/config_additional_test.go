package config

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestCredentialsSetTrimsDeletesAndRejectsInvalidRegistry(t *testing.T) {
	credentials := &Credentials{}
	if err := credentials.Set("registry.example", "secret"); err == nil {
		t.Fatal("Set accepted registry URL without a scheme")
	}
	if err := credentials.Set("https://registry.example/base/", "  secret-value \n"); err != nil {
		t.Fatal(err)
	}
	if got := credentials.Token("https://registry.example/base"); got != "secret-value" {
		t.Fatalf("stored trimmed token = %q", got)
	}
	if got := credentials.Token("https://registry.example"); got != "" {
		t.Fatalf("path-scoped token leaked to registry root: %q", got)
	}
	if err := credentials.Set("https://registry.example/base", ""); err != nil {
		t.Fatal(err)
	}
	if got := credentials.Token("https://registry.example/base/"); got != "" {
		t.Fatalf("deleted token = %q", got)
	}
}

func TestLoadCredentialsMalformedAndNullRegistries(t *testing.T) {
	paths := Paths{Config: t.TempDir()}
	if err := os.WriteFile(paths.Credentials(), []byte("{not-json"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadCredentials(paths); err == nil || !strings.Contains(err.Error(), "parse credentials") {
		t.Fatalf("LoadCredentials malformed error = %v", err)
	}
	if err := os.WriteFile(paths.Credentials(), []byte(`{"registries":null}`), 0o600); err != nil {
		t.Fatal(err)
	}
	credentials, err := LoadCredentials(paths)
	if err != nil {
		t.Fatal(err)
	}
	if credentials.Registries == nil {
		t.Fatal("LoadCredentials left a null registry map")
	}
	if err := credentials.Set("https://registry.example", "secret"); err != nil {
		t.Fatalf("Set after null-map load: %v", err)
	}
}

func TestEnvironmentTokenRemainsPathScoped(t *testing.T) {
	t.Setenv("SKILLMOD_TOKEN", "environment-secret")
	t.Setenv("SKILLMOD_REGISTRY", "https://registry.example/team/")
	credentials := &Credentials{}
	if got := credentials.Token("https://registry.example/team"); got != "environment-secret" {
		t.Fatalf("matching environment token = %q", got)
	}
	for _, other := range []string{
		"https://registry.example",
		"https://registry.example/other",
		"http://registry.example/team",
		"https://registry.example.evil/team",
	} {
		if got := credentials.Token(other); got != "" {
			t.Errorf("environment token leaked to %q: %q", other, got)
		}
	}
}

func TestCredentialsWriteAtomicallyReplacesPriorContents(t *testing.T) {
	paths := Paths{Config: filepath.Join(t.TempDir(), "config")}
	credentials := &Credentials{}
	if err := credentials.Set("https://registry.example", "first"); err != nil {
		t.Fatal(err)
	}
	if err := credentials.Write(paths); err != nil {
		t.Fatal(err)
	}
	if err := credentials.Set("https://registry.example", "second"); err != nil {
		t.Fatal(err)
	}
	if err := credentials.Write(paths); err != nil {
		t.Fatal(err)
	}
	loaded, err := LoadCredentials(paths)
	if err != nil {
		t.Fatal(err)
	}
	if got := loaded.Token("https://registry.example/"); got != "second" {
		t.Fatalf("rewritten credential token = %q", got)
	}
	entries, err := os.ReadDir(paths.Config)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), ".credentials-") {
			t.Fatalf("temporary credential file leaked: %s", entry.Name())
		}
	}
}

func TestUserPathsUsesXDGStateOverrideAndPathHelpers(t *testing.T) {
	root := t.TempDir()
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODSTATE", "")
	t.Setenv("XDG_STATE_HOME", filepath.Join(root, "xdg-state"))
	paths, err := UserPaths()
	if err != nil {
		t.Fatal(err)
	}
	if paths.State != filepath.Join(root, "xdg-state", "skillmod") {
		t.Fatalf("state path = %q", paths.State)
	}
	wants := map[string]string{
		paths.UserMod():     filepath.Join(root, "config", "skill.mod"),
		paths.UserSum():     filepath.Join(root, "config", "skill.sum"),
		paths.ModCache():    filepath.Join(root, "cache", "mod"),
		paths.VCSCache():    filepath.Join(root, "cache", "vcs"),
		paths.Projects():    filepath.Join(root, "xdg-state", "skillmod", "projects"),
		paths.Credentials(): filepath.Join(root, "config", "credentials.json"),
	}
	for got, want := range wants {
		if got != want {
			t.Errorf("path helper = %q, want %q", got, want)
		}
	}
}
