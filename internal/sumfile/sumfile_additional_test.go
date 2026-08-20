package sumfile

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestReadRejectsMalformedAndConflictingEntries(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name string
		text string
		want string
	}{
		{name: "too few fields", text: "example.com/mod v1.0.0\n", want: "expected module, version, and hash"},
		{name: "too many fields", text: "example.com/mod v1.0.0 h1:hash extra\n", want: "expected module, version, and hash"},
		{name: "unsupported hash", text: "example.com/mod v1.0.0 sha256:hash\n", want: "unsupported hash"},
		{name: "conflicting tree hashes", text: "example.com/mod v1.0.0 h1:first\nexample.com/mod v1.0.0 h1:second\n", want: "conflicting hashes"},
		{name: "legacy manifest entry", text: "example.com/mod v1.0.0/skill.mod h1:manifest\n", want: "not canonical"},
		{name: "invalid identity", text: "../bad v1.0.0 h1:tree\n", want: "invalid repository path"},
		{name: "noncanonical version", text: "example.com/mod v1.2 h1:tree\n", want: "not canonical"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "skill.sum")
			if err := os.WriteFile(path, []byte(test.text), 0o644); err != nil {
				t.Fatal(err)
			}
			_, err := Read(path)
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("Read error = %v, want containing %q", err, test.want)
			}
		})
	}
}

func TestReadAcceptsIdempotentDuplicates(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "skill.sum")
	text := "example.com/mod v1.0.0 h1:tree\r\n" +
		"example.com/mod v1.0.0 h1:tree\r\n"
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
	file, err := Read(path)
	if err != nil {
		t.Fatal(err)
	}
	if len(file.Entries()) != 1 {
		t.Fatalf("entries = %#v", file.Entries())
	}
	entry := Entry{Module: "example.com/mod", Version: "v1.0.0", Hash: "h1:tree"}
	found, err := file.Check(entry)
	if err != nil || !found {
		t.Fatalf("Check(%#v) = %v, %v", entry, found, err)
	}
}

func TestReadRejectsPathologicallyLongLine(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "skill.sum")
	line := "example.com/mod v1.0.0 h1:" + strings.Repeat("x", 70<<10) + "\n"
	if err := os.WriteFile(path, []byte(line), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := Read(path); err == nil || !strings.Contains(err.Error(), "read ") {
		t.Fatalf("Read long-line error = %v", err)
	}
}

func TestAddAndCheckFailClosedOnInvalidOrMismatchedEntries(t *testing.T) {
	t.Parallel()
	var nilFile *File
	if err := nilFile.Add(Entry{Module: "example.com/mod", Version: "v1.0.0", Hash: "h1:x"}); err == nil {
		t.Fatal("Add on nil file succeeded")
	}
	file := New()
	for _, invalid := range []Entry{
		{Version: "v1.0.0", Hash: "h1:x"},
		{Module: "example.com/mod", Hash: "h1:x"},
		{Module: "../bad", Version: "v1.0.0", Hash: "h1:x"},
		{Module: "example.com/mod", Version: "v1.2", Hash: "h1:x"},
		{Module: "example.com/mod", Version: "v1.0.0", Hash: "sha256:x"},
	} {
		if err := file.Add(invalid); err == nil {
			t.Errorf("Add accepted invalid entry %#v", invalid)
		}
	}
	entry := Entry{Module: "example.com/mod", Version: "v1.0.0", Hash: "h1:expected"}
	if err := file.Add(entry); err != nil {
		t.Fatal(err)
	}
	entry.Hash = "h1:observed"
	if found, err := file.Check(entry); !found || err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("Check mismatch = %v, %v", found, err)
	}
}

func TestIdentityAndVersionDoNotHavePathMajorCoupling(t *testing.T) {
	t.Parallel()
	file := New()
	entry := Entry{Module: "example.com/mod/v1", Version: "v1.0.0", Hash: "h1:tree"}
	if err := file.Add(entry); err != nil {
		t.Fatalf("Add rejected independently valid identity and version: %v", err)
	}
}
