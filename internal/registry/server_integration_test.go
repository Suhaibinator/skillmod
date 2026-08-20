package registry

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestHTTPServerBasePathHEADAndPrivateProxy(t *testing.T) {
	now := time.Date(2026, 8, 19, 12, 0, 0, 0, time.UTC)
	db := openTestDB(t)
	const registryURL = "https://example.com/registry"
	handler := NewHandler(db, Config{
		BootstrapToken: testBootstrap,
		RegistryURL:    registryURL,
		Now:            func() time.Time { return now },
	})
	server := newIPv4RegistryHTTPServer(t, handler)

	client := server.Client()
	apiURL := server.URL + "/registry/api/v1"
	wireJSON(t, client, http.MethodPost, apiURL+"/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	var publisher CreateTokenResponse
	wireJSON(t, client, http.MethodPost, apiURL+"/tokens", CreateTokenRequest{Namespace: "acme", Role: RolePublisher}, testBootstrap, http.StatusCreated, &publisher)

	publicPath := "example.com/registry/acme/public"
	privatePath := "example.com/registry/acme/private"
	wireJSON(t, client, http.MethodPost, apiURL+"/modules", CreateModuleRequest{Path: publicPath, Namespace: "acme"}, publisher.Secret, http.StatusCreated, nil)
	wireJSON(t, client, http.MethodPost, apiURL+"/modules", CreateModuleRequest{Path: privatePath, Namespace: "acme", Private: true}, publisher.Secret, http.StatusCreated, nil)

	publicMod := "module " + publicPath + "\nskillmod 1\nsource registry \"" + registryURL + "\"\n"
	publicZip := makeZip(t, map[string]string{publicPath + "@v1.0.0/skill.mod": publicMod})
	wireJSON(t, client, http.MethodPost, apiURL+"/versions", PublishVersionRequest{
		Module: publicPath, Version: "v1.0.0", Mod: publicMod, Zip: publicZip,
	}, publisher.Secret, http.StatusCreated, nil)

	privateMod := "module " + privatePath + "\nskillmod 1\nsource registry \"" + registryURL + "\"\n"
	privateZip := makeZip(t, map[string]string{privatePath + "@v1.0.0/skill.mod": privateMod})
	wireJSON(t, client, http.MethodPost, apiURL+"/versions", PublishVersionRequest{
		Module: privatePath, Version: "v1.0.0", Mod: privateMod, Zip: privateZip,
	}, publisher.Secret, http.StatusCreated, nil)

	health := wireRequest(t, client, http.MethodGet, apiURL+"/health", nil, "")
	if health.status != http.StatusOK || !bytes.Contains(health.body, []byte(`"status":"ok"`)) {
		t.Fatalf("health response: status=%d body=%s", health.status, health.body)
	}
	outsideMount := wireRequest(t, client, http.MethodGet, server.URL+"/api/v1/health", nil, "")
	if outsideMount.status != http.StatusNotFound {
		t.Fatalf("unmounted health status = %d", outsideMount.status)
	}

	publicURLs := []string{
		server.URL + "/registry/" + publicPath + "/@v/list",
		server.URL + "/registry/" + publicPath + "/@latest",
		server.URL + "/registry/" + publicPath + "/@v/v1.0.0.info",
		server.URL + "/registry/" + publicPath + "/@v/v1.0.0.mod",
		server.URL + "/registry/" + publicPath + "/@v/v1.0.0.zip",
	}
	for _, target := range publicURLs {
		t.Run("public HEAD "+target, func(t *testing.T) {
			assertHEADMatchesGET(t, client, target, "", false)
		})
	}

	privateURLs := []string{
		server.URL + "/registry/" + privatePath + "/@v/list",
		server.URL + "/registry/" + privatePath + "/@latest",
		server.URL + "/registry/" + privatePath + "/@v/v1.0.0.info",
		server.URL + "/registry/" + privatePath + "/@v/v1.0.0.mod",
		server.URL + "/registry/" + privatePath + "/@v/v1.0.0.zip",
	}
	for _, target := range privateURLs {
		t.Run("private HEAD "+target, func(t *testing.T) {
			anonymous := wireRequest(t, client, http.MethodHead, target, nil, "")
			if anonymous.status != http.StatusNotFound || len(anonymous.body) != 0 {
				t.Fatalf("anonymous HEAD: status=%d body=%q", anonymous.status, anonymous.body)
			}
			assertWirePrivateCacheHeaders(t, anonymous.header)
			assertHEADMatchesGET(t, client, target, publisher.Secret, true)
		})
	}
}

func TestDatabaseRestartPreservesAuthArtifactsAndJobs(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	root := t.TempDir()
	dbPath := filepath.Join(root, "registry.db")
	db, err := OpenDB(dbPath)
	if err != nil {
		t.Fatal(err)
	}

	t0 := time.Date(2026, 8, 19, 10, 0, 0, 0, time.UTC)
	for _, namespace := range []string{"acme", "other"} {
		if _, err := db.CreateNamespace(ctx, namespace, t0); err != nil {
			t.Fatal(err)
		}
	}
	privateModule := Module{Path: "example.com/acme/private", Namespace: "acme", Private: true, SourceKind: "registry", SourceURL: testRegistryURL}
	gitModule := Module{Path: "example.com/acme/git", Namespace: "acme", SourceKind: "git", SourceURL: "https://git.example.com/acme/git.git"}
	for _, module := range []Module{privateModule, gitModule} {
		if _, err := db.CreateModule(ctx, module, t0); err != nil {
			t.Fatal(err)
		}
	}
	stored := Version{
		ModulePath:  privateModule.Path,
		Version:     "v1.0.0",
		Info:        []byte(`{"Version":"v1.0.0"}`),
		Mod:         []byte("module " + privateModule.Path + "\n"),
		Zip:         []byte("persisted archive bytes"),
		ContentHash: "h1:persisted",
	}
	if err := db.PublishVersion(ctx, stored, t0.Add(time.Minute)); err != nil {
		t.Fatal(err)
	}
	_, acmeSecret, err := db.CreateToken(ctx, "acme", RoleReader, t0)
	if err != nil {
		t.Fatal(err)
	}
	_, otherSecret, err := db.CreateToken(ctx, "other", RoleReader, t0)
	if err != nil {
		t.Fatal(err)
	}
	_, globalSecret, err := db.CreateToken(ctx, "", RoleReader, t0)
	if err != nil {
		t.Fatal(err)
	}
	revoked, revokedSecret, err := db.CreateToken(ctx, "acme", RoleReader, t0)
	if err != nil {
		t.Fatal(err)
	}
	if err := db.RevokeToken(ctx, revoked.ID, t0.Add(time.Minute)); err != nil {
		t.Fatal(err)
	}
	job, err := db.CreateIngestJob(ctx, IngestJob{
		Namespace: "acme", ModulePath: gitModule.Path, Version: "v1.0.0", SourceURL: gitModule.SourceURL,
	}, t0)
	if err != nil {
		t.Fatal(err)
	}
	if claimed, err := db.ClaimIngestJob(ctx, t0.Add(time.Minute)); err != nil || claimed.ID != job.ID || claimed.Status != "running" {
		t.Fatalf("claim = %+v, %v", claimed, err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}

	db, err = OpenDB(dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Authenticate(ctx, acmeSecret); err != nil {
		t.Fatalf("persisted token did not authenticate: %v", err)
	}
	if _, err := db.Authenticate(ctx, revokedSecret); !errors.Is(err, ErrForbidden) {
		t.Fatalf("revoked token authenticated after restart: %v", err)
	}
	gotVersion, err := db.GetVersion(ctx, privateModule.Path, stored.Version)
	if err != nil || !bytes.Equal(gotVersion.Zip, stored.Zip) || !bytes.Equal(gotVersion.Mod, stored.Mod) {
		t.Fatalf("persisted version = %+v, %v", gotVersion, err)
	}
	if gotJob, err := db.GetIngestJob(ctx, job.ID); err != nil || gotJob.Status != "running" {
		t.Fatalf("persisted job = %+v, %v", gotJob, err)
	}

	handler := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: testRegistryURL})
	jobPath := "/api/v1/jobs/" + job.ID
	for name, tc := range map[string]struct {
		token string
		want  int
	}{
		"anonymous":       {want: http.StatusForbidden},
		"other namespace": {token: otherSecret, want: http.StatusForbidden},
		"same namespace":  {token: acmeSecret, want: http.StatusOK},
		"global reader":   {token: globalSecret, want: http.StatusOK},
	} {
		t.Run("job auth "+name, func(t *testing.T) {
			if got := doRequest(handler, http.MethodGet, jobPath, nil, tc.token); got.Code != tc.want {
				t.Fatalf("status=%d want=%d body=%s", got.Code, tc.want, got.Body.String())
			}
		})
	}
	privatePath := "/" + privateModule.Path + "/@v/v1.0.0.zip"
	for name, tc := range map[string]struct {
		token string
		want  int
	}{
		"anonymous":       {want: http.StatusNotFound},
		"other namespace": {token: otherSecret, want: http.StatusNotFound},
		"same namespace":  {token: acmeSecret, want: http.StatusOK},
		"global reader":   {token: globalSecret, want: http.StatusOK},
	} {
		t.Run("private auth "+name, func(t *testing.T) {
			if got := doRequest(handler, http.MethodGet, privatePath, nil, tc.token); got.Code != tc.want {
				t.Fatalf("status=%d want=%d body=%s", got.Code, tc.want, got.Body.String())
			}
		})
	}

	resetAt := t0.Add(2 * time.Minute)
	if err := db.ResetRunningIngestJobs(ctx, resetAt); err != nil {
		t.Fatal(err)
	}
	if gotJob, err := db.GetIngestJob(ctx, job.ID); err != nil || gotJob.Status != "queued" || gotJob.Error != "" || !gotJob.UpdatedAt.Equal(resetAt) {
		t.Fatalf("reset job = %+v, %v", gotJob, err)
	}

	backupPath := filepath.Join(root, "backups", "registry.db")
	if err := db.Backup(ctx, backupPath); err != nil {
		t.Fatal(err)
	}
	if info, err := os.Stat(backupPath); err != nil {
		t.Fatalf("stat backup: %v", err)
	} else if runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("backup permissions = %o, want 600", info.Mode().Perm())
	}
	if err := db.Backup(ctx, dbPath); err == nil {
		t.Fatal("backup accepted the live database as its destination")
	}
	if _, err := db.CreateNamespace(ctx, "after-backup", t0); err != nil {
		t.Fatal(err)
	}

	backup, err := OpenDB(backupPath)
	if err != nil {
		t.Fatal(err)
	}
	defer backup.Close()
	if _, err := backup.Authenticate(ctx, acmeSecret); err != nil {
		t.Fatalf("backup omitted token: %v", err)
	}
	if _, err := backup.GetVersion(ctx, privateModule.Path, stored.Version); err != nil {
		t.Fatalf("backup omitted version: %v", err)
	}
	if gotJob, err := backup.GetIngestJob(ctx, job.ID); err != nil || gotJob.Status != "queued" {
		t.Fatalf("backup job = %+v, %v", gotJob, err)
	}
	namespaces, err := backup.ListNamespaces(ctx)
	if err != nil {
		t.Fatal(err)
	}
	for _, namespace := range namespaces {
		if namespace.Name == "after-backup" {
			t.Fatal("point-in-time backup contains data written after the backup")
		}
	}
}

func TestPublishFailureRollsBackArtifactVersionAndAudit(t *testing.T) {
	ctx := testContext(t)
	db := openTestDB(t)
	t0 := time.Date(2026, 8, 19, 10, 0, 0, 0, time.UTC)
	if _, err := db.CreateNamespace(ctx, "acme", t0); err != nil {
		t.Fatal(err)
	}
	const modulePath = "example.com/acme/atomic"
	if _, err := db.CreateModule(ctx, Module{
		Path: modulePath, Namespace: "acme", SourceKind: "registry", SourceURL: testRegistryURL,
	}, t0); err != nil {
		t.Fatal(err)
	}
	mod := "module " + modulePath + "\nskillmod 1\nsource registry \"" + testRegistryURL + "\"\n"
	zipBytes := makeZip(t, map[string]string{modulePath + "@v1.0.0/skill.mod": mod})
	if _, err := db.sql.ExecContext(ctx, `
CREATE TRIGGER reject_publish_audit
BEFORE INSERT ON audit_events WHEN NEW.action = 'publish'
BEGIN
    SELECT RAISE(ABORT, 'forced audit failure');
END;`); err != nil {
		t.Fatal(err)
	}

	handler := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: testRegistryURL, Now: func() time.Time { return t0.Add(time.Minute) }})
	failed := doRequest(handler, http.MethodPost, "/api/v1/versions", mustJSONReader(t, PublishVersionRequest{
		Module: modulePath, Version: "v1.0.0", Mod: mod, Zip: zipBytes,
	}), testBootstrap)
	if failed.Code != http.StatusInternalServerError || strings.Contains(failed.Body.String(), "forced audit failure") {
		t.Fatalf("publish failure response: status=%d body=%s", failed.Code, failed.Body.String())
	}
	if _, err := db.GetVersion(ctx, modulePath, "v1.0.0"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("failed publish left a version: %v", err)
	}
	moduleAfter, err := db.GetModule(ctx, modulePath)
	if err != nil {
		t.Fatal(err)
	}
	if !moduleAfter.UpdatedAt.Equal(t0) {
		t.Fatalf("failed publish changed module updated_at to %s", moduleAfter.UpdatedAt)
	}
	var artifacts, versions, audits int
	if err := db.sql.QueryRowContext(ctx, `SELECT (SELECT count(*) FROM artifacts), (SELECT count(*) FROM versions), (SELECT count(*) FROM audit_events)`).Scan(&artifacts, &versions, &audits); err != nil {
		t.Fatal(err)
	}
	if artifacts != 0 || versions != 0 || audits != 0 {
		t.Fatalf("failed publish leaked rows: artifacts=%d versions=%d audits=%d", artifacts, versions, audits)
	}

	if _, err := db.sql.ExecContext(ctx, `DROP TRIGGER reject_publish_audit`); err != nil {
		t.Fatal(err)
	}
	succeeded := doRequest(handler, http.MethodPost, "/api/v1/versions", mustJSONReader(t, PublishVersionRequest{
		Module: modulePath, Version: "v1.0.0", Mod: mod, Zip: zipBytes,
	}), testBootstrap)
	if succeeded.Code != http.StatusCreated {
		t.Fatalf("retry status=%d body=%s", succeeded.Code, succeeded.Body.String())
	}
}

type wireResult struct {
	status int
	header http.Header
	body   []byte
}

func wireJSON(t *testing.T, client *http.Client, method, target string, body any, token string, wantStatus int, dst any) wireResult {
	t.Helper()
	var reader io.Reader
	if body != nil {
		reader = mustJSONReader(t, body)
	}
	result := wireRequest(t, client, method, target, reader, token)
	if result.status != wantStatus {
		t.Fatalf("%s %s: status=%d want=%d body=%s", method, target, result.status, wantStatus, result.body)
	}
	if dst != nil {
		if err := json.Unmarshal(result.body, dst); err != nil {
			t.Fatalf("decode response: %v: %s", err, result.body)
		}
	}
	return result
}

func wireRequest(t *testing.T, client *http.Client, method, target string, body io.Reader, token string) wireResult {
	t.Helper()
	req, err := http.NewRequestWithContext(context.Background(), method, target, body)
	if err != nil {
		t.Fatal(err)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	response, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	data, err := io.ReadAll(response.Body)
	if err != nil {
		t.Fatal(err)
	}
	return wireResult{status: response.StatusCode, header: response.Header.Clone(), body: data}
}

func assertHEADMatchesGET(t *testing.T, client *http.Client, target, token string, private bool) {
	t.Helper()
	get := wireRequest(t, client, http.MethodGet, target, nil, token)
	head := wireRequest(t, client, http.MethodHead, target, nil, token)
	if get.status != http.StatusOK || head.status != get.status {
		t.Fatalf("GET status=%d HEAD status=%d", get.status, head.status)
	}
	if len(head.body) != 0 {
		t.Fatalf("HEAD returned %d body bytes", len(head.body))
	}
	if want := strconv.Itoa(len(get.body)); head.header.Get("Content-Length") != want {
		t.Fatalf("HEAD Content-Length=%q want=%q", head.header.Get("Content-Length"), want)
	}
	for _, key := range []string{"Content-Type", "Content-Length", "Cache-Control", "ETag"} {
		if get.header.Get(key) != head.header.Get(key) {
			t.Errorf("%s differs: GET=%q HEAD=%q", key, get.header.Get(key), head.header.Get(key))
		}
	}
	if private {
		assertWirePrivateCacheHeaders(t, head.header)
	}
}

func assertWirePrivateCacheHeaders(t *testing.T, header http.Header) {
	t.Helper()
	if got := header.Get("Cache-Control"); got != "private, no-store" {
		t.Fatalf("Cache-Control=%q", got)
	}
	if got := header.Get("Vary"); got != "Authorization" {
		t.Fatalf("Vary=%q", got)
	}
}

func mustJSONReader(t *testing.T, value any) *bytes.Reader {
	t.Helper()
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	return bytes.NewReader(data)
}

func newIPv4RegistryHTTPServer(t *testing.T, handler http.Handler) *httptest.Server {
	t.Helper()
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Skipf("loopback listeners are unavailable: %v", err)
	}
	server := &httptest.Server{Listener: listener, Config: &http.Server{Handler: handler}}
	server.Start()
	t.Cleanup(server.Close)
	return server
}
