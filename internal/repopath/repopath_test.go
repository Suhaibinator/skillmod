package repopath

import "testing"

func TestCheckDoesNotApplyGoPathMajorRules(t *testing.T) {
	for _, identity := range []string{"github.com/acme/v1", "github.com/acme/v1.2", "local/tools"} {
		if err := Check(identity); err != nil {
			t.Errorf("Check(%q): %v", identity, err)
		}
	}
}

func TestEscapePreservesCasePortably(t *testing.T) {
	escaped, err := Escape("GitHub.com/Acme/V1")
	if err != nil {
		t.Fatal(err)
	}
	if escaped != "!git!hub.com/!acme/!v1" {
		t.Fatalf("Escape = %q", escaped)
	}
}

func TestCheckRejectsUnsafeIdentity(t *testing.T) {
	for _, identity := range []string{"", "../tools", "acme//tools", "acme/.hidden"} {
		if err := Check(identity); err == nil {
			t.Errorf("Check(%q) succeeded", identity)
		}
	}
}
