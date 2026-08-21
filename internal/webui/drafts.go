package webui

import (
	"fmt"
	"sync"
	"time"
)

type draftStore struct {
	mu       sync.RWMutex
	drafts   map[Scope]Draft
	counters map[Scope]uint64
}

func newDraftStore() *draftStore {
	return &draftStore{
		drafts:   make(map[Scope]Draft),
		counters: make(map[Scope]uint64),
	}
}

func (store *draftStore) get(scope Scope) (Draft, bool) {
	store.mu.RLock()
	defer store.mu.RUnlock()
	draft, ok := store.drafts[scope]
	return cloneDraft(draft), ok
}

func (store *draftStore) put(scope Scope, request PutDraftRequest) (Draft, error) {
	store.mu.Lock()
	defer store.mu.Unlock()

	current, exists := store.drafts[scope]
	if exists {
		if request.DraftRevision == nil || *request.DraftRevision != current.Revision {
			return Draft{}, revisionConflict("draft", current.Revision)
		}
	} else if request.DraftRevision != nil && *request.DraftRevision != 0 {
		return Draft{}, revisionConflict("draft", uint64(0))
	}
	store.counters[scope]++
	draft := Draft{
		Scope:          scope,
		Revision:       store.counters[scope],
		SourceRevision: request.SourceRevision,
		Manifest:       cloneManifest(request.Manifest),
		UpdatedAt:      time.Now().UTC(),
	}
	store.drafts[scope] = draft
	return cloneDraft(draft), nil
}

func (store *draftStore) delete(scope Scope, revision uint64) error {
	store.mu.Lock()
	defer store.mu.Unlock()

	draft, ok := store.drafts[scope]
	if !ok {
		return NewError(404, "draft_not_found", fmt.Sprintf("no %s draft exists", scope), nil)
	}
	if draft.Revision != revision {
		return revisionConflict("draft", draft.Revision)
	}
	delete(store.drafts, scope)
	return nil
}

func (store *draftStore) deleteIfRevision(scope Scope, revision uint64) {
	store.mu.Lock()
	if draft, ok := store.drafts[scope]; ok && draft.Revision == revision {
		delete(store.drafts, scope)
	}
	store.mu.Unlock()
}

func revisionConflict(kind string, current any) *Error {
	return NewError(409, "revision_conflict", fmt.Sprintf("%s revision does not match", kind), map[string]any{"currentRevision": current})
}

func cloneDraft(draft Draft) Draft {
	draft.Manifest = cloneManifest(draft.Manifest)
	return draft
}

func cloneManifest(manifest Manifest) Manifest {
	cloned := manifest
	// Keep collection fields non-nil even when they are empty. The transport
	// contract uses JSON arrays; emitting null makes otherwise valid drafts
	// awkward for clients and can break optimistic UI rendering.
	cloned.Repos = make([]Repository, len(manifest.Repos))
	copy(cloned.Repos, manifest.Repos)
	for i := range cloned.Repos {
		if cloned.Repos[i].Source != nil {
			source := *cloned.Repos[i].Source
			cloned.Repos[i].Source = &source
		}
	}
	cloned.Maps = make([]Mapping, len(manifest.Maps))
	copy(cloned.Maps, manifest.Maps)
	cloned.Replaces = make([]Replacement, len(manifest.Replaces))
	copy(cloned.Replaces, manifest.Replaces)
	cloned.Disables = make([]Disable, len(manifest.Disables))
	copy(cloned.Disables, manifest.Disables)
	return cloned
}
