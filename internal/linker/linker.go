// Package linker projects selected cached skill exports into agent-specific
// repository directories while tracking exactly which links it owns.
package linker

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"

	"github.com/suhaibinator/skillmod/internal/modcache"
)

type Agent string

const (
	AgentCodex   Agent = "codex"
	AgentCursor  Agent = "cursor"
	AgentGemini  Agent = "gemini"
	AgentCopilot Agent = "copilot"
	AgentClaude  Agent = "claude"
)

var validSkillName = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]*$`)

// Export maps a public skill name to an already-validated skill directory.
type Export struct {
	Name string
	Dir  string
}

type Result struct {
	Created   []string
	Updated   []string
	Removed   []string
	Unchanged []string
	Warnings  []string
}

type Linker struct {
	StateRoot        string
	UpdateGitExclude bool
	mu               sync.Mutex
}

type projectState struct {
	Version  int               `json:"version"`
	RepoRoot string            `json:"repo_root"`
	Links    map[string]string `json:"links"`
}

type stagedLink struct {
	relative string
	target   string
	dest     string
	stage    string
	old      string
	existed  bool
}

func New(stateRoot string) (*Linker, error) {
	if stateRoot == "" {
		var err error
		stateRoot, err = modcache.DefaultStateRoot()
		if err != nil {
			return nil, err
		}
	}
	absolute, err := filepath.Abs(stateRoot)
	if err != nil {
		return nil, fmt.Errorf("resolve linker state path: %w", err)
	}
	return &Linker{StateRoot: absolute, UpdateGitExclude: true}, nil
}

// Reconcile uses default user state settings.
func Reconcile(ctx context.Context, repoRoot string, exports []Export, agents []Agent) (Result, error) {
	linker, err := New("")
	if err != nil {
		return Result{}, err
	}
	return linker.Reconcile(ctx, repoRoot, exports, agents)
}

func (linker *Linker) Reconcile(ctx context.Context, repoRoot string, exports []Export, agents []Agent) (Result, error) {
	linker.mu.Lock()
	defer linker.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Result{}, err
	}
	root, err := canonicalDirectory(repoRoot)
	if err != nil {
		return Result{}, fmt.Errorf("resolve repository root: %w", err)
	}
	if len(agents) == 0 {
		agents = DetectAgents(root)
	}
	repoFS, err := os.OpenRoot(root)
	if err != nil {
		return Result{}, fmt.Errorf("open repository root: %w", err)
	}
	defer repoFS.Close()
	targets, err := normalizeExports(exports)
	if err != nil {
		return Result{}, err
	}
	roots, err := projectionRoots(root, agents)
	if err != nil {
		return Result{}, err
	}
	for _, projectionRoot := range roots {
		relativeRoot, err := filepath.Rel(root, projectionRoot)
		if err != nil {
			return Result{}, err
		}
		if err := rejectLinkedProjectionParents(repoFS, relativeRoot); err != nil {
			return Result{}, err
		}
	}
	desired := make(map[string]string, len(targets)*len(roots))
	var native []string
	for _, projectionRoot := range roots {
		for name, target := range targets {
			linkPath := filepath.Join(projectionRoot, name)
			relative, err := filepath.Rel(root, linkPath)
			if err != nil {
				return Result{}, err
			}
			relative = filepath.ToSlash(relative)
			if nativeProjection(repoFS, filepath.FromSlash(relative), target) {
				native = append(native, linkPath)
				continue
			}
			desired[relative] = target
		}
	}

	statePath := linker.statePath(root)
	state, err := readState(statePath, root)
	if err != nil {
		return Result{}, err
	}
	if err := validateCurrentOwnership(repoFS, root, state.Links); err != nil {
		return Result{}, err
	}
	if err := validateDesiredCollisions(repoFS, root, desired, state.Links); err != nil {
		return Result{}, err
	}

	sort.Strings(native)
	result := Result{Unchanged: native}
	var staged []stagedLink
	for _, relative := range sortedKeys(desired) {
		target := desired[relative]
		destination := filepath.FromSlash(relative)
		displayPath := filepath.Join(root, destination)
		if previous, owned := state.Links[relative]; owned {
			if previous == target && linkPointsTo(repoFS, root, destination, target) {
				result.Unchanged = append(result.Unchanged, displayPath)
				continue
			}
		}
		if err := repoFS.MkdirAll(filepath.Dir(destination), 0o755); err != nil {
			cleanupStaged(repoFS, staged)
			return Result{}, fmt.Errorf("create projection directory: %w", err)
		}
		if err := rejectLinkedProjectionParents(repoFS, filepath.Dir(destination)); err != nil {
			cleanupStaged(repoFS, staged)
			return Result{}, err
		}
		stage, err := uniqueSibling(repoFS, destination, ".skillmod-new-")
		if err != nil {
			cleanupStaged(repoFS, staged)
			return Result{}, err
		}
		if err := createDirectoryLink(repoFS, root, stage, target); err != nil {
			_ = removeDirectoryLink(repoFS, stage)
			cleanupStaged(repoFS, staged)
			return Result{}, fmt.Errorf("stage skill link %s: %w", displayPath, err)
		}
		_, statErr := repoFS.Lstat(destination)
		staged = append(staged, stagedLink{relative: relative, target: target, dest: destination, stage: stage, existed: statErr == nil})
	}

	committed := make([]int, 0, len(staged))
	rollback := func() {
		for index := len(committed) - 1; index >= 0; index-- {
			item := &staged[committed[index]]
			_ = removeDirectoryLink(repoFS, item.dest)
			if item.old != "" {
				_ = repoFS.Rename(item.old, item.dest)
			}
		}
		cleanupStaged(repoFS, staged)
	}
	for index := range staged {
		item := &staged[index]
		if err := rejectLinkedProjectionParents(repoFS, filepath.Dir(item.dest)); err != nil {
			rollback()
			return Result{}, err
		}
		if item.existed {
			backup, err := uniqueSibling(repoFS, item.dest, ".skillmod-old-")
			if err != nil {
				rollback()
				return Result{}, err
			}
			if err := repoFS.Rename(item.dest, backup); err != nil {
				rollback()
				return Result{}, fmt.Errorf("stage previous skill link %s: %w", filepath.Join(root, item.dest), err)
			}
			item.old = backup
		}
		if err := repoFS.Rename(item.stage, item.dest); err != nil {
			if item.old != "" {
				_ = repoFS.Rename(item.old, item.dest)
				item.old = ""
			}
			rollback()
			return Result{}, fmt.Errorf("commit skill link %s: %w", filepath.Join(root, item.dest), err)
		}
		item.stage = ""
		committed = append(committed, index)
		if item.existed {
			result.Updated = append(result.Updated, filepath.Join(root, item.dest))
		} else {
			result.Created = append(result.Created, filepath.Join(root, item.dest))
		}
	}

	// First persist a conservative union. If pruning is interrupted, every
	// surviving link remains recognized as owned on the next run.
	union := make(map[string]string, len(state.Links)+len(desired))
	for path, target := range state.Links {
		union[path] = target
	}
	for path, target := range desired {
		union[path] = target
	}
	if err := writeState(statePath, projectState{Version: 1, RepoRoot: root, Links: union}); err != nil {
		rollback()
		return Result{}, err
	}
	for index := range staged {
		if staged[index].old != "" {
			_ = removeDirectoryLink(repoFS, staged[index].old)
			staged[index].old = ""
		}
	}

	for _, relative := range sortedKeys(state.Links) {
		if _, keep := desired[relative]; keep {
			continue
		}
		destination := filepath.Join(root, filepath.FromSlash(relative))
		relativePath := filepath.FromSlash(relative)
		if err := rejectLinkedProjectionParents(repoFS, filepath.Dir(relativePath)); err != nil {
			return result, err
		}
		if _, err := repoFS.Lstat(relativePath); errors.Is(err, fs.ErrNotExist) {
			continue
		} else if err != nil {
			return result, fmt.Errorf("inspect stale skill link %s: %w", destination, err)
		}
		if err := removeDirectoryLink(repoFS, relativePath); err != nil {
			return result, fmt.Errorf("remove stale skill link %s: %w", destination, err)
		}
		result.Removed = append(result.Removed, destination)
	}
	if err := writeState(statePath, projectState{Version: 1, RepoRoot: root, Links: desired}); err != nil {
		return result, err
	}
	if linker.UpdateGitExclude {
		if err := updateGitExclude(ctx, root, sortedKeys(desired)); err != nil {
			result.Warnings = append(result.Warnings, "could not update Git exclude: "+err.Error())
		}
	}
	return result, nil
}

// Verify checks that ownership state exactly matches the requested projection
// and that every managed link still points to the selected export. It performs
// no filesystem mutations.
func (linker *Linker) Verify(repoRoot string, exports []Export, agents []Agent) error {
	linker.mu.Lock()
	defer linker.mu.Unlock()
	root, err := canonicalDirectory(repoRoot)
	if err != nil {
		return fmt.Errorf("resolve repository root: %w", err)
	}
	if len(agents) == 0 {
		agents = DetectAgents(root)
	}
	repoFS, err := os.OpenRoot(root)
	if err != nil {
		return fmt.Errorf("open repository root: %w", err)
	}
	defer repoFS.Close()
	targets, err := normalizeExports(exports)
	if err != nil {
		return err
	}
	roots, err := projectionRoots(root, agents)
	if err != nil {
		return err
	}
	desired := make(map[string]string, len(targets)*len(roots))
	for _, projectionRoot := range roots {
		relativeRoot, err := filepath.Rel(root, projectionRoot)
		if err != nil {
			return err
		}
		if err := rejectLinkedProjectionParents(repoFS, relativeRoot); err != nil {
			return err
		}
		for name, target := range targets {
			destination := filepath.Join(relativeRoot, name)
			if nativeProjection(repoFS, destination, target) {
				continue
			}
			desired[filepath.ToSlash(destination)] = target
		}
	}
	state, err := readState(linker.statePath(root), root)
	if err != nil {
		return err
	}
	for relative, target := range desired {
		ownedTarget, exists := state.Links[relative]
		if !exists {
			return fmt.Errorf("projection path %s is not recorded as managed", filepath.Join(root, filepath.FromSlash(relative)))
		}
		if ownedTarget != target {
			return fmt.Errorf("projection path %s records target %s, want %s", filepath.Join(root, filepath.FromSlash(relative)), ownedTarget, target)
		}
		destination := filepath.FromSlash(relative)
		if _, err := repoFS.Lstat(destination); err != nil {
			return fmt.Errorf("inspect managed projection %s: %w", filepath.Join(root, destination), err)
		}
		if !linkPointsTo(repoFS, root, destination, target) {
			return fmt.Errorf("managed projection %s does not point to %s", filepath.Join(root, destination), target)
		}
	}
	for relative := range state.Links {
		if _, expected := desired[relative]; !expected {
			return fmt.Errorf("ownership state contains stale projection %s", filepath.Join(root, filepath.FromSlash(relative)))
		}
	}
	return nil
}

func DetectAgents(repoRoot string) []Agent {
	type signal struct {
		agent       Agent
		executable  string
		directories []string
	}
	signals := []signal{
		{AgentCodex, "codex", []string{".agents", ".codex"}},
		{AgentCursor, "cursor", []string{".cursor"}},
		{AgentGemini, "gemini", []string{".gemini"}},
		{AgentCopilot, "copilot", []string{".github/copilot"}},
		{AgentClaude, "claude", []string{".claude"}},
	}
	var agents []Agent
	for _, candidate := range signals {
		found := false
		for _, directory := range candidate.directories {
			if info, err := os.Stat(filepath.Join(repoRoot, filepath.FromSlash(directory))); err == nil && info.IsDir() {
				found = true
				break
			}
		}
		if !found {
			_, err := exec.LookPath(candidate.executable)
			found = err == nil
		}
		if found {
			agents = append(agents, candidate.agent)
		}
	}
	if len(agents) == 0 {
		agents = append(agents, AgentCodex)
	}
	return agents
}

func normalizeExports(exports []Export) (map[string]string, error) {
	targets := make(map[string]string, len(exports))
	for _, export := range exports {
		if !validSkillName.MatchString(export.Name) || export.Name == "." || export.Name == ".." {
			return nil, fmt.Errorf("invalid skill export name %q", export.Name)
		}
		target, err := canonicalDirectory(export.Dir)
		if err != nil {
			return nil, fmt.Errorf("resolve export %q: %w", export.Name, err)
		}
		if info, err := os.Stat(filepath.Join(target, "SKILL.md")); err != nil || info.IsDir() {
			if err == nil {
				err = errors.New("is a directory")
			}
			return nil, fmt.Errorf("export %q has no readable SKILL.md: %w", export.Name, err)
		}
		if previous, exists := targets[export.Name]; exists && previous != target {
			return nil, fmt.Errorf("skill export name %q maps to multiple directories", export.Name)
		}
		targets[export.Name] = target
	}
	return targets, nil
}

func projectionRoots(repoRoot string, agents []Agent) ([]string, error) {
	seenAgents := make(map[Agent]struct{}, len(agents))
	seenRoots := make(map[string]struct{}, 2)
	var roots []string
	for _, agent := range agents {
		if _, exists := seenAgents[agent]; exists {
			continue
		}
		seenAgents[agent] = struct{}{}
		var relative string
		switch agent {
		case AgentCodex, AgentCursor, AgentGemini, AgentCopilot:
			relative = filepath.Join(".agents", "skills")
		case AgentClaude:
			relative = filepath.Join(".claude", "skills")
		default:
			return nil, fmt.Errorf("unsupported agent %q", agent)
		}
		root := filepath.Join(repoRoot, relative)
		if _, exists := seenRoots[root]; !exists {
			seenRoots[root] = struct{}{}
			roots = append(roots, root)
		}
	}
	sort.Strings(roots)
	return roots, nil
}

func canonicalDirectory(directory string) (string, error) {
	absolute, err := filepath.Abs(directory)
	if err != nil {
		return "", err
	}
	resolved, err := filepath.EvalSymlinks(absolute)
	if err != nil {
		return "", err
	}
	info, err := os.Stat(resolved)
	if err != nil {
		return "", err
	}
	if !info.IsDir() {
		return "", fmt.Errorf("%s is not a directory", resolved)
	}
	return filepath.Clean(resolved), nil
}

func (linker *Linker) statePath(repoRoot string) string {
	digest := sha256.Sum256([]byte(repoRoot))
	return filepath.Join(linker.StateRoot, "projects", hex.EncodeToString(digest[:])+".json")
}

func readState(path, repoRoot string) (projectState, error) {
	state := projectState{Version: 1, RepoRoot: repoRoot, Links: make(map[string]string)}
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return state, nil
	}
	if err != nil {
		return state, fmt.Errorf("read link ownership state: %w", err)
	}
	if err := json.Unmarshal(data, &state); err != nil {
		return state, fmt.Errorf("decode link ownership state: %w", err)
	}
	if state.Version != 1 || state.RepoRoot != repoRoot || state.Links == nil {
		return state, fmt.Errorf("link ownership state does not match repository %s", repoRoot)
	}
	for relative := range state.Links {
		if !safeProjectionPath(relative) {
			return state, fmt.Errorf("link ownership state contains unsafe path %q", relative)
		}
	}
	return state, nil
}

func writeState(path string, state projectState) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return fmt.Errorf("create link ownership directory: %w", err)
	}
	data, err := json.MarshalIndent(state, "", "  ")
	if err != nil {
		return err
	}
	data = append(data, '\n')
	temporary, err := os.CreateTemp(filepath.Dir(path), ".state-")
	if err != nil {
		return err
	}
	temporaryPath := temporary.Name()
	defer os.Remove(temporaryPath)
	if err := temporary.Chmod(0o600); err != nil {
		_ = temporary.Close()
		return err
	}
	if _, err := temporary.Write(data); err != nil {
		_ = temporary.Close()
		return err
	}
	if err := temporary.Sync(); err != nil {
		_ = temporary.Close()
		return err
	}
	if err := temporary.Close(); err != nil {
		return err
	}
	if err := os.Rename(temporaryPath, path); err != nil {
		return fmt.Errorf("commit link ownership state: %w", err)
	}
	return nil
}

func validateCurrentOwnership(repoFS *os.Root, root string, owned map[string]string) error {
	for relative, target := range owned {
		destination := filepath.FromSlash(relative)
		_, err := repoFS.Lstat(destination)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		if !linkPointsTo(repoFS, root, destination, target) {
			return fmt.Errorf("managed path %s was changed outside skillmod; refusing to overwrite it", filepath.Join(root, destination))
		}
	}
	return nil
}

func validateDesiredCollisions(repoFS *os.Root, root string, desired, owned map[string]string) error {
	for relative := range desired {
		if _, isOwned := owned[relative]; isOwned {
			continue
		}
		destination := filepath.FromSlash(relative)
		if _, err := repoFS.Lstat(destination); err == nil {
			return fmt.Errorf("projection path %s already exists and is not managed by skillmod", filepath.Join(root, destination))
		} else if !errors.Is(err, fs.ErrNotExist) {
			return fmt.Errorf("inspect projection path %s: %w", filepath.Join(root, destination), err)
		}
	}
	return nil
}

func linkPointsTo(repoFS *os.Root, root, linkPath, expected string) bool {
	target, err := repoFS.Readlink(linkPath)
	if err != nil {
		return false
	}
	if !filepath.IsAbs(target) {
		target = filepath.Join(root, filepath.Dir(linkPath), target)
	}
	if normalizeLinkTarget(target) == normalizeLinkTarget(expected) {
		return true
	}
	resolved, err := filepath.EvalSymlinks(target)
	if err != nil {
		return false
	}
	return normalizeLinkTarget(resolved) == normalizeLinkTarget(expected)
}

func nativeProjection(repoFS *os.Root, destination, target string) bool {
	info, err := repoFS.Lstat(destination)
	if err != nil || !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return false
	}
	targetInfo, err := os.Stat(target)
	return err == nil && os.SameFile(info, targetInfo)
}

func normalizeLinkTarget(target string) string {
	target = filepath.Clean(target)
	if strings.HasPrefix(target, `\??\UNC\`) {
		return `\\` + strings.TrimPrefix(target, `\??\UNC\`)
	}
	if strings.HasPrefix(target, `\??\`) {
		return strings.TrimPrefix(target, `\??\`)
	}
	if strings.HasPrefix(target, `\\?\UNC\`) {
		return `\\` + strings.TrimPrefix(target, `\\?\UNC\`)
	}
	return strings.TrimPrefix(target, `\\?\`)
}

func safeProjectionPath(relative string) bool {
	clean := filepath.ToSlash(filepath.Clean(filepath.FromSlash(relative)))
	if clean != relative {
		return false
	}
	parts := strings.Split(clean, "/")
	return len(parts) == 3 && parts[1] == "skills" && (parts[0] == ".agents" || parts[0] == ".claude") && validSkillName.MatchString(parts[2])
}

func rejectLinkedProjectionParents(repoFS *os.Root, relative string) error {
	relative = filepath.Clean(relative)
	if relative == "." {
		return nil
	}
	current := ""
	for _, component := range strings.Split(relative, string(filepath.Separator)) {
		if component == "" || component == "." {
			continue
		}
		current = filepath.Join(current, component)
		info, err := repoFS.Lstat(current)
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		if err != nil {
			return fmt.Errorf("inspect projection parent %s: %w", current, err)
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("projection parent %s must not be a symlink or reparse point", current)
		}
		if !info.IsDir() {
			return fmt.Errorf("projection parent %s is not a directory", current)
		}
	}
	return nil
}

func uniqueSibling(repoFS *os.Root, destination, marker string) (string, error) {
	for attempt := 0; attempt < 100; attempt++ {
		var random [8]byte
		if _, err := rand.Read(random[:]); err != nil {
			return "", fmt.Errorf("generate staging name: %w", err)
		}
		name := filepath.Join(filepath.Dir(destination), "."+filepath.Base(destination)+marker+hex.EncodeToString(random[:]))
		if _, err := repoFS.Lstat(name); errors.Is(err, fs.ErrNotExist) {
			return name, nil
		} else if err != nil {
			return "", err
		}
	}
	return "", errors.New("could not allocate a unique projection staging name")
}

func cleanupStaged(repoFS *os.Root, items []stagedLink) {
	for _, item := range items {
		if item.stage != "" {
			_ = removeDirectoryLink(repoFS, item.stage)
		}
	}
}

func sortedKeys[V any](values map[string]V) []string {
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func updateGitExclude(ctx context.Context, repoRoot string, linkPaths []string) error {
	command := exec.CommandContext(ctx, "git", "-C", repoRoot, "rev-parse", "--git-path", "info/exclude")
	output, err := command.Output()
	if err != nil {
		return nil // A non-Git directory does not need exclusions.
	}
	excludePath := strings.TrimSpace(string(output))
	if !filepath.IsAbs(excludePath) {
		excludePath = filepath.Join(repoRoot, excludePath)
	}
	if err := os.MkdirAll(filepath.Dir(excludePath), 0o755); err != nil {
		return err
	}
	existing, err := os.ReadFile(excludePath)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	const begin = "# BEGIN skillmod generated skill links"
	const end = "# END skillmod generated skill links"
	lines := strings.Split(strings.ReplaceAll(string(existing), "\r\n", "\n"), "\n")
	var kept []string
	inBlock := false
	for _, line := range lines {
		switch line {
		case begin:
			inBlock = true
		case end:
			inBlock = false
		default:
			if !inBlock {
				kept = append(kept, line)
			}
		}
	}
	for len(kept) > 0 && kept[len(kept)-1] == "" {
		kept = kept[:len(kept)-1]
	}
	if len(linkPaths) > 0 {
		if len(kept) > 0 {
			kept = append(kept, "")
		}
		kept = append(kept, begin)
		for _, relative := range linkPaths {
			kept = append(kept, "/"+filepath.ToSlash(relative))
		}
		kept = append(kept, end)
	}
	data := []byte(strings.Join(kept, "\n") + "\n")
	mode := fs.FileMode(0o644)
	if info, statErr := os.Stat(excludePath); statErr == nil {
		mode = info.Mode().Perm()
	}
	temporary, err := os.CreateTemp(filepath.Dir(excludePath), ".exclude-")
	if err != nil {
		return err
	}
	name := temporary.Name()
	defer os.Remove(name)
	if err := temporary.Chmod(mode); err != nil {
		_ = temporary.Close()
		return err
	}
	if _, err := temporary.Write(data); err != nil {
		_ = temporary.Close()
		return err
	}
	if err := temporary.Close(); err != nil {
		return err
	}
	return os.Rename(name, excludePath)
}
