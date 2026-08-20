// Package skill validates Agent Skill directories and reads SKILL.md metadata.
package skill

import (
	"bytes"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"gopkg.in/yaml.v3"
)

const maxSkillFileSize = 8 << 20

var validName = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)

// Metadata is the common, host-neutral subset of SKILL.md frontmatter.
// Extra host fields remain in Raw and are never rewritten by skillmod.
type Metadata struct {
	Name        string
	Description string
	Raw         map[string]any
}

// Load validates a skill directory and returns its metadata.
func Load(dir string) (Metadata, error) {
	info, err := os.Stat(dir)
	if err != nil {
		return Metadata{}, err
	}
	if !info.IsDir() {
		return Metadata{}, fmt.Errorf("skill path %s is not a directory", dir)
	}
	path := filepath.Join(dir, "SKILL.md")
	data, err := os.ReadFile(path)
	if err != nil {
		return Metadata{}, fmt.Errorf("read %s: %w", path, err)
	}
	if len(data) > maxSkillFileSize {
		return Metadata{}, fmt.Errorf("%s exceeds %d bytes", path, maxSkillFileSize)
	}
	meta, err := Parse(data)
	if err != nil {
		return Metadata{}, fmt.Errorf("%s: %w", path, err)
	}
	return meta, nil
}

// Parse parses and validates YAML frontmatter without modifying the Markdown
// body or discarding host-specific fields.
func Parse(data []byte) (Metadata, error) {
	data = bytes.TrimPrefix(data, []byte("\xef\xbb\xbf"))
	lines := bytes.Split(data, []byte("\n"))
	if len(lines) < 3 || string(bytes.TrimSpace(lines[0])) != "---" {
		return Metadata{}, errors.New("missing opening YAML frontmatter delimiter")
	}
	end := -1
	for i := 1; i < len(lines); i++ {
		trimmed := string(bytes.TrimSpace(bytes.TrimSuffix(lines[i], []byte("\r"))))
		if trimmed == "---" {
			end = i
			break
		}
	}
	if end < 0 {
		return Metadata{}, errors.New("missing closing YAML frontmatter delimiter")
	}
	frontmatter := bytes.Join(lines[1:end], []byte("\n"))
	var raw map[string]any
	if err := yaml.Unmarshal(frontmatter, &raw); err != nil {
		return Metadata{}, fmt.Errorf("invalid YAML frontmatter: %w", err)
	}
	name, _ := raw["name"].(string)
	description, _ := raw["description"].(string)
	name = strings.TrimSpace(name)
	description = strings.TrimSpace(description)
	if !validName.MatchString(name) {
		return Metadata{}, fmt.Errorf("invalid or missing name %q; use lowercase letters, digits, and hyphens", name)
	}
	if description == "" {
		return Metadata{}, errors.New("description is required")
	}
	return Metadata{Name: name, Description: description, Raw: raw}, nil
}

// ValidateExport checks that a declared export matches the skill metadata and
// that the directory does not contain unsafe symlinks.
func ValidateExport(moduleRoot, relativeDir, declaredName string) (Metadata, error) {
	meta, err := validateDirectory(moduleRoot, relativeDir, declaredName)
	if err != nil {
		return Metadata{}, err
	}
	if meta.Name != declaredName {
		return Metadata{}, fmt.Errorf("export name %q does not match SKILL.md name %q", declaredName, meta.Name)
	}
	return meta, nil
}

// ValidateMapping checks a consumer-owned mapping. The projection alias is a
// directory name chosen by the consumer and intentionally need not match the
// upstream SKILL.md name.
func ValidateMapping(repositoryRoot, relativeDir, alias string) (Metadata, error) {
	return validateDirectory(repositoryRoot, relativeDir, alias)
}

func validateDirectory(moduleRoot, relativeDir, declaredName string) (Metadata, error) {
	if relativeDir == "" || filepath.IsAbs(relativeDir) {
		return Metadata{}, fmt.Errorf("skill %s has invalid relative path %q", declaredName, relativeDir)
	}
	clean := filepath.Clean(relativeDir)
	if clean == ".." || strings.HasPrefix(clean, ".."+string(filepath.Separator)) {
		return Metadata{}, fmt.Errorf("skill %s escapes the module root", declaredName)
	}
	dir := filepath.Join(moduleRoot, clean)
	rel, err := filepath.Rel(moduleRoot, dir)
	if err != nil || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return Metadata{}, fmt.Errorf("skill %s escapes the module root", declaredName)
	}
	realRoot, err := filepath.EvalSymlinks(moduleRoot)
	if err != nil {
		return Metadata{}, fmt.Errorf("resolve module root: %w", err)
	}
	realDir, err := filepath.EvalSymlinks(dir)
	if err != nil {
		return Metadata{}, fmt.Errorf("resolve skill %s: %w", declaredName, err)
	}
	realRel, err := filepath.Rel(realRoot, realDir)
	if err != nil || realRel == ".." || strings.HasPrefix(realRel, ".."+string(filepath.Separator)) {
		return Metadata{}, fmt.Errorf("skill %s resolves outside the module root", declaredName)
	}
	if err := filepath.WalkDir(dir, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("symlink %s is not portable and is not allowed", path)
		}
		return nil
	}); err != nil {
		return Metadata{}, err
	}
	meta, err := Load(dir)
	if err != nil {
		return Metadata{}, err
	}
	return meta, nil
}
