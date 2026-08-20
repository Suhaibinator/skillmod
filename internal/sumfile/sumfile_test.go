package sumfile

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRoundTripCanonical(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "skill.sum")
	f := New()
	for _, entry := range []Entry{
		{Module: "z.example/mod", Version: "v1.0.0", Kind: Tree, Hash: "h1:tree"},
		{Module: "a.example/mod", Version: "v1.2.0", Kind: Manifest, Hash: "h1:mod"},
		{Module: "a.example/mod", Version: "v1.2.0", Kind: Tree, Hash: "h1:tree"},
	} {
		if err := f.Add(entry); err != nil {
			t.Fatal(err)
		}
	}
	if err := f.Write(path); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	want := "a.example/mod v1.2.0 h1:tree\n" +
		"a.example/mod v1.2.0/skill.mod h1:mod\n" +
		"z.example/mod v1.0.0 h1:tree\n"
	if string(data) != want {
		t.Fatalf("unexpected format:\n%s", data)
	}
	parsed, err := Read(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(parsed.Format()) != want {
		t.Fatalf("round trip differs:\n%s", parsed.Format())
	}
}

func TestMismatchIsRejected(t *testing.T) {
	f := New()
	base := Entry{Module: "example.com/mod", Version: "v1.0.0", Hash: "h1:first"}
	if err := f.Add(base); err != nil {
		t.Fatal(err)
	}
	base.Hash = "h1:second"
	if err := f.Add(base); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("expected mismatch, got %v", err)
	}
}

func TestMissingFileIsEmpty(t *testing.T) {
	f, err := Read(filepath.Join(t.TempDir(), "missing"))
	if err != nil {
		t.Fatal(err)
	}
	if len(f.Entries()) != 0 {
		t.Fatal("missing file was not empty")
	}
}
