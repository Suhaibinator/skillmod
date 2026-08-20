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
	"path"
	"path/filepath"
	"regexp"
	"sort"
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
)

var revisionPattern = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._/+~-]{0,255}$`)
var scpSourcePattern = regexp.MustCompile(`^(?:([A-Za-z0-9._-]+)@)?([A-Za-z0-9._-]+):[^:].+$`)

type GitOptions struct {
	Subdir           string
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
	subdir           string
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
	subdir := strings.Trim(strings.ReplaceAll(options.Subdir, "\\", "/"), "/")
	if subdir != "" {
		if _, err := cleanArchiveName(subdir); err != nil {
			return nil, fmt.Errorf("invalid Git source subdirectory: %w", err)
		}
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
		url: repositoryURL, subdir: subdir, cacheDir: cacheDir, git: gitBinary, offline: options.Offline,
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

func (g *Git) List(ctx context.Context, modulePath string) ([]Version, error) {
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return nil, err
	}
	tags, err := g.tags(ctx, repository, modulePath, "")
	if err != nil {
		return nil, err
	}
	versions := make([]Version, 0, len(tags))
	for version, tag := range tags {
		revision, err := g.resolveRevision(ctx, repository, "refs/tags/"+tag)
		if err != nil {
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

func (g *Git) Resolve(ctx context.Context, modulePath, query string) (Version, error) {
	query = normalizeQuery(query)
	if query == "" {
		query = "latest"
	}
	if err := rejectUnboundedPatchQuery(modulePath, query); err != nil {
		return Version{}, err
	}
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return Version{}, err
	}

	if query == "latest" || query == "upgrade" {
		versions, err := g.List(ctx, modulePath)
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
		query = "HEAD"
	}

	if semver.IsValid(query) {
		if semver.Canonical(query) != query {
			return Version{}, fmt.Errorf("Git version query %q is not canonical; use %q", query, semver.Canonical(query))
		}
		if err := checkVersionMajor(modulePath, query); err != nil {
			return Version{}, err
		}
		if module.IsPseudoVersion(query) {
			revision, revErr := module.PseudoVersionRev(query)
			if revErr != nil {
				return Version{}, fmt.Errorf("parse pseudo-version %q: %w", query, revErr)
			}
			full, revErr := g.resolveRevision(ctx, repository, revision)
			if revErr != nil {
				return Version{}, &NotFoundError{Module: modulePath, Version: query, Source: g.redactedURL()}
			}
			when, revErr := g.revisionTime(ctx, repository, full)
			if revErr != nil {
				return Version{}, revErr
			}
			base, revErr := g.highestAncestorTag(ctx, repository, modulePath, full)
			if revErr != nil {
				return Version{}, revErr
			}
			expected := module.PseudoVersion(pathMajor(modulePath), base, when.UTC(), shortRevision(full))
			if query != expected {
				return Version{}, fmt.Errorf("pseudo-version %s is not canonical for Git revision %s; want %s", query, shortRevision(full), expected)
			}
			return Version{Version: query, Revision: full, Time: when}, nil
		}
		tags, err := g.tags(ctx, repository, modulePath, "")
		if err != nil {
			return Version{}, err
		}
		if tag, ok := tags[query]; ok {
			revision, err := g.resolveRevision(ctx, repository, "refs/tags/"+tag)
			if err != nil {
				return Version{}, err
			}
			when, err := g.revisionTime(ctx, repository, revision)
			return Version{Version: query, Revision: revision, Time: when}, err
		}
		return Version{}, &NotFoundError{Module: modulePath, Version: query, Source: g.redactedURL()}
	}

	if !revisionPattern.MatchString(query) || strings.HasPrefix(query, "-") {
		return Version{}, fmt.Errorf("invalid Git revision query %q", query)
	}
	revision, err := g.resolveRevision(ctx, repository, query)
	if err != nil {
		return Version{}, &NotFoundError{Module: modulePath, Version: query, Source: g.redactedURL()}
	}
	when, err := g.revisionTime(ctx, repository, revision)
	if err != nil {
		return Version{}, err
	}
	base, err := g.highestAncestorTag(ctx, repository, modulePath, revision)
	if err != nil {
		return Version{}, err
	}
	major := pathMajor(modulePath)
	version := module.PseudoVersion(major, base, when.UTC(), shortRevision(revision))
	return Version{Version: version, Revision: revision, Time: when}, nil
}

func (g *Git) Fetch(ctx context.Context, modulePath, version string) (Artifact, error) {
	resolved, err := g.Resolve(ctx, modulePath, version)
	if err != nil {
		return Artifact{}, err
	}
	repository, err := g.ensureRepository(ctx)
	if err != nil {
		return Artifact{}, err
	}
	files, err := g.archiveFiles(ctx, repository, resolved.Revision)
	if err != nil {
		return Artifact{}, err
	}
	var modFile []byte
	for _, file := range files {
		if file.Name == "skill.mod" {
			modFile = append([]byte(nil), file.Data...)
			break
		}
	}
	if modFile == nil {
		return Artifact{}, fmt.Errorf("%s@%s: Git tree has no skill.mod at module root", modulePath, resolved.Version)
	}
	archive, err := BuildZip(modulePath, resolved.Version, files)
	if err != nil {
		return Artifact{}, fmt.Errorf("archive Git module: %w", err)
	}
	return Artifact{
		ModulePath: modulePath,
		Version:    resolved.Version,
		Revision:   resolved.Revision,
		Time:       resolved.Time,
		Mod:        modFile,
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
		_, err = g.run(ctx, "-C", repository, "fetch", "--quiet", "--prune", "--tags", "--force", "origin", "+refs/heads/*:refs/heads/*")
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
	if err := os.Rename(temporary, repository); err != nil {
		if info, statErr := os.Stat(repository); statErr == nil && info.IsDir() {
			return repository, nil
		}
		return "", fmt.Errorf("commit Git cache: %w", err)
	}
	return repository, nil
}

func (g *Git) tags(ctx context.Context, repository, modulePath, mergedRevision string) (map[string]string, error) {
	args := []string{"-C", repository, "tag", "--list"}
	if mergedRevision != "" {
		args = append(args, "--merged", mergedRevision)
	}
	output, err := g.run(ctx, args...)
	if err != nil {
		return nil, fmt.Errorf("list Git tags: %w", err)
	}
	prefix := ""
	if g.subdir != "" {
		prefix = g.subdir + "/"
	}
	versions := make(map[string]string)
	for _, raw := range strings.Fields(string(output)) {
		if !strings.HasPrefix(raw, prefix) {
			continue
		}
		version := strings.TrimPrefix(raw, prefix)
		if !semver.IsValid(version) || semver.Canonical(version) != version || module.IsPseudoVersion(version) || checkVersionMajor(modulePath, version) != nil {
			continue
		}
		if old, exists := versions[version]; exists && old != raw {
			continue
		}
		versions[version] = raw
	}
	return versions, nil
}

func (g *Git) highestAncestorTag(ctx context.Context, repository, modulePath, revision string) (string, error) {
	tags, err := g.tags(ctx, repository, modulePath, revision)
	if err != nil {
		return "", err
	}
	versions := make([]string, 0, len(tags))
	for version := range tags {
		versions = append(versions, version)
	}
	sort.Slice(versions, func(i, j int) bool { return semver.Compare(versions[i], versions[j]) > 0 })
	if len(versions) == 0 {
		return "", nil
	}
	return versions[0], nil
}

func (g *Git) resolveRevision(ctx context.Context, repository, revision string) (string, error) {
	output, err := g.run(ctx, "-C", repository, "rev-parse", "--verify", revision+"^{commit}")
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(output)), nil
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
	if g.subdir != "" {
		args = append(args, g.subdir)
	}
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
		name := strings.TrimSuffix(header.Name, "/")
		if g.subdir != "" {
			prefix := g.subdir + "/"
			if !strings.HasPrefix(name, prefix) {
				continue
			}
			name = strings.TrimPrefix(name, prefix)
		}
		name, err = cleanArchiveName(path.Clean(name))
		if err != nil {
			return nil, err
		}
		if header.Size < 0 || header.Size > g.maxExtractedSize-extracted {
			return abort(fmt.Errorf("Git module exceeds %d-byte extraction limit", g.maxExtractedSize))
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
			return nil, fmt.Errorf("git exited with status %d: %s", exit.ExitCode(), message)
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
		if strings.EqualFold(key, "GIT_ALLOW_PROTOCOL") {
			environment = append(environment[:index], environment[index+1:]...)
			continue
		}
		index++
	}
	command.Env = append(environment, "GIT_ALLOW_PROTOCOL="+protocols)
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

func checkVersionMajor(modulePath, version string) error {
	_, pathMajor, ok := module.SplitPathVersion(modulePath)
	if !ok {
		return fmt.Errorf("invalid module path %q", modulePath)
	}
	return module.CheckPathMajor(version, pathMajor)
}

func pathMajor(modulePath string) string {
	_, pathVersion, ok := module.SplitPathVersion(modulePath)
	if ok && strings.HasPrefix(pathVersion, "/v") {
		return strings.TrimPrefix(pathVersion, "/")
	}
	return "v0"
}

func shortRevision(revision string) string {
	if len(revision) > 12 {
		return revision[:12]
	}
	return revision
}
