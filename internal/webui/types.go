// Package webui provides the local HTTP API and static UI server used by
// `skillmod ui`.
package webui

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"time"
)

// Scope identifies one writable manifest layer.
type Scope string

const (
	ScopeRepo  Scope = "repo"
	ScopeLocal Scope = "local"
	ScopeUser  Scope = "user"
)

func parseScope(value string) (Scope, bool) {
	scope := Scope(value)
	switch scope {
	case ScopeRepo, ScopeLocal, ScopeUser:
		return scope, true
	default:
		return "", false
	}
}

// Manifest is the transport representation of a skillmod manifest. Position
// information is deliberately omitted because edits are written canonically.
type Manifest struct {
	Module   string        `json:"module,omitempty"`
	Skillmod string        `json:"skillmod,omitempty"`
	Repos    []Repository  `json:"repos"`
	Maps     []Mapping     `json:"maps"`
	Replaces []Replacement `json:"replaces"`
	Disables []Disable     `json:"disables"`
}

type Repository struct {
	Path    string     `json:"path"`
	Version string     `json:"version"`
	Source  *GitSource `json:"source,omitempty"`
}

type GitSource struct {
	URL string `json:"url"`
}

type Mapping struct {
	Repo  string `json:"repo"`
	Dir   string `json:"dir"`
	Alias string `json:"alias"`
}

type Replacement struct {
	Repo      string `json:"repo"`
	LocalPath string `json:"localPath"`
}

type Disable struct {
	Alias string `json:"alias"`
}

// Workspace is a network-free snapshot of the current workspace.
type Workspace struct {
	Root       string                `json:"root"`
	Module     string                `json:"module,omitempty"`
	Layers     map[Scope]Layer       `json:"layers"`
	Effective  Manifest              `json:"effective"`
	Skills     []Skill               `json:"skills,omitempty"`
	Provenance map[string]Provenance `json:"provenance,omitempty"`
	Agents     []Agent               `json:"agents,omitempty"`
	Health     *WorkspaceHealth      `json:"health,omitempty"`
}

type Layer struct {
	Scope    Scope    `json:"scope"`
	Path     string   `json:"path"`
	Present  bool     `json:"present"`
	Revision string   `json:"revision"`
	Manifest Manifest `json:"manifest"`
}

type Skill struct {
	Alias   string `json:"alias"`
	Name    string `json:"name,omitempty"`
	Repo    string `json:"repo,omitempty"`
	Dir     string `json:"dir,omitempty"`
	Scope   Scope  `json:"scope,omitempty"`
	Linked  bool   `json:"linked"`
	Enabled bool   `json:"enabled"`
}

type Provenance struct {
	Scope Scope  `json:"scope"`
	Path  string `json:"path,omitempty"`
}

type Agent struct {
	Name     string `json:"name"`
	Path     string `json:"path,omitempty"`
	Detected bool   `json:"detected"`
}

type WorkspaceHealth struct {
	Synced bool        `json:"synced"`
	Cache  *HealthItem `json:"cache,omitempty"`
	Links  *HealthItem `json:"links,omitempty"`
}

type HealthItem struct {
	OK      bool   `json:"ok"`
	Message string `json:"message,omitempty"`
}

// Draft is an in-memory candidate for one layer. Revision is a server-local,
// monotonically increasing draft revision. SourceRevision is the opaque hash
// of the layer from which the draft was made.
type Draft struct {
	Scope          Scope     `json:"scope"`
	Revision       uint64    `json:"revision"`
	SourceRevision string    `json:"sourceRevision"`
	Manifest       Manifest  `json:"manifest"`
	UpdatedAt      time.Time `json:"updatedAt"`
}

type PutDraftRequest struct {
	DraftRevision  *uint64  `json:"draftRevision,omitempty"`
	SourceRevision string   `json:"sourceRevision"`
	Manifest       Manifest `json:"manifest"`
}

type DeleteDraftRequest struct {
	DraftRevision uint64 `json:"draftRevision"`
}

type ApplyDraftRequest struct {
	DraftRevision  uint64   `json:"draftRevision"`
	SourceRevision string   `json:"sourceRevision"`
	Agents         []string `json:"agents,omitempty"`
	Offline        bool     `json:"offline,omitempty"`
	Frozen         bool     `json:"frozen,omitempty"`
}

type ApplyResult struct {
	Scope          Scope  `json:"scope"`
	Applied        bool   `json:"applied"`
	SourceRevision string `json:"sourceRevision,omitempty"`
	Sync           any    `json:"sync,omitempty"`
}

type OperationType string

const (
	OperationApply          OperationType = "apply"
	OperationResolve        OperationType = "resolve"
	OperationVersionList    OperationType = "version-list"
	OperationSkillDiscovery OperationType = "skill-discovery"
	OperationSync           OperationType = "sync"
	OperationDownload       OperationType = "download"
	OperationUpdateCheck    OperationType = "update-check"
	OperationTidy           OperationType = "tidy"
	OperationVerify         OperationType = "verify"
	OperationDiff           OperationType = "diff"
)

type OperationRequest struct {
	Type         OperationType `json:"type"`
	Scope        Scope         `json:"scope,omitempty"`
	Repo         string        `json:"repo,omitempty"`
	Source       *GitSource    `json:"source,omitempty"`
	Query        string        `json:"query,omitempty"`
	From         string        `json:"from,omitempty"`
	To           string        `json:"to,omitempty"`
	Content      bool          `json:"content,omitempty"`
	Repositories []string      `json:"repositories,omitempty"`
	Agents       []string      `json:"agents,omitempty"`
	Offline      bool          `json:"offline,omitempty"`
	Frozen       bool          `json:"frozen,omitempty"`
	Confirmed    bool          `json:"confirmed,omitempty"`

	// Candidate is populated by the server for update-check operations. It is
	// not accepted from HTTP clients and lets the backend calculate updates
	// against the active draft rather than writing a manifest directly.
	Candidate      *Manifest `json:"-"`
	SourceRevision string    `json:"-"`
	DraftRevision  uint64    `json:"-"`
}

// UpdateCheckResult is the required backend result for update-check. The
// server installs Manifest as the active draft only after verifying that the
// source layer and any pre-existing draft have not changed during the job.
type UpdateCheckResult struct {
	Scope          Scope              `json:"scope"`
	SourceRevision string             `json:"sourceRevision"`
	Manifest       Manifest           `json:"manifest"`
	Updates        []RepositoryUpdate `json:"updates"`
	Draft          *Draft             `json:"draft,omitempty"`
}

type RepositoryUpdate struct {
	Path    string `json:"path"`
	Current string `json:"current"`
	Latest  string `json:"latest"`
}

func (request OperationRequest) validate() error {
	switch request.Type {
	case OperationResolve, OperationVersionList, OperationSkillDiscovery,
		OperationSync, OperationDownload, OperationUpdateCheck,
		OperationTidy, OperationVerify, OperationDiff:
	default:
		return NewError(http.StatusBadRequest, "invalid_operation", fmt.Sprintf("unknown operation %q", request.Type), nil)
	}
	if request.Scope != "" {
		if _, ok := parseScope(string(request.Scope)); !ok {
			return NewError(http.StatusBadRequest, "invalid_scope", fmt.Sprintf("unknown scope %q", request.Scope), nil)
		}
	}
	if err := validateAgents(request.Agents); err != nil {
		return err
	}
	if request.Type == OperationTidy && !request.Confirmed {
		return NewError(http.StatusBadRequest, "confirmation_required", "tidy requires confirmed=true", nil)
	}
	if request.Type == OperationTidy && request.Scope != "" && request.Scope != ScopeRepo {
		return NewError(http.StatusBadRequest, "invalid_scope", "tidy only operates on the repository layer", nil)
	}
	required := func(value, field string) error {
		if strings.TrimSpace(value) == "" {
			return NewError(http.StatusBadRequest, "invalid_request", field+" is required for "+string(request.Type), nil)
		}
		return nil
	}
	switch request.Type {
	case OperationResolve:
		if err := required(request.Repo, "repo"); err != nil {
			return err
		}
		if err := required(request.Query, "query"); err != nil {
			return err
		}
	case OperationVersionList, OperationSkillDiscovery:
		if err := required(request.Repo, "repo"); err != nil {
			return err
		}
	case OperationDiff:
		if err := required(request.Repo, "repo"); err != nil {
			return err
		}
		if err := required(request.To, "to"); err != nil {
			return err
		}
	}
	return nil
}

func validateAgents(agents []string) error {
	for _, agent := range agents {
		switch agent {
		case "codex", "cursor", "gemini", "copilot", "claude":
		default:
			return NewError(http.StatusBadRequest, "invalid_agent", fmt.Sprintf("unknown agent %q", agent), nil)
		}
	}
	return nil
}

// ProgressReporter lets backends update the observable phase and append
// bounded, user-facing log lines for a running job.
type ProgressReporter interface {
	Phase(message string)
	Log(message string)
}

// Backend is the complete boundary between the HTTP service and skillmod's
// workspace/application logic. WriteManifest must compare expectedRevision
// atomically with its write and return a revision_conflict Error on mismatch.
type Backend interface {
	Workspace(ctx context.Context) (Workspace, error)
	ReadManifest(ctx context.Context, scope Scope) (manifest Manifest, revision string, err error)
	ValidateCandidate(ctx context.Context, scope Scope, manifest Manifest) error
	WriteManifest(ctx context.Context, scope Scope, manifest Manifest, expectedRevision string) (newRevision string, err error)
	RunOperation(ctx context.Context, request OperationRequest, progress ProgressReporter) (result any, err error)
}

// Error is a backend-safe HTTP error. Unrecognized errors are deliberately
// exposed to clients as generic internal_error responses.
type Error struct {
	Status  int
	Code    string
	Message string
	Details any
}

func NewError(status int, code, message string, details any) *Error {
	return &Error{Status: status, Code: code, Message: message, Details: details}
}

func (err *Error) Error() string { return err.Message }

type errorEnvelope struct {
	Error errorBody `json:"error"`
}

type errorBody struct {
	Code    string `json:"code"`
	Message string `json:"message"`
	Details any    `json:"details,omitempty"`
}

type JobStatus string

const (
	JobQueued    JobStatus = "queued"
	JobRunning   JobStatus = "running"
	JobSucceeded JobStatus = "succeeded"
	JobFailed    JobStatus = "failed"
	JobCancelled JobStatus = "cancelled"
)

type Job struct {
	ID          string          `json:"id"`
	Type        OperationType   `json:"type"`
	Scope       Scope           `json:"scope,omitempty"`
	Status      JobStatus       `json:"status"`
	Phase       string          `json:"phase,omitempty"`
	CreatedAt   time.Time       `json:"createdAt"`
	StartedAt   *time.Time      `json:"startedAt,omitempty"`
	CompletedAt *time.Time      `json:"completedAt,omitempty"`
	Result      any             `json:"result,omitempty"`
	Error       *JobError       `json:"error,omitempty"`
	Logs        []string        `json:"logs"`
	Request     json.RawMessage `json:"request,omitempty"`
}

// JobSummary is the lightweight representation returned by the job
// collection endpoint. Potentially large request, result, and log payloads
// are available from the individual job endpoint instead.
type JobSummary struct {
	ID          string        `json:"id"`
	Type        OperationType `json:"type"`
	Scope       Scope         `json:"scope,omitempty"`
	Status      JobStatus     `json:"status"`
	Phase       string        `json:"phase,omitempty"`
	CreatedAt   time.Time     `json:"createdAt"`
	StartedAt   *time.Time    `json:"startedAt,omitempty"`
	CompletedAt *time.Time    `json:"completedAt,omitempty"`
	Error       *JobError     `json:"error,omitempty"`
}

type JobError struct {
	Code    string `json:"code"`
	Message string `json:"message"`
	Details any    `json:"details,omitempty"`
}
