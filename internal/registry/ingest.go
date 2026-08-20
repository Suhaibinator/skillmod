package registry

import (
	"archive/tar"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"net"
	"net/url"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/suhaibinator/skillmod/internal/source"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type IPResolver interface {
	LookupIPAddr(context.Context, string) ([]net.IPAddr, error)
}

type IngestFetchFunc func(context.Context, IngestJob, net.IP, IngestWorkerConfig) (source.Artifact, error)

type IngestWorkerConfig struct {
	Workers            int
	PollInterval       time.Duration
	JobTimeout         time.Duration
	DNSResolveTimeout  time.Duration
	MaxRepositoryBytes int64
	MaxGitOutputBytes  int64
	MaxExtractedBytes  int64
	MaxFiles           int
	WorkDir            string
	GitBinary          string
	Resolver           IPResolver
	Fetch              IngestFetchFunc
	Logger             *slog.Logger
}

func (c IngestWorkerConfig) withDefaults() IngestWorkerConfig {
	if c.Workers <= 0 {
		c.Workers = 2
	}
	if c.Workers > 32 {
		c.Workers = 32
	}
	if c.PollInterval <= 0 {
		c.PollInterval = 250 * time.Millisecond
	}
	if c.JobTimeout <= 0 {
		c.JobTimeout = 2 * time.Minute
	}
	if c.DNSResolveTimeout <= 0 {
		c.DNSResolveTimeout = 5 * time.Second
	}
	if c.MaxRepositoryBytes <= 0 {
		c.MaxRepositoryBytes = 250 << 20
	}
	if c.MaxGitOutputBytes <= 0 {
		c.MaxGitOutputBytes = 1 << 20
	}
	if c.MaxExtractedBytes <= 0 {
		c.MaxExtractedBytes = 100 << 20
	}
	if c.MaxFiles <= 0 {
		c.MaxFiles = 10_000
	}
	if c.GitBinary == "" {
		c.GitBinary = "git"
	}
	if c.Resolver == nil {
		c.Resolver = net.DefaultResolver
	}
	if c.Fetch == nil {
		c.Fetch = fetchGitIngest
	}
	if c.Logger == nil {
		c.Logger = slog.Default()
	}
	return c
}

type IngestWorker struct {
	db       *DB
	registry Config
	config   IngestWorkerConfig
}

func NewIngestWorker(db *DB, registryConfig Config, workerConfig IngestWorkerConfig) *IngestWorker {
	registryConfig = registryConfig.withDefaults()
	if workerConfig.MaxExtractedBytes <= 0 {
		workerConfig.MaxExtractedBytes = registryConfig.MaxExtractedSize
	}
	if workerConfig.MaxFiles <= 0 {
		workerConfig.MaxFiles = registryConfig.MaxFiles
	}
	return &IngestWorker{db: db, registry: registryConfig, config: workerConfig.withDefaults()}
}

// Run processes jobs until ctx is cancelled. Interrupted running jobs are
// re-queued on the next Run invocation.
func (w *IngestWorker) Run(ctx context.Context) error {
	if err := w.db.ResetRunningIngestJobs(ctx, time.Now()); err != nil {
		return err
	}
	var group sync.WaitGroup
	for i := 0; i < w.config.Workers; i++ {
		group.Add(1)
		go func() {
			defer group.Done()
			w.loop(ctx)
		}()
	}
	<-ctx.Done()
	group.Wait()
	return nil
}

func (w *IngestWorker) loop(ctx context.Context) {
	timer := time.NewTimer(0)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-timer.C:
		}
		job, err := w.db.ClaimIngestJob(ctx, time.Now())
		if errors.Is(err, ErrNotFound) {
			timer.Reset(w.config.PollInterval)
			continue
		}
		if err != nil {
			if ctx.Err() == nil {
				w.config.Logger.Error("claim Git ingest job", "error", err)
			}
			timer.Reset(w.config.PollInterval)
			continue
		}
		w.process(ctx, job)
		timer.Reset(0)
	}
}

func (w *IngestWorker) process(parent context.Context, job IngestJob) {
	ctx, cancel := context.WithTimeout(parent, w.config.JobTimeout)
	defer cancel()
	ip, err := w.resolvePublic(ctx, job.SourceURL)
	if err == nil {
		var artifact source.Artifact
		artifact, err = w.config.Fetch(ctx, job, ip, w.config)
		if err == nil {
			err = w.publish(ctx, job, artifact)
		}
	}
	status, message := "complete", ""
	if err != nil {
		if parent.Err() != nil {
			status = "queued"
		} else {
			status, message = "failed", sanitizeJobError(err)
		}
	}
	finishCtx, finishCancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer finishCancel()
	if finishErr := w.db.FinishIngestJob(finishCtx, job.ID, status, message, time.Now()); finishErr != nil && !errors.Is(finishErr, ErrNotFound) {
		w.config.Logger.Error("finish Git ingest job", "job", job.ID, "error", finishErr)
	}
}

func (w *IngestWorker) resolvePublic(ctx context.Context, raw string) (net.IP, error) {
	if err := validatePublicHTTPS(raw); err != nil {
		return nil, err
	}
	u, _ := url.Parse(raw)
	if literal := net.ParseIP(u.Hostname()); literal != nil {
		if !isPublicIP(literal) {
			return nil, errors.New("Git source resolves to a non-public IP address")
		}
		return literal, nil
	}
	resolveCtx, cancel := context.WithTimeout(ctx, w.config.DNSResolveTimeout)
	defer cancel()
	addresses, err := w.config.Resolver.LookupIPAddr(resolveCtx, u.Hostname())
	if err != nil {
		return nil, fmt.Errorf("resolve Git source host: %w", err)
	}
	if len(addresses) == 0 {
		return nil, errors.New("Git source host has no IP addresses")
	}
	ips := make([]net.IP, 0, len(addresses))
	for _, address := range addresses {
		if !isPublicIP(address.IP) {
			return nil, fmt.Errorf("Git source host resolves to non-public address %s", address.IP)
		}
		ips = append(ips, append(net.IP(nil), address.IP...))
	}
	sort.Slice(ips, func(i, j int) bool {
		i4, j4 := ips[i].To4() != nil, ips[j].To4() != nil
		if i4 != j4 {
			return i4
		}
		return bytes.Compare(ips[i], ips[j]) < 0
	})
	return ips[0], nil
}

func (w *IngestWorker) publish(ctx context.Context, job IngestJob, artifact source.Artifact) error {
	if artifact.ModulePath != job.ModulePath || artifact.Version != job.Version {
		return fmt.Errorf("Git fetch returned %s@%s; want %s@%s", artifact.ModulePath, artifact.Version, job.ModulePath, job.Version)
	}
	m, err := w.db.GetModule(ctx, job.ModulePath)
	if err != nil {
		return err
	}
	if m.Namespace != job.Namespace || m.SourceKind != "git" || strings.TrimRight(m.SourceURL, "/") != strings.TrimRight(job.SourceURL, "/") {
		return errors.New("Git module metadata changed while ingest was queued")
	}
	contentHash, err := validateModuleArtifact(m, job.Version, artifact.Mod, artifact.Zip, w.registry)
	if err != nil {
		return err
	}
	published := time.Now().UTC()
	infoTime := artifact.Time.UTC()
	if infoTime.IsZero() {
		infoTime = published
	}
	info := versionInfo{Version: job.Version, Time: infoTime, Revision: artifact.Revision, ContentHash: contentHash, Origin: versionOrigin{VCS: "git", URL: job.SourceURL, Hash: artifact.Revision}}
	infoBytes, err := json.Marshal(info)
	if err != nil {
		return fmt.Errorf("encode version metadata: %w", err)
	}
	err = w.db.PublishVersion(ctx, Version{ModulePath: job.ModulePath, Version: job.Version, PublishedAt: published, Info: infoBytes, Mod: artifact.Mod, Zip: artifact.Zip, ContentHash: contentHash, SourceRevision: artifact.Revision}, published)
	if errors.Is(err, ErrConflict) {
		return errors.New("version is immutable and already exists")
	}
	return err
}

func fetchGitIngest(ctx context.Context, job IngestJob, pinnedIP net.IP, cfg IngestWorkerConfig) (source.Artifact, error) {
	work, err := makeIngestWorkDir(cfg.WorkDir)
	if err != nil {
		return source.Artifact{}, err
	}
	defer os.RemoveAll(work)
	repository := filepath.Join(work, "repository.git")
	template := filepath.Join(work, "empty-template")
	if err := os.Mkdir(template, 0o700); err != nil {
		return source.Artifact{}, err
	}
	if _, err := runGitCapture(ctx, cfg, "", cfg.GitBinary, "init", "--bare", "--quiet", "--template="+template, repository); err != nil {
		return source.Artifact{}, fmt.Errorf("initialize Git ingest: %w", err)
	}
	ref := "refs/tags/" + job.Version
	if module.IsPseudoVersion(job.Version) {
		ref, err = module.PseudoVersionRev(job.Version)
		if err != nil {
			return source.Artifact{}, err
		}
	}
	securityArgs, err := gitNetworkSecurityArgs(job.SourceURL, pinnedIP)
	if err != nil {
		return source.Artifact{}, err
	}
	args := append(securityArgs, "-C", repository, "fetch", "--quiet", "--depth=1", "--no-tags", "--force", "--", job.SourceURL, ref)
	if _, err := runGitCapture(ctx, cfg, repository, cfg.GitBinary, args...); err != nil {
		return source.Artifact{}, fmt.Errorf("fetch Git source: %w", err)
	}
	if module.IsPseudoVersion(job.Version) {
		shallowOutput, shallowErr := runGitCapture(ctx, cfg, "", cfg.GitBinary, "-C", repository, "rev-parse", "--is-shallow-repository")
		if shallowErr != nil {
			return source.Artifact{}, fmt.Errorf("inspect Git history: %w", shallowErr)
		}
		fullArgs := append(securityArgs, "-C", repository, "fetch", "--quiet")
		if strings.TrimSpace(string(shallowOutput)) == "true" {
			fullArgs = append(fullArgs, "--unshallow")
		}
		fullArgs = append(fullArgs, "--tags", "--force", "--", job.SourceURL, ref)
		if _, err := runGitCapture(ctx, cfg, repository, cfg.GitBinary, fullArgs...); err != nil {
			return source.Artifact{}, fmt.Errorf("fetch Git ancestry for pseudo-version validation: %w", err)
		}
	}
	revisionOut, err := runGitCapture(ctx, cfg, "", cfg.GitBinary, "-C", repository, "rev-parse", "--verify", "FETCH_HEAD^{commit}")
	if err != nil {
		return source.Artifact{}, fmt.Errorf("resolve fetched Git revision: %w", err)
	}
	revision := strings.TrimSpace(string(revisionOut))
	if len(revision) != 40 && len(revision) != 64 {
		return source.Artifact{}, errors.New("Git returned an invalid commit hash")
	}
	timeOut, err := runGitCapture(ctx, cfg, "", cfg.GitBinary, "-C", repository, "show", "-s", "--format=%cI", revision)
	if err != nil {
		return source.Artifact{}, fmt.Errorf("read Git revision time: %w", err)
	}
	commitTime, err := time.Parse(time.RFC3339, strings.TrimSpace(string(timeOut)))
	if err != nil {
		return source.Artifact{}, fmt.Errorf("parse Git revision time: %w", err)
	}
	commitTime = commitTime.UTC().Truncate(time.Second)
	if module.IsPseudoVersion(job.Version) {
		wantRevision, _ := module.PseudoVersionRev(job.Version)
		if !strings.HasPrefix(revision, wantRevision) {
			return source.Artifact{}, errors.New("pseudo-version does not match fetched Git revision")
		}
		base, baseErr := highestIngestAncestorTag(ctx, cfg, repository, job.ModulePath, revision)
		expected, expectedErr := expectedIngestPseudoVersion(job.ModulePath, base, commitTime, revision)
		if baseErr != nil || expectedErr != nil || expected != job.Version {
			return source.Artifact{}, errors.New("pseudo-version does not match fetched Git revision and timestamp")
		}
	}
	files, err := archiveGitTree(ctx, cfg, repository, revision)
	if err != nil {
		return source.Artifact{}, err
	}
	var modBytes []byte
	for _, file := range files {
		if file.Name == "skill.mod" {
			modBytes = append([]byte(nil), file.Data...)
			break
		}
	}
	if modBytes == nil {
		return source.Artifact{}, errors.New("Git tree has no skill.mod at module root")
	}
	archive, err := source.BuildZip(job.ModulePath, job.Version, files)
	if err != nil {
		return source.Artifact{}, err
	}
	return source.Artifact{ModulePath: job.ModulePath, Version: job.Version, Revision: revision, Time: commitTime, Mod: modBytes, Zip: archive, Origin: job.SourceURL}, nil
}

func highestIngestAncestorTag(ctx context.Context, cfg IngestWorkerConfig, repository, modulePath, revision string) (string, error) {
	output, err := runGitCapture(ctx, cfg, "", cfg.GitBinary, "-C", repository, "tag", "--merged", revision, "--list")
	if err != nil {
		return "", err
	}
	return highestCanonicalIngestTag(modulePath, string(output))
}

func highestCanonicalIngestTag(modulePath, output string) (string, error) {
	_, pathMajor, ok := module.SplitPathVersion(modulePath)
	if !ok {
		return "", fmt.Errorf("invalid module path %q", modulePath)
	}
	var versions []string
	for _, tag := range strings.Fields(string(output)) {
		if !semver.IsValid(tag) || semver.Canonical(tag) != tag || module.IsPseudoVersion(tag) || module.CheckPathMajor(tag, pathMajor) != nil {
			continue
		}
		versions = append(versions, tag)
	}
	sort.Slice(versions, func(i, j int) bool { return semver.Compare(versions[i], versions[j]) > 0 })
	if len(versions) == 0 {
		return "", nil
	}
	return versions[0], nil
}

func expectedIngestPseudoVersion(modulePath, base string, commitTime time.Time, revision string) (string, error) {
	_, pathVersion, ok := module.SplitPathVersion(modulePath)
	if !ok {
		return "", fmt.Errorf("invalid module path %q", modulePath)
	}
	major := "v0"
	if strings.HasPrefix(pathVersion, "/v") {
		major = strings.TrimPrefix(pathVersion, "/")
	}
	if len(revision) < 12 {
		return "", errors.New("Git revision is too short")
	}
	return module.PseudoVersion(major, base, commitTime, revision[:12]), nil
}

func gitNetworkSecurityArgs(raw string, pinnedIP net.IP) ([]string, error) {
	u, err := url.Parse(raw)
	if err != nil {
		return nil, err
	}
	port := u.Port()
	if port == "" {
		port = "443"
	}
	address := pinnedIP.String()
	if pinnedIP.To4() == nil {
		address = "[" + address + "]"
	}
	resolve := u.Hostname() + ":" + port + ":" + address
	return []string{
		"-c", "credential.helper=", "-c", "core.askPass=", "-c", "http.followRedirects=false",
		"-c", "http.curloptResolve=" + resolve,
		"-c", "protocol.file.allow=never", "-c", "protocol.ext.allow=never", "-c", "protocol.ssh.allow=never",
		"-c", "protocol.git.allow=never", "-c", "protocol.http.allow=never", "-c", "protocol.https.allow=always",
	}, nil
}

func makeIngestWorkDir(base string) (string, error) {
	if base != "" {
		if err := os.MkdirAll(base, 0o700); err != nil {
			return "", err
		}
	}
	return os.MkdirTemp(base, "skillmodd-ingest-")
}

type cappedBuffer struct {
	buffer   bytes.Buffer
	max      int64
	written  int64
	exceeded bool
}

func (b *cappedBuffer) Write(p []byte) (int, error) {
	b.written += int64(len(p))
	remaining := b.max - int64(b.buffer.Len())
	if remaining > 0 {
		n := int64(len(p))
		if n > remaining {
			n = remaining
		}
		_, _ = b.buffer.Write(p[:n])
	}
	if b.written > b.max {
		b.exceeded = true
	}
	return len(p), nil
}

func runGitCapture(ctx context.Context, cfg IngestWorkerConfig, monitorDir, binary string, args ...string) ([]byte, error) {
	commandCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	command := exec.CommandContext(commandCtx, binary, args...)
	command.Env = safeGitEnvironment()
	stdout := &cappedBuffer{max: cfg.MaxGitOutputBytes}
	stderr := &cappedBuffer{max: 64 << 10}
	command.Stdout, command.Stderr = stdout, stderr
	if err := command.Start(); err != nil {
		return nil, err
	}
	var repositoryExceeded atomic.Bool
	done := make(chan struct{})
	if monitorDir != "" {
		go func() {
			ticker := time.NewTicker(100 * time.Millisecond)
			defer ticker.Stop()
			for {
				select {
				case <-done:
					return
				case <-ticker.C:
					size, _ := directorySize(monitorDir)
					if size > cfg.MaxRepositoryBytes {
						repositoryExceeded.Store(true)
						cancel()
						return
					}
				}
			}
		}()
	}
	err := command.Wait()
	close(done)
	if repositoryExceeded.Load() {
		return nil, fmt.Errorf("Git repository exceeds %d-byte limit", cfg.MaxRepositoryBytes)
	}
	if monitorDir != "" {
		size, sizeErr := directorySize(monitorDir)
		if sizeErr != nil {
			return nil, fmt.Errorf("measure Git repository: %w", sizeErr)
		}
		if size > cfg.MaxRepositoryBytes {
			return nil, fmt.Errorf("Git repository exceeds %d-byte limit", cfg.MaxRepositoryBytes)
		}
	}
	if stdout.exceeded || stderr.exceeded {
		return nil, errors.New("Git command output exceeded configured limit")
	}
	if err != nil {
		message := strings.TrimSpace(stderr.buffer.String())
		if message != "" {
			return nil, fmt.Errorf("git failed: %s", message)
		}
		return nil, err
	}
	return stdout.buffer.Bytes(), nil
}

func archiveGitTree(ctx context.Context, cfg IngestWorkerConfig, repository, revision string) ([]source.File, error) {
	command := exec.CommandContext(ctx, cfg.GitBinary, "-C", repository, "archive", "--format=tar", revision)
	command.Env = safeGitEnvironment()
	stdout, err := command.StdoutPipe()
	if err != nil {
		return nil, err
	}
	stderr := &cappedBuffer{max: 64 << 10}
	command.Stderr = stderr
	if err := command.Start(); err != nil {
		return nil, err
	}
	limit := cfg.MaxExtractedBytes + int64(cfg.MaxFiles+8)*1024
	counted := &countingReader{reader: stdout, limit: limit}
	tarReader := tar.NewReader(counted)
	files := make([]source.File, 0)
	var extracted int64
	var readErr error
	for {
		header, nextErr := tarReader.Next()
		if errors.Is(nextErr, io.EOF) {
			break
		}
		if nextErr != nil {
			readErr = fmt.Errorf("read Git archive: %w", nextErr)
			break
		}
		if header.Typeflag == tar.TypeDir || header.Typeflag == tar.TypeXHeader || header.Typeflag == tar.TypeXGlobalHeader {
			continue
		}
		if header.Typeflag != tar.TypeReg && header.Typeflag != tar.TypeRegA {
			readErr = fmt.Errorf("Git archive contains non-regular path %q", header.Name)
			break
		}
		name := strings.TrimSuffix(header.Name, "/")
		if name == "" || path.Clean(name) != name || strings.Contains(name, "\\") || strings.ContainsRune(name, 0) || strings.HasPrefix(name, "/") || strings.HasPrefix(name, "../") || module.CheckFilePath(name) != nil {
			readErr = fmt.Errorf("Git archive contains unsafe path %q", name)
			break
		}
		if len(files) >= cfg.MaxFiles {
			readErr = fmt.Errorf("Git archive exceeds %d files", cfg.MaxFiles)
			break
		}
		if header.Size < 0 || extracted+header.Size > cfg.MaxExtractedBytes {
			readErr = errors.New("Git archive exceeds extracted size limit")
			break
		}
		data, fileErr := io.ReadAll(io.LimitReader(tarReader, header.Size+1))
		if fileErr != nil || int64(len(data)) != header.Size {
			readErr = fmt.Errorf("read Git archive path %q", name)
			break
		}
		extracted += header.Size
		files = append(files, source.File{Name: name, Mode: fs.FileMode(header.Mode), Data: data})
	}
	if readErr != nil {
		_ = command.Process.Kill()
	}
	waitErr := command.Wait()
	if readErr != nil {
		return nil, readErr
	}
	if counted.exceeded {
		return nil, errors.New("Git archive command output exceeded configured limit")
	}
	if stderr.exceeded {
		return nil, errors.New("Git archive stderr exceeded configured limit")
	}
	if waitErr != nil {
		if message := strings.TrimSpace(stderr.buffer.String()); message != "" {
			return nil, fmt.Errorf("git archive failed: %s", message)
		}
		return nil, waitErr
	}
	return files, nil
}

type countingReader struct {
	reader      io.Reader
	limit, read int64
	exceeded    bool
}

func (r *countingReader) Read(p []byte) (int, error) {
	if r.read >= r.limit {
		r.exceeded = true
		return 0, errors.New("output limit exceeded")
	}
	if int64(len(p)) > r.limit-r.read {
		p = p[:r.limit-r.read]
	}
	n, err := r.reader.Read(p)
	r.read += int64(n)
	return n, err
}

func safeGitEnvironment() []string {
	env := make([]string, 0)
	for _, entry := range os.Environ() {
		key := entry
		if idx := strings.IndexByte(entry, '='); idx >= 0 {
			key = entry[:idx]
		}
		upper := strings.ToUpper(key)
		if strings.HasPrefix(upper, "GIT_") || upper == "HTTP_PROXY" || upper == "HTTPS_PROXY" || upper == "ALL_PROXY" || upper == "NO_PROXY" {
			continue
		}
		env = append(env, entry)
	}
	return append(env, "GIT_TERMINAL_PROMPT=0", "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
}

func directorySize(root string) (int64, error) {
	var total int64
	err := filepath.WalkDir(root, func(_ string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			return nil
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		total += info.Size()
		return nil
	})
	return total, err
}

func sanitizeJobError(err error) string {
	message := strings.Map(func(r rune) rune {
		if r == '\n' || r == '\r' || r == '\t' {
			return ' '
		}
		if unicode.IsControl(r) {
			return -1
		}
		return r
	}, err.Error())
	message = strings.Join(strings.Fields(message), " ")
	if len(message) > 4096 {
		for len(message) > 4096 {
			_, size := utf8.DecodeLastRuneInString(message)
			message = message[:len(message)-size]
		}
	}
	return message
}
