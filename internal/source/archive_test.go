package source

import (
	"archive/zip"
	"bytes"
	"io"
	"testing"
)

func TestBuildZipDeterministic(t *testing.T) {
	t.Parallel()
	files := []File{
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\n---\n")},
		{Name: "README.md", Data: []byte("repository snapshot\n")},
	}
	first, err := BuildZip("example.com/acme/skills", "v1.2.3", files)
	if err != nil {
		t.Fatal(err)
	}
	files[0], files[1] = files[1], files[0]
	second, err := BuildZip("example.com/acme/skills", "v1.2.3", files)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(first, second) {
		t.Fatal("deterministic archive changed with input order")
	}
	reader, err := zip.NewReader(bytes.NewReader(first), int64(len(first)))
	if err != nil {
		t.Fatal(err)
	}
	if got, want := len(reader.File), 2; got != want {
		t.Fatalf("archive entries = %d, want %d", got, want)
	}
	entry, err := reader.File[0].Open()
	if err != nil {
		t.Fatal(err)
	}
	defer entry.Close()
	if _, err := io.ReadAll(entry); err != nil {
		t.Fatal(err)
	}
}

func TestBuildZipRejectsUnsafeNames(t *testing.T) {
	t.Parallel()
	for _, name := range []string{"../outside", "/absolute", "a/../b", `a\b`} {
		if _, err := BuildZip("example.com/acme/skills", "v1.0.0", []File{{Name: name}}); err == nil {
			t.Errorf("BuildZip accepted unsafe name %q", name)
		}
	}
}
