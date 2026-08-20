package source

import (
	"archive/tar"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"

	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

const (
	defaultGitArchiveLimit int64 = 128 << 20
	defaultGitExtractLimit int64 = 100 << 20
	defaultGitFileLimit          = 10_000
	remoteHEADRef                = "refs/skillmod/origin-head"
)

var fullCommitPattern = regexp.MustCompile(`^(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})$`)
var pseudoRevisionPattern = regexp.MustCompile(`^[0-9a-f]{12}$`)
var scpSourcePattern = regexp.MustCompile(`^(?:([A-Za-z0-9._-]+)@)?([A-Za-z0-9._-]+):[^:].+$`)

type GitOptions struct {
	CacheDir         string
	Git              string
	Offline          bool
	MaxArchiveBytes  int64
	MaxExtractedSize int64
	MaxFiles         int
}

// Git is a direct Git source. It shells out to the user's Git executable so
// configured credential helpers, SSH agents, and URL rewrite rules work as
// they do for normal Git commands.
type Git struct {
	url              string
	cacheDir         string
	git              string
	offline          bool
	maxArchiveBytes  int64
	maxExtractedSize int64
	maxFiles         int
	allowHTTP        bool
}

var gitRepositoryLocks sync.Map

func NewGit(repositoryURL string, options GitOptions) (*Git, error) {
	repositoryURL = strings.TrimSpace(repositoryURL)
	if repositoryURL == "" {
		return nil, errors.New("git source URL is empty")
	}
	allowHTTP, err := validateGitSource(repositoryURL)
	if err != nil {
		return nil, err
	}
	cacheDir := options.CacheDir
	if cacheDir == "" {
		base := os.Getenv("SKILLMODCACHE")
		if base == "" {
			var err error
			base, err = os.UserCacheDir()
			if err != nil {
				return nil, fmt.Errorf("locate user cache: %w", err)
			}
			base = filepath.Join(base, "skillmod")
		}
		cacheDir = filepath.Join(base, "vcs")
	}
	gitBinary := options.Git
	if gitBinary == "" {
		gitBinary = "git"
	}
	maxArchiveBytes := options.MaxArchiveBytes
	if maxArchiveBytes <= 0 {
		maxArchiveBytes = defaultGitArchiveLimit
	}
	maxExtractedSize := options.MaxExtractedSize
	if maxExtractedSize <= 0 {
		maxExtractedSize = defaultGitExtractLimit
	}
	maxFiles := options.MaxFiles
	if maxFiles <= 0 {
		maxFiles = defaultGitFileLimit
	}
	return &Git{
		url: repositoryURL, cacheDir: cacheDir, git: gitBinary, offline: options.Offline,
		maxArchiveBytes: maxArchiveBytes, maxExtractedSize: maxExtractedSize, maxFiles: maxFiles, allowHTTP: allowHTTP,
	}, nil
}

func validateGitSource(repositoryURL string) (allowHTTP bool, err error) {
	if strings.ContainsAny(repositoryURL, "\x00\r\n") {
		return false, errors.New("Git source contains control characters")
	}
	if filepath.IsAbs(repositoryURL) || strings.HasPrefix(repositoryURL, "./") || strings.HasPrefix(repositoryURL, "../") {
		return false, nil
	}
	if _, statErr := os.Stat(repositoryURL); statErr == nil {
		return false, nil
	}
	if !strings.Contains(repositoryURL, "://") {
		if match := scpSourcePattern.FindStringSubmatch(repositoryURL); match != nil {
			if strings.HasPrefix(match[1], "-") {
				return false, errors.New("Git SSH username must not begin with '-'")
			}
			if strings.HasPrefix(match[2], "-") {
				return false, errors.New("Git SSH host must not begin with '-'")
			}
			return false, nil
		}
	}
	parsed, parseErr := url.Parse(repositoryURL)
	if parseErr != nil {
		return false, errors.New("invalid Git source URL")
	}
	scheme := strings.ToLower(parsed.Scheme)
	if parsed.User != nil {
		username := parsed.User.Username()
		if strings.HasPrefix(username, "-") {
			return false, errors.New("Git URL username must not begin with '-'")
		}
		if _, hasPassword := parsed.User.Password(); hasPassword {
			return false, errors.New("Git URL must not embed a password; use local Git credentials")
		}
		// HTTP userinfo may be a bearer token disguised as a username and is
		// exposed in the Git process arguments. SSH's conventional git@host
		// form is intentionally supported.
		if scheme != "ssh" {
			return false, errors.New("Git HTTP URL must not embed userinfo; use local Git credentials")
		}
	}
	host := parsed.Hostname()
	if strings.HasPrefix(host, "-") {
		return false, errors.New("Git URL host must not begin with '-'")
	}
	switch scheme {
	case "https", "ssh":
		if parsed.Hostname() == "" {
			return false, fmt.Errorf("Git %s source has no host", parsed.Scheme)
		}
		return false, nil
	case "http":
		host := strings.TrimSuffix(strings.ToLower(parsed.Hostname()), ".")
		address := net.ParseIP(host)
		if host != "localhost" && (address == nil || !address.IsLoopback()) {
			return false, errors.New("unencrypted Git HTTP is only allowed for loopback sources")
		}
		return true, nil
	case "file":
		host := strings.TrimSuffix(strings.ToLower(parsed.Hostname()), ".")
		if host != "" && host != "localhost" {
			return false, errors.New("Git file URLs may not name a remote host")
		}
		if parsed.Path == "" {
			return false, errors.New("Git file URL has no path")
		}
		return false, nil
	case "git":
		return false, errors.New("insecure git:// sources are not allowed")
	case "":
		return false, errors.New("Git filesystem source must be absolute, explicitly relative, or already exist")
	default:
		return false, fmt.Errorf("unsupported Git transport %q", parsed.Scheme)
	}
}

func (g *Git) List(ctx context.Context, identity string) ([]Version, error) {
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return nil, err
	}
	return g.listVersions(ctx, repository)
}

func (g *Git) listVersions(ctx context.Context, repository string) ([]Version, error) {
	tags, err := g.semanticTags(ctx, repository)
	if err != nil {
		return nil, err
	}
	versions := make([]Version, 0, len(tags))
	for version, tag := range tags {
		revision, err := g.resolveTag(ctx, repository, tag)
		if err != nil {
			if ctx.Err() != nil {
				return nil, ctx.Err()
			}
			var exit *exec.ExitError
			if errors.As(err, &exit) {
				// Git permits tags to point at blobs or trees. Such a tag cannot
				// identify an installable repository revision, so it is not a
				// version even when its name is canonical semantic version syntax.
				continue
			}
			return nil, err
		}
		when, err := g.revisionTime(ctx, repository, revision)
		if err != nil {
			return nil, err
		}
		versions = append(versions, Version{Version: version, Revision: revision, Time: when})
	}
	SortVersions(versions)
	return versions, nil
}

func (g *Git) Resolve(ctx context.Context, identity, query string) (Version, error) {
	query = normalizeQuery(query)
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return Version{}, err
	}
	return g.resolve(ctx, repository, identity, query)
}

func (g *Git) resolve(ctx context.Context, repository, identity, query string) (Version, error) {
	if query == "" {
		query = "latest"
	}
	if query == "latest" {
		versions, err := g.listVersions(ctx, repository)
		if err != nil {
			return Version{}, err
		}
		if len(versions) > 0 {
			for _, version := range versions {
				if semver.Prerelease(version.Version) == "" {
					return version, nil
				}
			}
			return versions[0], nil
		}
		revision, err := g.resolveDefaultRevision(ctx, repository)
		if err != nil {
			return Version{}, &NotFoundError{Module: identity, Version: query, Source: g.redactedURL()}
		}
		return g.versionForRevision(ctx, repository, revision)
	}

	if module.IsPseudoVersion(query) {
		return g.resolvePseudoVersion(ctx, repository, identity, query)
	}

	if semver.IsValid(query) && semver.Canonical(query) == query {
		revision, err := g.resolveTag(ctx, repository, query)
		if err != nil {
			return Version{}, &NotFoundError{Module: identity, Version: query, Source: g.redactedURL()}
		}
		when, err := g.revisionTime(ctx, repository, revision)
		if err != nil {
			return Version{}, err
		}
		return Version{Version: query, Revision: revision, Time: when}, nil
	}

	if fullCommitPattern.MatchString(query) {
		revision, err := g.resolveFullCommit(ctx, repository, query)
		if err != nil {
			return Version{}, &NotFoundError{Module: identity, Version: query, Source: g.redactedURL()}
		}
		return g.versionForRevision(ctx, repository, revision)
	}

	validTag, err := g.validTagName(ctx, query)
	if err != nil {
		return Version{}, err
	}
	if validTag {
		if revision, tagErr := g.resolveTag(ctx, repository, query); tagErr == nil {
			return g.versionForRevision(ctx, repository, revision)
		}
	}

	return Version{}, fmt.Errorf("Git version query %q is not an exact tag or full commit object ID; branches and abbreviated commit IDs are unsupported", query)
}

func (g *Git) resolvePseudoVersion(ctx context.Context, repository, identity, version string) (Version, error) {
	if !semver.IsValid(version) || semver.Canonical(version) != version {
		return Version{}, fmt.Errorf("invalid pseudo-version %q", version)
	}
	revision, err := module.PseudoVersionRev(version)
	if err != nil {
		return Version{}, fmt.Errorf("parse pseudo-version %q: %w", version, err)
	}
	full, err := g.resolvePseudoRevision(ctx, repository, revision)
	if err != nil {
		return Version{}, &NotFoundError{Module: identity, Version: version, Source: g.redactedURL()}
	}
	when, err := g.revisionTime(ctx, repository, full)
	if err != nil {
		return Version{}, err
	}
	wantTime, err := module.PseudoVersionTime(version)
	if err != nil {
		return Version{}, fmt.Errorf("parse pseudo-version timestamp %q: %w", version, err)
	}
	if !when.Equal(wantTime) {
		return Version{}, fmt.Errorf("pseudo-version %s has timestamp %s, but Git revision %s has timestamp %s", version, wantTime.Format(time.RFC3339), shortRevision(full), when.Format(time.RFC3339))
	}
	canonical := module.PseudoVersion("v0", "", when.UTC(), shortRevision(full))
	if version != canonical {
		return Version{}, fmt.Errorf("pseudo-version %s is not canonical for Git revision %s; want %s", version, shortRevision(full), canonical)
	}
	return Version{Version: version, Revision: full, Time: when}, nil
}

func (g *Git) versionForRevision(ctx context.Context, repository, revision string) (Version, error) {
	when, err := g.revisionTime(ctx, repository, revision)
	if err != nil {
		return Version{}, err
	}
	version := module.PseudoVersion("v0", "", when.UTC(), shortRevision(revision))
	return Version{Version: version, Revision: revision, Time: when}, nil
}

func (g *Git) Fetch(ctx context.Context, identity, version string) (Artifact, error) {
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return Artifact{}, err
	}
	resolved, err := g.resolve(ctx, repository, identity, normalizeQuery(version))
	if err != nil {
		return Artifact{}, err
	}
	files, err := g.archiveFiles(ctx, repository, resolved.Revision)
	if err != nil {
		return Artifact{}, err
	}
	archive, err := BuildZip(identity, resolved.Version, files)
	if err != nil {
		return Artifact{}, fmt.Errorf("archive Git repository snapshot: %w", err)
	}
	return Artifact{
		ModulePath: identity,
		Version:    resolved.Version,
		Revision:   resolved.Revision,
		Time:       resolved.Time,
		Zip:        archive,
		Origin:     g.redactedURL(),
	}, nil
}

func (g *Git) ensureRepository(ctx context.Context) (string, error) {
	hash := sha256.Sum256([]byte(g.url))
	repository := filepath.Join(g.cacheDir, "git-"+hex.EncodeToString(hash[:]))
	lockValue, _ := gitRepositoryLocks.LoadOrStore(repository, &sync.Mutex{})
	lock := lockValue.(*sync.Mutex)
	lock.Lock()
	defer lock.Unlock()
	if info, err := os.Stat(repository); err == nil && info.IsDir() {
		if g.offline {
			return repository, nil
		}
		_, err = g.run(
			ctx, "-C", repository, "fetch", "--quiet", "--prune", "--force", "origin",
			"+refs/heads/*:refs/heads/*",
			"+refs/tags/*:refs/tags/*",
			"+HEAD:"+remoteHEADRef,
		)
		if err != nil {
			return "", fmt.Errorf("refresh Git source %s: %w", g.redactedURL(), err)
		}
		return repository, nil
	} else if err != nil && !errors.Is(err, os.ErrNotExist) {
		return "", fmt.Errorf("inspect Git cache: %w", err)
	}
	if g.offline {
		return "", fmt.Errorf("Git source %s is not cached (offline mode)", g.redactedURL())
	}
	if err := os.MkdirAll(g.cacheDir, 0o755); err != nil {
		return "", fmt.Errorf("create Git cache: %w", err)
	}
	temporary, err := os.MkdirTemp(g.cacheDir, ".git-clone-")
	if err != nil {
		return "", fmt.Errorf("create Git cache staging directory: %w", err)
	}
	if err := os.Remove(temporary); err != nil {
		return "", err
	}
	defer os.RemoveAll(temporary)
	if _, err := g.run(ctx, "clone", "--mirror", "--quiet", "--", g.url, temporary); err != nil {
		return "", fmt.Errorf("clone Git source %s: %w", g.redactedURL(), err)
	}
	// A mirror clone records the remote's initial HEAD as its own HEAD, but later
	// fetches do not update that symbolic ref when the default branch changes.
	// Keep a private direct ref which refreshes from remote HEAD on every fetch.
	if _, err := g.run(ctx, "-C", temporary, "update-ref", remoteHEADRef, "HEAD"); err != nil {
		return "", fmt.Errorf("record Git source HEAD for %s: %w", g.redactedURL(), err)
	}
	if err := os.Rename(temporary, repository); err != nil {
		if info, statErr := os.Stat(repository); statErr == nil && info.IsDir() {
			return repository, nil
		}
		return "", fmt.Errorf("commit Git cache: %w", err)
	}
	return repository, nil
}

func (g *Git) semanticTags(ctx context.Context, repository string) (map[string]string, error) {
	args := []string{"-C", repository, "tag", "--list"}
	output, err := g.run(ctx, args...)
	if err != nil {
		return nil, fmt.Errorf("list Git tags: %w", err)
	}
	versions := make(map[string]string)
	for _, raw := range strings.Fields(string(output)) {
		if !semver.IsValid(raw) || semver.Canonical(raw) != raw || module.IsPseudoVersion(raw) {
			continue
		}
		versions[raw] = raw
	}
	return versions, nil
}

func (g *Git) validTagName(ctx context.Context, tag string) (bool, error) {
	if tag == "" || len(tag) > 1024 || strings.ContainsAny(tag, "\x00\r\n") {
		return false, nil
	}
	_, err := g.run(ctx, "check-ref-format", "refs/tags/"+tag)
	if err == nil {
		return true, nil
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return false, nil
	}
	return false, fmt.Errorf("validate Git tag name %q: %w", tag, err)
}

func (g *Git) resolveTag(ctx context.Context, repository, tag string) (string, error) {
	return g.resolveRevision(ctx, repository, "refs/tags/"+tag)
}

func (g *Git) resolveFullCommit(ctx context.Context, repository, objectID string) (string, error) {
	output, err := g.run(ctx, "-C", repository, "cat-file", "-t", objectID)
	if err != nil || strings.TrimSpace(string(output)) != "commit" {
		return "", errors.New("Git object is not a commit")
	}
	revision, err := g.resolveRevision(ctx, repository, objectID)
	if err != nil {
		return "", err
	}
	if !strings.EqualFold(revision, objectID) {
		return "", errors.New("Git did not resolve the full commit object ID exactly")
	}
	return revision, nil
}

func (g *Git) resolvePseudoRevision(ctx context.Context, repository, prefix string) (string, error) {
	if !pseudoRevisionPattern.MatchString(prefix) {
		return "", errors.New("invalid pseudo-version revision")
	}
	output, err := g.run(ctx, "-C", repository, "rev-parse", "--disambiguate="+prefix)
	if err != nil {
		return "", err
	}
	candidates := strings.Fields(string(output))
	return selectDisambiguatedCommit(prefix, candidates, func(objectID string) (string, error) {
		output, err := g.run(ctx, "-C", repository, "cat-file", "-t", objectID)
		return strings.TrimSpace(string(output)), err
	})
}

func selectDisambiguatedCommit(prefix string, candidates []string, objectType func(string) (string, error)) (string, error) {
	var commit string
	seen := make(map[string]struct{}, len(candidates))
	for _, candidate := range candidates {
		candidate = strings.ToLower(strings.TrimSpace(candidate))
		if !fullCommitPattern.MatchString(candidate) || shortRevision(candidate) != prefix {
			continue
		}
		if _, exists := seen[candidate]; exists {
			continue
		}
		seen[candidate] = struct{}{}
		kind, err := objectType(candidate)
		if err != nil {
			return "", err
		}
		if kind != "commit" {
			continue
		}
		if commit != "" {
			return "", errors.New("pseudo-version revision is ambiguous")
		}
		commit = candidate
	}
	if commit == "" {
		return "", errors.New("pseudo-version revision does not identify a commit")
	}
	return commit, nil
}

func (g *Git) resolveRevision(ctx context.Context, repository, revision string) (string, error) {
	output, err := g.run(ctx, "-C", repository, "rev-parse", "--verify", revision+"^{commit}")
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(output)), nil
}

func (g *Git) resolveDefaultRevision(ctx context.Context, repository string) (string, error) {
	revision, err := g.resolveRevision(ctx, repository, remoteHEADRef)
	if err == nil {
		return revision, nil
	}
	// Mirrors created by older Skillmod versions do not have the private ref.
	// Offline mode cannot refresh them, so retain their captured clone-time HEAD
	// as a compatibility fallback.
	return g.resolveRevision(ctx, repository, "HEAD")
}

func (g *Git) revisionTime(ctx context.Context, repository, revision string) (time.Time, error) {
	output, err := g.run(ctx, "-C", repository, "show", "-s", "--format=%cI", revision)
	if err != nil {
		return time.Time{}, fmt.Errorf("read Git revision time: %w", err)
	}
	when, err := time.Parse(time.RFC3339, strings.TrimSpace(string(output)))
	if err != nil {
		return time.Time{}, fmt.Errorf("parse Git revision time: %w", err)
	}
	return when.UTC().Truncate(time.Second), nil
}

func (g *Git) archiveFiles(ctx context.Context, repository, revision string) ([]File, error) {
	args := []string{"-C", repository, "archive", "--format=tar", revision}
	command := g.command(ctx, args...)
	stdout, err := command.StdoutPipe()
	if err != nil {
		return nil, fmt.Errorf("open Git archive stream: %w", err)
	}
	var stderr limitedBuffer
	stderr.limit = 64 << 10
	command.Stderr = &stderr
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("start Git archive: %w", err)
	}
	waited := false
	abort := func(cause error) ([]File, error) {
		_ = command.Process.Kill()
		_ = command.Wait()
		waited = true
		return nil, cause
	}
	defer func() {
		if !waited {
			_ = command.Process.Kill()
			_ = command.Wait()
		}
	}()
	counted := &countingReader{reader: stdout}
	limited := &io.LimitedReader{R: counted, N: g.maxArchiveBytes + 1}
	reader := tar.NewReader(limited)
	files := make([]File, 0)
	var extracted int64
	entries := 0
	for {
		header, err := reader.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			if counted.bytes > g.maxArchiveBytes {
				return abort(fmt.Errorf("Git archive exceeds %d-byte raw archive limit", g.maxArchiveBytes))
			}
			return abort(fmt.Errorf("read Git archive: %w", err))
		}
		entries++
		if entries > g.maxFiles {
			return abort(fmt.Errorf("Git archive contains more than %d entries", g.maxFiles))
		}
		if header.Typeflag == tar.TypeDir {
			continue
		}
		if header.Typeflag == tar.TypeXHeader || header.Typeflag == tar.TypeXGlobalHeader {
			continue
		}
		if header.Typeflag != tar.TypeReg && header.Typeflag != tar.TypeRegA {
			return nil, fmt.Errorf("Git archive contains unsupported non-regular path %q", header.Name)
		}
		name, err := cleanArchiveName(header.Name)
		if err != nil {
			return nil, err
		}
		if header.Size < 0 || header.Size > g.maxExtractedSize-extracted {
			return abort(fmt.Errorf("Git repository snapshot exceeds %d-byte extraction limit", g.maxExtractedSize))
		}
		data, err := io.ReadAll(io.LimitReader(reader, header.Size+1))
		if err != nil {
			return abort(fmt.Errorf("read Git archive path %q: %w", name, err))
		}
		if int64(len(data)) != header.Size {
			if counted.bytes > g.maxArchiveBytes {
				return abort(fmt.Errorf("Git archive exceeds %d-byte raw archive limit", g.maxArchiveBytes))
			}
			return abort(fmt.Errorf("Git archive path %q has invalid size", name))
		}
		extracted += int64(len(data))
		files = append(files, File{Name: name, Mode: fs.FileMode(header.Mode), Data: data})
	}
	if _, err := io.Copy(io.Discard, limited); err != nil {
		return abort(fmt.Errorf("drain Git archive: %w", err))
	}
	if counted.bytes > g.maxArchiveBytes {
		return abort(fmt.Errorf("Git archive exceeds %d-byte raw archive limit", g.maxArchiveBytes))
	}
	if err := command.Wait(); err != nil {
		waited = true
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		message := strings.ReplaceAll(strings.TrimSpace(stderr.String()), g.url, g.redactedURL())
		if message != "" {
			return nil, fmt.Errorf("archive Git revision: %w: %s", err, message)
		}
		return nil, fmt.Errorf("archive Git revision: %w", err)
	}
	waited = true
	return files, nil
}

type countingReader struct {
	reader io.Reader
	bytes  int64
}

func (reader *countingReader) Read(buffer []byte) (int, error) {
	count, err := reader.reader.Read(buffer)
	reader.bytes += int64(count)
	return count, err
}

type limitedBuffer struct {
	data  []byte
	limit int
}

func (buffer *limitedBuffer) Write(data []byte) (int, error) {
	length := len(data)
	remaining := buffer.limit - len(buffer.data)
	if remaining > 0 {
		if remaining > len(data) {
			remaining = len(data)
		}
		buffer.data = append(buffer.data, data[:remaining]...)
	}
	return length, nil
}

func (buffer *limitedBuffer) String() string { return string(buffer.data) }

type gitCommandExitError struct {
	cause   *exec.ExitError
	message string
}

func (err *gitCommandExitError) Error() string {
	return fmt.Sprintf("git exited with status %d: %s", err.cause.ExitCode(), err.message)
}

func (err *gitCommandExitError) Unwrap() error { return err.cause }

func (g *Git) run(ctx context.Context, args ...string) ([]byte, error) {
	command := g.command(ctx, args...)
	output, err := command.Output()
	if err == nil {
		return output, nil
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		message := strings.TrimSpace(string(exit.Stderr))
		message = strings.ReplaceAll(message, g.url, g.redactedURL())
		if message != "" {
			return nil, &gitCommandExitError{cause: exit, message: message}
		}
	}
	return nil, err
}

func (g *Git) command(ctx context.Context, args ...string) *exec.Cmd {
	// Prevent Git from dispatching an untrusted locator to a custom
	// git-remote-* helper. HTTP is enabled only for an explicitly loopback URL.
	protocols := "file:https:ssh"
	if g.allowHTTP {
		protocols += ":http"
	}
	arguments := append([]string{"-c", "http.followRedirects=false"}, args...)
	command := exec.CommandContext(ctx, g.git, arguments...)
	environment := os.Environ()
	for index := 0; index < len(environment); {
		key, _, _ := strings.Cut(environment[index], "=")
		if strings.EqualFold(key, "GIT_ALLOW_PROTOCOL") || strings.EqualFold(key, "GIT_NO_REPLACE_OBJECTS") {
			environment = append(environment[:index], environment[index+1:]...)
			continue
		}
		index++
	}
	command.Env = append(environment, "GIT_ALLOW_PROTOCOL="+protocols, "GIT_NO_REPLACE_OBJECTS=1")
	return command
}

func (g *Git) redactedURL() string {
	parsed, err := url.Parse(g.url)
	if err != nil || parsed.User == nil {
		return g.url
	}
	parsed.User = url.User(parsed.User.Username())
	return parsed.String()
}

func shortRevision(revision string) string {
	if len(revision) > 12 {
		return revision[:12]
	}
	return revision
}
