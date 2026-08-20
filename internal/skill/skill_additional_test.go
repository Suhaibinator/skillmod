package skill

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestParseHandlesBOMCRLFAndPreservesTypedExtensions(t *testing.T) {
	data := append([]byte("\xef\xbb\xbf"), []byte("---\r\nname: release-check\r\ndescription: Check releases\r\nsettings:\r\n  strict: true\r\n  retries: 3\r\n---\r\n# Body\r\n")...)
	metadata, err := Parse(data)
	if err != nil {
		t.Fatal(err)
	}
	if metadata.Name != "release-check" || metadata.Description != "Check releases" {
		t.Fatalf("metadata = %#v", metadata)
	}
	settings, ok := metadata.Raw["settings"].(map[string]any)
	if !ok || settings["strict"] != true || settings["retries"] != 3 {
		t.Fatalf("typed extension metadata = %#v", metadata.Raw["settings"])
	}
}

func TestParseRejectsMalformedOrAmbiguousFrontmatter(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name string
		data string
		want string
	}{
		{name: "missing open", data: "name: review\ndescription: test\n---\n", want: "opening"},
		{name: "missing close", data: "---\nname: review\ndescription: test\n", want: "closing"},
		{name: "invalid yaml", data: "---\nname: [\ndescription: test\n---\n", want: "invalid YAML"},
		{name: "duplicate name", data: "---\nname: one\nname: two\ndescription: test\n---\n", want: "invalid YAML"},
		{name: "non-string name", data: "---\nname: [review]\ndescription: test\n---\n", want: "invalid or missing name"},
		{name: "invalid name", data: "---\nname: Review_Tool\ndescription: test\n---\n", want: "invalid or missing name"},
		{name: "non-string description", data: "---\nname: review\ndescription: 42\n---\n", want: "description is required"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			_, err := Parse([]byte(test.data))
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Parse error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestValidateExportRejectsAnySymlinkWithinSkill(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	directory := filepath.Join(root, "skills", "review")
	if err := os.MkdirAll(directory, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(directory, "SKILL.md"), []byte("---\nname: review\ndescription: test\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(directory, "notes.txt"), []byte("notes"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("notes.txt", filepath.Join(directory, "notes-link.txt")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := ValidateExport(root, "skills/review", "review"); err == nil || !strings.Contains(err.Error(), "not portable") {
		t.Fatalf("ValidateExport internal symlink error = %v", err)
	}
}

func TestValidateExportRejectsLexicalEscapesBeforeFilesystemAccess(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	for _, relative := range []string{"../outside", filepath.Join("skills", "..", "..", "outside"), filepath.Join(root, "absolute")} {
		if _, err := ValidateExport(root, relative, "review"); err == nil || (!strings.Contains(err.Error(), "escapes") && !strings.Contains(err.Error(), "invalid relative")) {
			t.Errorf("ValidateExport(%q) error = %v", relative, err)
		}
	}
}

func TestLoadRejectsOversizedSkillFile(t *testing.T) {
	t.Parallel()
	directory := t.TempDir()
	prefix := []byte("---\nname: review\ndescription: test\n---\n")
	data := append(prefix, bytes.Repeat([]byte("x"), maxSkillFileSize-len(prefix)+1)...)
	if err := os.WriteFile(filepath.Join(directory, "SKILL.md"), data, 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := Load(directory); err == nil || !strings.Contains(err.Error(), "exceeds") {
		t.Fatalf("Load oversized SKILL.md error = %v", err)
	}
}
