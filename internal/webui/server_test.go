package webui

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"reflect"
	"sync"
	"testing"
	"testing/fstest"
	"time"
)

const testHost = "127.0.0.1:7545"

type fakeBackend struct {
	mu             sync.Mutex
	workspace      Workspace
	manifests      map[Scope]Manifest
	revisions      map[Scope]string
	validateError  error
	writeError     error
	operation      func(context.Context, OperationRequest, ProgressReporter) (any, error)
	validated      []Scope
	writes         []Manifest
	operationCalls []OperationRequest
	writeNumber    int
}

func newFakeBackend() *fakeBackend {
	return &fakeBackend{
		workspace: Workspace{Root: "/work", Module: "example.com/work", Layers: map[Scope]Layer{}},
		manifests: map[Scope]Manifest{ScopeRepo: {Module: "example.com/work", Skillmod: "1"}},
		revisions: map[Scope]string{ScopeRepo: "repo-r1", ScopeLocal: "local-empty", ScopeUser: "user-empty"},
	}
}

func (backend *fakeBackend) Workspace(context.Context) (Workspace, error) {
	backend.mu.Lock()
	defer backend.mu.Unlock()
	return backend.workspace, nil
}

func (backend *fakeBackend) ReadManifest(_ context.Context, scope Scope) (Manifest, string, error) {
	backend.mu.Lock()
	defer backend.mu.Unlock()
	return cloneManifest(backend.manifests[scope]), backend.revisions[scope], nil
}

func (backend *fakeBackend) ValidateCandidate(_ context.Context, scope Scope, _ Manifest) error {
	backend.mu.Lock()
	defer backend.mu.Unlock()
	backend.validated = append(backend.validated, scope)
	return backend.validateError
}

func (backend *fakeBackend) WriteManifest(_ context.Context, scope Scope, manifest Manifest, expected string) (string, error) {
	backend.mu.Lock()
	defer backend.mu.Unlock()
	if backend.writeError != nil {
		return "", backend.writeError
	}
	if backend.revisions[scope] != expected {
		return "", revisionConflict("source manifest", backend.revisions[scope])
	}
	backend.writeNumber++
	revision := expected + "-written"
	backend.manifests[scope] = cloneManifest(manifest)
	backend.revisions[scope] = revision
	backend.writes = append(backend.writes, cloneManifest(manifest))
	return revision, nil
}

func (backend *fakeBackend) RunOperation(ctx context.Context, request OperationRequest, progress ProgressReporter) (any, error) {
	backend.mu.Lock()
	backend.operationCalls = append(backend.operationCalls, request)
	operation := backend.operation
	backend.mu.Unlock()
	if operation != nil {
		return operation(ctx, request, progress)
	}
	return map[string]any{"type": request.Type}, nil
}

func newTestServer(t *testing.T, backend Backend) *Server {
	t.Helper()
	assets := fstest.MapFS{
		"index.html":                 {Data: []byte("<html>shell</html>")},
		"favicon.svg":                {Data: []byte("<svg></svg>")},
		"_next/static/chunks/app.js": {Data: []byte("console.log('ui')")},
	}
	server, err := New(Options{Backend: backend, Assets: assets, ExpectedHost: testHost})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(server.Close)
	return server
}

func request(t *testing.T, server *Server, method, target string, body any) *httptest.ResponseRecorder {
	t.Helper()
	var encoded []byte
	if body != nil {
		var err error
		encoded, err = json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
	}
	req := httptest.NewRequest(method, "http://"+testHost+target, bytes.NewReader(encoded))
	req.Host = testHost
	req.RemoteAddr = "127.0.0.1:49152"
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if isMutation(method) {
		req.Header.Set("Origin", "http://"+testHost)
	}
	recorder := httptest.NewRecorder()
	server.ServeHTTP(recorder, req)
	return recorder
}

func decodeResponse[T any](t *testing.T, recorder *httptest.ResponseRecorder) T {
	t.Helper()
	var value T
	if err := json.Unmarshal(recorder.Body.Bytes(), &value); err != nil {
		t.Fatalf("decode response %q: %v", recorder.Body.String(), err)
	}
	return value
}

func TestStaticAssetsAndSPAFallback(t *testing.T) {
	server := newTestServer(t, newFakeBackend())

	index := request(t, server, http.MethodGet, "/", nil)
	if index.Code != http.StatusOK || index.Body.String() != "<html>shell</html>" {
		t.Fatalf("index: status=%d body=%q", index.Code, index.Body.String())
	}
	if got := index.Header().Get("Cache-Control"); got != "no-store" {
		t.Fatalf("index Cache-Control = %q", got)
	}
	if got := index.Header().Get("Content-Security-Policy"); got == "" {
		t.Fatal("missing Content-Security-Policy")
	}

	asset := request(t, server, http.MethodGet, "/_next/static/chunks/app.js", nil)
	if asset.Code != http.StatusOK || asset.Body.String() != "console.log('ui')" {
		t.Fatalf("asset: status=%d body=%q", asset.Code, asset.Body.String())
	}
	if got := asset.Header().Get("Cache-Control"); got != "public, max-age=31536000, immutable" {
		t.Fatalf("asset Cache-Control = %q", got)
	}

	route := request(t, server, http.MethodGet, "/repositories/example", nil)
	if route.Code != http.StatusOK || route.Body.String() != "<html>shell</html>" {
		t.Fatalf("SPA route: status=%d body=%q", route.Code, route.Body.String())
	}
	missing := request(t, server, http.MethodGet, "/missing.js", nil)
	if missing.Code != http.StatusNotFound {
		t.Fatalf("missing asset status = %d", missing.Code)
	}

	head := request(t, server, http.MethodHead, "/favicon.svg", nil)
	if head.Code != http.StatusOK || head.Body.Len() != 0 || head.Header().Get("Content-Length") == "" {
		t.Fatalf("HEAD asset: status=%d body=%q headers=%v", head.Code, head.Body.String(), head.Header())
	}
}

func TestRequestSecurity(t *testing.T) {
	server := newTestServer(t, newFakeBackend())
	tests := []struct {
		name       string
		remote     string
		host       string
		method     string
		origin     string
		wantStatus int
		wantCode   string
	}{
		{"remote", "192.0.2.1:1234", testHost, http.MethodGet, "", 403, "loopback_required"},
		{"host", "127.0.0.1:1234", "localhost:7545", http.MethodGet, "", 403, "invalid_host"},
		{"origin absent", "127.0.0.1:1234", testHost, http.MethodPost, "", 403, "invalid_origin"},
		{"origin wrong", "127.0.0.1:1234", testHost, http.MethodPost, "http://localhost:7545", 403, "invalid_origin"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			req := httptest.NewRequest(test.method, "http://"+testHost+"/api/v1/operations", bytes.NewBufferString(`{"type":"sync"}`))
			req.RemoteAddr, req.Host = test.remote, test.host
			req.Header.Set("Content-Type", "application/json")
			if test.origin != "" {
				req.Header.Set("Origin", test.origin)
			}
			recorder := httptest.NewRecorder()
			server.ServeHTTP(recorder, req)
			if recorder.Code != test.wantStatus {
				t.Fatalf("status = %d, want %d", recorder.Code, test.wantStatus)
			}
			envelope := decodeResponse[errorEnvelope](t, recorder)
			if envelope.Error.Code != test.wantCode {
				t.Fatalf("code = %q, want %q", envelope.Error.Code, test.wantCode)
			}
			if recorder.Header().Get("Access-Control-Allow-Origin") != "" {
				t.Fatal("server emitted a CORS header")
			}
		})
	}
}

func TestWorkspaceAndJSONGuards(t *testing.T) {
	server := newTestServer(t, newFakeBackend())
	workspace := request(t, server, http.MethodGet, "/api/v1/workspace", nil)
	if workspace.Code != http.StatusOK {
		t.Fatalf("workspace status = %d: %s", workspace.Code, workspace.Body.String())
	}
	got := decodeResponse[Workspace](t, workspace)
	if got.Root != "/work" || got.Module != "example.com/work" {
		t.Fatalf("workspace = %#v", got)
	}

	wrongMethod := request(t, server, http.MethodPost, "/api/v1/workspace", map[string]any{})
	if wrongMethod.Code != http.StatusMethodNotAllowed || wrongMethod.Header().Get("Allow") != http.MethodGet {
		t.Fatalf("wrong method: status=%d allow=%q", wrongMethod.Code, wrongMethod.Header().Get("Allow"))
	}

	req := httptest.NewRequest(http.MethodPost, "http://"+testHost+"/api/v1/operations", bytes.NewBufferString(`{"type":"sync"}`))
	req.Host, req.RemoteAddr = testHost, "127.0.0.1:49152"
	req.Header.Set("Origin", "http://"+testHost)
	req.Header.Set("Content-Type", "text/plain")
	recorder := httptest.NewRecorder()
	server.ServeHTTP(recorder, req)
	if recorder.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("wrong content type status = %d", recorder.Code)
	}

	smallServer, err := New(Options{Backend: newFakeBackend(), Assets: fstest.MapFS{"index.html": {Data: []byte("ok")}}, ExpectedHost: testHost, MaxBodyBytes: 16})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(smallServer.Close)
	tooLarge := request(t, smallServer, http.MethodPost, "/api/v1/operations", map[string]any{"type": "sync", "repo": "this-is-too-long"})
	if tooLarge.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("large body status = %d: %s", tooLarge.Code, tooLarge.Body.String())
	}
}

func TestOperationRequestValidation(t *testing.T) {
	server := newTestServer(t, newFakeBackend())
	tests := []OperationRequest{
		{Type: "unknown"},
		{Type: OperationResolve},
		{Type: OperationResolve, Repo: "example.com/tools"},
		{Type: OperationVersionList},
		{Type: OperationSkillDiscovery},
		{Type: OperationDiff},
		{Type: OperationDiff, Repo: "example.com/tools"},
		{Type: OperationTidy},
		{Type: OperationTidy, Scope: ScopeLocal, Confirmed: true},
		{Type: OperationSync, Scope: "invalid"},
		{Type: OperationSync, Agents: []string{"unknown"}},
	}
	for _, operation := range tests {
		response := request(t, server, http.MethodPost, "/api/v1/operations", operation)
		if response.Code != http.StatusBadRequest {
			t.Fatalf("operation %#v status=%d body=%s", operation, response.Code, response.Body.String())
		}
	}
}

func TestApplyRejectsUnknownAgentBeforeQueueing(t *testing.T) {
	server := newTestServer(t, newFakeBackend())
	response := request(t, server, http.MethodPost, "/api/v1/drafts/repo/apply", ApplyDraftRequest{
		DraftRevision: 1, SourceRevision: "repo-r1", Agents: []string{"unknown"},
	})
	if response.Code != http.StatusBadRequest {
		t.Fatalf("status=%d body=%s", response.Code, response.Body.String())
	}
	var envelope errorEnvelope
	if err := json.Unmarshal(response.Body.Bytes(), &envelope); err != nil {
		t.Fatal(err)
	}
	if envelope.Error.Code != "invalid_agent" {
		t.Fatalf("error=%#v", envelope.Error)
	}
}

func TestDraftRevisionConflicts(t *testing.T) {
	backend := newFakeBackend()
	server := newTestServer(t, backend)
	manifest := Manifest{Module: "example.com/work", Skillmod: "1", Repos: []Repository{{Path: "example.com/tools", Version: "v1.0.0"}}}

	missing := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil)
	if missing.Code != http.StatusNotFound {
		t.Fatalf("missing draft status = %d", missing.Code)
	}
	created := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{SourceRevision: "repo-r1", Manifest: manifest})
	if created.Code != http.StatusOK {
		t.Fatalf("create draft status = %d: %s", created.Code, created.Body.String())
	}
	for _, field := range []string{`"maps":null`, `"replaces":null`, `"disables":null`} {
		if bytes.Contains(created.Body.Bytes(), []byte(field)) {
			t.Fatalf("draft encoded a collection as null: %s", created.Body.String())
		}
	}
	draft := decodeResponse[Draft](t, created)
	if draft.Revision != 1 || draft.SourceRevision != "repo-r1" {
		t.Fatalf("created draft = %#v", draft)
	}

	stale := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{SourceRevision: "repo-r1", Manifest: manifest})
	if stale.Code != http.StatusConflict {
		t.Fatalf("stale update status = %d: %s", stale.Code, stale.Body.String())
	}
	revision := draft.Revision
	updated := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{DraftRevision: &revision, SourceRevision: "repo-r1", Manifest: manifest})
	if updated.Code != http.StatusOK || decodeResponse[Draft](t, updated).Revision != 2 {
		t.Fatalf("updated draft status=%d body=%s", updated.Code, updated.Body.String())
	}

	backend.mu.Lock()
	backend.revisions[ScopeRepo] = "repo-external"
	backend.mu.Unlock()
	apply := request(t, server, http.MethodPost, "/api/v1/drafts/repo/apply", ApplyDraftRequest{DraftRevision: 2, SourceRevision: "repo-r1"})
	if apply.Code != http.StatusConflict {
		t.Fatalf("external conflict status = %d: %s", apply.Code, apply.Body.String())
	}
	stillThere := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil)
	if stillThere.Code != http.StatusOK || decodeResponse[Draft](t, stillThere).Revision != 2 {
		t.Fatalf("draft was not preserved: status=%d body=%s", stillThere.Code, stillThere.Body.String())
	}
}

func TestApplyWritesThenSynchronizes(t *testing.T) {
	backend := newFakeBackend()
	backend.operation = func(_ context.Context, request OperationRequest, progress ProgressReporter) (any, error) {
		if request.Type != OperationSync {
			return nil, errors.New("unexpected operation")
		}
		progress.Log("sync failed after write")
		return map[string]bool{"attempted": true}, errors.New("link destination unavailable")
	}
	server := newTestServer(t, backend)
	manifest := Manifest{
		Module: "example.com/work", Skillmod: "1", Repos: []Repository{},
		Maps:     []Mapping{{Repo: "example.com/tools", Dir: "skills/review", Alias: "review"}},
		Replaces: []Replacement{}, Disables: []Disable{},
	}
	created := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{SourceRevision: "repo-r1", Manifest: manifest})
	draft := decodeResponse[Draft](t, created)

	queued := request(t, server, http.MethodPost, "/api/v1/drafts/repo/apply", ApplyDraftRequest{DraftRevision: draft.Revision, SourceRevision: "repo-r1", Agents: []string{"codex"}})
	if queued.Code != http.StatusAccepted {
		t.Fatalf("apply status = %d: %s", queued.Code, queued.Body.String())
	}
	jobEnvelope := decodeResponse[struct {
		Job Job `json:"job"`
	}](t, queued)
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	job, err := server.AwaitJob(ctx, jobEnvelope.Job.ID)
	if err != nil {
		t.Fatal(err)
	}
	if job.Status != JobFailed || job.Error == nil || job.Error.Code != "operation_failed" {
		t.Fatalf("job = %#v", job)
	}
	result, ok := job.Result.(ApplyResult)
	if !ok || !result.Applied || result.SourceRevision != "repo-r1-written" {
		t.Fatalf("apply result = %#v", job.Result)
	}
	backend.mu.Lock()
	writes := append([]Manifest(nil), backend.writes...)
	backend.mu.Unlock()
	if len(writes) != 1 || !reflect.DeepEqual(writes[0], manifest) {
		t.Fatalf("writes = %#v", writes)
	}
	if recorder := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil); recorder.Code != http.StatusNotFound {
		t.Fatalf("applied draft still exists: %d %s", recorder.Code, recorder.Body.String())
	}
}

func TestOperationQueueOrderingAndCancellation(t *testing.T) {
	backend := newFakeBackend()
	started := make(chan string, 3)
	releaseFirst := make(chan struct{})
	backend.operation = func(ctx context.Context, request OperationRequest, _ ProgressReporter) (any, error) {
		started <- request.Repo
		if request.Repo == "first" {
			select {
			case <-releaseFirst:
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		}
		return request.Repo, nil
	}
	server := newTestServer(t, backend)

	queue := func(repo string) Job {
		recorder := request(t, server, http.MethodPost, "/api/v1/operations", OperationRequest{Type: OperationSync, Repo: repo})
		if recorder.Code != http.StatusAccepted {
			t.Fatalf("queue %s: status=%d body=%s", repo, recorder.Code, recorder.Body.String())
		}
		return decodeResponse[struct {
			Job Job `json:"job"`
		}](t, recorder).Job
	}
	first, second, third := queue("first"), queue("second"), queue("third")
	select {
	case got := <-started:
		if got != "first" {
			t.Fatalf("first started = %q", got)
		}
	case <-time.After(time.Second):
		t.Fatal("first operation did not start")
	}
	cancelled := request(t, server, http.MethodDelete, "/api/v1/jobs/"+second.ID, nil)
	if cancelled.Code != http.StatusOK || decodeResponse[Job](t, cancelled).Status != JobCancelled {
		t.Fatalf("cancel second: status=%d body=%s", cancelled.Code, cancelled.Body.String())
	}
	close(releaseFirst)
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	for _, expected := range []struct {
		job    Job
		status JobStatus
	}{{first, JobSucceeded}, {second, JobCancelled}, {third, JobSucceeded}} {
		job, err := server.AwaitJob(ctx, expected.job.ID)
		if err != nil {
			t.Fatal(err)
		}
		if job.Status != expected.status {
			t.Fatalf("job %s status = %s, want %s", job.ID, job.Status, expected.status)
		}
	}
	select {
	case got := <-started:
		if got != "third" {
			t.Fatalf("next started = %q", got)
		}
	default:
		t.Fatal("third operation did not start")
	}
	select {
	case got := <-started:
		t.Fatalf("cancelled job started as %q", got)
	default:
	}
}

func TestJobListOmitsDetailAndJobEndpointRetainsIt(t *testing.T) {
	backend := newFakeBackend()
	detailPayload := string(bytes.Repeat([]byte("result-detail-"), 2048))
	requestPayload := string(bytes.Repeat([]byte("request-detail-"), 2048))
	logPayload := string(bytes.Repeat([]byte("log-detail-"), 512))
	backend.operation = func(_ context.Context, _ OperationRequest, progress ProgressReporter) (any, error) {
		progress.Phase("checking cache")
		progress.Log(logPayload)
		return map[string]string{"payload": detailPayload}, NewError(
			http.StatusUnprocessableEntity,
			"cache_miss",
			"repository snapshot is unavailable",
			map[string]string{"repository": "example.com/tools"},
		)
	}
	server := newTestServer(t, backend)
	queued := request(t, server, http.MethodPost, "/api/v1/operations", OperationRequest{
		Type: OperationSync, Scope: ScopeLocal, Repo: requestPayload,
	})
	if queued.Code != http.StatusAccepted {
		t.Fatalf("queue status=%d body=%s", queued.Code, queued.Body.String())
	}
	jobID := decodeResponse[struct {
		Job Job `json:"job"`
	}](t, queued).Job.ID
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	if job, err := server.AwaitJob(ctx, jobID); err != nil || job.Status != JobFailed {
		t.Fatalf("job = %#v, err=%v", job, err)
	}

	listResponse := request(t, server, http.MethodGet, "/api/v1/jobs", nil)
	if listResponse.Code != http.StatusOK {
		t.Fatalf("list status=%d body=%s", listResponse.Code, listResponse.Body.String())
	}
	var list struct {
		Jobs []map[string]json.RawMessage `json:"jobs"`
	}
	if err := json.Unmarshal(listResponse.Body.Bytes(), &list); err != nil {
		t.Fatal(err)
	}
	if len(list.Jobs) != 1 {
		t.Fatalf("job summaries = %d, want 1", len(list.Jobs))
	}
	summary := list.Jobs[0]
	for _, field := range []string{"id", "type", "scope", "status", "phase", "createdAt", "startedAt", "completedAt", "error"} {
		if _, ok := summary[field]; !ok {
			t.Errorf("summary is missing %q: %s", field, listResponse.Body.String())
		}
	}
	for _, field := range []string{"request", "result", "logs"} {
		if _, ok := summary[field]; ok {
			t.Errorf("summary unexpectedly contains %q: %s", field, listResponse.Body.String())
		}
	}
	var summaryError JobError
	if err := json.Unmarshal(summary["error"], &summaryError); err != nil {
		t.Fatal(err)
	}
	if summaryError.Code != "cache_miss" || summaryError.Message != "repository snapshot is unavailable" {
		t.Fatalf("summary error = %#v", summaryError)
	}

	detailResponse := request(t, server, http.MethodGet, "/api/v1/jobs/"+jobID, nil)
	if detailResponse.Code != http.StatusOK {
		t.Fatalf("detail status=%d body=%s", detailResponse.Code, detailResponse.Body.String())
	}
	var detail map[string]json.RawMessage
	if err := json.Unmarshal(detailResponse.Body.Bytes(), &detail); err != nil {
		t.Fatal(err)
	}
	for _, field := range []string{"request", "result", "logs"} {
		if _, ok := detail[field]; !ok {
			t.Errorf("job detail is missing %q", field)
		}
	}
	fullJob := decodeResponse[Job](t, detailResponse)
	if len(fullJob.Logs) != 1 || fullJob.Logs[0] != logPayload[:maxLogBytes] {
		t.Fatalf("detail logs were not retained: len=%d", len(fullJob.Logs))
	}
	var storedRequest OperationRequest
	if err := json.Unmarshal(fullJob.Request, &storedRequest); err != nil {
		t.Fatal(err)
	}
	if storedRequest.Repo != requestPayload {
		t.Fatalf("detail request payload length=%d, want %d", len(storedRequest.Repo), len(requestPayload))
	}
	result, ok := fullJob.Result.(map[string]any)
	if !ok || result["payload"] != detailPayload {
		t.Fatalf("detail result was not retained")
	}
}

func TestUpdateCheckPopulatesDraft(t *testing.T) {
	backend := newFakeBackend()
	backend.operation = func(_ context.Context, request OperationRequest, _ ProgressReporter) (any, error) {
		if request.Candidate == nil || request.SourceRevision != "repo-r1" {
			return nil, errors.New("missing update candidate")
		}
		candidate := cloneManifest(*request.Candidate)
		candidate.Repos = []Repository{{Path: "example.com/tools", Version: "v1.2.0"}}
		return UpdateCheckResult{
			Scope: request.Scope, Manifest: candidate,
			Updates: []RepositoryUpdate{{Path: "example.com/tools", Current: "v1.0.0", Latest: "v1.2.0"}},
		}, nil
	}
	server := newTestServer(t, backend)
	queued := request(t, server, http.MethodPost, "/api/v1/operations", OperationRequest{Type: OperationUpdateCheck, Scope: ScopeRepo})
	jobID := decodeResponse[struct {
		Job Job `json:"job"`
	}](t, queued).Job.ID
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	job, err := server.AwaitJob(ctx, jobID)
	if err != nil || job.Status != JobSucceeded {
		t.Fatalf("update job = %#v, err=%v", job, err)
	}
	draftResponse := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil)
	if draftResponse.Code != http.StatusOK {
		t.Fatalf("draft status=%d body=%s", draftResponse.Code, draftResponse.Body.String())
	}
	draft := decodeResponse[Draft](t, draftResponse)
	if len(draft.Manifest.Repos) != 1 || draft.Manifest.Repos[0].Version != "v1.2.0" || draft.SourceRevision != "repo-r1" {
		t.Fatalf("update draft = %#v", draft)
	}
}

func TestDraftsAreIndependentPerScope(t *testing.T) {
	backend := newFakeBackend()
	server := newTestServer(t, backend)
	for _, scope := range []Scope{ScopeRepo, ScopeLocal, ScopeUser} {
		revision := backend.revisions[scope]
		response := request(t, server, http.MethodPut, "/api/v1/drafts/"+string(scope), PutDraftRequest{
			SourceRevision: revision,
			Manifest:       Manifest{Disables: []Disable{{Alias: string(scope) + "-skill"}}},
		})
		if response.Code != http.StatusOK {
			t.Fatalf("create %s draft: status=%d body=%s", scope, response.Code, response.Body.String())
		}
	}
	for _, scope := range []Scope{ScopeRepo, ScopeLocal, ScopeUser} {
		response := request(t, server, http.MethodGet, "/api/v1/drafts/"+string(scope), nil)
		draft := decodeResponse[Draft](t, response)
		if draft.Scope != scope || draft.Manifest.Disables[0].Alias != string(scope)+"-skill" {
			t.Fatalf("%s draft = %#v", scope, draft)
		}
	}
	deleted := request(t, server, http.MethodDelete, "/api/v1/drafts/local", DeleteDraftRequest{DraftRevision: 1})
	if deleted.Code != http.StatusNoContent || deleted.Body.Len() != 0 {
		t.Fatalf("delete local: status=%d body=%q", deleted.Code, deleted.Body.String())
	}
	if response := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil); response.Code != http.StatusOK {
		t.Fatal("deleting local removed the repo draft")
	}
}

func TestDeleteDraftRequiresCurrentRevision(t *testing.T) {
	server := newTestServer(t, newFakeBackend())
	manifest := Manifest{Disables: []Disable{{Alias: "review"}}}

	createdResponse := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{
		SourceRevision: "repo-r1",
		Manifest:       manifest,
	})
	created := decodeResponse[Draft](t, createdResponse)
	updatedManifest := Manifest{Disables: []Disable{{Alias: "review"}, {Alias: "release"}}}
	updatedResponse := request(t, server, http.MethodPut, "/api/v1/drafts/repo", PutDraftRequest{
		DraftRevision:  &created.Revision,
		SourceRevision: "repo-r1",
		Manifest:       updatedManifest,
	})
	updated := decodeResponse[Draft](t, updatedResponse)
	if updated.Revision == created.Revision {
		t.Fatalf("updated draft revision = %d, want newer than %d", updated.Revision, created.Revision)
	}

	missingRevision := request(t, server, http.MethodDelete, "/api/v1/drafts/repo", DeleteDraftRequest{})
	if missingRevision.Code != http.StatusBadRequest {
		t.Fatalf("missing revision: status=%d body=%s", missingRevision.Code, missingRevision.Body.String())
	}
	if envelope := decodeResponse[errorEnvelope](t, missingRevision); envelope.Error.Code != "invalid_request" {
		t.Fatalf("missing revision error = %#v", envelope.Error)
	}

	stale := request(t, server, http.MethodDelete, "/api/v1/drafts/repo", DeleteDraftRequest{DraftRevision: created.Revision})
	if stale.Code != http.StatusConflict {
		t.Fatalf("stale delete: status=%d body=%s", stale.Code, stale.Body.String())
	}
	staleError := decodeResponse[errorEnvelope](t, stale)
	if staleError.Error.Code != "revision_conflict" {
		t.Fatalf("stale delete error = %#v", staleError.Error)
	}
	details, ok := staleError.Error.Details.(map[string]any)
	if !ok || details["currentRevision"] != float64(updated.Revision) {
		t.Fatalf("stale delete details = %#v", staleError.Error.Details)
	}

	preserved := request(t, server, http.MethodGet, "/api/v1/drafts/repo", nil)
	if preserved.Code != http.StatusOK {
		t.Fatalf("newer draft was deleted: status=%d body=%s", preserved.Code, preserved.Body.String())
	}
	if got := decodeResponse[Draft](t, preserved); got.Revision != updated.Revision || !reflect.DeepEqual(got.Manifest, cloneManifest(updatedManifest)) {
		t.Fatalf("preserved draft = %#v, want revision %d manifest %#v", got, updated.Revision, updatedManifest)
	}

	deleted := request(t, server, http.MethodDelete, "/api/v1/drafts/repo", DeleteDraftRequest{DraftRevision: updated.Revision})
	if deleted.Code != http.StatusNoContent || deleted.Body.Len() != 0 {
		t.Fatalf("current delete: status=%d body=%q", deleted.Code, deleted.Body.String())
	}

	missing := request(t, server, http.MethodDelete, "/api/v1/drafts/repo", DeleteDraftRequest{DraftRevision: updated.Revision})
	if missing.Code != http.StatusNotFound {
		t.Fatalf("missing draft delete: status=%d body=%s", missing.Code, missing.Body.String())
	}
	if envelope := decodeResponse[errorEnvelope](t, missing); envelope.Error.Code != "draft_not_found" {
		t.Fatalf("missing draft error = %#v", envelope.Error)
	}
}

func TestRunningJobCancellation(t *testing.T) {
	backend := newFakeBackend()
	started := make(chan struct{})
	backend.operation = func(ctx context.Context, _ OperationRequest, _ ProgressReporter) (any, error) {
		close(started)
		<-ctx.Done()
		return nil, ctx.Err()
	}
	server := newTestServer(t, backend)
	queued := request(t, server, http.MethodPost, "/api/v1/operations", OperationRequest{Type: OperationDownload})
	jobID := decodeResponse[struct {
		Job Job `json:"job"`
	}](t, queued).Job.ID
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("operation did not start")
	}
	cancelResponse := request(t, server, http.MethodDelete, "/api/v1/jobs/"+jobID, nil)
	if cancelResponse.Code != http.StatusOK {
		t.Fatalf("cancel: status=%d body=%s", cancelResponse.Code, cancelResponse.Body.String())
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	job, err := server.AwaitJob(ctx, jobID)
	if err != nil || job.Status != JobCancelled {
		t.Fatalf("cancelled job = %#v, err=%v", job, err)
	}
}

func TestServerCloseBoundsUncooperativeJobWait(t *testing.T) {
	backend := newFakeBackend()
	started := make(chan struct{})
	release := make(chan struct{})
	backend.operation = func(context.Context, OperationRequest, ProgressReporter) (any, error) {
		close(started)
		<-release
		return nil, nil
	}
	server, err := New(Options{
		Backend: backend, Assets: fstest.MapFS{"index.html": {Data: []byte("ok")}},
		ExpectedHost: testHost, ShutdownTimeout: 20 * time.Millisecond,
	})
	if err != nil {
		t.Fatal(err)
	}
	queued := request(t, server, http.MethodPost, "/api/v1/operations", OperationRequest{Type: OperationSync})
	if queued.Code != http.StatusAccepted {
		t.Fatalf("queue status=%d body=%s", queued.Code, queued.Body.String())
	}
	jobID := decodeResponse[struct {
		Job Job `json:"job"`
	}](t, queued).Job.ID
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("job did not start")
	}
	begin := time.Now()
	server.Close()
	if elapsed := time.Since(begin); elapsed > 250*time.Millisecond {
		t.Fatalf("Close waited %s", elapsed)
	}
	close(release)
	select {
	case <-server.jobs.done:
	case <-time.After(time.Second):
		t.Fatal("worker did not exit after backend returned")
	}
	if job, ok := server.jobs.get(jobID); !ok || job.Status != JobCancelled {
		t.Fatalf("job after shutdown = %#v, found=%v", job, ok)
	}
}

func TestJobRetentionAndBoundedLogs(t *testing.T) {
	queue := newJobQueue()
	defer queue.closeQueue(time.Second)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	for index := 0; index < maxRetainedJobs+5; index++ {
		job, err := queue.enqueue(OperationVerify, "", index, func(_ context.Context, progress ProgressReporter) (any, error) {
			for line := 0; line < maxJobLogs+50; line++ {
				progress.Log(fmt.Sprintf("line-%03d", line))
			}
			return true, nil
		})
		if err != nil {
			t.Fatal(err)
		}
		for {
			completed, ok := queue.get(job.ID)
			if !ok {
				t.Fatal("newly queued job was pruned")
			}
			if isTerminal(completed.Status) {
				if len(completed.Logs) != maxJobLogs || completed.Logs[0] != "line-050" {
					t.Fatalf("bounded logs: len=%d first=%q", len(completed.Logs), completed.Logs[0])
				}
				break
			}
			select {
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			case <-time.After(time.Millisecond):
			}
		}
	}
	if jobs := queue.list(); len(jobs) != maxRetainedJobs {
		t.Fatalf("retained jobs = %d, want %d", len(jobs), maxRetainedJobs)
	}
}

func TestNewValidation(t *testing.T) {
	validFS := fstest.MapFS{"index.html": {Data: []byte("ok")}}
	tests := []struct {
		name    string
		options Options
	}{
		{"backend", Options{Assets: validFS, ExpectedHost: testHost}},
		{"assets", Options{Backend: newFakeBackend(), ExpectedHost: testHost}},
		{"host", Options{Backend: newFakeBackend(), Assets: validFS}},
		{"invalid host", Options{Backend: newFakeBackend(), Assets: validFS, ExpectedHost: "invalid"}},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			server, err := New(test.options)
			if err == nil {
				server.Close()
				t.Fatal("New unexpectedly succeeded")
			}
		})
	}
}

var _ Backend = (*fakeBackend)(nil)
var _ fs.FS = fstest.MapFS{}
