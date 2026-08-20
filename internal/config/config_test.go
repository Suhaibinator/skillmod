package config

import (
	"os"
	"path/filepath"
	"testing"
)

func TestCredentialsRoundTrip(t *testing.T) {
	paths := Paths{Config: filepath.Join(t.TempDir(), "config")}
	credentials := &Credentials{}
	if err := credentials.Set("https://registry.example/", "secret"); err != nil {
		t.Fatal(err)
	}
	if err := credentials.Write(paths); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(paths.Credentials())
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("credentials mode is %o", info.Mode().Perm())
	}
	loaded, err := LoadCredentials(paths)
	if err != nil {
		t.Fatal(err)
	}
	if got := loaded.Token("https://registry.example"); got != "secret" {
		t.Fatalf("got token %q", got)
	}
}

func TestUserPathsHonorsOverrides(t *testing.T) {
	t.Setenv("SKILLMODCACHE", "/tmp/skillmod-cache-test")
	t.Setenv("SKILLMODCONFIG", "/tmp/skillmod-config-test")
	t.Setenv("SKILLMODSTATE", "/tmp/skillmod-state-test")
	paths, err := UserPaths()
	if err != nil {
		t.Fatal(err)
	}
	if paths.ModCache() != "/tmp/skillmod-cache-test/mod" {
		t.Fatalf("unexpected cache path %q", paths.ModCache())
	}
}

func TestEnvironmentTokenIsBoundToRegistryOrigin(t *testing.T) {
	t.Setenv("SKILLMOD_TOKEN", "ci-secret")
	t.Setenv("SKILLMOD_REGISTRY", "https://registry.example/base/")
	credentials := &Credentials{Registries: map[string]string{
		"https://other.example": "stored-secret",
	}}
	if got := credentials.Token("https://registry.example/base"); got != "ci-secret" {
		t.Fatalf("scoped environment token = %q", got)
	}
	if got := credentials.Token("https://attacker.example"); got != "" {
		t.Fatalf("environment token leaked to another origin: %q", got)
	}
	if got := credentials.Token("https://other.example"); got != "stored-secret" {
		t.Fatalf("stored token = %q", got)
	}
	t.Setenv("SKILLMOD_REGISTRY", "")
	if got := credentials.Token("https://registry.example/base"); got != "" {
		t.Fatalf("unscoped environment token was used: %q", got)
	}
}
