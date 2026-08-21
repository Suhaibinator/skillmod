package webui

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"mime"
	"net"
	"net/http"
	"path"
	"strings"
	"time"
)

const defaultMaxBodyBytes int64 = 1 << 20

const defaultShutdownTimeout = 5 * time.Second

type Options struct {
	Backend      Backend
	Assets       fs.FS
	ExpectedHost string
	Origin       string
	MaxBodyBytes int64
	// ShutdownTimeout bounds how long Close waits for a cancelled backend
	// operation that does not promptly return. Zero uses five seconds.
	ShutdownTimeout time.Duration
}

// Server serves the local JSON API and an injected static Next.js export.
// ExpectedHost must be the exact host:port used in the printed UI URL.
type Server struct {
	backend      Backend
	assets       fs.FS
	expectedHost string
	origin       string
	maxBodyBytes int64
	shutdownWait time.Duration
	drafts       *draftStore
	jobs         *jobQueue
}

func New(options Options) (*Server, error) {
	if options.Backend == nil {
		return nil, errors.New("webui backend is required")
	}
	if options.Assets == nil {
		return nil, errors.New("webui asset filesystem is required")
	}
	if strings.TrimSpace(options.ExpectedHost) == "" {
		return nil, errors.New("webui expected host is required")
	}
	if _, _, err := net.SplitHostPort(options.ExpectedHost); err != nil {
		return nil, fmt.Errorf("invalid webui expected host %q: %w", options.ExpectedHost, err)
	}
	if options.MaxBodyBytes <= 0 {
		options.MaxBodyBytes = defaultMaxBodyBytes
	}
	if options.ShutdownTimeout <= 0 {
		options.ShutdownTimeout = defaultShutdownTimeout
	}
	if options.Origin == "" {
		options.Origin = "http://" + options.ExpectedHost
	}
	return &Server{
		backend:      options.Backend,
		assets:       options.Assets,
		expectedHost: options.ExpectedHost,
		origin:       options.Origin,
		maxBodyBytes: options.MaxBodyBytes,
		shutdownWait: options.ShutdownTimeout,
		drafts:       newDraftStore(),
		jobs:         newJobQueue(),
	}, nil
}

// Close cancels the running job and queued jobs, then gives the worker a
// bounded interval to finish. The owning CLI process can therefore still
// terminate if an operating-system call does not observe cancellation.
func (server *Server) Close() { server.jobs.closeQueue(server.shutdownWait) }

func (server *Server) ServeHTTP(response http.ResponseWriter, request *http.Request) {
	setSecurityHeaders(response.Header())
	if err := server.authorizeRequest(request); err != nil {
		server.writeError(response, err)
		return
	}
	if request.URL.Path == "/api" || strings.HasPrefix(request.URL.Path, "/api/") {
		response.Header().Set("Cache-Control", "no-store")
		server.serveAPI(response, request)
		return
	}
	server.serveAsset(response, request)
}

func (server *Server) authorizeRequest(request *http.Request) error {
	host, _, err := net.SplitHostPort(request.RemoteAddr)
	if err != nil || net.ParseIP(host) == nil || !net.ParseIP(host).IsLoopback() {
		return NewError(http.StatusForbidden, "loopback_required", "the UI is only available from the loopback interface", nil)
	}
	if request.Host != server.expectedHost {
		return NewError(http.StatusForbidden, "invalid_host", "the Host header does not match the UI address", nil)
	}
	if isMutation(request.Method) && request.Header.Get("Origin") != server.origin {
		return NewError(http.StatusForbidden, "invalid_origin", "the Origin header does not match the UI address", nil)
	}
	return nil
}

func isMutation(method string) bool {
	return method == http.MethodPost || method == http.MethodPut || method == http.MethodPatch || method == http.MethodDelete
}

func setSecurityHeaders(header http.Header) {
	header.Set("Content-Security-Policy", "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'")
	header.Set("Referrer-Policy", "no-referrer")
	header.Set("X-Content-Type-Options", "nosniff")
	header.Set("X-Frame-Options", "DENY")
	header.Set("Cross-Origin-Opener-Policy", "same-origin")
	header.Set("Permissions-Policy", "camera=(), microphone=(), geolocation=()")
}

func (server *Server) serveAPI(response http.ResponseWriter, request *http.Request) {
	switch {
	case request.URL.Path == "/api/v1/workspace":
		server.handleWorkspace(response, request)
	case request.URL.Path == "/api/v1/operations":
		server.handleOperations(response, request)
	case request.URL.Path == "/api/v1/jobs":
		server.handleJobs(response, request)
	case strings.HasPrefix(request.URL.Path, "/api/v1/jobs/"):
		server.handleJob(response, request, strings.TrimPrefix(request.URL.Path, "/api/v1/jobs/"))
	case strings.HasPrefix(request.URL.Path, "/api/v1/drafts/"):
		server.handleDraftRoute(response, request)
	default:
		server.writeError(response, NewError(http.StatusNotFound, "not_found", "API endpoint not found", nil))
	}
}

func (server *Server) handleWorkspace(response http.ResponseWriter, request *http.Request) {
	if !server.requireMethod(response, request, http.MethodGet) {
		return
	}
	workspace, err := server.backend.Workspace(request.Context())
	if err != nil {
		server.writeError(response, err)
		return
	}
	server.writeJSON(response, http.StatusOK, workspace)
}

func (server *Server) handleDraftRoute(response http.ResponseWriter, request *http.Request) {
	rest := strings.TrimPrefix(request.URL.Path, "/api/v1/drafts/")
	parts := strings.Split(rest, "/")
	if len(parts) < 1 || len(parts) > 2 || parts[0] == "" {
		server.writeError(response, NewError(http.StatusNotFound, "not_found", "draft endpoint not found", nil))
		return
	}
	scope, ok := parseScope(parts[0])
	if !ok {
		server.writeError(response, NewError(http.StatusBadRequest, "invalid_scope", fmt.Sprintf("unknown scope %q", parts[0]), nil))
		return
	}
	if len(parts) == 2 {
		if parts[1] != "apply" {
			server.writeError(response, NewError(http.StatusNotFound, "not_found", "draft endpoint not found", nil))
			return
		}
		server.handleApply(response, request, scope)
		return
	}
	server.handleDraft(response, request, scope)
}

func (server *Server) handleDraft(response http.ResponseWriter, request *http.Request, scope Scope) {
	switch request.Method {
	case http.MethodGet:
		draft, ok := server.drafts.get(scope)
		if !ok {
			server.writeError(response, NewError(http.StatusNotFound, "draft_not_found", fmt.Sprintf("no %s draft exists", scope), nil))
			return
		}
		server.writeJSON(response, http.StatusOK, draft)
	case http.MethodPut:
		var body PutDraftRequest
		if err := server.decodeJSON(response, request, &body); err != nil {
			server.writeError(response, err)
			return
		}
		_, currentRevision, err := server.backend.ReadManifest(request.Context(), scope)
		if err != nil {
			server.writeError(response, err)
			return
		}
		if body.SourceRevision != currentRevision {
			server.writeError(response, revisionConflict("source manifest", currentRevision))
			return
		}
		draft, err := server.drafts.put(scope, body)
		if err != nil {
			server.writeError(response, err)
			return
		}
		server.writeJSON(response, http.StatusOK, draft)
	case http.MethodDelete:
		var body DeleteDraftRequest
		if err := server.decodeJSON(response, request, &body); err != nil {
			server.writeError(response, err)
			return
		}
		if body.DraftRevision == 0 {
			server.writeError(response, NewError(http.StatusBadRequest, "invalid_request", "draftRevision must be non-zero", nil))
			return
		}
		if err := server.drafts.delete(scope, body.DraftRevision); err != nil {
			server.writeError(response, err)
			return
		}
		response.WriteHeader(http.StatusNoContent)
	default:
		response.Header().Set("Allow", "GET, PUT, DELETE")
		server.writeError(response, NewError(http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed", nil))
	}
}

func (server *Server) handleApply(response http.ResponseWriter, request *http.Request, scope Scope) {
	if !server.requireMethod(response, request, http.MethodPost) {
		return
	}
	var body ApplyDraftRequest
	if err := server.decodeJSON(response, request, &body); err != nil {
		server.writeError(response, err)
		return
	}
	if body.DraftRevision == 0 {
		server.writeError(response, NewError(http.StatusBadRequest, "invalid_request", "draftRevision must be non-zero", nil))
		return
	}
	if err := validateAgents(body.Agents); err != nil {
		server.writeError(response, err)
		return
	}
	draft, ok := server.drafts.get(scope)
	if !ok {
		server.writeError(response, NewError(http.StatusNotFound, "draft_not_found", fmt.Sprintf("no %s draft exists", scope), nil))
		return
	}
	if draft.Revision != body.DraftRevision {
		server.writeError(response, revisionConflict("draft", draft.Revision))
		return
	}
	if draft.SourceRevision != body.SourceRevision {
		server.writeError(response, revisionConflict("draft source", draft.SourceRevision))
		return
	}
	_, currentRevision, err := server.backend.ReadManifest(request.Context(), scope)
	if err != nil {
		server.writeError(response, err)
		return
	}
	if currentRevision != body.SourceRevision {
		server.writeError(response, revisionConflict("source manifest", currentRevision))
		return
	}
	job, err := server.jobs.enqueue(OperationApply, scope, body, func(ctx context.Context, progress ProgressReporter) (any, error) {
		return server.runApply(ctx, progress, scope, body)
	})
	if err != nil {
		server.writeError(response, err)
		return
	}
	server.writeJSON(response, http.StatusAccepted, map[string]Job{"job": job})
}

func (server *Server) runApply(ctx context.Context, progress ProgressReporter, scope Scope, request ApplyDraftRequest) (any, error) {
	progress.Phase("checking revisions")
	draft, ok := server.drafts.get(scope)
	if !ok {
		return nil, NewError(http.StatusConflict, "revision_conflict", "the draft was deleted before apply", nil)
	}
	if draft.Revision != request.DraftRevision || draft.SourceRevision != request.SourceRevision {
		return nil, revisionConflict("draft", draft.Revision)
	}
	_, currentRevision, err := server.backend.ReadManifest(ctx, scope)
	if err != nil {
		return nil, err
	}
	if currentRevision != request.SourceRevision {
		return nil, revisionConflict("source manifest", currentRevision)
	}
	progress.Phase("validating manifest")
	if err := server.backend.ValidateCandidate(ctx, scope, draft.Manifest); err != nil {
		return nil, err
	}
	progress.Phase("writing manifest")
	newRevision, err := server.backend.WriteManifest(ctx, scope, draft.Manifest, request.SourceRevision)
	if err != nil {
		return nil, err
	}
	server.drafts.deleteIfRevision(scope, draft.Revision)
	result := ApplyResult{Scope: scope, Applied: true, SourceRevision: newRevision}
	progress.Phase("synchronizing skills")
	syncResult, syncErr := server.backend.RunOperation(ctx, OperationRequest{
		Type: OperationSync, Agents: append([]string(nil), request.Agents...),
		Offline: request.Offline, Frozen: request.Frozen,
	}, progress)
	result.Sync = syncResult
	return result, syncErr
}

func (server *Server) handleOperations(response http.ResponseWriter, request *http.Request) {
	if !server.requireMethod(response, request, http.MethodPost) {
		return
	}
	var body OperationRequest
	if err := server.decodeJSON(response, request, &body); err != nil {
		server.writeError(response, err)
		return
	}
	if err := body.validate(); err != nil {
		server.writeError(response, err)
		return
	}
	if body.Type == OperationUpdateCheck {
		if body.Scope == "" {
			body.Scope = ScopeRepo
		}
		if err := server.prepareUpdateCheck(request.Context(), &body); err != nil {
			server.writeError(response, err)
			return
		}
	}
	job, err := server.jobs.enqueue(body.Type, body.Scope, body, func(ctx context.Context, progress ProgressReporter) (any, error) {
		result, err := server.backend.RunOperation(ctx, body, progress)
		if err != nil || body.Type != OperationUpdateCheck {
			return result, err
		}
		return server.installUpdateDraft(ctx, body, result)
	})
	if err != nil {
		server.writeError(response, err)
		return
	}
	server.writeJSON(response, http.StatusAccepted, map[string]Job{"job": job})
}

func (server *Server) prepareUpdateCheck(ctx context.Context, request *OperationRequest) error {
	if draft, ok := server.drafts.get(request.Scope); ok {
		candidate := cloneManifest(draft.Manifest)
		request.Candidate = &candidate
		request.SourceRevision = draft.SourceRevision
		request.DraftRevision = draft.Revision
		return nil
	}
	manifest, revision, err := server.backend.ReadManifest(ctx, request.Scope)
	if err != nil {
		return err
	}
	candidate := cloneManifest(manifest)
	request.Candidate = &candidate
	request.SourceRevision = revision
	return nil
}

func (server *Server) installUpdateDraft(ctx context.Context, request OperationRequest, result any) (any, error) {
	var update UpdateCheckResult
	switch value := result.(type) {
	case UpdateCheckResult:
		update = value
	case *UpdateCheckResult:
		if value == nil {
			return nil, NewError(http.StatusInternalServerError, "invalid_operation_result", "update-check returned an empty result", nil)
		}
		update = *value
	default:
		return nil, NewError(http.StatusInternalServerError, "invalid_operation_result", "update-check did not return a candidate manifest", nil)
	}
	if update.Scope == "" {
		update.Scope = request.Scope
	}
	if update.Scope != request.Scope {
		return nil, NewError(http.StatusInternalServerError, "invalid_operation_result", "update-check returned a candidate for the wrong scope", nil)
	}
	_, currentRevision, err := server.backend.ReadManifest(ctx, request.Scope)
	if err != nil {
		return nil, err
	}
	if currentRevision != request.SourceRevision {
		return nil, revisionConflict("source manifest", currentRevision)
	}
	update.SourceRevision = request.SourceRevision
	put := PutDraftRequest{SourceRevision: request.SourceRevision, Manifest: update.Manifest}
	if request.DraftRevision != 0 {
		revision := request.DraftRevision
		put.DraftRevision = &revision
	}
	draft, err := server.drafts.put(request.Scope, put)
	if err != nil {
		return nil, err
	}
	update.Draft = &draft
	return update, nil
}

func (server *Server) handleJobs(response http.ResponseWriter, request *http.Request) {
	if !server.requireMethod(response, request, http.MethodGet) {
		return
	}
	jobs := server.jobs.list()
	summaries := make([]JobSummary, 0, len(jobs))
	for _, job := range jobs {
		summaries = append(summaries, JobSummary{
			ID: job.ID, Type: job.Type, Scope: job.Scope, Status: job.Status,
			Phase: job.Phase, CreatedAt: job.CreatedAt, StartedAt: job.StartedAt,
			CompletedAt: job.CompletedAt, Error: job.Error,
		})
	}
	server.writeJSON(response, http.StatusOK, map[string][]JobSummary{"jobs": summaries})
}

func (server *Server) handleJob(response http.ResponseWriter, request *http.Request, id string) {
	if id == "" || strings.Contains(id, "/") {
		server.writeError(response, NewError(http.StatusNotFound, "job_not_found", "job not found", nil))
		return
	}
	switch request.Method {
	case http.MethodGet:
		job, ok := server.jobs.get(id)
		if !ok {
			server.writeError(response, NewError(http.StatusNotFound, "job_not_found", "job not found", nil))
			return
		}
		server.writeJSON(response, http.StatusOK, job)
	case http.MethodDelete:
		job, ok := server.jobs.cancelJob(id)
		if !ok {
			server.writeError(response, NewError(http.StatusNotFound, "job_not_found", "job not found", nil))
			return
		}
		server.writeJSON(response, http.StatusOK, job)
	default:
		response.Header().Set("Allow", "GET, DELETE")
		server.writeError(response, NewError(http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed", nil))
	}
}

func (server *Server) requireMethod(response http.ResponseWriter, request *http.Request, method string) bool {
	if request.Method == method {
		return true
	}
	response.Header().Set("Allow", method)
	server.writeError(response, NewError(http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed", nil))
	return false
}

func (server *Server) decodeJSON(response http.ResponseWriter, request *http.Request, target any) error {
	mediaType, _, err := mime.ParseMediaType(request.Header.Get("Content-Type"))
	if err != nil || mediaType != "application/json" {
		return NewError(http.StatusUnsupportedMediaType, "unsupported_media_type", "Content-Type must be application/json", nil)
	}
	request.Body = http.MaxBytesReader(response, request.Body, server.maxBodyBytes)
	decoder := json.NewDecoder(request.Body)
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(target); err != nil {
		var maxBytesError *http.MaxBytesError
		if errors.As(err, &maxBytesError) {
			return NewError(http.StatusRequestEntityTooLarge, "request_too_large", "request body exceeds the size limit", map[string]any{"maxBytes": server.maxBodyBytes})
		}
		return NewError(http.StatusBadRequest, "invalid_json", "request body must contain one valid JSON object", nil)
	}
	if err := decoder.Decode(&struct{}{}); !errors.Is(err, io.EOF) {
		return NewError(http.StatusBadRequest, "invalid_json", "request body must contain one valid JSON object", nil)
	}
	return nil
}

func (server *Server) writeError(response http.ResponseWriter, err error) {
	var apiError *Error
	if !errors.As(err, &apiError) {
		apiError = NewError(http.StatusInternalServerError, "internal_error", "an internal error occurred", nil)
	}
	status := apiError.Status
	if status < 400 || status > 599 {
		status = http.StatusInternalServerError
	}
	server.writeJSON(response, status, errorEnvelope{Error: errorBody{Code: apiError.Code, Message: apiError.Message, Details: apiError.Details}})
}

func (server *Server) writeJSON(response http.ResponseWriter, status int, value any) {
	encoded, err := json.Marshal(value)
	if err != nil {
		status = http.StatusInternalServerError
		encoded = []byte(`{"error":{"code":"internal_error","message":"an internal error occurred"}}`)
	}
	response.Header().Set("Content-Type", "application/json; charset=utf-8")
	response.Header().Set("Cache-Control", "no-store")
	response.WriteHeader(status)
	_, _ = response.Write(append(encoded, '\n'))
}

func (server *Server) serveAsset(response http.ResponseWriter, request *http.Request) {
	if request.Method != http.MethodGet && request.Method != http.MethodHead {
		response.Header().Set("Allow", "GET, HEAD")
		server.writeError(response, NewError(http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed", nil))
		return
	}
	assetPath := strings.TrimPrefix(path.Clean("/"+request.URL.Path), "/")
	if assetPath == "." || assetPath == "" {
		assetPath = "index.html"
	}
	data, err := fs.ReadFile(server.assets, assetPath)
	fallback := false
	if err != nil {
		if !errors.Is(err, fs.ErrNotExist) || path.Ext(assetPath) != "" {
			http.NotFound(response, request)
			return
		}
		data, err = fs.ReadFile(server.assets, "index.html")
		fallback = true
	}
	if err != nil {
		http.NotFound(response, request)
		return
	}
	extension := path.Ext(assetPath)
	if fallback {
		extension = ".html"
	}
	contentType := mime.TypeByExtension(extension)
	if contentType == "" {
		contentType = http.DetectContentType(data)
	}
	response.Header().Set("Content-Type", contentType)
	switch {
	case fallback || assetPath == "index.html" || extension == ".html":
		response.Header().Set("Cache-Control", "no-store")
	case strings.HasPrefix(assetPath, "_next/static/"):
		response.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
	default:
		response.Header().Set("Cache-Control", "public, max-age=3600")
	}
	response.Header().Set("Content-Length", fmt.Sprintf("%d", len(data)))
	response.WriteHeader(http.StatusOK)
	if request.Method != http.MethodHead {
		_, _ = response.Write(data)
	}
}

// AwaitJob is a test/integration convenience that polls an in-process job
// without going through HTTP.
func (server *Server) AwaitJob(ctx context.Context, id string) (Job, error) {
	ticker := time.NewTicker(5 * time.Millisecond)
	defer ticker.Stop()
	for {
		job, ok := server.jobs.get(id)
		if !ok {
			return Job{}, NewError(http.StatusNotFound, "job_not_found", "job not found", nil)
		}
		if isTerminal(job.Status) {
			return job, nil
		}
		select {
		case <-ctx.Done():
			return Job{}, ctx.Err()
		case <-ticker.C:
		}
	}
}
