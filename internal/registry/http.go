package registry

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"sort"
	"strings"
	"time"

	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type Handler struct {
	db        *DB
	config    Config
	mountPath string
	oidc      OIDCProvider
	oidcErr   error
}

func NewHandler(db *DB, config Config) http.Handler {
	config = config.withDefaults()
	h := &Handler{db: db, config: config, oidc: config.OIDCProvider}
	if canonical, err := canonicalRegistryURL(config.RegistryURL); err == nil {
		parsed, _ := url.Parse(canonical)
		h.mountPath = strings.TrimRight(parsed.Path, "/")
	}
	if h.oidc == nil && config.OIDC != nil {
		h.oidc, h.oidcErr = newDiscoveryOIDCProvider(*config.OIDC)
	}
	if h.oidc != nil && (config.OIDC == nil || strings.TrimSpace(config.OIDC.PublicURL) == "") {
		h.oidcErr = errors.New("OIDC public URL is required")
	}
	return h
}

type ErrorResponse struct {
	Error string `json:"error"`
}

type CreateNamespaceRequest struct {
	Name string `json:"name"`
}

type CreateModuleRequest struct {
	Path        string `json:"path"`
	Namespace   string `json:"namespace"`
	Private     bool   `json:"private"`
	Description string `json:"description,omitempty"`
	SourceKind  string `json:"source_kind,omitempty"`
	SourceURL   string `json:"source_url,omitempty"`
}

// PublishVersionRequest is the JSON wire type used by skillmod clients. Zip is
// standard base64 in JSON; Mod is UTF-8 skill.mod content.
type PublishVersionRequest struct {
	Module         string `json:"module"`
	Version        string `json:"version"`
	Mod            string `json:"mod"`
	Zip            []byte `json:"zip"`
	SourceRevision string `json:"source_revision,omitempty"`
}

type PublishVersionResponse struct {
	Module      string    `json:"module"`
	Version     string    `json:"version"`
	PublishedAt time.Time `json:"published_at"`
	ContentHash string    `json:"content_hash"`
}

type SearchResponse struct {
	Results []SearchResult `json:"results"`
}

type CreateTokenRequest struct {
	Namespace string `json:"namespace,omitempty"`
	Role      Role   `json:"role"`
}

type CreateTokenResponse struct {
	Token
	Secret string `json:"secret"`
}

type CreateIngestRequest struct {
	Namespace string `json:"namespace"`
	Module    string `json:"module"`
	Version   string `json:"version"`
	SourceURL string `json:"source_url"`
}

type CreateOIDCGrantRequest struct {
	Namespace string `json:"namespace"`
	Subject   string `json:"subject,omitempty"`
	Email     string `json:"email,omitempty"`
	Role      Role   `json:"role"`
}

type versionInfo struct {
	Version     string        `json:"Version"`
	Time        time.Time     `json:"Time"`
	Revision    string        `json:"Revision,omitempty"`
	ContentHash string        `json:"ContentHash"`
	Origin      versionOrigin `json:"Origin,omitempty"`
}

type versionOrigin struct {
	VCS  string `json:"VCS,omitempty"`
	URL  string `json:"URL,omitempty"`
	Hash string `json:"Hash,omitempty"`
}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("X-Content-Type-Options", "nosniff")
	if h.mountPath != "" {
		if r.URL.Path != h.mountPath && !strings.HasPrefix(r.URL.Path, h.mountPath+"/") {
			writeError(w, http.StatusNotFound, "not found")
			return
		}
		requestCopy := r.Clone(r.Context())
		urlCopy := *r.URL
		urlCopy.Path = strings.TrimPrefix(r.URL.Path, h.mountPath)
		if urlCopy.Path == "" {
			urlCopy.Path = "/"
		}
		if r.URL.RawPath != "" {
			escapedMount := (&url.URL{Path: h.mountPath}).EscapedPath()
			switch {
			case r.URL.RawPath == escapedMount:
				urlCopy.RawPath = "/"
			case strings.HasPrefix(r.URL.RawPath, escapedMount+"/"):
				urlCopy.RawPath = strings.TrimPrefix(r.URL.RawPath, escapedMount)
			default:
				// RawPath is only a presentation hint. Recompute it from the
				// already boundary-checked decoded path if the prefix spelling
				// differs (for example in percent-escape casing).
				urlCopy.RawPath = ""
			}
		}
		requestCopy.URL = &urlCopy
		r = requestCopy
	}
	if strings.HasPrefix(r.URL.Path, "/api/v1/") || r.URL.Path == "/api/v1" {
		h.serveAPI(w, r)
		return
	}
	h.serveProxy(w, r)
}

func (h *Handler) serveAPI(w http.ResponseWriter, r *http.Request) {
	p := strings.TrimSuffix(r.URL.Path, "/")
	switch {
	case p == "/api/v1/health" && r.Method == http.MethodGet:
		if err := h.db.Ping(r.Context()); err != nil {
			writeError(w, http.StatusServiceUnavailable, "database unavailable")
			return
		}
		oidcStatus := "disabled"
		if h.oidcErr != nil {
			oidcStatus = "misconfigured"
		} else if h.oidc != nil {
			oidcStatus = "enabled"
		}
		writeJSON(w, http.StatusOK, map[string]string{"status": "ok", "oidc": oidcStatus})
	case p == "/api/v1/auth/oidc/login" && r.Method == http.MethodGet:
		h.oidcLogin(w, r)
	case p == "/api/v1/auth/oidc/callback" && r.Method == http.MethodGet:
		h.oidcCallback(w, r)
	case p == "/api/v1/auth/oidc/grants" && r.Method == http.MethodPost:
		h.createOIDCGrant(w, r)
	case p == "/api/v1/namespaces" && r.Method == http.MethodGet:
		if _, ok := h.require(r, "", RoleOwner); !ok {
			writeError(w, http.StatusUnauthorized, "owner token required")
			return
		}
		items, err := h.db.ListNamespaces(r.Context())
		if err != nil {
			h.internal(w, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"namespaces": items})
	case p == "/api/v1/namespaces" && r.Method == http.MethodPost:
		h.createNamespace(w, r)
	case p == "/api/v1/tokens" && r.Method == http.MethodPost:
		h.createToken(w, r)
	case strings.HasPrefix(p, "/api/v1/tokens/") && r.Method == http.MethodDelete:
		h.revokeToken(w, r, strings.TrimPrefix(p, "/api/v1/tokens/"))
	case p == "/api/v1/modules" && r.Method == http.MethodPost:
		h.createModule(w, r)
	case p == "/api/v1/versions" && r.Method == http.MethodPost:
		h.publishVersion(w, r)
	case p == "/api/v1/search" && r.Method == http.MethodGet:
		h.search(w, r)
	case p == "/api/v1/ingest" && r.Method == http.MethodPost:
		h.createIngest(w, r)
	case strings.HasPrefix(p, "/api/v1/jobs/") && r.Method == http.MethodGet:
		h.getJob(w, r, strings.TrimPrefix(p, "/api/v1/jobs/"))
	default:
		if isKnownAPIPath(p) {
			w.Header().Set("Allow", allowedMethods(p))
			writeError(w, http.StatusMethodNotAllowed, "method not allowed")
		} else {
			writeError(w, http.StatusNotFound, "not found")
		}
	}
}

func (h *Handler) createNamespace(w http.ResponseWriter, r *http.Request) {
	if _, ok := h.require(r, "", RoleOwner); !ok {
		writeError(w, http.StatusUnauthorized, "owner token required")
		return
	}
	var req CreateNamespaceRequest
	if !h.decode(w, r, &req) {
		return
	}
	if err := validateNamespace(req.Name); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	ns, err := h.db.CreateNamespace(r.Context(), req.Name, h.config.Now())
	if errors.Is(err, ErrConflict) {
		writeError(w, http.StatusConflict, "namespace already exists")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusCreated, ns)
}

func (h *Handler) createToken(w http.ResponseWriter, r *http.Request) {
	var req CreateTokenRequest
	if !h.decode(w, r, &req) {
		return
	}
	if req.Role != RoleReader && req.Role != RolePublisher && req.Role != RoleOwner {
		writeError(w, http.StatusBadRequest, "role must be reader, publisher, or owner")
		return
	}
	if req.Namespace != "" {
		if err := validateNamespace(req.Namespace); err != nil {
			writeError(w, http.StatusBadRequest, err.Error())
			return
		}
	}
	principal, ok := h.require(r, req.Namespace, RoleOwner)
	if !ok || (req.Namespace == "" && !principal.Bootstrap && principal.Token.Namespace != "") {
		writeError(w, http.StatusForbidden, "namespace owner token required")
		return
	}
	t, raw, err := h.db.CreateToken(r.Context(), req.Namespace, req.Role, h.config.Now())
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusCreated, CreateTokenResponse{Token: t, Secret: raw})
}

func (h *Handler) revokeToken(w http.ResponseWriter, r *http.Request, id string) {
	if !validID(id) {
		writeError(w, http.StatusBadRequest, "invalid token id")
		return
	}
	raw := bearer(r)
	bootstrap := h.config.BootstrapToken != "" && subtle.ConstantTimeCompare([]byte(raw), []byte(h.config.BootstrapToken)) == 1
	caller, authErr := h.db.Authenticate(r.Context(), raw)
	if !bootstrap && authErr != nil {
		writeError(w, http.StatusForbidden, "owner token required")
		return
	}
	target, err := h.db.GetActiveToken(r.Context(), id)
	if errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "token not found")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	if !bootstrap && (roleLevel(caller.Role) < roleLevel(RoleOwner) || (caller.Namespace != "" && caller.Namespace != target.Namespace)) {
		writeError(w, http.StatusForbidden, "owner token required")
		return
	}
	if err := h.db.RevokeToken(r.Context(), id, h.config.Now()); errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "token not found")
		return
	} else if err != nil {
		h.internal(w, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (h *Handler) createModule(w http.ResponseWriter, r *http.Request) {
	var req CreateModuleRequest
	if !h.decode(w, r, &req) {
		return
	}
	if err := module.CheckPath(req.Path); err != nil {
		writeError(w, http.StatusBadRequest, "invalid module path: "+err.Error())
		return
	}
	if err := validateNamespace(req.Namespace); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if req.SourceKind == "" {
		req.SourceKind = "registry"
	}
	if req.SourceKind != "registry" && req.SourceKind != "git" {
		writeError(w, http.StatusBadRequest, "source_kind must be registry or git")
		return
	}
	if _, err := canonicalRegistryURL(h.config.RegistryURL); err != nil {
		writeError(w, http.StatusServiceUnavailable, err.Error())
		return
	}
	if err := validateRegistryModuleIdentity(h.config, req.Path, req.Namespace); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if req.SourceKind == "git" {
		if err := validatePublicHTTPS(req.SourceURL); err != nil {
			writeError(w, http.StatusBadRequest, err.Error())
			return
		}
	} else {
		canonical, err := canonicalRegistryURL(h.config.RegistryURL)
		if err != nil {
			writeError(w, http.StatusServiceUnavailable, err.Error())
			return
		}
		if req.SourceURL != "" && strings.TrimRight(req.SourceURL, "/") != canonical {
			writeError(w, http.StatusBadRequest, "registry source_url must match the canonical registry URL")
			return
		}
		req.SourceURL = canonical
	}
	if _, ok := h.require(r, req.Namespace, RolePublisher); !ok {
		writeError(w, http.StatusForbidden, "publisher token required")
		return
	}
	m, err := h.db.CreateModule(r.Context(), Module{Path: req.Path, Namespace: req.Namespace, Private: req.Private, Description: req.Description, SourceKind: req.SourceKind, SourceURL: req.SourceURL}, h.config.Now())
	if errors.Is(err, ErrConflict) {
		writeError(w, http.StatusConflict, "module already exists")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusCreated, m)
}

func (h *Handler) publishVersion(w http.ResponseWriter, r *http.Request) {
	var req PublishVersionRequest
	if !h.decode(w, r, &req) {
		return
	}
	if err := module.Check(req.Module, req.Version); err != nil {
		writeError(w, http.StatusBadRequest, "invalid module version: "+err.Error())
		return
	}
	if semver.Canonical(req.Version) != req.Version {
		writeError(w, http.StatusBadRequest, "module version must use canonical semantic-version formatting")
		return
	}
	m, err := h.db.GetModule(r.Context(), req.Module)
	if errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "module not found")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	if _, ok := h.require(r, m.Namespace, RolePublisher); !ok {
		writeError(w, http.StatusForbidden, "publisher token required")
		return
	}
	if m.SourceKind == "git" {
		writeError(w, http.StatusConflict, "Git-backed modules must be published through /api/v1/ingest")
		return
	}
	if int64(len(req.Zip)) > h.config.MaxArtifactBytes {
		writeError(w, http.StatusRequestEntityTooLarge, "artifact exceeds compressed size limit")
		return
	}
	if len(req.Zip) == 0 || strings.TrimSpace(req.Mod) == "" {
		writeError(w, http.StatusBadRequest, "mod and zip are required")
		return
	}
	contentHash, err := validateModuleArtifact(m, req.Version, []byte(req.Mod), req.Zip, h.config)
	if err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	now := h.config.Now().UTC()
	info := versionInfo{Version: req.Version, Time: now, Revision: req.SourceRevision, ContentHash: contentHash}
	if m.SourceKind == "git" {
		info.Origin = versionOrigin{VCS: "git", URL: m.SourceURL, Hash: req.SourceRevision}
	} else {
		info.Origin = versionOrigin{URL: m.SourceURL}
	}
	infoBytes, err := json.Marshal(info)
	if err != nil {
		h.internal(w, err)
		return
	}
	v := Version{ModulePath: req.Module, Version: req.Version, PublishedAt: now, Info: infoBytes, Mod: []byte(req.Mod), Zip: req.Zip, ContentHash: contentHash, SourceRevision: req.SourceRevision}
	if err := h.db.PublishVersion(r.Context(), v, now); errors.Is(err, ErrConflict) {
		writeError(w, http.StatusConflict, "version is immutable and already exists")
		return
	} else if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusCreated, PublishVersionResponse{Module: req.Module, Version: req.Version, PublishedAt: now, ContentHash: v.ContentHash})
}

func (h *Handler) search(w http.ResponseWriter, r *http.Request) {
	q := strings.TrimSpace(r.URL.Query().Get("q"))
	if len(q) > 200 {
		writeError(w, http.StatusBadRequest, "query is too long")
		return
	}
	raw := bearer(r)
	bootstrap := h.config.BootstrapToken != "" && subtle.ConstantTimeCompare([]byte(raw), []byte(h.config.BootstrapToken)) == 1
	token, _ := h.db.Authenticate(r.Context(), raw)
	results, err := h.db.Search(r.Context(), q, func(m Module) bool {
		return bootstrap || (roleLevel(token.Role) >= roleLevel(RoleReader) && (token.Namespace == "" || token.Namespace == m.Namespace))
	})
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusOK, SearchResponse{Results: results})
}

func (h *Handler) createIngest(w http.ResponseWriter, r *http.Request) {
	var req CreateIngestRequest
	if !h.decode(w, r, &req) {
		return
	}
	if err := validateNamespace(req.Namespace); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if err := module.Check(req.Module, req.Version); err != nil {
		writeError(w, http.StatusBadRequest, "invalid module version: "+err.Error())
		return
	}
	if semver.Canonical(req.Version) != req.Version {
		writeError(w, http.StatusBadRequest, "module version must use canonical semantic-version formatting")
		return
	}
	if err := validatePublicHTTPS(req.SourceURL); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	m, err := h.db.GetModule(r.Context(), req.Module)
	if errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "module not found")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	if m.Namespace != req.Namespace || m.SourceKind != "git" || strings.TrimRight(m.SourceURL, "/") != strings.TrimRight(req.SourceURL, "/") {
		writeError(w, http.StatusConflict, "ingest job must match an existing Git module's namespace and source URL")
		return
	}
	if _, ok := h.require(r, req.Namespace, RolePublisher); !ok {
		writeError(w, http.StatusForbidden, "publisher token required")
		return
	}
	j, err := h.db.CreateIngestJob(r.Context(), IngestJob{Namespace: req.Namespace, ModulePath: req.Module, Version: req.Version, SourceURL: req.SourceURL}, h.config.Now())
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusAccepted, j)
}

func (h *Handler) createOIDCGrant(w http.ResponseWriter, r *http.Request) {
	if h.oidc == nil || h.oidcErr != nil {
		writeError(w, http.StatusNotImplemented, "OIDC is not configured")
		return
	}
	var req CreateOIDCGrantRequest
	if !h.decode(w, r, &req) {
		return
	}
	if err := validateNamespace(req.Namespace); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if req.Role != RoleReader && req.Role != RolePublisher && req.Role != RoleOwner {
		writeError(w, http.StatusBadRequest, "role must be reader, publisher, or owner")
		return
	}
	req.Subject = strings.TrimSpace(req.Subject)
	req.Email = strings.ToLower(strings.TrimSpace(req.Email))
	if (req.Subject == "") == (req.Email == "") {
		writeError(w, http.StatusBadRequest, "provide exactly one of subject or email")
		return
	}
	if len(req.Subject) > 255 || len(req.Email) > 320 || (req.Email != "" && (!strings.Contains(req.Email, "@") || strings.ContainsAny(req.Email, "\r\n"))) {
		writeError(w, http.StatusBadRequest, "invalid subject or email")
		return
	}
	if _, ok := h.require(r, req.Namespace, RoleOwner); !ok {
		writeError(w, http.StatusForbidden, "namespace owner token required")
		return
	}
	grant, err := h.db.CreateOIDCGrant(r.Context(), OIDCGrant{Namespace: req.Namespace, Issuer: h.oidc.Issuer(), Subject: req.Subject, Email: req.Email, Role: req.Role}, h.config.Now())
	if errors.Is(err, ErrConflict) {
		writeError(w, http.StatusConflict, "OIDC grant already exists")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusCreated, grant)
}

func (h *Handler) oidcLogin(w http.ResponseWriter, r *http.Request) {
	if h.oidcErr != nil {
		writeError(w, http.StatusServiceUnavailable, "OIDC is misconfigured")
		return
	}
	if h.oidc == nil {
		writeError(w, http.StatusNotFound, "OIDC is not configured")
		return
	}
	namespace := strings.TrimSpace(r.URL.Query().Get("namespace"))
	if err := validateNamespace(namespace); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	state, err := randomHex(32)
	if err != nil {
		h.internal(w, err)
		return
	}
	verifier, err := randomHex(32)
	if err != nil {
		h.internal(w, err)
		return
	}
	nonce, err := randomHex(24)
	if err != nil {
		h.internal(w, err)
		return
	}
	challengeHash := sha256.Sum256([]byte(verifier))
	challenge := base64.RawURLEncoding.EncodeToString(challengeHash[:])
	if err := h.db.BeginOIDCSession(r.Context(), namespace, state, verifier, nonce, h.config.Now()); err != nil {
		if errors.Is(err, ErrRateLimit) {
			w.Header().Set("Retry-After", "60")
			writeError(w, http.StatusTooManyRequests, "too many outstanding OIDC login sessions")
		} else if strings.Contains(strings.ToLower(err.Error()), "foreign key") {
			writeError(w, http.StatusNotFound, "namespace not found")
		} else {
			h.internal(w, err)
		}
		return
	}
	loginURL, err := h.oidc.AuthorizationURL(r.Context(), state, nonce, challenge, h.oidcCallbackURL())
	if err != nil {
		h.internal(w, err)
		return
	}
	w.Header().Set("Cache-Control", "no-store")
	http.Redirect(w, r, loginURL, http.StatusFound)
}

func (h *Handler) oidcCallback(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if h.oidc == nil || h.oidcErr != nil {
		writeError(w, http.StatusServiceUnavailable, "OIDC is not configured")
		return
	}
	if providerErr := strings.TrimSpace(r.URL.Query().Get("error")); providerErr != "" {
		writeError(w, http.StatusUnauthorized, "OIDC provider rejected login: "+providerErr)
		return
	}
	state, code := r.URL.Query().Get("state"), r.URL.Query().Get("code")
	if len(state) != 64 || code == "" || len(code) > 4096 {
		writeError(w, http.StatusBadRequest, "invalid OIDC callback parameters")
		return
	}
	session, err := h.db.ConsumeOIDCSession(r.Context(), state, h.config.Now())
	if errors.Is(err, ErrNotFound) || errors.Is(err, ErrForbidden) {
		writeError(w, http.StatusUnauthorized, "OIDC session is invalid, expired, or already used")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	identity, err := h.oidc.Exchange(r.Context(), code, session.Verifier, session.Nonce, h.oidcCallbackURL())
	if err != nil {
		writeError(w, http.StatusUnauthorized, "OIDC authentication failed")
		return
	}
	if identity.Issuer != h.oidc.Issuer() || identity.Subject == "" {
		writeError(w, http.StatusUnauthorized, "OIDC identity is invalid")
		return
	}
	role, err := h.db.AuthorizeOIDCIdentity(r.Context(), session.Namespace, identity, h.config.Now())
	if errors.Is(err, ErrForbidden) {
		writeError(w, http.StatusForbidden, "OIDC identity has no grant for this namespace")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	t, secret, err := h.db.CreateToken(r.Context(), session.Namespace, role, h.config.Now())
	if err != nil {
		h.internal(w, err)
		return
	}
	writeJSON(w, http.StatusOK, CreateTokenResponse{Token: t, Secret: secret})
}

func (h *Handler) oidcCallbackURL() string {
	return strings.TrimSuffix(h.config.OIDC.PublicURL, "/") + "/api/v1/auth/oidc/callback"
}

func (h *Handler) getJob(w http.ResponseWriter, r *http.Request, id string) {
	if !validID(id) {
		writeError(w, http.StatusBadRequest, "invalid job id")
		return
	}
	j, err := h.db.GetIngestJob(r.Context(), id)
	if errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "job not found")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	if _, ok := h.require(r, j.Namespace, RoleReader); !ok {
		writeError(w, http.StatusForbidden, "reader token required")
		return
	}
	writeJSON(w, http.StatusOK, j)
}

func (h *Handler) serveProxy(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		writeError(w, http.StatusMethodNotAllowed, "method not allowed")
		return
	}
	modulePath, operation, version, ok := parseProxyPath(r.URL.EscapedPath())
	if !ok {
		writeError(w, http.StatusNotFound, "not found")
		return
	}
	m, err := h.db.GetModule(r.Context(), modulePath)
	if errors.Is(err, ErrNotFound) {
		writeError(w, http.StatusNotFound, "module not found")
		return
	}
	if err != nil {
		h.internal(w, err)
		return
	}
	if m.Private {
		// Set authorization-dependent cache metadata before checking the token.
		// Unauthorized private modules deliberately look missing, and that 404
		// must never poison a shared cache for an authorized request.
		w.Header().Set("Cache-Control", "private, no-store")
		w.Header().Set("Vary", "Authorization")
		if !h.authorizedRaw(r.Context(), bearer(r), m.Namespace, RoleReader) {
			writeError(w, http.StatusNotFound, "module not found")
			return
		}
	}
	switch operation {
	case "list":
		versions, err := h.db.ListVersions(r.Context(), modulePath)
		if err != nil {
			h.internal(w, err)
			return
		}
		sort.Slice(versions, func(i, j int) bool { return semver.Compare(versions[i].Version, versions[j].Version) < 0 })
		var b strings.Builder
		for _, v := range versions {
			b.WriteString(v.Version)
			b.WriteByte('\n')
		}
		writeProxy(w, r, http.StatusOK, "text/plain; charset=utf-8", []byte(b.String()), false)
	case "latest":
		versions, err := h.db.ListVersions(r.Context(), modulePath)
		if err != nil {
			h.internal(w, err)
			return
		}
		if len(versions) == 0 {
			writeError(w, http.StatusNotFound, "no versions")
			return
		}
		v, err := h.db.GetVersion(r.Context(), modulePath, latestVersion(versions))
		if err != nil {
			h.internal(w, err)
			return
		}
		writeProxy(w, r, http.StatusOK, "application/json", v.Info, false)
	case "info", "mod", "zip":
		v, err := h.db.GetVersion(r.Context(), modulePath, version)
		if errors.Is(err, ErrNotFound) {
			writeError(w, http.StatusNotFound, "version not found")
			return
		}
		if err != nil {
			h.internal(w, err)
			return
		}
		w.Header().Set("ETag", `"`+v.ContentHash+`"`)
		switch operation {
		case "info":
			writeProxy(w, r, http.StatusOK, "application/json", v.Info, true)
		case "mod":
			writeProxy(w, r, http.StatusOK, "text/plain; charset=utf-8", v.Mod, true)
		case "zip":
			writeProxy(w, r, http.StatusOK, "application/zip", v.Zip, true)
		}
	}
}

type principal struct {
	Token     Token
	Bootstrap bool
}

func (h *Handler) require(r *http.Request, namespace string, role Role) (principal, bool) {
	raw := bearer(r)
	if h.config.BootstrapToken != "" && subtle.ConstantTimeCompare([]byte(raw), []byte(h.config.BootstrapToken)) == 1 {
		return principal{Bootstrap: true}, true
	}
	t, err := h.db.Authenticate(r.Context(), raw)
	if err != nil || (t.Namespace != "" && t.Namespace != namespace) || roleLevel(t.Role) < roleLevel(role) {
		return principal{}, false
	}
	return principal{Token: t}, true
}

func (h *Handler) authorizedRaw(ctx context.Context, raw, namespace string, role Role) bool {
	r := (&http.Request{}).WithContext(ctx)
	r.Header = make(http.Header)
	r.Header.Set("Authorization", "Bearer "+raw)
	_, ok := h.require(r, namespace, role)
	return ok
}

func (h *Handler) decode(w http.ResponseWriter, r *http.Request, dst any) bool {
	r.Body = http.MaxBytesReader(w, r.Body, h.config.MaxBodyBytes)
	dec := json.NewDecoder(r.Body)
	dec.DisallowUnknownFields()
	if err := dec.Decode(dst); err != nil {
		var maxErr *http.MaxBytesError
		if errors.As(err, &maxErr) {
			writeError(w, http.StatusRequestEntityTooLarge, "request body too large")
		} else {
			writeError(w, http.StatusBadRequest, "invalid JSON: "+err.Error())
		}
		return false
	}
	if err := dec.Decode(&struct{}{}); !errors.Is(err, io.EOF) {
		writeError(w, http.StatusBadRequest, "request must contain one JSON object")
		return false
	}
	return true
}

func (h *Handler) internal(w http.ResponseWriter, _ error) {
	writeError(w, http.StatusInternalServerError, "internal server error")
}

func parseProxyPath(escapedPath string) (modulePath, operation, version string, ok bool) {
	p := strings.TrimPrefix(escapedPath, "/")
	if strings.HasSuffix(p, "/@latest") {
		enc := strings.TrimSuffix(p, "/@latest")
		modulePath, ok = unescapeModule(enc)
		return modulePath, "latest", "", ok
	}
	idx := strings.LastIndex(p, "/@v/")
	if idx <= 0 {
		return "", "", "", false
	}
	modulePath, ok = unescapeModule(p[:idx])
	if !ok {
		return "", "", "", false
	}
	rest := p[idx+len("/@v/"):]
	if rest == "list" {
		return modulePath, "list", "", true
	}
	for _, ext := range []string{".info", ".mod", ".zip"} {
		if strings.HasSuffix(rest, ext) {
			encodedVersion := strings.TrimSuffix(rest, ext)
			version, err := module.UnescapeVersion(encodedVersion)
			if err != nil || module.Check(modulePath, version) != nil {
				return "", "", "", false
			}
			return modulePath, strings.TrimPrefix(ext, "."), version, true
		}
	}
	return "", "", "", false
}

func unescapeModule(v string) (string, bool) {
	p, err := module.UnescapePath(v)
	return p, err == nil && module.CheckPath(p) == nil
}

func validateNamespace(v string) error {
	if len(v) < 1 || len(v) > 63 {
		return errors.New("namespace must contain 1 to 63 characters")
	}
	for i, r := range v {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || (r == '-' && i > 0 && i < len(v)-1) {
			continue
		}
		return errors.New("namespace must use lowercase letters, digits, and interior hyphens")
	}
	return nil
}

func validatePublicHTTPS(raw string) error {
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" {
		return errors.New("source_url must be a public HTTPS URL without credentials, query, or fragment")
	}
	host := strings.ToLower(strings.TrimSuffix(u.Hostname(), "."))
	if strings.Contains(host, "%") || host == "localhost" || strings.HasSuffix(host, ".localhost") || strings.HasSuffix(host, ".local") {
		return errors.New("source_url host is not public")
	}
	if ip := net.ParseIP(host); ip != nil && !isPublicIP(ip) {
		return errors.New("source_url IP is not public")
	}
	return nil
}

func isPublicIP(ip net.IP) bool {
	addr, ok := netip.AddrFromSlice(ip)
	if !ok {
		return false
	}
	addr = addr.Unmap()
	if !addr.IsGlobalUnicast() || addr.IsPrivate() || addr.IsLoopback() || addr.IsLinkLocalUnicast() || addr.IsMulticast() || addr.IsUnspecified() {
		return false
	}
	for _, prefix := range nonPublicPrefixes {
		if prefix.Contains(addr) {
			return false
		}
	}
	return true
}

var nonPublicPrefixes = []netip.Prefix{
	netip.MustParsePrefix("0.0.0.0/8"), netip.MustParsePrefix("100.64.0.0/10"),
	netip.MustParsePrefix("192.0.0.0/24"), netip.MustParsePrefix("192.0.2.0/24"),
	netip.MustParsePrefix("198.18.0.0/15"), netip.MustParsePrefix("198.51.100.0/24"),
	netip.MustParsePrefix("203.0.113.0/24"), netip.MustParsePrefix("240.0.0.0/4"),
	netip.MustParsePrefix("100::/64"), netip.MustParsePrefix("2001:2::/48"),
	netip.MustParsePrefix("2001:db8::/32"),
}

func bearer(r *http.Request) string {
	v := r.Header.Get("Authorization")
	if len(v) < 7 || !strings.EqualFold(v[:7], "Bearer ") {
		return ""
	}
	return strings.TrimSpace(v[7:])
}

func roleLevel(r Role) int {
	switch r {
	case RoleReader:
		return 1
	case RolePublisher:
		return 2
	case RoleOwner:
		return 3
	}
	return 0
}
func validID(v string) bool {
	if len(v) < 8 || len(v) > 64 {
		return false
	}
	_, err := hex.DecodeString(v)
	return err == nil
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func writeError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, ErrorResponse{Error: message})
}

func writeProxy(w http.ResponseWriter, r *http.Request, status int, contentType string, data []byte, immutable bool) {
	w.Header().Set("Content-Type", contentType)
	if w.Header().Get("Cache-Control") == "" {
		if immutable {
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		} else {
			w.Header().Set("Cache-Control", "public, max-age=60")
		}
	}
	w.Header().Set("Content-Length", fmt.Sprintf("%d", len(data)))
	w.WriteHeader(status)
	if r.Method != http.MethodHead {
		_, _ = io.Copy(w, bytes.NewReader(data))
	}
}

func latestVersion(versions []Version) string {
	var release, any string
	for _, v := range versions {
		if any == "" || semver.Compare(v.Version, any) > 0 {
			any = v.Version
		}
		if semver.Prerelease(v.Version) == "" && (release == "" || semver.Compare(v.Version, release) > 0) {
			release = v.Version
		}
	}
	if release != "" {
		return release
	}
	return any
}

func isKnownAPIPath(p string) bool {
	return p == "/api/v1/health" || p == "/api/v1/namespaces" || p == "/api/v1/tokens" || p == "/api/v1/modules" || p == "/api/v1/versions" || p == "/api/v1/search" || p == "/api/v1/ingest" || p == "/api/v1/auth/oidc/login" || p == "/api/v1/auth/oidc/callback" || p == "/api/v1/auth/oidc/grants" || strings.HasPrefix(p, "/api/v1/tokens/") || strings.HasPrefix(p, "/api/v1/jobs/")
}

func allowedMethods(p string) string {
	switch p {
	case "/api/v1/health", "/api/v1/search", "/api/v1/auth/oidc/login", "/api/v1/auth/oidc/callback":
		return http.MethodGet
	case "/api/v1/namespaces":
		return http.MethodGet + ", " + http.MethodPost
	case "/api/v1/tokens":
		return http.MethodPost
	}
	if strings.HasPrefix(p, "/api/v1/tokens/") {
		return http.MethodDelete
	}
	if strings.HasPrefix(p, "/api/v1/jobs/") {
		return http.MethodGet
	}
	return http.MethodPost
}

// DecodeZipString is useful to clients that build PublishVersionRequest from a
// manually decoded JSON object.
func DecodeZipString(value string) ([]byte, error) { return base64.StdEncoding.DecodeString(value) }
