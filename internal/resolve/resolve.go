package resolve

import (
	"context"
	"fmt"
	"path/filepath"
	"sort"
	"strings"

	"github.com/suhaibinator/skillmod/internal/modfile"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type replacementRule struct {
	replace modfile.Replace
	layer   int
}

type requirement struct {
	path    string
	version string
	source  modfile.Source
	pos     modfile.Position
	reason  []string
}

type pendingModule struct {
	path    string
	version string
	source  modfile.Source
	reason  []string
}

type loadedModule struct {
	path        string
	version     string
	request     LoadRequest
	replacement *modfile.Replace
	file        *modfile.File
	reason      []string
}

type resolverState struct {
	resolver Resolver
	root     *modfile.File
	layers   []*modfile.File

	pins         map[string]modfile.Pin
	excludes     map[string]map[string]modfile.Exclude
	replacements []replacementRule
	disabled     map[string]modfile.Disable
	uses         []modfile.Use

	selected map[string]string
	sources  map[string]requirement
	loaded   map[string]*loadedModule
	queued   map[string]bool
	queue    []pendingModule
	why      map[string][]string
}

// Resolve is a convenience wrapper around Resolver.Resolve.
func Resolve(ctx context.Context, root *modfile.File, loader Loader, overlays ...*modfile.File) (*Result, error) {
	roots := make([]*modfile.File, 0, 1+len(overlays))
	roots = append(roots, root)
	roots = append(roots, overlays...)
	return (Resolver{Loader: loader}).Resolve(ctx, roots)
}

// Resolve resolves roots[0] as the committed module and roots[1:] as ordered
// overlays. Later overlay pins and replacements take precedence.
func (r Resolver) Resolve(ctx context.Context, roots []*modfile.File) (*Result, error) {
	if r.Loader == nil {
		return nil, &ResolutionError{Message: "resolver requires a loader"}
	}
	if len(roots) == 0 || roots[0] == nil {
		return nil, &ResolutionError{Message: "resolver requires a root manifest"}
	}
	if roots[0].Overlay {
		return nil, &ResolutionError{Message: "first manifest must be a regular skill.mod, not an overlay"}
	}
	if err := modfile.Validate(roots[0]); err != nil {
		return nil, &ResolutionError{Message: "invalid root manifest", Cause: err}
	}
	for i, overlay := range roots[1:] {
		if overlay == nil {
			return nil, &ResolutionError{Message: fmt.Sprintf("overlay %d is nil", i+1)}
		}
		if err := modfile.ValidateOverlay(overlay); err != nil {
			return nil, &ResolutionError{Message: fmt.Sprintf("invalid overlay %d", i+1), Cause: err}
		}
	}

	state := &resolverState{
		resolver: r,
		root:     roots[0],
		layers:   roots,
		pins:     make(map[string]modfile.Pin),
		excludes: make(map[string]map[string]modfile.Exclude),
		disabled: make(map[string]modfile.Disable),
		selected: make(map[string]string),
		sources:  make(map[string]requirement),
		loaded:   make(map[string]*loadedModule),
		queued:   make(map[string]bool),
		why:      make(map[string][]string),
	}
	state.why[state.root.Module] = []string{state.root.Module}
	state.collectLayers()

	for _, layer := range roots {
		for _, req := range layer.Requires {
			reason := []string{state.root.Module, moduleLabel(req.Path, req.Version)}
			if err := state.addRequirement(ctx, requirement{
				path: req.Path, version: req.Version, source: *req.Source, pos: req.Pos, reason: reason,
			}); err != nil {
				return nil, err
			}
		}
	}

	for len(state.queue) > 0 {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		pending := state.queue[0]
		state.queue = state.queue[1:]
		if err := state.load(ctx, pending); err != nil {
			return nil, err
		}
	}

	buildList, err := state.buildList()
	if err != nil {
		return nil, err
	}
	if err := detectModuleCycle(buildList); err != nil {
		return nil, err
	}
	skills, err := state.selectSkills(buildList)
	if err != nil {
		return nil, err
	}
	return &Result{BuildList: buildList, Skills: skills, Why: cloneWhy(state.why)}, nil
}

func (s *resolverState) collectLayers() {
	for layerIndex, layer := range s.layers {
		for _, pin := range layer.Pins {
			s.pins[pin.Path] = pin
		}
		for _, exclude := range layer.Excludes {
			versions := s.excludes[exclude.Path]
			if versions == nil {
				versions = make(map[string]modfile.Exclude)
				s.excludes[exclude.Path] = versions
			}
			versions[exclude.Version] = exclude
		}
		for _, replace := range layer.Replaces {
			s.replacements = append(s.replacements, replacementRule{replace: replace, layer: layerIndex})
		}
		for _, disable := range layer.Disables {
			s.disabled[disable.Target] = disable
		}
		for _, use := range layer.Uses {
			s.uses = append(s.uses, use)
		}
	}
}

func (s *resolverState) addRequirement(ctx context.Context, req requirement) error {
	if req.path == s.root.Module {
		return &ResolutionError{Message: fmt.Sprintf("module %s requires the root module", req.path), Path: req.reason}
	}
	candidate := req.version
	if pin, ok := s.pins[req.path]; ok {
		if semver.Compare(req.version, pin.Version) > 0 {
			return &ResolutionError{
				Message: fmt.Sprintf("pin %s %s is lower than required minimum %s", req.path, pin.Version, req.version),
				Path:    req.reason,
			}
		}
		candidate = pin.Version
		if s.isExcluded(req.path, candidate) {
			return &ResolutionError{Message: fmt.Sprintf("pinned version %s %s is excluded", req.path, candidate), Path: req.reason}
		}
	} else if s.isExcluded(req.path, candidate) {
		next, err := s.nextAllowedVersion(ctx, req.path, candidate, req.source)
		if err != nil {
			return &ResolutionError{Message: fmt.Sprintf("cannot replace excluded version %s %s", req.path, candidate), Path: req.reason, Cause: err}
		}
		candidate = next
	}
	req.version = candidate
	// A replacement makes the original locator irrelevant for that exact
	// request. It must not, however, suppress source-consistency checks for
	// other versions which are not covered by the replacement.
	if s.replacementFor(req.path, candidate) == nil {
		if prior, ok := s.sources[req.path]; ok && !prior.source.Equal(req.source) {
			return &ResolutionError{
				Message: fmt.Sprintf("module %s has conflicting sources %s and %s; add an explicit root replacement", req.path, sourceLabel(prior.source), sourceLabel(req.source)),
				Path:    req.reason,
			}
		} else if !ok {
			s.sources[req.path] = req
		}
	}

	selected, selectedAlready := s.selected[req.path]
	comparison := semver.Compare(candidate, selected)
	resolvedReason := replaceLast(req.reason, moduleLabel(req.path, candidate))
	if !selectedAlready || comparison > 0 {
		s.selected[req.path] = candidate
		s.why[req.path] = append([]string(nil), resolvedReason...)
	} else if comparison == 0 {
		s.recordWhy(req.path, resolvedReason)
	}
	key := moduleKey(req.path, candidate)
	if !s.queued[key] {
		s.queued[key] = true
		s.queue = append(s.queue, pendingModule{
			path: req.path, version: candidate, source: req.source,
			reason: resolvedReason,
		})
	}
	return nil
}

func (s *resolverState) nextAllowedVersion(ctx context.Context, path, minimum string, source modfile.Source) (string, error) {
	request := LoadRequest{
		Path: path, Source: cloneSource(&source), OriginalPath: path, OriginalVersion: minimum,
	}
	versions, err := s.resolver.Loader.Versions(ctx, request)
	if err != nil {
		return "", err
	}
	versions = append([]string(nil), versions...)
	// Validate the entire untrusted loader response before sorting or choosing
	// a candidate. semver.Compare defines an ordering for malformed strings,
	// and returning early on the first usable version could otherwise hide a
	// contract violation later in the response.
	_, pathMajor, ok := module.SplitPathVersion(path)
	if !ok {
		return "", fmt.Errorf("invalid module path %q", path)
	}
	for _, version := range versions {
		if !semver.IsValid(version) || semver.Canonical(version) != version {
			return "", fmt.Errorf("loader returned invalid canonical semantic version %q", version)
		}
		if err := module.CheckPathMajor(version, pathMajor); err != nil {
			return "", fmt.Errorf("loader returned version %s incompatible with %s: %w", version, path, err)
		}
	}
	sort.Slice(versions, func(i, j int) bool { return semver.Compare(versions[i], versions[j]) < 0 })
	for _, version := range versions {
		if semver.Compare(version, minimum) >= 0 && !s.isExcluded(path, version) {
			return version, nil
		}
	}
	return "", fmt.Errorf("no non-excluded version at or above %s", minimum)
}

func (s *resolverState) load(ctx context.Context, pending pendingModule) error {
	request, replacement, err := s.loadRequest(pending.path, pending.version, pending.source)
	if err != nil {
		return &ResolutionError{Message: fmt.Sprintf("cannot resolve replacement for %s %s", pending.path, pending.version), Path: pending.reason, Cause: err}
	}
	file, err := s.resolver.Loader.Load(ctx, request)
	if err != nil {
		return &ResolutionError{Message: fmt.Sprintf("cannot load %s %s", pending.path, pending.version), Path: pending.reason, Cause: err}
	}
	if file == nil {
		return &ResolutionError{Message: fmt.Sprintf("loader returned no manifest for %s %s", pending.path, pending.version), Path: pending.reason}
	}
	if err := modfile.Validate(file); err != nil {
		return &ResolutionError{Message: fmt.Sprintf("invalid manifest for %s %s", pending.path, pending.version), Path: pending.reason, Cause: err}
	}
	expectedModule := request.Path
	if request.Local() {
		expectedModule = pending.path
	}
	if file.Module != expectedModule {
		return &ResolutionError{
			Message: fmt.Sprintf("loaded module declares %s, want %s", file.Module, expectedModule),
			Path:    pending.reason,
		}
	}
	if !request.Local() && file.Source != nil && (request.Source == nil || !file.Source.Equal(*request.Source)) {
		return &ResolutionError{
			Message: fmt.Sprintf("module %s declares source %s, but was requested from %s", file.Module, sourceLabel(*file.Source), sourcePtrLabel(request.Source)),
			Path:    pending.reason,
		}
	}

	node := &loadedModule{
		path: pending.path, version: pending.version, request: request,
		replacement: replacement, file: file, reason: pending.reason,
	}
	s.loaded[moduleKey(pending.path, pending.version)] = node

	for _, req := range file.Requires {
		reason := appendCopy(pending.reason, moduleLabel(req.Path, req.Version))
		if err := s.addRequirement(ctx, requirement{
			path: req.Path, version: req.Version, source: *req.Source, pos: req.Pos, reason: reason,
		}); err != nil {
			return err
		}
	}
	return nil
}

func (s *resolverState) loadRequest(path, version string, source modfile.Source) (LoadRequest, *modfile.Replace, error) {
	request := LoadRequest{
		Path: path, Version: version, Source: cloneSource(&source),
		OriginalPath: path, OriginalVersion: version,
	}
	rule := s.replacementFor(path, version)
	if rule == nil {
		return request, nil, nil
	}
	replacement := rule.replace
	if replacement.IsLocal() {
		request.LocalPath = localReplacementPath(replacement)
		request.Source = nil
		return request, &replacement, nil
	}
	request.Path = replacement.NewPath
	if replacement.NewVersion != "" {
		request.Version = replacement.NewVersion
	}
	if replacement.Source != nil {
		request.Source = cloneSource(replacement.Source)
	}
	if request.Source == nil {
		return LoadRequest{}, nil, fmt.Errorf("non-local replacement must provide an explicit source")
	}
	_, pathMajor, ok := module.SplitPathVersion(request.Path)
	if !ok {
		return LoadRequest{}, nil, fmt.Errorf("invalid replacement module path %q", request.Path)
	}
	if err := module.CheckPathMajor(request.Version, pathMajor); err != nil {
		return LoadRequest{}, nil, err
	}
	return request, &replacement, nil
}

func (s *resolverState) replacementFor(path, version string) *replacementRule {
	var best *replacementRule
	for i := range s.replacements {
		rule := &s.replacements[i]
		if rule.replace.OldPath != path || rule.replace.OldVersion != "" && rule.replace.OldVersion != version {
			continue
		}
		if best == nil || rule.layer > best.layer ||
			rule.layer == best.layer && rule.replace.OldVersion != "" && best.replace.OldVersion == "" {
			best = rule
		}
	}
	return best
}

func (s *resolverState) buildList() ([]Module, error) {
	rootSource := cloneSource(s.root.Source)
	result := []Module{{
		Path: s.root.Module, EffectivePath: s.root.Module, Source: rootSource,
		File: s.root, Root: true, Why: []string{s.root.Module},
	}}
	paths := make([]string, 0, len(s.selected))
	for path := range s.selected {
		paths = append(paths, path)
	}
	sort.Strings(paths)
	for _, path := range paths {
		version := s.selected[path]
		node := s.loaded[moduleKey(path, version)]
		if node == nil {
			return nil, &ResolutionError{Message: fmt.Sprintf("selected module %s %s was not loaded", path, version), Path: s.why[path]}
		}
		result = append(result, Module{
			Path: path, Version: version, Source: cloneSource(node.request.Source),
			EffectivePath: node.request.Path, EffectiveVersion: node.request.Version,
			LocalPath: node.request.LocalPath, Replacement: cloneReplacement(node.replacement),
			File: node.file, Why: append([]string(nil), s.why[path]...),
		})
	}
	return result, nil
}

func (s *resolverState) recordWhy(key string, reason []string) {
	prior, ok := s.why[key]
	if !ok || len(reason) < len(prior) || len(reason) == len(prior) && strings.Join(reason, "\x00") < strings.Join(prior, "\x00") {
		s.why[key] = append([]string(nil), reason...)
	}
}

func (s *resolverState) isExcluded(path, version string) bool {
	_, ok := s.excludes[path][version]
	return ok
}

func detectModuleCycle(modules []Module) error {
	adjacency := make(map[string][]string, len(modules))
	present := make(map[string]bool, len(modules))
	for _, item := range modules {
		present[item.Path] = true
	}
	for _, item := range modules {
		seen := make(map[string]bool)
		for _, req := range item.File.Requires {
			if present[req.Path] && !seen[req.Path] {
				adjacency[item.Path] = append(adjacency[item.Path], req.Path)
				seen[req.Path] = true
			}
		}
		sort.Strings(adjacency[item.Path])
	}
	state := make(map[string]uint8)
	var stack []string
	var visit func(string) error
	visit = func(path string) error {
		state[path] = 1
		stack = append(stack, path)
		for _, next := range adjacency[path] {
			switch state[next] {
			case 0:
				if err := visit(next); err != nil {
					return err
				}
			case 1:
				start := 0
				for start < len(stack) && stack[start] != next {
					start++
				}
				cycle := append(append([]string(nil), stack[start:]...), next)
				return &ResolutionError{Message: "module dependency cycle", Path: cycle}
			}
		}
		stack = stack[:len(stack)-1]
		state[path] = 2
		return nil
	}
	paths := make([]string, 0, len(present))
	for path := range present {
		paths = append(paths, path)
	}
	sort.Strings(paths)
	for _, path := range paths {
		if state[path] == 0 {
			if err := visit(path); err != nil {
				return err
			}
		}
	}
	return nil
}

func localReplacementPath(replacement modfile.Replace) string {
	if filepath.IsAbs(replacement.LocalPath) || replacement.Pos.File == "" {
		return filepath.Clean(replacement.LocalPath)
	}
	return filepath.Clean(filepath.Join(filepath.Dir(replacement.Pos.File), replacement.LocalPath))
}

func cloneReplacement(in *modfile.Replace) *modfile.Replace {
	if in == nil {
		return nil
	}
	out := *in
	out.Source = cloneSource(in.Source)
	return &out
}

func cloneSource(in *modfile.Source) *modfile.Source {
	if in == nil {
		return nil
	}
	out := *in
	return &out
}

func cloneWhy(in map[string][]string) map[string][]string {
	out := make(map[string][]string, len(in))
	for key, value := range in {
		out[key] = append([]string(nil), value...)
	}
	return out
}

func appendCopy(path []string, value string) []string {
	result := make([]string, len(path)+1)
	copy(result, path)
	result[len(path)] = value
	return result
}

func replaceLast(path []string, value string) []string {
	if len(path) == 0 {
		return []string{value}
	}
	result := append([]string(nil), path...)
	result[len(result)-1] = value
	return result
}

func moduleKey(path, version string) string   { return path + "@" + version }
func moduleLabel(path, version string) string { return path + "@" + version }

func sourceLabel(source modfile.Source) string {
	label := fmt.Sprintf("%s %q", source.Kind, source.URL)
	if source.Subdir != "" {
		label += fmt.Sprintf(" subdir %q", source.Subdir)
	}
	return label
}

func sourcePtrLabel(source *modfile.Source) string {
	if source == nil {
		return "<none>"
	}
	return sourceLabel(*source)
}
