# skillmod format and protocol

This document defines the compatibility contract for version 1 of the module
format. Implementations must reject unknown format versions, but should retain
unknown `SKILL.md` frontmatter because agent hosts extend the common format.

## Identity

A module path is a stable logical identity. Its source is declared separately
and is never inferred from the module path. Every transitive `require` repeats
the expected source locator. If the same module path is encountered with two
different normalized sources, resolution fails unless the effective root has a
matching `replace` directive.

Git source URLs and filesystem locations must be globally stable. Relative
filesystem Git locators are rejected because identical text would resolve to
different repositories from different working directories; local development
uses a relative `replace ... => local ...` directive instead.

Version 1 uses semantic versions beginning with `v`. Major versions greater
than one require the matching final module path component. A Git revision that
does not have a suitable tag is represented as a pseudo-version containing its
UTC commit time and abbreviated object ID.

Only canonical versions are accepted. Shorthand such as `v1.2` and build
metadata such as `v1.2.3+build` are not module versions in this format. A
`latest` or `upgrade` query prefers the highest release and considers a
prerelease only when the source contains no release.

## Directives

- `module <path>` declares module identity.
- `skillmod 1` selects this format.
- `source <git|registry> <url> [subdir <path>]` records provenance.
- `skill <name> <directory>` exports a skill directory.
- `require <module> <minimum-version> from <git|registry> <url>` adds an edge
  to the module graph.
- `depends <local-skill> <module>/<skill>` adds an activation edge.
- `use <module>/<skill>` selects a root skill.
- `pin <module> <version>` requires exactly one version.
- `exclude <module> <version>` removes a version from consideration.
- `replace` redirects a module to another source/version or a local directory.
- `disable <module>/<skill>` removes a root selection in an overlay. It is an
  error if an enabled skill still depends on the disabled skill.

`pin`, `exclude`, `replace`, and `disable` affect only the effective root. A
dependency cannot impose them on its consumers.

## Selection

Resolution first calculates a module build list using minimal version
selection. It then walks from every effective `use` directive through the
`depends` edges in the selected module versions. Modules are downloaded as
complete immutable units, but only reached skill directories are projected.

Selected skill names must be unique because agent hosts generally identify
skills by their `SKILL.md` name rather than their module path. A conflict is a
hard error with both provenance paths in the diagnostic.

## Integrity

`skill.sum` contains hashes for the canonical module file and normalized file
tree. Tree hashes sort slash-separated paths and hash file names, modes, and
contents independently of ZIP compression and timestamps. Cached content is
verified before use and is never changed in place.

The committed sum describes the repository-only graph. User and local layers
write additional observations to their respective sum files; a personal
dependency must never rewrite the committed sum.

Checksum policy is applied while loading the graph, not after it. If a hash is
already present, the cache entry must match it before its manifest is parsed or
its transitive requirements are followed. Frozen operations also require both
hashes at that point. This prevents a moved tag or compromised proxy from using
a known module identity to initiate attacker-selected transitive requests before
the integrity failure is reported.

## Configuration layers

The committed `skill.mod` is authoritative over conflicting user defaults in
the user's configuration directory. Independent user requirements and uses are
folded beneath it. The repository's gitignored `skill.local.mod` is then
applied as the highest-precedence overlay. An overlay may contain `require`,
`use`, `pin`, `exclude`, `replace`, and `disable`, but cannot change module
identity or export new skills.

Repository-only operations do not read either personal manifest or either
personal checksum file. The three resolutions retain separate cache-entry
observations so a local replacement of `module@version` cannot alter the sums
recorded for the repository-only graph.

## Cache and projection

An immutable cache entry contains the extracted regular-file tree, the module
manifest, and metadata recording module identity, source binding, provenance,
and both hashes. Installation validates the canonical archive, writes a sibling
staging directory, makes it read-only, and atomically renames it into place.
An existing version is accepted only when its hashes agree.

Projection is deliberately separate from installation. Selected exports are
linked into agent-specific repository directories, while an ownership record
under the user's state directory tracks only paths created by `skillmod`.
Reconciliation refuses unmanaged collisions and performs all repository writes
through a rooted filesystem handle after rejecting symlinked or reparse-point
parents. Removing a selection prunes only a link recorded as owned.

## Registry artifacts

Registry reads use these immutable resources:

```text
/<escaped-module>/@v/list
/<escaped-module>/@latest
/<escaped-module>/@v/<version>.info
/<escaped-module>/@v/<version>.mod
/<escaped-module>/@v/<version>.zip
```

An info document contains the canonical version, publication time, normalized
content hash, and origin provenance. Archives contain a single
`<escaped-module>@<version>/` prefix and may not contain absolute paths,
escaping `..` components, devices, or symlinks.

The publishing client includes `skill.mod` and declared export trees only. A
root export has a deliberately bounded portable surface: `SKILL.md` and the
conventional `scripts`, `references`, and `assets` trees. VCS metadata,
repository and agent control files, local overlays, and environment files are
not publishable content.

Registry-native module paths are namespaced by the canonical public URL. For
example, registry `https://skills.example.com/modules` and namespace `acme`
own the prefix `skills.example.com/modules/acme/`. Directly uploaded modules
declare that registry URL as their source. Git-backed registry modules declare
an exact public HTTPS Git URL and are populated by asynchronous ingestion; the
server validates DNS, pins one public address, disables redirects and unsafe
Git transports, and applies the normal artifact checks before publication.

Bearer credentials are scoped to an exact registry origin. Plain HTTP registry
access is permitted only for loopback development, and a process-wide
`SKILLMOD_TOKEN` is ignored unless `SKILLMOD_REGISTRY` names its intended
origin.
