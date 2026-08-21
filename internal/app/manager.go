package app

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/engine"
	"github.com/suhaibinator/skillmod/internal/modfile"
)

const missingRevision = "missing"

// Manager owns structured operations for one repository root.
type Manager struct {
	root  string
	paths config.Paths
	mu    sync.Mutex
}

// NewManager constructs a manager for an existing skillmod workspace.
func NewManager(root string, paths config.Paths) (*Manager, error) {
	if root == "" {
		return nil, errors.New("workspace root is required")
	}
	absolute, err := filepath.Abs(root)
	if err != nil {
		return nil, fmt.Errorf("resolve workspace root: %w", err)
	}
	resolved, err := filepath.EvalSymlinks(absolute)
	if err != nil {
		return nil, fmt.Errorf("resolve workspace root: %w", err)
	}
	info, err := os.Stat(resolved)
	if err != nil {
		return nil, fmt.Errorf("inspect workspace root: %w", err)
	}
	if !info.IsDir() {
		return nil, fmt.Errorf("workspace root %s is not a directory", resolved)
	}
	if paths.Cache == "" || paths.Config == "" || paths.State == "" {
		return nil, errors.New("cache, config, and state paths are required")
	}
	if _, err := modfile.Read(filepath.Join(resolved, "skill.mod")); err != nil {
		return nil, fmt.Errorf("load workspace manifest: %w", err)
	}
	return &Manager{root: filepath.Clean(resolved), paths: paths}, nil
}

// New is a compact alias for NewManager.
func New(root string, paths config.Paths) (*Manager, error) { return NewManager(root, paths) }

func (manager *Manager) Root() string        { return manager.root }
func (manager *Manager) Paths() config.Paths { return manager.paths }

func (manager *Manager) manifestPath(scope Scope) (string, error) {
	switch scope {
	case ScopeRepo:
		return filepath.Join(manager.root, "skill.mod"), nil
	case ScopeLocal:
		return filepath.Join(manager.root, "skill.local.mod"), nil
	case ScopeUser:
		return manager.paths.UserMod(), nil
	default:
		return "", fmt.Errorf("invalid manifest scope %q", scope)
	}
}

// ReadLayer reads one layer and computes a revision over its exact bytes.
// Missing overlay layers are represented as empty overlay manifests.
func (manager *Manager) ReadLayer(scope Scope) (LayerDocument, error) {
	path, err := manager.manifestPath(scope)
	if err != nil {
		return LayerDocument{}, err
	}
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) && scope != ScopeRepo {
		return LayerDocument{
			Scope: scope, Path: path, Present: false, Revision: missingRevision,
			Manifest: manifestFromFile(&modfile.File{Path: path, Overlay: true}),
		}, nil
	}
	if err != nil {
		return LayerDocument{}, err
	}
	var file *modfile.File
	if scope == ScopeRepo {
		file, err = modfile.Parse(path, data)
	} else {
		file, err = modfile.ParseOverlay(path, data)
	}
	if err != nil {
		return LayerDocument{}, err
	}
	return LayerDocument{
		Scope: scope, Path: path, Present: true, Revision: revision(data), Manifest: manifestFromFile(file),
	}, nil
}

// ReadManifest is the compact manifest/revision interface used by draft APIs.
func (manager *Manager) ReadManifest(ctx context.Context, scope Scope) (Manifest, string, error) {
	if err := ctx.Err(); err != nil {
		return Manifest{}, "", err
	}
	document, err := manager.ReadLayer(scope)
	if err != nil {
		return Manifest{}, "", err
	}
	return document.Manifest, document.Revision, nil
}

func revision(data []byte) string {
	digest := sha256.Sum256(data)
	return "sha256:" + hex.EncodeToString(digest[:])
}

// ValidateCandidate validates a layer on its own and in the merged effective
// workspace without changing disk.
func (manager *Manager) ValidateCandidate(scope Scope, candidate Manifest) (Manifest, error) {
	path, err := manager.manifestPath(scope)
	if err != nil {
		return Manifest{}, err
	}
	file := candidate.file(path, scope != ScopeRepo)
	if err := modfile.Validate(file); err != nil {
		return Manifest{}, err
	}
	effective, err := manager.effectiveWith(scope, file)
	if err != nil {
		return Manifest{}, err
	}
	return manifestFromFile(effective), nil
}

// ApplyManifest validates and atomically writes one layer after rechecking its
// optimistic revision. It does not perform network work or sync links; callers
// can queue Sync after this method succeeds.
func (manager *Manager) ApplyManifest(ctx context.Context, request ApplyRequest) (ApplyResult, error) {
	manager.mu.Lock()
	defer manager.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return ApplyResult{}, err
	}
	if !request.Scope.valid() {
		return ApplyResult{}, fmt.Errorf("invalid manifest scope %q", request.Scope)
	}
	current, err := manager.ReadLayer(request.Scope)
	if err != nil {
		return ApplyResult{}, err
	}
	if request.ExpectedRevision == "" {
		return ApplyResult{}, errors.New("expectedRevision is required")
	}
	if current.Revision != request.ExpectedRevision {
		return ApplyResult{}, &ConflictError{Scope: request.Scope, Expected: request.ExpectedRevision, Actual: current.Revision}
	}
	path := current.Path
	candidate := request.Manifest.file(path, request.Scope != ScopeRepo)
	if err := modfile.Validate(candidate); err != nil {
		return ApplyResult{}, err
	}
	effective, err := manager.effectiveWith(request.Scope, candidate)
	if err != nil {
		return ApplyResult{}, err
	}
	if err := ctx.Err(); err != nil {
		return ApplyResult{}, err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return ApplyResult{}, err
	}
	if err := modfile.Write(path, candidate); err != nil {
		return ApplyResult{}, err
	}
	written, err := manager.ReadLayer(request.Scope)
	if err != nil {
		return ApplyResult{}, err
	}
	return ApplyResult{Layer: written, Effective: manifestFromFile(effective)}, nil
}

// WriteManifest is the compact optimistic-write interface used by draft APIs.
func (manager *Manager) WriteManifest(ctx context.Context, scope Scope, expectedRevision string, manifest Manifest) (string, error) {
	result, err := manager.ApplyManifest(ctx, ApplyRequest{Scope: scope, ExpectedRevision: expectedRevision, Manifest: manifest})
	if err != nil {
		return "", err
	}
	return result.Layer.Revision, nil
}

func (manager *Manager) effectiveWith(scope Scope, candidate *modfile.File) (*modfile.File, error) {
	documents := make(map[Scope]*modfile.File, 3)
	for _, layerScope := range []Scope{ScopeRepo, ScopeUser, ScopeLocal} {
		if layerScope == scope {
			documents[layerScope] = candidate.Clone()
			continue
		}
		document, err := manager.ReadLayer(layerScope)
		if err != nil {
			return nil, err
		}
		path, _ := manager.manifestPath(layerScope)
		documents[layerScope] = document.Manifest.file(path, layerScope != ScopeRepo)
	}
	return effectiveFromFiles(documents)
}

func effectiveFromFiles(documents map[Scope]*modfile.File) (*modfile.File, error) {
	if documents[ScopeRepo] == nil {
		return nil, errors.New("repository manifest is required")
	}
	base := engine.Merge(documents[ScopeUser], documents[ScopeRepo])
	effective := engine.Merge(base, documents[ScopeLocal])
	// A merged view is a complete manifest even when its highest-precedence
	// contributor is an overlay.
	effective.Path = documents[ScopeRepo].Path
	effective.Overlay = false
	effective.Module = documents[ScopeRepo].Module
	effective.Skillmod = documents[ScopeRepo].Skillmod
	if err := validateEffective(effective); err != nil {
		return nil, err
	}
	return effective, nil
}

func validateEffective(file *modfile.File) error {
	if err := modfile.Validate(file); err != nil {
		return err
	}
	repositories := make(map[string]struct{}, len(file.Repos))
	for _, repo := range file.Repos {
		repositories[repo.Path] = struct{}{}
	}
	for _, mapping := range file.Maps {
		if _, ok := repositories[mapping.Repo]; !ok {
			return fmt.Errorf("mapping %s references undeclared repository %s", mapping.Alias, mapping.Repo)
		}
	}
	for _, replacement := range file.Replaces {
		if _, ok := repositories[replacement.Repo]; !ok {
			return fmt.Errorf("replacement references undeclared repository %s", replacement.Repo)
		}
	}
	return nil
}
