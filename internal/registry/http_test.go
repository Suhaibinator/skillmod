package registry

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

const testBootstrap = "bootstrap-test-secret"
const testRegistryURL = "https://example.com"

func TestRegistryPublishProxyAndACL(t *testing.T) {
	now := time.Date(2026, 8, 19, 12, 0, 0, 0, time.UTC)
	db := openTestDB(t)
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: testRegistryURL, Now: func() time.Time { return now }})

	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, "", http.StatusUnauthorized, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)

	var tokenResp CreateTokenResponse
	requestJSON(t, h, http.MethodPost, "/api/v1/tokens", CreateTokenRequest{Namespace: "acme", Role: RolePublisher}, testBootstrap, http.StatusCreated, &tokenResp)
	if !strings.HasPrefix(tokenResp.Secret, "skm_") {
		t.Fatalf("unexpected token secret %q", tokenResp.Secret)
	}

	publicPath := "example.com/acme/public"
	privatePath := "example.com/acme/private"
	requestJSON(t, h, http.MethodPost, "/api/v1/modules", CreateModuleRequest{Path: publicPath, Namespace: "acme", Description: "public skills"}, tokenResp.Secret, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/modules", CreateModuleRequest{Path: privatePath, Namespace: "acme", Private: true, Description: "private skills"}, tokenResp.Secret, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/versions", PublishVersionRequest{Module: publicPath, Version: "v1.2"}, tokenResp.Secret, http.StatusBadRequest, nil)

	publicMod := "module " + publicPath + "\nskillmod 1\nsource registry \"" + testRegistryURL + "\"\nskill a ./skills/a\n"
	artifact := makeZip(t, map[string]string{
		publicPath + "@v1.2.3/skill.mod":         publicMod,
		publicPath + "@v1.2.3/skills/a/SKILL.md": "---\nname: a\ndescription: A\n---\n",
	})
	publish := PublishVersionRequest{Module: publicPath, Version: "v1.2.3", Mod: publicMod, Zip: artifact}
	var published PublishVersionResponse
	requestJSON(t, h, http.MethodPost, "/api/v1/versions", publish, tokenResp.Secret, http.StatusCreated, &published)
	if published.ContentHash == "" || !published.PublishedAt.Equal(now) {
		t.Fatalf("bad publish response: %+v", published)
	}
	infoResponse := doRequest(h, http.MethodGet, "/"+publicPath+"/@v/v1.2.3.info", nil, "")
	var publishedInfo versionInfo
	if err := json.Unmarshal(infoResponse.Body.Bytes(), &publishedInfo); err != nil {
		t.Fatal(err)
	}
	if publishedInfo.ContentHash != published.ContentHash || publishedInfo.Origin.URL != testRegistryURL {
		t.Fatalf("incomplete version info: %+v", publishedInfo)
	}
	requestJSON(t, h, http.MethodPost, "/api/v1/versions", publish, tokenResp.Secret, http.StatusConflict, nil)

	tests := []struct {
		path, contentType string
		want              []byte
	}{
		{"/" + publicPath + "/@v/list", "text/plain", []byte("v1.2.3\n")},
		{"/" + publicPath + "/@latest", "application/json", []byte(`"Version":"v1.2.3"`)},
		{"/" + publicPath + "/@v/v1.2.3.info", "application/json", []byte(`"Version":"v1.2.3"`)},
		{"/" + publicPath + "/@v/v1.2.3.mod", "text/plain", []byte("module " + publicPath)},
		{"/" + publicPath + "/@v/v1.2.3.zip", "application/zip", artifact},
	}
	for _, tc := range tests {
		t.Run(tc.path, func(t *testing.T) {
			rec := doRequest(h, http.MethodGet, tc.path, nil, "")
			if rec.Code != http.StatusOK {
				t.Fatalf("status %d: %s", rec.Code, rec.Body.String())
			}
			if !strings.HasPrefix(rec.Header().Get("Content-Type"), tc.contentType) {
				t.Fatalf("content type %q", rec.Header().Get("Content-Type"))
			}
			if !bytes.Contains(rec.Body.Bytes(), tc.want) {
				t.Fatalf("body does not contain expected bytes; got %q", rec.Body.Bytes())
			}
		})
	}
	head := doRequest(h, http.MethodHead, "/"+publicPath+"/@v/v1.2.3.zip", nil, "")
	if head.Code != http.StatusOK || head.Body.Len() != 0 || head.Header().Get("Content-Length") == "" {
		t.Fatalf("bad HEAD response: %#v", head)
	}

	privateMod := "module " + privatePath + "\nskillmod 1\nsource registry \"" + testRegistryURL + "\"\nskill private ./skills/private\n"
	privateArtifact := makeZip(t, map[string]string{privatePath + "@v1.0.0/skill.mod": privateMod, privatePath + "@v1.0.0/skills/private/SKILL.md": "---\nname: private\ndescription: Private skill\n---\n"})
	requestJSON(t, h, http.MethodPost, "/api/v1/versions", PublishVersionRequest{Module: privatePath, Version: "v1.0.0", Mod: privateMod, Zip: privateArtifact}, tokenResp.Secret, http.StatusCreated, nil)
	privateProxyPaths := []string{
		"/" + privatePath + "/@v/list",
		"/" + privatePath + "/@latest",
		"/" + privatePath + "/@v/v1.0.0.info",
		"/" + privatePath + "/@v/v1.0.0.mod",
		"/" + privatePath + "/@v/v1.0.0.zip",
	}
	for _, proxyPath := range privateProxyPaths {
		t.Run("private proxy "+proxyPath, func(t *testing.T) {
			anonymous := doRequest(h, http.MethodGet, proxyPath, nil, "")
			if anonymous.Code != http.StatusNotFound {
				t.Fatalf("anonymous private read status %d: %s", anonymous.Code, anonymous.Body.String())
			}
			assertPrivateProxyCacheHeaders(t, anonymous)

			authorized := doRequest(h, http.MethodGet, proxyPath, nil, tokenResp.Secret)
			if authorized.Code != http.StatusOK {
				t.Fatalf("authorized private read status %d: %s", authorized.Code, authorized.Body.String())
			}
			assertPrivateProxyCacheHeaders(t, authorized)
		})
	}

	var anonymousSearch SearchResponse
	requestJSON(t, h, http.MethodGet, "/api/v1/search?q=skills", nil, "", http.StatusOK, &anonymousSearch)
	if len(anonymousSearch.Results) != 1 || anonymousSearch.Results[0].Path != publicPath {
		t.Fatalf("anonymous search leaked or omitted modules: %+v", anonymousSearch)
	}
	var privateSearch SearchResponse
	requestJSON(t, h, http.MethodGet, "/api/v1/search?q=skills", nil, tokenResp.Secret, http.StatusOK, &privateSearch)
	if len(privateSearch.Results) != 2 {
		t.Fatalf("authorized search got %+v", privateSearch)
	}

	var owner, reader CreateTokenResponse
	requestJSON(t, h, http.MethodPost, "/api/v1/tokens", CreateTokenRequest{Namespace: "acme", Role: RoleOwner}, testBootstrap, http.StatusCreated, &owner)
	requestJSON(t, h, http.MethodPost, "/api/v1/tokens", CreateTokenRequest{Namespace: "acme", Role: RoleReader}, owner.Secret, http.StatusCreated, &reader)
	if got := doRequest(h, http.MethodGet, "/"+privatePath+"/@v/list", nil, reader.Secret); got.Code != http.StatusOK {
		t.Fatalf("reader token failed: %d", got.Code)
	}
	requestJSON(t, h, http.MethodDelete, "/api/v1/tokens/"+reader.ID, nil, owner.Secret, http.StatusNoContent, nil)
	if got := doRequest(h, http.MethodGet, "/"+privatePath+"/@v/list", nil, reader.Secret); got.Code != http.StatusNotFound {
		t.Fatalf("revoked reader token status %d", got.Code)
	}
}

func assertPrivateProxyCacheHeaders(t *testing.T, response *httptest.ResponseRecorder) {
	t.Helper()
	if got := response.Header().Get("Cache-Control"); got != "private, no-store" {
		t.Fatalf("private response Cache-Control = %q", got)
	}
	if got := response.Header().Get("Vary"); got != "Authorization" {
		t.Fatalf("private response Vary = %q", got)
	}
}

func TestLatestVersionPrefersRelease(t *testing.T) {
	versions := []Version{{Version: "v1.2.0"}, {Version: "v1.3.0-beta.1"}, {Version: "v1.1.0"}}
	if got := latestVersion(versions); got != "v1.2.0" {
		t.Fatalf("latestVersion = %q", got)
	}
	if got := latestVersion(versions[1:2]); got != "v1.3.0-beta.1" {
		t.Fatalf("prerelease-only latestVersion = %q", got)
	}
}

func TestSearchUsesSemanticLatestInsteadOfPublishOrder(t *testing.T) {
	ctx := context.Background()
	now := time.Date(2026, 8, 19, 12, 0, 0, 0, time.UTC)
	db := openTestDB(t)
	if _, err := db.CreateNamespace(ctx, "acme", now); err != nil {
		t.Fatal(err)
	}
	const modulePath = "example.com/acme/search-order"
	if _, err := db.CreateModule(ctx, Module{Path: modulePath, Namespace: "acme", SourceKind: "registry", SourceURL: testRegistryURL}, now); err != nil {
		t.Fatal(err)
	}
	for index, version := range []string{"v1.10.0", "v1.2.0", "v1.11.0-rc.1"} {
		if err := db.PublishVersion(ctx, Version{
			ModulePath: modulePath, Version: version, Zip: []byte(version),
			Info: []byte(`{}`), Mod: []byte("module " + modulePath + "\n"), ContentHash: "h1:" + version,
		}, now.Add(time.Duration(index)*time.Minute)); err != nil {
			t.Fatal(err)
		}
	}
	results, err := db.Search(ctx, "search-order", nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 1 || results[0].Latest != "v1.10.0" {
		t.Fatalf("search results = %+v, want stable semantic latest v1.10.0", results)
	}
}

func TestCanonicalRegistryModuleIdentity(t *testing.T) {
	db := openTestDB(t)
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: "https://skills.example.com/modules/"})
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/modules", CreateModuleRequest{Path: "skills.example.com/other/review", Namespace: "acme"}, testBootstrap, http.StatusBadRequest, nil)
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/modules", CreateModuleRequest{Path: "skills.example.com/modules/acme/review", Namespace: "acme", SourceURL: "https://other.example.com"}, testBootstrap, http.StatusBadRequest, nil)
	var created Module
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/modules", CreateModuleRequest{Path: "skills.example.com/modules/acme/review", Namespace: "acme"}, testBootstrap, http.StatusCreated, &created)
	if created.SourceURL != "https://skills.example.com/modules" {
		t.Fatalf("canonical source = %q", created.SourceURL)
	}

	noIdentity := NewHandler(openTestDB(t), Config{BootstrapToken: testBootstrap})
	requestJSON(t, noIdentity, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, noIdentity, http.MethodPost, "/api/v1/modules", CreateModuleRequest{Path: "example.com/acme/review", Namespace: "acme"}, testBootstrap, http.StatusServiceUnavailable, nil)
}

func TestRegistryServesConfiguredBasePath(t *testing.T) {
	db := openTestDB(t)
	const registryURL = "https://example.com/modules"
	const modulePath = "example.com/modules/acme/skills"
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: registryURL})
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/modules", CreateModuleRequest{
		Path: modulePath, Namespace: "acme", SourceKind: "registry", SourceURL: registryURL,
	}, testBootstrap, http.StatusCreated, nil)
	mod := "module " + modulePath + "\nskillmod 1\nsource registry \"" + registryURL + "\"\n"
	requestJSON(t, h, http.MethodPost, "/modules/api/v1/versions", PublishVersionRequest{
		Module: modulePath, Version: "v1.0.0", Mod: mod,
		Zip: makeZip(t, map[string]string{modulePath + "@v1.0.0/skill.mod": mod}),
	}, testBootstrap, http.StatusCreated, nil)

	if got := doRequest(h, http.MethodGet, "/modules/"+modulePath+"/@v/list", nil, ""); got.Code != http.StatusOK || got.Body.String() != "v1.0.0\n" {
		t.Fatalf("prefixed proxy response: status=%d body=%q", got.Code, got.Body.String())
	}
	for _, wrongPath := range []string{
		"/api/v1/health",
		"/modulesevil/api/v1/health",
		"/" + modulePath + "/@v/list",
	} {
		if got := doRequest(h, http.MethodGet, wrongPath, nil, ""); got.Code != http.StatusNotFound {
			t.Fatalf("path outside configured mount %q returned %d", wrongPath, got.Code)
		}
	}
}

func TestPublishValidationRejectsManifestAndSkillMismatch(t *testing.T) {
	m := Module{Path: "example.com/acme/skills", Namespace: "acme", SourceKind: "registry", SourceURL: testRegistryURL}
	cfg := Config{RegistryURL: testRegistryURL}.withDefaults()
	tests := []struct {
		name, mod string
		files     map[string]string
		contains  string
	}{
		{name: "module identity", mod: "module example.com/acme/other\nskillmod 1\nsource registry \"https://example.com\"\n", contains: "declares module"},
		{name: "source identity", mod: "module example.com/acme/skills\nskillmod 1\nsource registry \"https://other.example\"\n", contains: "canonical registry"},
		{name: "missing export", mod: "module example.com/acme/skills\nskillmod 1\nsource registry \"https://example.com\"\nskill review ./skills/review\n", contains: "has no"},
		{name: "frontmatter name", mod: "module example.com/acme/skills\nskillmod 1\nsource registry \"https://example.com\"\nskill review ./skills/review\n", files: map[string]string{"skills/review/SKILL.md": "---\nname: wrong\ndescription: Wrong\n---\n"}, contains: "does not match"},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			files := map[string]string{m.Path + "@v1.0.0/skill.mod": tc.mod}
			for name, data := range tc.files {
				files[m.Path+"@v1.0.0/"+name] = data
			}
			_, err := validateModuleArtifact(m, "v1.0.0", []byte(tc.mod), makeZip(t, files), cfg)
			if err == nil || !strings.Contains(err.Error(), tc.contains) {
				t.Fatalf("error = %v, want %q", err, tc.contains)
			}
		})
	}
}

func TestConcurrentPublishIsImmutable(t *testing.T) {
	db := openTestDB(t)
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: testRegistryURL})
	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/modules", CreateModuleRequest{Path: "example.com/acme/concurrent", Namespace: "acme"}, testBootstrap, http.StatusCreated, nil)
	mod := "module example.com/acme/concurrent\nskillmod 1\nsource registry \"" + testRegistryURL + "\"\n"
	body, err := json.Marshal(PublishVersionRequest{
		Module: "example.com/acme/concurrent", Version: "v1.0.0", Mod: mod,
		Zip: makeZip(t, map[string]string{"example.com/acme/concurrent@v1.0.0/skill.mod": mod}),
	})
	if err != nil {
		t.Fatal(err)
	}
	const publishers = 8
	statuses := make(chan int, publishers)
	var wg sync.WaitGroup
	for range publishers {
		wg.Add(1)
		go func() {
			defer wg.Done()
			statuses <- doRequest(h, http.MethodPost, "/api/v1/versions", bytes.NewReader(body), testBootstrap).Code
		}()
	}
	wg.Wait()
	close(statuses)
	created, conflicts := 0, 0
	for status := range statuses {
		switch status {
		case http.StatusCreated:
			created++
		case http.StatusConflict:
			conflicts++
		default:
			t.Errorf("unexpected status %d", status)
		}
	}
	if created != 1 || conflicts != publishers-1 {
		t.Fatalf("created=%d conflicts=%d", created, conflicts)
	}
}

func TestGitBackedModuleRejectsDirectVersionUpload(t *testing.T) {
	db := openTestDB(t)
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, RegistryURL: testRegistryURL})
	const modulePath = "example.com/acme/git-skills"
	const sourceURL = "https://github.com/acme/git-skills.git"
	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/modules", CreateModuleRequest{
		Path: modulePath, Namespace: "acme", SourceKind: "git", SourceURL: sourceURL,
	}, testBootstrap, http.StatusCreated, nil)

	mod := "module " + modulePath + "\nskillmod 1\nsource git \"" + sourceURL + "\"\n"
	requestJSON(t, h, http.MethodPost, "/api/v1/versions", PublishVersionRequest{
		Module: modulePath, Version: "v1.0.0", Mod: mod,
		Zip: makeZip(t, map[string]string{modulePath + "@v1.0.0/skill.mod": mod}),
	}, testBootstrap, http.StatusConflict, nil)
	if _, err := db.GetVersion(context.Background(), modulePath, "v1.0.0"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("direct upload persisted a Git-backed version: %v", err)
	}
}

func TestArchiveValidationAndBodyLimit(t *testing.T) {
	db := openTestDB(t)
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, MaxBodyBytes: 64})
	rec := doRequest(h, http.MethodPost, "/api/v1/namespaces", bytes.NewReader(bytes.Repeat([]byte("x"), 65)), testBootstrap)
	if rec.Code != http.StatusRequestEntityTooLarge && rec.Code != http.StatusBadRequest {
		t.Fatalf("oversize status %d", rec.Code)
	}

	m := Module{Path: "example.com/acme/skills", Namespace: "acme", SourceKind: "registry", SourceURL: testRegistryURL}
	if _, err := validateModuleArtifact(m, "v1.0.0", []byte("bad"), makeZip(t, map[string]string{"../escape": "bad"}), Config{}.withDefaults()); err == nil {
		t.Fatal("unsafe archive accepted")
	}
	if _, err := validateModuleArtifact(m, "v1.0.0", []byte("bad"), []byte("not zip"), Config{}.withDefaults()); err == nil {
		t.Fatal("invalid archive accepted")
	}
}

func TestBackupAndReopen(t *testing.T) {
	db := openTestDB(t)
	if _, err := db.CreateNamespace(context.Background(), "acme", time.Now()); err != nil {
		t.Fatal(err)
	}
	destination := filepath.Join(t.TempDir(), "backup.db")
	if err := db.Backup(context.Background(), destination); err != nil {
		t.Fatal(err)
	}
	if err := db.Backup(context.Background(), destination); err == nil {
		t.Fatal("backup overwrote existing file")
	}
	backup, err := OpenDB(destination)
	if err != nil {
		t.Fatal(err)
	}
	defer backup.Close()
	nss, err := backup.ListNamespaces(context.Background())
	if err != nil || len(nss) != 1 || nss[0].Name != "acme" {
		t.Fatalf("bad backup: %+v, %v", nss, err)
	}
}

func TestProxyPathEscapingAndSourceURL(t *testing.T) {
	escaped, err := moduleEscapePath("example.com/Acme/Skill")
	if err != nil {
		t.Fatal(err)
	}
	got, op, version, ok := parseProxyPath("/" + escaped + "/@v/v1.0.0.mod")
	if !ok || got != "example.com/Acme/Skill" || op != "mod" || version != "v1.0.0" {
		t.Fatalf("parse = %q %q %q %v", got, op, version, ok)
	}
	for _, raw := range []string{"http://github.com/acme/repo", "https://127.0.0.1/repo", "https://localhost/repo", "https://user@example.com/repo"} {
		if err := validatePublicHTTPS(raw); err == nil {
			t.Errorf("accepted %q", raw)
		}
	}
	if err := validatePublicHTTPS("https://github.com/acme/repo"); err != nil {
		t.Fatal(err)
	}
}

type fakeOIDCProvider struct {
	issuer                            string
	state, nonce, verifier, challenge string
}

func (p *fakeOIDCProvider) Issuer() string { return p.issuer }
func (p *fakeOIDCProvider) AuthorizationURL(_ context.Context, state, nonce, challenge, redirectURI string) (string, error) {
	p.state, p.nonce, p.challenge = state, nonce, challenge
	return "https://login.example.test/authorize?state=" + url.QueryEscape(state), nil
}
func (p *fakeOIDCProvider) Exchange(_ context.Context, code, verifier, nonce, redirectURI string) (OIDCIdentity, error) {
	p.verifier = verifier
	if code != "valid-code" || nonce != p.nonce || redirectURI != "http://127.0.0.1:8787/api/v1/auth/oidc/callback" {
		return OIDCIdentity{}, io.ErrUnexpectedEOF
	}
	return OIDCIdentity{Issuer: p.issuer, Subject: "subject-1", Email: "dev@example.com", EmailVerified: true}, nil
}

func TestOIDCGrantLoginAndReplayProtection(t *testing.T) {
	now := time.Date(2026, 8, 19, 12, 0, 0, 0, time.UTC)
	db := openTestDB(t)
	provider := &fakeOIDCProvider{issuer: "https://issuer.example.test"}
	h := NewHandler(db, Config{BootstrapToken: testBootstrap, Now: func() time.Time { return now }, OIDC: &OIDCConfig{PublicURL: "http://127.0.0.1:8787"}, OIDCProvider: provider})
	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	requestJSON(t, h, http.MethodPost, "/api/v1/auth/oidc/grants", CreateOIDCGrantRequest{Namespace: "acme", Email: "DEV@example.com", Role: RolePublisher}, testBootstrap, http.StatusCreated, nil)

	login := doRequest(h, http.MethodGet, "/api/v1/auth/oidc/login?namespace=acme", nil, "")
	if login.Code != http.StatusFound || provider.state == "" || provider.nonce == "" || provider.challenge == "" {
		t.Fatalf("bad login: %d %#v", login.Code, provider)
	}
	callbackPath := "/api/v1/auth/oidc/callback?state=" + url.QueryEscape(provider.state) + "&code=valid-code"
	var token CreateTokenResponse
	requestJSON(t, h, http.MethodGet, callbackPath, nil, "", http.StatusOK, &token)
	if token.Role != RolePublisher || token.Namespace != "acme" || token.Secret == "" || provider.verifier == "" {
		t.Fatalf("bad callback token: %+v", token)
	}
	requestJSON(t, h, http.MethodGet, callbackPath, nil, "", http.StatusUnauthorized, nil)
}

func TestOIDCLoginSessionsAreBoundedAndExpire(t *testing.T) {
	now := time.Date(2026, 8, 19, 12, 0, 0, 0, time.UTC)
	db := openTestDB(t)
	provider := &fakeOIDCProvider{issuer: "https://issuer.example.test"}
	h := NewHandler(db, Config{
		BootstrapToken: testBootstrap,
		Now:            func() time.Time { return now },
		OIDC:           &OIDCConfig{PublicURL: "http://127.0.0.1:8787"},
		OIDCProvider:   provider,
	})
	requestJSON(t, h, http.MethodPost, "/api/v1/namespaces", CreateNamespaceRequest{Name: "acme"}, testBootstrap, http.StatusCreated, nil)
	for index := 0; index < maxOIDCSessionsPerNamespace; index++ {
		response := doRequest(h, http.MethodGet, "/api/v1/auth/oidc/login?namespace=acme", nil, "")
		if response.Code != http.StatusFound {
			t.Fatalf("login %d status = %d: %s", index, response.Code, response.Body.String())
		}
	}
	limited := doRequest(h, http.MethodGet, "/api/v1/auth/oidc/login?namespace=acme", nil, "")
	if limited.Code != http.StatusTooManyRequests || limited.Header().Get("Retry-After") == "" {
		t.Fatalf("bounded login status = %d headers=%v body=%s", limited.Code, limited.Header(), limited.Body.String())
	}
	var count int
	if err := db.sql.QueryRow(`SELECT count(*) FROM oidc_sessions`).Scan(&count); err != nil {
		t.Fatal(err)
	}
	if count != maxOIDCSessionsPerNamespace {
		t.Fatalf("OIDC session rows = %d, want %d", count, maxOIDCSessionsPerNamespace)
	}

	now = now.Add(oidcSessionLifetime + time.Second)
	afterExpiry := doRequest(h, http.MethodGet, "/api/v1/auth/oidc/login?namespace=acme", nil, "")
	if afterExpiry.Code != http.StatusFound {
		t.Fatalf("login after expiry status = %d: %s", afterExpiry.Code, afterExpiry.Body.String())
	}
	if err := db.sql.QueryRow(`SELECT count(*) FROM oidc_sessions`).Scan(&count); err != nil {
		t.Fatal(err)
	}
	if count != 1 {
		t.Fatalf("expired OIDC sessions were not pruned: %d rows", count)
	}
}

func openTestDB(t *testing.T) *DB {
	t.Helper()
	db, err := OpenDB(filepath.Join(t.TempDir(), "registry.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := db.Close(); err != nil {
			t.Error(err)
		}
	})
	return db
}

func requestJSON(t *testing.T, h http.Handler, method, target string, body any, token string, wantStatus int, dst any) {
	t.Helper()
	var r io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		r = bytes.NewReader(data)
	}
	rec := doRequest(h, method, target, r, token)
	if rec.Code != wantStatus {
		t.Fatalf("%s %s: status %d, want %d: %s", method, target, rec.Code, wantStatus, rec.Body.String())
	}
	if dst != nil {
		if err := json.Unmarshal(rec.Body.Bytes(), dst); err != nil {
			t.Fatalf("decode response: %v: %s", err, rec.Body.String())
		}
	}
}

func doRequest(h http.Handler, method, target string, body io.Reader, token string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, body)
	ctx, cancel := context.WithTimeout(req.Context(), 5*time.Second)
	defer cancel()
	req = req.WithContext(ctx)
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	return rec
}

func makeZip(t *testing.T, files map[string]string) []byte {
	t.Helper()
	var b bytes.Buffer
	zw := zip.NewWriter(&b)
	for name, content := range files {
		w, err := zw.Create(name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := io.WriteString(w, content); err != nil {
			t.Fatal(err)
		}
	}
	if err := zw.Close(); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}

func moduleEscapePath(v string) (string, error) {
	// Kept local so the integration test documents the proxy wire form without
	// coupling production parsing to the test's construction.
	var b strings.Builder
	for _, r := range v {
		if r >= 'A' && r <= 'Z' {
			b.WriteByte('!')
			b.WriteRune(r - 'A' + 'a')
		} else {
			b.WriteRune(r)
		}
	}
	return b.String(), nil
}
