package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/skill"
	"github.com/suhaibinator/skillmod/internal/source"
	"golang.org/x/mod/module"
	"golang.org/x/mod/semver"
)

type registryClient struct {
	base  *url.URL
	token string
	http  *http.Client
}

var errRegistryRedirect = errors.New("registry redirects are not allowed")

func newRegistryClient(rawURL, token string) (*registryClient, error) {
	parsed, err := parseRegistryURL(rawURL)
	if err != nil {
		return nil, err
	}
	return &registryClient{
		base:  parsed,
		token: token,
		http: &http.Client{
			Timeout:       60 * time.Second,
			CheckRedirect: rejectRegistryRedirect,
		},
	}, nil
}

func parseRegistryURL(rawURL string) (*url.URL, error) {
	parsed, err := url.Parse(strings.TrimRight(rawURL, "/"))
	if err != nil || parsed.Scheme == "" || parsed.Host == "" {
		return nil, fmt.Errorf("invalid registry URL %q", rawURL)
	}
	if parsed.Scheme != "https" && !(parsed.Scheme == "http" && isLoopbackHost(parsed.Hostname())) {
		return nil, errors.New("registry URL must use https (http is allowed only for loopback development servers)")
	}
	if parsed.User != nil || parsed.RawQuery != "" || parsed.Fragment != "" {
		return nil, errors.New("registry URL must not contain user information, a query, or a fragment")
	}
	return parsed, nil
}

func rejectRegistryRedirect(*http.Request, []*http.Request) error {
	return errRegistryRedirect
}

func isLoopbackHost(host string) bool {
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

func (client *registryClient) request(ctx context.Context, method, path string, body any, result any) (int, error) {
	var reader io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			return 0, err
		}
		reader = bytes.NewReader(data)
	}
	endpoint := *client.base
	relative, err := url.Parse(path)
	if err != nil {
		return 0, err
	}
	endpoint.Path = strings.TrimRight(endpoint.Path, "/") + relative.Path
	endpoint.RawQuery = relative.RawQuery
	req, err := http.NewRequestWithContext(ctx, method, endpoint.String(), reader)
	if err != nil {
		return 0, err
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if client.token != "" {
		req.Header.Set("Authorization", "Bearer "+client.token)
	}
	// Keep the no-redirect security policy even if tests or future callers
	// replace fields on the otherwise private HTTP client.
	httpClient := *client.http
	httpClient.CheckRedirect = rejectRegistryRedirect
	response, err := httpClient.Do(req)
	if err != nil {
		if response != nil && response.Body != nil {
			_ = response.Body.Close()
		}
		return 0, err
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, 2<<20))
	if err != nil {
		return response.StatusCode, err
	}
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		var wire struct {
			Error string `json:"error"`
		}
		_ = json.Unmarshal(data, &wire)
		if wire.Error == "" {
			wire.Error = strings.TrimSpace(string(data))
		}
		if wire.Error == "" {
			wire.Error = response.Status
		}
		return response.StatusCode, errors.New(wire.Error)
	}
	if result != nil && len(data) > 0 {
		if err := json.Unmarshal(data, result); err != nil {
			return response.StatusCode, fmt.Errorf("decode registry response: %w", err)
		}
	}
	return response.StatusCode, nil
}

func (c *command) publish(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("publish", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	registryURL := flags.String("registry", "", "registry base URL")
	namespace := flags.String("namespace", "", "registry namespace")
	private := flags.Bool("private", false, "make a newly-created module private")
	dryRun := flags.Bool("dry-run", false, "validate and build without uploading")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 {
		return errors.New("usage: skillmod publish <version> [--registry URL] [--namespace NAME]")
	}
	version := flags.Arg(0)
	root, err := findModuleRoot("")
	if err != nil {
		return err
	}
	manifest, err := modfile.Read(filepath.Join(root, "skill.mod"))
	if err != nil {
		return err
	}
	if err := module.Check(manifest.Module, version); err != nil {
		return fmt.Errorf("invalid module version: %w", err)
	}
	if semver.Canonical(version) != version {
		return fmt.Errorf("module version %q is not canonical", version)
	}
	gitIngest := manifest.Source != nil && manifest.Source.Kind == modfile.SourceGit
	if gitIngest {
		if manifest.Source.Subdir != "" {
			return errors.New("registry Git ingestion does not yet support source subdir")
		}
		if err := validateGitIngestURL(manifest.Source.URL); err != nil {
			return err
		}
	}
	archive, manifestBytes, err := buildModuleArchive(root, manifest, version)
	if err != nil {
		return err
	}
	if *dryRun {
		fmt.Fprintf(c.stdout, "%s@%s: valid (%d-byte archive)\n", manifest.Module, version, len(archive))
		return nil
	}
	if *registryURL == "" && manifest.Source != nil && manifest.Source.Kind == modfile.SourceRegistry {
		*registryURL = manifest.Source.URL
	}
	if *registryURL == "" {
		return errors.New("registry URL is required (set --registry or a registry source directive)")
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	client, err := newRegistryClient(*registryURL, credentials.Token(*registryURL))
	if err != nil {
		return err
	}
	if *namespace == "" {
		*namespace = inferNamespace(manifest.Module)
	}
	sourceKind := "registry"
	sourceURL := *registryURL
	if gitIngest {
		sourceKind = "git"
		sourceURL = manifest.Source.URL
	}
	create := map[string]any{
		"path": manifest.Module, "namespace": *namespace, "private": *private,
		"source_kind": sourceKind, "source_url": sourceURL,
	}
	status, createErr := client.request(ctx, http.MethodPost, "/api/v1/modules", create, nil)
	if createErr != nil && status != http.StatusConflict {
		return fmt.Errorf("create registry module: %w", createErr)
	}
	if gitIngest {
		request := map[string]any{
			"namespace": *namespace, "module": manifest.Module,
			"version": version, "source_url": sourceURL,
		}
		var job struct {
			ID     string `json:"id"`
			Status string `json:"status"`
		}
		if _, err := client.request(ctx, http.MethodPost, "/api/v1/ingest", request, &job); err != nil {
			return fmt.Errorf("queue Git ingest for %s@%s: %w", manifest.Module, version, err)
		}
		if job.ID == "" || job.Status == "" {
			return errors.New("registry returned an invalid Git ingest job")
		}
		fmt.Fprintf(c.stdout, "queued %s@%s (job %s: %s)\n", manifest.Module, version, job.ID, job.Status)
		return nil
	}
	request := map[string]any{
		"module":  manifest.Module,
		"version": version,
		"mod":     string(manifestBytes),
		"zip":     archive,
	}
	var response struct {
		ContentHash string `json:"content_hash"`
	}
	if _, err := client.request(ctx, http.MethodPost, "/api/v1/versions", request, &response); err != nil {
		return fmt.Errorf("publish %s@%s: %w", manifest.Module, version, err)
	}
	fmt.Fprintf(c.stdout, "published %s@%s (%s)\n", manifest.Module, version, response.ContentHash)
	return nil
}

func validateGitIngestURL(raw string) error {
	parsed, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || parsed.Scheme != "https" || parsed.Hostname() == "" || parsed.User != nil || parsed.RawQuery != "" || parsed.Fragment != "" {
		return errors.New("registry Git ingestion requires a public HTTPS source URL without credentials, query, or fragment")
	}
	host := strings.ToLower(parsed.Hostname())
	if host == "localhost" || strings.HasSuffix(host, ".localhost") {
		return errors.New("registry Git ingestion requires a public HTTPS source URL")
	}
	if address := net.ParseIP(host); address != nil && (address.IsLoopback() || address.IsPrivate() || address.IsUnspecified() || address.IsLinkLocalUnicast()) {
		return errors.New("registry Git ingestion requires a public HTTPS source URL")
	}
	return nil
}

func (c *command) search(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("search", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	registryURL := flags.String("registry", os.Getenv("SKILLMOD_REGISTRY"), "registry base URL")
	jsonOutput := flags.Bool("json", false, "print JSON")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if *registryURL == "" {
		return errors.New("registry URL is required")
	}
	query := strings.Join(flags.Args(), " ")
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	client, err := newRegistryClient(*registryURL, credentials.Token(*registryURL))
	if err != nil {
		return err
	}
	var response struct {
		Results []struct {
			Path        string `json:"path"`
			Description string `json:"description"`
			Latest      string `json:"latest"`
		} `json:"results"`
	}
	searchPath := "/api/v1/search?q=" + url.QueryEscape(query)
	if _, err := client.request(ctx, http.MethodGet, searchPath, nil, &response); err != nil {
		return err
	}
	if *jsonOutput {
		return json.NewEncoder(c.stdout).Encode(response)
	}
	for _, result := range response.Results {
		fmt.Fprintf(c.stdout, "%s\t%s\t%s\n", result.Path, result.Latest, result.Description)
	}
	return nil
}

func (c *command) auth(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: skillmod auth <login|logout> ...")
	}
	switch args[0] {
	case "login":
		return c.authLogin(args[1:])
	case "logout":
		return c.authLogout(args[1:])
	default:
		return errors.New("usage: skillmod auth <login|logout> ...")
	}
}

func (c *command) authLogin(args []string) error {
	flags := flag.NewFlagSet("auth login", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	tokenStdin := flags.Bool("token-stdin", false, "read a registry token from standard input")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 || !*tokenStdin {
		return errors.New("usage: skillmod auth login <registry> --token-stdin")
	}
	registryURL := flags.Arg(0)
	if _, err := parseRegistryURL(registryURL); err != nil {
		return err
	}
	tokenBytes, err := io.ReadAll(io.LimitReader(c.stdin, 16<<10))
	if err != nil {
		return err
	}
	token := strings.TrimSpace(string(tokenBytes))
	if token == "" {
		return errors.New("empty token")
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	if err := credentials.Set(registryURL, token); err != nil {
		return err
	}
	if err := credentials.Write(paths); err != nil {
		return err
	}
	fmt.Fprintf(c.stdout, "saved credentials for %s\n", registryURL)
	return nil
}

func (c *command) authLogout(args []string) error {
	flags := flag.NewFlagSet("auth logout", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 1 {
		return errors.New("usage: skillmod auth logout <registry>")
	}
	registryURL := flags.Arg(0)
	if _, err := parseRegistryURL(registryURL); err != nil {
		return err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	credentials, err := config.LoadCredentials(paths)
	if err != nil {
		return err
	}
	if err := credentials.Set(registryURL, ""); err != nil {
		return err
	}
	if err := credentials.Write(paths); err != nil {
		return err
	}
	if os.Getenv("SKILLMOD_TOKEN") != "" && credentials.Token(registryURL) != "" {
		fmt.Fprintln(c.stderr, "warning: SKILLMOD_TOKEN remains active for this SKILLMOD_REGISTRY origin")
	}
	fmt.Fprintf(c.stdout, "removed saved credentials for %s\n", registryURL)
	return nil
}

func buildModuleArchive(root string, manifest *modfile.File, version string) ([]byte, []byte, error) {
	manifestBytes, err := os.ReadFile(filepath.Join(root, "skill.mod"))
	if err != nil {
		return nil, nil, err
	}
	files := []source.File{{Name: "skill.mod", Mode: 0o644, Data: manifestBytes}}
	seen := map[string]struct{}{"skill.mod": {}}
	for _, exported := range manifest.Skills {
		cleanExportDir := filepath.Clean(exported.Dir)
		rootExport := cleanExportDir == "."
		if err := validatePublishExport(root, exported, rootExport); err != nil {
			return nil, nil, fmt.Errorf("validate exported skill %s: %w", exported.Name, err)
		}
		dir := filepath.Join(root, cleanExportDir)
		err := filepath.WalkDir(dir, func(path string, entry fs.DirEntry, walkErr error) error {
			if walkErr != nil {
				return walkErr
			}
			exportRelative, err := filepath.Rel(dir, path)
			if err != nil {
				return err
			}
			if exportRelative == "." {
				return nil
			}
			if prunePublishedControlEntry(entry) {
				if entry.IsDir() {
					return filepath.SkipDir
				}
				return nil
			}
			if rootExport && !rootSkillPublishEntry(exportRelative) {
				if entry.IsDir() {
					return filepath.SkipDir
				}
				return nil
			}
			if entry.IsDir() {
				return nil
			}
			info, err := entry.Info()
			if err != nil {
				return err
			}
			if !info.Mode().IsRegular() {
				return fmt.Errorf("module contains unsupported path %s", path)
			}
			relative, err := filepath.Rel(root, path)
			if err != nil {
				return err
			}
			relative = filepath.ToSlash(relative)
			if _, ok := seen[relative]; ok {
				return nil
			}
			data, err := os.ReadFile(path)
			if err != nil {
				return err
			}
			seen[relative] = struct{}{}
			files = append(files, source.File{Name: relative, Mode: info.Mode(), Data: data})
			return nil
		})
		if err != nil {
			return nil, nil, err
		}
	}
	archive, err := source.BuildZip(manifest.Module, version, files)
	if err != nil {
		return nil, nil, err
	}
	return archive, manifestBytes, nil
}

func validatePublishExport(root string, exported modfile.Skill, rootExport bool) error {
	if !rootExport {
		_, err := skill.ValidateExport(root, exported.Dir, exported.Name)
		return err
	}
	// Validate only the root skill itself here. The archive walk below rejects
	// non-regular entries in included content, while deliberately pruning
	// repository control directories that commonly contain managed symlinks.
	metadata, err := skill.Load(root)
	if err != nil {
		return err
	}
	if metadata.Name != exported.Name {
		return fmt.Errorf("export name %q does not match SKILL.md name %q", exported.Name, metadata.Name)
	}
	return nil
}

func rootSkillPublishEntry(relative string) bool {
	first, _, _ := strings.Cut(filepath.ToSlash(relative), "/")
	switch first {
	case "SKILL.md", "scripts", "references", "assets":
		return true
	default:
		return false
	}
}

func prunePublishedControlEntry(entry fs.DirEntry) bool {
	name := entry.Name()
	if strings.HasPrefix(name, "skill.local.") || name == ".env" || strings.HasPrefix(name, ".env.") {
		return true
	}
	switch name {
	case ".git", ".hg", ".svn", ".bzr",
		".github", ".gitlab", ".circleci", ".vscode", ".idea",
		".codex", ".agents", ".claude",
		".gitignore", ".gitattributes", ".gitmodules", ".DS_Store",
		"skill.mod", "skill.sum", "AGENTS.md", "CLAUDE.md", "CODEOWNERS":
		return true
	default:
		return false
	}
}

func inferNamespace(modulePath string) string {
	parts := strings.Split(modulePath, "/")
	if len(parts) > 1 {
		return parts[1]
	}
	return "default"
}

func findModuleRoot(start string) (string, error) {
	if start == "" {
		var err error
		start, err = os.Getwd()
		if err != nil {
			return "", err
		}
	}
	current, err := filepath.Abs(start)
	if err != nil {
		return "", err
	}
	for {
		if info, statErr := os.Stat(filepath.Join(current, "skill.mod")); statErr == nil && !info.IsDir() {
			return current, nil
		}
		parent := filepath.Dir(current)
		if parent == current {
			return "", errors.New("no skill.mod found in this directory or its parents")
		}
		current = parent
	}
}
