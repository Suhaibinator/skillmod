package source

import (
	"archive/zip"
	"bytes"
	"context"
	"io"
	"testing"
)

func TestBuildZipDeterministic(t *testing.T) {
	t.Parallel()
	files := []File{
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\n---\n")},
		{Name: "skill.mod", Data: []byte("module example.com/acme/skills\n")},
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

func TestChainListStopsAtFirstSuccessfulSource(t *testing.T) {
	t.Parallel()
	secondCalled := false
	chain := Chain{
		fetcherStub{list: func(context.Context, string) ([]Version, error) { return []Version{{Version: "v1.0.0"}}, nil }},
		fetcherStub{list: func(context.Context, string) ([]Version, error) {
			secondCalled = true
			return []Version{{Version: "v2.0.0"}}, nil
		}},
	}
	versions, err := chain.List(context.Background(), "example.com/acme/skills")
	if err != nil {
		t.Fatal(err)
	}
	if secondCalled || len(versions) != 1 || versions[0].Version != "v1.0.0" {
		t.Fatalf("chain list = %#v, secondCalled=%v", versions, secondCalled)
	}
}

type fetcherStub struct {
	list func(context.Context, string) ([]Version, error)
}

func (stub fetcherStub) List(ctx context.Context, modulePath string) ([]Version, error) {
	return stub.list(ctx, modulePath)
}

func (fetcherStub) Resolve(context.Context, string, string) (Version, error) {
	return Version{}, &NotFoundError{}
}

func (fetcherStub) Fetch(context.Context, string, string) (Artifact, error) {
	return Artifact{}, &NotFoundError{}
}

func TestBuildZipRejectsUnsafeNames(t *testing.T) {
	t.Parallel()
	for _, name := range []string{"../outside", "/absolute", "a/../b", `a\b`} {
		if _, err := BuildZip("example.com/acme/skills", "v1.0.0", []File{{Name: name}}); err == nil {
			t.Errorf("BuildZip accepted unsafe name %q", name)
		}
	}
}
