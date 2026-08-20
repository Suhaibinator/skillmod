package registry

import (
	"archive/zip"
	"bytes"
	"errors"
	"fmt"
	"io"
	"net/url"
	"path"
	"strings"

	"github.com/suhaibinator/skillmod/internal/modcache"
	"github.com/suhaibinator/skillmod/internal/modfile"
	"github.com/suhaibinator/skillmod/internal/skill"
	"golang.org/x/mod/module"
)

const maxPublishedSkillFile = 8 << 20

// validateModuleArtifact applies the same archive integrity rules as the
// installer and additionally validates the manifest, source identity, and all
// exported Agent Skill frontmatter before bytes become immutable.
func validateModuleArtifact(m Module, version string, modBytes, archive []byte, cfg Config) (string, error) {
	hash, err := modcache.HashArchive(m.Path, version, archive, modcache.Limits{
		MaxCompressed: cfg.MaxArtifactBytes,
		MaxExtracted:  cfg.MaxExtractedSize,
		MaxFiles:      cfg.MaxFiles,
	})
	if err != nil {
		return "", err
	}
	files, err := readCanonicalFiles(m.Path, version, archive)
	if err != nil {
		return "", err
	}
	archivedMod, ok := files["skill.mod"]
	if !ok {
		return "", errors.New("archive does not contain skill.mod at its canonical module root")
	}
	if !bytes.Equal(archivedMod, modBytes) {
		return "", errors.New("mod does not match skill.mod in archive")
	}
	manifest, err := modfile.Parse("skill.mod", modBytes)
	if err != nil {
		return "", fmt.Errorf("invalid skill.mod: %w", err)
	}
	if manifest.Module != m.Path {
		return "", fmt.Errorf("skill.mod declares module %q; want %q", manifest.Module, m.Path)
	}
	if err := validateManifestSource(manifest, m, cfg); err != nil {
		return "", err
	}
	for _, exported := range manifest.Skills {
		dir := path.Clean(strings.ReplaceAll(exported.Dir, "\\", "/"))
		name := "SKILL.md"
		if dir != "." {
			name = dir + "/SKILL.md"
		}
		data, ok := files[name]
		if !ok {
			return "", fmt.Errorf("exported skill %q has no %s", exported.Name, name)
		}
		if len(data) > maxPublishedSkillFile {
			return "", fmt.Errorf("%s exceeds %d bytes", name, maxPublishedSkillFile)
		}
		metadata, err := skill.Parse(data)
		if err != nil {
			return "", fmt.Errorf("%s: %w", name, err)
		}
		if metadata.Name != exported.Name {
			return "", fmt.Errorf("export name %q does not match %s name %q", exported.Name, name, metadata.Name)
		}
	}
	return hash, nil
}

func validateManifestSource(manifest *modfile.File, m Module, cfg Config) error {
	if manifest.Source == nil {
		return errors.New("skill.mod must declare a source")
	}
	sourceURL := strings.TrimRight(strings.TrimSpace(manifest.Source.URL), "/")
	wantURL := strings.TrimRight(strings.TrimSpace(m.SourceURL), "/")
	switch m.SourceKind {
	case "registry":
		if manifest.Source.Kind != modfile.SourceRegistry {
			return fmt.Errorf("skill.mod source kind %q does not match registry module", manifest.Source.Kind)
		}
		canonical, err := canonicalRegistryURL(cfg.RegistryURL)
		if err != nil {
			return err
		}
		if wantURL != canonical || sourceURL != canonical || manifest.Source.Subdir != "" {
			return fmt.Errorf("skill.mod and module source must equal canonical registry %q", canonical)
		}
	case "git":
		if manifest.Source.Kind != modfile.SourceGit {
			return fmt.Errorf("skill.mod source kind %q does not match Git module", manifest.Source.Kind)
		}
		if sourceURL == "" || sourceURL != wantURL || manifest.Source.Subdir != "" {
			return errors.New("skill.mod Git source must exactly match the module source without a subdirectory")
		}
	default:
		return fmt.Errorf("unsupported module source kind %q", m.SourceKind)
	}
	return nil
}

func validateRegistryModuleIdentity(cfg Config, modulePath, namespace string) error {
	canonical, err := canonicalRegistryURL(cfg.RegistryURL)
	if err != nil {
		return err
	}
	u, _ := url.Parse(canonical)
	prefix := strings.ToLower(u.Hostname())
	if cleanPath := strings.Trim(path.Clean(u.Path), "/"); cleanPath != "" && cleanPath != "." {
		prefix += "/" + cleanPath
	}
	prefix += "/" + namespace + "/"
	if !strings.HasPrefix(modulePath, prefix) || len(modulePath) == len(prefix) {
		return fmt.Errorf("registry module path must begin with %q", prefix)
	}
	return nil
}

func canonicalRegistryURL(raw string) (string, error) {
	raw = strings.TrimRight(strings.TrimSpace(raw), "/")
	if raw == "" {
		return "", errors.New("canonical registry URL is not configured")
	}
	u, err := url.Parse(raw)
	if err != nil || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" || u.Opaque != "" || u.RawPath != "" {
		return "", errors.New("canonical registry URL is invalid")
	}
	if u.Scheme != "https" && !(u.Scheme == "http" && isLoopbackHost(u.Hostname())) {
		return "", errors.New("canonical registry URL must use HTTPS (HTTP loopback is allowed for development)")
	}
	cleanPath := path.Clean(u.Path)
	if cleanPath == "." {
		cleanPath = ""
	}
	if u.Path != cleanPath && strings.TrimRight(u.Path, "/") != cleanPath {
		return "", errors.New("canonical registry URL path must be clean")
	}
	u.Scheme = strings.ToLower(u.Scheme)
	u.Host = strings.ToLower(u.Host)
	u.Path = strings.TrimRight(cleanPath, "/")
	return strings.TrimRight(u.String(), "/"), nil
}

// ValidateRegistryURL validates a server's canonical public registry URL.
func ValidateRegistryURL(raw string) error {
	_, err := canonicalRegistryURL(raw)
	return err
}

func readCanonicalFiles(modulePath, version string, archive []byte) (map[string][]byte, error) {
	reader, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		return nil, fmt.Errorf("open module archive: %w", err)
	}
	escapedPath, err := module.EscapePath(modulePath)
	if err != nil {
		return nil, err
	}
	escapedVersion, err := module.EscapeVersion(version)
	if err != nil {
		return nil, err
	}
	prefix := escapedPath + "@" + escapedVersion + "/"
	files := make(map[string][]byte, len(reader.File))
	for _, entry := range reader.File {
		if entry.FileInfo().IsDir() {
			continue
		}
		name := strings.TrimPrefix(entry.Name, prefix)
		file, err := entry.Open()
		if err != nil {
			return nil, fmt.Errorf("open archive path %q: %w", name, err)
		}
		data, readErr := io.ReadAll(file)
		closeErr := file.Close()
		if readErr != nil {
			return nil, fmt.Errorf("read archive path %q: %w", name, readErr)
		}
		if closeErr != nil {
			return nil, fmt.Errorf("close archive path %q: %w", name, closeErr)
		}
		files[name] = data
	}
	return files, nil
}
