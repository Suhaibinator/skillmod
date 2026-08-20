package main

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

func TestBuildModuleArchiveIncludesOnlyExports(t *testing.T) {
	root := t.TempDir()
	manifestData := []byte("module example.com/acme/skills\nskillmod 1\nskill review ./skills/review\n")
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), manifestData, 0o644); err != nil {
		t.Fatal(err)
	}
	skillDir := filepath.Join(root, "skills", "review")
	if err := os.MkdirAll(skillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(skillDir, "SKILL.md"), []byte("---\nname: review\ndescription: Review code\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "secret.txt"), []byte("not published"), 0o644); err != nil {
		t.Fatal(err)
	}
	manifest, err := modfile.Parse("skill.mod", manifestData)
	if err != nil {
		t.Fatal(err)
	}
	archive, _, err := buildModuleArchive(root, manifest, "v1.0.0")
	if err != nil {
		t.Fatal(err)
	}
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		t.Fatal(err)
	}
	if len(reader.File) != 2 {
		t.Fatalf("archive has %d files, want 2", len(reader.File))
	}
	for _, file := range reader.File {
		if filepath.Base(file.Name) == "secret.txt" {
			t.Fatal("unexported root file was published")
		}
	}
}

func TestBuildModuleArchiveRootExportExcludesRepositoryMetadata(t *testing.T) {
	root := t.TempDir()
	manifestData := []byte("module example.com/acme/root-skill\nskillmod 1\nskill root .\n")
	mustWriteRegistryTestFile(t, filepath.Join(root, "skill.mod"), manifestData)
	mustWriteRegistryTestFile(t, filepath.Join(root, "SKILL.md"), []byte("---\nname: root\ndescription: Root skill\n---\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, "scripts", "check.sh"), []byte("#!/bin/sh\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, ".git", "config"), []byte("[credential]\nhelper = secret\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, "skill.local.mod"), []byte("replace example.com/private local ../private\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, "skill.local.sum"), []byte("example.com/private v1.0.0 h1:secret\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, "unrelated-secret.txt"), []byte("do not publish"))

	manifest, err := modfile.Parse("skill.mod", manifestData)
	if err != nil {
		t.Fatal(err)
	}
	archive, _, err := buildModuleArchive(root, manifest, "v1.0.0")
	if err != nil {
		t.Fatal(err)
	}
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		t.Fatal(err)
	}
	got := make(map[string]bool)
	prefix := manifest.Module + "@v1.0.0/"
	for _, file := range reader.File {
		got[strings.TrimPrefix(file.Name, prefix)] = true
	}
	for _, want := range []string{"skill.mod", "SKILL.md", "scripts/check.sh"} {
		if !got[want] {
			t.Errorf("archive omitted exported content %q: %#v", want, got)
		}
	}
	for _, excluded := range []string{".git/config", "skill.local.mod", "skill.local.sum", "unrelated-secret.txt"} {
		if got[excluded] {
			t.Errorf("archive disclosed excluded path %q", excluded)
		}
	}
}

func TestBuildModuleArchiveRootExportRejectsIncludedSymlink(t *testing.T) {
	root := t.TempDir()
	manifestData := []byte("module example.com/acme/root-skill\nskillmod 1\nskill root .\n")
	mustWriteRegistryTestFile(t, filepath.Join(root, "skill.mod"), manifestData)
	mustWriteRegistryTestFile(t, filepath.Join(root, "SKILL.md"), []byte("---\nname: root\ndescription: Root skill\n---\n"))
	mustWriteRegistryTestFile(t, filepath.Join(root, "outside.txt"), []byte("secret"))
	if err := os.MkdirAll(filepath.Join(root, "scripts"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(root, "outside.txt"), filepath.Join(root, "scripts", "leak.txt")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	manifest, err := modfile.Parse("skill.mod", manifestData)
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := buildModuleArchive(root, manifest, "v1.0.0"); err == nil || !strings.Contains(err.Error(), "unsupported path") {
		t.Fatalf("root export accepted included symlink: %v", err)
	}
}

func mustWriteRegistryTestFile(t *testing.T, path string, data []byte) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, data, 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestRegistryClientRejectsPlaintextRemoteURL(t *testing.T) {
	if _, err := newRegistryClient("http://registry.example", "secret"); err == nil {
		t.Fatal("newRegistryClient accepted a non-loopback plaintext registry")
	}
	if _, err := newRegistryClient("http://localhost:8080", ""); err != nil {
		t.Fatalf("newRegistryClient rejected loopback development server: %v", err)
	}
}

func TestRegistryClientRejectsRedirectBeforeSendingToken(t *testing.T) {
	targetRequests := make(chan string, 1)
	target := newIPv4CommandTestServer(t, http.HandlerFunc(func(writer http.ResponseWriter, request *http.Request) {
		targetRequests <- request.Header.Get("Authorization")
		writer.WriteHeader(http.StatusNoContent)
	}), false)

	sourceRequests := make(chan string, 1)
	sourceServer := newIPv4CommandTestServer(t, http.HandlerFunc(func(writer http.ResponseWriter, request *http.Request) {
		sourceRequests <- request.Header.Get("Authorization")
		http.Redirect(writer, request, target.URL+request.URL.Path, http.StatusFound)
	}), true)
	client, err := newRegistryClient(sourceServer.URL, "secret")
	if err != nil {
		t.Fatal(err)
	}
	client.http.Transport = sourceServer.Client().Transport

	_, err = client.request(context.Background(), http.MethodGet, "/api/v1/search", nil, nil)
	if !errors.Is(err, errRegistryRedirect) {
		t.Fatalf("redirect error = %v, want %v", err, errRegistryRedirect)
	}
	if got := <-sourceRequests; got != "Bearer secret" {
		t.Fatalf("source authorization = %q, want bearer token", got)
	}
	select {
	case authorization := <-targetRequests:
		t.Fatalf("HTTP redirect target received a request with Authorization %q", authorization)
	default:
	}
}

func TestSearchUsesSkillmodRegistryEnvironment(t *testing.T) {
	temp := t.TempDir()
	t.Setenv("SKILLMODCONFIG", filepath.Join(temp, "config"))
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))
	t.Setenv("SKILLMOD_REGISTRY", "http://registry.example")
	t.Setenv("SKILLREGISTRY", "https://stale.example")
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"search", "review"}, strings.NewReader(""), &stdout, &stderr)
	if code == 0 || !strings.Contains(stderr.String(), "must use https") {
		t.Fatalf("search did not use SKILLMOD_REGISTRY: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
}

func TestAuthRejectsUnsafeRegistryURL(t *testing.T) {
	temp := t.TempDir()
	configRoot := filepath.Join(temp, "config")
	t.Setenv("SKILLMODCONFIG", configRoot)
	t.Setenv("SKILLMODCACHE", filepath.Join(temp, "cache"))
	t.Setenv("SKILLMODSTATE", filepath.Join(temp, "state"))

	for _, args := range [][]string{
		{"auth", "login", "http://registry.example", "--token-stdin"},
		{"auth", "logout", "http://registry.example"},
	} {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), args, strings.NewReader("secret\n"), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "must use https") {
			t.Fatalf("%v accepted unsafe registry: code=%d stdout=%q stderr=%q", args, code, stdout.String(), stderr.String())
		}
	}
	if _, err := os.Stat(filepath.Join(configRoot, "credentials.json")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("unsafe auth command wrote credentials: %v", err)
	}
}

func newIPv4CommandTestServer(t *testing.T, handler http.Handler, useTLS bool) *httptest.Server {
	t.Helper()
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Skipf("loopback listeners are unavailable: %v", err)
	}
	server := &httptest.Server{Listener: listener, Config: &http.Server{Handler: handler}}
	if useTLS {
		server.StartTLS()
	} else {
		server.Start()
	}
	t.Cleanup(server.Close)
	return server
}

func TestPublishGitSourceQueuesRegistryIngest(t *testing.T) {
	type recordedRequest struct {
		path string
		body map[string]any
	}
	requests := make(chan recordedRequest, 4)
	server := newIPv4CommandTestServer(t, http.HandlerFunc(func(w http.ResponseWriter, request *http.Request) {
		var body map[string]any
		if err := json.NewDecoder(request.Body).Decode(&body); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		requests <- recordedRequest{path: request.URL.Path, body: body}
		w.Header().Set("Content-Type", "application/json")
		switch request.URL.Path {
		case "/api/v1/modules":
			w.WriteHeader(http.StatusCreated)
			_, _ = w.Write([]byte(`{}`))
		case "/api/v1/ingest":
			w.WriteHeader(http.StatusAccepted)
			_, _ = w.Write([]byte(`{"id":"job-123","status":"queued"}`))
		default:
			http.Error(w, "unexpected endpoint", http.StatusNotFound)
		}
	}), false)

	root := t.TempDir()
	skillDir := filepath.Join(root, "skills", "review")
	if err := os.MkdirAll(skillDir, 0o755); err != nil {
		t.Fatal(err)
	}
	modulePath := "registry.example/acme/git-skills"
	gitURL := "https://github.com/acme/git-skills.git"
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte("module "+modulePath+"\nskillmod 1\nsource git \""+gitURL+"\"\n\nskill review ./skills/review\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(skillDir, "SKILL.md"), []byte("---\nname: review\ndescription: Review code\n---\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SKILLMODCONFIG", filepath.Join(root, "config"))
	t.Setenv("SKILLMODCACHE", filepath.Join(root, "cache"))
	t.Setenv("SKILLMODSTATE", filepath.Join(root, "state"))
	withWorkingDirectory(t, root, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"publish", "v1.0.0", "--registry", server.URL, "--namespace", "acme"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("publish failed: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if !strings.Contains(stdout.String(), "job job-123: queued") {
			t.Fatalf("publish did not report queued job: %q", stdout.String())
		}
	})

	seen := make(map[string]map[string]any)
	for range 2 {
		recorded := <-requests
		seen[recorded.path] = recorded.body
	}
	moduleRequest := seen["/api/v1/modules"]
	if moduleRequest["source_kind"] != "git" || moduleRequest["source_url"] != gitURL {
		t.Fatalf("unexpected module request: %#v", moduleRequest)
	}
	ingestRequest := seen["/api/v1/ingest"]
	if ingestRequest["module"] != modulePath || ingestRequest["version"] != "v1.0.0" || ingestRequest["source_url"] != gitURL {
		t.Fatalf("unexpected ingest request: %#v", ingestRequest)
	}
	if len(requests) != 0 {
		t.Fatalf("unexpected extra registry requests: %d", len(requests))
	}
}

func TestPublishGitSourceRejectsSubdir(t *testing.T) {
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte("module registry.example/acme/git-skills\nskillmod 1\nsource git \"https://github.com/acme/git-skills.git\" subdir \"nested\"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	withWorkingDirectory(t, root, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"publish", "v1.0.0", "--dry-run"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "does not yet support source subdir") {
			t.Fatalf("subdir was not rejected: code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
	})
}
